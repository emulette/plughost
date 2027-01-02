//! Host mode on the main thread: one chain of plugins, their lifecycle, state, and editors. Audio
//! goes through the processing thread (`process.rs`), whose state this thread changes with
//! commands. It keeps its own copy of the prepared configuration and alignment plan, to plan
//! changes without the processing thread.

mod audio;
mod bypass;
mod realtime;
mod remote;
mod slots;
mod state;
mod timing;

use std::sync::Arc;

use plughost_core::internal::{DiagnosticBuffer, ParameterEventBuffer};
use plughost_core::ipc::shared::{Caller, transfer};
use plughost_core::ipc::{Request, Response};
use plughost_core::render::Tail;
use plughost_core::{AudioConfig, Capabilities, CapabilityReport, Support};
use plughost_core::{Failure, FailureKind, HostIdentity, InputError, RoutedChainConfig};
use plughost_core::{PluginRef, PluginState, StatePurpose};
use plughost_formats::{EditorRequest, Error, HostedPlugin};

use crate::calls::Calls;
use crate::editor::EditorWindow;
use crate::errors::LOCAL_EDITOR_IN_REMOTE;
use crate::errors::WRONG_MODE;
use crate::process::audio_timing::{self, AudioTiming};
use crate::process::prepared::DryPath;
use crate::process::{AudioThread, Command, Pipeline, Processing};

/// A successful lifecycle change supersedes intermediate parameter values and gestures.
/// Keep requests from the instance being installed that the application cannot reconstruct
/// by reading parameters and buses again. Only publish them after the change commits.
fn staged_requests(plugin: &mut dyn HostedPlugin) -> plughost_core::ParameterEventBatch {
    use plughost_core::ParameterEvent;
    let mut batch = plugin.take_parameter_events();
    batch.events.retain(|event| {
        matches!(
            event,
            ParameterEvent::BusActivationRequested { .. }
                | ParameterEvent::TransportRequested(_)
                | ParameterEvent::BusTitlesChanged
                | ParameterEvent::ProgressStarted { .. }
                | ParameterEvent::ProgressUpdated { .. }
                | ParameterEvent::ProgressFinished { .. }
        )
    });
    batch
}

pub(crate) struct Host {
    slots: Vec<Box<dyn HostedPlugin>>,
    parameter_events: Vec<ParameterEventBuffer>,
    references: Vec<PluginRef>,
    slot_contexts: Vec<plughost_core::internal::SlotContext>,
    identity: HostIdentity,
    retired_diagnostics: plughost_core::DiagnosticBatch,
    /// Whether the application turned MPE on, for the plugins loaded and those loaded later.
    mpe: bool,
    /// The track the application told, for the plugins loaded and those loaded later.
    track: Option<plughost_core::TrackInfo>,
    /// The render quality the application set, for the plugins loaded and those loaded later.
    render_quality: Option<u8>,
    diagnostics: DiagnosticBuffer,
    /// Sends progress while a request goes through the slots one at a time.
    responder: crate::Responder,
    editors: Vec<Option<EditorWindow>>,
    processing: Arc<Processing>,
    /// The slots the processing thread was given room for, which a batch of its timing changes
    /// holds.
    change_slots: crate::process::ChangeSlots,
    /// The prepared routing, each slot's part of it, and the alignment planned for it.
    audio_config: Option<RoutedChainConfig>,
    audio_slots: Vec<AudioConfig>,
    routes: Vec<audio::Routes>,
    timing: Option<AudioTiming>,
    unpublished_timings: Vec<timing::Unpublished>,
    /// Each slot's host bypass, which stays with the slot whatever replaces its instance.
    host_bypass: Vec<bool>,
    /// The prepared slots' dry paths, and whether each has a dry line to play them through.
    dry_paths: Vec<Option<DryPath>>,
    dry_lines: Vec<bool>,
    transfer: Arc<transfer::Receiver>,
    calls: Calls,
    /// The application installed a realtime ring for the prepared chain.
    realtime_installed: bool,
    /// The processing thread runs the realtime worker.
    realtime_running: bool,
    /// The remote editors of a helper started in remote mode, which opens no other editors.
    remote: Option<remote::RemoteEditors>,
    /// The helper's windows stay in front of other applications' windows.
    editors_in_front: bool,
}

impl Host {
    pub(crate) fn new(
        transfer: Arc<transfer::Receiver>,
        responder: crate::Responder,
        processing: Arc<Processing>,
        remote: bool,
    ) -> Self {
        #[cfg(target_os = "linux")]
        crate::editor::report_errors_in(&responder.diagnostics);
        #[cfg(target_os = "macos")]
        if remote && !crate::remote::machine_mouse_kept() {
            responder.diagnostics.record(
                plughost_core::DiagnosticSeverity::Warning,
                "the application has no accessibility access, so the machine's own mouse still reaches remote editors under it",
                None,
                Some(FailureKind::Host),
            );
        }
        Self {
            slots: Vec::new(),
            parameter_events: Vec::new(),
            references: Vec::new(),
            slot_contexts: Vec::new(),
            identity: HostIdentity::default(),
            retired_diagnostics: Default::default(),
            mpe: false,
            track: None,
            render_quality: None,
            diagnostics: responder.diagnostics.clone(),
            responder,
            editors: Vec::new(),
            processing,
            change_slots: Default::default(),
            audio_config: None,
            audio_slots: Vec::new(),
            routes: Vec::new(),
            timing: None,
            unpublished_timings: Vec::new(),
            host_bypass: Vec::new(),
            dry_paths: Vec::new(),
            dry_lines: Vec::new(),
            transfer,
            calls: Calls::default(),
            realtime_installed: false,
            realtime_running: false,
            remote: remote.then(Default::default),
            editors_in_front: false,
        }
    }

    /// Handles one request. Parameter events and metadata are collected before the response
    /// leaves, so the next block is validated against metadata this request may have changed.
    pub(crate) fn handle(&mut self, request: Request<'_>) -> Response {
        if let Some(refused) = self.refused_while_running(&request) {
            return refused;
        }
        // A running realtime worker would stop for the timing read; changes still reach the
        // application through `take_changes`.
        let refresh_timing = !self.realtime_running
            && matches!(
                &request,
                Request::SetParameter { .. }
                    | Request::SetParameterText { .. }
                    | Request::SetHostBypass { .. }
                    | Request::Reset
            );
        // The tick these begin with published the remote editors, and what follows it only reads.
        #[cfg(target_os = "macos")]
        let published = matches!(
            &request,
            Request::Changes | Request::EditorOpen { .. } | Request::EditorWindow { .. }
        );
        let response = self.dispatch(request);
        #[cfg(target_os = "macos")]
        if !published {
            self.publish_remote();
        }
        self.collect_parameter_events();
        if refresh_timing && matches!(response, Response::Done) {
            let timing = self.timing();
            // Timing delivers pending host edits. The native notifications they cause are
            // collected before the reply, so the application finds them once it has the reply.
            self.collect_parameter_events();
            match timing {
                // The edit or reset took effect; a slot whose timing cannot be read does not
                // undo it. The application keeps its last timing.
                Response::Failed { slot, failure } => {
                    crate::record_failure(&self.diagnostics, slot, &failure);
                    Response::Done
                }
                timing => timing,
            }
        } else {
            response
        }
    }

    fn dispatch(&mut self, request: Request<'_>) -> Response {
        let slot = request.slot();
        if slot.is_some_and(|slot| slot >= self.slots.len()) {
            return Response::Rejected {
                slot,
                error: InputError::Slot,
            };
        }
        let calls = self.calls.clone();
        let _call = slot.map(|slot| calls.enter(Caller::Main, slot));
        match request {
            Request::AudioBuses { slot } => self.with_slot(slot, |plugin| {
                plugin.audio_buses().map(Response::AudioBuses)
            }),
            Request::Articulations { slot, bus, channel } => self.with_slot(slot, |plugin| {
                plugin
                    .articulations(bus, channel)
                    .map(|catalog| Response::Articulations(catalog.map(Box::new)))
            }),
            Request::EventPorts { slot } => self.with_slot(slot, |plugin| {
                plugin.event_ports().map(Response::EventPorts)
            }),
            Request::AudioConfigurations { slot } => self.with_slot(slot, |plugin| {
                plugin
                    .audio_configurations()
                    .map(Response::AudioConfigurations)
            }),
            Request::Bypass { slot } => {
                self.with_slot(slot, |plugin| plugin.bypass().map(Response::Bypass))
            }
            Request::SetBypass { slot, enabled } => self.with_slot(slot, |plugin| {
                plugin.set_bypass(enabled)?;
                plugin.bypass().map(Response::Bypass)
            }),
            Request::HostBypass { slot } => Response::HostBypass(self.host_bypass[slot]),
            Request::SetHostBypass { slot, enabled } => self.set_host_bypass(slot, enabled),
            Request::PrepareAudio {
                config,
                memory,
                handle,
            } => self.prepare_audio(config, memory, handle),
            Request::ParameterEvents { slot } => {
                self.collect_parameter_events();
                Response::ParameterEvents(self.parameter_events[slot].take())
            }
            Request::GainAdjustment { slot } => self.with_slot(slot, |plugin| {
                plugin.gain_adjustment_db().map(Response::GainAdjustment)
            }),
            Request::MiniCurves { slot, points } => self.with_slot(slot, |plugin| {
                plugin.mini_curves(points).map(Response::MiniCurves)
            }),
            Request::MiniCurvesChanged { slot } => self.with_slot(slot, |plugin| {
                plugin
                    .mini_curves_changed()
                    .map(Response::MiniCurvesChanged)
            }),
            Request::StopObservingMiniCurves { slot } => self.with_slot(slot, |plugin| {
                plugin.stop_observing_mini_curves().map(|()| Response::Done)
            }),
            Request::FrequencyResponse {
                slot,
                frequencies_hz,
            } => self.with_slot(slot, |plugin| {
                plugin
                    .frequency_response(&frequencies_hz)
                    .map(Response::FrequencyResponse)
            }),
            Request::FactoryPresets { slot } => self.with_slot(slot, |plugin| {
                plugin.factory_presets().map(Response::FactoryPresets)
            }),
            Request::UserPresets { slot } => self.with_slot(slot, |plugin| {
                plugin.user_presets().map(Response::UserPresets)
            }),
            Request::SelectUserPreset { slot, number } => self.select_user_preset(slot, number),
            Request::SelectFactoryPreset { slot, preset } => {
                self.select_factory_preset(slot, &preset)
            }
            Request::LoadDiscoveredPreset {
                slot,
                location,
                load_key,
            } => self.load_discovered_preset(slot, &location, load_key.as_deref()),
            Request::Changes => {
                self.tick();
                let batch = self.change_slots.batch();
                match self.processing.request(Command::Changes(batch)) {
                    Command::Changes(changes) => Response::Changes(changes),
                    _ => unreachable!(),
                }
            }
            Request::Diagnostics => {
                let mut batch = std::mem::take(&mut self.retired_diagnostics);
                batch.append(self.diagnostics.take());
                for (slot, plugin) in self.slots.iter().enumerate() {
                    let mut messages = plugin.take_diagnostics();
                    for message in &mut messages.records {
                        message.slot = Some(slot);
                    }
                    batch.append(messages);
                }
                Response::Diagnostics(batch)
            }
            Request::Load {
                host,
                plugins,
                activity,
            } => self.load(&plugins, &host, activity),
            Request::LoadState { slot, state } => self.load_state(slot, &state),
            Request::Capabilities { slot } => self.with_slot(slot, |plugin| {
                Ok(Response::Capabilities(CapabilityReport::new(
                    plugin.capabilities()?,
                    {
                        let mut capabilities = Capabilities::default();
                        capabilities.embedded_editor = Support::Supported;
                        capabilities.bus_discovery = Support::Supported;
                        capabilities.note_input = Support::Supported;
                        capabilities.note_output = Support::Supported;
                        capabilities.sample_accurate_automation = Support::Supported;
                        capabilities.state = Support::Supported;
                        capabilities.factory_presets =
                            (plugin.info().id.format() != plughost_core::PluginFormat::Clap).into();
                        capabilities.f32 = Support::Supported;
                        capabilities.f64 = Support::Supported;
                        capabilities
                    },
                )))
            }),
            Request::Parameters { slot } => Response::Parameters(self.slots[slot].parameters()),
            Request::ValidateAutomation { targets } => {
                // Refresh native metadata before using the processing thread's indexed copy.
                self.collect_parameter_events();
                match self
                    .processing
                    .request(Command::ValidateAutomation(targets, None))
                {
                    Command::ValidateAutomation(_, Some((slot, error))) => Response::Rejected {
                        slot: Some(slot),
                        error,
                    },
                    Command::ValidateAutomation(_, None) => Response::Done,
                    _ => unreachable!(),
                }
            }
            Request::TakeRamps { targets } => {
                self.collect_parameter_events();
                // The processing thread, which may be the realtime worker, fills the answer's
                // room without allocating.
                let answer = Vec::with_capacity(targets.len());
                match self.processing.request(Command::TakeRamps(targets, answer)) {
                    Command::TakeRamps(_, taken) => Response::RampsTaken(taken),
                    _ => unreachable!(),
                }
            }
            Request::SetParameter { slot, id, value } => self.with_slot(slot, |plugin| {
                plugin.set_parameter(id, value)?;
                Ok(Response::Done)
            }),
            Request::ParameterValue { slot, id } => self.with_slot(slot, |plugin| {
                plugin
                    .parameter_value(id)
                    .map(Response::CurrentParameterValue)
            }),
            Request::ParameterForFunction { slot, function } => self.with_slot(slot, |plugin| {
                plugin
                    .parameter_for_function(function)
                    .map(Response::ParameterForFunction)
            }),
            Request::CompatibleParameter {
                slot,
                old_class,
                old,
            } => self.with_slot(slot, |plugin| {
                plugin
                    .compatible_parameter(&old_class, old)
                    .map(Response::CompatibleParameter)
            }),
            Request::VoiceInfo { slot } => Response::VoiceInfo(self.slots[slot].voice_info()),
            Request::HoveredParameter { slot } => {
                Response::HoveredParameter(self.slots[slot].hovered_parameter())
            }
            Request::SetProjectLocation { slot, path } => {
                if let Err(error) = self.slots[slot].set_project_location(&path) {
                    return rejected_or_failed(slot, &error);
                }
                self.slot_contexts[slot].location = Some(path);
                Response::Done
            }
            Request::SetMiddleCOctave { slot, octave } => {
                self.slots[slot].set_middle_c_octave(octave);
                self.slot_contexts[slot].middle_c = Some(octave);
                Response::Done
            }
            Request::RemoteControlPages { slot } => self.with_slot(slot, |plugin| {
                plugin
                    .remote_control_pages()
                    .map(Response::RemoteControlPages)
            }),
            Request::ParameterDetails { slot, id } => self.with_slot(slot, |plugin| {
                plugin.parameter_details(id).map(Response::ParameterDetails)
            }),
            Request::ParameterChoices {
                slot,
                id,
                start,
                count,
            } => self.with_slot(slot, |plugin| {
                plugin
                    .parameter_choices(id, start, count)
                    .map(Response::ParameterChoices)
            }),
            Request::ParameterText { slot, id, value } => self.with_slot(slot, |plugin| {
                plugin
                    .parameter_text(id, value)
                    .map(Response::ParameterText)
            }),
            Request::ParameterFromText { slot, id, text } => self.with_slot(slot, |plugin| {
                plugin
                    .parameter_from_text(id, &text)
                    .map(Response::ParameterValue)
            }),
            Request::ParameterToPlain { slot, id, value } => self.with_slot(slot, |plugin| {
                plugin
                    .parameter_to_plain(id, value)
                    .map(Response::ParameterValue)
            }),
            Request::ParameterToNormalized { slot, id, plain } => self.with_slot(slot, |plugin| {
                plugin
                    .parameter_to_normalized(id, plain)
                    .map(Response::ParameterValue)
            }),
            Request::SetParameterText { slot, id, text } => self.with_slot(slot, |plugin| {
                let value = plugin.parameter_from_text(id, &text)?;
                plugin.set_parameter(id, value)?;
                Ok(Response::Done)
            }),
            Request::SaveState { slot, purpose } => self.with_slot(slot, |plugin| {
                plugin.save_state(purpose).map(Response::State)
            }),
            Request::RestoreState {
                slot,
                state,
                purpose,
            } => self.restore_state(slot, &state, purpose),
            Request::InspectPreset { slot, bytes } => self.with_slot(slot, |plugin| {
                plughost_formats::preset::decode(plugin.info().id.format(), &bytes)
                    .map(|preset| Response::PresetInfo(preset.info))
            }),
            Request::ExportPreset { slot } => self.with_slot(slot, |plugin| {
                plughost_formats::preset::supported(plugin.info().id.format())?;
                let state = plugin.save_state(plughost_core::StatePurpose::Preset)?;
                plughost_formats::preset::encode(&state).map(Response::Preset)
            }),
            Request::ExportPresetFile { slot, path } => self.with_slot(slot, |plugin| {
                plughost_formats::preset::supported(plugin.info().id.format())?;
                let state = plugin.save_file_preset(&path)?;
                plughost_formats::preset::encode(&state).map(Response::Preset)
            }),
            Request::ImportPresetFile { slot, path, bytes } => {
                self.import_preset(slot, &bytes, Some(&path))
            }
            Request::ImportPreset { slot, bytes } => self.import_preset(slot, &bytes, None),
            Request::AuSupportsStartStopNote { slot } => self.with_slot(slot, |plugin| {
                plugin
                    .au_supports_start_stop_note()
                    .map(Response::AuSupportsStartStopNote)
            }),
            Request::AuStartNote {
                slot,
                group,
                pitch,
                velocity,
                offset,
            } => self.with_slot(slot, |plugin| {
                plugin
                    .au_start_note(group, pitch, velocity, offset)
                    .map(Response::AuStartNote)
            }),
            Request::AuStopNote {
                slot,
                group,
                note,
                offset,
            } => self.with_slot(slot, |plugin| {
                plugin
                    .au_stop_note(group, note, offset)
                    .map(|()| Response::Done)
            }),
            Request::AuMidiMappings { slot } => self.with_slot(slot, |plugin| {
                plugin.au_midi_mappings().map(Response::AuMidiMappings)
            }),
            Request::AuSetMidiMappings { slot, mappings } => self.with_slot(slot, |plugin| {
                plugin
                    .au_set_midi_mappings(&mappings)
                    .map(|()| Response::Done)
            }),
            Request::AuAddMidiMapping { slot, mapping } => self.with_slot(slot, |plugin| {
                plugin.au_add_midi_mapping(mapping).map(|()| Response::Done)
            }),
            Request::AuRemoveMidiMapping { slot, mapping } => self.with_slot(slot, |plugin| {
                plugin
                    .au_remove_midi_mapping(mapping)
                    .map(|()| Response::Done)
            }),
            Request::AuLearnMidiMapping { slot, target } => self.with_slot(slot, |plugin| {
                plugin
                    .au_learn_midi_mapping(target)
                    .map(|()| Response::Done)
            }),
            Request::AuLearnedMidiMapping { slot } => self.with_slot(slot, |plugin| {
                plugin
                    .au_learned_midi_mapping()
                    .map(Response::AuLearnedMidiMapping)
            }),
            Request::AuNickname { slot } => self.with_slot(slot, |plugin| {
                plugin.au_nickname().map(Response::AuNickname)
            }),
            Request::AuSetNickname { slot, nickname } => {
                if let Err(error) = self.slots[slot].au_set_nickname(nickname.as_deref()) {
                    return rejected_or_failed(slot, &error);
                }
                self.slot_contexts[slot].au_nickname = nickname;
                Response::Done
            }
            Request::AuIconUrl { slot } => {
                self.with_slot(slot, |plugin| plugin.au_icon_url().map(Response::AuIconUrl))
            }
            Request::AuMigrationSources { slot } => self.with_slot(slot, |plugin| {
                plugin
                    .au_migration_sources()
                    .map(Response::AuMigrationSources)
            }),
            Request::AuTranslateAutomation {
                slot,
                source,
                parameter,
                value,
            } => self.with_slot(slot, |plugin| {
                plugin
                    .au_translate_automation(source, parameter, value)
                    .map(Response::AuTranslateAutomation)
            }),
            Request::AuRestoreLegacyState { slot, bytes } => {
                self.au_restore_legacy_state(slot, &bytes)
            }
            Request::ProgramData { slot, program } => self.program_data(slot, &program),
            Request::SetProgramData {
                slot,
                program,
                data,
            } => self.set_program_data(slot, &program, &data),
            Request::ReprepareSlot { slot } => self.reprepare_slot(slot),
            Request::InsertSlot {
                slot,
                plugin,
                state,
                bypass,
                host_bypass,
            } => self.insert_slot(slot, &plugin, state.as_deref(), bypass, host_bypass),
            Request::ReplaceSlot {
                slot,
                plugin,
                state,
                bypass,
                host_bypass,
            } => self.replace_slot(slot, &plugin, state.as_deref(), bypass, host_bypass),
            Request::RemoveSlot { slot } => self.remove_slot(slot),
            Request::MoveSlot { from, to } => self.move_slot(from, to),
            Request::Reset => self.reset(),
            Request::SetMpe { enabled } => {
                self.mpe = enabled;
                for plugin in &self.slots {
                    plugin.processor().set_mpe(enabled);
                }
                Response::Done
            }
            Request::SetTrackInfo { track } => {
                let calls = self.calls.clone();
                for (slot, plugin) in self.slots.iter_mut().enumerate() {
                    let _call = calls.enter(Caller::Main, slot);
                    plugin.set_track_info(track.as_ref());
                }
                self.track = track;
                Response::Done
            }
            Request::SetRenderQuality { quality } => {
                let calls = self.calls.clone();
                for (slot, plugin) in self.slots.iter_mut().enumerate() {
                    let _call = calls.enter(Caller::Main, slot);
                    plugin.set_render_quality(quality);
                }
                self.render_quality = Some(quality);
                Response::Done
            }
            Request::Timing => self.timing(),
            Request::OpenEditor { slot, activate } => self.open_editor(slot, activate),
            Request::KeepEditorsInFront => self.keep_editors_in_front(),
            Request::CloseEditor { slot } => {
                if let Some(window) = self.editors[slot].take() {
                    window.close(self.slots[slot].as_mut());
                }
                Response::Done
            }
            Request::EditorOpen { slot } => {
                self.tick();
                Response::EditorOpen(self.editors[slot].is_some())
            }
            Request::EditorWindow { slot } => {
                self.tick();
                Response::EditorWindow(self.editors[slot].as_ref().and_then(EditorWindow::id))
            }
            Request::EditorSize { slot } => {
                self.tick();
                let size = match &self.editors[slot] {
                    Some(_) => self.slots[slot].editor_size(),
                    None => None,
                };
                Response::EditorSize(size)
            }
            Request::ResizeEditor {
                slot,
                width,
                height,
            } => {
                self.tick();
                let plugin = self.slots[slot].as_mut();
                Response::EditorSize(
                    self.editors[slot]
                        .as_mut()
                        .and_then(|editor| editor.resize(plugin, width, height)),
                )
            }
            Request::SetRemoteRegion { region } => self.set_remote_region(region),
            Request::OpenRemoteEditor { slot } => self.open_remote_editor(slot),
            Request::ShowRemoteEditor { slot } => self.show_remote_editor(slot),
            #[cfg(target_os = "macos")]
            // A remote helper's request reader starts sessions, in whatever loop the main thread
            // is; this one is not remote.
            Request::RemoteSession {
                commands, notices, ..
            } => self.remote_session(commands, notices),
            #[cfg(not(target_os = "macos"))]
            Request::RemoteSession { .. } => {
                unreachable!("the application starts remote sessions on macOS only")
            }
            Request::RealtimeInstall {
                ring,
                tokens,
                midi_learn,
            } => self.install_realtime(ring, &tokens, midi_learn),
            Request::RealtimeStart => self.start_realtime(),
            Request::RealtimeStop => self.stop_realtime(),
            Request::RealtimeResync => self.resync_realtime(),
            Request::PresetProviders { .. }
            | Request::DiscoverPresets { .. }
            | Request::Scan { .. }
            | Request::ListAudioUnits
            | Request::Process { .. }
            | Request::Shutdown => Response::failed(None, FailureKind::Protocol, WRONG_MODE),
        }
    }

    /// Runs between requests: serves the plugins' main-thread requests, collects their parameter
    /// events, applies their editor requests, and follows editor windows the user closed or
    /// resized. A failure to open a requested editor is reported as a diagnostic.
    pub(crate) fn tick(&mut self) {
        #[cfg(target_os = "macos")]
        if crate::regular::take_close() {
            self.close_editors();
        }
        self.collect_parameter_events();
        self.observe_timing();
        let calls = self.calls.clone();
        // A remote helper opens editors only remotely, and shows only the remote editor the
        // application chose.
        let remote = self.remote.is_some();
        let shown = self.shown_remote();
        for (slot, (plugin, editor)) in self.slots.iter_mut().zip(&mut self.editors).enumerate() {
            let _call = calls.enter(Caller::Main, slot);
            match (plugin.take_editor_request(), editor.as_mut()) {
                (Some(EditorRequest::Open), None) if remote => crate::record_failure(
                    &self.diagnostics,
                    Some(slot),
                    &Failure::new(FailureKind::Unsupported, LOCAL_EDITOR_IN_REMOTE),
                ),
                (Some(EditorRequest::Open), None) => {
                    match EditorWindow::open(plugin.as_mut(), true) {
                        Ok(window) => *editor = Some(window),
                        Err(failure) => {
                            crate::record_failure(&self.diagnostics, Some(slot), &failure)
                        }
                    }
                }
                (Some(EditorRequest::Open | EditorRequest::Show), Some(_))
                    if remote && shown != Some(slot) => {}
                (Some(EditorRequest::Open | EditorRequest::Show), Some(window)) => {
                    window.show(plugin.as_mut(), true);
                }
                (Some(EditorRequest::Hide), Some(window)) => window.hide(plugin.as_mut()),
                (Some(EditorRequest::Closed), Some(_)) => {
                    if let Some(window) = editor.take() {
                        window.close(plugin.as_mut());
                    }
                }
                _ => {}
            }
            if let Some(window) = editor
                && !window.tick(plugin.as_mut())
            {
                *editor = None;
            }
        }
        #[cfg(target_os = "macos")]
        if self.editors_in_front {
            crate::editor::keep_in_front();
        }
        #[cfg(target_os = "macos")]
        self.publish_remote();
    }

    /// What wakes the main thread for the next [`Host::tick`]: adds the plugins' and the editor
    /// windows' descriptors to `descriptors`, each with its `poll` events, and returns when the
    /// plugins' next timer falls due.
    #[cfg(target_os = "linux")]
    pub(crate) fn idle_wakes(
        &mut self,
        descriptors: &mut Vec<(std::os::fd::RawFd, i16)>,
    ) -> Option<std::time::Instant> {
        let windows = self.editors.iter().flatten();
        descriptors.extend(windows.map(|window| (window.descriptor(), libc::POLLIN)));
        self.slots
            .iter_mut()
            .filter_map(|plugin| plugin.idle_wakes(descriptors))
            .min()
    }

    /// Serves the plugins' main-thread requests and drains their parameter events. A reported
    /// metadata change refreshes the processing thread's copy (see [`Pipeline::parameters`]).
    fn collect_parameter_events(&mut self) {
        let calls = self.calls.clone();
        for (slot, plugin) in self.slots.iter_mut().enumerate() {
            #[cfg(target_os = "linux")]
            let is_its_own = !plugin.idles_for_others();
            #[cfg(not(target_os = "linux"))]
            let is_its_own = true;
            {
                let _call = is_its_own.then(|| calls.enter(Caller::Main, slot));
                plugin.idle();
            }
            let _call = calls.enter(Caller::Main, slot);
            let batch = plugin.take_parameter_events();
            // A flood of values sets `resync_required` for the application, which reads the
            // values again; the cached metadata stays unless it changed, which the queues keep.
            if batch
                .events
                .contains(&plughost_core::ParameterEvent::MetadataChanged)
            {
                let parameters = parameter_infos(plugin.as_mut());
                self.processing
                    .request(Command::Parameters(slot, parameters));
            }
            self.parameter_events[slot].append(batch);
        }
    }

    fn invalidate_parameters(&self, slot: usize) {
        // The resynchronization below replaces whatever was pending.
        let _ = self.parameter_events[slot].take();
        use plughost_core::ParameterEvent;
        let mut events = vec![
            ParameterEvent::MetadataChanged,
            ParameterEvent::ValuesChanged,
            ParameterEvent::RemoteControlsChanged,
        ];
        if self.references[slot].id().format() == plughost_core::PluginFormat::Clap {
            events.push(ParameterEvent::VoiceInfoChanged);
        } else if self.references[slot].id().format() == plughost_core::PluginFormat::Vst3 {
            events.push(ParameterEvent::ArticulationsChanged);
        }
        self.parameter_events[slot]
            .append(plughost_core::ParameterEventBatch::new(events, true, 0));
    }

    fn with_slot(
        &mut self,
        slot: usize,
        call: impl FnOnce(&mut dyn HostedPlugin) -> Result<Response, Error>,
    ) -> Response {
        call(self.slots[slot].as_mut()).unwrap_or_else(|error| rejected_or_failed(slot, &error))
    }

    /// From now on, raises the helper's windows over other applications' each tick, so the
    /// windows plugins open later come along, and no other application's window covers them.
    fn keep_editors_in_front(&mut self) -> Response {
        if self.remote.is_some() {
            return Response::failed(
                None,
                FailureKind::Unsupported,
                "a helper in remote mode places its windows itself; keeping them in front is for local editors",
            );
        }
        if cfg!(not(target_os = "macos")) {
            unreachable!("the application keeps editors in front on macOS only");
        }
        self.editors_in_front = true;
        Response::Done
    }

    fn open_editor(&mut self, slot: usize, activate: bool) -> Response {
        if self.remote.is_some() {
            return Response::failed(Some(slot), FailureKind::Unsupported, LOCAL_EDITOR_IN_REMOTE);
        }
        let (plugin, editor) = (&mut self.slots[slot], &mut self.editors[slot]);
        if let Some(window) = editor {
            window.show(plugin.as_mut(), activate);
            return Response::Done;
        }
        match EditorWindow::open(plugin.as_mut(), activate) {
            Ok(window) => {
                *editor = Some(window);
                Response::Done
            }
            Err(failure) => Response::Failed {
                slot: Some(slot),
                failure,
            },
        }
    }

    /// Receives the activity mapping first: its transfer must be consumed even when the request
    /// is rejected. Invalid input leaves the current chain loaded.
    fn load(&mut self, plugins: &[PluginRef], host: &HostIdentity, activity: u64) -> Response {
        self.remove_realtime();
        // SAFETY: the application transferred its activity mapping once, for this request.
        match unsafe { self.transfer.receive_activity(activity) } {
            Ok(activity) => {
                self.calls = Calls::new(activity);
                self.processing.request(Command::Calls(self.calls.clone()));
            }
            Err(error) => {
                return Response::failed(None, FailureKind::Protocol, error.to_string());
            }
        }
        if plugins.is_empty() {
            return Response::Rejected {
                slot: None,
                error: InputError::EmptyChain,
            };
        }
        self.close_editors();
        // Retire the processors before the instances they process are dropped.
        drop(self.processing.request(Command::Load(Box::new(Pipeline {
            calls: self.calls.clone(),
            ..Pipeline::default()
        }))));
        self.audio_config = None;
        self.audio_slots.clear();
        self.routes.clear();
        self.timing = None;
        self.unpublished_timings.clear();
        self.dry_paths.clear();
        self.dry_lines.clear();
        self.host_bypass.clear();
        self.parameter_events.clear();
        #[cfg(target_os = "macos")]
        crate::remote::panel::give_up(None);
        self.slots.clear();
        self.references.clear();
        self.slot_contexts.clear();
        self.retired_diagnostics = Default::default();
        let calls = self.calls.clone();
        let mut infos = Vec::new();
        for (slot, plugin) in plugins.iter().enumerate() {
            let _call = calls.enter(Caller::Main, slot);
            let loaded = match self.load_slot(slot, plugin, host) {
                Ok(loaded) => loaded,
                Err(error) => {
                    self.slots.clear();
                    return failed(slot, &error);
                }
            };
            infos.push(loaded.info().clone());
            self.slots.push(loaded);
            self.progress();
        }
        self.parameter_events = self.slots.iter().map(|_| Default::default()).collect();
        self.host_bypass = vec![false; self.slots.len()];
        self.references = plugins.to_vec();
        self.slot_contexts = vec![Default::default(); plugins.len()];
        self.identity = host.clone();
        self.editors = self.slots.iter().map(|_| None).collect();
        self.processing.request(Command::Processors(
            self.slots.iter().map(|plugin| plugin.processor()).collect(),
        ));
        Response::Loaded(infos)
    }

    /// Tells the application one slot of the request is done, renewing its deadline for the next.
    /// A failed write means the application disconnected, which ends the helper anyway.
    fn progress(&self) {
        let _ = self.responder.send(&Response::Progress);
    }

    /// Reapply the slot's context before restoring a state or preparing a fresh instance.
    /// Newly inserted and explicitly replaced slots start without a path, octave or nickname.
    fn reload_slot(&self, slot: usize) -> Result<Box<dyn HostedPlugin>, Error> {
        let mut plugin = self.load_slot(slot, &self.references[slot], &self.identity)?;
        let context = &self.slot_contexts[slot];
        if let Some(path) = &context.location {
            plugin.set_project_location(path)?;
        }
        if let Some(octave) = context.middle_c {
            plugin.set_middle_c_octave(octave);
        }
        if let Some(nickname) = &context.au_nickname {
            plugin.au_set_nickname(Some(nickname))?;
        }
        Ok(plugin)
    }

    /// Loads an instance for `slot`, whose audio-thread calls run on the processing thread.
    fn load_slot(
        &self,
        slot: usize,
        plugin: &PluginRef,
        host: &HostIdentity,
    ) -> Result<Box<dyn HostedPlugin>, Error> {
        // SAFETY: plugin code runs only in this helper process, so whatever it does stays in it.
        let mut loaded = unsafe { plughost_formats::load(plugin, host) }?;
        loaded.set_audio_thread(AudioThread::new(&self.processing, slot));
        if self.mpe {
            loaded.processor().set_mpe(true);
        }
        if self.track.is_some() {
            loaded.set_track_info(self.track.as_ref());
        }
        if let Some(quality) = self.render_quality {
            loaded.set_render_quality(quality);
        }
        #[cfg(target_os = "macos")]
        if crate::remote::rebind::take_unbound() {
            crate::record_failure(
                &self.diagnostics,
                Some(slot),
                &Failure::new(
                    FailureKind::Host,
                    "a library the plugin loaded keeps calling the machine's cursor functions: its cursor warps and hiding reach the machine's cursor",
                ),
            );
        }
        Ok(loaded)
    }

    /// Restores a project state into a slot's newly loaded, unprepared plugin.
    fn load_state(&mut self, slot: usize, state: &PluginState) -> Response {
        let plugin = &mut self.slots[slot];
        if !state::same_class(plugin.info(), state) {
            return state::mismatch(slot);
        }
        match plugin.restore_state(state, StatePurpose::Project) {
            Ok(()) => Response::Done,
            Err(error) => failed(slot, &error),
        }
    }

    /// Resets every slot with the plugin's native reset; open editors stay open.
    fn reset(&mut self) -> Response {
        let calls = self.calls.clone();
        for slot in 0..self.slots.len() {
            let _call = calls.enter(Caller::Main, slot);
            let plugin = &mut self.slots[slot];
            if let Err(error) = plugin.reset() {
                return self.failed_reset(slot, &error);
            }
            let parameters = parameter_infos(plugin.as_mut());
            let requests = staged_requests(plugin.as_mut());
            self.processing
                .request(Command::Parameters(slot, parameters));
            self.invalidate_parameters(slot);
            self.parameter_events[slot].append(requests);
        }
        let Some(config) = &self.audio_config else {
            // Native reset ended every note the chain forwarded.
            self.processing.request(Command::Reset(None));
            return Response::Done;
        };
        // A VST3 or Audio Unit reset applies a latency the plugin announced. A CLAP plugin's
        // latency changes only as it activates, so its reset leaves a restart it asked for.
        let timings = match audio_timing::chain_timings(&self.slots, &calls) {
            Ok(timings) => timings,
            Err((slot, error)) => return self.failed_reset(slot, &error),
        };
        // Native reset discarded DSP history, so the previous alignment is unusable.
        let planned = AudioTiming::new(config, &timings).and_then(|plan| {
            let alignment = audio_timing::Alignment::new(
                config,
                plan.clone(),
                &self.dry_paths,
                &self.host_bypass,
            )?;
            Ok((plan, alignment))
        });
        let (alignment, response) = match planned {
            Ok((plan, alignment)) => {
                self.timing = Some(plan);
                self.dry_lines = alignment.dry_lines();
                (Some(Box::new(alignment)), Response::Done)
            }
            Err(failure) => {
                self.timing = None;
                (
                    None,
                    Response::Failed {
                        slot: None,
                        failure,
                    },
                )
            }
        };
        drop(self.processing.request(Command::Reset(alignment)));
        response
    }

    /// Ends a reset that failed at `slot`. The slots before it were reset natively, so the
    /// alignment history no longer matches them: the chain processes nothing until it is
    /// prepared again, as when the reset timing cannot be planned.
    fn failed_reset(&mut self, slot: usize, error: &Error) -> Response {
        self.timing = None;
        drop(self.processing.request(Command::Reset(None)));
        failed(slot, error)
    }

    fn timing(&mut self) -> Response {
        let Some(config) = &self.audio_config else {
            return Response::Timing {
                latency: 0,
                tail: Tail::Samples(0),
                latency_changed: false,
            };
        };
        let timings = match audio_timing::chain_timings(&self.slots, &self.calls) {
            Ok(timings) => timings,
            Err((slot, error)) => return failed(slot, &error),
        };
        for (slot, &timing) in timings.iter().enumerate() {
            if !self.processing.observe(slot, timing) {
                self.unpublished_timings[slot].keep(timing);
            }
        }
        // A slot that waits to be prepared again fails the blocks it would process, not this read.
        match AudioTiming::new(config, &timings) {
            Ok(plan) => Response::Timing {
                latency: plan.latency(),
                tail: plan.current_tail(&timings, &self.host_bypass),
                latency_changed: timings.iter().any(|timing| timing.latency_changed),
            },
            Err(failure) => Response::Failed {
                slot: None,
                failure,
            },
        }
    }

    fn close_editors(&mut self) {
        let calls = self.calls.clone();
        for (slot, (plugin, editor)) in self.slots.iter_mut().zip(&mut self.editors).enumerate() {
            if let Some(window) = editor.take() {
                let _call = calls.enter(Caller::Main, slot);
                window.close(plugin.as_mut());
            }
        }
    }

    /// Closes the open editors and keeps their windows, by slot, for [`Self::reattach_editor`].
    fn detach_editors(&mut self) -> Vec<Option<EditorWindow>> {
        let calls = self.calls.clone();
        let mut editors = std::mem::take(&mut self.editors);
        for (slot, (plugin, editor)) in self.slots.iter_mut().zip(&mut editors).enumerate() {
            if let Some(window) = editor {
                let _call = calls.enter(Caller::Main, slot);
                window.detach(plugin.as_mut());
            }
        }
        self.editors = self.slots.iter().map(|_| None).collect();
        editors
    }

    /// Opens the editor of the instance that replaced `slot`'s in the window its editor was
    /// detached from. A failure closes the window and is reported as a diagnostic; it does not
    /// undo the change.
    fn reattach_editor(&mut self, slot: usize, mut window: EditorWindow) {
        let calls = self.calls.clone();
        let _call = calls.enter(Caller::Main, slot);
        match window.reattach(self.slots[slot].as_mut()) {
            Ok(()) => self.editors[slot] = Some(window),
            Err(failure) => crate::record_failure(&self.diagnostics, Some(slot), &failure),
        }
    }
}

fn failed(slot: usize, error: &Error) -> Response {
    Response::Failed {
        slot: Some(slot),
        failure: error.failure(),
    }
}

/// A plugin error answering a request for `slot`: invalid input is rejected, the rest failed.
fn rejected_or_failed(slot: usize, error: &Error) -> Response {
    match error.input_error() {
        Some(error) => Response::Rejected {
            slot: Some(slot),
            error,
        },
        None => failed(slot, error),
    }
}

fn parameter_infos(plugin: &mut dyn HostedPlugin) -> crate::process::Parameters {
    crate::process::Parameters::new(
        plugin
            .parameters()
            .into_iter()
            .map(|(info, _)| info)
            .collect(),
    )
}
