//! Timing a plugin announced to the main thread is read there and published at the next tick,
//! without waiting for the processing engine; nothing reads timing at a cadence.
use plughost_core::PluginTiming;

use super::{Caller, Host};

/// A slot's timing read on the main thread that the processing worker has not taken yet.
#[derive(Clone, Default)]
pub(super) struct Unpublished(Option<PluginTiming>);

impl Unpublished {
    /// Keeps `timing` for the next tick to publish.
    pub(super) fn keep(&mut self, timing: PluginTiming) {
        self.0 = Some(timing);
    }

    /// Publishes what the plugin announced, or else what an earlier tick could not publish;
    /// keeps it for the next tick when the worker cannot take it now.
    fn run(
        &mut self,
        read: impl FnOnce() -> Option<PluginTiming>,
        submit: impl FnOnce(PluginTiming) -> bool,
    ) {
        let kept = self.0.take();
        if let Some(timing) = read().or(kept)
            && !submit(timing)
        {
            self.0 = Some(timing);
        }
    }
}

impl Host {
    pub(super) fn observe_timing(&mut self) {
        if self.audio_config.is_none() {
            return;
        }
        for (slot, (plugin, unpublished)) in self
            .slots
            .iter()
            .zip(&mut self.unpublished_timings)
            .enumerate()
        {
            unpublished.run(
                || {
                    let _call = self.calls.enter(Caller::Main, slot);
                    plugin.poll_timing()
                },
                |timing| self.processing.observe(slot, timing),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plughost_core::render::Tail;
    use std::cell::Cell;

    #[test]
    fn a_tick_publishes_only_what_was_announced_and_retries_what_the_worker_refused() {
        let mut unpublished = Unpublished::default();
        let submitted = Cell::new(0);
        let announced = PluginTiming::new(0, Tail::Samples(16));
        // Nothing announced, nothing kept: nothing to publish.
        unpublished.run(|| None, |_| panic!("published unannounced timing"));
        // The worker's queue is full; the next tick publishes it without a new announcement.
        unpublished.run(|| Some(announced), |_| false);
        unpublished.run(
            || None,
            |timing| {
                assert_eq!(timing, announced);
                submitted.set(submitted.get() + 1);
                true
            },
        );
        unpublished.run(|| None, |_| panic!("published twice"));
        assert_eq!(submitted.get(), 1);
    }

    #[test]
    fn a_timing_the_chain_read_but_could_not_publish_is_published_at_the_next_tick() {
        let mut unpublished = Unpublished::default();
        let read = PluginTiming::new(64, Tail::Infinite);
        unpublished.keep(read);
        let published = Cell::new(None);
        unpublished.run(
            || None,
            |timing| {
                published.set(Some(timing));
                true
            },
        );
        assert_eq!(published.get(), Some(read));
    }

    #[test]
    fn a_timing_announced_after_one_kept_replaces_it() {
        let mut unpublished = Unpublished::default();
        let kept = PluginTiming::new(64, Tail::Infinite);
        let announced = PluginTiming::new(128, Tail::Samples(16));
        unpublished.keep(kept);
        let published = Cell::new(None);
        unpublished.run(
            || Some(announced),
            |timing| {
                published.set(Some(timing));
                true
            },
        );
        assert_eq!(published.get(), Some(announced));
        unpublished.run(|| None, |_| panic!("published the timing it replaced"));
    }
}
