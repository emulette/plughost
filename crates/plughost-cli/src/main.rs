//! The `plughost` command: scans, checks, edits, plays, renders and analyzes with VST3, CLAP, and
//! Audio Unit plugins, each in a helper process, from a terminal or an MCP client. This executable is also that helper: the plughost library
//! marks the helpers it starts, and a helper start runs only the helper.

#![warn(clippy::unwrap_used)]

mod analyze;
mod catalog;
mod check;
mod devices;
mod edit;
mod errors;
mod json;
mod mcp;
mod open;
mod params;
mod playback;
mod preset;
mod render;
mod report;
mod run;
#[cfg(test)]
mod schema;
mod screenshot;
mod signals;
mod state;
mod target;

use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "plughost", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check that each class of a plugin loads, processes at six sample rates, reports its latency,
    /// restores its state and opens its editor, and with `--compare` that it matches another build
    Check(check::Arguments),
    /// Open a plugin's editor to look at and operate, with nothing playing, until its window
    /// closes, Enter, or `--seconds`; `--state` restores and saves the plugin's state
    Edit(edit::Arguments),
    /// Play a plugin through an audio device with its editor open, reload it when it is built
    /// again, and save its state to a file when Enter, or `--seconds`, ends the run
    Run(run::Arguments),
    /// List the audio devices and the MIDI ports, by the names and IDs `run` takes
    Devices(devices::Arguments),
    /// Render a WAV file through an effect into another WAV file, converted to the plugin's sample
    /// rate and back, aligned with the input and with the plugin's tail after it, play a MIDI
    /// file through an instrument into a WAV file, or render the files a `--job` file names
    Render(render::Arguments),
    /// Scan the plugins in the platform's plugin folders, or in the folders given, loading each
    /// new or changed bundle in a helper, and keep what each holds in the scan cache
    Scan(catalog::ScanArguments),
    /// List the plugin classes the scan cache and the bundles' metadata name, without loading
    /// plugin code
    List(catalog::ListArguments),
    /// List a plugin's parameters with their values, read the ones named, and write values,
    /// keeping them in the chain definition or the state file
    Params(params::Arguments),
    /// Load a plugin's state from a state file, or save it to one
    State(state::Arguments),
    /// List a plugin's factory and user presets, select one, load or save a native preset file,
    /// and save the state that results
    Preset(preset::Arguments),
    /// Measure a WAV file's loudness and peaks, null it against another, and measure a plugin's
    /// latency, its aliasing and the time it takes to process silence
    Analyze(analyze::Arguments),
    /// Open a plugin's editor and save a picture of its window as a PNG file
    Screenshot(screenshot::Arguments),
    /// Serve the commands as the tools of a Model Context Protocol server on stdin and stdout,
    /// with plugins and chain definitions kept open as handles
    Mcp(mcp::Arguments),
}

impl Command {
    /// The schema of the command's JSON output, and whether it keeps to it, when it prints JSON
    /// and reports its failures in it. `check`'s report, whose schema promises its fields, leaves
    /// its failures to stderr.
    fn json_output(&self) -> Option<json::Output> {
        let (name, json) = match self {
            Command::Check(_) => ("check", false),
            Command::Mcp(_) => ("mcp", false),
            Command::Edit(arguments) => ("edit", arguments.json),
            Command::Run(arguments) => ("run", arguments.json),
            Command::Devices(arguments) => ("devices", arguments.json),
            Command::Render(arguments) => ("render", arguments.json),
            Command::Scan(arguments) => ("scan", arguments.json),
            Command::List(arguments) => ("list", arguments.json),
            Command::Params(arguments) => ("params", arguments.json()),
            Command::State(arguments) => ("state", arguments.json()),
            Command::Preset(arguments) => ("preset", arguments.json()),
            Command::Analyze(arguments) => ("analyze", arguments.json()),
            Command::Screenshot(arguments) => ("screenshot", arguments.json()),
        };
        json.then(|| output_of(name)).flatten()
    }
}

/// The frame of the JSON output of the command `name`, its result's and its failure's; `None` for
/// `check`, whose report has no failure object.
fn output_of(name: &str) -> Option<json::Output> {
    match name {
        "edit" => Some(edit::OUTPUT),
        "run" => Some(run::OUTPUT),
        "devices" => Some(devices::OUTPUT),
        "render" => Some(render::OUTPUT),
        "scan" => Some(catalog::SCAN_OUTPUT),
        "list" => Some(catalog::LIST_OUTPUT),
        "params" => Some(params::OUTPUT),
        "state" => Some(state::OUTPUT),
        "preset" => Some(preset::OUTPUT),
        "analyze" => Some(analyze::OUTPUT),
        "screenshot" => Some(screenshot::OUTPUT),
        _ => None,
    }
}

/// How a command ended, as its exit code: 0 when everything passed, 1 when an item failed, or
/// with `check --strict` warned, and 2 when the command could not run, which with `--json` of a
/// command other than `check` prints an `error` object. `run` fails, after it saves the state, when the
/// output device stops during the run or no new helper can replace one that crashed or stalled.
pub enum Exit {
    Passed,
    Failed,
}

/// A failure that keeps a command from running at all.
#[derive(Debug)]
pub struct ToolError(String);

impl ToolError {
    pub fn new(message: &str, error: &dyn std::error::Error) -> ToolError {
        ToolError(format!("{message}: {}", describe(error)))
    }

    pub fn message(message: String) -> ToolError {
        ToolError(message)
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The error followed by each cause; plughost errors keep the native reason in `source()`.
pub fn describe(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text = format!("{text}: {error}");
        cause = error.source();
    }
    text
}

/// Runs `command`, with this executable as the helper, printing to `out`.
fn execute(helper: &Path, command: &Command, out: &mut dyn Write) -> Result<Exit, ToolError> {
    match command {
        Command::Check(arguments) => check::run(helper, arguments, out),
        Command::Edit(arguments) => edit::edit(helper, arguments, out),
        Command::Run(arguments) => run::run(helper, arguments, out),
        Command::Devices(arguments) => devices::list(arguments, out),
        Command::Render(arguments) => render::render(helper, arguments, out),
        Command::Scan(arguments) => catalog::scan(helper, arguments, out),
        Command::List(arguments) => catalog::list(helper, arguments, out),
        Command::Params(arguments) => params::params(helper, arguments, out),
        Command::State(arguments) => state::state(helper, arguments, out),
        Command::Preset(arguments) => preset::preset(helper, arguments, out),
        Command::Analyze(arguments) => analyze::analyze(helper, arguments, out),
        Command::Screenshot(arguments) => screenshot::screenshot(helper, arguments, out),
        Command::Mcp(_) => mcp::serve(helper),
    }
}

/// The path that helpers start from: this executable. On Linux it is the link that a new process
/// has to the program it comes from, which stays this one while an update replaces its file, whose
/// helper may speak another version of the protocol, or after the file is deleted.
fn this_executable() -> io::Result<PathBuf> {
    if cfg!(target_os = "linux") {
        return Ok(PathBuf::from("/proc/self/exe"));
    }
    std::env::current_exe()
}

/// Gives a helper, which the system names after the link in [`this_executable`], the command's name.
#[cfg(target_os = "linux")]
fn name_process() {
    // SAFETY: the name ends with a null and has the 16 bytes at most that the call reads.
    unsafe { libc::prctl(libc::PR_SET_NAME, c"plughost".as_ptr()) };
}

#[expect(
    clippy::disallowed_methods,
    reason = "the command prints its output and errors on standard output and error"
)]
fn main() -> ExitCode {
    #[cfg(unix)]
    signals::follow_children();
    if plughost_helper::started_as_helper() {
        #[cfg(unix)]
        signals::leave_to_command();
        #[cfg(target_os = "linux")]
        name_process();
        return plughost_helper::run();
    }
    let cli = Cli::parse();
    let result = this_executable()
        .map_err(|error| {
            ToolError::new(
                "could not find this executable to start helpers with",
                &error,
            )
        })
        .and_then(|helper| execute(&helper, &cli.command, &mut io::stdout()));
    match result {
        Ok(Exit::Passed) => ExitCode::SUCCESS,
        Ok(Exit::Failed) => ExitCode::FAILURE,
        Err(error) => {
            let _ = writeln!(io::stderr(), "plughost: {error}");
            if let Some(output) = cli.command.json_output() {
                let _ = json::write_error(output, &error.to_string(), &mut io::stdout().lock());
            }
            ExitCode::from(2)
        }
    }
}
