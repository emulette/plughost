use super::{AuError, Plugin, lock};
use objc2::rc::Retained;
use objc2_audio_toolbox::AUAudioUnitPreset;
use objc2_foundation::NSArray;
use plughost_core::{MAX_FACTORY_PRESETS, UserPreset};

impl Plugin {
    /// The unit's `userPresets`, or `None` when it does not support user presets.
    pub(super) fn user_preset_list(
        &self,
    ) -> Result<Option<Retained<NSArray<AUAudioUnitPreset>>>, AuError> {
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
    pub(super) fn select(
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
        let project = self
            .restored_unprepared
            .as_ref()
            .and_then(|pending| pending.document(unit));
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
                Some(super::Restored::new(unit, before, state, purpose, project))
            }
            None => None,
        };
        Ok(())
    }
}

/// The preset of `presets` numbered `number`.
pub(super) fn find(
    presets: &NSArray<AUAudioUnitPreset>,
    number: i64,
) -> Option<Retained<AUAudioUnitPreset>> {
    (0..presets.count())
        .map(|index| presets.objectAtIndex(index))
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        .find(|preset| unsafe { preset.number() } as i64 == number)
}

/// The user presets of `presets`, each numbered once and below zero.
pub(super) fn listed(presets: &NSArray<AUAudioUnitPreset>) -> Result<Vec<UserPreset>, AuError> {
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
