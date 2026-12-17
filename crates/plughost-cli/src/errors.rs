//! Messages of the failures the command reports.

pub const NO_EXECUTABLE: &str = "could not find this executable to start helpers with";
pub const NO_TARGET: &str = "no plugin bundle at";
pub const NO_CLASS: &str = "the target has no plugin class";
pub const NO_SUCH_CLASS: &str = "the target has no class with ID";
pub const NO_AUDIO_UNIT: &str = "no registered Audio Unit has class ID";
pub const SCAN_CRASHED: &str = "the scan helper crashed";
pub const WRITE: &str = "could not write the report";
pub const NO_EDIT_RESTORED: &str = "no edited parameter was restored";
pub const NOT_CLEARED: &str = "reset left audio above the plugin's idle output";
pub const NO_AUDIO: &str = "the plugin makes no audio to check; it is checked by its output events";
pub const EVENTS_NOT_DETERMINISTIC: &str =
    "the output events differ between two renders of the same note, each after a reset";
pub const NOT_DETERMINISTIC: &str =
    "the output differs between two renders of the same input, each after a reset";
pub const BYPASS_CHANGED: &str = "the host-bypassed output differs from the input";
pub const BYPASS_NOT_RESTORED: &str =
    "a state saved while the plugin was bypassed restores it unbypassed";
pub const BYPASS_NOT_REPORTED: &str =
    "the new instance the bypassed state was restored into reports no bypass state";
pub const NO_NATIVE_BYPASS: &str = "the plugin has no bypass of its own";
pub const AUDIO_UNIT_BYPASS: &str =
    "an Audio Unit's state does not hold its bypass, which hosts save apart";
pub const EDITOR_SIZE_MISMATCH: &str =
    "the editor reports another size than the one it took from the host";
pub const BLOCK_SIZE_DEPENDENT: &str = "the output depends on the block sizes";
pub const SEQUENCES_NOT_EMPTY: &str = "SEQUENCES is not empty";
pub const AUTOMATION_BLOCK_DEPENDENT: &str =
    "the output depends on the block sizes when a parameter changes within a block";
pub const NON_FINITE: &str = "the plugin output NaN or infinite samples";
pub const TOO_LOUD: &str = "the output peaks at +24 dBFS or above";
pub const DC_OFFSET: &str = "the output has a DC offset";
pub const ENDLESS_OUTPUT: &str = "the output goes on after the reported tail";
pub const NO_PROCESS_STATUS: &str = "only a CLAP plugin returns a process status";
pub const PROCESS_STATUS_BROKEN: &str = "the plugin did not keep to the process status it returned";
pub const CORRUPT_STATE: &str = "a broken state crashed or hung the plugin";
#[cfg(target_os = "macos")]
pub const CORRUPT_STATE_VALUES: &str = "a broken state the plugin seemed to take left parameters without a finite value in their range";
pub const READ_BACK: &str = "parameters read back other values than written";
pub const LATENCY_TOO_LONG: &str = "the plugin reports a latency longer than a render makes up for";
pub const SCAN_FAILED: &str = "scanning the target failed";
pub const SCAN: &str = "scanning the plugin folders failed";
pub const NO_CACHE_DIRECTORY: &str =
    "the platform's cache folder is not known from the environment; give --cache";
pub const NOT_IN_CATALOG: &str =
    "no plugin in the scanned folders has this ID; `plughost scan` finds newly installed ones:";
pub const CHAIN: &str = "the plugin's chain failed";
pub const NO_DEVICE: &str = "no default output device with 32-bit float samples";
pub const DEVICE: &str = "the output device failed";
pub const DEVICE_SILENT: &str = "the output device stopped calling for audio";
pub const DEVICE_REPORTED: &str = "the output device reported";
pub const MIDI_INPUT: &str = "could not open the MIDI input port";
pub const MIDI_OUTPUT: &str = "could not open the MIDI output port";
pub const DEVICE_XRUNS: &str = "output device underruns or overruns in the last second:";
pub const EDITOR: &str = "could not open the plugin's editor";
pub const NO_EDITOR: &str = "no editor";
#[cfg(target_os = "macos")]
pub const NOT_IN_FRONT: &str = "editor not kept in front";
pub const SIZE_NOT_RESTORED: &str = "not restored";
pub const RECOVERY: &str = "recovering the plugin in a new helper failed";
pub const NO_STATE_FILE: &str = "no state file at";
pub const STATE_READ: &str = "could not read the state file";
pub const FACTORY_PRESET: &str = "the plugin has no single factory preset named";
pub const USER_PRESET: &str = "the plugin has no single user preset named";
pub const PRESET_READ: &str = "could not read the preset file";
pub const PRESET_WRITE: &str = "could not write the preset file";
pub const PRESET_IMPORT: &str = "the plugin could not load the preset file";
pub const PRESET_EXPORT: &str = "the plugin could not save a preset file";
pub const PROGRAM_READ: &str = "could not read the program data file";
pub const PROGRAM_WRITE: &str = "could not write the program data file";
pub const PROGRAM_LOAD: &str = "the plugin could not take the program's data";
pub const PROGRAM_SAVE: &str = "the plugin could not save the program's data";
pub const STATE_OTHER_PLUGIN: &str = "the state file belongs to another plugin";
pub const COMPARE_ONE_CLASS: &str =
    "--compare compares one class with others, and the target has several: choose one with --class";
pub const COMPARE_CLASSES: &str = "a target to compare with must hold one class";
pub const COMPARE_SCAN: &str = "the target to compare with could not be scanned";
pub const COMPARE_STATE_OTHER_PLUGIN: &str =
    "the state file belongs to none of the classes checked and compared";
pub const COMPARE_STATE_TWICE: &str =
    "another --compare-state file already belongs to the same class";
pub const COMPARED: &str = "the class compared with";
pub const SHAPES_DIFFER: &str = "the classes take and give different audio";
pub const LATENCIES_DIFFER: &str = "the classes report different latencies";
pub const OUTPUTS_DIFFER: &str =
    "the outputs differ by more than float rounding amplified by a recursive path can make";
pub const STATE_SAVE: &str = "the plugin could not save its state";
pub const STATE_WRITE: &str = "could not write the state file";
pub const STATE_NOT_RESTORED: &str = "the plugin could not restore the state file";
pub const STATE_CHANGED: &str =
    "the restored state changed when saved and restored again, in its parameters and its output";
pub const INPUT_FILE: &str = "could not read the input file";
pub const INPUT_EMPTY: &str = "the input file has no audio to play";
pub const INPUT_CHANNELS: &str = "no layout has the input file's channels:";
pub const LAYOUT_CHANNELS: &str = "the layout does not take the input file's channels:";
pub const UNKNOWN_LAYOUT: &str = "not a layout; one of";
pub const TRACK_COLOR: &str = "not a color: RRGGBB or RRGGBBAA in hexadecimal";
pub const INSTRUMENT_RENDER: &str =
    "an instrument has no audio input to render a WAV file through; give it a .mid or .midi file";
pub const EFFECT_MIDI: &str = "a MIDI file plays through an instrument, not an effect";
pub const WAV_MPE: &str = "--mpe takes the MPE of a .mid or .midi file, not of a WAV file";
pub const WAV_EVENTS: &str = "--events writes the events a plugin outputs while it plays a .mid or .midi file, not a WAV file";
pub const RENDER: &str = "rendering the file failed";
pub const JOB: &str = "could not read the render job";
pub const ARGUMENTS: &str = "give a target, an input and an output, or --job";
pub const NO_TARGET_OR_CHAIN: &str = "give a target or --chain";
pub const ANALYZE_NOTHING: &str = "give --file, a target or --chain";
pub const MEASURE_WITHOUT_PLUGIN: &str =
    "--aliasing and --silence measure a plugin: give a target or --chain";
pub const LOUDNESS: &str = "could not measure the loudness or the true peak";
pub const NULL_MISMATCH: &str = "the files differ in channels or rate";
pub const NULL_CHANNELS: &str = "channels at";
pub const NULL_AND: &str = "Hz and";
pub const NOT_FINITE_FILE: &str = "the file has NaN or infinite samples";
pub const FOLDERS_WITHOUT_PLUGIN: &str =
    "--class, --folder and --cache find a plugin: give a target or --chain";
pub const NO_SLOT: &str = "the chain definition has no slot";
pub const SLOTS_IT_HAS: &str = "of its";
pub const PARAMETER_NAME: &str = "name a parameter by its ID or its title";
pub const COMPATIBLE: &str = "name a replaced class's parameter as <class ID>:<parameter ID>, the class ID 32 hexadecimal digits";
pub const CHAIN_WRITE: &str = "could not write the chain definition";
pub const PARAMETER: &str = "the plugin has no such parameter";
pub const ID_AMONG_INFOS: &str = "`id` finds IDs among `infos`";
pub const PARAMETER_SETTING: &str =
    "give PARAMETER=VALUE, the value from 0 to 1, plain:<value> or text:<text>";
pub const FOLDERS_WITHOUT_JOB: &str =
    "--folder and --cache find a render job's plugins: give --job";
pub const FOLDERS_WITHOUT_CHAIN: &str =
    "--folder and --cache find a chain definition's plugin: give --chain";
pub const CHAIN_FILE: &str = "could not read the chain definition";
pub const CHAIN_SLOTS: &str = "run plays a chain definition of one slot, not";
#[cfg(target_os = "macos")]
pub const FRAMES_NOT_COUNTED: &str = "the editor's frames are not counted";
#[cfg(target_os = "macos")]
pub const FRAMES_RECOVERY: &str =
    "the editor's frames are no longer counted: the recovery closed the editor";
pub const NO_EDITOR_WINDOW: &str = "the editor is not open in a window of the helper";
pub const TEMPO: &str = "the tempo must be a positive number of quarter notes per minute";
pub const TIME_SIGNATURE: &str = "the time signature must be <beats>/<note value>, with beats above zero and a note value that is a power of two";
#[cfg(any(target_os = "macos", windows))]
pub const SCREENSHOT: &str = "could not take a picture of the editor's window";
pub const PNG_WRITE: &str = "could not write the PNG file";
pub const PNG_PATH: &str = "the PNG file's path names no file:";
pub const STATE_RESTORE: &str = "could not restore the plugin's state";
pub const MCP_SERVE: &str = "the MCP server could not serve on stdin and stdout";
pub const MCP_ARGUMENTS: &str = "the arguments are not the command's";
pub const MCP_SESSIONS: &str = "no more chains may be open at once than";
pub const MCP_TASK: &str = "the tool's work ended without a result";
pub const NO_HANDLE: &str = "no open chain has the handle";
pub const MCP_ARGUMENTS_WITH_HANDLE: &str =
    "a call on a handle takes the tool's own fields; `arguments` are for a call without one";
pub const MCP_FIELDS_WITHOUT_HANDLE: &str = "a call without a handle takes the command's options in `arguments`; the tool's other fields need a `handle`";
pub const MCP_NO_SLOT: &str = "the handle's chain has no slot";
pub const MCP_NO_OUT: &str = "a picture of a handle's editor needs `out`, the PNG file to write";
pub const MCP_NO_PROGRAM: &str =
    "loading or saving a handle's program data needs `program`, the program's name";
