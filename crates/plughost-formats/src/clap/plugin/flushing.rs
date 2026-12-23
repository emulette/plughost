//! Parameter delivery between blocks on the thread assigned by CLAP.

use super::parameter_cache::Target;
use super::*;
use plughost_core::internal::ParameterEventBuffer;

impl Plugin {
    /// Delivers queued host edits and any changes the plugin asked to flush.
    pub(super) fn flush(&mut self) {
        let parameters = self.parameter_cache();
        if lock(&self.engine).processor.is_some() {
            self.flush_active();
        } else if let Some(params) = self.shared().extensions().params {
            let mut input = EventBuffer::new();
            take_edits(self.shared(), &parameters, |target, value| {
                input.push(&target.value(0, Pckn::match_all(), value));
            });
            let queue = self.shared().parameter_events.clone();
            if let Some(mut handle) = self.instance.inactive_plugin_handle() {
                deliver(
                    &queue,
                    &parameters,
                    &InputEvents::from_buffer(&input),
                    |input, output| params.flush(&mut handle, input, output),
                );
            }
        }
        self.settle_flushed();
    }

    /// Leaves of the flushed edits only those the plugin ignored for the next block.
    pub(super) fn settle_flushed(&mut self) {
        for edit in self.shared().flushed_edits() {
            let current = ClapId::from_raw(edit.id).and_then(|id| self.native_value(id));
            if !edit.ignored(current) {
                self.shared().forget_edit(edit);
            }
        }
    }

    /// Processes one silent frame, whose output is dropped, when an active plugin ignored a flushed
    /// edit, so that the state about to be saved has it. The plugin's tails and modulation move by
    /// that frame. A realtime stream would sound it, so its next block takes the edits instead,
    /// unless none comes for two of the longest ones. A plugin that waits to be prepared again
    /// keeps them for the first block after.
    pub(super) fn process_ignored_edits(&mut self) -> Result<(), ClapError> {
        let (config, inputs, outputs, realtime) = {
            let engine = lock(&self.engine);
            let Some(prepared) = &engine.prepared else {
                return Ok(());
            };
            let (inputs, outputs) = prepared.block_channels();
            (prepared.config, inputs, outputs, engine.restart_deferred)
        };
        if realtime {
            crate::audio_thread::wait_for_blocks(&config, || !self.shared().has_undelivered());
        }
        if !self.shared().has_undelivered() {
            return Ok(());
        }
        let processed = match config.sample_format {
            SampleFormat::F64 => self.process_silence::<f64>(inputs, outputs),
            _ => self.process_silence::<f32>(inputs, outputs),
        };
        match processed {
            Err(ClapError::RestartRequired) => Ok(()),
            processed => processed,
        }
    }

    fn process_silence<S: plughost_core::Sample>(
        &self,
        inputs: usize,
        outputs: usize,
    ) -> Result<(), ClapError> {
        let silence = [S::default()];
        let input = vec![&silence[..]; inputs];
        let mut output = vec![[S::default()]; outputs];
        let mut output: Vec<&mut [S]> = output.iter_mut().map(|frame| &mut frame[..]).collect();
        let mut produced = plughost_core::Events::for_block();
        let processor = self.processor();
        self.audio.run(|| {
            processor.process(
                &plughost_core::BlockContext::new(1),
                &input,
                &mut output,
                &[],
                &plughost_core::Events::new(),
                &mut produced,
            )
        })
    }

    /// Timing queries use this through a shared borrow. Activation and parameter metadata are
    /// owned by the main thread; its latest cache is also the one used to queue host edits. The
    /// edits go through the prepared input events, which have room for them.
    pub(super) fn flush_active(&self) {
        let shared = self.shared();
        let Some(params) = shared.extensions().params else {
            return;
        };
        let engine = Arc::clone(&self.engine);
        let parameters = Arc::clone(&self.parameters);
        self.audio.run(|| {
            let mut engine = lock(&engine);
            let Engine {
                processor: Some(processor),
                prepared: Some(prepared),
                ..
            } = &mut *engine
            else {
                return;
            };
            let input = &mut prepared.input_events;
            input.clear();
            let mut edits = 0;
            let requested = take_edits(shared, &parameters, |target, value| {
                edits += 1;
                input.parameter(0, target, value);
            });
            // Edits, or a flush the plugin asked for, wake a sleeping plugin, which may sound
            // different from the next block.
            let wakes = requested || edits > 0;
            deliver(
                &shared.parameter_events,
                &parameters,
                &InputEvents::from_buffer(input),
                |input, output| {
                    let _call = crate::float_mode::PluginCall::enter();
                    in_audio_context(|| {
                        params.flush_active(&mut processor.plugin_handle(), input, output)
                    });
                },
            );
            prepared.asleep &= !wakes;
        });
    }
}

/// Takes the queued host edits for a flush, which delivers each at its start, and returns
/// whether the plugin had asked for a flush.
fn take_edits(
    shared: &Shared,
    parameters: &ParameterCache,
    mut push: impl FnMut(Target, f64),
) -> bool {
    let requested = shared.flush_requested.swap(false, Ordering::Relaxed);
    shared.flush_edits(|id, value| {
        if let Some(target) = parameters.target(id) {
            push(target, value);
        }
    });
    requested
}

/// Flushes `input`, queueing the parameter events the plugin outputs.
fn deliver(
    queue: &ParameterEventBuffer,
    parameters: &ParameterCache,
    input: &InputEvents,
    flush: impl FnOnce(&InputEvents, &mut OutputEvents),
) {
    let mut output = events::ParameterOutput { parameters, queue };
    flush(input, &mut OutputEvents::from_buffer(&mut output));
}
