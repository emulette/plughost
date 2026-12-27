use std::ffi::c_void;

use objc2::msg_send;
use objc2::rc::Retained;
use objc2_foundation::NSString;
use plughost_core::internal::validate_parameter_text;
use plughost_core::{
    AuMidiMapping, AuMigrationSource, AudioDirection, BypassState, FactoryPreset, FactoryPresetId,
    InputError, MAX_FACTORY_PRESETS, PARAMETER_TEXT_BYTES, ProcessConfig, Support,
};

use super::audio::{buses, midi_output_names};
use super::bypass::support;
use super::parameters::group_path;
use super::programs::{find, listed};
use super::*;
use crate::ResizeRequest;
use crate::errors::Error;
use crate::hosted::{BlockProcessor, EditorView, HostedPlugin};

impl HostedPlugin for Plugin {
    fn au_supports_start_stop_note(&mut self) -> Result<bool, Error> {
        Ok(self.supports_start_stop_note()?)
    }

    fn au_start_note(
        &mut self,
        group: u32,
        pitch: f32,
        velocity: f32,
        offset: u32,
    ) -> Result<u32, Error> {
        Ok(self.start_note(group, pitch, velocity, offset)?)
    }

    fn au_stop_note(&mut self, group: u32, note: u32, offset: u32) -> Result<(), Error> {
        Ok(self.stop_note(group, note, offset)?)
    }

    fn au_midi_mappings(&mut self) -> Result<Vec<AuMidiMapping>, Error> {
        Ok(self.midi_mappings()?)
    }

    fn au_set_midi_mappings(&mut self, mappings: &[AuMidiMapping]) -> Result<(), Error> {
        Ok(self.set_midi_mappings(mappings)?)
    }

    fn au_add_midi_mapping(&mut self, mapping: AuMidiMapping) -> Result<(), Error> {
        Ok(self.add_midi_mapping(mapping)?)
    }

    fn au_remove_midi_mapping(&mut self, mapping: AuMidiMapping) -> Result<(), Error> {
        Ok(self.remove_midi_mapping(mapping)?)
    }

    fn au_learn_midi_mapping(&mut self, target: Option<AuMidiMapping>) -> Result<(), Error> {
        Ok(self.learn_midi_mapping(target)?)
    }

    fn au_learned_midi_mapping(&mut self) -> Result<Option<AuMidiMapping>, Error> {
        Ok(self.learned_midi_mapping()?)
    }

    fn au_nickname(&mut self) -> Result<Option<String>, Error> {
        Ok(self.nickname()?)
    }

    fn au_set_nickname(&mut self, nickname: Option<&str>) -> Result<(), Error> {
        Ok(self.set_nickname(nickname)?)
    }

    fn au_icon_url(&mut self) -> Result<Option<String>, Error> {
        Ok(self.icon_url()?)
    }

    fn au_migration_sources(&mut self) -> Result<Vec<AuMigrationSource>, Error> {
        Ok(self.migration_sources()?)
    }

    fn au_translate_automation(
        &mut self,
        source: AuMigrationSource,
        parameter: u32,
        value: f32,
    ) -> Result<(u32, f32), Error> {
        Ok(self.translate_automation(source, parameter, value)?)
    }

    fn au_restore_legacy_state(&mut self, bytes: &[u8]) -> Result<(), Error> {
        Ok(self.restore_legacy_state(bytes)?)
    }

    fn frequency_response(&mut self, frequencies_hz: &[f64]) -> Result<Vec<f64>, Error> {
        plughost_core::internal::validate_response_frequencies(frequencies_hz)?;
        let unit = self.shared_unit()?;
        frequency_response::read(&unit, frequencies_hz)
    }

    /// Reports MIDI output messages that have no MIDI 1.0 event form and output packets that are
    /// not whole or valid, which are not delivered, and the Universal MIDI Packets that reached a
    /// unit in no form.
    fn take_diagnostics(&self) -> plughost_core::DiagnosticBatch {
        plughost_core::DiagnosticBatch::new(self.undelivered.take(None).collect(), 0)
    }

    fn audio_buses(&mut self) -> Result<Vec<plughost_core::AudioBusInfo>, Error> {
        let unit = self.shared_unit()?;
        let config = lock(&self.engine)
            .prepared
            .as_ref()
            .map(|prepared| prepared.config.clone());
        Ok(buses(&unit, config.as_ref())?)
    }

    /// The unit's MIDI input, which a unit that schedules MIDI events has, and its MIDI outputs,
    /// one per cable, whose IDs are cable numbers. A unit that takes MIDI 2.0 takes and sends
    /// Universal MIDI Packets of every group, and its input takes every event in its MIDI 2.0
    /// form. Other units take MIDI 1.0 alone, system messages included, so expressions other than
    /// pressure do not reach them. A unit declares whether it takes MPE.
    fn event_ports(&mut self) -> Result<Vec<plughost_core::EventPortInfo>, Error> {
        let unit = self.shared_unit()?;
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        let mpe = Support::from(unsafe { unit.supportsMPE() });
        let ump = Support::from(self.midi_2_0);
        let port = |index: u32, name: String, direction| {
            let mut event_port_info =
                plughost_core::EventPortInfo::new(u64::from(index), index, name, direction);
            event_port_info.midi = Support::Supported;
            event_port_info.sysex = Support::Supported;
            event_port_info.system = Support::Supported;
            event_port_info.note_expression = Support::Unsupported;
            event_port_info.ump = ump;
            event_port_info.mpe = match direction {
                AudioDirection::Input => mpe,
                _ => Support::Unknown,
            };
            event_port_info
        };
        let outputs = midi_output_names(&unit);
        Ok(self
            .midi_input()?
            .then(|| port(0, String::new(), AudioDirection::Input))
            .into_iter()
            .chain(
                outputs
                    .into_iter()
                    .zip(0..)
                    .map(|(name, index)| port(index, name, AudioDirection::Output)),
            )
            .collect())
    }

    /// AU reports channel-count constraints, not enumerated configuration identities.
    fn audio_configurations(&mut self) -> Result<Vec<plughost_core::AudioConfiguration>, Error> {
        let engine = lock(&self.engine);
        engine.unit()?;
        Ok(Vec::new())
    }

    fn prepare_audio(
        &mut self,
        config: &plughost_core::AudioConfig,
    ) -> Result<Vec<plughost_core::AudioBusInfo>, Error> {
        Ok(Plugin::prepare_audio(self, config)?)
    }

    fn bypass(&mut self) -> Result<plughost_core::BypassState, Error> {
        let unit = self.shared_unit()?;
        let support = support(&unit, self.info.kind);
        Ok(BypassState::new(
            support,
            // SAFETY: a Retained keeps the unit alive, and the call takes plain values.
            (support != Support::Unsupported).then(|| unsafe { unit.shouldBypassEffect() }),
        ))
    }

    /// Sets native bypass without replacing state or overriding native latency/tail reports.
    fn set_bypass(&mut self, enabled: bool) -> Result<(), Error> {
        let unit = self.shared_unit()?;
        if support(&unit, self.info.kind) == Support::Unsupported {
            return Err(AuError::BypassUnsupported.into());
        }
        // SAFETY: a Retained keeps the unit alive, and the call takes plain values.
        unsafe { unit.setShouldBypassEffect(enabled) };
        // SAFETY: a Retained keeps the unit alive, and the call takes plain values.
        if unsafe { unit.shouldBypassEffect() } != enabled {
            return Err(AuError::BypassUnsupported.into());
        }
        Ok(())
    }

    fn take_parameter_events(&mut self) -> plughost_core::ParameterEventBatch {
        Plugin::take_parameter_events(self)
    }

    fn factory_presets(&mut self) -> Result<Vec<plughost_core::FactoryPreset>, Error> {
        let unit = self.shared_unit()?;
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        let Some(presets) = (unsafe { unit.factoryPresets() }) else {
            return Ok(Vec::new());
        };
        if presets.count() > MAX_FACTORY_PRESETS {
            return Err(AuError::FactoryPresetMetadata.into());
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
            .collect::<Result<_, AuError>>()
            .map_err(Error::from)
    }

    /// Selects an advertised native factory preset. AU provides no asynchronous completion
    /// signal for its setter; returning confirms the selected identity, not render readiness.
    fn select_factory_preset(&mut self, id: &plughost_core::FactoryPresetId) -> Result<(), Error> {
        let FactoryPresetId::AudioUnit { number } = id else {
            return Err(AuError::FactoryPreset.into());
        };
        if !self
            .factory_presets()?
            .iter()
            .any(|preset| preset.id == *id)
        {
            return Err(AuError::FactoryPreset.into());
        }
        let engine = lock(&self.engine);
        let unit = engine.unit()?;
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        let presets = unsafe { unit.factoryPresets() }.ok_or(AuError::FactoryPreset)?;
        if presets.count() > MAX_FACTORY_PRESETS {
            return Err(AuError::FactoryPresetMetadata.into());
        }
        let preset = find(&presets, *number).ok_or(AuError::FactoryPreset)?;
        drop(engine);
        Ok(self.select(&preset, *number, AuError::FactoryPresetSelection)?)
    }

    /// Lists the user presets of a unit that supports them, without the files of the user's
    /// preset folder an application reads itself; a unit that does not gives none.
    fn user_presets(&mut self) -> Result<Vec<plughost_core::UserPreset>, Error> {
        match self.user_preset_list()? {
            Some(presets) => Ok(listed(&presets)?),
            None => Ok(Vec::new()),
        }
    }

    /// Selects a user preset the unit lists. Only a unit that supports user presets is given
    /// one: `AUAudioUnit` warns that another may take it wrongly.
    fn select_user_preset(&mut self, number: i64) -> Result<(), Error> {
        // The unit may read its list from disk or across processes, so it is asked once.
        let presets = self
            .user_preset_list()?
            .ok_or(AuError::UserPresetsUnsupported)?;
        if !listed(&presets)?
            .iter()
            .any(|preset| preset.number == number)
        {
            return Err(AuError::UserPreset.into());
        }
        let preset = find(&presets, number).ok_or(AuError::UserPreset)?;
        Ok(self.select(&preset, number, AuError::UserPresetSelection)?)
    }

    /// Queries native metadata without requesting a view controller or saving state.
    fn capabilities(&mut self) -> Result<Capabilities, Error> {
        let unit = self.shared_unit()?;
        let prepared = lock(&self.engine).prepared.is_some();
        Ok({
            let mut capabilities = Capabilities::default();
            capabilities.embedded_editor = if self.editor.is_some() {
                Support::Supported
            } else {
                Support::Unknown
            };
            capabilities.bus_discovery = Support::Supported;
            // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
            capabilities.note_input = (!unsafe { unit.scheduleMIDIEventBlock() }.is_null()).into();
            // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
            capabilities.note_output = (!unsafe { unit.MIDIOutputNames() }.is_empty()).into();
            capabilities.sample_accurate_automation =
                // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
                (!unsafe { unit.scheduleParameterBlock() }.is_null()).into();
            // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
            capabilities.factory_presets = unsafe { unit.factoryPresets() }
                .is_some_and(|presets| !presets.is_empty())
                .into();
            capabilities.f32 = if prepared {
                Support::Supported
            } else {
                Support::Unknown
            };
            capabilities.f64 = Support::Unsupported;
            capabilities
        })
    }

    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn prepare(&mut self, config: &ProcessConfig) -> Result<(), Error> {
        Ok(Plugin::prepare(self, config)?)
    }

    fn processor(&self) -> Box<dyn BlockProcessor> {
        Box::new(Plugin::processor(self))
    }

    fn timing(&self) -> Result<PluginTiming, Error> {
        Ok(Plugin::timing(self)?)
    }

    fn poll_timing(&self) -> Option<PluginTiming> {
        Plugin::poll_timing(self)
    }

    /// Whether a v2 unit announced its latency or tail since the timing was last read. AUv3
    /// units announce neither; their changes, and those a v2 unit does not announce, are seen
    /// when the timing is read, as when the unit is prepared, reset or given a state.
    fn timing_announced(&self) -> bool {
        self.properties
            .as_ref()
            .is_some_and(events::Properties::timing)
    }

    /// Each parameter with its current value, normalized over its range and clamped to it, or
    /// `None` when a v2 unit refuses it or it or its range is not finite.
    fn parameters(&mut self) -> Vec<(ParameterInfo, Option<f64>)> {
        self.shared_unit()
            .ok()
            .map(|unit| {
                all_parameters(&unit)
                    .iter()
                    .map(|p| {
                        let value = plain_value(&unit, p).and_then(|plain| normalized(p, plain));
                        (parameters::listed_info(p), value)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// One parameter's current value as [`Self::parameters`] gives it.
    fn parameter_value(&mut self, id: u64) -> Result<Option<f64>, Error> {
        let unit = self.shared_unit()?;
        let parameter = parameter_at(&unit, id)?;
        Ok(plain_value(&unit, &parameter).and_then(|plain| normalized(&parameter, plain)))
    }

    /// Gives the unit the track's name as its context name, which the system passes to a version
    /// 2 unit as `kAudioUnitProperty_ContextName`, or none for no track or a track without a
    /// name.
    fn set_track_info(&mut self, track: Option<&plughost_core::TrackInfo>) {
        let Ok(unit) = self.shared_unit() else {
            return;
        };
        let name = track
            .and_then(|track| track.name.as_deref())
            .map(objc2_foundation::NSString::from_str);
        // SAFETY: a Retained keeps the unit alive, and the name is a valid NSString or nil.
        unsafe { unit.setContextName(name.as_deref()) };
    }

    /// Gives the unit `quality` as its render quality, which the system passes to a version 2
    /// unit as `kAudioUnitProperty_RenderQuality`.
    fn set_render_quality(&mut self, quality: u8) {
        let Ok(unit) = self.shared_unit() else {
            return;
        };
        // SAFETY: a Retained keeps the unit alive, and the setter takes a plain value.
        unsafe { unit.setRenderQuality(quality.into()) };
    }

    fn parameter_details(&mut self, id: u64) -> Result<plughost_core::ParameterDetails, Error> {
        let parameter = self.parameter(id)?;
        let plain_at_zero = self.parameter_to_plain(id, 0.0)?;
        let plain_at_one = self.parameter_to_plain(id, 1.0)?;
        let unit = self.shared_unit()?;
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        let tree = unsafe { unit.parameterTree() };
        Ok({
            let mut parameter_details = plughost_core::ParameterDetails::new(
                parameters::listed_info(&parameter),
                plain_at_zero,
                plain_at_one,
            );
            if let Some(tree) = tree {
                parameter_details.groups = group_path(&tree, id);
                parameter_details.overview_index = parameters::overview_index(&unit, &tree, id);
            }
            // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
            parameter_details.native_unit = Some(unsafe { parameter.unit() }.0);
            // SAFETY: the Retained keeps the parameter alive for its getter.
            parameter_details.native_flags = Some(unsafe { parameter.flags() }.bits());
            parameter_details.dependents = parameters::dependents(&parameter);
            parameter_details.value = super::plain_value(&unit, &parameter)
                .map(f64::from)
                .filter(|value| value.is_finite());
            parameter_details
        })
    }

    fn set_parameter(&mut self, id: u64, value: f64) -> Result<(), Error> {
        Plugin::set_parameter(self, id, value).map_err(Error::from)
    }

    fn parameter_text(&mut self, id: u64, value: f64) -> Result<String, Error> {
        let plain = self.parameter_to_plain(id, value)? as f32;
        // AUv2 bridges can return nil when no native formatter is provided, despite
        // the nonnull SDK annotation. Preserve unsupported conversion as an error.
        let text: Option<Retained<NSString>> =
            // SAFETY: the parameter is live, `stringFromValue:` takes a pointer to a float, here a
            // local, and returns an NSString or nil.
            unsafe { msg_send![&*self.parameter(id)?, stringFromValue: &plain] };
        let text = super::text(&*text.ok_or(AuError::ParameterConversion)?);
        if text.len() > PARAMETER_TEXT_BYTES {
            return Err(AuError::ParameterResult.into());
        }
        Ok(text)
    }

    /// AU's parser returns a value without a separate success flag; interpretation is native.
    fn parameter_from_text(&mut self, id: u64, text: &str) -> Result<f64, Error> {
        validate_parameter_text(text).map_err(AuError::Input)?;
        // SAFETY: the parameter is live, and `valueFromString:` takes a live NSString.
        let plain = unsafe {
            self.parameter(id)?
                .valueFromString(&NSString::from_str(text))
        };
        if !plain.is_finite() {
            return Err(AuError::ParameterResult.into());
        }
        self.parameter_to_normalized(id, f64::from(plain))
    }

    fn parameter_to_plain(&mut self, id: u64, value: f64) -> Result<f64, Error> {
        Ok(Plugin::parameter_to_plain(self, id, value)?)
    }

    fn parameter_to_normalized(&mut self, id: u64, plain: f64) -> Result<f64, Error> {
        let parameter = self.parameter(id)?;
        // SAFETY: a Retained keeps the object alive, and the getter takes no arguments.
        let (min, max) = unsafe {
            (
                f64::from(parameter.minValue()),
                f64::from(parameter.maxValue()),
            )
        };
        if !min.is_finite() || !max.is_finite() || min > max {
            return Err(AuError::ParameterResult.into());
        }
        if !plain.is_finite() || !(min..=max).contains(&plain) {
            return Err(AuError::Input(InputError::PlainParameterValue).into());
        }
        Ok(if min == max {
            0.0
        } else {
            (plain - min) / (max - min)
        })
    }

    fn save_state(&mut self, purpose: plughost_core::StatePurpose) -> Result<PluginState, Error> {
        Ok(Plugin::save_state(self, purpose)?)
    }

    fn restore_state(
        &mut self,
        state: &PluginState,
        purpose: plughost_core::StatePurpose,
    ) -> Result<(), Error> {
        state.validate().map_err(AuError::Input)?;
        supported(purpose)?;
        if state.id() != &self.info.id {
            return Err(AuError::StateMismatch.into());
        }
        let dictionary = plist::decode(state.component())?;
        Ok(self.restore_dictionary(dictionary, purpose)?)
    }

    fn reset(&mut self) -> Result<(), Error> {
        Ok(Plugin::reset(self)?)
    }

    unsafe fn open_editor(
        &mut self,
        parent: *mut c_void,
        resize: ResizeRequest,
    ) -> Result<EditorView, Error> {
        // SAFETY: the caller guarantees `parent` is a live native view, as this method requires.
        let (width, height) = unsafe { Plugin::open_editor(self, parent, resize)? };
        Ok(EditorView::Embedded { width, height })
    }

    fn close_editor(&mut self) {
        Plugin::close_editor(self);
    }

    fn editor_size(&mut self) -> Option<(u32, u32)> {
        Plugin::editor_size(self)
    }

    fn editor_in_extension(&self) -> bool {
        Plugin::editor_in_extension(self)
    }

    fn idle(&mut self) {
        Plugin::idle(self);
    }
}

impl BlockProcessor for Processor {
    fn takes_parameter_ramps(&self, info: &ParameterInfo) -> bool {
        info.flags.can_ramp
    }

    fn stage_ramps(&self, ramps: &[plughost_core::render::AutomationRamp]) -> Result<(), Error> {
        Ok(lock(&self.engine).stage_ramps(ramps)?)
    }

    fn take_refused_events(&self) -> u64 {
        lock(&self.engine)
            .prepared
            .as_ref()
            .and_then(|prepared| prepared.midi_output.as_ref())
            .map_or(0, midi_output::Output::take_refused)
    }

    /// Sticky after the system reports loss of this extension connection. A new instance is needed.
    fn restart_required(&self) -> bool {
        self.invalidated.load(Ordering::Acquire)
    }

    fn process_audio_f32(
        &self,
        context: &plughost_core::BlockContext,
        input: &[&[f32]],
        output: &mut [&mut [f32]],
        automation: &[plughost_core::ParameterChange],
        events: &plughost_core::Events,
        produced: &mut plughost_core::Events,
    ) -> Result<(), Error> {
        Ok(Processor::process(
            self, context, input, output, automation, events, produced,
        )?)
    }

    fn process_audio_f64(
        &self,
        context: &plughost_core::BlockContext,
        input: &[&[f64]],
        output: &mut [&mut [f64]],
        automation: &[plughost_core::ParameterChange],
        events: &plughost_core::Events,
        produced: &mut plughost_core::Events,
    ) -> Result<(), Error> {
        let _ = (context, input, output, automation, events, produced);
        if let Some(prepared) = &mut lock(&self.engine).prepared {
            prepared.segments.clear();
        }
        Err(AuError::SampleFormatUnsupported(plughost_core::SampleFormat::F64).into())
    }

    /// The timing the owning thread last read; no call into the unit.
    fn timing(&self) -> Result<PluginTiming, Error> {
        let mut engine = lock(&self.engine);
        engine.take_announced();
        Ok(engine.timing()?)
    }
}

impl Plugin {
    pub(super) fn restore_dictionary(
        &mut self,
        dictionary: Retained<State>,
        purpose: plughost_core::StatePurpose,
    ) -> Result<(), AuError> {
        let engine = lock(&self.engine);
        let unit = engine.unit()?;
        let before = engine.prepared.is_none().then(|| snapshot(unit, purpose));
        let project = self
            .restored_unprepared
            .as_ref()
            .filter(|_| purpose == plughost_core::StatePurpose::Preset)
            .and_then(|pending| pending.document(unit));
        // A unit that takes a state only once initialized is given it again after allocation,
        // and a refusal then fails the preparation.
        let deferred = match apply_state(unit, &dictionary, purpose) {
            Err(AuError::StateRefused(status))
                if status == kAudioUnitErr_Uninitialized && before.is_some() =>
            {
                true
            }
            result => {
                result?;
                false
            }
        };
        self.restored_unprepared = before.map(|before| {
            let mut restored = Restored::new(unit, before, dictionary, purpose, project);
            restored.taken &= !deferred;
            restored
        });
        Ok(())
    }
}
