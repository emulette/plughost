//! `plughost edit`: opens a plugin's editor to look at and operate, with nothing playing. The
//! plugin is prepared as in a host that is stopped, and processes no audio. Closing the editor's
//! window, Enter or `--seconds` ends it; with `--state`, a state file restores the plugin when it
//! exists and takes the plugin's state at the end.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use plughost::{Chain, ChainSlot, PluginKind, ProcessMode, SpawnOptions};

use crate::errors::{CHAIN, EDITOR, NO_CLASS, SCAN_FAILED};
use crate::target::{Dialogs, Discovery, Target, discover};
use crate::{Exit, ToolError, check, state};

/// The rate the plugin is prepared at.
const RATE: f64 = 48_000.0;
/// The largest block the plugin is prepared for.
const BLOCK: usize = 512;
/// How often the command looks whether the editor's window is still open.
const LOOK_EVERY: Duration = Duration::from_millis(200);

#[derive(clap::Args)]
pub struct Arguments {
    /// A `.vst3`, `.clap`, or `.component` bundle, or `au:<class ID>` for a registered Audio Unit
    target: Target,
    /// Open the class with this ID; the first class otherwise
    #[arg(long, value_name = "ID")]
    class: Option<String>,
    /// State file restored when it exists and saved at the end, as `run` saves it; no state is
    /// read or saved without one
    #[arg(long, value_name = "FILE")]
    state: Option<PathBuf>,
    /// Keep the editor and the windows its plugin opens in front of other applications'
    /// windows, which would stop it drawing were they to cover it
    #[cfg(target_os = "macos")]
    #[arg(long)]
    keep_in_front: bool,
    /// End after this many seconds, as closing the editor's window does; closing it, or Enter,
    /// still ends it before
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u32).range(1..))]
    seconds: Option<u32>,
}

fn chain_error(error: &plughost::Error) -> ToolError {
    ToolError::new(CHAIN, error)
}

pub fn edit(helper: &Path, arguments: &Arguments, out: &mut dyn Write) -> Result<Exit, ToolError> {
    let discovery = discover(
        helper,
        &arguments.target,
        arguments.class.as_deref(),
        None,
        Dialogs::Answered,
    )?;
    let classes = match discovery {
        Discovery::Found(classes) => classes,
        Discovery::Failed(detail) => {
            return Err(ToolError::message(format!("{SCAN_FAILED}: {detail}")));
        }
    };
    let count = classes.len();
    let (plugin, info) = classes
        .into_iter()
        .next()
        .ok_or_else(|| ToolError::message(NO_CLASS.to_owned()))?;
    let (slot, restored) = match &arguments.state {
        Some(path) => state::slot(&plugin, path)?,
        None => (ChainSlot::new(plugin.clone()), false),
    };

    let mut chain = Chain::spawn(helper, &[slot], &SpawnOptions::default())
        .map_err(|error| chain_error(&error))?;
    let (input, output) = check::main_layouts(&mut chain, info.kind == PluginKind::Instrument)
        .map_err(|error| chain_error(&error))?;
    let mut config = chain
        .main_bus_config(RATE, BLOCK, input, &[output])
        .map_err(|error| chain_error(&error))?;
    config.mode = ProcessMode::Realtime;
    chain
        .prepare_audio(&config)
        .map_err(|error| chain_error(&error))?;

    let mut lines = vec![format!(
        "{} | {} | {}",
        info.name,
        info.vendor,
        plugin.id().class_id()
    )];
    if count > 1 {
        lines.push(format!(
            "the first of {count} classes; choose another with --class"
        ));
    }
    if let Some(path) = arguments.state.as_ref().filter(|_| restored) {
        lines.push(format!("state restored from {}", path.display()));
    }
    #[cfg(target_os = "macos")]
    if arguments.keep_in_front
        && let Err(error) = chain.keep_editors_in_front()
    {
        lines.push(format!(
            "editor not kept in front: {}",
            crate::describe(&error)
        ));
    }
    chain
        .open_editor(0)
        .map_err(|error| ToolError::new(EDITOR, &error))?;
    lines.push(format!(
        "editor open, prepared at {RATE} Hz with nothing playing"
    ));
    let end = match &arguments.state {
        Some(path) => format!(" and save the state to {}", path.display()),
        None => String::new(),
    };
    lines.push(match arguments.seconds {
        Some(seconds) => format!(
            "ending after {seconds} seconds, or when the editor's window closes or on Enter{end}"
        ),
        None => format!("close the editor's window or press Enter to end{end}"),
    });
    for line in lines {
        let _ = writeln!(out, "{line}");
    }
    let _ = out.flush();

    let closed = wait(&mut chain, arguments.seconds)?;
    if closed {
        let _ = writeln!(out, "the editor's window closed");
    } else {
        chain.close_editor(0).map_err(|error| chain_error(&error))?;
    }
    if let Some(path) = &arguments.state {
        let saved = if state::save(&mut chain, path)? {
            format!("state saved to {}", path.display())
        } else {
            "the plugin saves no state; no state file written".to_owned()
        };
        let _ = writeln!(out, "{saved}");
    }
    Ok(Exit::Passed)
}

/// Waits until the editor's window closes, a line comes on stdin, or `seconds` pass, and says
/// whether the window closed. Input that ends without a line, as from a script or an agent that
/// opens the editor for someone, leaves the editor open.
fn wait(chain: &mut Chain, seconds: Option<u32>) -> Result<bool, ToolError> {
    let (enter, entered) = mpsc::channel();
    std::thread::spawn(move || {
        let read = std::io::stdin().lock().read_line(&mut String::new());
        if matches!(read, Ok(length) if length > 0) {
            let _ = enter.send(());
        }
    });
    let end = seconds.map(|seconds| Instant::now() + Duration::from_secs(seconds.into()));
    loop {
        let wait = end.map_or(LOOK_EVERY, |end| {
            end.saturating_duration_since(Instant::now())
                .min(LOOK_EVERY)
        });
        match entered.recv_timeout(wait) {
            Ok(()) => return Ok(false),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(wait),
        }
        if end.is_some_and(|end| Instant::now() >= end) {
            return Ok(false);
        }
        if !chain.editor_open(0).map_err(|error| chain_error(&error))? {
            return Ok(true);
        }
    }
}
