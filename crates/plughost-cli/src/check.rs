//! `plughost check`: runs each class of a target through the formats' own APIs in a helper, one
//! item at a time. An item that crashes or hangs the helper fails, and the next item starts a new
//! helper.

mod blocks;
mod compare;
mod corrupt;
mod editor;
mod items;
mod output;
mod session;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use plughost::{
    HostIdentity, PluginInfo, PluginRef, PluginState, SpawnOptions, StatePurpose, Timeouts,
};

use crate::json::Class;
use crate::report::{ClassReport, Item, Report, Status, write_json, write_table};
use crate::target::{Dialogs, Discovery, Target, discover};
use crate::{Exit, ToolError, errors};
use items::{Outcome, RATES};
use session::{ItemError, Session};

pub use session::{MAX_LATENCY_SECONDS, main_layouts, peak, process_blocks};

#[derive(clap::Args)]
pub struct Arguments {
    /// A `.vst3`, `.clap`, or `.component` bundle, or `au:<class ID>` for a registered Audio Unit
    target: Target,
    /// Check only the class with this ID
    #[arg(long, value_name = "ID")]
    class: Option<String>,
    /// Print the report as JSON
    #[arg(long)]
    json: bool,
    /// Seconds a helper may take to answer a processing or control request, or a scan to make
    /// progress, before the item fails; loading, restoring state, opening the editor and
    /// preparing again keep their 5 minutes
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u64>,
    /// A state file an earlier build of the plugin saved, as `plughost run` writes, restored into
    /// the class it belongs to
    #[arg(long, value_name = "FILE")]
    state: Option<PathBuf>,
    /// Count warnings as failures in the exit code and the report's `passed`; items keep their
    /// statuses
    #[arg(long)]
    strict: bool,
    /// Another build of the plugin, as a rule in another format, to compare the checked class's
    /// latency and output with: a bundle or `au:<class ID>` holding one class; may be repeated
    #[arg(long, value_name = "TARGET")]
    compare: Vec<Target>,
    /// A state file to start the comparison from, restored into the class it belongs to, checked
    /// or compared; may be repeated. Without one for either class, both start from their default
    /// state and the compared one takes the values of the parameters with the same titles
    #[arg(long, value_name = "FILE", requires = "compare")]
    compare_state: Vec<PathBuf>,
}

pub fn run(helper: &Path, arguments: &Arguments, out: &mut dyn Write) -> Result<Exit, ToolError> {
    let state = arguments.state.as_deref().map(read_state).transpose()?;
    let timeout = arguments.timeout.map(Duration::from_secs);
    let discovery = discover(
        helper,
        &arguments.target,
        arguments.class.as_deref(),
        timeout,
        Dialogs::Unattended,
    )?;
    let (scan, classes) = match discovery {
        Discovery::Found(classes) => (
            item(
                "scan",
                None,
                Status::Passed,
                match classes.len() {
                    1 => "1 class".to_owned(),
                    count => format!("{count} classes"),
                },
            ),
            classes,
        ),
        Discovery::Failed(detail) => (item("scan", None, Status::Failed, detail), Vec::new()),
    };
    if let (Some(state), Some(path)) = (&state, &arguments.state)
        && !classes.is_empty()
        && !classes.iter().any(|(plugin, _)| plugin.id() == state.id())
    {
        return Err(ToolError::message(format!(
            "{}: {}",
            errors::STATE_OTHER_PLUGIN,
            path.display()
        )));
    }
    // A target that failed to scan is reported as it is, with no class to compare.
    let (compared, compare_states) = if classes.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        comparison(helper, arguments, &classes, timeout)?
    };
    let mut timeouts = Timeouts::default();
    if let Some(timeout) = timeout {
        timeouts.process = timeout;
        timeouts.control = timeout;
    }
    let options = SpawnOptions::new(HostIdentity::default(), timeouts);
    let classes = classes
        .iter()
        .map(|(plugin, info)| {
            let state = state.as_ref().filter(|state| state.id() == plugin.id());
            let comparison = Comparison {
                classes: &compared,
                states: &compare_states,
            };
            check_class(helper, plugin, info, &options, state, comparison)
        })
        .collect();
    let report = Report::new(
        arguments.target.to_string(),
        scan,
        classes,
        arguments.strict,
    );
    let written = if arguments.json {
        write_json(&report, out)
    } else {
        write_table(&report, out)
    };
    written.map_err(|error| ToolError::new(errors::WRITE, &error))?;
    Ok(if report.passed {
        Exit::Passed
    } else {
        Exit::Failed
    })
}

/// Classes found by a scan, each with the reference that loads it.
type Classes = Vec<(PluginRef, PluginInfo)>;

/// The classes of the `--compare` targets and the `--compare-state` files, each of which must
/// belong to one of those or to the checked class, and no two to the same class.
fn comparison(
    helper: &Path,
    arguments: &Arguments,
    classes: &[(PluginRef, PluginInfo)],
    timeout: Option<Duration>,
) -> Result<(Classes, Vec<PluginState>), ToolError> {
    if arguments.compare.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    if classes.len() > 1 {
        return Err(ToolError::message(errors::COMPARE_ONE_CLASS.to_owned()));
    }
    let compared = arguments
        .compare
        .iter()
        .map(|target| compared_class(helper, target, timeout))
        .collect::<Result<Vec<_>, _>>()?;
    let mut states: Vec<PluginState> = Vec::new();
    for path in &arguments.compare_state {
        let state = read_state(path)?;
        let refused =
            |message: &str| Err(ToolError::message(format!("{message}: {}", path.display())));
        if !classes
            .iter()
            .chain(&compared)
            .any(|(plugin, _)| plugin.id() == state.id())
        {
            return refused(errors::COMPARE_STATE_OTHER_PLUGIN);
        }
        if states.iter().any(|earlier| earlier.id() == state.id()) {
            return refused(errors::COMPARE_STATE_TWICE);
        }
        states.push(state);
    }
    Ok((compared, states))
}

/// The one class of a target to compare with.
fn compared_class(
    helper: &Path,
    target: &Target,
    timeout: Option<Duration>,
) -> Result<(PluginRef, PluginInfo), ToolError> {
    match discover(helper, target, None, timeout, Dialogs::Unattended)? {
        Discovery::Found(mut classes) if classes.len() == 1 => Ok(classes.remove(0)),
        Discovery::Found(_) => Err(ToolError::message(format!(
            "{}: {target}",
            errors::COMPARE_CLASSES
        ))),
        Discovery::Failed(detail) => Err(ToolError::message(format!(
            "{}: {target}: {detail}",
            errors::COMPARE_SCAN
        ))),
    }
}

/// The classes the checked one is compared with, and the state files to start from.
#[derive(Clone, Copy)]
struct Comparison<'a> {
    classes: &'a [(PluginRef, PluginInfo)],
    states: &'a [PluginState],
}

fn read_state(path: &Path) -> Result<PluginState, ToolError> {
    let bytes = std::fs::read(path).map_err(|error| ToolError::new(errors::STATE_READ, &error))?;
    PluginState::from_bytes(&bytes).map_err(|error| ToolError::new(errors::STATE_READ, &error))
}

fn item(name: &'static str, sample_rate: Option<f64>, status: Status, detail: String) -> Item {
    Item {
        name,
        sample_rate,
        status,
        detail,
    }
}

fn check_class(
    helper: &Path,
    plugin: &PluginRef,
    info: &PluginInfo,
    options: &SpawnOptions,
    state: Option<&PluginState>,
    comparison: Comparison,
) -> ClassReport {
    let mut session = Session::new(helper, plugin, options.clone(), info.kind);
    let mut items = Vec::new();
    let mut record = |session: &mut Session,
                      name: &'static str,
                      sample_rate: Option<f64>,
                      result: Result<Outcome, ItemError>| {
        let item = match result {
            Ok(outcome) => item(name, sample_rate, outcome.status, outcome.detail),
            Err(error) => {
                session.discard();
                item(name, sample_rate, Status::Failed, error.describe())
            }
        };
        let failed = item.status == Status::Failed;
        items.push(item);
        failed
    };
    let result = items::load(&mut session);
    if !record(&mut session, "load", None, result) {
        for rate in RATES {
            let result = items::process(&mut session, rate);
            record(&mut session, "process", Some(rate), result);
        }
        let result = items::latency(&mut session);
        record(&mut session, "latency", None, result);
        let result = items::rate_changes(&mut session);
        record(&mut session, "rate changes", None, result);
        let result = items::state(&mut session, StatePurpose::Project);
        record(&mut session, "state (project)", None, result);
        let result = items::state(&mut session, StatePurpose::Preset);
        record(&mut session, "state (preset)", None, result);
        if let Some(state) = state {
            let result = items::state_file(&mut session, state);
            record(&mut session, "state file", None, result);
        }
        let result = corrupt::corrupt_state(&mut session, info);
        record(&mut session, "corrupt state", None, result);
        let result = items::reset(&mut session);
        let reset_failed = record(&mut session, "reset", None, result);
        let result = items::determinism(&mut session, reset_failed);
        record(&mut session, "determinism", None, result);
        let result = items::host_bypass(&mut session);
        record(&mut session, "host bypass", None, result);
        let result = items::bypass_persistence(&mut session);
        record(&mut session, "bypass persistence", None, result);
        let result = blocks::block_sizes(&mut session);
        let block_size_dependent =
            matches!(&result, Ok(outcome) if outcome.status == Status::Warning);
        record(&mut session, "block sizes", None, result);
        let result = blocks::block_automation(&mut session, block_size_dependent);
        record(&mut session, "block automation", None, result);
        let result = items::process_status(&mut session);
        record(&mut session, "process status", None, result);
        let result = output::output(&mut session);
        record(&mut session, "output", None, result);
        let result = items::parameters(&mut session);
        record(&mut session, "parameters", None, result);
        let result = editor::editor(&mut session);
        record(&mut session, "editor", None, result);
        for (plugin, info) in comparison.classes {
            let result = compare::compare(&mut session, plugin, info, comparison.states);
            record(&mut session, "compare", None, result);
        }
    }
    ClassReport {
        class: Class::new(plugin, info),
        items,
    }
}
