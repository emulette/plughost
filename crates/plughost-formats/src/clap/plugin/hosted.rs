use std::sync::atomic::Ordering;

use clack_extensions::audio_ports::AudioPortInfoBuffer;
use clack_extensions::audio_ports_config::AudioPortsConfigBuffer;
use clack_host::prelude::ClapId;
use plughost_core::internal::{validate_normalized, validate_parameter_text};
use plughost_core::{
    AudioBusInfo, AudioConfiguration, AudioDirection, BypassState, Capabilities, InputError,
    ParameterInfo, Support,
};

use super::audio::bus_info;
use super::*;
use crate::Error;
use crate::hosted::{
    BlockProcessor, EditorRequest, EditorView, HostedPlugin, MpeZones, ResizeRequest,
};

/// More port configurations than a plugin offers; a plugin that reports more fails to list them,
/// as one with more ports than callers receive does.
const MAX_AUDIO_CONFIGURATIONS: u32 = 1024;

impl HostedPlugin for Plugin {
    fn gain_adjustment_db(&mut self) -> Result<f64, Error> {
        let gain = self
            .shared()
            .extensions()
            .gain
            .ok_or_else(|| Error::new(crate::errors::Repr::GainMeterUnsupported))?;
        let engine = Arc::clone(&self.engine);
        self.audio.run(move || {
            let mut engine = lock(&engine);
            let Some(processor) = &mut engine.processor else {
                // CLAP defines the meter as zero when the plugin is not processing.
                return Ok(0.0);
            };
            let _call = crate::float_mode::PluginCall::enter();
            in_audio_context(|| gain.read(processor.plugin_handle()))
        })
    }

    fn mini_curves(&mut self, points: u32) -> Result<Vec<plughost_core::MiniCurve>, Error> {
        plughost_core::internal::validate_curve_points(points)?;
        let display = self.curve_display()?;
        self.serve_curve_changes();
        if !self
            .instance
            .access_handler(|main| main.display.observed.get())
        {
            display.observe(self.instance.plugin_handle(), true)?;
            self.instance
                .access_handler(|main| main.display.observed.set(true));
        }
        // Clear before the call so that a callback during rendering stays pending.
        self.instance
            .access_handler(|main| main.display.stale.set(false));
        let result = display.render(self.instance.plugin_handle(), points);
        if result.is_err() {
            self.instance
                .access_handler(|main| main.display.stale.set(true));
        }
        result
    }

    fn mini_curves_changed(&mut self) -> Result<bool, Error> {
        self.curve_display()?;
        self.serve_curve_changes();
        Ok(self
            .instance
            .access_handler(|main| main.display.needs_render()))
    }

    fn stop_observing_mini_curves(&mut self) -> Result<(), Error> {
        let display = self.curve_display()?;
        if self
            .instance
            .access_handler(|main| main.display.observed.get())
        {
            display.observe(self.instance.plugin_handle(), false)?;
            self.instance
                .access_handler(|main| main.display.observed.set(false));
        }
        Ok(())
    }

    /// The audio ports; a prepared plugin's are those it was prepared with, under the names it
    /// gave them since.
    fn audio_buses(&mut self) -> Result<Vec<plughost_core::AudioBusInfo>, Error> {
        let names = if self
            .shared()
            .audio_ports_renamed
            .swap(false, Ordering::Relaxed)
        {
            self.audio_port_names()?
        } else {
            Vec::new()
        };
        if let Some(prepared) = &mut lock(&self.engine).prepared {
            for bus in &mut prepared.buses {
                let input = bus.direction == AudioDirection::Input;
                if let Some((.., name)) = names
                    .iter()
                    .find(|(direction, id, _)| (*direction, *id) == (input, bus.id))
                {
                    bus.name.clone_from(name);
                }
            }
            return Ok(prepared.buses.clone());
        }
        Ok(self.read_audio_buses()?)
    }

    fn event_ports(&mut self) -> Result<Vec<plughost_core::EventPortInfo>, Error> {
        Ok(Plugin::event_ports(self)?)
    }

    fn audio_configurations(&mut self) -> Result<Vec<plughost_core::AudioConfiguration>, Error> {
        let extensions = self.shared().extensions();
        // Without audio-ports-config the plugin has no configurations to select.
        let Some(extension) = extensions.audio_config else {
            return Ok(Vec::new());
        };
        // Configurations it cannot describe port by port are not listed as if they had none.
        let info = extensions
            .audio_config_info
            .ok_or(ClapError::AudioUnsupported)?;
        let handle = self.instance.plugin_handle();
        let count = extension.count(&handle);
        if count > MAX_AUDIO_CONFIGURATIONS {
            return Err(ClapError::AudioMetadata.into());
        }
        let mut buffer = AudioPortsConfigBuffer::new();
        let mut result = Vec::new();
        for index in 0..count {
            let config = extension
                .get(&handle, index, &mut buffer)
                .ok_or(ClapError::AudioMetadata)?;
            let buses = |input: bool, count: u32| -> Result<Vec<AudioBusInfo>, ClapError> {
                // As for the active configuration's ports.
                if count as usize > plughost_core::MAX_AUDIO_BUSES {
                    return Err(ClapError::AudioMetadata);
                }
                let mut buffer = AudioPortInfoBuffer::new();
                let mut result = Vec::new();
                for index in 0..count {
                    let port = info
                        .get(&handle, config.id, index, input, &mut buffer)
                        .ok_or(ClapError::AudioMetadata)?;
                    result.push(bus_info(&port, index, input));
                }
                Ok(result)
            };
            result.push(AudioConfiguration::new(
                u64::from(config.id.get()),
                String::from_utf8_lossy(config.name).into_owned(),
                buses(true, config.input_port_count)?,
                buses(false, config.output_port_count)?,
            ));
        }
        Ok(result)
    }

    /// Prepares all requested buses and reserves native audio storage for the maximum block size.
    /// A failure after validation may leave this instance unprepared. Processing may still allocate.
    fn prepare_audio(
        &mut self,
        config: &plughost_core::AudioConfig,
    ) -> Result<Vec<plughost_core::AudioBusInfo>, Error> {
        config.validate().map_err(ClapError::Input)?;
        Ok(self.activate_until_settled(|plugin| plugin.prepare_audio_once(config))?)
    }

    fn bypass(&mut self) -> Result<plughost_core::BypassState, Error> {
        self.flush();
        let Some(id) = self.bypass_parameter()? else {
            return Ok(BypassState::new(Support::Unsupported, None));
        };
        let cache = self.parameter_cache();
        let parameter = cache.get(id).ok_or(ClapError::AudioMetadata)?;
        let value = self
            .current_plain(parameter.native)
            .and_then(|plain| parameter.normalized(plain));
        // A value the plugin does not give leaves the state unknown.
        Ok(BypassState::new(
            Support::Supported,
            value.map(|value| value >= 0.5),
        ))
    }

    fn set_bypass(&mut self, enabled: bool) -> Result<(), Error> {
        let id = self
            .bypass_parameter()?
            .ok_or(ClapError::BypassUnsupported)?;
        self.set_parameter(id, f64::from(u8::from(enabled)))?;
        self.flush();
        Ok(())
    }

    /// Drains the plugin's parameter events. A rescan of parameter info among them also refreshes
    /// the processing thread's parameter list.
    fn take_parameter_events(&mut self) -> plughost_core::ParameterEventBatch {
        self.parameter_cache();
        self.shared().parameter_events.take()
    }

    fn load_discovered_preset(
        &mut self,
        location: &plughost_core::PresetLocation,
        load_key: Option<&str>,
    ) -> Result<(), Error> {
        Ok(Plugin::load_discovered_preset(self, location, load_key)?)
    }

    fn take_diagnostics(&self) -> plughost_core::DiagnosticBatch {
        Plugin::take_diagnostics(self)
    }

    fn capabilities(&mut self) -> Result<Capabilities, Error> {
        Ok(Plugin::capabilities(self))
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

    /// Makes the plugin's audio-thread calls between blocks on `thread`, the thread that
    /// processes it.
    fn set_audio_thread(&mut self, thread: Arc<dyn AudioThread>) {
        self.audio = AudioCalls::new(thread);
    }

    fn timing(&self) -> Result<PluginTiming, Error> {
        Ok(Plugin::timing(self)?)
    }

    /// The timing, when the plugin asked for a restart or the request went since this was last
    /// read: CLAP lets a plugin ask from any thread at any time, and the owning thread tells it
    /// without waiting for a block to refuse. `None` otherwise, or while a block holds the
    /// engine, so that the next read tells it.
    fn poll_timing(&self) -> Option<PluginTiming> {
        let shared = self.shared();
        let requested = shared.restart_requested.load(Ordering::Relaxed)
            || shared.latency_changed.load(Ordering::Relaxed);
        if requested == self.restart_polled.load(Ordering::Relaxed) {
            return None;
        }
        let engine = match self.engine.try_lock() {
            Ok(engine) => engine,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        let (Some(processor), Some(prepared)) = (&engine.processor, &engine.prepared) else {
            return None;
        };
        let timing = timing(processor, prepared);
        self.restart_polled
            .store(timing.restart_required, Ordering::Relaxed);
        Some(timing)
    }

    fn parameters(&mut self) -> Vec<(ParameterInfo, Option<f64>)> {
        Plugin::parameters(self)
    }

    /// One parameter's current value as [`HostedPlugin::parameters`] gives it. Queued host edits
    /// reach the plugin first.
    fn parameter_value(&mut self, id: u64) -> Result<Option<f64>, Error> {
        let cache = self.parameter_cache();
        let parameter = cache.get(id).ok_or(ClapError::Input(
            plughost_core::InputError::UnknownParameter { id },
        ))?;
        Ok(self
            .current_plain(parameter.native)
            .and_then(|plain| parameter.normalized(plain)))
    }

    fn voice_info(&mut self) -> Option<plughost_core::VoiceInfo> {
        use clack_extensions::voice_info::VoiceInfoFlags;
        let extension = self.shared().extensions().voice_info?;
        if !self.instance.is_active() {
            return None;
        }
        if self.shared().has_pending() {
            self.flush();
        }
        let info = extension.get(&self.instance.plugin_handle())?;
        if info.voice_count == 0 || info.voice_count > info.voice_capacity {
            return None;
        }
        Some(plughost_core::VoiceInfo {
            count: info.voice_count,
            capacity: info.voice_capacity,
            supports_overlapping_notes: info
                .flags
                .contains(VoiceInfoFlags::SUPPORTS_OVERLAPPING_NOTES),
        })
    }

    fn hovered_parameter(&self) -> Option<u64> {
        let id = self.shared().hovered.load(Ordering::Relaxed);
        (id != clap_sys::id::CLAP_INVALID_ID).then_some(u64::from(id))
    }

    fn set_project_location(
        &mut self,
        path: &[plughost_core::ProjectElement],
    ) -> Result<(), Error> {
        plughost_core::internal::validate_project_location(path)?;
        if let Some(extension) = self.shared().extensions().project_location {
            extension.set(&self.instance.plugin_handle(), path);
        }
        Ok(())
    }

    fn set_middle_c_octave(&mut self, octave: i8) {
        if let Some(extension) = self.shared().extensions().octave_number {
            extension.set(&self.instance.plugin_handle(), octave);
        }
    }

    fn remote_control_pages(&mut self) -> Result<Vec<plughost_core::RemoteControlPage>, Error> {
        Ok(Plugin::remote_control_pages(self))
    }

    /// Keeps the track `track-info` gives the plugin, and tells a plugin that has the extension
    /// that it changed.
    fn set_track_info(&mut self, track: Option<&plughost_core::TrackInfo>) {
        *self
            .shared()
            .track
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = track.cloned();
        if let Some(extension) = self.shared().extensions().track_info {
            extension.changed(&self.instance.plugin_handle());
        }
    }

    /// CLAP stepped values are integers. Do not round-trip them through normalization before formatting.
    fn parameter_choices(
        &mut self,
        id: u64,
        start: u64,
        count: u32,
    ) -> Result<plughost_core::ParameterChoicePage, Error> {
        plughost_core::internal::validate_choice_page(start, count).map_err(crate::Error::from)?;
        let details = self.parameter_details(id)?;
        let (total, indices) = crate::parameter_choices::indices(&details, start, count)?;
        let (native, min, _) = self.parameter_range(id)?;
        let mut choices = Vec::new();
        for index in indices {
            let plain = min + index as f64;
            let normalized = if details.info.step_count == 0 {
                0.0
            } else {
                index as f64 / f64::from(details.info.step_count)
            };
            choices.push(plughost_core::ParameterChoice::new(
                index,
                normalized,
                plain,
                self.plain_text(native, plain)?,
            ));
        }
        Ok(plughost_core::ParameterChoicePage::new(
            total, start, choices,
        ))
    }

    fn parameter_details(&mut self, id: u64) -> Result<plughost_core::ParameterDetails, Error> {
        let (_, min, max) = self.parameter_range(id)?;
        let cache = self.parameter_cache();
        let parameter = cache
            .get(id)
            .ok_or(ClapError::Input(InputError::UnknownParameter { id }))?;
        let info = parameter.info.clone();
        if info.flags.discrete
            && ((max - min) > f64::from(u32::MAX) || min.fract() != 0.0 || max.fract() != 0.0)
        {
            return Err(ClapError::ParameterResult.into());
        }
        if let Some(default) = info.default_value {
            validate_normalized(default).map_err(|_| ClapError::ParameterResult)?;
        }
        let value = self.current_plain(parameter.native);
        let module = &parameter.module;
        let mut groups = Vec::new();
        let mut path = String::new();
        if !module.is_empty() {
            for (index, name) in module.split('/').enumerate() {
                if index > 0 {
                    path.push('/');
                }
                path.push_str(name);
                groups.push(plughost_core::ParameterGroup::new(
                    path.clone(),
                    name.to_owned(),
                    None,
                ));
            }
        }
        Ok({
            let mut parameter_details = plughost_core::ParameterDetails::new(info, min, max);
            parameter_details.value = value;
            parameter_details.groups = Some(groups);
            parameter_details
        })
    }

    /// Queues a host edit of a normalized value. An inactive plugin is flushed with it right
    /// away; an active one takes it with the next block, or with a flush from [`Plugin::idle`]
    /// once no block came for two of the longest blocks.
    fn set_parameter(&mut self, id: u64, value: f64) -> Result<(), Error> {
        if !(0.0..=1.0).contains(&value) {
            return Err(ClapError::Input(plughost_core::InputError::ParameterValue).into());
        }
        let cache = self.parameter_cache();
        let parameter = cache.get(id).ok_or(ClapError::Input(
            plughost_core::InputError::UnknownParameter { id },
        ))?;
        if parameter.info.flags.read_only {
            return Err(
                ClapError::Input(plughost_core::InputError::ReadOnlyParameter { id }).into(),
            );
        }
        let plain = parameter.plain(value).ok_or(ClapError::ParameterResult)?;
        let before = self.native_value(parameter.native);
        if !self
            .shared()
            .queue_edit(parameter.native.get(), plain, before)
        {
            return Err(ClapError::Input(plughost_core::InputError::EventCapacity).into());
        }
        // An inactive plugin gets no blocks; its editor shows the edit once it is flushed.
        if lock(&self.engine).processor.is_none() {
            self.flush();
        }
        Ok(())
    }

    fn parameter_text(&mut self, id: u64, value: f64) -> Result<String, Error> {
        let plain = self.parameter_to_plain(id, value)?;
        let (native, _, _) = self.parameter_range(id)?;
        Ok(self.plain_text(native, plain)?)
    }

    fn parameter_from_text(&mut self, id: u64, text: &str) -> Result<f64, Error> {
        let (native, _, _) = self.parameter_range(id)?;
        validate_parameter_text(text).map_err(ClapError::Input)?;
        let text = CString::new(text).map_err(|_| ClapError::Input(InputError::ParameterText))?;
        let params = self
            .shared()
            .extensions()
            .params
            .ok_or(ClapError::ParameterConversion)?;
        let plain = params
            .text_to_value(&self.instance.plugin_handle(), ClapId::new(native), &text)
            .ok_or(ClapError::Input(InputError::ParameterText))?;
        if !plain.is_finite() {
            return Err(ClapError::ParameterResult.into());
        }
        self.parameter_to_normalized(id, plain)
    }

    /// CLAP values are native plain values; the common normalized domain maps over its range, and
    /// stepped parameters take whole values.
    fn parameter_to_plain(&mut self, id: u64, value: f64) -> Result<f64, Error> {
        self.parameter_range(id)?;
        validate_normalized(value).map_err(ClapError::Input)?;
        let cache = self.parameter_cache();
        let parameter = cache
            .get(id)
            .ok_or(ClapError::Input(InputError::UnknownParameter { id }))?;
        parameter
            .plain(value)
            .ok_or(ClapError::ParameterResult.into())
    }

    fn parameter_to_normalized(&mut self, id: u64, plain: f64) -> Result<f64, Error> {
        let (_, min, max) = self.parameter_range(id)?;
        if !plain.is_finite() || !(min..=max).contains(&plain) {
            return Err(ClapError::Input(InputError::PlainParameterValue).into());
        }
        Ok(if min == max {
            0.0
        } else {
            (plain - min) / (max - min)
        })
    }

    fn save_state(&mut self, purpose: plughost_core::StatePurpose) -> Result<PluginState, Error> {
        let context = self.shared().extensions().state_context;
        if context.is_none() && purpose != plughost_core::StatePurpose::Project {
            return Err(ClapError::StatePurposeUnsupported.into());
        }
        let context_type = state_context(purpose)?;
        self.flush();
        self.process_ignored_edits()?;
        let state = self
            .shared()
            .extensions()
            .state
            .ok_or(ClapError::StateUnsupported)?;
        let mut bytes = crate::state_stream::StateWriter::new(plughost_core::MAX_STATE_BYTES);
        let result = if let Some(context) = context {
            context.save(&self.instance.plugin_handle(), &mut bytes, context_type)
        } else {
            state.save(&self.instance.plugin_handle(), &mut bytes)
        };
        if bytes.exceeded() {
            return Err(ClapError::StateTooLarge.into());
        }
        result.map_err(|_| ClapError::State)?;
        Ok(PluginState::new(&self.info, bytes.into_bytes(), None))
    }

    fn restore_state(
        &mut self,
        state: &PluginState,
        purpose: plughost_core::StatePurpose,
    ) -> Result<(), Error> {
        state.validate().map_err(ClapError::Input)?;
        let context = self.shared().extensions().state_context;
        if context.is_none() && purpose != plughost_core::StatePurpose::Project {
            return Err(ClapError::StatePurposeUnsupported.into());
        }
        let context_type = state_context(purpose)?;
        if state.id() != &self.info.id {
            return Err(ClapError::StateMismatch.into());
        }
        self.shared().drop_edits();
        let extension = self
            .shared()
            .extensions()
            .state
            .ok_or(ClapError::StateUnsupported)?;
        Ok(if let Some(context) = context {
            context.load(
                &self.instance.plugin_handle(),
                &mut Cursor::new(state.component()),
                context_type,
            )
        } else {
            extension.load(
                &self.instance.plugin_handle(),
                &mut Cursor::new(state.component()),
            )
        }
        .map_err(|_| ClapError::State)?)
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
        Ok(unsafe { Plugin::open_editor(self, parent, resize)? })
    }

    fn close_editor(&mut self) {
        Plugin::close_editor(self);
    }

    fn set_editor_visible(&mut self, visible: bool) {
        if self.editor.is_none() {
            return;
        }
        if let Some(gui) = self.shared().extensions().gui {
            let handle = self.instance.plugin_handle();
            let _ = if visible {
                gui.show(&handle)
            } else {
                let result = gui.hide(&handle);
                if result.is_ok() {
                    self.shared()
                        .hovered
                        .store(clap_sys::id::CLAP_INVALID_ID, Ordering::Relaxed);
                }
                result
            };
        }
    }

    fn take_editor_request(&mut self) -> Option<EditorRequest> {
        self.shared()
            .editor_request
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    fn editor_can_resize(&mut self) -> bool {
        match (&self.editor, self.shared().extensions().gui) {
            (Some(_), Some(gui)) => gui.can_resize(&self.instance.plugin_handle()),
            _ => false,
        }
    }

    fn resize_editor(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.editor.as_ref()?;
        let gui = self.shared().extensions().gui?;
        let handle = self.instance.plugin_handle();
        let size = gui
            .adjust_size(&handle, GuiSize { width, height })
            .unwrap_or(GuiSize { width, height });
        gui.set_size(&handle, size).ok()?;
        self.editor_size = Some((size.width, size.height));
        Some((size.width, size.height))
    }

    /// The size the open GUI reports now.
    fn editor_size(&mut self) -> Option<(u32, u32)> {
        self.editor.as_ref()?;
        let gui = self.shared().extensions().gui?;
        let size = gui.get_size(&self.instance.plugin_handle())?;
        Some((size.width, size.height))
    }

    #[cfg(target_os = "linux")]
    fn take_editor_resize_hints(&mut self) -> Option<crate::EditorResizeHints> {
        use clack_extensions::gui;
        self.editor.as_ref()?;
        let shared = self.shared();
        if !shared.resize_hints_changed.swap(false, Ordering::Relaxed) {
            return None;
        }
        let hints = (shared.extensions().gui?).get_resize_hints(&self.instance.plugin_handle())?;
        Some(crate::EditorResizeHints {
            horizontal: hints.can_resize_horizontally,
            vertical: hints.can_resize_vertically,
            aspect: match hints.strategy {
                gui::AspectRatioStrategy::Preserve { width, height } => Some((width, height)),
                gui::AspectRatioStrategy::Disregard => None,
            },
        })
    }

    #[cfg(target_os = "linux")]
    /// Keeps the desktop scale for the GUIs opened from now on.
    fn set_editor_scale(&mut self, scale: f64) -> Option<(u32, u32)> {
        self.editor_scale = Some(scale);
        None
    }

    #[cfg(target_os = "windows")]
    /// Keeps the monitor scale for the GUIs opened from now on, and applies it to an open one that
    /// supports it, whose pixel size it returns.
    fn set_editor_scale(&mut self, scale: f64) -> Option<(u32, u32)> {
        self.editor_scale = Some(scale);
        self.editor.as_ref()?;
        let gui = self.shared().extensions().gui?;
        let handle = self.instance.plugin_handle();
        gui.set_scale(&handle, scale).ok()?;
        let size = gui.get_size(&handle)?;
        self.editor_size = Some((size.width, size.height));
        Some((size.width, size.height))
    }

    /// Serves what the plugin asked of the main thread: callbacks, timers, parameter flushes and
    /// editor resizes. A restart it asked for needs the plugin prepared again. Call it regularly
    /// from the owning thread.
    fn idle(&mut self) {
        let (callback, flush, timer, requested) = {
            let shared = self.shared();
            (
                shared.callback_requested.swap(false, Ordering::Relaxed),
                shared.flush_requested.load(Ordering::Relaxed),
                shared.extensions().timer,
                shared
                    .resize_requested
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take(),
            )
        };
        if callback {
            self.instance.call_on_main_thread_callback();
        }
        if let Some(timer) = timer {
            let now = Instant::now();
            let due: Vec<_> = self.instance.access_handler(|main| {
                let mut timers = main.timers.borrow_mut();
                timers
                    .iter_mut()
                    .filter_map(|t| {
                        let due = t.due.filter(|due| *due <= now)?;
                        t.due = crate::timers::next_due(due, t.period, now);
                        Some(t.id)
                    })
                    .collect()
            });
            for id in due {
                // An earlier callback of this tick may have removed the timer.
                let registered = self
                    .instance
                    .access_handler(|main| main.timers.borrow().iter().any(|timer| timer.id == id));
                if registered {
                    timer.on_timer(&self.instance.plugin_handle(), id);
                }
            }
        }
        #[cfg(target_os = "linux")]
        self.serve_descriptors();
        self.settle_flushed();
        // An active plugin takes host edits with the next block. When blocks stopped coming,
        // edits that waited at least two of the longest blocks with none are flushed; blocks that
        // come, as realtime ones do, take them.
        let blocks = self.shared().blocks.load(Ordering::Relaxed);
        self.idle_edits = match self.idle_edits {
            _ if !self.shared().has_pending() => None,
            Some((seen, since)) if seen == blocks => Some((seen, since)),
            _ => Some((blocks, Instant::now())),
        };
        let stalled = self.idle_edits.is_some_and(|(_, since)| {
            let longest = lock(&self.engine).prepared.as_ref().map(|prepared| {
                prepared.config.max_block_size as f64 / prepared.config.sample_rate
            });
            longest.is_none_or(|longest| since.elapsed().as_secs_f64() >= 2.0 * longest)
        });
        if flush || stalled {
            self.flush();
        }
        if let (Some((width, height)), Some(resize)) = (requested, &self.editor) {
            if resize(width, height) {
                self.editor_size = Some((width, height));
            } else if let (Some(gui), Some((width, height))) =
                (self.shared().extensions().gui, self.editor_size)
            {
                // The plugin may already draw at the size it asked for.
                let _ = gui.set_size(&self.instance.plugin_handle(), GuiSize { width, height });
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn idle_wakes(&mut self, descriptors: &mut Vec<(std::os::fd::RawFd, i16)>) -> Option<Instant> {
        // `idle` serves neither without the plugin's side of the extension.
        let (timer, posix_fd) = {
            let extensions = self.shared().extensions();
            (extensions.timer.is_some(), extensions.posix_fd.is_some())
        };
        if posix_fd {
            descriptors.extend(self.watched_descriptors());
        }
        timer
            .then(|| {
                self.instance
                    .access_handler(|main| main.timers.borrow().iter().filter_map(|t| t.due).min())
            })
            .flatten()
    }
}

impl BlockProcessor for Processor {
    fn take_refused_events(&self) -> u64 {
        lock(&self.engine)
            .prepared
            .as_mut()
            .map_or(0, |prepared| std::mem::take(&mut prepared.refused))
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
        Ok(Processor::process(
            self, context, input, output, automation, events, produced,
        )?)
    }

    /// The latency read as the plugin activated and the tail last read, or while it is activated
    /// again the ones it had; no call into the plugin.
    fn timing(&self) -> Result<PluginTiming, Error> {
        let engine = lock(&self.engine);
        match (&engine.processor, &engine.prepared) {
            (Some(processor), Some(prepared)) => Ok(timing(processor, prepared)),
            _ => engine.reactivating.ok_or(ClapError::NotPrepared.into()),
        }
    }

    fn restart_required(&self) -> bool {
        lock(&self.engine)
            .processor
            .as_ref()
            .is_some_and(|processor| {
                processor.access_shared_handler(|shared| {
                    shared.restart_requested.load(Ordering::Relaxed)
                        || shared.latency_changed.load(Ordering::Relaxed)
                })
            })
    }

    fn defer_restart(&self, deferred: bool) {
        lock(&self.engine).restart_deferred = deferred;
    }

    fn set_mpe(&self, enabled: bool) {
        lock(&self.engine).set_mpe(enabled);
    }

    fn mpe_zones(&self) -> MpeZones {
        MpeZones(Processor::mpe_zones(self))
    }

    fn set_mpe_zones(&self, zones: &MpeZones) {
        Processor::set_mpe_zones(self, &zones.0);
    }
}
