//! Messages of the failures the command reports.

pub const NO_CLASS: &str = "the target has no plugin class";
pub const WRITE: &str = "could not write the report";
pub const LATENCY_TOO_LONG: &str = "the plugin reports a latency longer than a render makes up for";
pub const SCAN_FAILED: &str = "scanning the target failed";
pub const CHAIN: &str = "the plugin's chain failed";
pub const DEVICE: &str = "the output device failed";
pub const EDITOR: &str = "could not open the plugin's editor";
#[cfg(target_os = "macos")]
pub const NOT_IN_FRONT: &str = "editor not kept in front";
pub const STATE_READ: &str = "could not read the state file";
pub const FACTORY_PRESET: &str = "the plugin has no single factory preset named";
pub const STATE_OTHER_PLUGIN: &str = "the state file belongs to another plugin";
pub const INPUT_FILE: &str = "could not read the input file";
pub const RENDER: &str = "rendering the file failed";
pub const NO_TARGET_OR_CHAIN: &str = "give a target or --chain";
pub const FOLDERS_WITHOUT_PLUGIN: &str =
    "--class, --folder and --cache find a plugin: give a target or --chain";
pub const COMPATIBLE: &str = "name a replaced class's parameter as <class ID>:<parameter ID>, the class ID 32 hexadecimal digits";
pub const PARAMETER: &str = "the plugin has no such parameter";
pub const PARAMETER_SETTING: &str =
    "give PARAMETER=VALUE, the value from 0 to 1, plain:<value> or text:<text>";
pub const FOLDERS_WITHOUT_CHAIN: &str =
    "--folder and --cache find a chain definition's plugin: give --chain";
pub const CHAIN_FILE: &str = "could not read the chain definition";
pub const NO_EDITOR_WINDOW: &str = "the editor is not open in a window of the helper";
pub const TIME_SIGNATURE: &str = "the time signature must be <beats>/<note value>, with beats above zero and a note value that is a power of two";
pub const SCREENSHOT: &str = "could not take a picture of the editor's window";
pub const PNG_WRITE: &str = "could not write the PNG file";
pub const MCP_SERVE: &str = "the MCP server could not serve on stdin and stdout";
