use std::io::Write;

#[cfg(unix)]
pub(crate) const PROCESS_SCOPE: &str =
    "the helper must run in its own process group with its application parent";
pub(crate) const CONNECT: &str = "the helper lost its connection to the application";
pub(crate) const WRONG_MODE: &str = "the request does not belong to this helper mode";
#[cfg(target_os = "macos")]
pub(crate) const NOT_MAIN_THREAD: &str = "editors can only open on the helper's main thread";
pub(crate) const EXTENSION_EDITOR: &str =
    "the editor runs in its Audio Unit extension's process, which a remote editor cannot reach";
pub(crate) const NO_DISPLAY: &str = "the helper's session has no display to open an editor on";
pub(crate) const NOT_REMOTE: &str = "remote editors need a chain started in remote mode";
pub(crate) const LOCAL_EDITOR_IN_REMOTE: &str =
    "a chain started in remote mode opens editors only as remote editors";
#[cfg(target_os = "macos")]
pub(crate) const RUN_LOOP_SOURCE: &str = "Core Foundation could not create a run loop source";
#[cfg(target_os = "macos")]
pub(crate) const MAIN_RUN_LOOP: &str = "the process has no main run loop";
#[cfg(target_os = "macos")]
pub(crate) const FLOATING_REMOTE: &str =
    "the editor draws only in its own window, which a remote editor cannot place in its region";

/// A sample format this helper cannot process, which preparation reports.
pub(crate) fn sample_format() -> plughost_core::Failure {
    plughost_core::Failure::new(
        plughost_core::FailureKind::InvalidInput,
        plughost_core::InputError::AudioSampleFormat.to_string(),
    )
}

/// Reports a startup failure. The helper has no connection to report it over, and standard error
/// is the one place a developer running it by hand will look.
#[expect(
    clippy::disallowed_methods,
    reason = "before the helper connects, standard error is its only output"
)]
pub(crate) fn report(message: &str) {
    let _ = writeln!(std::io::stderr(), "plughost helper: {message}");
}

pub(crate) const EVENT_PORT_PLAN: &str =
    "a prepared plugin does not list an event port its routing uses";

/// The warning for `count` events a slot's block left out because a block's room was full.
pub(crate) fn refused_events(count: u64) -> String {
    format!("{count} events were left out because a block's event room was full")
}

pub(crate) const HOST_BYPASS_LAYOUT: &str = "host bypass needs the slot's main input and main output active, in the same layout or mono and stereo";

pub(crate) const REALTIME_RUNNING: &str =
    "the request is refused while the realtime endpoint runs; stop it first";
