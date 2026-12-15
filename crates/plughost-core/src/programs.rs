/// Maximum native factory program catalog returned by one plugin instance, and the most user
/// presets one lists.
pub const MAX_FACTORY_PRESETS: usize = 4096;

/// Native factory program identity, scoped to one plugin class.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FactoryPresetId {
    /// A program belonging to a VST3 unit and program list.
    Vst3 {
        /// Native unit ID owning the program list.
        unit_id: i32,
        /// Native program-list ID.
        list_id: i32,
        /// Zero-based native program index.
        program_index: i32,
    },
    /// An Audio Unit factory preset.
    AudioUnit {
        /// Native Audio Unit preset number.
        number: i64,
    },
}

/// A named native factory preset or program.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FactoryPreset {
    /// Format-specific selection token, scoped to the plugin class.
    pub id: FactoryPresetId,
    /// Native preset or program name.
    pub name: String,
    /// Native program-list name when the format groups factory programs.
    pub group: Option<String>,
}

impl FactoryPreset {
    /// A program outside any group.
    #[must_use]
    pub fn new(id: FactoryPresetId, name: impl Into<String>) -> FactoryPreset {
        FactoryPreset {
            id,
            name: name.into(),
            group: None,
        }
    }
}

/// A user preset a plugin keeps itself, as an Audio Unit does in its `userPresets`. The
/// application selects it by `number`, which the plugin gives and which is negative for an
/// Audio Unit.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct UserPreset {
    /// The plugin's number for the preset.
    pub number: i64,
    /// The preset's name.
    pub name: String,
}

impl UserPreset {
    /// The preset `number`, called `name`.
    #[must_use]
    pub fn new(number: i64, name: impl Into<String>) -> UserPreset {
        UserPreset {
            number,
            name: name.into(),
        }
    }
}
