//! Bus preparation. Preparing an already prepared chain stages every slot on a fresh instance
//! restored from the active one and commits only when every slot succeeds, so a failure leaves
//! the prepared chain and its pending audio intact. Initial setup has no old DSP to retain. A
//! CLAP slot, which CLAP restarts by activating the same instance again, and a slot whose plugin
//! cannot save its state are prepared again in place instead; once one is, a failure prepares
//! them again as they were, with their state but not their pending audio, and leaves the chain
//! unprepared when that does not bring them back. A CLAP slot that does not activate again is
//! replaced by a fresh instance restored from the state it had.
use super::*;
use crate::process;
use plughost_core::AudioBusInfo;
use plughost_core::AudioDirection;
use plughost_core::ipc::shared::Descriptor;
use plughost_formats::BlockProcessor;

/// The state and bypass a slot prepared again in place had, which a fresh instance takes should
/// the slot not prepare, and the slot takes back should the chain not prepare.
#[derive(Clone)]
pub(super) struct Fallback {
    state: plughost_core::PluginState,
    bypass: Option<bool>,
}

/// What the processing thread routes a slot by: the active audio buses with their native
/// positions and layouts, and the native positions of the event ports. What else an instance
/// reports, such as names, inactive buses or the kinds of events a port takes, routes nothing.
#[derive(PartialEq)]
pub(super) struct Routes {
    buses: Vec<(AudioDirection, u64, u32, Option<plughost_core::Layout>, u32)>,
    ports: Vec<(AudioDirection, u64, u32)>,
}

impl Routes {
    pub(super) fn new(buses: &[AudioBusInfo], ports: &[plughost_core::EventPortInfo]) -> Self {
        Self {
            buses: buses
                .iter()
                .filter(|bus| bus.active == Some(true))
                .map(|bus| (bus.direction, bus.id, bus.index, bus.layout, bus.channels))
                .collect(),
            ports: ports
                .iter()
                .map(|port| (port.direction, port.id, port.index))
                .collect(),
        }
    }
}

impl Host {
    pub(super) fn prepare_audio(
        &mut self,
        config: RoutedChainConfig,
        memory: Descriptor,
        handle: u64,
    ) -> Response {
        let transport = match process::shared::Transport::receive(&self.transfer, memory, handle) {
            Ok(transport) => transport,
            Err(error) => {
                return Response::failed(None, FailureKind::Configuration, error.to_string());
            }
        };
        if let Err(error) = config.validate(self.slots.len()) {
            return Response::Rejected { slot: None, error };
        }
        if memory.config.event_slots != config.event_output_slots.len() {
            return Response::failed(
                None,
                FailureKind::Configuration,
                "the shared audio slots do not hold one output event region per event output slot",
            );
        }
        self.configure(config, transport)
    }

    fn configure(
        &mut self,
        config: RoutedChainConfig,
        transport: process::shared::Transport,
    ) -> Response {
        let staged = self.audio_config.is_some();
        // `None` prepares the active instance in place: every slot of an unprepared chain, and
        // a slot of a prepared chain whose plugin cannot save the state a fresh instance needs.
        let mut candidates: Vec<Option<Box<dyn HostedPlugin>>> = Vec::new();
        let mut reports = Vec::new();
        let mut fallbacks = Vec::new();
        if staged {
            if let Some(response) =
                self.stage(&config, &mut candidates, &mut reports, &mut fallbacks)
            {
                self.discard(candidates);
                return response;
            }
        } else {
            candidates.resize_with(self.slots.len(), || None);
            reports.resize(self.slots.len(), None);
        }
        // Fresh instances are all staged before any active one is changed. From then on a
        // failure prepares the slots changed in place again as they were, and leaves the chain
        // unprepared when they do not come back as the prepared chain has them.
        let in_place: Vec<(usize, Option<Fallback>)> = match staged {
            true => (0..candidates.len())
                .filter(|&slot| candidates[slot].is_none())
                .map(|slot| (slot, fallbacks[slot].clone()))
                .collect(),
            false => Vec::new(),
        };
        let response = self.prepare_slots(config, transport, &mut candidates, reports, fallbacks);
        if !matches!(response, Response::AudioPrepared { .. }) {
            self.discard(candidates);
            if !in_place.is_empty() && !self.restore_in_place(&in_place) {
                self.unprepare();
            }
        }
        response
    }

    /// Prepares `slots` again in place with the configuration the prepared chain gave them and
    /// the state and native bypass they had, as a plugin may change its values in an activation
    /// that fails, and returns whether each came back with the buses, event ports and latency the
    /// chain routes and aligns it by. The other slots stay as they were, a restart request
    /// included.
    fn restore_in_place(&mut self, slots: &[(usize, Option<Fallback>)]) -> bool {
        let calls = self.calls.clone();
        for (slot, fallback) in slots {
            let slot = *slot;
            let Some(config) = self.audio_slots.get(slot).cloned() else {
                return false;
            };
            let _call = calls.enter(Caller::Main, slot);
            let plugin = self.slots[slot].as_mut();
            let routes = plugin
                .prepare_audio(&config)
                .and_then(|buses| Ok(Routes::new(&buses, &plugin.event_ports()?)));
            if routes.ok().as_ref() != self.routes.get(slot) {
                return false;
            }
            if let Some(fallback) = fallback {
                let restored = plugin
                    .restore_state(&fallback.state, plughost_core::StatePurpose::Project)
                    .and_then(|()| match fallback.bypass {
                        Some(enabled) => carry_bypass(plugin, enabled),
                        None => Ok(()),
                    });
                if restored.is_err() {
                    return false;
                }
            }
            let planned = plugin.timing().is_ok_and(|current| {
                self.timing
                    .as_ref()
                    .is_some_and(|timing| timing.matches(slot, &current))
            });
            self.invalidate_parameters(slot);
            self.progress();
            if !planned {
                return false;
            }
        }
        true
    }

    /// Stages a fresh instance of each slot, restored from and prepared like the active one, and
    /// returns the failure that stopped it. A CLAP slot is prepared again in place, as CLAP asks
    /// of a restart, with its state in `fallbacks` for a fresh instance should it not activate.
    fn stage(
        &mut self,
        config: &RoutedChainConfig,
        candidates: &mut Vec<Option<Box<dyn HostedPlugin>>>,
        reports: &mut Vec<Option<Vec<AudioBusInfo>>>,
        fallbacks: &mut Vec<Option<Fallback>>,
    ) -> Option<Response> {
        let calls = self.calls.clone();
        for slot in 0..self.slots.len() {
            let _call = calls.enter(Caller::Main, slot);
            let bypass = match self.slots[slot].bypass() {
                Ok(bypass) => bypass.enabled,
                Err(error) => return Some(failed(slot, &error)),
            };
            let state = match self.slots[slot].save_state(plughost_core::StatePurpose::Project) {
                Ok(state) => Some(state),
                Err(error) if error.failure().kind == FailureKind::Unsupported => None,
                Err(error) => return Some(failed(slot, &error)),
            };
            let in_place = self.slots[slot].info().id.format() == plughost_core::PluginFormat::Clap;
            let state = match state {
                Some(state) if !in_place => state,
                state => {
                    candidates.push(None);
                    reports.push(None);
                    fallbacks.push(state.map(|state| Fallback { state, bypass }));
                    continue;
                }
            };
            fallbacks.push(None);
            match self.fresh(config, slot, &Fallback { state, bypass }) {
                Ok((candidate, report)) => {
                    reports.push(Some(report));
                    candidates.push(Some(candidate));
                    self.progress();
                }
                Err(error) => return Some(failed(slot, &error)),
            }
        }
        None
    }

    /// A fresh instance of `slot` restored from `fallback`, prepared for `config`, with the
    /// active instance's bypass and MPE zones.
    fn fresh(
        &mut self,
        config: &RoutedChainConfig,
        slot: usize,
        fallback: &Fallback,
    ) -> Result<(Box<dyn HostedPlugin>, Vec<AudioBusInfo>), Error> {
        let mut candidate = self.reload_slot(slot)?;
        let result = candidate
            .restore_state(&fallback.state, plughost_core::StatePurpose::Project)
            .and_then(|()| {
                let report = prepare(config, slot, candidate.as_mut())?;
                if let Some(enabled) = fallback.bypass {
                    carry_bypass(candidate.as_mut(), enabled)?;
                }
                carry_mpe(self.slots[slot].as_ref(), candidate.as_ref());
                Ok(report)
            });
        match result {
            Ok(report) => Ok((candidate, report)),
            Err(error) => {
                self.retain_diagnostics(slot, candidate.as_ref());
                Err(error)
            }
        }
    }

    /// Drops staged instances that were not committed, keeping what they logged and naming
    /// their slot should one fail on the way out.
    fn discard(&mut self, candidates: Vec<Option<Box<dyn HostedPlugin>>>) {
        let calls = self.calls.clone();
        for (slot, candidate) in candidates.into_iter().enumerate() {
            if let Some(candidate) = candidate {
                let _call = calls.enter(Caller::Main, slot);
                self.retain_diagnostics(slot, candidate.as_ref());
                drop(candidate);
            }
        }
    }

    fn prepare_slots(
        &mut self,
        mut config: RoutedChainConfig,
        transport: process::shared::Transport,
        candidates: &mut Vec<Option<Box<dyn HostedPlugin>>>,
        mut reports: Vec<Option<Vec<AudioBusInfo>>>,
        mut fallbacks: Vec<Option<Fallback>>,
    ) -> Response {
        let generation = transport.descriptor().generation;
        let staged = self.audio_config.is_some();
        let calls = self.calls.clone();
        for slot in 0..reports.len() {
            if reports[slot].is_some() {
                continue;
            }
            let _call = calls.enter(Caller::Main, slot);
            let prepared = prepare(&config, slot, self.slots[slot].as_mut());
            match (prepared, fallbacks.get_mut(slot).and_then(Option::take)) {
                (Ok(prepared), _) => reports[slot] = Some(prepared),
                (Err(error), Some(fallback)) => {
                    // Why the slot goes on as a fresh instance.
                    crate::record_failure(&self.diagnostics, Some(slot), &error.failure());
                    match self.fresh(&config, slot, &fallback) {
                        Ok((candidate, report)) => {
                            candidates[slot] = Some(candidate);
                            reports[slot] = Some(report);
                        }
                        Err(error) => return failed(slot, &error),
                    }
                }
                (Err(error), None) => return failed(slot, &error),
            }
            // A slot prepared in place in a staged preparation renews the deadline, as a staged
            // one does. A failed write means the application disconnected.
            if staged {
                let _ = self.responder.send(&Response::Progress);
            }
        }
        let mut next: Vec<&mut (dyn HostedPlugin + 'static)> = candidates
            .iter_mut()
            .zip(&mut self.slots)
            .map(|(candidate, active)| match candidate {
                Some(candidate) => candidate.as_mut(),
                None => active.as_mut(),
            })
            .collect();
        // Every slot has its report now.
        let reports: Vec<Vec<AudioBusInfo>> = reports.into_iter().flatten().collect();
        for (slot, report) in reports.iter().enumerate() {
            // Flattening uses native indices, not caller vector order or numeric bus IDs.
            let request = &mut config.slots[slot];
            let inputs = request.inputs.iter().map(|r| r.bus).collect();
            for (direction, requested) in [
                (AudioDirection::Input, inputs),
                (AudioDirection::Output, request.outputs.clone()),
            ] {
                let negotiated = requested.iter().filter(|bus| bus.active).all(|bus| {
                    report.iter().any(|info| {
                        info.direction == direction
                            && info.id == bus.id
                            && info.active == Some(true)
                            && info.layout == Some(bus.layout)
                            && info.channels as usize == bus.layout.channels()
                    })
                }) && !report.iter().any(|info| {
                    info.direction == direction
                        && info.active == Some(true)
                        && !requested.iter().any(|bus| bus.active && bus.id == info.id)
                });
                if !negotiated {
                    return Response::failed(
                        Some(slot),
                        FailureKind::Configuration,
                        "native bus activation or layout does not match the requested configuration",
                    );
                }
            }
            request.inputs.sort_by_key(|route| {
                report
                    .iter()
                    .find(|info| info.direction == AudioDirection::Input && info.id == route.bus.id)
                    .map(|info| info.index)
            });
            request.outputs.sort_by_key(|bus| {
                report
                    .iter()
                    .find(|info| info.direction == AudioDirection::Output && info.id == bus.id)
                    .map(|info| info.index)
            });
        }
        let dry = match super::bypass::plan_dry(&config, &reports, &self.host_bypass) {
            Ok(dry) => dry,
            Err(response) => return *response,
        };
        let processors: Option<Vec<Box<dyn BlockProcessor>>> =
            staged.then(|| next.iter().map(|plugin| plugin.processor()).collect());
        let timings = match audio_timing::chain_timings(&next, &calls) {
            Ok(timings) => timings,
            Err((slot, error)) => return failed(slot, &error),
        };
        let mut parameters = Vec::new();
        let mut event_ports = Vec::new();
        for (slot, plugin) in next.iter_mut().enumerate() {
            let _call = calls.enter(Caller::Main, slot);
            parameters.push(parameter_infos(&mut **plugin));
            match plugin.event_ports() {
                Ok(ports) => event_ports.push(ports),
                Err(error) => return failed(slot, &error),
            }
        }
        let events = match process::events::EventPlan::new(&config, &event_ports) {
            Ok(plan) => {
                let buffers = plan.buffers();
                (plan, buffers)
            }
            Err(message) => {
                return Response::failed(None, FailureKind::Configuration, message);
            }
        };
        let (plan, tail) = match AudioTiming::plan(&config, &timings, &self.host_bypass) {
            Ok(plan) => plan,
            Err((slot, failure)) => return Response::Failed { slot, failure },
        };
        let latency = plan.latency();
        let storage = match process::prepared::Prepared::new(&config, &timings, &dry) {
            Ok(storage) => storage,
            Err(failure) => {
                return Response::Failed {
                    slot: None,
                    failure,
                };
            }
        };
        let alignment =
            match audio_timing::Alignment::new(&config, plan.clone(), &dry, &self.host_bypass) {
                Ok(alignment) => alignment,
                Err(failure) => {
                    return Response::Failed {
                        slot: None,
                        failure,
                    };
                }
            };
        // Preparation's reports give way to the resynchronization published once it succeeds,
        // so they are taken only once nothing can fail: a failed preparation publishes none, and
        // its reports reach the application.
        let mut requests = Vec::with_capacity(next.len());
        for (slot, plugin) in next.iter_mut().enumerate() {
            let _call = calls.enter(Caller::Main, slot);
            requests.push(staged_requests(*plugin));
        }
        let editors = if staged {
            self.detach_editors()
        } else {
            Vec::new()
        };
        let mut old = Vec::new();
        for (slot, candidate) in std::mem::take(candidates).into_iter().enumerate() {
            if let Some(candidate) = candidate {
                let plugin = std::mem::replace(&mut self.slots[slot], candidate);
                self.retain_diagnostics(slot, plugin.as_ref());
                #[cfg(target_os = "macos")]
                crate::remote::panel::give_up(Some(slot));
                old.push((slot, plugin));
            }
        }
        self.audio_slots = config
            .slots
            .iter()
            .map(|slot| {
                let mut audio = AudioConfig::new(
                    config.sample_rate,
                    config.max_block_size,
                    config.sample_format,
                    slot.inputs.iter().map(|route| route.bus).collect(),
                    slot.outputs.clone(),
                )
                .with_mode(config.mode)
                .with_events(slot.events.native());
                audio.configuration = slot.configuration;
                audio.au_per_channel = slot.au_per_channel;
                audio
            })
            .collect();
        self.routes = reports
            .iter()
            .zip(&event_ports)
            .map(|(buses, ports)| Routes::new(buses, ports))
            .collect();
        // An installed ring has the previous configuration's shape.
        self.remove_realtime();
        self.audio_config = Some(config.clone());
        self.timing = Some(plan);
        self.unpublished_timings = vec![super::timing::Unpublished::default(); self.slots.len()];
        self.dry_lines = alignment.dry_lines();
        self.dry_paths = dry;
        // Retire the old processor handles, and the rest of the old state, before the old
        // instances are dropped.
        drop(
            self.processing
                .request(Command::Prepare(Box::new(process::Prepare {
                    processors,
                    prepared: Some(storage),
                    transport: Some(transport),
                    audio_config: Some(config),
                    alignment: Some(Box::new(alignment)),
                    events: Some(events),
                    parameters,
                    timings,
                    change_room: self.change_slots.room(self.slots.len()),
                    host_bypass: process::bypass::HostBypass::new(self.host_bypass.clone()),
                }))),
        );
        for (slot, plugin) in old {
            let _call = calls.enter(Caller::Main, slot);
            drop(plugin);
        }
        for (slot, requests) in requests.into_iter().enumerate() {
            self.invalidate_parameters(slot);
            self.parameter_events[slot].append(requests);
        }
        for (slot, window) in editors.into_iter().enumerate() {
            if let Some(window) = window {
                self.reattach_editor(slot, window);
            }
        }
        Response::AudioPrepared {
            generation,
            buses: reports,
            latency,
            tail,
        }
    }
}

impl Host {
    /// Forgets the prepared chain after its active instances were changed, so blocks fail as
    /// unprepared until the chain is prepared again.
    pub(super) fn unprepare(&mut self) {
        self.remove_realtime();
        self.audio_config = None;
        self.audio_slots.clear();
        self.routes.clear();
        self.timing = None;
        self.unpublished_timings.clear();
        self.dry_paths.clear();
        self.dry_lines.clear();
        drop(
            self.processing
                .request(Command::Prepare(Box::new(process::Prepare {
                    processors: None,
                    prepared: None,
                    transport: None,
                    audio_config: None,
                    alignment: None,
                    events: None,
                    parameters: Vec::new(),
                    timings: Vec::new(),
                    change_room: Default::default(),
                    host_bypass: Default::default(),
                }))),
        );
    }
}

fn prepare(
    config: &RoutedChainConfig,
    slot: usize,
    plugin: &mut dyn HostedPlugin,
) -> Result<Vec<AudioBusInfo>, Error> {
    plugin.prepare_audio(&config.slot_config(slot)?)
}

/// Gives a fresh instance the MPE zones of the instance it replaces: a controller sends its MPE
/// configuration once, not again for each instance.
pub(super) fn carry_mpe(active: &dyn HostedPlugin, candidate: &dyn HostedPlugin) {
    candidate
        .processor()
        .set_mpe_zones(&active.processor().mpe_zones());
}

/// Gives a fresh instance the native bypass `enabled`, writing it only when the instance does
/// not already have it: some plugins refuse or mishandle a bypass write, and a state or the
/// instance's defaults already hold it as often as not. The value is still carried, since an
/// Audio Unit's state holds no bypass and a factory preset resets it.
pub(super) fn carry_bypass(candidate: &mut dyn HostedPlugin, enabled: bool) -> Result<(), Error> {
    if candidate.bypass()?.enabled != Some(enabled) {
        candidate.set_bypass(enabled)?;
    }
    Ok(())
}
