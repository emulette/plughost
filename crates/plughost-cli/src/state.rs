//! The state file `plughost run` restores the plugin from when it opens and saves at the end, and
//! `plughost render` restores the plugin from, in plughost's persisted state form.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use plughost::{Chain, ChainSlot, FailureKind, PluginInfo, PluginRef, PluginState, StatePurpose};

use crate::ToolError;
use crate::errors::{STATE_OTHER_PLUGIN, STATE_READ, STATE_SAVE, STATE_WRITE};

const EXTENSION: &str = "plughost-state";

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
    let bytes = match fs::read(path) {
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

/// Saves the plugin's project state to `path`, and says whether it did: a plugin that saves no
/// state leaves no file.
pub fn save(chain: &mut Chain, path: &Path) -> Result<bool, ToolError> {
    match chain.save_state(0, StatePurpose::Project) {
        Ok(state) => write(Some(&state), path),
        Err(error) if error.kind() == FailureKind::Unsupported => Ok(false),
        Err(error) => Err(ToolError::new(STATE_SAVE, &error)),
    }
}

/// Writes `state`, as a snapshot holds it, to `path`, and says whether it did: no state, as of a
/// plugin that saves none, leaves no file.
pub fn write(state: Option<&PluginState>, path: &Path) -> Result<bool, ToolError> {
    let Some(state) = state else {
        return Ok(false);
    };
    fs::write(path, state.to_bytes()).map_err(|error| ToolError::new(STATE_WRITE, &error))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plughost::SpawnOptions;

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
