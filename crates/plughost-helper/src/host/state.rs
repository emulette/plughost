//! State, presets and factory programs are applied to a fresh instance of the slot's plugin,
//! which replaces the active one only after the change, preparation and timing succeed. Native
//! loaders can change an instance before reporting failure and cannot roll back, so this staging
//! is what lets a failed change leave the active slot, its parameters and its DSP history intact.
use super::audio::{Routes, carry_bypass};
use super::*;
use crate::process::audio_timing::DelayReplacement;
use crate::process::events::EventLines;
use crate::process::{Replace, Retime};
use plughost_core::{AudioBusInfo, PluginId, PluginInfo, PluginState, SampleFormat};

/// Presets may omit project-only settings. A program change also needs an active processor
/// to flush its native program parameter.
enum Load {
    State,
    Preset,
    Program,
}

impl Host {
    pub(super) fn au_restore_legacy_state(&mut self, slot: usize, bytes: &[u8]) -> Response {
        self.replace_candidate(slot, Load::State, |candidate| {
            candidate.au_restore_legacy_state(bytes)
        })
    }

    pub(super) fn import_preset(
        &mut self,
        slot: usize,
        bytes: &[u8],
        path: Option<&str>,
    ) -> Response {
        let info = self.slots[slot].info();
        let preset = match plughost_formats::preset::decode(info.id.format(), bytes) {
            Ok(preset) => preset,
            Err(error) => return rejected_or_failed(slot, &error),
        };
        if PluginId::new(info.id.format(), preset.info.class_id) != info.id {
            return mismatch(slot);
        }
        // The identity is the loaded plugin's: a preset holds none but its class ID.
        let state = PluginState::new(info, preset.component, preset.controller);
        self.replace_candidate(slot, Load::Preset, |candidate| match path {
            Some(path) => candidate.restore_file_preset(&state, path),
            None => candidate.restore_state(&state, StatePurpose::Preset),
        })
    }

    pub(super) fn restore_state(
        &mut self,
        slot: usize,
        state: &PluginState,
        purpose: plughost_core::StatePurpose,
    ) -> Response {
        if !same_class(self.slots[slot].info(), state) {
            return mismatch(slot);
        }
        let load = match purpose {
            StatePurpose::Preset => Load::Preset,
            _ => Load::State,
        };
        self.replace_candidate(slot, load, |candidate| {
            candidate.restore_state(state, purpose)
        })
    }

    pub(super) fn select_factory_preset(
        &mut self,
        slot: usize,
        preset: &plughost_core::FactoryPresetId,
    ) -> Response {
        self.replace_candidate(slot, Load::Program, |candidate| {
            candidate.select_factory_preset(preset)
        })
    }

    /// Selects a user preset on a fresh instance. A slot of another format than Audio Unit is
    /// refused before one is loaded for it, since only an Audio Unit keeps user presets.
    pub(super) fn select_user_preset(&mut self, slot: usize, number: i64) -> Response {
        if self.slots[slot].info().id.format() != plughost_core::PluginFormat::AudioUnit {
            return Response::failed(
                Some(slot),
                FailureKind::Unsupported,
                "only an Audio Unit keeps user presets of its own",
            );
        }
        self.replace_candidate(slot, Load::Program, |candidate| {
            candidate.select_user_preset(number)
        })
    }

    /// Reads a program's data on a fresh instance restored from the active one's project state:
    /// VST3 gives it only of an instance that is not prepared, and the active one may be
    /// processing. A plugin that keeps no state gives its programs' own data.
    pub(super) fn program_data(
        &mut self,
        slot: usize,
        program: &plughost_core::FactoryPresetId,
    ) -> Response {
        if let Some(refused) = self.refuse_program(slot, program) {
            return refused;
        }
        let state = match self.slots[slot].save_state(plughost_core::StatePurpose::Project) {
            Ok(state) => Some(state),
            Err(error) if error.failure().kind == FailureKind::Unsupported => None,
            Err(error) => return failed(slot, &error),
        };
        let mut candidate = match self.reload_slot(slot) {
            Ok(candidate) => candidate,
            Err(error) => return failed(slot, &error),
        };
        let data = state
            .as_ref()
            .map_or(Ok(()), |state| {
                candidate.restore_state(state, plughost_core::StatePurpose::Project)
            })
            .and_then(|()| candidate.program_data(program));
        self.retain_diagnostics(slot, candidate.as_ref());
        match data {
            Ok(data) => Response::ProgramData(data),
            Err(error) => failed(slot, &error),
        }
    }

    /// Replaces a program's data on a fresh instance restored from the active one's project
    /// state, which replaces the active one as a restored state does. An active instance that
    /// cannot save its state stays, rather than lose its settings to a fresh one.
    pub(super) fn set_program_data(
        &mut self,
        slot: usize,
        program: &plughost_core::FactoryPresetId,
        data: &[u8],
    ) -> Response {
        if let Some(refused) = self.refuse_program(slot, program) {
            return refused;
        }
        let state = match self.slots[slot].save_state(plughost_core::StatePurpose::Project) {
            Ok(state) => state,
            Err(error) => return failed(slot, &error),
        };
        self.replace_candidate(slot, Load::State, |candidate| {
            candidate.restore_state(&state, plughost_core::StatePurpose::Project)?;
            candidate.set_program_data(program, data)
        })
    }

    /// Refuses, before a fresh instance is loaded for it, a program that has no data: any of a
    /// plugin of another format than VST3, or one the active instance does not list, as a program
    /// of another format is not.
    fn refuse_program(
        &mut self,
        slot: usize,
        program: &plughost_core::FactoryPresetId,
    ) -> Option<Response> {
        if self.slots[slot].info().id.format() != plughost_core::PluginFormat::Vst3 {
            return Some(Response::failed(
                Some(slot),
                FailureKind::Unsupported,
                "only a VST3 plugin's factory programs have data a host can take or give",
            ));
        }
        match self.slots[slot].factory_presets() {
            Ok(presets) if presets.iter().any(|preset| preset.id == *program) => None,
            Ok(_) => Some(Response::failed(
                Some(slot),
                FailureKind::InvalidInput,
                "the plugin does not list the factory program",
            )),
            Err(error) => Some(failed(slot, &error)),
        }
    }

    pub(super) fn load_discovered_preset(
        &mut self,
        slot: usize,
        location: &plughost_core::PresetLocation,
        load_key: Option<&str>,
    ) -> Response {
        self.replace_candidate(slot, Load::Preset, |candidate| {
            candidate.load_discovered_preset(location, load_key)
        })
    }

    /// Prepares the slot again on a fresh instance restored from the active one's project state,
    /// which leaves a restart request the active one made behind. An instance that cannot save
    /// its state, such as an invalidated Audio Unit, stays as it is. A CLAP plugin is deactivated
    /// and activated again instead, as CLAP asks of a restart, keeping what it learned while it
    /// processed, whether or not it can save its state. When it does not activate again, or the
    /// chain cannot take it as it activated, a fresh instance restored from the state it had
    /// replaces it; without that, the chain is left unprepared.
    pub(super) fn reprepare_slot(&mut self, slot: usize) -> Response {
        let saved = self.slots[slot].save_state(plughost_core::StatePurpose::Project);
        let clap = self.slots[slot].info().id.format() == plughost_core::PluginFormat::Clap;
        if clap && let Some(config) = self.audio_slots.get(slot).cloned() {
            let state = match saved {
                Ok(state) => Some(state),
                Err(error) if error.failure().kind == FailureKind::Unsupported => None,
                Err(error) => return failed(slot, &error),
            };
            let calls = self.calls.clone();
            // The rest of the chain must still match its alignment for one slot to be retimed;
            // otherwise the active instance stays as it is and the chain prepared.
            let others = audio_timing::chain_timings(&self.slots, &calls)
                .map_err(|(index, error)| (index, error.failure()))
                .and_then(|timings| match &self.timing {
                    Some(timing) => timing.applied(&timings, Some(slot)),
                    None => Ok(()),
                });
            if let Err((index, failure)) = others {
                return Response::Failed {
                    slot: Some(index),
                    failure,
                };
            }
            let reactivated = {
                let _call = calls.enter(Caller::Main, slot);
                self.slots[slot].prepare_audio(&config)
            };
            let response = match reactivated {
                Ok(report) => self.install(slot, None, Some(report)),
                Err(error) => failed(slot, &error),
            };
            let Response::Failed { failure, .. } = &response else {
                return response;
            };
            // The active instance is no longer what the processing thread was given, so it
            // goes, by a fresh instance or else by leaving the chain unprepared.
            crate::record_failure(&self.diagnostics, Some(slot), failure);
            let replaced = match &state {
                Some(state) => self.replace_candidate(slot, Load::State, |candidate| {
                    candidate.restore_state(state, plughost_core::StatePurpose::Project)
                }),
                None => response,
            };
            if matches!(replaced, Response::Failed { .. }) {
                self.unprepare();
            }
            return replaced;
        }
        match saved {
            Ok(state) => self.replace_candidate(slot, Load::State, |candidate| {
                candidate.restore_state(&state, plughost_core::StatePurpose::Project)
            }),
            Err(error) => failed(slot, &error),
        }
    }

    /// Seed preset changes with the project before activation, so even a program selected
    /// after activation sees the project's settings. Keep the live instance on any failure.
    fn replace_candidate(
        &mut self,
        slot: usize,
        load: Load,
        change: impl FnOnce(&mut dyn HostedPlugin) -> Result<(), Error>,
    ) -> Response {
        let project = match load {
            Load::State => None,
            Load::Program | Load::Preset => {
                match self.slots[slot].save_state(StatePurpose::Project) {
                    Ok(state) => Some(state),
                    Err(error) if error.failure().kind == FailureKind::Unsupported => None,
                    Err(error) => return failed(slot, &error),
                }
            }
        };
        let mut candidate = match self.reload_slot(slot) {
            Ok(candidate) => candidate,
            Err(error) => return failed(slot, &error),
        };
        // Bypass belongs to the slot, as when the change is applied in place: the fresh instance
        // takes the active one's before the change, which overrides it only by setting it, as a
        // VST3 or CLAP state that holds a bypass parameter does.
        let bypass = match self.slots[slot].bypass() {
            Ok(bypass) => bypass.enabled,
            Err(error) => return failed(slot, &error),
        };
        if let Some(Err(error)) = bypass.map(|enabled| carry_bypass(candidate.as_mut(), enabled)) {
            return self.reject_candidate(slot, Some(candidate.as_ref()), slot, error.failure());
        }
        super::audio::carry_mpe(self.slots[slot].as_ref(), candidate.as_ref());
        let audio_config = self.audio_slots.get(slot).cloned();
        let prepare = |candidate: &mut dyn HostedPlugin| match &audio_config {
            Some(config) => candidate.prepare_audio(config).map(Some),
            None => Ok(None),
        };
        let apply = |candidate: &mut dyn HostedPlugin| {
            if let Some(project) = &project {
                candidate.restore_state(project, StatePurpose::Project)?;
            }
            if matches!(load, Load::Program) {
                let report = prepare(candidate)?;
                change(candidate)?;
                // VST3 and AU keep the latency they were prepared with until reset. Align
                // the staged instance before publishing its first block to the chain.
                if report.is_some() && candidate.timing()?.latency_changed {
                    candidate.reset()?;
                }
                Ok(report)
            } else {
                change(candidate)?;
                prepare(candidate)
            }
        };
        let report = match apply(candidate.as_mut()) {
            Ok(report) => report,
            Err(error) => {
                return self.reject_candidate(
                    slot,
                    Some(candidate.as_ref()),
                    slot,
                    error.failure(),
                );
            }
        };
        self.install(slot, Some(candidate), report)
    }

    /// Puts `candidate`, prepared as `report` tells when the chain is prepared, in place of the
    /// slot's active instance, or with `None` keeps the active instance, which was just prepared
    /// again. The processing thread takes its processor and timing, and the chain is retimed.
    fn install(
        &mut self,
        slot: usize,
        mut candidate: Option<Box<dyn HostedPlugin>>,
        report: Option<Vec<AudioBusInfo>>,
    ) -> Response {
        let routing = self.audio_config.clone();
        let active = self.timing.clone();
        // The processing thread keeps routing by the native buses and ports the active instance
        // was prepared with.
        if let Some(buses) = report {
            let routes = match next(&mut self.slots, &mut candidate, slot).event_ports() {
                Ok(ports) => Routes::new(&buses, &ports),
                Err(error) => {
                    return self.reject_candidate(
                        slot,
                        candidate.as_deref(),
                        slot,
                        error.failure(),
                    );
                }
            };
            if self.routes.get(slot) != Some(&routes) {
                let failure = Failure::new(
                    FailureKind::Configuration,
                    "the change gives the plugin other audio buses or event ports than the prepared chain routes; prepare the chain again to use them",
                );
                return self.reject_candidate(slot, candidate.as_deref(), slot, failure);
            }
        }
        let processor = next(&mut self.slots, &mut candidate, slot).processor();
        let mut retimed = None;
        if let Some(routing) = &routing {
            let current = match next(&mut self.slots, &mut candidate, slot).timing() {
                Ok(current) => current,
                Err(error) => {
                    return self.reject_candidate(
                        slot,
                        candidate.as_deref(),
                        slot,
                        error.failure(),
                    );
                }
            };
            // The replaced slot's own timing is the one just read: an active instance that failed
            // to activate again has none.
            let calls = self.calls.clone();
            let mut timings = Vec::with_capacity(self.slots.len());
            for (index, plugin) in self.slots.iter().enumerate() {
                if index == slot {
                    timings.push(current);
                    continue;
                }
                let _call = calls.enter(Caller::Main, index);
                match plugin.timing() {
                    Ok(timing) => timings.push(timing),
                    Err(error) => {
                        return self.reject_candidate(
                            slot,
                            candidate.as_deref(),
                            index,
                            error.failure(),
                        );
                    }
                }
            }
            // The rest of the active chain must still match its alignment before one slot is
            // retimed; the replaced instance, a restart request included, goes. A failure names
            // the slot that does not match, or the one being replaced.
            let checked = match &active {
                Some(active) => active.applied(&timings, Some(slot)).map(|()| active),
                None => Err((
                    slot,
                    Failure::new(
                        FailureKind::NotPrepared,
                        plughost_core::messages::CHAIN_NOT_PREPARED,
                    ),
                )),
            };
            timings[slot] = current;
            let replacements = checked.and_then(|active| {
                let (plan, tail) = AudioTiming::plan(routing, &timings, &self.host_bypass)
                    .map_err(|(failed, failure)| (failed.unwrap_or(slot), failure))?;
                let (dry, bypassed, lines) = (&self.dry_paths, &self.host_bypass, &self.dry_lines);
                let (delays32, delays64) = match routing.sample_format {
                    SampleFormat::F32 => (
                        Some(
                            DelayReplacement::new(
                                routing, active, slot, &plan, dry, bypassed, lines,
                            )
                            .map_err(|failure| (slot, failure))?,
                        ),
                        None,
                    ),
                    SampleFormat::F64 => (
                        None,
                        Some(
                            DelayReplacement::new(
                                routing, active, slot, &plan, dry, bypassed, lines,
                            )
                            .map_err(|failure| (slot, failure))?,
                        ),
                    ),
                    _ => return Err((slot, crate::errors::sample_format())),
                };
                let events = EventLines::new(routing, &plan, dry);
                Ok((delays32, delays64, plan, tail, events))
            });
            match replacements {
                Ok(replacements) => retimed = Some((replacements, current)),
                Err((failed, failure)) => {
                    return self.reject_candidate(slot, candidate.as_deref(), failed, failure);
                }
            }
        }
        let parameters = parameter_infos(next(&mut self.slots, &mut candidate, slot));
        // Initialization and staging callbacks may describe intermediate values. Replacement
        // publishes one resynchronization boundary after the final candidate has been installed.
        let requests = staged_requests(next(&mut self.slots, &mut candidate, slot));
        let mut timing = None;
        let retime = retimed.map(|((delays32, delays64, plan, tail, events), current)| {
            timing = Some((plan.latency(), tail));
            self.timing = Some(plan.clone());
            let line = match (&delays32, &delays64) {
                (Some(delays), _) => delays.dry_line(),
                (_, Some(delays)) => delays.dry_line(),
                (None, None) => None,
            };
            if let Some(line) = line {
                self.dry_lines[slot] = line;
            }
            Retime {
                parameters,
                timing: current,
                delays32,
                delays64,
                plan,
                events,
            }
        });
        // All fallible native state/setup/timing work has completed. Editor failure after a
        // successful replacement is diagnosed separately and does not undo the restored state.
        let editor = match candidate.is_some() {
            true => self.editors[slot].take().map(|mut window| {
                window.detach(self.slots[slot].as_mut());
                window
            }),
            false => None,
        };
        let replaced = self.processing.request(Command::Replace(Box::new(Replace {
            slot,
            processor,
            retime,
        })));
        let old = candidate.map(|candidate| std::mem::replace(&mut self.slots[slot], candidate));
        // A timing kept from the old activation is not the new one's, which the worker now reads.
        if let Some(unpublished) = self.unpublished_timings.get_mut(slot) {
            *unpublished = Default::default();
        }
        // Retire the old processor handle and delay lines before the old instance is dropped.
        drop(replaced);
        if let Some(old) = &old {
            self.retain_diagnostics(slot, old.as_ref());
        }
        self.invalidate_parameters(slot);
        self.parameter_events[slot].append(requests);
        if let Some(old) = old {
            #[cfg(target_os = "macos")]
            crate::remote::panel::give_up(Some(slot));
            drop(old);
        }
        if let Some(window) = editor {
            self.reattach_editor(slot, window);
        }
        Response::StateRestored { timing }
    }

    /// Fails a replacement of `slot` at `failed_slot`, keeping what the candidate, if any,
    /// logged before it is dropped.
    fn reject_candidate(
        &mut self,
        slot: usize,
        candidate: Option<&dyn HostedPlugin>,
        failed_slot: usize,
        failure: Failure,
    ) -> Response {
        if let Some(candidate) = candidate {
            self.retain_diagnostics(slot, candidate);
        }
        Response::Failed {
            slot: Some(failed_slot),
            failure,
        }
    }

    pub(super) fn retain_diagnostics(&mut self, slot: usize, plugin: &dyn HostedPlugin) {
        let mut batch = plugin.take_diagnostics();
        for record in &mut batch.records {
            record.slot = Some(slot);
        }
        self.retired_diagnostics.append(batch);
    }
}

/// The instance [`Host::install`] puts in the slot: the candidate, or else the active one.
fn next<'a>(
    slots: &'a mut [Box<dyn HostedPlugin>],
    candidate: &'a mut Option<Box<dyn HostedPlugin>>,
    slot: usize,
) -> &'a mut dyn HostedPlugin {
    match candidate {
        Some(candidate) => candidate.as_mut(),
        None => slots[slot].as_mut(),
    }
}

/// Whether `state` was saved by the plugin class `info` describes.
pub(super) fn same_class(info: &PluginInfo, state: &PluginState) -> bool {
    &info.id == state.id()
}

pub(super) fn mismatch(slot: usize) -> Response {
    Response::failed(
        Some(slot),
        FailureKind::StateMismatch,
        plughost_core::messages::STATE_MISMATCH,
    )
}
