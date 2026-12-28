//! Native bus discovery and complete arrangement/activation negotiation.
use super::int32;
use super::{errors::Vst3Error, host::wide_string, instance::Instance};
use plughost_core::{
    AudioBusConfig, AudioBusInfo, AudioBusRole, AudioConfig, AudioDirection, EventPortInfo, Layout,
    ProcessConfig, Support,
};
use vst3::Steinberg::Vst::{
    BusDirections_, BusInfo, BusInfo_, BusTypes_, IAudioProcessorTrait, IComponentTrait,
    MediaTypes_, SpeakerArr, SpeakerArrangement, SymbolicSampleSizes_,
};
use vst3::Steinberg::{kResultFalse, kResultOk};

/// A speaker arrangement has at most 64 speakers.
const MAX_BUS_CHANNELS: i32 = 64;

pub(crate) fn direction(value: AudioDirection) -> i32 {
    match value {
        AudioDirection::Input => int32(BusDirections_::kInput),
        AudioDirection::Output => int32(BusDirections_::kOutput),
        // A direction VST3 does not have, which has no buses.
        _ => -1,
    }
}
/// VST3 orders a bus's channels by speaker bit, which is the portable order of every layout.
/// Arrangements with other speakers (k51_2 has top front instead of top middle speakers) are
/// not portable layouts, and a layout without an arrangement is refused.
pub(crate) fn arrangement(layout: Layout) -> Option<SpeakerArrangement> {
    Some(match layout {
        Layout::None => SpeakerArr::kEmpty,
        Layout::Mono => SpeakerArr::kMono,
        Layout::Stereo => SpeakerArr::kStereo,
        Layout::Surround51 => SpeakerArr::k51,
        Layout::Surround71 => SpeakerArr::k71Music,
        Layout::Lcr => SpeakerArr::k30Cine,
        Layout::Quad => SpeakerArr::k40Music,
        Layout::Surround50 => SpeakerArr::k50,
        Layout::Surround70 => SpeakerArr::k70Music,
        Layout::Surround512 => SpeakerArr::k51_2_TS,
        Layout::Surround514 => SpeakerArr::k51_4,
        Layout::Surround712 => SpeakerArr::k71_2,
        Layout::Surround714 => SpeakerArr::k71_4,
        Layout::Surround916 => SpeakerArr::k91_6_W,
        Layout::Ambisonics1 => SpeakerArr::kAmbi1stOrderACN,
        Layout::Ambisonics2 => SpeakerArr::kAmbi2cdOrderACN,
        Layout::Ambisonics3 => SpeakerArr::kAmbi3rdOrderACN,
        Layout::Ambisonics4 => SpeakerArr::kAmbi4thOrderACN,
        Layout::Surround716 => SpeakerArr::k71_6,
        Layout::Surround702 => SpeakerArr::k70_2,
        Layout::Lcrs => SpeakerArr::k40Cine,
        Layout::Surround60 => SpeakerArr::k60Cine,
        Layout::Surround61 => SpeakerArr::k61Cine,
        Layout::Surround70Sdds => SpeakerArr::k70Cine,
        Layout::Surround71Sdds => SpeakerArr::k71Cine,
        Layout::Surround502 => SpeakerArr::k50_2_TS,
        Layout::Surround504 => SpeakerArr::k50_4,
        Layout::Surround704 => SpeakerArr::k70_4,
        Layout::Surround706 => SpeakerArr::k70_6,
        Layout::Surround904 => SpeakerArr::k90_4_W,
        Layout::Surround914 => SpeakerArr::k91_4_W,
        Layout::Surround906 => SpeakerArr::k90_6_W,
        Layout::Ambisonics5 => SpeakerArr::kAmbi5thOrderACN,
        Layout::Ambisonics6 => SpeakerArr::kAmbi6thOrderACN,
        Layout::Ambisonics7 => SpeakerArr::kAmbi7thOrderACN,
        Layout::Surround916Itu => SpeakerArr::k91_6,
        _ => return None,
    })
}
fn layout(value: SpeakerArrangement) -> Option<Layout> {
    Layout::ALL
        .into_iter()
        .find(|&layout| arrangement(layout) == Some(value))
}

/// What the owning thread asks the component and processor about, besides the audio buses: read
/// before the plugin activates, and answered from here while it is prepared. VST3 allows these
/// queries on the UI thread while the processor does not process. The event ports' note
/// expressions are the controller's, asked when the ports are.
#[derive(Clone)]
pub(crate) struct Queried {
    pub event_ports: Vec<EventPortInfo>,
    pub f32: Support,
    pub f64: Support,
    pub note_input: Support,
    pub note_output: Support,
}

impl Instance {
    /// Whether the processor processes samples of `size`.
    fn precision(&self, size: i32) -> Support {
        // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
        match unsafe { self.processor.canProcessSampleSize(size) } {
            result if result == kResultOk => Support::Supported,
            result if result == kResultFalse => Support::Unsupported,
            _ => Support::Unknown,
        }
    }

    /// Reads [`Queried`], without calling the controller. Call it while the processor does not
    /// process.
    pub(crate) fn queried(&self) -> Result<Queried, Vst3Error> {
        let notes = |direction| {
            // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
            let count = unsafe {
                self.component
                    .getBusCount(int32(MediaTypes_::kEvent), direction)
            };
            if count < 0 {
                Support::Unknown
            } else {
                (count > 0).into()
            }
        };
        Ok(Queried {
            event_ports: self.event_ports_with(|_| Support::Unknown)?,
            f32: self.precision(int32(SymbolicSampleSizes_::kSample32)),
            f64: self.precision(int32(SymbolicSampleSizes_::kSample64)),
            note_input: notes(int32(BusDirections_::kInput)),
            note_output: notes(int32(BusDirections_::kOutput)),
        })
    }

    /// The component's descriptor, read on the owning thread between blocks. A titles change
    /// only needs its name, leaving negotiated layouts and activation intact.
    pub(crate) fn bus_info(
        &self,
        media: i32,
        dir: AudioDirection,
        index: i32,
    ) -> Result<BusInfo, Vst3Error> {
        // SAFETY: BusInfo is plain C data the component fills in.
        let mut info: BusInfo = unsafe { std::mem::zeroed() };
        // SAFETY: a ComPtr keeps the interface alive, and the output is a local.
        if unsafe {
            self.component
                .getBusInfo(media, direction(dir), index, &mut info)
        } != kResultOk
        {
            return Err(Vst3Error::AudioBusMetadata);
        }
        Ok(info)
    }

    /// The audio buses. Call it while the processor does not process.
    pub(crate) fn audio_buses(&self) -> Result<Vec<AudioBusInfo>, Vst3Error> {
        let f32 = self.precision(int32(SymbolicSampleSizes_::kSample32));
        let f64 = self.precision(int32(SymbolicSampleSizes_::kSample64));
        let mut buses = Vec::new();
        for dir in [AudioDirection::Input, AudioDirection::Output] {
            // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
            let count = unsafe {
                self.component
                    .getBusCount(int32(MediaTypes_::kAudio), direction(dir))
            };
            if count > plughost_core::MAX_AUDIO_BUSES as i32 {
                return Err(Vst3Error::AudioBusMetadata);
            }
            for index in 0..count {
                let info = self.bus_info(int32(MediaTypes_::kAudio), dir, index)?;
                let mut speakers = SpeakerArr::kEmpty;
                // SAFETY: a ComPtr keeps the interface alive, and the output is a local.
                if unsafe {
                    self.processor
                        .getBusArrangement(direction(dir), index, &mut speakers)
                } != kResultOk
                    || !(0..=MAX_BUS_CHANNELS).contains(&info.channelCount)
                {
                    return Err(Vst3Error::AudioBusMetadata);
                }
                // Hosts size buffers from `channelCount`, as the SDK's host does, even when a
                // plugin's arrangement disagrees. Bus types other than main are auxiliary.
                let role = if info.busType == int32(BusTypes_::kMain) {
                    AudioBusRole::Main
                } else {
                    AudioBusRole::Auxiliary
                };
                buses.push({
                    let mut audio_bus_info = AudioBusInfo::new(
                        index as u64,
                        index as u32,
                        wide_string(&info.name),
                        dir,
                        role,
                        info.channelCount as u32,
                    );
                    audio_bus_info.layout = layout(speakers);
                    // kDefaultActive is a default, not the current activation state.
                    audio_bus_info.active = None;
                    audio_bus_info.default_active =
                        Some(info.flags & super::uint32(BusInfo_::BusFlags_::kDefaultActive) != 0);
                    audio_bus_info.control_voltage = Some(
                        info.flags & super::uint32(BusInfo_::BusFlags_::kIsControlVoltage) != 0,
                    );
                    audio_bus_info.f32 = f32;
                    audio_bus_info.f64 = f64;
                    audio_bus_info
                });
            }
        }
        Ok(buses)
    }

    pub(crate) fn main_audio_config(
        &self,
        config: &ProcessConfig,
    ) -> Result<AudioConfig, Vst3Error> {
        config.validate().map_err(Vst3Error::Input)?;
        let buses = self.audio_buses()?;
        let main = |dir, requested| -> Result<Vec<AudioBusConfig>, Vst3Error> {
            let Some(bus) = buses
                .iter()
                .find(|bus| bus.direction == dir && bus.role == AudioBusRole::Main)
            else {
                return if requested == Layout::None {
                    Ok(Vec::new())
                } else {
                    Err(Vst3Error::NoBus(requested))
                };
            };
            Ok(vec![AudioBusConfig::new(
                bus.id,
                requested,
                requested != Layout::None,
            )])
        };
        Ok(AudioConfig::new(
            config.sample_rate,
            config.max_block_size,
            config.sample_format,
            main(AudioDirection::Input, config.input)?,
            main(AudioDirection::Output, config.output)?,
        )
        .with_mode(config.mode)
        .with_events(self.main_event_config()))
    }

    /// Whether each requested bus reads back with the layout asked for.
    fn takes<'a>(
        &self,
        requests: impl Iterator<Item = (AudioDirection, &'a AudioBusConfig)>,
    ) -> Result<(), Vst3Error> {
        for (dir, request) in requests {
            let mut actual = SpeakerArr::kEmpty;
            // SAFETY: a ComPtr keeps the interface alive, and the out-parameters are locals.
            if unsafe {
                self.processor
                    .getBusArrangement(direction(dir), request.id as i32, &mut actual)
            } != kResultOk
            {
                return Err(Vst3Error::AudioBusMetadata);
            }
            if Some(actual) != arrangement(request.layout) {
                return Err(Vst3Error::LayoutRefused {
                    requested: request.layout,
                    plugin_channels: actual.count_ones() as usize,
                });
            }
        }
        Ok(())
    }

    pub(crate) fn negotiate_audio(
        &self,
        config: &AudioConfig,
    ) -> Result<Vec<AudioBusInfo>, Vst3Error> {
        let before = self.audio_buses()?;
        let requested = |dir| {
            if dir == AudioDirection::Input {
                &config.inputs
            } else {
                &config.outputs
            }
        };
        let mut arrangements = [Vec::new(), Vec::new()];
        for (index, dir) in [AudioDirection::Input, AudioDirection::Output]
            .into_iter()
            .enumerate()
        {
            let native: Vec<_> = before.iter().filter(|bus| bus.direction == dir).collect();
            for request in requested(dir) {
                if !native.iter().any(|bus| bus.id == request.id) {
                    return Err(Vst3Error::UnknownAudioBus { id: request.id });
                }
            }
            for bus in native {
                let mut speakers = SpeakerArr::kEmpty;
                // SAFETY: a ComPtr keeps the interface alive, and the out-parameters are locals.
                if unsafe {
                    self.processor.getBusArrangement(
                        direction(dir),
                        bus.index as i32,
                        &mut speakers,
                    )
                } != kResultOk
                {
                    return Err(Vst3Error::AudioBusMetadata);
                }
                if let Some(request) = requested(dir).iter().find(|request| request.id == bus.id)
                    && request.layout != Layout::None
                {
                    speakers = arrangement(request.layout).ok_or(Vst3Error::LayoutRefused {
                        requested: request.layout,
                        plugin_channels: 0,
                    })?;
                }
                arrangements[index].push(speakers);
            }
        }
        let [inputs, outputs] = &mut arrangements;
        let mut arrange = || {
            // SAFETY: a ComPtr keeps the interface alive, and each arrangement pointer is a local
            // array of the length passed.
            unsafe {
                self.processor.setBusArrangements(
                    inputs.as_mut_ptr(),
                    inputs.len() as i32,
                    outputs.as_mut_ptr(),
                    outputs.len() as i32,
                )
            }
        };
        let requests = || {
            [AudioDirection::Input, AudioDirection::Output]
                .into_iter()
                .flat_map(|dir| requested(dir).iter().map(move |request| (dir, request)))
                .filter(|(_, request)| request.layout != Layout::None)
        };
        // kResultFalse means the plugin adapted or kept its arrangements; either way the host reads
        // them back, and only a mismatch with the request is a refusal.
        let answer = arrange();
        let mut taken = self.takes(requests());
        // A plugin may adapt one bus to another's new arrangement, as a sidechain that follows the
        // main bus does, and take the arrangement asked for only once the other has settled.
        if answer != kResultOk && matches!(taken, Err(Vst3Error::LayoutRefused { .. })) {
            arrange();
            taken = self.takes(requests());
        }
        taken?;
        let mut buses = self.audio_buses()?;
        for bus in &mut buses {
            let request = requested(bus.direction)
                .iter()
                .find(|request| request.id == bus.id);
            let active = request.is_some_and(|request| request.active);
            if let Some(request) = request
                && request.layout != Layout::None
                && bus.layout != Some(request.layout)
            {
                return Err(Vst3Error::LayoutRefused {
                    requested: request.layout,
                    plugin_channels: bus.channels as usize,
                });
            }
            // SAFETY: a ComPtr keeps the interface alive, and the call takes plain values.
            let result = unsafe {
                self.component.activateBus(
                    int32(MediaTypes_::kAudio),
                    direction(bus.direction),
                    bus.index as i32,
                    u8::from(active),
                )
            };
            if result != kResultOk {
                return Err(Vst3Error::AudioBusActivation {
                    id: bus.id,
                    code: result,
                });
            }
            bus.active = Some(active);
        }
        Ok(buses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_layout_has_its_own_arrangement_of_its_channel_count() {
        for layout in Layout::ALL {
            let speakers = arrangement(layout).unwrap();
            assert_eq!(
                speakers.count_ones() as usize,
                layout.channels(),
                "{layout:?}"
            );
            assert_eq!(super::layout(speakers), Some(layout));
        }
    }
}
