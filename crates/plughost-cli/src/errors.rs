//! Messages of the failures the command reports.

pub const NO_EXECUTABLE: &str = "could not find this executable to start helpers with";
pub const NO_TARGET: &str = "no plugin bundle at";
pub const NO_CLASS: &str = "the target has no plugin class";
pub const NO_SUCH_CLASS: &str = "the target has no class with ID";
pub const NO_AUDIO_UNIT: &str = "no registered Audio Unit has class ID";
pub const SCAN_CRASHED: &str = "the scan helper crashed";
pub const SCAN_CACHE: &str = "could not create a temporary scan cache";
pub const WRITE: &str = "could not write the report";
pub const NO_EDIT_RESTORED: &str = "no edited parameter was restored";
pub const NOT_CLEARED: &str = "reset left audio above the plugin's idle output";
pub const BYPASS_CHANGED: &str = "the host-bypassed output differs from the input";
pub const READ_BACK: &str = "parameters read back other values than written";
pub const LATENCY_TOO_LONG: &str = "the plugin reports a latency longer than a render makes up for";
