//! What a command works on: a plugin bundle, or an Audio Unit in the system registry, and the
//! classes the scan helper finds in it.

use std::convert::Infallible;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use plughost::{PluginFormat, PluginId, PluginInfo, PluginRef, ScanOutcome, Scanner};

use crate::errors::{NO_CLASS, STALLED};
use crate::{ToolError, describe};

const AUDIO_UNIT_PREFIX: &str = "au:";

/// A `.vst3`, `.clap`, or `.component` bundle, or `au:<class ID>`.
#[derive(Clone, Debug)]
pub(crate) enum Target {
    Bundle(PathBuf),
    AudioUnit(String),
}

impl FromStr for Target {
    type Err = Infallible;

    fn from_str(text: &str) -> Result<Target, Infallible> {
        Ok(match text.strip_prefix(AUDIO_UNIT_PREFIX) {
            Some(class_id) => Target::AudioUnit(class_id.to_owned()),
            None => Target::Bundle(PathBuf::from(text)),
        })
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Target::Bundle(path) => write!(f, "{}", path.display()),
            Target::AudioUnit(class_id) => write!(f, "{AUDIO_UNIT_PREFIX}{class_id}"),
        }
    }
}

/// The classes found, or why scanning the bundle failed.
pub(crate) enum Discovery {
    Found(Vec<(PluginRef, PluginInfo)>),
    Failed(String),
}

/// How a bundle's scan meets a dialog its plugin shows.
#[derive(Clone, Copy)]
pub(crate) enum Dialogs {
    /// The helper comes to the front and waits for someone to answer it: for the commands that show
    /// someone the plugin.
    Answered,
    /// The helper stays in the background, and the scan fails when it stalls: for the commands that
    /// work without anyone, as an agent's do, and must not take the focus from whoever is there.
    Unattended,
}

/// Scans the target in a helper, without a scan cache, and keeps the class `class_id` alone when
/// one is given.
pub(crate) fn discover(
    helper: &Path,
    target: &Target,
    class_id: Option<&str>,
    stall_timeout: Option<Duration>,
    dialogs: Dialogs,
) -> Result<Discovery, ToolError> {
    let mut scanner = Scanner::without_cache(helper);
    if let Some(timeout) = stall_timeout {
        scanner = scanner.stall_timeout(timeout);
    }
    let found: Vec<(PluginRef, PluginInfo)> = match target {
        Target::Bundle(path) => {
            if !path.exists() {
                return Err(ToolError::message(format!(
                    "no plugin bundle at {}",
                    path.display()
                )));
            }
            let scanned = match dialogs {
                Dialogs::Answered => scanner.retry(path),
                Dialogs::Unattended => scanner.inspect(path),
            }
            .map_err(|error| ToolError::message(describe(&error)))?;
            if !matches!(scanned.outcome, ScanOutcome::Found(_)) {
                return Ok(Discovery::Failed(outcome(&scanned.outcome)));
            }
            scanned
                .plugins()
                .into_iter()
                .map(|(plugin, info)| (plugin, info.clone()))
                .collect()
        }
        Target::AudioUnit(class_id) => {
            let id = PluginId::new(PluginFormat::AudioUnit, class_id.as_str());
            let catalog = scanner
                .directories(Vec::new())
                .scan(&|_| {})
                .map_err(|error| ToolError::message(describe(&error)))?;
            let found: Vec<_> = catalog
                .plugins()
                .into_iter()
                .filter(|(plugin, _)| plugin.id() == &id)
                .map(|(plugin, info)| (plugin, info.clone()))
                .collect();
            if found.is_empty() {
                return Err(ToolError::message(format!(
                    "no registered Audio Unit has class ID {class_id}"
                )));
            }
            found
        }
    };
    if found.is_empty() {
        return Err(ToolError::message(NO_CLASS.to_owned()));
    }
    let Some(class_id) = class_id else {
        return Ok(Discovery::Found(found));
    };
    let chosen: Vec<_> = found
        .into_iter()
        .filter(|(plugin, _)| plugin.id() == &PluginId::new(plugin.id().format(), class_id))
        .collect();
    if chosen.is_empty() {
        return Err(ToolError::message(format!(
            "the target has no class with ID {class_id}"
        )));
    }
    Ok(Discovery::Found(chosen))
}

fn outcome(outcome: &ScanOutcome) -> String {
    match outcome {
        ScanOutcome::Failed(failure) => failure.to_string(),
        ScanOutcome::Crashed(status) => format!("the scan helper crashed ({status})"),
        ScanOutcome::TimedOut => STALLED.to_owned(),
        other => format!("{other:?}"),
    }
}
