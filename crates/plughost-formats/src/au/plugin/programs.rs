use super::{AuError, Plugin, lock};
use objc2::rc::Retained;
use objc2_audio_toolbox::AUAudioUnitPreset;
use objc2_foundation::NSArray;
use plughost_core::{FactoryPreset, FactoryPresetId, MAX_FACTORY_PRESETS, UserPreset};

impl Plugin {
    pub(crate) fn factory_presets(&self) -> Result<Vec<FactoryPreset>, AuError> {
        let unit = self.shared_unit()?;
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        let Some(presets) = (unsafe { unit.factoryPresets() }) else {
            return Ok(Vec::new());
        };
        if presets.count() > MAX_FACTORY_PRESETS {
            return Err(AuError::FactoryPresetMetadata);
        }
        let mut seen = std::collections::HashSet::new();
        (0..presets.count())
            .map(|index| {
                let preset = presets.objectAtIndex(index);
                // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
                let number = unsafe { preset.number() } as i64;
                if number < 0 || !seen.insert(number) {
                    return Err(AuError::FactoryPresetMetadata);
                }
                Ok(FactoryPreset::new(
                    FactoryPresetId::AudioUnit { number },
                    // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
                    super::text(&*unsafe { preset.name() }),
                ))
            })
            .collect()
    }

    /// Selects an advertised native factory preset. AU provides no asynchronous completion
    /// signal for its setter; returning confirms the selected identity, not render readiness.
    pub(crate) fn select_factory_preset(&mut self, id: &FactoryPresetId) -> Result<(), AuError> {
        let FactoryPresetId::AudioUnit { number } = id else {
            return Err(AuError::FactoryPreset);
        };
        if !self
            .factory_presets()?
            .iter()
            .any(|preset| preset.id == *id)
        {
            return Err(AuError::FactoryPreset);
        }
        let engine = lock(&self.engine);
        let unit = engine.unit()?;
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        let presets = unsafe { unit.factoryPresets() }.ok_or(AuError::FactoryPreset)?;
        if presets.count() > MAX_FACTORY_PRESETS {
            return Err(AuError::FactoryPresetMetadata);
        }
        let preset = find(&presets, *number).ok_or(AuError::FactoryPreset)?;
        drop(engine);
        self.select(&preset, *number, AuError::FactoryPresetSelection)
    }

    /// Lists the user presets of a unit that supports them, without the files of the user's
    /// preset folder an application reads itself; a unit that does not gives none.
    pub(crate) fn user_presets(&self) -> Result<Vec<UserPreset>, AuError> {
        match self.user_preset_list()? {
            Some(presets) => listed(&presets),
            None => Ok(Vec::new()),
        }
    }

    /// Selects a user preset the unit lists. Only a unit that supports user presets is given
    /// one: `AUAudioUnit` warns that another may take it wrongly.
    pub(crate) fn select_user_preset(&mut self, number: i64) -> Result<(), AuError> {
        // The unit may read its list from disk or across processes, so it is asked once.
        let presets = self
            .user_preset_list()?
            .ok_or(AuError::UserPresetsUnsupported)?;
        if !listed(&presets)?
            .iter()
            .any(|preset| preset.number == number)
        {
            return Err(AuError::UserPreset);
        }
        let preset = find(&presets, number).ok_or(AuError::UserPreset)?;
        self.select(&preset, number, AuError::UserPresetSelection)
    }

    /// The unit's `userPresets`, or `None` when it does not support user presets.
    fn user_preset_list(&self) -> Result<Option<Retained<NSArray<AUAudioUnitPreset>>>, AuError> {
        let unit = self.shared_unit()?;
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        if !unsafe { unit.supportsUserPresets() } {
            return Ok(None);
        }
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        let presets = unsafe { unit.userPresets() };
        if presets.count() > MAX_FACTORY_PRESETS {
            return Err(AuError::UserPresetMetadata);
        }
        Ok(Some(presets))
    }

    /// Makes `preset` the unit's current preset and checks that the unit took it. AU provides
    /// no asynchronous completion signal for its setter; returning confirms the selected
    /// identity, not render readiness.
    fn select(
        &mut self,
        preset: &AUAudioUnitPreset,
        number: i64,
        refused: AuError,
    ) -> Result<(), AuError> {
        let engine = lock(&self.engine);
        let unit = engine.unit()?;
        let before = engine
            .prepared
            .is_none()
            .then(|| super::snapshot(unit, plughost_core::StatePurpose::Preset));
        // SAFETY: a Retained keeps the unit alive, and the preset is one the unit listed.
        unsafe { unit.setCurrentPreset(Some(preset)) };
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        let selected = unsafe { unit.currentPreset() };
        let taken = selected.is_some_and(|selected| {
            // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
            let selected = unsafe { selected.number() };
            selected as i64 == number
        });
        if !taken {
            return Err(refused);
        }
        self.restored_unprepared = match before {
            Some(before) => {
                // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
                let state = unsafe { unit.fullState() }.ok_or(AuError::State)?;
                let purpose = plughost_core::StatePurpose::Preset;
                Some(super::Restored::new(unit, before, state, purpose))
            }
            None => None,
        };
        Ok(())
    }
}

/// The preset of `presets` numbered `number`.
fn find(presets: &NSArray<AUAudioUnitPreset>, number: i64) -> Option<Retained<AUAudioUnitPreset>> {
    (0..presets.count())
        .map(|index| presets.objectAtIndex(index))
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        .find(|preset| unsafe { preset.number() } as i64 == number)
}

/// The user presets of `presets`, each numbered once and below zero.
fn listed(presets: &NSArray<AUAudioUnitPreset>) -> Result<Vec<UserPreset>, AuError> {
    let mut seen = std::collections::HashSet::new();
    (0..presets.count())
        .map(|index| {
            let preset = presets.objectAtIndex(index);
            // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
            let number = unsafe { preset.number() } as i64;
            if number >= 0 || !seen.insert(number) {
                return Err(AuError::UserPresetMetadata);
            }
            Ok(UserPreset::new(
                number,
                // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
                super::text(&*unsafe { preset.name() }),
            ))
        })
        .collect()
}
