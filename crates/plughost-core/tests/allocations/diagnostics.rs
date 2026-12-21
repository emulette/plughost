//! Recording a diagnostic allocates nothing, so that the processing thread and plugins' audio
//! callbacks can record them.
use plughost_core::internal::DiagnosticBuffer;
use plughost_core::{DiagnosticSeverity, FailureKind, PluginFormat, PluginId};

#[test]
fn recording_a_diagnostic_allocates_nothing() {
    let buffer = DiagnosticBuffer::for_plugin(PluginId::new(PluginFormat::Clap, "plugin"));
    let message = "a message the plugin logged".repeat(100);
    for _ in 0..2 {
        let made = super::requests(|| {
            for slot in 0..10 {
                buffer.record(DiagnosticSeverity::Info, &message, Some(slot), None);
                buffer.record_count(
                    DiagnosticSeverity::Warning,
                    |count| format!("{count} events"),
                    7,
                    Some(slot),
                    Some(FailureKind::Processing),
                );
            }
        });
        assert_eq!(made, 0);
        // Taken, the records leave the buffer's room to be used again; what they hold is the
        // unit tests'.
        drop(buffer.take());
    }
}
