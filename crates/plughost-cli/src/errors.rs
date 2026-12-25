//! Messages of the failures the command reports.

pub(crate) const NO_CLASS: &str = "the target has no plugin class";
pub(crate) const WRITE: &str = "could not write the report";
pub(crate) const LATENCY_TOO_LONG: &str =
    "the plugin reports a latency longer than a render makes up for";
pub(crate) const SCAN_FAILED: &str = "scanning the target failed";
pub(crate) const STALLED: &str = "the plugin stopped responding, as one that waits for an answer to a dialog does, such as a license check: open it with `plughost edit`, which comes to the front, and answer it there";
pub(crate) const CHAIN: &str = "the plugin's chain failed";
pub(crate) const DEVICE: &str = "the audio device failed";
pub(crate) const DEVICES: &str = "could not list the audio devices";
pub(crate) const MICROPHONE_DENIED: &str =
    "the system does not let this program, or the terminal that runs it, use the microphone";
pub(crate) const EDITOR: &str = "could not open the plugin's editor";
#[cfg(target_os = "macos")]
pub(crate) const NOT_IN_FRONT: &str = "editor not kept in front";
pub(crate) const STATE_READ: &str = "could not read the state file";
pub(crate) const FACTORY_PRESET: &str = "the plugin has no single factory preset named";
pub(crate) const STATE_OTHER_PLUGIN: &str = "the state file belongs to another plugin";
pub(crate) const INPUT_FILE: &str = "could not read the input file";
pub(crate) const RENDER: &str = "rendering the file failed";
pub(crate) const NO_TARGET_OR_CHAIN: &str = "give a target or --chain";
pub(crate) const FOLDERS_WITHOUT_PLUGIN: &str =
    "--class, --folder and --cache find a plugin: give a target or --chain";
pub(crate) const COMPATIBLE: &str = "name a replaced class's parameter as <class ID>:<parameter ID>, the class ID 32 hexadecimal digits";
pub(crate) const PARAMETER: &str = "the plugin has no such parameter";
pub(crate) const PARAMETER_SETTING: &str =
    "give PARAMETER=VALUE, the value from 0 to 1, plain:<value> or text:<text>";
pub(crate) const FOLDERS_WITHOUT_CHAIN: &str =
    "--folder and --cache find a chain definition's plugin: give --chain";
pub(crate) const CHAIN_FILE: &str = "could not read the chain definition";
pub(crate) const NO_EDITOR_WINDOW: &str = "the editor is not open in a window of the helper";
pub(crate) const TIME_SIGNATURE: &str = "the time signature must be <beats>/<note value>, with beats above zero and a note value that is a power of two";
pub(crate) const SCREENSHOT: &str = "could not take a picture of the editor's window";
pub(crate) const PNG_WRITE: &str = "could not write the PNG file";
pub(crate) const WAV_WRITE: &str = "could not write the WAV file";
pub(crate) const MCP_SERVE: &str = "the MCP server could not serve on stdin and stdout";
