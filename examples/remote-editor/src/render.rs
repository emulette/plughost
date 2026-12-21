//! Renders the folder's WAV files through a saved chain, offline, each slot in the state it was saved with.

use std::fs;
use std::path::{Path, PathBuf};

use plughost::file::{WavOptions, render_wav, wav_info};
use plughost::{
    Chain, ChainLayout, ChainSlot, HostIdentity, Layout, PluginId, PluginState, SpawnOptions,
    Timeouts,
};
use plughost_remote_sender::ListedPlugin;
use serde::{Deserialize, Serialize};

use crate::app::state_file;
use crate::errors;
use crate::folder::{self, described, told};

/// A saved chain's `chain.json`: what the management API's confirmation answered when its states were stored.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavedChain {
    pub states: Vec<SavedSlot>,
    pub stereo_from: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct SavedSlot {
    pub plugin: PluginId,
    pub bypass: bool,
}

/// What a render wrote, and the files it did not.
#[derive(Debug, Default, Serialize)]
pub(crate) struct Rendered {
    pub rendered: Vec<String>,
    pub failed: Vec<Failed>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Failed {
    pub file: String,
    pub error: String,
}

/// What renders a saved chain.
pub(crate) struct Renderer<'a> {
    pub helper: &'a Path,
    pub host: &'a HostIdentity,
    pub plugins: &'a [ListedPlugin],
}

impl Renderer<'_> {
    /// The chain saved in `chain`, its slots in their saved states.
    fn slots(&self, chain: &Path) -> Result<(Vec<ChainSlot>, Option<usize>), String> {
        let text = fs::read(chain.join("chain.json"))
            .map_err(|_| "no chain is saved under that name".to_owned())?;
        let saved: SavedChain =
            serde_json::from_slice(&text).map_err(|error| told(errors::BAD_CHAIN, &error))?;
        let mut slots = Vec::with_capacity(saved.states.len());
        for (index, slot) in saved.states.iter().enumerate() {
            let listed = self
                .plugins
                .iter()
                .find(|listed| listed.plugin == slot.plugin)
                .ok_or_else(|| {
                    format!(
                        "{}: {:?}",
                        "a plugin of the saved chain is not listed", slot.plugin
                    )
                })?;
            let bytes =
                fs::read(state_file(chain, index)).map_err(|_| errors::NO_STATE.to_owned())?;
            let state =
                PluginState::from_bytes(&bytes).map_err(|error| told(errors::BAD_STATE, &error))?;
            slots.push(
                ChainSlot::new(listed.reference.clone())
                    .with_state(state)
                    .with_host_bypass(slot.bypass),
            );
        }
        Ok((slots, saved.stereo_from))
    }

    /// Renders `input` into `output` through a chain of `slots` of its own.
    fn render_file(
        &self,
        slots: &[ChainSlot],
        stereo_from: Option<usize>,
        input: &Path,
        output: &Path,
    ) -> Result<(), String> {
        let info = wav_info(input).map_err(|error| described(&error))?;
        let layout = match info.channels {
            1 => Layout::Mono,
            2 => Layout::Stereo,
            _ => return Err("files of one or two channels are rendered".to_owned()),
        };
        let options = SpawnOptions::new(self.host.clone(), Timeouts::default());
        let mut chain =
            Chain::spawn(self.helper, slots, &options).map_err(|error| described(&error))?;
        // The file's own layout, and stereo from the slot `stereo_from` gives on.
        let layouts = ChainLayout::widened(
            layout,
            slots.len(),
            stereo_from.unwrap_or(slots.len()),
            Layout::Stereo,
        );
        let config = chain
            .main_bus_config(
                f64::from(info.sample_rate),
                512,
                layouts.input,
                &layouts.outputs,
            )
            .map_err(|error| described(&error))?;
        chain
            .prepare_audio(&config)
            .map_err(|error| described(&error))?;
        render_wav(&mut chain, input, output, &WavOptions::default())
            .map_err(|error| described(&error))?;
        Ok(())
    }

    /// Renders every WAV file in `files` through the chain saved in `chain` into `into`.
    pub(crate) fn render(
        &self,
        chain: &Path,
        files: &Path,
        into: &Path,
    ) -> Result<Rendered, String> {
        let (slots, stereo_from) = self.slots(chain)?;
        fs::create_dir_all(into).map_err(|error| told(errors::NOT_WRITTEN, &error))?;
        let names = folder::wav_names(files).map_err(|error| told(errors::NOT_LISTED, &error))?;
        let mut rendered = Rendered::default();
        for name in names {
            let output: PathBuf = into.join(&name);
            match self.render_file(&slots, stereo_from, &files.join(&name), &output) {
                Ok(()) => rendered.rendered.push(name),
                Err(error) => {
                    tracing::warn!(file = name, error, "a file was not rendered");
                    rendered.failed.push(Failed { file: name, error });
                }
            }
        }
        Ok(rendered)
    }
}
