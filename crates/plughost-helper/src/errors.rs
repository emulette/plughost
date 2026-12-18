use std::io::Write;

pub const USAGE: &str = "usage: <scan|host> <socket> <hexadecimal token> <parent pid>";
#[cfg(unix)]
pub const PROCESS_SCOPE: &str =
    "the helper must run in its own process group with its application parent";
pub const CONNECT: &str = "the helper lost its connection to the application";
pub const WRONG_MODE: &str = "the request does not belong to this helper mode";
pub const PROGRAM_DATA_UNSUPPORTED: &str =
    "only a VST3 plugin's factory programs have data a host can take or give";
pub const UNLISTED_PROGRAM: &str = "the plugin does not list the factory program";
pub const USER_PRESETS_UNSUPPORTED: &str = "only an Audio Unit keeps user presets of its own";
pub const LATENCY_OVERFLOW: &str = "the chain latency exceeds the supported sample count";
#[cfg(target_os = "macos")]
pub const NOT_MAIN_THREAD: &str = "editors can only open on the helper's main thread";
pub const EXTENSION_EDITOR: &str =
    "the editor runs in its Audio Unit extension's process, which a remote editor cannot reach";
pub const NO_DISPLAY: &str = "the helper's session has no display to open an editor on";
pub const NOT_REMOTE: &str = "remote editors need a chain started in remote mode";
pub const IN_FRONT_IN_REMOTE: &str =
    "a helper in remote mode places its windows itself; keeping them in front is for local editors";
pub const IN_FRONT_ON_WINDOWS: &str = "keeping editors in front is available on macOS only";
#[cfg(not(target_os = "macos"))]
pub const AUDIO_UNITS_MACOS: &str = "Audio Unit bundles load on macOS only";
pub const LOCAL_EDITOR_IN_REMOTE: &str =
    "a chain started in remote mode opens editors only as remote editors";
#[cfg(target_os = "macos")]
pub const RUN_LOOP_SOURCE: &str = "Core Foundation could not create a run loop source";
#[cfg(target_os = "macos")]
pub const RUN_LOOP_OBSERVER: &str = "Core Foundation could not create a run loop observer";
#[cfg(target_os = "macos")]
pub const RUN_LOOP_TIMER: &str = "Core Foundation could not create a run loop timer";
#[cfg(target_os = "macos")]
pub const MAIN_RUN_LOOP: &str = "the process has no main run loop";
#[cfg(target_os = "macos")]
pub const MACHINE_MOUSE: &str = "the application has no accessibility access, so the machine's own mouse still reaches remote editors under it";
#[cfg(target_os = "macos")]
pub const UNBOUND_CURSOR: &str = "a library the plugin loaded keeps calling the machine's cursor functions: its cursor warps and hiding reach the machine's cursor";
#[cfg(target_os = "macos")]
pub const FLOATING_REMOTE: &str =
    "the editor draws only in its own window, which a remote editor cannot place in its region";
#[cfg(target_os = "windows")]
pub const EDITOR_WINDOW: &str = "could not create or resize the editor window";
#[cfg(target_os = "windows")]
pub const COM_INIT: &str = "could not initialize the helper's COM apartment";

/// A routing with an audio source or channel adaptation this helper cannot process.
pub const ROUTING_UNSUPPORTED: &str =
    "the routing uses an audio source or channel adaptation this helper cannot process";

/// A sample format this helper cannot process, which preparation reports.
pub fn sample_format() -> plughost_core::Failure {
    plughost_core::Failure::new(
        plughost_core::FailureKind::InvalidInput,
        plughost_core::InputError::AudioSampleFormat.to_string(),
    )
}

/// Reports a startup failure. The helper has no connection to report it over, and standard error
/// is the one place a developer running it by hand will look.
pub fn report(message: &str) {
    let _ = writeln!(std::io::stderr(), "plughost helper: {message}");
}

pub const AUDIO_NEGOTIATION: &str =
    "native bus activation or layout does not match the requested configuration";
pub const AUDIO_LATENCY_CHANGED: &str =
    "native latency or audio topology changed; prepare the routed chain again before processing";

pub const EVENT_PORT_PLAN: &str = "a prepared plugin does not list an event port its routing uses";
pub const REPLACEMENT_ROUTING: &str = "the change gives the plugin other audio buses or event ports than the prepared chain routes; prepare the chain again to use them";
pub const EVENT_RESYNC: &str = "processing stopped after events exceeded a block's budget; reset the chain before processing again";

/// The warning for `count` events a slot's block left out because a block's room was full.
pub fn refused_events(count: u64) -> String {
    format!("{count} events were left out because a block's event room was full")
}

pub const ALIGNMENT_STORAGE: &str =
    "could not reserve the chain's alignment delays within MAX_ALIGNMENT_BYTES";

pub const HOST_BYPASS_LAYOUT: &str = "host bypass needs the slot's main input and main output active, in the same layout or mono and stereo";
pub const HOST_BYPASS_STORAGE: &str = "host bypass needs a delay as long as the slot's latency, which MAX_ALIGNMENT_BYTES leaves no room for; turn it on before preparing the chain";

pub const REALTIME_RUNNING: &str =
    "the request is refused while the realtime endpoint runs; stop it first";
pub const REALTIME_NOT_INSTALLED: &str = "no realtime endpoint is installed for the prepared chain";
pub const REALTIME_NOT_RUNNING: &str = "the realtime endpoint is not running";
pub const REALTIME_RING: &str = "the realtime ring does not match the prepared chain's precision, channels, block size or event output slots";
pub const SHARED_EVENT_SLOTS: &str =
    "the shared audio slots do not hold one output event region per event output slot";
#[cfg(target_os = "macos")]
pub const REALTIME_TIME_CONSTRAINT: &str =
    "the realtime worker did not get the time-constraint policy and runs at its default priority";
#[cfg(target_os = "macos")]
pub const REALTIME_WORKGROUP: &str = "the realtime worker could not join a workgroup interval";
#[cfg(target_os = "linux")]
pub const REALTIME_SCHEDULE: &str = "the realtime worker got a realtime policy neither from RLIMIT_RTPRIO nor from rtkit and runs at its default priority";
#[cfg(windows)]
pub const REALTIME_MMCSS: &str =
    "the realtime worker could not join the MMCSS Pro Audio task and runs at its default priority";
