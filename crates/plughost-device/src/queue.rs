//! A bounded single-producer, single-consumer queue of copyable values, all room reserved when it
//! is made: pushing and popping touch only atomics and the slots, so an audio callback may do
//! either. A push that finds the queue full drops the value and counts it.

use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// The slots and the positions the two sides move. `read` and `write` count values popped and
/// pushed since the start, wrapping; their difference is the number queued.
pub(crate) struct Ring<T> {
    slots: Box<[UnsafeCell<MaybeUninit<T>>]>,
    read: AtomicUsize,
    write: AtomicUsize,
    dropped: AtomicU64,
    /// A [`Writer`] exists.
    writing: AtomicBool,
}

// SAFETY: a slot is written only by the one `Writer`, before it publishes the slot with a release
// store of `write`, and read only by the one `Reader` after an acquire load of `write` shows it,
// and before a release store of `read` hands it back. `T: Copy` values carry no ownership.
unsafe impl<T: Copy + Send> Sync for Ring<T> {}

impl<T: Copy> Ring<T> {
    /// A queue of `capacity` values, a power of two, and its reader. Its writer comes from
    /// [`Ring::writer`].
    pub(crate) fn new(capacity: usize) -> (Arc<Ring<T>>, Reader<T>) {
        assert!(capacity.is_power_of_two(), "capacity {capacity}");
        let ring = Arc::new(Ring {
            slots: (0..capacity)
                .map(|_| UnsafeCell::new(MaybeUninit::uninit()))
                .collect(),
            read: AtomicUsize::new(0),
            write: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
            writing: AtomicBool::new(false),
        });
        let reader = Reader {
            ring: Arc::clone(&ring),
        };
        (ring, reader)
    }

    /// The queue's writer, unless one exists: there is one at a time, and dropping it lets
    /// another be taken.
    pub(crate) fn writer(self: &Arc<Self>) -> Option<Writer<T>> {
        self.writing
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| Writer {
                ring: Arc::clone(self),
            })
    }

    /// Values dropped so far: pushed into a full queue, or counted by [`Ring::count_dropped`].
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Counts a value dropped for another reason than a full queue.
    pub(crate) fn count_dropped(&self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }

    fn slot(&self, position: usize) -> *mut MaybeUninit<T> {
        self.slots[position & (self.slots.len() - 1)].get()
    }
}

/// The side that pushes.
pub(crate) struct Writer<T: Copy> {
    ring: Arc<Ring<T>>,
}

impl<T: Copy> Writer<T> {
    /// Queues `value`, or drops and counts it when the queue is full. Returns whether it queued.
    pub(crate) fn push(&mut self, value: T) -> bool {
        let ring = &*self.ring;
        let write = ring.write.load(Ordering::Relaxed);
        let read = ring.read.load(Ordering::Acquire);
        if write.wrapping_sub(read) == ring.slots.len() {
            ring.count_dropped();
            return false;
        }
        // SAFETY: the slot at `write` is outside the reader's range [read, write), and this is
        // the only writer, so nothing else accesses it until the store below publishes it.
        unsafe { (*ring.slot(write)).write(value) };
        ring.write.store(write.wrapping_add(1), Ordering::Release);
        true
    }

    /// Counts a value dropped before it reached the queue.
    pub(crate) fn count_dropped(&self) {
        self.ring.count_dropped();
    }
}

impl<T: Copy> Drop for Writer<T> {
    fn drop(&mut self) {
        self.ring.writing.store(false, Ordering::Release);
    }
}

/// The side that pops.
pub(crate) struct Reader<T: Copy> {
    ring: Arc<Ring<T>>,
}

impl<T: Copy> Reader<T> {
    /// The oldest value queued, left in the queue.
    pub(crate) fn peek(&self) -> Option<T> {
        let ring = &*self.ring;
        let read = ring.read.load(Ordering::Relaxed);
        if read == ring.write.load(Ordering::Acquire) {
            return None;
        }
        // SAFETY: the acquire load above saw the writer publish the slot at `read`, which it
        // does not touch again until this reader moves `read` past it.
        Some(unsafe { (*ring.slot(read)).assume_init() })
    }

    /// Discards every value published so far, leaving room for the writer to reuse their slots.
    pub(crate) fn discard(&mut self) {
        let write = self.ring.write.load(Ordering::Acquire);
        self.ring.read.store(write, Ordering::Release);
    }

    /// Takes the oldest value queued.
    pub(crate) fn pop(&mut self) -> Option<T> {
        let value = self.peek()?;
        let ring = &*self.ring;
        ring.read.store(
            ring.read.load(Ordering::Relaxed).wrapping_add(1),
            Ordering::Release,
        );
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_come_out_in_order_and_a_full_queue_drops_and_counts() {
        let (ring, mut reader) = Ring::new(4);
        let mut writer = ring.writer().unwrap();
        for round in 0..3 {
            for value in 0..4 {
                assert!(writer.push(round * 10 + value));
            }
            assert!(!writer.push(99));
            assert_eq!(reader.peek(), Some(round * 10));
            assert_eq!(
                std::iter::from_fn(|| reader.pop()).collect::<Vec<_>>(),
                (0..4).map(|value| round * 10 + value).collect::<Vec<_>>()
            );
            assert_eq!(reader.pop(), None);
        }
        assert_eq!(ring.dropped(), 3);
    }

    #[test]
    fn one_writer_at_a_time() {
        let (ring, _reader) = Ring::<u8>::new(2);
        let writer = ring.writer().unwrap();
        assert!(ring.writer().is_none());
        drop(writer);
        assert!(ring.writer().is_some());
    }

    #[test]
    fn a_reader_on_another_thread_takes_every_value_queued_in_order() {
        const VALUES: u64 = 100_000;
        let (ring, mut reader) = Ring::new(64);
        let mut writer = ring.writer().unwrap();
        let writing = std::thread::spawn(move || {
            let mut value = 0;
            while value < VALUES {
                if writer.push(value) {
                    value += 1;
                } else {
                    std::thread::yield_now();
                }
            }
        });
        let mut next = 0;
        while next < VALUES {
            match reader.pop() {
                Some(value) => {
                    assert_eq!(value, next);
                    next += 1;
                }
                None => std::thread::yield_now(),
            }
        }
        writing.join().unwrap();
        assert_eq!(reader.pop(), None);
    }
}
