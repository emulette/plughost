//! The state file `plughost run` restores the plugin from when it opens and saves at the end, and
//! `plughost render` and `plughost screenshot` restore the plugin from, in plughost's persisted
//! state form, and `plughost state`, which loads and saves it.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use plughost::{
    Chain, ChainSlot, FailureKind, MAX_STATE_FILE_BYTES, PluginInfo, PluginRef, PluginState,
    StatePurpose, read_within, write_whole,
};
use serde::Serialize;

use crate::errors::{STATE_OTHER_PLUGIN, STATE_READ, WRITE};
use crate::json::{self, Class, Output};
use crate::open::Plugin;
use crate::{Exit, ToolError};

const EXTENSION: &str = "plughost-state";

/// The state in the state file at `path`.
pub(crate) fn read(path: &Path) -> Result<PluginState, ToolError> {
    let bytes = read_within(path, MAX_STATE_FILE_BYTES)
        .map_err(|error| ToolError::new(STATE_READ, &error))?;
    PluginState::from_bytes(&bytes).map_err(|error| ToolError::new(STATE_READ, &error))
}

/// `<class ID>.plughost-state` in the current directory, with characters a file name may not
/// have replaced.
pub(crate) fn default_path(info: &PluginInfo) -> PathBuf {
    let name: String = info
        .id
        .class_id()
        .as_str()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    PathBuf::from(format!("{name}.{EXTENSION}"))
}

/// The slot to start: with the state in `path` when the file exists, and whether it does.
pub(crate) fn slot(plugin: &PluginRef, path: &Path) -> Result<(ChainSlot, bool), ToolError> {
    let bytes = match read_within(path, MAX_STATE_FILE_BYTES) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((ChainSlot::new(plugin.clone()), false));
        }
        Err(error) => return Err(ToolError::new(STATE_READ, &error)),
    };
    let state =
        PluginState::from_bytes(&bytes).map_err(|error| ToolError::new(STATE_READ, &error))?;
    if state.id() != plugin.id() {
        return Err(ToolError::message(format!(
            "{STATE_OTHER_PLUGIN}: {}",
            path.display()
        )));
    }
    Ok((ChainSlot::new(plugin.clone()).with_state(state), true))
}

/// The state in the state file `path`, which must exist and be the plugin's.
pub(crate) fn load(plugin: &PluginRef, path: &Path) -> Result<PluginState, ToolError> {
    let (slot, exists) = slot(plugin, path)?;
    match (exists, slot.state) {
        (true, Some(state)) => Ok(state),
        _ => Err(ToolError::message(format!(
            "no state file at {}",
            path.display()
        ))),
    }
}

/// Saves the plugin's project state to `path`, and says whether it did: a plugin that saves no
/// state leaves no file.
pub(crate) fn save(chain: &mut Chain, path: &Path) -> Result<bool, ToolError> {
    save_slot(chain, 0, StatePurpose::Project, path)
}

/// Saves the state for `purpose` of the plugin in `slot` to `path`, and says whether it did: a
/// plugin that saves no state for it leaves no file.
pub(crate) fn save_slot(
    chain: &mut Chain,
    slot: usize,
    purpose: StatePurpose,
    path: &Path,
) -> Result<bool, ToolError> {
    write(save_state(chain, slot, purpose)?.as_ref(), path)
}

/// The state for `purpose` of the plugin in `slot`; `None` when the plugin saves none for it.
pub(crate) fn save_state(
    chain: &mut Chain,
    slot: usize,
    purpose: StatePurpose,
) -> Result<Option<PluginState>, ToolError> {
    match chain.save_state(slot, purpose) {
        Ok(state) => Ok(Some(state)),
        Err(error) if error.kind() == FailureKind::Unsupported => Ok(None),
        Err(error) => Err(ToolError::new(
            "the plugin could not save its state",
            &error,
        )),
    }
}

/// Writes `state`, as a snapshot holds it, to `path`, and says whether it did: no state, as of a
/// plugin that saves none, leaves no file.
pub(crate) fn write(state: Option<&PluginState>, path: &Path) -> Result<bool, ToolError> {
    let Some(state) = state else {
        return Ok(false);
    };
    write_whole(path, &state.to_bytes())
        .map_err(|error| ToolError::new("could not write the state file", &error))?;
    Ok(true)
}

/// The schema of `state --json`'s output, counted apart from the other commands'
/// schemas, and whether it keeps to it.
pub(crate) const OUTPUT: Output = Output {
    schema: 1,
    stable: false,
};

/// Which state `state` loads and saves.
#[derive(
    Clone, Copy, Debug, Default, clap::ValueEnum, serde::Deserialize, rmcp::schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[schemars(crate = "rmcp::schemars")]
pub enum Purpose {
    /// The state a host saves with a project
    #[default]
    Project,
    /// The state a preset holds, which a plugin may keep smaller than its project state
    Preset,
    /// A copy of this instance, for CLAP plugins with state-context
    Duplicate,
}

impl Purpose {
    /// The purpose as `--purpose` takes it.
    fn name(self) -> &'static str {
        match self {
            Purpose::Project => "project",
            Purpose::Preset => "preset",
            Purpose::Duplicate => "duplicate",
        }
    }
}

impl From<Purpose> for StatePurpose {
    fn from(purpose: Purpose) -> StatePurpose {
        match purpose {
            Purpose::Project => StatePurpose::Project,
            Purpose::Preset => StatePurpose::Preset,
            Purpose::Duplicate => StatePurpose::Duplicate,
        }
    }
}

#[derive(clap::Args)]
pub(crate) struct Arguments {
    #[command(flatten)]
    plugin: Plugin,
    /// Restore the plugin from this state file first
    #[arg(long, value_name = "FILE")]
    load: Option<PathBuf>,
    /// Save the plugin's state to this file
    #[arg(long, value_name = "FILE")]
    save: Option<PathBuf>,
    /// The state `--load` restores, `--save` saves and the JSON's `bytes` measure
    #[arg(long, value_enum, default_value = "project")]
    purpose: Purpose,
    /// Print the result as JSON
    #[arg(long)]
    json: bool,
}

impl Arguments {
    pub(crate) fn json(&self) -> bool {
        self.json
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Stated {
    class: Class,
    slot: usize,
    /// The state file restored.
    loaded: Option<String>,
    /// The state file written; `null` without `--save`.
    saved: Option<String>,
    /// The size of the state as a state file holds it, in bytes; `null` when the plugin saves
    /// none of the purpose.
    bytes: Option<usize>,
}

/// The state for `purpose` of the plugin in `slot` of `chain`, restored from `loaded` before,
/// saved to `save` when given, which fails for a plugin that saves none for it.
pub(crate) fn stated(
    chain: &mut Chain,
    slot: usize,
    class: Class,
    loaded: Option<&Path>,
    save: Option<&Path>,
    purpose: Purpose,
) -> Result<Stated, ToolError> {
    let state = save_state(chain, slot, purpose.into())?;
    if let Some(path) = save
        && !write(state.as_ref(), path)?
    {
        return Err(ToolError::message(format!(
            "no state file written, as the plugin saves no {} state",
            purpose.name()
        )));
    }
    Ok(Stated {
        class,
        slot,
        loaded: loaded.map(|path| path.display().to_string()),
        saved: save.map(|path| path.display().to_string()),
        bytes: state.map(|state| state.to_bytes().len()),
    })
}

/// `plughost state`: restores the plugin from a state file, saves its state to one, or both.
pub(crate) fn state(
    helper: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    let found = arguments.plugin.find(helper)?;
    let loaded = match &arguments.load {
        Some(path) => Some(load(found.plugin(), path)?),
        None => None,
    };
    let (project, other) = if matches!(arguments.purpose, Purpose::Project) {
        (loaded, None)
    } else {
        (None, loaded)
    };
    let mut opened = found.open(helper, project, &[])?;
    if let Some(state) = other {
        opened
            .chain
            .restore_state(opened.slot, &state, arguments.purpose.into())
            .map_err(|error| ToolError::new("the plugin could not restore the state", &error))?;
    }
    let stated = stated(
        &mut opened.chain,
        opened.slot,
        opened.class.clone(),
        arguments.load.as_deref(),
        arguments.save.as_deref(),
        arguments.purpose,
    )?;
    let written = if arguments.json {
        json::write(OUTPUT, &stated, out)
    } else {
        write_stated(&stated, arguments.purpose, out)
    };
    written.map_err(|error| ToolError::new(WRITE, &error))?;
    Ok(Exit::Passed)
}

fn write_stated(stated: &Stated, purpose: Purpose, out: &mut dyn Write) -> io::Result<()> {
    writeln!(
        out,
        "{} | {} | {}",
        stated.class.name, stated.class.vendor, stated.class.id
    )?;
    if let Some(path) = &stated.loaded {
        writeln!(out, "state restored from {path}")?;
    }
    match stated.bytes {
        Some(bytes) => writeln!(out, "state of {bytes} bytes")?,
        None => writeln!(out, "the plugin saves no {} state", purpose.name())?,
    }
    if let Some(path) = &stated.saved {
        writeln!(out, "state saved to {path}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use plughost::SpawnOptions;
    use std::fs;

    fn target() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target")
    }

    fn helper() -> PathBuf {
        target().join(if cfg!(target_os = "macos") {
            "helper/PlughostHelper.app/Contents/MacOS/plughost-helper"
        } else if cfg!(target_os = "windows") {
            "helper/plughost-helper.exe"
        } else {
            "helper/plughost-helper"
        })
    }

    fn gain(chain: &mut Chain) -> (u64, Option<f64>) {
        chain
            .parameters(0)
            .unwrap()
            .into_iter()
            .find(|(parameter, _)| parameter.title == "Gain")
            .map(|(parameter, value)| (parameter.id, value))
            .unwrap()
    }

    #[test]
    #[ignore = "needs the helper and the test plugins (.ps1 or .sh build scripts)"]
    fn a_saved_state_file_restores_the_plugin_when_opened_again() {
        let plugin = PluginRef::vst3(
            target().join("test-plugins/plughost-test-delay.vst3"),
            "706C7567686F737444656C6179000001",
        );
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("delay.plughost-state");
        let options = SpawnOptions::default();

        let (fresh, restored) = slot(&plugin, &path).unwrap();
        assert!(!restored);
        let mut chain = Chain::spawn(&helper(), &[fresh], &options).unwrap();
        let (id, before) = gain(&mut chain);
        let edited = if before.is_some_and(|before| before > 0.5) {
            0.25
        } else {
            0.75
        };
        chain.set_parameter(0, id, edited).unwrap();
        assert!(save(&mut chain, &path).unwrap());
        drop(chain);

        let (saved, restored) = slot(&plugin, &path).unwrap();
        assert!(restored);
        let mut reopened = Chain::spawn(&helper(), &[saved], &options).unwrap();
        let (_, value) = gain(&mut reopened);
        assert!(value.is_some_and(|value| (value - edited).abs() < 1e-3));
    }

    #[test]
    #[ignore = "needs the helper and the test plugins (.ps1 or .sh build scripts)"]
    fn a_plugin_that_saves_no_state_leaves_no_state_file() {
        // The CLAP test synth has no state extension.
        let plugin = PluginRef::clap(
            target().join("test-plugins/plughost-test-synth.clap"),
            "com.studio.plughost.test-synth",
        );
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("synth.plughost-state");
        let mut chain = Chain::spawn(
            &helper(),
            &[ChainSlot::new(plugin)],
            &SpawnOptions::default(),
        )
        .unwrap();
        assert!(!save(&mut chain, &path).unwrap());
        assert!(!path.exists());
        let plugin = &chain.references()[0];
        let kind = plughost::PluginKind::Instrument;
        let class = Class::new(plugin, &PluginInfo::new(plugin.id().clone(), "synth", kind));
        let mut state = |save| stated(&mut chain, 0, class.clone(), None, save, Purpose::Project);
        assert!(state(None).unwrap().bytes.is_none());
        assert!(state(Some(&path)).is_err());
    }

    #[test]
    fn a_state_file_of_another_plugin_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("other.plughost-state");
        let other = PluginInfo::new(
            plughost::PluginId::new(plughost::PluginFormat::Clap, "other"),
            "other",
            plughost::PluginKind::Effect,
        );
        fs::write(&path, PluginState::new(&other, vec![1], None).to_bytes()).unwrap();
        let plugin = PluginRef::clap("plugin.clap", "plugin");
        assert!(slot(&plugin, &path).is_err());
    }
}
