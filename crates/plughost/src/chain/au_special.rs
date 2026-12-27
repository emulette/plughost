//! Native Audio Unit v2 requests handled on the helper's main thread.
use super::*;
use plughost_core::internal::{AU_MAX_RECORDS, AU_MAX_TEXT_BYTES};
use plughost_core::{AuMidiMapping, AuMigrationSource, InputError};

fn valid_mapping(mapping: &AuMidiMapping) -> bool {
    mapping.sub_range.into_iter().all(f32::is_finite)
}

impl Chain {
    /// Queries whether this AUv2 instrument implements MusicDevice note instances.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_supports_start_stop_note(&mut self, slot: usize) -> Result<bool, Error> {
        match self.request(
            Request::AuSupportsStartStopNote { slot },
            self.timeouts.control,
        )? {
            Response::AuSupportsStartStopNote(value) => Ok(value),
            _ => Err(self.protocol_error()),
        }
    }

    /// Starts a note on an initialized AUv2 instrument, returning its native instance ID.
    /// Pitch and velocity may be fractional in [0, 128). Offset is in sample frames.
    /// Keep the group and ID to stop this note, even when another note has the same pitch.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_start_note(
        &mut self,
        slot: usize,
        group: u32,
        pitch: f32,
        velocity: f32,
        offset: u32,
    ) -> Result<u32, Error> {
        match self.request(
            Request::AuStartNote {
                slot,
                group,
                pitch,
                velocity,
                offset,
            },
            self.timeouts.control,
        )? {
            Response::AuStartNote(value) => Ok(value),
            _ => Err(self.protocol_error()),
        }
    }

    /// Stops the AUv2 note instance by group and ID at the given frame offset.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_stop_note(
        &mut self,
        slot: usize,
        group: u32,
        note: u32,
        offset: u32,
    ) -> Result<(), Error> {
        self.request_done(
            Request::AuStopNote {
                slot,
                group,
                note,
                offset,
            },
            self.timeouts.control,
        )
    }

    /// Lists the native AUv2 parameter-to-MIDI mappings.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_midi_mappings(&mut self, slot: usize) -> Result<Vec<AuMidiMapping>, Error> {
        match self.request(Request::AuMidiMappings { slot }, self.timeouts.control)? {
            Response::AuMidiMappings(value)
                if value.len() <= AU_MAX_RECORDS && value.iter().all(valid_mapping) =>
            {
                Ok(value)
            }
            _ => Err(self.protocol_error()),
        }
    }

    /// Replaces up to 65,536 native AUv2 mappings. An empty slice removes them all.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_set_midi_mappings(
        &mut self,
        slot: usize,
        mappings: &[AuMidiMapping],
    ) -> Result<(), Error> {
        if mappings.len() > AU_MAX_RECORDS {
            return Err(Error::Input {
                slot: Some(slot),
                error: InputError::AuControl,
            });
        }
        self.request_done(
            Request::AuSetMidiMappings {
                slot,
                mappings: mappings.to_vec(),
            },
            self.timeouts.control,
        )
    }

    /// Adds a native AUv2 parameter-to-MIDI mapping.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_add_midi_mapping(
        &mut self,
        slot: usize,
        mapping: AuMidiMapping,
    ) -> Result<(), Error> {
        self.request_done(
            Request::AuAddMidiMapping { slot, mapping },
            self.timeouts.control,
        )
    }

    /// Removes a native AUv2 parameter-to-MIDI mapping. Units that match by parameter
    /// alone can take zero status and data bytes.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_remove_midi_mapping(
        &mut self,
        slot: usize,
        mapping: AuMidiMapping,
    ) -> Result<(), Error> {
        self.request_done(
            Request::AuRemoveMidiMapping { slot, mapping },
            self.timeouts.control,
        )
    }

    /// Arms the AUv2 hot mapping for a target parameter, or cancels learning with None.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_learn_midi_mapping(
        &mut self,
        slot: usize,
        target: Option<AuMidiMapping>,
    ) -> Result<(), Error> {
        self.request_done(
            Request::AuLearnMidiMapping { slot, target },
            self.timeouts.control,
        )
    }

    /// Reads the AUv2 hot mapping after MIDI input. None means no mapping is available yet.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_learned_midi_mapping(&mut self, slot: usize) -> Result<Option<AuMidiMapping>, Error> {
        match self.request(
            Request::AuLearnedMidiMapping { slot },
            self.timeouts.control,
        )? {
            Response::AuLearnedMidiMapping(value) if value.as_ref().is_none_or(valid_mapping) => {
                Ok(value)
            }
            _ => Err(self.protocol_error()),
        }
    }

    /// Reads the AUv2 nickname, when set.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_nickname(&mut self, slot: usize) -> Result<Option<String>, Error> {
        match self.request(Request::AuNickname { slot }, self.timeouts.control)? {
            Response::AuNickname(value)
                if value.as_ref().is_none_or(|s| s.len() <= AU_MAX_TEXT_BYTES) =>
            {
                Ok(value)
            }
            _ => Err(self.protocol_error()),
        }
    }

    /// Sets the AUv2 nickname (up to 64 KiB UTF-8), or clears it with None. A nickname
    /// follows its slot across moves and state changes, and recovery of the same plugin class.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_set_nickname(&mut self, slot: usize, nickname: Option<&str>) -> Result<(), Error> {
        if nickname.is_some_and(|s| s.len() > AU_MAX_TEXT_BYTES) {
            return Err(Error::Input {
                slot: Some(slot),
                error: InputError::AuControl,
            });
        }
        self.request_done(
            Request::AuSetNickname {
                slot,
                nickname: nickname.map(str::to_owned),
            },
            self.timeouts.control,
        )?;
        self.slot_contexts[slot].au_nickname = nickname.map(str::to_owned);
        Ok(())
    }

    /// Reads the AUv2 icon location as a URL string without loading the resource.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_icon_url(&mut self, slot: usize) -> Result<Option<String>, Error> {
        match self.request(Request::AuIconUrl { slot }, self.timeouts.control)? {
            Response::AuIconUrl(value)
                if value.as_ref().is_none_or(|s| s.len() <= AU_MAX_TEXT_BYTES) =>
            {
                Ok(value)
            }
            _ => Err(self.protocol_error()),
        }
    }

    /// Lists the plugins the AUv2 unit declares it can replace.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_migration_sources(&mut self, slot: usize) -> Result<Vec<AuMigrationSource>, Error> {
        match self.request(Request::AuMigrationSources { slot }, self.timeouts.control)? {
            Response::AuMigrationSources(value) if value.len() <= AU_MAX_RECORDS => Ok(value),
            _ => Err(self.protocol_error()),
        }
    }

    /// Translates a legacy parameter ID and value to the replacement AUv2 native ID and value.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_translate_automation(
        &mut self,
        slot: usize,
        source: AuMigrationSource,
        parameter: u32,
        value: f32,
    ) -> Result<(u32, f32), Error> {
        match self.request(
            Request::AuTranslateAutomation {
                slot,
                source,
                parameter,
                value,
            },
            self.timeouts.control,
        )? {
            Response::AuTranslateAutomation(value) if value.1.is_finite() => Ok(value),
            _ => Err(self.protocol_error()),
        }
    }

    /// Restores a binary or XML property list from a predecessor AU declared by this AUv2 unit.
    /// A fresh instance replaces the active slot only on success.
    ///
    /// # Errors
    ///
    /// Fails for invalid input, an unsupported or failed unit call, or a helper failure.
    pub fn au_restore_legacy_state(&mut self, slot: usize, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > plughost_core::MAX_STATE_BYTES {
            return Err(Error::Input {
                slot: Some(slot),
                error: InputError::StateSize,
            });
        }
        self.accept_restored(Request::AuRestoreLegacyState {
            slot,
            bytes: bytes.into(),
        })
    }
}
