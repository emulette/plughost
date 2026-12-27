//! State contexts and native preset files share the staged helper replacement path.
use super::*;
use plughost_core::{ParameterEvent, PluginState};

/// The helper runs plugin code, so its requests must still fit the host's port and display limits.
fn valid_notification(event: &ParameterEvent) -> bool {
    match event {
        ParameterEvent::BusActivationRequested { event_bus, id, .. } => {
            let limit = if *event_bus {
                plughost_core::MAX_EVENT_PORTS
            } else {
                plughost_core::MAX_AUDIO_BUSES
            };
            *id < limit as u64
        }
        ParameterEvent::ProgressStarted { description, .. } => {
            validate_parameter_text(description).is_ok()
        }
        ParameterEvent::ProgressUpdated { normalized, .. } => {
            plughost_core::internal::validate_normalized(*normalized).is_ok()
        }
        ParameterEvent::TransportRequested(request) => request.is_valid(),
        _ => true,
    }
}

impl Chain {
    /// Drains plugin notifications, including edit groups, bus requests and task progress.
    /// VST3 activation requests are advisory. Apply accepted routing at the next preparation.
    /// On overflow, cancel gestures, groups and progress displays and requery metadata, values,
    /// audio buses, event ports, voice info, remote controls pages and articulation catalogs. Handle
    /// [`ParameterEvent::TransportRequested`](crate::ParameterEvent::TransportRequested)
    /// according to the application's playback policy. The chain never executes a request.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn take_parameter_events(
        &mut self,
        slot: usize,
    ) -> Result<plughost_core::ParameterEventBatch, Error> {
        match self.request(Request::ParameterEvents { slot }, self.timeouts.control)? {
            Response::ParameterEvents(batch)
                if batch.events.len() <= plughost_core::PARAMETER_EVENT_CAPACITY
                    && batch.events.iter().all(valid_notification) =>
            {
                Ok(batch)
            }
            _ => Err(self.protocol_error()),
        }
    }
    /// Lists the slot's native factory presets or programs with their selection IDs.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn factory_presets(
        &mut self,
        slot: usize,
    ) -> Result<Vec<plughost_core::FactoryPreset>, Error> {
        match self.request(Request::FactoryPresets { slot }, self.timeouts.control)? {
            Response::FactoryPresets(presets) => Ok(presets),
            _ => Err(self.protocol_error()),
        }
    }
    /// Selects on a fresh instance with the slot's project state, as for a preset in
    /// [`Chain::restore_state`]. A prepared slot adopts the selected program's latency before
    /// it starts processing. VST3 needs preparation first.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have, [`Error::Operation`] when
    /// the plugin has no such preset, refuses the selection, cannot save or apply its state,
    /// or fails on the fresh instance, and a [helper failure](crate::Chain#helper-failures).
    pub fn select_factory_preset(
        &mut self,
        slot: usize,
        preset: &plughost_core::FactoryPresetId,
    ) -> Result<(), Error> {
        self.accept_restored(Request::SelectFactoryPreset {
            slot,
            preset: preset.clone(),
        })
    }
    /// Saves the data of one of the slot's factory programs, as [`Chain::factory_presets`] names
    /// it: what the program holds, whether or not it is selected, as a VST3 plugin gives it
    /// through `IProgramListData`. The data is the plugin's own and only that plugin class reads
    /// it back. VST3 gives it only of an instance that is not prepared, so the helper loads a
    /// fresh instance restored from the slot's project state and reads it there: the data is
    /// that of the active instance as far as the plugin keeps its programs' data in its state.
    /// For a plugin that saves no state, the fresh instance's programs hold the plugin's own data.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have, [`Error::Operation`] with
    /// `FailureKind::Unsupported` for a plugin that gives no data of the program's list, as no CLAP
    /// plugin or Audio Unit does, `FailureKind::InvalidInput` for a program it does not list, and
    /// `FailureKind::State` when the plugin cannot save the data or it is over
    /// [`crate::MAX_STATE_BYTES`], with [`Error::Operation`] when the active instance fails to save
    /// its state or the fresh one cannot be loaded or restored, and with a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn program_data(
        &mut self,
        slot: usize,
        program: &plughost_core::FactoryPresetId,
    ) -> Result<Vec<u8>, Error> {
        match self.request(
            Request::ProgramData {
                slot,
                program: program.clone(),
            },
            self.timeouts.load,
        )? {
            Response::ProgramData(data) => Ok(data),
            _ => Err(self.protocol_error()),
        }
    }
    /// Replaces the data of one of the slot's factory programs with data
    /// [`Chain::program_data`] saved. As [`Chain::restore_state`] does, the helper gives it to a
    /// fresh instance restored from the slot's project state, before preparing it, and replaces
    /// the active instance with it only when that succeeds; an active instance that cannot save
    /// its state stays. The data reaches the sound when the plugin applies it at once to the
    /// program it has selected, as a plugin may, or through a state saved after it, when the
    /// plugin keeps its programs' data in its state. In that case, selecting a program with
    /// [`Chain::select_factory_preset`] keeps those edits.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or data over
    /// [`crate::MAX_STATE_BYTES`], as [`Chain::program_data`] for a program it cannot take data
    /// of, with `FailureKind::State` when the plugin refuses the data, with the error of the
    /// active instance's save when it cannot save its state, `FailureKind::Unsupported` for one
    /// that saves none, and as [`Chain::restore_state`] when the fresh instance cannot be loaded
    /// or prepared; the active instance then stays as it was.
    pub fn set_program_data(
        &mut self,
        slot: usize,
        program: &plughost_core::FactoryPresetId,
        data: &[u8],
    ) -> Result<(), Error> {
        if data.len() > plughost_core::MAX_STATE_BYTES {
            return Err(Error::Input {
                slot: Some(slot),
                error: plughost_core::InputError::StateSize,
            });
        }
        self.accept_restored(Request::SetProgramData {
            slot,
            program: program.clone(),
            data: data.into(),
        })
    }
    /// Lists the user presets the slot's plugin keeps itself, with the numbers that select them:
    /// those of an Audio Unit that supports user presets, in its `userPresets`. Other plugins
    /// give none. Where the unit keeps them is its own, and the list may differ from the
    /// `.aupreset` files of the user's preset folders, which
    /// [`crate::standard_preset_directories`] and [`crate::discover_preset_files`] find and
    /// [`Chain::import_preset`] loads.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have, [`Error::Operation`] when
    /// the plugin's list is not valid, and a [helper failure](crate::Chain#helper-failures).
    pub fn user_presets(&mut self, slot: usize) -> Result<Vec<plughost_core::UserPreset>, Error> {
        match self.request(Request::UserPresets { slot }, self.timeouts.control)? {
            Response::UserPresets(presets) => Ok(presets),
            _ => Err(self.protocol_error()),
        }
    }
    /// Selects one of the slot's user presets by its number, on a fresh instance, replacing the
    /// whole slot only on success, as [`Chain::select_factory_preset`] does.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have, [`Error::Operation`] with
    /// `FailureKind::Unsupported` for a plugin without user presets, `FailureKind::InvalidInput`
    /// for a number it does not list, `FailureKind::State` when the unit does not take the preset,
    /// or when the fresh instance fails, and a [helper failure](crate::Chain#helper-failures).
    pub fn select_user_preset(&mut self, slot: usize, number: i64) -> Result<(), Error> {
        self.accept_restored(Request::SelectUserPreset { slot, number })
    }
    /// Applies a CLAP discovery location/key on a fresh instance with the slot's project
    /// state, as for a preset in [`Chain::restore_state`]. The caller selects a compatible
    /// plugin using discovery metadata. Native rejection leaves the active slot unchanged.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or a location that is not
    /// valid, [`Error::Operation`] when the plugin rejects the preset or cannot save or apply
    /// its project state, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn load_discovered_preset(
        &mut self,
        slot: usize,
        location: &plughost_core::PresetLocation,
        load_key: Option<&str>,
    ) -> Result<(), Error> {
        if !crate::presets::encodable(location) {
            return Err(Error::Input {
                slot: Some(slot),
                error: plughost_core::InputError::PathEncoding,
            });
        }
        self.accept_restored(Request::LoadDiscoveredPreset {
            slot,
            location: location.clone(),
            load_key: load_key.map(str::to_owned),
        })
    }

    /// Saves the state of the plugin in `slot`, after its pending edits reach the processor.
    ///
    /// Some plugins take edits only with audio. When edits that no block has carried are waiting, a
    /// VST3 plugin therefore processes one silent frame first, whose output is dropped and which
    /// moves its tails and modulation by that frame, and so does a prepared CLAP plugin that
    /// ignored them without audio. Under a running realtime endpoint the next quantum brings them
    /// instead. A CLAP plugin that ignores them has them in its state only once it is prepared.
    /// An Audio Unit waiting for its first allocation can return its pending project document
    /// until it has applied that document and any preset loaded after it.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn save_state(
        &mut self,
        slot: usize,
        purpose: plughost_core::StatePurpose,
    ) -> Result<PluginState, Error> {
        match self.request(Request::SaveState { slot, purpose }, self.timeouts.control)? {
            Response::State(state) => Ok(state),
            _ => Err(self.protocol_error()),
        }
    }

    /// Stages state on a fresh instance in the helper, replacing the slot only after restore,
    /// preparation and timing checks succeed. Returned native failures preserve the active slot;
    /// a crash or timeout can still terminate the shared helper. Successful restore clears DSP
    /// history for this slot. An open editor goes on in the same window, which keeps its place
    /// and hidden or minimized state; failures enter diagnostics.
    ///
    /// For [`StatePurpose::Preset`](crate::StatePurpose::Preset), the fresh instance first
    /// takes the slot's project state so the preset can leave project-only settings intact.
    /// Saving that state delivers pending edits as in [`Chain::save_state`].
    /// A plugin that does not support saving state starts with its defaults. Any other failure
    /// to save or restore the project leaves the active slot in place.
    ///
    /// The slot keeps its native bypass unless the state sets it, as a VST3 or CLAP state holding
    /// a bypass parameter can; the same holds for presets and factory presets. Notes the replaced
    /// instance already sent to later slots are not ended: [`Chain::reset`] ends them.
    /// A version 3 Audio Unit cannot refuse a state: `AUAudioUnit` gives its state setters no
    /// result, so one it drops restores as the state it keeps. A version 2 unit's refusal fails.
    ///
    /// While the realtime endpoint runs, the slot is replaced between quanta and the stream goes
    /// on, as it does for presets, factory presets, user presets, [`Chain::set_program_data`] and
    /// [`Chain::reprepare_slot`]. A replacement
    /// that changes the chain's latency resynchronizes the endpoint right after, as
    /// [`Chain::resync_realtime`] does, so that the new latency starts with a new generation;
    /// that resets every plugin. The replacement succeeds even when that resync does not
    /// complete: the endpoint then plays its fallback with [`crate::RealtimeStatus::resync`] set,
    /// and a helper the resync found crashed or hung fails the next call, as
    /// [`Chain::helper_monitor`] reports.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or a state over the size
    /// limit, [`Error::Operation`] when the state is another plugin's or the fresh instance fails,
    /// and a [helper failure](crate::Chain#helper-failures).
    pub fn restore_state(
        &mut self,
        slot: usize,
        state: &PluginState,
        purpose: plughost_core::StatePurpose,
    ) -> Result<(), Error> {
        state.validate().map_err(|error| Error::Input {
            slot: Some(slot),
            error,
        })?;
        let request = Request::RestoreState {
            slot,
            state: std::borrow::Cow::Borrowed(state),
            purpose,
        };
        self.accept_restored(request)
    }

    /// Prepares the plugin in `slot` again on a fresh instance that holds the active one's
    /// project state, replacing the slot as [`Chain::restore_state`] does, including while the
    /// realtime endpoint runs. Use it after a plugin asks to be prepared again (a VST3 or CLAP
    /// restart request, reported by [`Chain::take_changes`]): the fresh instance has no pending
    /// request, nor the DSP history or notes of the replaced one. A plugin that cannot save its
    /// state, such as an invalidated Audio Unit, fails the call and stays as it is; restore a
    /// state the application saved instead.
    ///
    /// A CLAP plugin is deactivated and activated again instead, as CLAP restarts a plugin: it
    /// keeps what it holds outside its state, such as a latency it measured while processing,
    /// and its notes end. While the realtime endpoint runs, the slot's output is silent until it
    /// is active again. One that fails to activate again, or that asks for a restart each time it
    /// activates, or whose new buses or event ports the prepared chain cannot route, is replaced
    /// by a fresh instance restored from the state it had. Should that fail too, or the plugin
    /// not save its state, the chain is left unprepared: blocks fail with
    /// `FailureKind::NotPrepared` until it is prepared again.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::NotPrepared`] for a chain that is not prepared, and as
    /// [`Chain::restore_state`], with [`Error::Operation`] for a plugin that cannot save its state.
    /// A CLAP slot fails with [`Error::Operation`] of `FailureKind::RestartRequired`, naming the
    /// other slot and leaving the chain as it was, while another slot asks to be prepared again.
    pub fn reprepare_slot(&mut self, slot: usize) -> Result<(), Error> {
        if self.config.is_none() {
            return Err(Error::NotPrepared);
        }
        self.accept_restored(Request::ReprepareSlot { slot })
    }

    pub(super) fn accept_restored(&mut self, request: Request<'_>) -> Result<(), Error> {
        match self.request(request, self.timeouts.load)? {
            Response::StateRestored { timing } => {
                if let Some((latency, tail)) = timing {
                    let changed = latency != self.latency;
                    self.latency = latency;
                    self.tail = tail;
                    // The endpoint does not go on in its generation's timeline at another latency.
                    // The slot is replaced already, and the replaced instance gone: a resync that
                    // does not complete leaves `resync` set for the application to act on.
                    if changed && self.realtime_running() {
                        let _ = self.resync_realtime();
                    }
                }
                Ok(())
            }
            _ => Err(self.protocol_error()),
        }
    }

    /// Inspects the native container without applying it. File I/O belongs to the caller.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or bytes over the size
    /// limit, [`Error::Operation`] for bytes that are not a preset the plugin's format reads, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn inspect_preset(
        &mut self,
        slot: usize,
        bytes: &[u8],
    ) -> Result<plughost_core::PresetInfo, Error> {
        check_preset_size(slot, bytes)?;
        match self.request(
            Request::InspectPreset {
                slot,
                bytes: bytes.into(),
            },
            self.timeouts.control,
        )? {
            Response::PresetInfo(info) => Ok(info),
            _ => Err(self.protocol_error()),
        }
    }

    /// Saves native preset state as .vstpreset or .aupreset bytes. CLAP returns Unsupported.
    /// Caller-owned VST3 XML annotations are not part of the plugin state exported here.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have, [`Error::Operation`] for a
    /// CLAP plugin or when the plugin cannot save its state, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn export_preset(&mut self, slot: usize) -> Result<Vec<u8>, Error> {
        match self.request(Request::ExportPreset { slot }, self.timeouts.control)? {
            Response::Preset(bytes) => Ok(bytes),
            _ => Err(self.protocol_error()),
        }
    }

    /// Exports a native preset for `path`, which VST3 plugins receive as a stream attribute.
    /// The caller writes the bytes.
    ///
    /// # Errors
    ///
    /// As [`Chain::export_preset`], and with [`Error::Input`] for a path that is empty,
    /// contains NUL, is not Unicode or exceeds the preset text budget.
    pub fn export_preset_file(&mut self, slot: usize, path: &Path) -> Result<Vec<u8>, Error> {
        let path = preset_path(slot, path)?;
        match self.request(
            Request::ExportPresetFile { slot, path },
            self.timeouts.control,
        )? {
            Response::Preset(bytes) => Ok(bytes),
            _ => Err(self.protocol_error()),
        }
    }

    /// Applies native preset bytes read by the caller from `path`. VST3 receives the path.
    /// The replacement uses the slot's project state as in [`Chain::import_preset`].
    ///
    /// # Errors
    ///
    /// As [`Chain::import_preset`], and for an invalid path as [`Chain::export_preset_file`],
    /// or when the plugin fails to save or restore its project state.
    pub fn import_preset_file(
        &mut self,
        slot: usize,
        path: &Path,
        bytes: &[u8],
    ) -> Result<(), Error> {
        check_preset_size(slot, bytes)?;
        self.accept_restored(Request::ImportPresetFile {
            slot,
            path: preset_path(slot, path)?,
            bytes: bytes.into(),
        })
    }

    /// Validates the native container and class, then applies the preset to the slot's
    /// project state as in [`Chain::restore_state`].
    ///
    /// # Errors
    ///
    /// As [`Chain::inspect_preset`], and with [`Error::Operation`] for a preset of another plugin
    /// class, and as [`Chain::restore_state`].
    pub fn import_preset(&mut self, slot: usize, bytes: &[u8]) -> Result<(), Error> {
        check_preset_size(slot, bytes)?;
        self.accept_restored(Request::ImportPreset {
            slot,
            bytes: bytes.into(),
        })
    }
}

fn preset_path(slot: usize, path: &Path) -> Result<String, Error> {
    let invalid = |error| Error::Input {
        slot: Some(slot),
        error,
    };
    let text = path
        .to_str()
        .ok_or_else(|| invalid(plughost_core::InputError::PathEncoding))?;
    if text.is_empty()
        || text.contains('\0')
        || text.len() > plughost_core::PRESET_DISCOVERY_TEXT_BYTES
    {
        return Err(invalid(plughost_core::InputError::PresetPath));
    }
    Ok(text.to_owned())
}

fn check_preset_size(slot: usize, bytes: &[u8]) -> Result<(), Error> {
    if bytes.len() > plughost_core::MAX_PRESET_BYTES {
        Err(Error::Input {
            slot: Some(slot),
            error: plughost_core::InputError::PresetSize,
        })
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_paths_preserve_unicode_and_reject_unrepresentable_attributes() {
        assert_eq!(
            preset_path(1, Path::new("曲.vstpreset")).unwrap(),
            "曲.vstpreset"
        );
        for path in [
            "",
            "a\0b",
            &"x".repeat(plughost_core::PRESET_DISCOVERY_TEXT_BYTES + 1),
        ] {
            assert!(matches!(
                preset_path(1, Path::new(path)),
                Err(Error::Input {
                    slot: Some(1),
                    error: plughost_core::InputError::PresetPath
                })
            ));
        }
    }
}
