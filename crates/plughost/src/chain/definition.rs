//! Chain definitions: a serial chain's plugins, each with its state, parameter values and host
//! bypass, and the chain's main bus layouts, in a file that an application, the command line and
//! an agent share.

mod errors;
mod stored;

use std::path::{Path, PathBuf};

use plughost_core::{
    ChainLayout, MAX_STATE_BYTES, ParameterInfo, PluginId, PluginRef, PluginState,
};

use crate::{Chain, ChainSlot, SpawnOptions};
pub use errors::DefinitionError;

/// The longest definition file read: room for several slots' largest inline states, in base64.
/// Larger states belong in state files.
const MAX_DEFINITION_BYTES: usize = 1 << 30;
/// The longest state file read, the longest [`PluginState::from_bytes`] takes: an identity and a
/// payload of `MAX_STATE_BYTES` each, the 16-byte header, and the 12-byte headers of three
/// sections, the identity, the VST3 component and its controller.
const MAX_STATE_FILE_BYTES: usize = 2 * MAX_STATE_BYTES + 16 + 3 * 12;

/// The schema [`ChainDefinition::to_json`] writes and the newest [`ChainDefinition::parse`]
/// reads. A file of a later schema is refused, so that a newer version's fields are not dropped
/// unread.
pub const CHAIN_DEFINITION_SCHEMA: u32 = 1;

/// A serial chain to open: its slots in order, each a plugin by its [`PluginId`] with what to
/// give it, and optionally its main bus layouts. Each slot's first event output feeds the next
/// slot's first event input, as [`Chain::main_bus_config`] routes them, so a MIDI effect before
/// an instrument plays it.
///
/// It is stored as JSON: [`Self::parse`] reads JSON5, so a file written by hand can have
/// comments, and [`Self::to_json`] writes JSON. A file needs its `schema` and each slot its
/// `plugin`; other fields it leaves out take their defaults, and fields it has that this version
/// does not know are refused.
///
/// Two definitions are equal when their slots, their layouts and the directories their relative
/// state file paths count from are.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct ChainDefinition {
    /// The slots, in chain order.
    pub slots: Vec<SlotDefinition>,
    /// The main bus layouts to prepare the chain in, as [`Chain::main_bus_config`] takes them:
    /// what the first slot takes and what each slot gives. `None`, the default, leaves them to
    /// the application.
    pub layout: Option<ChainLayout>,
    /// The directory a relative state file path counts from.
    directory: PathBuf,
}

impl ChainDefinition {
    /// A chain of `slots`, with no layout.
    #[must_use]
    pub fn new(slots: Vec<SlotDefinition>) -> ChainDefinition {
        ChainDefinition {
            slots,
            layout: None,
            directory: PathBuf::new(),
        }
    }

    /// Sets the chain's main bus layouts.
    #[must_use]
    pub fn with_layout(mut self, layout: ChainLayout) -> ChainDefinition {
        self.layout = Some(layout);
        self
    }

    /// Reads the JSON5 definition `text`, in which a state file's relative path counts from
    /// `directory` when the chain opens.
    ///
    /// # Errors
    ///
    /// [`DefinitionError::Syntax`] for text that is not a definition: not JSON5, without a
    /// `schema`, with a field this version does not know or a value of the wrong kind, a
    /// parameter without exactly one address and one value or with a `null` one, or a layout of
    /// an unknown name or with other than one output for each slot.
    /// [`DefinitionError::Schema`] for a schema later than [`CHAIN_DEFINITION_SCHEMA`], and
    /// [`DefinitionError::State`] for an inline state that is not a state plughost wrote.
    pub fn parse(text: &str, directory: &Path) -> Result<ChainDefinition, DefinitionError> {
        stored::parse(text, directory)
    }

    /// Reads a definition already parsed from JSON or JSON5, as [`Self::parse`] does.
    #[cfg(feature = "file")]
    pub(crate) fn from_value(
        value: serde_json::Value,
        directory: &Path,
    ) -> Result<ChainDefinition, DefinitionError> {
        stored::from_value(value, directory)
    }

    /// Reads the definition file at `path`, in which a state file's relative path counts from
    /// the file's directory when the chain opens.
    ///
    /// # Errors
    ///
    /// [`DefinitionError::Read`] for a file that cannot be read or is longer than 1 GiB, which
    /// holds about six of the largest inline states, and as [`Self::parse`].
    pub fn read(path: &Path) -> Result<ChainDefinition, DefinitionError> {
        let text =
            crate::read::text_within(path, MAX_DEFINITION_BYTES).map_err(DefinitionError::Read)?;
        let directory = path.parent().unwrap_or(Path::new(""));
        ChainDefinition::parse(&text, directory)
    }

    /// The definition as pretty-printed JSON of schema [`CHAIN_DEFINITION_SCHEMA`]. Inline states
    /// are base64 text, and state files keep the paths they have, written with `/` between
    /// components on every platform.
    ///
    /// # Errors
    ///
    /// [`DefinitionError::NonFinite`] for a normalized or plain value that is NaN or infinite,
    /// [`DefinitionError::PathEncoding`] for a state file path that is not Unicode, and
    /// [`DefinitionError::LayoutSlots`] for a layout without one output for each slot.
    pub fn to_json(&self) -> Result<String, DefinitionError> {
        stored::to_json(self)
    }

    /// Writes the definition to the file at `path`, as [`Self::to_json`] gives it. State files'
    /// relative paths are written as they are, so they count from `path`'s directory when the
    /// file is read.
    ///
    /// # Errors
    ///
    /// [`DefinitionError::Write`] for a file that cannot be written, and as [`Self::to_json`].
    pub fn write(&self, path: &Path) -> Result<(), DefinitionError> {
        std::fs::write(path, self.to_json()?).map_err(DefinitionError::Write)
    }

    /// Starts a chain of the definition's slots with `helper` and `options`, as
    /// [`Chain::spawn`] does, finding each slot's plugin with `resolve`, such as
    /// [`Catalog::resolve`](crate::Catalog::resolve). Each slot's plugin restores the slot's
    /// state, then takes its parameter values in order, then its host bypass. A parameter's
    /// title is found in one listing of the slot's parameters, and a plain or text value is
    /// converted by the plugin. The chain is not prepared: prepare it in
    /// [`Self::layout`], or in the layouts the application picks.
    ///
    /// # Errors
    ///
    /// [`DefinitionError::Plugin`] for a plugin `resolve` does not find,
    /// [`DefinitionError::StateFile`] for a state file that cannot be read or is longer than any
    /// state, a little over twice [`MAX_STATE_BYTES`], [`DefinitionError::State`] for one that is
    /// not a state plughost wrote, [`DefinitionError::Parameter`] for a title that no parameter or
    /// more than one has, and [`DefinitionError::Chain`] when the
    /// chain does not start or a slot refuses its state, a value or its host bypass.
    pub fn open(
        &self,
        helper: &Path,
        resolve: impl Fn(&PluginId) -> Option<PluginRef>,
        options: &SpawnOptions,
    ) -> Result<Chain, DefinitionError> {
        let mut slots = Vec::with_capacity(self.slots.len());
        for (index, slot) in self.slots.iter().enumerate() {
            let plugin = resolve(&slot.plugin).ok_or_else(|| DefinitionError::Plugin {
                slot: index,
                plugin: slot.plugin.clone(),
            })?;
            let mut chain_slot = ChainSlot::new(plugin);
            if let Some(state) = &slot.state {
                chain_slot = chain_slot.with_state(state.load(&self.directory, index)?);
            }
            slots.push(chain_slot);
        }
        let mut chain = Chain::spawn(helper, &slots, options).map_err(DefinitionError::Chain)?;
        for (index, slot) in self.slots.iter().enumerate() {
            slot.apply(&mut chain, index)?;
        }
        Ok(chain)
    }
}

/// A chain slot: the plugin, what to give it, and its name and vendor for people, which a
/// definition keeps so that it can be read where the plugin is not installed.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SlotDefinition {
    /// The plugin class.
    pub plugin: PluginId,
    /// The plugin's name for people; empty by default.
    pub name: String,
    /// The plugin's vendor for people; empty by default.
    pub vendor: String,
    /// The state the plugin restores when it loads; `None`, the default, for its initial state.
    pub state: Option<SlotState>,
    /// Parameter values the plugin takes after its state, in order; none by default.
    pub parameters: Vec<ParameterSetting>,
    /// Whether the host bypasses the slot, as [`Chain::set_host_bypass`] does; `false` by
    /// default. While bypassed, the slot's main audio passes the plugin by, but the plugin still
    /// takes its events and its event outputs still go on to the next slot. A slot without a
    /// main audio input and output, such as a MIDI effect, cannot be host bypassed.
    pub host_bypass: bool,
}

impl SlotDefinition {
    /// A slot of `plugin` with nothing to give it.
    #[must_use]
    pub fn new(plugin: PluginId) -> SlotDefinition {
        SlotDefinition {
            plugin,
            name: String::new(),
            vendor: String::new(),
            state: None,
            parameters: Vec::new(),
            host_bypass: false,
        }
    }

    /// Sets the plugin's name and vendor for people.
    #[must_use]
    pub fn with_names(mut self, name: impl Into<String>, vendor: impl Into<String>) -> Self {
        self.name = name.into();
        self.vendor = vendor.into();
        self
    }

    /// Sets the state the plugin restores when it loads.
    #[must_use]
    pub fn with_state(mut self, state: SlotState) -> SlotDefinition {
        self.state = Some(state);
        self
    }

    /// Adds a parameter value, taken after those added before it.
    #[must_use]
    pub fn with_parameter(mut self, setting: ParameterSetting) -> SlotDefinition {
        self.parameters.push(setting);
        self
    }

    /// Turns the slot's host bypass on or off.
    #[must_use]
    pub fn with_host_bypass(mut self, enabled: bool) -> SlotDefinition {
        self.host_bypass = enabled;
        self
    }

    /// Gives the plugin in `slot` of `chain` the slot's parameter values and host bypass.
    fn apply(&self, chain: &mut Chain, slot: usize) -> Result<(), DefinitionError> {
        if !self.parameters.is_empty() {
            let listing: Vec<ParameterInfo> = chain
                .parameters(slot)
                .map_err(DefinitionError::Chain)?
                .into_iter()
                .map(|(info, _)| info)
                .collect();
            for setting in &self.parameters {
                let id = setting.parameter.id(&listing, slot)?;
                let value = match &setting.value {
                    ParameterValue::Normalized(value) => Ok(*value),
                    ParameterValue::Plain(plain) => chain.parameter_to_normalized(slot, id, *plain),
                    ParameterValue::Text(text) => chain.parameter_from_text(slot, id, text),
                }
                .map_err(DefinitionError::Chain)?;
                chain
                    .set_parameter(slot, id, value)
                    .map_err(DefinitionError::Chain)?;
            }
        }
        if self.host_bypass {
            chain
                .set_host_bypass(slot, true)
                .map_err(DefinitionError::Chain)?;
        }
        Ok(())
    }
}

/// The state a slot's plugin restores when it loads.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum SlotState {
    /// A state held in the definition, stored as the base64 text of
    /// [`PluginState::to_bytes`].
    Inline(PluginState),
    /// A file of [`PluginState::to_bytes`], such as a large state, read when the chain opens. A
    /// relative path counts from the definition's directory: the file's for
    /// [`ChainDefinition::read`], the one given to [`ChainDefinition::parse`], and the current
    /// directory for a definition made with [`ChainDefinition::new`].
    File(PathBuf),
}

impl SlotState {
    /// The state for `slot`, read from its file, relative to `directory`, if it has one.
    fn load(&self, directory: &Path, slot: usize) -> Result<PluginState, DefinitionError> {
        match self {
            SlotState::Inline(state) => Ok(state.clone()),
            SlotState::File(path) => {
                let bytes = crate::read::within(&directory.join(path), MAX_STATE_FILE_BYTES)
                    .map_err(|error| DefinitionError::StateFile { slot, error })?;
                PluginState::from_bytes(&bytes)
                    .map_err(|error| DefinitionError::State { slot, error })
            }
        }
    }
}

/// A value for one of a slot's parameters.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ParameterSetting {
    /// The parameter.
    pub parameter: ParameterAddress,
    /// Its value.
    pub value: ParameterValue,
}

impl ParameterSetting {
    /// `value` for `parameter`.
    #[must_use]
    pub fn new(parameter: ParameterAddress, value: ParameterValue) -> ParameterSetting {
        ParameterSetting { parameter, value }
    }
}

/// Which parameter a setting addresses. The ID is the address to keep; a title is a convenience,
/// found as [`ParameterInfo::find_by_title`] finds it. Indexes are not addresses: they change
/// when a plugin's parameters change order.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParameterAddress {
    /// The parameter's [`ParameterInfo::id`].
    Id(u64),
    /// The parameter's [`ParameterInfo::title`], matched exactly, case included.
    Title(String),
}

impl ParameterAddress {
    /// The ID of the parameter this addresses in `slot`, whose parameters are `listing`.
    fn id(&self, listing: &[ParameterInfo], slot: usize) -> Result<u64, DefinitionError> {
        match self {
            ParameterAddress::Id(id) => Ok(*id),
            ParameterAddress::Title(title) => ParameterInfo::find_by_title(listing, title)
                .map(|info| info.id)
                .map_err(|error| DefinitionError::Parameter {
                    slot,
                    title: title.clone(),
                    error,
                }),
        }
    }
}

/// A parameter value. Normalized is the canonical form: plain and text values are converted by
/// the plugin when the chain opens.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ParameterValue {
    /// A normalized value in `0..=1`.
    Normalized(f64),
    /// A value in the plugin's native units, as [`Chain::parameter_to_normalized`] takes it.
    Plain(f64),
    /// Display text, as [`Chain::parameter_from_text`] takes it.
    Text(String),
}
