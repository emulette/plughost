//! The `plughost` command: checks, edits, plays, and renders with VST3, CLAP, and Audio Unit
//! plugins, each in a helper process. This executable is also that helper: the plughost library
//! marks the helpers it starts, and a helper start runs only the helper.

mod analyze;
mod catalog;
mod check;
mod edit;
mod errors;
mod json;
mod open;
mod params;
mod preset;
mod render;
mod report;
mod run;
#[cfg(test)]
mod schema;
mod screenshot;
mod state;
mod target;

use std::fmt;
use std::io::{self, Write};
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
    /// Check each class of a plugin through its format's API: processing at six sample rates,
    /// latency, state, reset, host bypass, and parameters
    Check(check::Arguments),
    /// Open a plugin's editor to look at and operate, with nothing playing, until its window
    /// closes, Enter, or `--seconds`; `--state` restores and saves the plugin's state
    Edit(edit::Arguments),
    /// Play a plugin through the default output device with its editor open, and save its state
    /// to a file when Enter, or `--seconds`, ends the run
    Run(run::Arguments),
    /// Render a WAV file through an effect into another WAV file, converted to the plugin's sample
    /// rate and back, aligned with the input and with the plugin's tail after it, or play a MIDI
    /// file through an instrument into a WAV file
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
    /// List a plugin's factory presets, select one, load or save a native preset file, and save
    /// the state that results
    Preset(preset::Arguments),
    /// Measure a WAV file's loudness and peaks, null it against another, and measure a plugin's
    /// latency
    Analyze(analyze::Arguments),
    /// Open a plugin's editor and save a picture of its window as a PNG file
    Screenshot(screenshot::Arguments),
}

impl Command {
    /// The schema of the command's JSON output, and whether it keeps to it, when it prints JSON
    /// and reports its failures in it. `check`'s report, whose schema promises its fields, leaves
    /// its failures to stderr.
    fn json_output(&self) -> Option<json::Output> {
        match self {
            Command::Check(_) => None,
            Command::Edit(arguments) => arguments.json.then_some(edit::OUTPUT),
            Command::Run(arguments) => arguments.json.then_some(run::OUTPUT),
            Command::Render(arguments) => arguments.json.then_some(render::OUTPUT),
            Command::Scan(arguments) => arguments.json.then_some(catalog::SCAN_OUTPUT),
            Command::List(arguments) => arguments.json.then_some(catalog::LIST_OUTPUT),
            Command::Params(arguments) => arguments.json().then_some(params::OUTPUT),
            Command::State(arguments) => arguments.json().then_some(state::OUTPUT),
            Command::Preset(arguments) => arguments.json().then_some(preset::OUTPUT),
            Command::Analyze(arguments) => arguments.json().then_some(analyze::OUTPUT),
            Command::Screenshot(arguments) => arguments.json().then_some(screenshot::OUTPUT),
        }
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

fn main() -> ExitCode {
    if plughost_helper::started_as_helper() {
        return plughost_helper::run();
    }
    let cli = Cli::parse();
    let result = std::env::current_exe()
        .map_err(|error| ToolError::new(errors::NO_EXECUTABLE, &error))
        .and_then(|helper| match &cli.command {
            Command::Check(arguments) => check::run(&helper, arguments, &mut io::stdout().lock()),
            Command::Edit(arguments) => edit::edit(&helper, arguments, &mut io::stdout()),
            Command::Run(arguments) => run::run(&helper, arguments, &mut io::stdout()),
            Command::Render(arguments) => {
                render::render(&helper, arguments, &mut io::stdout().lock())
            }
            Command::Scan(arguments) => catalog::scan(&helper, arguments, &mut io::stdout().lock()),
            Command::List(arguments) => catalog::list(&helper, arguments, &mut io::stdout().lock()),
            Command::Params(arguments) => {
                params::params(&helper, arguments, &mut io::stdout().lock())
            }
            Command::State(arguments) => state::state(&helper, arguments, &mut io::stdout().lock()),
            Command::Preset(arguments) => {
                preset::preset(&helper, arguments, &mut io::stdout().lock())
            }
            Command::Analyze(arguments) => {
                analyze::analyze(&helper, arguments, &mut io::stdout().lock())
            }
            Command::Screenshot(arguments) => {
                screenshot::screenshot(&helper, arguments, &mut io::stdout().lock())
            }
        });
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
