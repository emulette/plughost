//! Bus configuration, typed audio transport and offline render adapters.

use super::*;
use plughost_core::render::{AutomationRamp, BlockAutomation, Process};
use plughost_core::{
    AudioBusConfig, AudioBusInfo, AudioBusRole, AudioConfiguration, AudioDirection,
    AudioInputRoute, AudioSource, AutomationEvent, BlockContext, BypassState, EventInputRoute,
    EventPortInfo, EventSource, InputError, Layout, RoutedChainConfig, Sample, SampleFormat,
    SlotAudioConfig, SlotEventConfig,
};

impl Chain {
    /// Current native bus map, including auxiliary and inactive buses. IDs are scoped to the
    /// direction and selected native configuration; `index` defines channel buffer order.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn audio_buses(&mut self, slot: usize) -> Result<Vec<AudioBusInfo>, Error> {
        match self.request(Request::AudioBuses { slot }, self.timeouts.control)? {
            Response::AudioBuses(buses) => Ok(buses),
            _ => Err(self.protocol_error()),
        }
    }

    /// Native event ports in both directions, inputs first. IDs are scoped to the direction;
    /// routes name them in [`SlotEventConfig`].
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn event_ports(&mut self, slot: usize) -> Result<Vec<EventPortInfo>, Error> {
        match self.request(Request::EventPorts { slot }, self.timeouts.control)? {
            Response::EventPorts(ports) => Ok(ports),
            _ => Err(self.protocol_error()),
        }
    }

    /// The orchestral variations the VST3 controller reports for input event port
    /// `bus` on MIDI channel `channel` (0 through 15). `None` means the bus, channel or
    /// interface is unavailable or the plugin declined to answer. Read the catalog again
    /// on [`ParameterEvent::ArticulationsChanged`](crate::ParameterEvent::ArticulationsChanged).
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a missing slot, [`Error::Operation`] when the instance
    /// cannot be queried, or a [helper failure](crate::Chain#helper-failures).
    pub fn articulations(
        &mut self,
        slot: usize,
        bus: u64,
        channel: u8,
    ) -> Result<Option<plughost_core::ArticulationCatalog>, Error> {
        let request = Request::Articulations { slot, bus, channel };
        match self.request(request, self.timeouts.control)? {
            Response::Articulations(catalog) => Ok(catalog.map(|table| *table)),
            _ => Err(self.protocol_error()),
        }
    }

    /// Enumerates selectable native configurations. An empty list does not imply that the
    /// current buses cannot be configured individually. A CLAP plugin that has configurations
    /// but cannot describe their ports (`audio-ports-config` without `audio-ports-config-info`)
    /// fails with [`crate::FailureKind::Unsupported`] instead of listing them without buses.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn audio_configurations(&mut self, slot: usize) -> Result<Vec<AudioConfiguration>, Error> {
        match self.request(Request::AudioConfigurations { slot }, self.timeouts.control)? {
            Response::AudioConfigurations(configurations) => Ok(configurations),
            _ => Err(self.protocol_error()),
        }
    }

    /// A serial chain through each slot's main buses, in f32 and
    /// [`ProcessMode::Offline`](plughost_core::ProcessMode::Offline): the chain input feeds the
    /// first slot's main input, each slot's main output feeds the next slot's main input, and
    /// `outputs` holds each slot's main output layout. `Layout::None` leaves a main bus inactive,
    /// as are all auxiliary buses. Events follow the same path: the chain's one event input reaches
    /// the first slot's first event input, each slot's first event output reaches the next slot's
    /// first event input, and the last slot's first event output is the chain's event output. A
    /// slot without such a port breaks the event path at that point. Adjust fields such as
    /// `sample_format` or `mode` before [`Chain::prepare_audio`], and choose earlier slots whose
    /// event outputs the application receives too with
    /// [`RoutedChainConfig::with_event_output_slots`].
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] when `outputs` does not hold a layout for each slot or a slot
    /// has no main bus for its layout, and as [`Chain::audio_buses`] and [`Chain::event_ports`].
    pub fn main_bus_config(
        &mut self,
        sample_rate: f64,
        max_block_size: usize,
        input: Layout,
        outputs: &[Layout],
    ) -> Result<RoutedChainConfig, Error> {
        if outputs.len() != self.plugins.len() {
            return Err(Error::Input {
                slot: None,
                error: InputError::OutputCount,
            });
        }
        let mut slots = Vec::with_capacity(outputs.len());
        let mut source = (input, AudioSource::External { bus: 0 });
        let mut event_source = Some(EventSource::External { port: 0 });
        for (slot, &output) in outputs.iter().enumerate() {
            let buses = self.audio_buses(slot)?;
            let ports = self.event_ports(slot)?;
            let first = |direction| {
                ports
                    .iter()
                    .find(|port| port.direction == direction)
                    .map(|port| port.id)
            };
            let event_input = first(AudioDirection::Input);
            let event_output = first(AudioDirection::Output);
            let events = SlotEventConfig::new(
                event_input
                    .zip(event_source)
                    .map(|(port, source)| EventInputRoute::new(port, source))
                    .into_iter()
                    .collect(),
                event_output.into_iter().collect(),
            );
            event_source = event_output.map(|port| EventSource::Previous { port });
            let main = |direction, layout: Layout| -> Result<Vec<AudioBusConfig>, Error> {
                if layout == Layout::None {
                    return Ok(Vec::new());
                }
                let bus = buses
                    .iter()
                    .find(|bus| bus.direction == direction && bus.role == AudioBusRole::Main)
                    .ok_or(Error::Input {
                        slot: Some(slot),
                        error: InputError::MainBus,
                    })?;
                Ok(vec![AudioBusConfig::new(bus.id, layout, true)])
            };
            let (layout, from) = source;
            let inputs = main(AudioDirection::Input, layout)?
                .into_iter()
                .map(|bus| AudioInputRoute::new(bus, from))
                .collect();
            let outputs = main(AudioDirection::Output, output)?;
            source = (
                output,
                AudioSource::Previous {
                    bus: outputs.first().map_or(0, |bus| bus.id),
                },
            );
            slots.push(SlotAudioConfig::new(inputs, outputs).with_events(events));
        }
        Ok(RoutedChainConfig::new(
            sample_rate,
            max_block_size,
            SampleFormat::F32,
            if input == Layout::None {
                Vec::new()
            } else {
                vec![input]
            },
            slots,
        )
        .with_event_inputs(1))
    }

    /// Queries native bypass support and its current value for one slot.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn bypass(&mut self, slot: usize) -> Result<BypassState, Error> {
        match self.request(Request::Bypass { slot }, self.timeouts.control)? {
            Response::Bypass(state) => Ok(state),
            _ => Err(self.protocol_error()),
        }
    }

    /// Sets native bypass. Unsupported plugins return an explicit failure; audio routing is
    /// unchanged and no host dry/wet substitution is performed: that is
    /// [`Chain::set_host_bypass`].
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have, [`Error::Operation`] when
    /// the plugin has no native bypass or refuses the change, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn set_bypass(&mut self, slot: usize, enabled: bool) -> Result<(), Error> {
        match self.request(Request::SetBypass { slot, enabled }, self.timeouts.control)? {
            Response::Bypass(_) => Ok(()),
            _ => Err(self.protocol_error()),
        }
    }

    /// Whether the slot's host bypass is on (see [`Chain::set_host_bypass`]).
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn host_bypass(&mut self, slot: usize) -> Result<bool, Error> {
        match self.request(Request::HostBypass { slot }, self.timeouts.control)? {
            Response::HostBypass(enabled) => Ok(enabled),
            _ => Err(self.protocol_error()),
        }
    }

    /// Turns the slot's host bypass on or off, apart from the plugin's native bypass. While it is
    /// on, the plugin goes on processing and receiving events, and the helper discards its audio
    /// and its output events: the slot's main output is its main input, as the plugin received
    /// it, delayed by the slot's reported latency, and its event outputs carry its input events,
    /// each event input's to the event output of the same index, late by the same latency, those
    /// received in the latency before the switch included; an event input without an output of
    /// its index has its events dropped. As the switch takes effect, in either direction, the
    /// slot first sends a release at offset 0 for each note and sustain or sostenuto pedal it
    /// sent and did not release, as [`Chain::reset`] does. The chain's latency and alignment do
    /// not change, and the slot adds no tail. A mono main input fills both channels of a stereo
    /// main output and a stereo one is averaged into a mono output; other main layouts must be
    /// the same. Auxiliary outputs are silent, while sidechain inputs still feed the plugin.
    ///
    /// The slot keeps its host bypass through [`Chain::prepare_audio`], state and preset changes,
    /// [`Chain::reprepare_slot`], slot changes and [`Chain::snapshot`]. While the realtime
    /// endpoint runs, a switch crossfades linearly over about 10 ms; otherwise it takes effect
    /// from the first frame of the next block. Turning it on for a slot without a main input or
    /// output, or whose main layouts are another pair, fails as
    /// [`crate::FailureKind::Configuration`] in a prepared chain, and preparing a chain with it
    /// on fails the same way. So does turning it on for a prepared slot whose latency needs a
    /// delay larger than what [`crate::MAX_ALIGNMENT_BYTES`] leaves.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have, [`Error::Operation`] for a
    /// slot whose main buses cannot be passed through, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn set_host_bypass(&mut self, slot: usize, enabled: bool) -> Result<(), Error> {
        self.request_edit(Request::SetHostBypass { slot, enabled })
    }

    /// Negotiates every slot and returns its complete native bus map. Caller input channels are
    /// concatenated in `config.inputs` order; active output buses use native index order.
    /// Reconfiguration of a prepared chain stages fresh instances and commits only on success.
    /// Initial preparation can partially configure an unprepared native instance on failure.
    /// A CLAP slot, which CLAP restarts by activating the same instance again, and a slot whose
    /// plugin cannot save its state (`FailureKind::Unsupported`) are instead prepared again in
    /// place after the others are staged; if preparation fails from then on, they are prepared
    /// again as the prepared chain had them, with the state and native bypass they had (a slot
    /// that cannot save its state keeps what its activation left) and without the audio they were
    /// still processing, and only when that does not bring back their buses, event ports and
    /// latency is the chain left unprepared, its blocks failing with
    /// `FailureKind::NotPrepared` until it is prepared again. A CLAP slot that does not activate
    /// again is replaced by a fresh instance restored from the state it had. A CLAP plugin that
    /// asks for a restart each time it activates fails its preparation after ten activations.
    /// Reserves helper-owned audio storage for the configured maximum block size.
    /// External-input alignment storage is also reserved, up to a 256 MiB budget.
    /// Exceeding that budget fails preparation before replacing a prepared chain.
    /// Larger maxima and latencies increase memory requirements; processing is not allocation-free.
    /// Shared PCM/event slots have a separate 256 MiB budget per prepared generation. Candidate
    /// storage is reserved before replacing a prepared chain; both generations can coexist.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::RealtimeRunning`] while the realtime endpoint runs, [`Error::Input`] or
    /// [`Error::Operation`] for a configuration the chain or a plugin cannot take, its storage over
    /// budget included, and a [helper failure](crate::Chain#helper-failures).
    pub fn prepare_audio(
        &mut self,
        config: &RoutedChainConfig,
    ) -> Result<Vec<Vec<AudioBusInfo>>, Error> {
        self.refuse_while_realtime()?;
        config
            .validate(self.plugins.len())
            .map_err(|error| Error::Input { slot: None, error })?;
        let candidate = self.transport_candidate(plughost_core::ipc::shared::SlotConfig {
            sample_format: config.sample_format,
            max_frames: config.max_block_size,
            input_channels: config.input_channels(),
            output_channels: config.output_channels(),
            event_slots: config.event_output_slots.len(),
        })?;
        let memory = candidate.memory.descriptor();
        match self.prepare_transport(&candidate, |handle| Request::PrepareAudio {
            config: config.clone(),
            memory,
            handle,
        })? {
            // The generation names the shared mapping the helper adopted.
            Response::AudioPrepared {
                generation,
                buses,
                latency,
                tail,
            } if generation == memory.generation => {
                self.shared = Some(candidate);
                self.config = Some(config.clone());
                self.realtime = None;
                self.latency = latency;
                self.tail = tail;
                Ok(buses)
            }
            _ => Err(self.protocol_error()),
        }
    }

    /// The output events of the slots in the prepared
    /// [`RoutedChainConfig::event_output_slots`], in that order, from the last block
    /// `process_audio_f32` or `process_audio_f64` completed, with block offsets and ports numbered
    /// by their position in each slot's collected outputs, as `produced`. Each slot has a block's
    /// budget of its own. Empty events per slot after preparation; none while the chain is not
    /// prepared or its helper failed. A block that fails otherwise leaves them as they were.
    pub fn slot_events(&self) -> &[Events] {
        self.shared
            .as_ref()
            .map_or(&[], |transport| transport.slot_events.as_slice())
    }

    /// The configuration the chain is prepared with, if it is.
    #[cfg(feature = "file")]
    pub(crate) fn prepared_config(&self) -> Option<&RoutedChainConfig> {
        self.config.as_ref()
    }

    fn validate_audio_block<S: Sample>(
        &self,
        context: &BlockContext,
        input: &[&[S]],
        output: &[&mut [S]],
        automation: BlockAutomation<'_>,
        events: &Events,
    ) -> Result<(), Error> {
        self.refuse_while_realtime()?;
        self.validate_render_precision(S::FORMAT)?;
        let config = self.config.as_ref().ok_or(Error::NotPrepared)?;
        let input_error = |error| Error::Input { slot: None, error };
        let frames = context.frames;
        // A segment takes the room of its two ends.
        plughost_core::internal::validate_block(
            context,
            config.sample_rate,
            automation.points.len() + 2 * automation.ramps.len(),
            events,
            |port| port < config.event_inputs,
        )
        .map_err(input_error)?;
        let ramps_fit = automation.ramps.iter().all(|ramp| {
            ramp.slot < self.plugins.len()
                && ramp.start <= ramp.end
                && ramp.end < frames
                && [ramp.from, ramp.to]
                    .iter()
                    .all(|value| (0.0..=1.0).contains(value))
        }) && automation
            .ramps
            .windows(2)
            .all(|pair| pair[0].start <= pair[1].start);
        if !ramps_fit
            || !plughost_core::internal::automation_fits(
                automation.points,
                self.plugins.len(),
                frames,
            )
        {
            return Err(input_error(InputError::Automation));
        }
        let channels = (config.input_channels(), config.output_channels());
        if !plughost_core::internal::buffers_fit(
            input,
            output,
            channels,
            frames,
            config.max_block_size,
        ) {
            return Err(input_error(InputError::AudioBuffers));
        }
        Ok(())
    }

    fn validate_render_events(&self, events: &Events) -> Result<(), Error> {
        let config = self.config.as_ref().ok_or(Error::NotPrepared)?;
        if let Some(event) = events
            .iter()
            .find(|event| event.port >= config.event_inputs)
        {
            return Err(Error::Input {
                slot: None,
                error: InputError::EventPort { port: event.port },
            });
        }
        Ok(())
    }

    fn validate_render_precision(&self, format: SampleFormat) -> Result<(), Error> {
        self.shared.as_ref().ok_or(Error::NotPrepared)?;
        let prepared = self
            .config
            .as_ref()
            .map(|config| config.sample_format)
            .ok_or(Error::NotPrepared)?;
        if prepared != format {
            return Err(Error::Input {
                slot: None,
                error: InputError::AudioSampleFormat,
            });
        }
        Ok(())
    }

    fn validate_render_automation(&mut self, automation: &[AutomationEvent]) -> Result<(), Error> {
        if automation.is_empty() {
            return Ok(());
        }
        let mut seen = std::collections::HashSet::new();
        let mut targets = Vec::new();
        for event in automation {
            if event.slot >= self.plugins.len() {
                return Err(Error::Input {
                    slot: Some(event.slot),
                    error: InputError::Slot,
                });
            }
            let lowest = if event.change.modulation { -1.0 } else { 0.0 };
            if !(lowest..=1.0).contains(&event.change.value) {
                return Err(Error::Input {
                    slot: Some(event.slot),
                    error: InputError::ParameterValue,
                });
            }
            let target = (event.slot, event.change.id, event.change.modulation);
            if seen.insert(target) {
                targets.push(target);
            }
        }
        match self.request(
            Request::ValidateAutomation { targets },
            self.timeouts.control,
        )? {
            Response::Done => Ok(()),
            _ => Err(self.protocol_error()),
        }
    }

    /// Asks the helper which ramps the slots take as segments: those of a VST3 plugin's
    /// automatable continuous parameters. A ramp of a slot the chain does not have is not taken,
    /// and the automation check refuses it.
    fn take_render_ramps(
        &mut self,
        ramps: &[AutomationRamp],
        taken: &mut [bool],
    ) -> Result<(), Error> {
        self.refuse_while_realtime()?;
        let mut targets: Vec<(usize, u64)> = ramps
            .iter()
            .filter(|ramp| ramp.slot < self.plugins.len())
            .map(|ramp| (ramp.slot, ramp.id))
            .collect();
        targets.sort_unstable();
        targets.dedup();
        if targets.is_empty() {
            return Ok(());
        }
        let answer = match self.request(
            Request::TakeRamps {
                targets: targets.clone(),
            },
            self.timeouts.control,
        )? {
            Response::RampsTaken(answer) if answer.len() == targets.len() => answer,
            _ => return Err(self.protocol_error()),
        };
        for (ramp, taken) in ramps.iter().zip(taken) {
            *taken = targets
                .binary_search(&(ramp.slot, ramp.id))
                .is_ok_and(|index| answer[index]);
        }
        Ok(())
    }
}

// Shared transport retains the prepared native precision.
macro_rules! audio_process {
    ($sample:ty, $method:ident) => {
        impl Chain {
            /// Processes one block through the chain. `input` holds one slice per external input
            /// channel, concatenated in `config.inputs` order, and `output` one per active output
            /// channel of the last slot, all `context.frames` long. `events` name the chain's
            /// event inputs by port and follow the prepared event routes; they are in offset
            /// order, inside the block. Automation addresses slots independently of event
            /// routing. Automation plus events may contain at most [`crate::MAX_BLOCK_EVENTS`]
            /// entries and [`crate::MAX_BLOCK_SYSEX_BYTES`] of system exclusive data per block.
            /// Invalid input is rejected before any slot or delay history advances, and `output`
            /// and `produced` change only after the helper has completed the block. `produced` is
            /// replaced with the chain's output events, the last slot's, by event output port; one
            /// block's ([`crate::Events::for_block`]) holds them without allocating. The output
            /// events of the slots in [`RoutedChainConfig::event_output_slots`] are in
            /// [`Chain::slot_events`] afterwards.
            ///
            /// Events keep to the chain's audio timeline, as its audio does. A slot's events
            /// reach the next slot in the block its plugin produced them in. The chain's input
            /// events to a later slot wait for the latency of the audio path before the slot, as
            /// its external audio inputs do. The output events, the chain's and each chosen
            /// slot's, wait for the latency of the audio path after the slot that sent them, so
            /// that they stand beside the output audio the slot's audio reaches; the last slot's
            /// wait for none. When a slot's latency changes as it is replaced, the events
            /// waiting move by the change, to no earlier than the next block's start. Events
            /// waiting for later blocks have room for the events of the blocks the latency
            /// spans, up to two blocks', and those that find none count as refused. When a plugin produces, or routing gathers for a
            /// later slot or an event output, more events than one block holds, the block goes
            /// on: the notes and pedals already let through keep room for their releases, which
            /// go out in place, and new notes and other events are refused once the room left
            /// is theirs. A refused note's note off is no release the ledger keeps room for: it
            /// goes out only where room is left, as other events do. Each slot's refused
            /// events count in a warning in [`Chain::take_diagnostics`], and in
            /// [`crate::RealtimeStatus::dropped_events`] while the realtime endpoint runs. A
            /// plugin whose native form of a later slot's events outgrows its block fails it,
            /// and processing is refused until [`Chain::reset`], which also ends notes that
            /// slots still hold.
            ///
            /// # Errors
            ///
            /// Fails with [`Error::RealtimeRunning`] while the realtime endpoint runs,
            /// [`Error::NotPrepared`] for a chain that is not prepared, [`Error::Input`] for
            /// buffers, automation or events that do not fit the block or the configuration,
            /// [`Error::Operation`] when a plugin fails the block, and a
            /// [helper failure](crate::Chain#helper-failures).
            pub fn $method(
                &mut self,
                context: &BlockContext,
                input: &[&[$sample]],
                output: &mut [&mut [$sample]],
                automation: &[AutomationEvent],
                events: &Events,
                produced: &mut Events,
            ) -> Result<(), Error> {
                let automation = BlockAutomation::new(automation, &[]);
                self.validate_audio_block(context, input, output, automation, events)?;
                self.process_shared(context, input, output, automation, events, produced)
            }
        }
    };
}
audio_process!(f32, process_audio_f32);
audio_process!(f64, process_audio_f64);

macro_rules! render_process {
    ($sample:ty, $method:ident) => {
        impl Process<$sample> for Chain {
            type Error = Error;
            fn sample_rate(&self) -> f64 {
                self.config
                    .as_ref()
                    .map_or(0.0, |config| config.sample_rate)
            }
            fn max_block_size(&self) -> usize {
                self.config
                    .as_ref()
                    .map_or(0, |config| config.max_block_size)
            }
            fn input_channels(&self) -> usize {
                self.config
                    .as_ref()
                    .map_or(0, RoutedChainConfig::input_channels)
            }
            fn output_channels(&self) -> usize {
                self.config
                    .as_ref()
                    .map_or(0, RoutedChainConfig::output_channels)
            }
            fn latency(&self) -> Result<u32, Error> {
                Ok(self.latency)
            }
            fn tail(&self) -> Result<Tail, Error> {
                Ok(self.tail)
            }
            /// Reads the timing anew; a latency a plugin announced must be applied with
            /// [`Chain::reset`] or [`Chain::reprepare`] first.
            fn begin_render(&mut self) -> Result<(), Error> {
                self.validate_render_precision(<$sample as Sample>::FORMAT)?;
                if self.read_timing()? {
                    return Err(plughost_core::RenderError::LatencyNotApplied.into());
                }
                Ok(())
            }
            fn set_mpe(&mut self, enabled: bool) -> Result<(), Error> {
                self.turn_mpe(enabled)
            }
            fn validate_automation(&mut self, automation: &[AutomationEvent]) -> Result<(), Error> {
                self.validate_render_precision(<$sample as Sample>::FORMAT)?;
                self.validate_render_automation(automation)
            }
            fn validate_events(&mut self, events: &Events) -> Result<(), Error> {
                self.validate_render_events(events)
            }
            /// Takes the ramps of a VST3 plugin's automatable continuous parameters, which the
            /// plugin interpolates between the points of its parameter queue, as VST3 has it.
            fn take_ramps(
                &mut self,
                ramps: &[AutomationRamp],
                taken: &mut [bool],
            ) -> Result<(), Error> {
                self.validate_render_precision(<$sample as Sample>::FORMAT)?;
                self.take_render_ramps(ramps, taken)
            }
            fn process_ramped(
                &mut self,
                context: &BlockContext,
                input: &[&[$sample]],
                output: &mut [&mut [$sample]],
                automation: BlockAutomation<'_>,
                events: &Events,
                produced: &mut Events,
            ) -> Result<(), Error> {
                self.validate_audio_block(context, input, output, automation, events)?;
                self.process_shared(context, input, output, automation, events, produced)
            }
            fn process(
                &mut self,
                context: &BlockContext,
                input: &[&[$sample]],
                output: &mut [&mut [$sample]],
                automation: &[AutomationEvent],
                events: &Events,
                produced: &mut Events,
            ) -> Result<(), Error> {
                Chain::$method(self, context, input, output, automation, events, produced)
            }
            fn slot_events(&self) -> &[Events] {
                Chain::slot_events(self)
            }
        }
    };
}
render_process!(f32, process_audio_f32);
render_process!(f64, process_audio_f64);
