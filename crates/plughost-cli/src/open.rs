//! What `params`, `state`, `preset`, `analyze` and `screenshot` work on: a class of a bundle or of
//! the system's Audio Unit registry, or a slot of a chain definition whose plugins the scan cache
//! finds.

use std::path::{Path, PathBuf};

use plughost::{
    AudioBusRole, AudioDirection, Chain, ChainDefinition, ChainLayout, Layout, ParameterSetting,
    PluginInfo, PluginKind, PluginRef, PluginState, ProcessMode, SlotDefinition, SlotState,
    SpawnOptions,
};

use crate::ToolError;
use crate::catalog::{Folders, not_found, slot_classes};
use crate::errors::{
    CHAIN, CHAIN_FILE, FOLDERS_WITHOUT_CHAIN, NO_CLASS, NO_TARGET_OR_CHAIN, SCAN_FAILED,
};
use crate::json::Class;
use crate::target::{Dialogs, Discovery, Target, discover};

/// The largest block a chain is prepared for.
pub(crate) const BLOCK: usize = 1024;

/// A class of a target, or a chain definition.
#[derive(clap::Args, Clone, Debug)]
pub(crate) struct Selection {
    /// A `.vst3`, `.clap`, or `.component` bundle, or `au:<class ID>` for a registered Audio Unit
    pub target: Option<Target>,
    /// Open the class with this ID; the first class otherwise
    #[arg(long, value_name = "ID", conflicts_with = "chain")]
    pub class: Option<String>,
    /// Open this chain definition instead of a target, its plugins found in the scan cache
    #[arg(long, value_name = "FILE", conflicts_with = "target")]
    pub chain: Option<PathBuf>,
    #[command(flatten)]
    pub folders: Folders,
}

/// A class of a target, or a slot of a chain definition.
#[derive(clap::Args, Clone, Debug)]
pub(crate) struct Plugin {
    #[command(flatten)]
    pub selection: Selection,
    /// The slot of the chain definition to work on, counting from 0; 0 by default
    #[arg(
        long,
        value_name = "INDEX",
        requires = "chain",
        conflicts_with = "target"
    )]
    pub slot: Option<usize>,
}

/// A chain definition read from a file.
pub(crate) struct Definition {
    pub path: PathBuf,
    pub chain: ChainDefinition,
}

/// The plugin, open in a chain of its own or of its definition's slots.
pub(crate) struct Opened {
    pub chain: Chain,
    /// The slot worked on.
    pub slot: usize,
    /// The slot's class.
    pub class: Class,
    /// The definition read, as the file holds it, when the plugin is a slot of one.
    pub definition: Option<Definition>,
}

impl Opened {
    /// The layout of the definition the plugin is a slot of.
    pub(crate) fn layout(&self) -> Option<&ChainLayout> {
        self.definition.as_ref()?.chain.layout.as_ref()
    }

    /// Prepares the chain offline at `sample_rate` ([`prepare`]) in the definition's layout, or
    /// else its plugins' own, and returns the layout.
    pub(crate) fn prepare(&mut self, sample_rate: f64) -> Result<ChainLayout, ToolError> {
        let layout = self.layout().cloned();
        prepare(&mut self.chain, sample_rate, layout.as_ref())
            .map_err(|error| ToolError::new(CHAIN, &error))
    }
}

/// The rate a chain that plays nothing is kept prepared at.
pub(crate) const RATE: f64 = 48_000.0;

/// Prepares `chain` offline at `sample_rate` for blocks of up to [`BLOCK`] frames in `layout`, or
/// else in [`main_layout`], and returns the layout.
pub(crate) fn prepare(
    chain: &mut Chain,
    sample_rate: f64,
    layout: Option<&ChainLayout>,
) -> Result<ChainLayout, plughost::Error> {
    let layout = match layout {
        Some(layout) => layout.clone(),
        None => main_layout(chain)?,
    };
    let mut config = chain.main_bus_config(sample_rate, BLOCK, layout.input, &layout.outputs)?;
    config.mode = ProcessMode::Offline;
    chain.prepare_audio(&config)?;
    Ok(layout)
}

/// The layout of each slot's main buses as its plugin declares them: a slot gives its main output
/// when the next slot takes a main input, or it is the last. Unlike `check`, which tries a plugin
/// without a main bus as stereo, a slot without one takes or gives no audio here, so that a MIDI
/// effect passes its events on in a chain.
pub(crate) fn main_layout(chain: &mut Chain) -> Result<ChainLayout, plughost::Error> {
    let slots = chain.plugins().len();
    let mut mains = Vec::with_capacity(slots);
    for slot in 0..slots {
        let instrument = chain.plugins()[slot].kind == PluginKind::Instrument;
        let buses = chain.audio_buses(slot)?;
        let main = |direction| {
            buses
                .iter()
                .find(|bus| bus.direction == direction && bus.role == AudioBusRole::Main)
                .map(|bus| bus.layout.unwrap_or(Layout::Stereo))
        };
        let input = main(AudioDirection::Input).filter(|_| !instrument);
        mains.push((input, main(AudioDirection::Output)));
    }
    let mut layout = ChainLayout::uniform(
        mains
            .first()
            .and_then(|(input, _)| *input)
            .unwrap_or(Layout::None),
        0,
    );
    layout.outputs = (0..slots)
        .map(|slot| {
            let taken = mains.get(slot + 1).is_none_or(|(input, _)| input.is_some());
            mains[slot].1.filter(|_| taken).unwrap_or(Layout::None)
        })
        .collect();
    Ok(layout)
}

/// The plugin a target or a chain definition names, and the definition that opens it.
pub(crate) struct Found {
    plugin: PluginRef,
    info: PluginInfo,
    slot: usize,
    /// The class of each slot.
    classes: Vec<Class>,
    resolve: Vec<PluginRef>,
    definition: Option<Definition>,
}

impl Found {
    pub(crate) fn plugin(&self) -> &PluginRef {
        &self.plugin
    }

    /// The plugin of each slot of the chain that opens.
    pub(crate) fn plugins(&self) -> Vec<PluginRef> {
        match &self.definition {
            Some(definition) => (definition.chain.slots.iter())
                .filter_map(|slot| (self.resolve.iter()).find(|plugin| *plugin.id() == slot.plugin))
                .cloned()
                .collect(),
            None => vec![self.plugin.clone()],
        }
    }

    /// Opens the slots' plugins from `plugins`, those of [`Found::plugins`] in other bundles.
    pub(crate) fn with_bundles(mut self, plugins: &[PluginRef]) -> Found {
        self.resolve = plugins.to_vec();
        self
    }

    /// The class of each slot of the chain that opens.
    pub(crate) fn classes(&self) -> &[Class] {
        &self.classes
    }

    /// Opens the chain: the slot takes `state` in place of its own when one is given, then its
    /// own parameter values, then `settings`.
    pub(crate) fn open(
        self,
        helper: &Path,
        state: Option<PluginState>,
        settings: &[ParameterSetting],
    ) -> Result<Opened, ToolError> {
        self.open_with(helper, state, settings, &SpawnOptions::default())
    }

    /// As [`Found::open`], starting the chain with `options`.
    pub(crate) fn open_with(
        self,
        helper: &Path,
        state: Option<PluginState>,
        settings: &[ParameterSetting],
        options: &SpawnOptions,
    ) -> Result<Opened, ToolError> {
        let mut definition = match &self.definition {
            Some(definition) => definition.chain.clone(),
            None => ChainDefinition::new(vec![
                SlotDefinition::new(self.plugin.id().clone())
                    .with_names(self.info.name.clone(), self.info.vendor.clone()),
            ]),
        };
        let slot = &mut definition.slots[self.slot];
        if let Some(state) = state {
            slot.state = Some(SlotState::Inline(state));
        }
        slot.parameters.extend_from_slice(settings);
        let chain = definition
            .open(
                helper,
                |id| {
                    self.resolve
                        .iter()
                        .find(|plugin| plugin.id() == id)
                        .cloned()
                },
                options,
            )
            .map_err(|error| ToolError::new(CHAIN, &error))?;
        Ok(Opened {
            chain,
            slot: self.slot,
            class: self.classes[self.slot].clone(),
            definition: self.definition,
        })
    }
}

/// How the commands that open an editor for someone to operate start their chains: on macOS the
/// helper is a regular application then, which an AI model's computer use finds.
pub(crate) fn operated() -> SpawnOptions {
    let mut options = SpawnOptions::default();
    options.regular_app = true;
    options
}

impl Plugin {
    /// Finds the plugin: scans the target, or reads the chain definition and finds its plugins
    /// in the scan cache.
    pub(crate) fn find(&self, helper: &Path) -> Result<Found, ToolError> {
        self.selection.find(helper, self.slot)
    }
}

impl Selection {
    /// As [`Plugin::find`], with the chain definition's `slot`, 0 when `None`.
    pub(crate) fn find(&self, helper: &Path, slot: Option<usize>) -> Result<Found, ToolError> {
        match (&self.chain, &self.target) {
            (Some(path), _) => {
                let chain = ChainDefinition::read(path)
                    .map_err(|error| ToolError::new(CHAIN_FILE, &error))?;
                let slot = slot.unwrap_or(0);
                if slot >= chain.slots.len() {
                    return Err(ToolError::message(format!(
                        "the chain definition has no slot {slot} of its {}",
                        chain.slots.len()
                    )));
                }
                let catalog = self.folders.catalog(helper)?;
                let classes = slot_classes(&catalog, &chain)?;
                let plugins = catalog.plugins();
                let resolve: Vec<PluginRef> = chain
                    .slots
                    .iter()
                    .filter_map(|slot| {
                        plugins
                            .iter()
                            .find(|(plugin, _)| *plugin.id() == slot.plugin)
                            .map(|(plugin, _)| plugin.clone())
                    })
                    .collect();
                let (plugin, info) = plugins
                    .iter()
                    .find(|(plugin, _)| *plugin.id() == chain.slots[slot].plugin)
                    .map(|(plugin, info)| (plugin.clone(), (*info).clone()))
                    .ok_or_else(|| ToolError::message(not_found(&chain.slots[slot].plugin)))?;
                Ok(Found {
                    plugin,
                    info,
                    slot,
                    classes,
                    resolve,
                    definition: Some(Definition {
                        path: path.clone(),
                        chain,
                    }),
                })
            }
            (None, Some(target)) => {
                self.folders.unused(FOLDERS_WITHOUT_CHAIN)?;
                let classes = match discover(
                    helper,
                    target,
                    self.class.as_deref(),
                    None,
                    Dialogs::Unattended,
                )? {
                    Discovery::Found(classes) => classes,
                    Discovery::Failed(detail) => {
                        return Err(ToolError::message(format!("{SCAN_FAILED}: {detail}")));
                    }
                };
                let (plugin, info) = classes
                    .into_iter()
                    .next()
                    .ok_or_else(|| ToolError::message(NO_CLASS.to_owned()))?;
                Ok(Found {
                    classes: vec![Class::new(&plugin, &info)],
                    resolve: vec![plugin.clone()],
                    plugin,
                    info,
                    slot: 0,
                    definition: None,
                })
            }
            (None, None) => Err(ToolError::message(NO_TARGET_OR_CHAIN.to_owned())),
        }
    }
}
