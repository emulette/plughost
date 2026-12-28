/// Native parameter properties. All flags default to false.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ParameterFlags {
    /// The parameter has discrete values; `step_count` describes the intervals.
    pub discrete: bool,
    /// The plugin permits sample-timed automation for this parameter.
    pub automatable: bool,
    /// The value is observable but host edits are prohibited.
    pub read_only: bool,
    /// The native parameter is marked hidden from ordinary host interfaces.
    pub hidden: bool,
    /// This parameter controls native bypass.
    pub bypass: bool,
    /// The native parameter represents a labeled list of choices.
    pub list: bool,
    /// This parameter selects a native program.
    pub program_change: bool,
    /// A control can turn past either endpoint to the other (VST3 wrap-around or CLAP
    /// periodic). The normalized range for edits is unchanged.
    pub wrapping: bool,
    /// The Audio Unit marks this parameter for an expert view.
    pub expert: bool,
    /// The Audio Unit advertises ramped changes for this parameter.
    pub can_ramp: bool,
    /// The plugin takes modulation of this parameter ([`ParameterChange::modulation`]): CLAP's
    /// `CLAP_PARAM_IS_MODULATABLE`. Other formats have no modulation.
    pub modulatable: bool,
    /// How the plugin takes automation of this parameter for single notes
    /// ([`EventData::NoteParameter`](crate::EventData::NoteParameter) with a value): CLAP's
    /// `CLAP_PARAM_IS_AUTOMATABLE_PER_NOTE_ID`, `_PER_KEY`, `_PER_CHANNEL` and `_PER_PORT`. Other
    /// formats have none.
    pub note_automation: NoteScope,
    /// How the plugin takes modulation of this parameter for single notes
    /// ([`EventData::NoteParameter`](crate::EventData::NoteParameter) with an amount): CLAP's
    /// `CLAP_PARAM_IS_MODULATABLE_PER_NOTE_ID`, `_PER_KEY`, `_PER_CHANNEL` and `_PER_PORT`.
    /// Other formats have none.
    pub note_modulation: NoteScope,
}

/// The ways a plugin takes a parameter's changes for some notes only, as CLAP addresses them: by
/// a note's ID, by its key, by its channel, or by its port. A
/// [`NoteParameter`](crate::NoteParameter) needs the scope of the most specific field it
/// supplies, in that order. A wildcard key selects the channel or, with a wildcard channel,
/// the port.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct NoteScope {
    /// By the note's ID.
    pub note_id: bool,
    /// By the note's key, on one channel or across channels.
    pub key: bool,
    /// By channel, for every key on it.
    pub channel: bool,
    /// By port, for every channel and key.
    pub port: bool,
}

impl NoteScope {
    /// Whether the plugin takes the change for some notes in any of these ways.
    #[must_use]
    pub fn any(&self) -> bool {
        self.note_id || self.key || self.channel || self.port
    }
}

/// Native parameter identity, labels, normalized default, and edit capabilities.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ParameterInfo {
    /// VST3 or CLAP parameter ID, or Audio Unit parameter address.
    pub id: u64,
    /// Full native display name.
    pub title: String,
    /// Abbreviated native display name, or empty when unavailable. For Audio Units the
    /// request is for eight characters, falling back to the first eight of the full name.
    pub short_title: String,
    /// Native unit label, or empty when unavailable.
    pub units: String,
    /// Number of intervals; flags.discrete distinguishes a constant discrete value from continuous.
    pub step_count: u32,
    /// Native default, normalized to 0..=1. None when the format does not expose it.
    pub default_value: Option<f64>,
    /// Native capabilities and presentation flags.
    pub flags: ParameterFlags,
}

impl ParameterInfo {
    /// A continuous parameter without a default, short title, units or flags.
    #[must_use]
    pub fn new(id: u64, title: impl Into<String>) -> ParameterInfo {
        ParameterInfo {
            id,
            title: title.into(),
            short_title: String::new(),
            units: String::new(),
            step_count: 0,
            default_value: None,
            flags: ParameterFlags::default(),
        }
    }

    /// The parameter among `parameters` whose [`title`](Self::title) is `title`, matched
    /// exactly, case included. Find every title in one listing, such as the one
    /// `Chain::parameters` returns: finding asks the plugin nothing. The [`id`](Self::id) is the
    /// address to keep, since plugins can give two parameters one title.
    ///
    /// ```
    /// use plughost_core::ParameterInfo;
    ///
    /// // A listing with each parameter's value, as `Chain::parameters` returns it.
    /// let listing = vec![(ParameterInfo::new(7, "Gain"), Some(0.5))];
    /// let gain = ParameterInfo::find_by_title(listing.iter().map(|(info, _)| info), "Gain")?;
    /// assert_eq!(gain.id, 7);
    /// # Ok::<(), plughost_core::ParameterTitleError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`ParameterTitleError::NotFound`](crate::ParameterTitleError::NotFound) when no
    /// parameter has the title, and
    /// [`ParameterTitleError::Ambiguous`](crate::ParameterTitleError::Ambiguous) with the IDs of
    /// all that have it when more than one does.
    pub fn find_by_title<'a>(
        parameters: impl IntoIterator<Item = &'a ParameterInfo>,
        title: &str,
    ) -> Result<&'a ParameterInfo, crate::ParameterTitleError> {
        let mut found = parameters
            .into_iter()
            .filter(|parameter| parameter.title == title);
        let first = found.next().ok_or(crate::ParameterTitleError::NotFound)?;
        let others: Vec<u64> = found.map(|parameter| parameter.id).collect();
        if others.is_empty() {
            Ok(first)
        } else {
            Err(crate::ParameterTitleError::Ambiguous {
                ids: std::iter::once(first.id).chain(others).collect(),
            })
        }
    }

    /// Validates a writable, automatable normalized value and rounds discrete steps.
    /// Rejects non-finite values and values outside `0..=1` before quantization.
    ///
    /// # Errors
    ///
    /// Fails with [`crate::InputError::ParameterValue`] for a value that is not in `0..=1`,
    /// [`crate::InputError::ReadOnlyParameter`] for a read-only parameter, and
    /// [`crate::InputError::NotAutomatable`] for one that is not automatable.
    pub fn automation_value(&self, value: f64) -> Result<f64, crate::InputError> {
        self.validate_edit(value)?;
        if !self.flags.automatable {
            return Err(crate::InputError::NotAutomatable { id: self.id });
        }
        Ok(if self.step_count == 0 {
            value
        } else {
            (value * f64::from(self.step_count)).round() / f64::from(self.step_count)
        })
    }

    /// What a block's `change` gives this parameter: [`Self::automation_value`] for a value,
    /// and for a modulation its amount.
    ///
    /// # Errors
    ///
    /// As [`Self::automation_value`] for a value. For a modulation,
    /// [`crate::InputError::ReadOnlyParameter`] for a read-only parameter,
    /// [`crate::InputError::NotModulatable`] when the parameter does not take modulation, and
    /// [`crate::InputError::ParameterValue`] for an amount not in `-1..=1`.
    pub fn change_value(&self, change: &ParameterChange) -> Result<f64, crate::InputError> {
        if !change.modulation {
            return self.automation_value(change.value);
        }
        if self.flags.read_only {
            return Err(crate::InputError::ReadOnlyParameter { id: self.id });
        }
        if !self.flags.modulatable {
            return Err(crate::InputError::NotModulatable { id: self.id });
        }
        if !(-1.0..=1.0).contains(&change.value) {
            return Err(crate::InputError::ParameterValue);
        }
        Ok(change.value)
    }

    /// What a change of single notes, `change`, gives this parameter: as
    /// [`Self::change_value`] for the same change of every note, once its address is one the
    /// parameter takes. The [`NoteScope`] is [`ParameterFlags::note_automation`] for a value
    /// and [`ParameterFlags::note_modulation`] for an amount.
    ///
    /// # Errors
    ///
    /// [`crate::InputError::ReadOnlyParameter`] for a read-only parameter,
    /// [`crate::InputError::NotPerNote`] when the parameter does not take the change for a note
    /// addressed that way, and [`crate::InputError::ParameterValue`] for a value not in `0..=1`
    /// or an amount not in `-1..=1`.
    pub fn note_change_value(
        &self,
        change: &crate::NoteParameter,
    ) -> Result<f64, crate::InputError> {
        if self.flags.read_only {
            return Err(crate::InputError::ReadOnlyParameter { id: self.id });
        }
        let scope = if change.modulation {
            self.flags.note_modulation
        } else {
            self.flags.note_automation
        };
        let addressed = match change.note_id {
            Some(_) => scope.note_id,
            None if change.key != crate::Note::ANY => scope.key,
            None if change.channel != crate::Note::ANY => scope.channel,
            None => scope.port,
        };
        if !addressed {
            return Err(crate::InputError::NotPerNote { id: self.id });
        }
        let range = if change.modulation {
            -1.0..=1.0
        } else {
            0.0..=1.0
        };
        if !range.contains(&change.value) {
            return Err(crate::InputError::ParameterValue);
        }
        Ok(if change.modulation || self.step_count == 0 {
            change.value
        } else {
            (change.value * f64::from(self.step_count)).round() / f64::from(self.step_count)
        })
    }

    /// Rejects a host edit before a controller or processing queue is changed.
    #[doc(hidden)]
    pub fn validate_edit(&self, value: f64) -> Result<(), crate::InputError> {
        validate_normalized(value)?;
        if self.flags.read_only {
            return Err(crate::InputError::ReadOnlyParameter { id: self.id });
        }
        Ok(())
    }
}

/// A normalized parameter value that takes effect at a sample offset within a block, or a
/// modulation of the parameter from that offset ([`ParameterChange::modulation`]).
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct ParameterChange {
    /// Native parameter ID or Audio Unit address.
    pub id: u64,
    /// Zero-based sample offset relative to the supplied processing block.
    pub offset: usize,
    /// Finite normalized value in `0..=1`; for a modulation, its amount in `-1..=1`.
    pub value: f64,
    /// Whether this is a modulation, whose `value` is an amount the plugin adds to the
    /// parameter's normalized value, rather than a value.
    pub modulation: bool,
}

impl ParameterChange {
    /// Native parameter `id` taking normalized `value` from sample `offset`.
    #[must_use]
    pub const fn new(id: u64, offset: usize, value: f64) -> ParameterChange {
        ParameterChange {
            id,
            offset,
            value,
            modulation: false,
        }
    }

    /// Parameter `id` modulated by `amount` from sample `offset`, in normalized units: a CLAP
    /// plugin adds `amount` times the parameter's range to its value, which stays as it is,
    /// until the next modulation of the parameter, across blocks and renders of the instance
    /// that took it: an amount of 0 ends it, which the end of a render does not do. A fresh
    /// instance, as a chain loads for a state, a preset or a recovery, starts unmodulated, and
    /// whether a CLAP plugin keeps it through a reset or a reactivation is the plugin's. Only
    /// a parameter whose [`ParameterFlags::modulatable`] is set takes it: others, and every
    /// parameter of a VST3 plugin or an Audio Unit, refuse it as
    /// [`InputError::NotModulatable`](crate::InputError::NotModulatable).
    #[must_use]
    pub const fn modulation(id: u64, offset: usize, amount: f64) -> ParameterChange {
        ParameterChange {
            id,
            offset,
            value: amount,
            modulation: true,
        }
    }
}

/// A point on one slot's automation lane. Offsets are relative to the supplied block/render.
/// Points hold their value, or a modulation its amount, until the next point of their kind;
/// simultaneous points preserve input order.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct AutomationEvent {
    /// Zero-based index of the plugin slot receiving the change.
    pub slot: usize,
    /// Parameter ID, sample offset, and normalized value or modulation amount.
    pub change: ParameterChange,
}

impl AutomationEvent {
    /// `change` for the plugin in `slot`.
    #[must_use]
    pub const fn new(slot: usize, change: ParameterChange) -> AutomationEvent {
        AutomationEvent { slot, change }
    }
}

/// Checks nondecreasing offsets strictly below `frames`, finite normalized values and
/// modulation amounts in `-1..=1`. Does not query parameter metadata or enforce the per-block
/// event budget.
pub fn changes_fit(changes: &[ParameterChange], frames: usize) -> bool {
    changes.iter().all(|c| {
        let lowest = if c.modulation { -1.0 } else { 0.0 };
        c.offset < frames && (lowest..=1.0).contains(&c.value)
    }) && changes
        .windows(2)
        .all(|pair| pair[0].offset <= pair[1].offset)
}

/// Bound for caller text and native UTF-8 displays (VST3 has its own String128 output bound).
pub const PARAMETER_TEXT_BYTES: usize = 4096;

/// Rejects text containing NUL or exceeding `PARAMETER_TEXT_BYTES` UTF-8 bytes.
///
/// # Errors
///
/// Fails with [`crate::InputError::ParameterText`] for such text.
pub fn validate_parameter_text(text: &str) -> Result<(), crate::InputError> {
    if text.len() > PARAMETER_TEXT_BYTES || text.contains('\0') {
        Err(crate::InputError::ParameterText)
    } else {
        Ok(())
    }
}

/// Rejects non-finite values and values outside the inclusive normalized range `0..=1`.
///
/// # Errors
///
/// Fails with [`crate::InputError::ParameterValue`] for such a value.
pub fn validate_normalized(value: f64) -> Result<(), crate::InputError> {
    if (0.0..=1.0).contains(&value) {
        Ok(())
    } else {
        Err(crate::InputError::ParameterValue)
    }
}

/// One native unit or group in a parameter’s root-to-leaf hierarchy.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParameterGroup {
    /// VST3 unit ID, CLAP module path, or AU group key path.
    pub id: String,
    /// Native group display name.
    pub name: String,
    /// Native VST3 program-list association, when supplied by the unit.
    pub program_list_id: Option<i32>,
}

impl ParameterGroup {
    /// Each field as given.
    #[doc(hidden)]
    #[must_use]
    pub fn new(id: String, name: String, program_list_id: Option<i32>) -> ParameterGroup {
        ParameterGroup {
            id,
            name,
            program_list_id,
        }
    }
}

/// A fresh query. Endpoints describe the normalized mapping, not a linear scale.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ParameterDetails {
    /// Current parameter metadata, including flags.
    pub info: ParameterInfo,
    /// AU AudioUnitParameterUnit code. Other formats do not expose this unit enumeration.
    pub native_unit: Option<u32>,
    /// Raw Audio Unit parameter options, including its display scaling and preset flags.
    /// Other formats return `None`.
    pub native_flags: Option<u32>,
    /// Audio Unit parameter addresses to read again after this parameter changes, in native
    /// order. Empty if unavailable. At most 65,536 addresses are returned.
    pub dependents: Vec<u64>,
    /// Zero-based position in the Audio Unit's overview, requesting the number of parameters
    /// in its tree (up to 65,536), or `None` if absent.
    pub overview_index: Option<u32>,
    /// Native value corresponding to normalized zero.
    pub plain_at_zero: f64,
    /// Native value corresponding to normalized one.
    pub plain_at_one: f64,
    /// The current native value as the plugin reports it, not clamped to the range between
    /// `plain_at_zero` and `plain_at_one`, so a value the plugin holds outside it shows; `None`
    /// when the plugin gives none or one that is not finite. A VST3 controller's normalized value
    /// is converted with the controller's own `normalizedParamToPlain`.
    pub value: Option<f64>,
    /// Root to leaf. None means unavailable; Some(empty) is ungrouped.
    pub groups: Option<Vec<ParameterGroup>>,
}

impl ParameterDetails {
    /// Details with only the parameter description and the two endpoints.
    #[must_use]
    pub fn new(info: ParameterInfo, plain_at_zero: f64, plain_at_one: f64) -> ParameterDetails {
        ParameterDetails {
            info,
            native_unit: None,
            native_flags: None,
            dependents: Vec::new(),
            overview_index: None,
            plain_at_zero,
            plain_at_one,
            value: None,
            groups: None,
        }
    }
}

/// Maximum number of discrete choices returned by a single page request.
pub const PARAMETER_CHOICE_PAGE_SIZE: u32 = 256;

/// One discrete parameter choice and its native display conversion.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ParameterChoice {
    /// Zero-based discrete choice index.
    pub index: u64,
    /// Choice value in the inclusive normalized range `0..=1`.
    pub normalized: f64,
    /// Value expressed in the plugin’s native units.
    pub plain: f64,
    /// Native display text for this choice.
    pub text: String,
}

impl ParameterChoice {
    /// Each field as given.
    #[doc(hidden)]
    #[must_use]
    pub fn new(index: u64, normalized: f64, plain: f64, text: String) -> ParameterChoice {
        ParameterChoice {
            index,
            normalized,
            plain,
            text,
        }
    }
}

/// A bounded slice of a discrete parameter’s native choices.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ParameterChoicePage {
    /// Total number of discrete choices, including both endpoints.
    pub total: u64,
    /// Index of the first returned choice.
    pub start: u64,
    /// Choices in ascending index order; the final page may be shorter than requested.
    pub choices: Vec<ParameterChoice>,
}

impl ParameterChoicePage {
    /// Each field as given.
    #[doc(hidden)]
    #[must_use]
    pub fn new(total: u64, start: u64, choices: Vec<ParameterChoice>) -> ParameterChoicePage {
        ParameterChoicePage {
            total,
            start,
            choices,
        }
    }
}

/// Checks the page-size limit and the representable discrete-choice index range.
///
/// # Errors
///
/// Fails with [`crate::InputError::ParameterChoicePage`] for a page that is empty, longer
/// than [`PARAMETER_CHOICE_PAGE_SIZE`] or starts past `u32::MAX + 1`.
pub fn validate_choice_page(start: u64, count: u32) -> Result<(), crate::InputError> {
    if count == 0 || count > PARAMETER_CHOICE_PAGE_SIZE || start > u64::from(u32::MAX) + 1 {
        Err(crate::InputError::ParameterChoicePage)
    } else {
        Ok(())
    }
}

/// A function a VST3 plugin can name one of its parameters for, with `IParameterFunctionName`,
/// so a host finds the parameter without knowing its title. Other formats name none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ParameterFunction {
    /// Switches the plugin to a mode with lower latency (`LowLatencyMode`).
    LowLatencyMode,
    /// The mix of the processed and the unprocessed signal (`DryWetMix`).
    DryWetMix,
    /// Sets the plugin's parameters to random values (`Randomize`).
    Randomize,
    /// A compressor's gain reduction, read only (`Comp:GainReduction`).
    GainReduction,
    /// The largest gain reduction since it was last reset (`Comp:GainReductionMax`).
    GainReductionMax,
    /// The gain reduction held at its peak (`Comp:GainReductionPeakHold`).
    GainReductionPeakHold,
    /// Resets [`Self::GainReductionMax`] (`Comp:ResetGainReductionMax`).
    ResetGainReductionMax,
    /// A panner's position from left to right (`PanPosCenterX`).
    PanX,
    /// A panner's position from front to back (`PanPosCenterY`): 0 is the front, 1 the rear.
    PanY,
    /// A panner's position from bottom to top (`PanPosCenterZ`).
    PanZ,
}

impl ParameterFunction {
    /// Every function, in declaration order. A release may add functions.
    pub const ALL: &'static [ParameterFunction] = &[
        ParameterFunction::LowLatencyMode,
        ParameterFunction::DryWetMix,
        ParameterFunction::Randomize,
        ParameterFunction::GainReduction,
        ParameterFunction::GainReductionMax,
        ParameterFunction::GainReductionPeakHold,
        ParameterFunction::ResetGainReductionMax,
        ParameterFunction::PanX,
        ParameterFunction::PanY,
        ParameterFunction::PanZ,
    ];

    /// The name VST3 gives the function, as `IParameterFunctionName` takes it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            ParameterFunction::LowLatencyMode => "LowLatencyMode",
            ParameterFunction::DryWetMix => "DryWetMix",
            ParameterFunction::Randomize => "Randomize",
            ParameterFunction::GainReduction => "Comp:GainReduction",
            ParameterFunction::GainReductionMax => "Comp:GainReductionMax",
            ParameterFunction::GainReductionPeakHold => "Comp:GainReductionPeakHold",
            ParameterFunction::ResetGainReductionMax => "Comp:ResetGainReductionMax",
            ParameterFunction::PanX => "PanPosCenterX",
            ParameterFunction::PanY => "PanPosCenterY",
            ParameterFunction::PanZ => "PanPosCenterZ",
        }
    }
}

/// The most remote controls pages read from a plugin; the plugin's later pages are left out.
pub const MAX_REMOTE_CONTROL_PAGES: usize = 1024;

/// The number of parameters a remote controls page maps.
pub const REMOTE_CONTROLS_PER_PAGE: usize = 8;

/// A page of eight controls a CLAP plugin maps its parameters to with `remote-controls`, for a
/// hardware controller or a host's quick controls. Other formats give no pages.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RemoteControlPage {
    /// The section the page is in, which hosts may show as a level above the pages; empty when
    /// the plugin names none.
    pub section: String,
    /// The plugin's ID of the page.
    pub id: u32,
    /// The page's name.
    pub name: String,
    /// The parameter each control is mapped to, by its ID, or `None` for a control left empty.
    pub parameters: [Option<u64>; REMOTE_CONTROLS_PER_PAGE],
    /// Whether the page belongs to the loaded preset rather than to the plugin.
    pub for_preset: bool,
}

impl RemoteControlPage {
    /// Each field as given.
    #[doc(hidden)]
    #[must_use]
    pub fn new(
        section: String,
        id: u32,
        name: String,
        parameters: [Option<u64>; REMOTE_CONTROLS_PER_PAGE],
        for_preset: bool,
    ) -> RemoteControlPage {
        RemoteControlPage {
            section,
            id,
            name,
            parameters,
            for_preset,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_normalized_value_is_a_finite_number_from_zero_to_one() {
        for value in [0.0, 0.5, 1.0] {
            assert_eq!(validate_normalized(value), Ok(()));
        }
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.1, 1.1] {
            assert_eq!(
                validate_normalized(value),
                Err(crate::InputError::ParameterValue)
            );
        }
    }

    #[test]
    fn changes_fit_a_block_in_offset_order_with_values_in_range() {
        let change = |offset, value| ParameterChange::new(0, offset, value);
        assert!(changes_fit(&[change(0, 0.0), change(63, 1.0)], 64));
        assert!(changes_fit(&[ParameterChange::modulation(0, 0, -1.0)], 64));
        for changes in [
            vec![change(0, f64::NAN)],
            vec![change(0, f64::INFINITY)],
            vec![change(0, -0.1)],
            vec![change(0, 1.1)],
            vec![ParameterChange::modulation(0, 0, -1.1)],
            vec![change(64, 0.5)],
            vec![change(32, 0.2), change(0, 0.3)],
        ] {
            assert!(!changes_fit(&changes, 64), "{changes:?}");
        }
    }
}
