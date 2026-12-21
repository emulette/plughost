//! The global allocator of the repository's tests and benchmarks that count heap use, included by
//! path where a binary needs one: the system allocator, counting what each thread asks of the heap
//! while it measures, and the whole process's allocations.
#![allow(
    dead_code,
    reason = "every binary that includes this module uses a different part of it"
)]
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// What a thread asked of the heap while `measure` ran.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Heap {
    pub allocations: u64,
    pub reallocations: u64,
    pub frees: u64,
    /// The bytes held at the end beyond those held at the start, less where more were freed.
    pub bytes: isize,
    /// The most bytes held at once beyond those held at the start.
    pub peak: isize,
}

impl Heap {
    /// Allocations, reallocations and frees.
    pub(crate) fn requests(&self) -> u64 {
        self.allocations + self.reallocations + self.frees
    }
}

thread_local! {
    static THREAD: Cell<Option<Heap>> = const { Cell::new(None) };
}

static PROCESS: AtomicU64 = AtomicU64::new(0);

/// Adds `change` to what the current thread measures, if it measures. A thread being torn down
/// has no measure left to add to.
fn record(change: impl FnOnce(&mut Heap)) {
    let _ = THREAD.try_with(|cell| {
        if let Some(mut heap) = cell.get() {
            change(&mut heap);
            heap.peak = heap.peak.max(heap.bytes);
            cell.set(Some(heap));
        }
    });
}

fn size(layout: Layout) -> isize {
    isize::try_from(layout.size()).unwrap_or(isize::MAX)
}

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// SAFETY: every call is delegated unchanged to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        PROCESS.fetch_add(1, Relaxed);
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        let pointer = unsafe { System.alloc(layout) };
        record(|heap| {
            heap.allocations += 1;
            if !pointer.is_null() {
                heap.bytes += size(layout);
            }
        });
        pointer
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        PROCESS.fetch_add(1, Relaxed);
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        let pointer = unsafe { System.alloc_zeroed(layout) };
        record(|heap| {
            heap.allocations += 1;
            if !pointer.is_null() {
                heap.bytes += size(layout);
            }
        });
        pointer
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        unsafe { System.dealloc(pointer, layout) };
        record(|heap| {
            heap.frees += 1;
            heap.bytes -= size(layout);
        });
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        PROCESS.fetch_add(1, Relaxed);
        // SAFETY: the caller's promise for the allocator call, forwarded unchanged.
        let result = unsafe { System.realloc(pointer, layout, new_size) };
        record(|heap| {
            heap.reallocations += 1;
            if !result.is_null() {
                heap.bytes += isize::try_from(new_size).unwrap_or(isize::MAX) - size(layout);
            }
        });
        result
    }
}

/// Runs `call` and returns its result with what the current thread asked of the heap meanwhile.
pub(crate) fn measure<T>(call: impl FnOnce() -> T) -> (T, Heap) {
    /// Ends the measure however `call` returns, a panic included.
    struct Stop;
    impl Drop for Stop {
        fn drop(&mut self) {
            THREAD.set(None);
        }
    }
    THREAD.set(Some(Heap::default()));
    let stop = Stop;
    let value = call();
    let heap = THREAD.get().unwrap_or_default();
    drop(stop);
    (value, heap)
}

/// The process's allocations and reallocations, on every thread, since it started.
pub(crate) fn process_allocations() -> u64 {
    PROCESS.load(Relaxed)
}
