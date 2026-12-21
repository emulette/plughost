use super::*;
use plughost_core::{Diagnostic, DiagnosticBatch, DiagnosticSeverity, ParameterEventBatch};

impl Plugin {
    /// Takes the controller's notifications, after delivering the values the processing thread
    /// handed back and reading a changed parameter list again.
    pub(crate) fn take_parameter_events(&mut self) -> ParameterEventBatch {
        self.sync_controller();
        self.parameter_cache();
        let batch = self.handler.events.take();
        // The plugin changed its values itself; the processing side takes them again.
        if batch.resync_required || batch.events.contains(&ParameterEvent::ValuesChanged) {
            self.seed_held_values();
        }
        batch
    }

    /// Reports output events the plugin produced that have no MIDI 1.0 form, the MIDI system
    /// messages it was sent, which VST3 has no event for, the packets it was sent that reached it
    /// in no form, and the live MIDI controllers its MIDI learn had no room for; none is
    /// delivered.
    pub(crate) fn take_diagnostics(&self) -> DiagnosticBatch {
        let unlearned = self
            .midi_learn
            .as_ref()
            .map_or(0, |learn| learn.queue.take_dropped());
        let learn = (unlearned > 0).then(|| {
            Diagnostic::new(
                DiagnosticSeverity::Warning,
                super::super::errors::midi_learn_dropped(unlearned),
                Some(self.info.id.clone()),
                None,
                None,
                false,
            )
        });
        DiagnosticBatch::new(
            self.handler
                .undelivered
                .take(Some(&self.info.id))
                .chain(learn)
                .collect(),
            0,
        )
    }
}
