use super::*;
use clack_plugin::process::audio::SampleType;
pub(crate) struct Processor<'a> {
    pub(super) shared: &'a Shared,
}
impl<'a> PluginAudioProcessor<'a, Shared, MainThread<'a>> for Processor<'a> {
    fn activate(
        host: HostAudioProcessorHandle<'a>,
        main: &MainThread<'a>,
        shared: &'a Shared,
        config: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        if config.sample_rate == 12345.0 {
            lock(&shared.values)[0] = 0.0;
            return Err(PluginError::Message(
                "routing fixture rejected the sample rate after changing gain",
            ));
        }
        if RESTART_ON_ACTIVATE.load(std::sync::atomic::Ordering::Relaxed) {
            if let Some(params) = main.host.get_extension::<HostParams>() {
                params.rescan(&main.host, ParamRescanFlags::VALUES);
            }
            host.shared().request_restart();
        }
        Ok(Self { shared })
    }
    fn process(
        &mut self,
        _process: Process,
        mut audio: Audio,
        events: Events,
    ) -> Result<ProcessStatus, PluginError> {
        if FAULTS.load(std::sync::atomic::Ordering::Relaxed)
            && events.input.iter().any(|event| {
                matches!(event.as_core_event(), Some(CoreEventSpace::MidiSysEx(sysex))
                    // SAFETY: the host's buffer is valid during this process call.
                    if unsafe { sysex.data() } == crate::FAIL)
            })
        {
            return Err(PluginError::Message(
                "routing fixture failed the block it was asked to fail",
            ));
        }
        let frames = audio.frames_count() as usize;
        super::events::route(events.input, events.output, frames as u32);
        let values = crate::frame_values(
            *lock(&self.shared.values),
            frames,
            events.input.iter().filter_map(|event| {
                if let Some(CoreEventSpace::ParamValue(value)) = event.as_core_event()
                    && let Some(id) = value.param_id()
                    && id.get() < 2
                {
                    Some((
                        value.header().time() as usize,
                        id.get() as usize,
                        value.value(),
                    ))
                } else {
                    None
                }
            }),
        );
        self.shared.apply(events.input);
        let active = *lock(&self.shared.active);
        let mut inputs: Vec<Vec<Vec<f64>>> = Vec::new();
        for (index, port) in audio.input_ports().enumerate() {
            let captured = match port.channels()? {
                SampleType::F32(channels) => channels
                    .iter()
                    .map(|s| s.iter().map(|v| f64::from(*v)).collect())
                    .collect(),
                SampleType::F64(channels) | SampleType::Both(_, channels) => {
                    channels.iter().map(|s| s.to_vec()).collect()
                }
            };
            inputs.push(captured);
            if !active[0][index] {
                for channel in &mut inputs[index] {
                    channel.fill(0.0);
                }
            }
        }
        let read = |bus: usize, channel: usize, frame: usize| {
            inputs
                .get(bus)
                .and_then(|p| p.get(channel))
                .map_or(0.0, |s| s[frame])
        };
        for (bus, mut port) in audio.output_ports().enumerate() {
            // The main input and output come first, then the key input and auxiliary output.
            let value = |channel: usize, frame: usize| {
                crate::output_sample(
                    active[1][bus],
                    bus == 1,
                    channel,
                    |channel| read(0, channel, frame),
                    read(1, 0, frame),
                    values[frame],
                )
            };
            match port.channels()? {
                SampleType::F32(mut channels) => {
                    for (channel, samples) in channels.iter_mut().enumerate() {
                        for (frame, sample) in samples.iter_mut().enumerate() {
                            *sample = value(channel, frame) as f32;
                        }
                    }
                }
                SampleType::F64(mut channels) | SampleType::Both(_, mut channels) => {
                    for (channel, samples) in channels.iter_mut().enumerate() {
                        for (frame, sample) in samples.iter_mut().enumerate() {
                            *sample = value(channel, frame);
                        }
                    }
                }
            }
        }
        Ok(ProcessStatus::Continue)
    }
}
impl PluginAudioProcessorParams for Processor<'_> {
    fn flush(&mut self, input: &InputEvents, _output: &mut OutputEvents) {
        self.shared.apply(input);
    }
}
