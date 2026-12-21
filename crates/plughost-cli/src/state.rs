//! The state file `plughost run` restores the plugin from when it opens and saves at the end, and
//! `plughost render` and `plughost screenshot` restore the plugin from, in plughost's persisted
//! state form, and `plughost state`, which loads and saves it.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use plughost::{
    Chain, ChainSlot, FailureKind, MAX_STATE_BYTES, PluginInfo, PluginRef, PluginState,
    StatePurpose,
};
use serde::Serialize;

use crate::errors::{STATE_OTHER_PLUGIN, STATE_READ, WRITE};
use crate::json::{self, Class, Output};
use crate::open::Plugin;
use crate::{Exit, ToolError};

const EXTENSION: &str = "plughost-state";
/// The longest state file read, the longest `PluginState::from_bytes` takes: an identity and a
/// payload of `MAX_STATE_BYTES` each, the 16-byte header, and the 12-byte headers of three
/// sections, the identity, the VST3 component and its controller.
const MAX_STATE_FILE_BYTES: usize = 2 * MAX_STATE_BYTES + 16 + 3 * 12;
const TOO_LONG: &str = "the file is longer than the most read of its kind, in bytes:";

/// The bytes of the file at `path`, of which no more than one past `limit` are read, so that a
/// file that never ends, such as a device, is refused: a longer file fails with
/// [`io::ErrorKind::FileTooLarge`].
pub fn read_within(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("{TOO_LONG} {limit}"),
        ));
    }
    Ok(bytes)
}

/// The state in the state file at `path`.
pub fn read(path: &Path) -> Result<PluginState, ToolError> {
    let bytes = read_within(path, MAX_STATE_FILE_BYTES)
        .map_err(|error| ToolError::new(STATE_READ, &error))?;
    PluginState::from_bytes(&bytes).map_err(|error| ToolError::new(STATE_READ, &error))
}

/// `<class ID>.plughost-state` in the current directory, with characters a file name may not
/// have replaced.
pub fn default_path(info: &PluginInfo) -> PathBuf {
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
pub fn slot(plugin: &PluginRef, path: &Path) -> Result<(ChainSlot, bool), ToolError> {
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
pub fn load(plugin: &PluginRef, path: &Path) -> Result<PluginState, ToolError> {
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
pub fn save(chain: &mut Chain, path: &Path) -> Result<bool, ToolError> {
    save_slot(chain, 0, StatePurpose::Project, path)
}

/// Saves the state for `purpose` of the plugin in `slot` to `path`, and says whether it did: a
/// plugin that saves no state for it leaves no file.
pub fn save_slot(
    chain: &mut Chain,
    slot: usize,
    purpose: StatePurpose,
    path: &Path,
) -> Result<bool, ToolError> {
    write(save_state(chain, slot, purpose)?.as_ref(), path)
}

/// The state for `purpose` of the plugin in `slot`; `None` when the plugin saves none for it.
pub fn save_state(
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
pub fn write(state: Option<&PluginState>, path: &Path) -> Result<bool, ToolError> {
    let Some(state) = state else {
        return Ok(false);
    };
    fs::write(path, state.to_bytes())
        .map_err(|error| ToolError::new("could not write the state file", &error))?;
    Ok(true)
}

/// The schema of `state --json`'s output, counted apart from the other commands'
/// schemas, and whether it keeps to it.
pub const OUTPUT: Output = Output {
    schema: 1,
    stable: false,
};

/// Which state `state` saves.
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
}

impl From<Purpose> for StatePurpose {
    fn from(purpose: Purpose) -> StatePurpose {
        match purpose {
            Purpose::Project => StatePurpose::Project,
            Purpose::Preset => StatePurpose::Preset,
        }
    }
}

#[derive(clap::Args)]
pub struct Arguments {
    #[command(flatten)]
    plugin: Plugin,
    /// Restore the plugin from this state file first
    #[arg(long, value_name = "FILE")]
    load: Option<PathBuf>,
    /// Save the plugin's state to this file
    #[arg(long, value_name = "FILE")]
    save: Option<PathBuf>,
    /// The state `--save` saves and the JSON's `bytes` measure
    #[arg(long, value_enum, default_value = "project")]
    purpose: Purpose,
    /// Print the result as JSON
    #[arg(long)]
    json: bool,
}

impl Arguments {
    pub fn json(&self) -> bool {
        self.json
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Stated {
    class: Class,
    slot: usize,
    /// The state file restored.
    loaded: Option<String>,
    /// The state file written; `null` without `--save` or when the plugin saves no state.
    saved: Option<String>,
    /// The size of the state as a state file holds it, in bytes; `null` when the plugin saves
    /// none.
    bytes: Option<usize>,
}

/// The state for `purpose` of the plugin in `slot` of `chain`, restored from `loaded` before,
/// saved to `save` when given.
pub fn stated(
    chain: &mut Chain,
    slot: usize,
    class: Class,
    loaded: Option<&Path>,
    save: Option<&Path>,
    purpose: Purpose,
) -> Result<Stated, ToolError> {
    let state = save_state(chain, slot, purpose.into())?;
    let saved = match save {
        Some(path) => write(state.as_ref(), path)?.then(|| path.display().to_string()),
        None => None,
    };
    Ok(Stated {
        class,
        slot,
        loaded: loaded.map(|path| path.display().to_string()),
        saved,
        bytes: state.map(|state| state.to_bytes().len()),
    })
}

/// `plughost state`: restores the plugin from a state file, saves its state to one, or both.
pub fn state(helper: &Path, arguments: &Arguments, out: &mut dyn Write) -> Result<Exit, ToolError> {
    let found = arguments.plugin.find(helper)?;
    let loaded = match &arguments.load {
        Some(path) => Some(load(found.plugin(), path)?),
        None => None,
    };
    let mut opened = found.open(helper, loaded, &[])?;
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
        write_stated(&stated, out)
    };
    written.map_err(|error| ToolError::new(WRITE, &error))?;
    Ok(Exit::Passed)
}

fn write_stated(stated: &Stated, out: &mut dyn Write) -> io::Result<()> {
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
        None => writeln!(out, "the plugin saves no state")?,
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

    #[test]
    fn a_file_longer_than_its_limit_is_refused_and_one_as_long_is_read() {
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(file.path(), [7; 8]).unwrap();
        assert_eq!(read_within(file.path(), 8).unwrap(), [7; 8]);
        assert_eq!(
            read_within(file.path(), 7).unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
    }

    fn target() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target")
    }

    fn helper() -> PathBuf {
        target().join(if cfg!(target_os = "macos") {
            "helper/PlughostHelper.app/Contents/MacOS/plughost-helper"
        } else {
            "helper/plughost-helper.exe"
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
