use super::*;
fn channels(config: u32) -> Option<u32> {
    match config {
        100 => Some(1),
        101 => Some(2),
        102 => Some(6),
        103 => Some(8),
        _ => None,
    }
}
fn kind(channels: u32) -> AudioPortType<'static> {
    match channels {
        1 => AudioPortType::MONO,
        2 => AudioPortType::STEREO,
        _ => AudioPortType::SURROUND,
    }
}
const ACN_SN3D: AmbisonicConfig =
    AmbisonicConfig::new(AmbisonicOrdering::ACN, AmbisonicNormalization::SN3D);
fn port(
    config: u32,
    main: Option<&Main>,
    renamed: bool,
    index: u32,
    input: bool,
    writer: &mut AudioPortInfoWriter,
) {
    let Some(configured) = channels(config) else {
        return;
    };
    if index >= 2 {
        return;
    }
    let count = if index == 0 {
        match main {
            Some(Main::Surround(map)) => map.len() as u32,
            Some(Main::Ambisonic(channels)) => *channels,
            None => configured,
        }
    } else if input {
        1
    } else {
        2
    };
    let port_type = match main {
        Some(Main::Ambisonic(_)) if index == 0 => AudioPortType::AMBISONIC,
        Some(Main::Surround(_)) if index == 0 => AudioPortType::SURROUND,
        _ => kind(count),
    };
    writer.set(&AudioPortInfo {
        id: ClapId::new(if input { 21 - index } else { 31 - index }),
        name: if index == 0 && renamed {
            b"Renamed main"
        } else if index == 0 {
            b"Main"
        } else if input {
            b"External key"
        } else {
            b"Monitor"
        },
        channel_count: count,
        flags: AudioPortFlags::SUPPORTS_64BITS
            | if index == 0 {
                AudioPortFlags::IS_MAIN
            } else {
                AudioPortFlags::empty()
            },
        // The `routing-untyped` bundle leaves its mono and stereo ports untyped, as CLAP allows.
        port_type: (!(UNTYPED.load(std::sync::atomic::Ordering::Relaxed)
            && (port_type == AudioPortType::MONO || port_type == AudioPortType::STEREO)))
            .then_some(port_type),
        in_place_pair: None,
    });
}
impl PluginAudioPortsImpl for MainThread<'_> {
    fn count(&self, _input: bool) -> u32 {
        // The `routing-note-effect` bundle, a MIDI effect, has no audio.
        if NOTE_EFFECT.load(std::sync::atomic::Ordering::Relaxed) {
            0
        } else {
            2
        }
    }
    fn get(&self, index: u32, input: bool, writer: &mut AudioPortInfoWriter) {
        let main = lock(&self.shared.main).clone();
        port(
            *lock(&self.shared.configuration),
            main.as_ref(),
            self.shared
                .renamed
                .load(std::sync::atomic::Ordering::Relaxed),
            index,
            input,
            writer,
        );
    }
}
impl PluginAudioPortsConfigImpl for MainThread<'_> {
    fn count(&self) -> u32 {
        if COUNTS.load(std::sync::atomic::Ordering::Relaxed) {
            u32::MAX
        } else if NOTE_EFFECT.load(std::sync::atomic::Ordering::Relaxed) {
            0
        } else {
            4
        }
    }
    fn get(&self, index: u32, writer: &mut AudioPortConfigWriter) {
        // The `routing-counts` bundle repeats its four configurations.
        let index = if COUNTS.load(std::sync::atomic::Ordering::Relaxed) {
            index % 4
        } else {
            index
        };
        let Some(count) = channels(index + 100) else {
            return;
        };
        let main = Some(MainPortInfo {
            channel_count: count,
            port_type: Some(kind(count)),
        });
        writer.write(&AudioPortsConfiguration {
            id: ClapId::new(index + 100),
            name: match index {
                0 => b"Mono",
                1 => b"Stereo",
                2 => b"Surround 5.1",
                _ => b"Surround 7.1",
            },
            input_port_count: 2,
            output_port_count: 2,
            main_input: main,
            main_output: main,
        });
    }
    fn select(&self, id: ClapId) -> Result<(), PluginError> {
        if channels(id.get()).is_none() {
            return Err(PluginError::Message(
                "routing fixture rejected the configuration",
            ));
        }
        *lock(&self.shared.configuration) = id.get();
        *lock(&self.shared.main) = None;
        *lock(&self.shared.active) = [[true; 2]; 2];
        Ok(())
    }
}
impl PluginAudioPortsConfigInfoImpl for MainThread<'_> {
    fn current_config(&self) -> Option<ClapId> {
        Some(ClapId::new(*lock(&self.shared.configuration)))
    }
    fn get(&self, id: ClapId, index: u32, input: bool, writer: &mut AudioPortInfoWriter) {
        port(id.get(), None, false, index, input, writer);
    }
}
impl PluginAudioPortsActivationImpl for MainThread<'_> {
    fn can_activate_while_processing(&self) -> bool {
        false
    }
}
impl PluginAudioPortsActivationSetImpl for MainThread<'_> {
    fn set_active(&self, input: bool, index: u32, active: bool, _sample_size: SampleSize) -> bool {
        activate(self.shared, input, index, active)
    }
}
impl PluginAudioPortsActivationSetImpl for audio::Processor<'_> {
    fn set_active(&self, input: bool, index: u32, active: bool, _sample_size: SampleSize) -> bool {
        activate(self.shared, input, index, active)
    }
}
fn activate(shared: &Shared, input: bool, index: u32, active: bool) -> bool {
    // The `routing-untyped` bundle keeps every port active, as CLAP lets a plugin refuse.
    if index >= 2 || (!active && UNTYPED.load(std::sync::atomic::Ordering::Relaxed)) {
        return false;
    }
    lock(&shared.active)[usize::from(!input)][index as usize] = active;
    true
}
impl PluginSurroundImpl for MainThread<'_> {
    /// Configurable ports take any map.
    fn is_channel_mask_supported(&self, _mask: SurroundChannels) -> bool {
        true
    }
    fn get_channel_map(&self, _input: bool, index: u32, writer: &mut SurroundMapWriter) {
        if let Some(Main::Surround(map)) = &*lock(&self.shared.main) {
            if index == 0 {
                writer.set(map.iter().copied());
            }
            return;
        }
        let configuration = *lock(&self.shared.configuration);
        if index == 0 && matches!(configuration, 102 | 103) {
            let map = [
                SurroundChannel::FrontLeft,
                SurroundChannel::FrontRight,
                SurroundChannel::FrontCenter,
                SurroundChannel::LowFrequency,
                SurroundChannel::BackLeft,
                SurroundChannel::BackRight,
                SurroundChannel::SideLeft,
                SurroundChannel::SideRight,
            ];
            writer.set(
                map.into_iter()
                    .take(if configuration == 102 { 6 } else { 8 }),
            );
        }
    }
}
impl PluginAmbisonicImpl for MainThread<'_> {
    fn is_config_supported(&self, config: AmbisonicConfig) -> bool {
        config == ACN_SN3D
    }
    fn get_config(&self, _is_input: bool, port_index: u32) -> Option<AmbisonicConfig> {
        matches!(*lock(&self.shared.main), Some(Main::Ambisonic(_)) if port_index == 0)
            .then_some(ACN_SN3D)
    }
}
/// The main layout requests ask for: a mono or stereo configuration or another main layout.
#[derive(PartialEq)]
enum Requested {
    Configuration(u32),
    Main(Main),
}
/// The one main layout the requests ask for, when they are all for the main ports.
fn requested(requests: &[AudioPortRequest<'_>]) -> Option<Requested> {
    let mut result = None;
    for request in requests {
        if request.port_index() != 0 {
            return None;
        }
        let details = request.details();
        let wanted = if let Some(surround) = details.downcast::<SurroundConfig>() {
            let map = (0..surround.channel_count())
                .map(|index| surround.get(index))
                .collect::<Option<Vec<_>>>()?;
            Requested::Main(Main::Surround(map))
        } else if let Some(ambisonic) = details.downcast::<AmbisonicLayout>() {
            // First to fourth order: (order + 1)² channels.
            let side = ambisonic.channel_count.isqrt();
            if *ambisonic.config != ACN_SN3D
                || !(2..=5).contains(&side)
                || side * side != ambisonic.channel_count
            {
                return None;
            }
            Requested::Main(Main::Ambisonic(ambisonic.channel_count))
        } else if details.port_type() == Some(AudioPortType::MONO) {
            Requested::Configuration(100)
        } else if details.port_type() == Some(AudioPortType::STEREO) {
            Requested::Configuration(101)
        } else {
            return None;
        };
        if result.as_ref().is_some_and(|result| *result != wanted) {
            return None;
        }
        result = Some(wanted);
    }
    result
}
impl PluginConfigurableAudioPortsImpl for MainThread<'_> {
    fn can_apply_configuration(&self, requests: &[AudioPortRequest<'_>]) -> bool {
        requested(requests).is_some()
    }
    fn apply_configuration(&self, requests: &[AudioPortRequest<'_>]) -> bool {
        match requested(requests) {
            Some(Requested::Configuration(id)) => {
                *lock(&self.shared.configuration) = id;
                *lock(&self.shared.main) = None;
            }
            Some(Requested::Main(main)) => *lock(&self.shared.main) = Some(main),
            None => return false,
        }
        true
    }
}
