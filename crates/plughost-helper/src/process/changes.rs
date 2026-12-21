//! The worker's notifications and the latest observation admitted to its queue.
use std::sync::PoisonError;
use std::sync::{Arc, Mutex};

use plughost_core::internal::ChangeBuffer;
use plughost_core::{CHANGE_CAPACITY, ChangeBatch, PluginTiming};

pub(super) type Observations = Arc<Mutex<Vec<Option<PluginTiming>>>>;

#[derive(Default)]
pub(crate) struct Changes {
    buffer: ChangeBuffer,
    current: Vec<Option<PluginTiming>>,
    pub(super) observations: Observations,
}

/// Room for a chain's slots in what the processing thread keeps of their timings, which the main
/// thread allocates and the processing thread takes when it needs it. What it holds after is the
/// room it replaced, for the main thread to drop.
#[derive(Default)]
pub(crate) struct Room {
    snapshot: Vec<Option<PluginTiming>>,
    current: Vec<Option<PluginTiming>>,
    observations: Vec<Option<PluginTiming>>,
}

impl Room {
    fn new(slots: usize) -> Room {
        Room {
            snapshot: Vec::with_capacity(slots),
            current: Vec::with_capacity(slots),
            observations: Vec::with_capacity(slots),
        }
    }
}

/// The most slots the main thread gave room for, which the processing thread's snapshot of their
/// timings keeps after a chain with fewer slots is prepared.
#[derive(Default)]
pub(crate) struct Slots(usize);

impl Slots {
    /// Room for a chain of `slots` slots.
    pub(crate) fn room(&mut self, slots: usize) -> Room {
        self.0 = self.0.max(slots);
        Room::new(slots)
    }

    /// A batch with room for every change and the snapshot, which the processing thread fills
    /// without allocating.
    pub(crate) fn batch(&self) -> ChangeBatch {
        let mut batch = ChangeBatch::default();
        batch.changes.reserve_exact(CHANGE_CAPACITY);
        batch.snapshot.reserve_exact(self.0);
        batch
    }
}

impl Changes {
    pub(super) fn new(observations: Observations) -> Self {
        Self {
            buffer: ChangeBuffer::default(),
            current: Vec::new(),
            observations,
        }
    }

    pub(crate) fn observe(&mut self, slot: usize, timing: PluginTiming) {
        if self.current.get(slot) == Some(&Some(timing)) {
            return;
        }
        publish(&mut self.current, slot, timing);
        self.buffer.observe(slot, timing);
        let mut observations = self
            .observations
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        publish(&mut observations, slot, timing);
    }

    /// Takes the room `room` has where it holds more slots, so that observing them allocates
    /// nothing.
    pub(crate) fn reserve(&mut self, room: &mut Room) {
        self.buffer.reserve(&mut room.snapshot);
        adopt(&mut self.current, &mut room.current);
        adopt(
            &mut self
                .observations
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            &mut room.observations,
        );
    }

    pub(crate) fn take_into(&mut self, batch: &mut ChangeBatch) {
        self.buffer.take_into(batch);
    }

    /// Forgets every slot's timing and pending change, here and in the sender's cache, so the
    /// next observation of each slot is told again.
    pub(crate) fn clear(&mut self) {
        self.buffer.clear();
        self.current.clear();
        self.observations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

/// Swaps `room` in for `kept`, with what `kept` holds, when `room` holds more.
fn adopt(kept: &mut Vec<Option<PluginTiming>>, room: &mut Vec<Option<PluginTiming>>) {
    if room.capacity() > kept.capacity() {
        room.clear();
        room.extend_from_slice(kept);
        std::mem::swap(kept, room);
    }
}

pub(super) fn publish(
    observations: &mut Vec<Option<PluginTiming>>,
    slot: usize,
    timing: PluginTiming,
) {
    if observations.len() <= slot {
        observations.resize(slot + 1, None);
    }
    observations[slot] = Some(timing);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::prepared::tests::allocation;
    use crate::process::{Command, Pipeline, Prepare, Processing, Work};
    use plughost_core::SampleFormat;
    use plughost_core::ipc::shared::SlotConfig;
    use plughost_core::ipc::shared::realtime::{Ring, RingDescriptor};
    use plughost_core::render::Tail;
    use std::sync::mpsc::{self, Receiver};

    fn setup() -> (Processing, Receiver<Work>, Changes) {
        let (work, queue) = mpsc::sync_channel(1);
        let (_, returned) = mpsc::sync_channel(1);
        let observations = Observations::default();
        (
            Processing {
                work,
                bell: Mutex::new(None),
                returned: Mutex::new(returned),
                #[cfg(windows)]
                answered: Arc::new(crate::events::signal().unwrap()),
                thread: std::thread::current().id(),
                observations: Arc::clone(&observations),
            },
            queue,
            Changes::new(observations),
        )
    }

    fn timing(tail: u32) -> PluginTiming {
        PluginTiming::new(0, Tail::Samples(tail))
    }

    fn take(changes: &mut Changes) -> ChangeBatch {
        let mut batch = ChangeBatch::default();
        changes.take_into(&mut batch);
        batch
    }

    fn receive(queue: &Receiver<Work>, changes: &mut Changes, expected: PluginTiming) {
        match queue.try_recv().unwrap() {
            Work::Observe(slot, timing) => {
                assert_eq!((slot, timing), (0, expected));
                changes.observe(slot, timing);
            }
            _ => panic!("expected a timing observation"),
        }
    }

    #[test]
    fn only_native_changes_wake_the_worker() {
        let (processing, queue, mut changes) = setup();
        changes.observe(0, timing(1));
        for _ in 0..10 {
            assert!(processing.observe(0, timing(1)));
            assert!(queue.try_recv().is_err());
        }
        // The DSP thread saw a change between main-thread polls. Returning to the main
        // thread's previous value must still replace the worker's newer snapshot.
        changes.observe(0, timing(2));
        assert!(processing.observe(0, timing(1)));
        receive(&queue, &mut changes, timing(1));
        assert_eq!(take(&mut changes).snapshot, [Some(timing(1))]);
    }

    #[test]
    fn a_full_queue_or_busy_cache_keeps_the_observation_retryable() {
        let (processing, queue, mut changes) = setup();
        changes.observe(0, timing(1));
        assert!(processing.observe(0, timing(2)));
        assert!(processing.observe(0, timing(2))); // Already queued; no second message.
        assert!(!processing.observe(0, timing(3)));
        receive(&queue, &mut changes, timing(2));
        assert!(queue.try_recv().is_err());
        let guard = processing
            .observations
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert!(!processing.observe(0, timing(3)));
        drop(guard);
        assert!(processing.observe(0, timing(3)));
        receive(&queue, &mut changes, timing(3));
        assert_eq!(take(&mut changes).snapshot, [Some(timing(3))]);
    }

    #[test]
    fn an_observation_wakes_a_realtime_worker() {
        let (processing, queue, mut changes) = setup();
        let ring = Ring::new(RingDescriptor {
            control: 1,
            first_lane: 2,
            lanes: 3,
            config: SlotConfig {
                sample_format: SampleFormat::F32,
                max_frames: 64,
                input_channels: 2,
                output_channels: 2,
                event_slots: 0,
            },
        })
        .unwrap();
        let control = ring.control();
        processing.set_bell(Some(Arc::clone(&control)));
        let rung = control.bell_count();
        assert!(processing.observe(0, timing(1)));
        assert_eq!(control.bell_count(), rung + 1);
        // An unchanged timing queues nothing and wakes nothing.
        assert!(processing.observe(0, timing(1)));
        assert_eq!(control.bell_count(), rung + 1);
        receive(&queue, &mut changes, timing(1));
    }

    #[test]
    fn changed_slots_discard_the_timings_kept_under_their_old_numbers() {
        let (processing, queue, changes) = setup();
        let mut pipeline = Pipeline {
            changes,
            ..Default::default()
        };
        pipeline.changes.observe(0, timing(1));
        pipeline.changes.observe(1, timing(2));
        pipeline.changes.observe(2, timing(3));
        pipeline.apply(&mut Command::Slots(Vec::new()));
        let batch = take(&mut pipeline.changes);
        assert!(batch.changes.is_empty());
        assert!(batch.snapshot.is_empty());
        // The slot that now has number 0 is told again, even with the timing slot 0 had.
        assert!(processing.observe(0, timing(1)));
        receive(&queue, &mut pipeline.changes, timing(1));
        let batch = take(&mut pipeline.changes);
        assert_eq!(batch.changes.len(), 1);
        assert_eq!(batch.snapshot, [Some(timing(1))]);
    }

    #[test]
    fn loading_a_new_chain_discards_the_previous_timing_cache() {
        let (processing, queue, changes) = setup();
        let mut pipeline = Pipeline {
            changes,
            ..Default::default()
        };
        pipeline.changes.observe(0, timing(1));
        pipeline.apply(&mut Command::Load(Box::default()));
        assert!(processing.observe(0, timing(1)));
        receive(&queue, &mut pipeline.changes, timing(1));
        assert_eq!(take(&mut pipeline.changes).changes.len(), 1);
    }

    /// The preparation of a chain of `slots` slots whose timings are all `timing(1)`.
    fn prepare(slots: usize, change_room: Room) -> Command {
        Command::Prepare(Box::new(Prepare {
            processors: None,
            prepared: None,
            transport: None,
            audio_config: None,
            alignment: None,
            events: None,
            parameters: Vec::new(),
            timings: vec![timing(1); slots],
            change_room,
            host_bypass: Default::default(),
        }))
    }

    fn pipeline() -> Pipeline {
        let (_processing, _queue, changes) = setup();
        let mut pipeline = Pipeline {
            changes,
            ..Default::default()
        };
        pipeline.apply(&mut Command::Load(Box::default()));
        pipeline
    }

    #[test]
    fn the_processing_thread_keeps_timings_in_the_room_the_main_thread_gave() {
        let mut pipeline = pipeline();
        let mut slots = Slots::default();
        let mut prepare = prepare(3, slots.room(3));
        let mut changes = Command::Changes(slots.batch());
        let (_, counts) = allocation::measure(|| {
            pipeline.apply(&mut prepare);
            pipeline.changes.observe(2, timing(2));
            pipeline.apply(&mut changes);
        });
        assert_eq!(counts.requests(), 0);
        let Command::Changes(batch) = changes else {
            unreachable!()
        };
        assert_eq!(batch.changes.len(), 3);
        assert_eq!(
            batch.snapshot,
            [Some(timing(1)), Some(timing(1)), Some(timing(2))]
        );
        assert_eq!(
            *pipeline
                .changes
                .observations
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            batch.snapshot
        );
    }

    #[test]
    fn a_batch_takes_the_timings_of_a_chain_prepared_before_with_more_slots() {
        let mut pipeline = pipeline();
        let mut slots = Slots::default();
        pipeline.apply(&mut prepare(3, slots.room(3)));
        pipeline.apply(&mut prepare(1, slots.room(1)));
        let mut changes = Command::Changes(slots.batch());
        let (_, counts) = allocation::measure(|| pipeline.apply(&mut changes));
        assert_eq!(counts.requests(), 0);
        let Command::Changes(batch) = changes else {
            unreachable!()
        };
        assert_eq!(batch.snapshot, [Some(timing(1)); 3]);
    }
}
