use super::*;
impl IAudioProcessorTrait for Routing {
    unsafe fn setBusArrangements(
        &self,
        inputs: *mut SpeakerArrangement,
        num_inputs: int32,
        outputs: *mut SpeakerArrangement,
        num_outputs: int32,
    ) -> tresult {
        if num_inputs != 2 || num_outputs != 2 {
            return kResultFalse;
        }
        // SAFETY: the host passes one buffer per input bus, two as checked above.
        let input = unsafe { std::slice::from_raw_parts(inputs, 2) };
        // SAFETY: the host passes one buffer per output bus, two as checked above.
        let output = unsafe { std::slice::from_raw_parts(outputs, 2) };
        if input[0] != SpeakerArr::kMono
            || output[0] != SpeakerArr::kStereo
            || input[1] != output[1]
            || ![
                SpeakerArr::kMono,
                SpeakerArr::kStereo,
                SpeakerArr::k30Cine,
                SpeakerArr::k40Music,
                SpeakerArr::k50,
                SpeakerArr::k51,
                SpeakerArr::k70Music,
                SpeakerArr::k71Music,
                SpeakerArr::k51_2_TS,
                SpeakerArr::k51_4,
                SpeakerArr::k71_2,
                SpeakerArr::k71_4,
                SpeakerArr::k91_6_W,
                SpeakerArr::k71_6,
                SpeakerArr::k70_2,
                SpeakerArr::k40Cine,
                SpeakerArr::k60Cine,
                SpeakerArr::k61Cine,
                SpeakerArr::k70Cine,
                SpeakerArr::k71Cine,
                SpeakerArr::k50_2_TS,
                SpeakerArr::k50_4,
                SpeakerArr::k70_4,
                SpeakerArr::k70_6,
                SpeakerArr::k90_4_W,
                SpeakerArr::k91_4_W,
                SpeakerArr::k90_6_W,
                SpeakerArr::kAmbi5thOrderACN,
                SpeakerArr::kAmbi6thOrderACN,
                SpeakerArr::kAmbi7thOrderACN,
                SpeakerArr::k91_6,
                SpeakerArr::kAmbi1stOrderACN,
                SpeakerArr::kAmbi2cdOrderACN,
                SpeakerArr::kAmbi3rdOrderACN,
                SpeakerArr::kAmbi4thOrderACN,
            ]
            .contains(&input[1])
        {
            return kResultFalse;
        }
        let before = std::mem::replace(&mut *lock(&self.arrangement), input[1]);
        if controller::key_follows_main() && before != input[1] {
            *lock(&self.key) = input[1];
            return kResultFalse;
        }
        *lock(&self.key) = input[0];
        kResultOk
    }
    unsafe fn getBusArrangement(
        &self,
        direction: int32,
        index: int32,
        arrangement: *mut SpeakerArrangement,
    ) -> tresult {
        if !(0..2).contains(&index) {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a valid arrangement to fill; `index` is a bus, checked above.
        unsafe {
            *arrangement = if index == 1 {
                *lock(&self.arrangement)
            } else if direction == int32(BusDirections_::kInput) {
                *lock(&self.key)
            } else {
                SpeakerArr::kStereo
            }
        };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: int32) -> tresult {
        if size == int32(SymbolicSampleSizes_::kSample32)
            || size == int32(SymbolicSampleSizes_::kSample64)
        {
            kResultOk
        } else {
            kResultFalse
        }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }
    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        // SAFETY: the host passes valid setup data for the duration of the call.
        if unsafe { (*setup).sampleRate } == 12345.0 {
            lock(&self.values)[0] = 0.0;
            return kResultFalse;
        }
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        // SAFETY: the host passes valid process data for the duration of the call.
        let data = unsafe { &*data };
        let frames = data.numSamples as usize;
        let initial = *lock(&self.values);
        let mut points = Vec::new();
        // SAFETY: the host passes the change list, or null, for the duration of `process`.
        if let Some(changes) = unsafe { ComRef::from_raw(data.inputParameterChanges) } {
            // SAFETY: `changes` is a live change list for this call.
            for index in 0..unsafe { changes.getParameterCount() } {
                // SAFETY: `changes` is live and the index is below its count; a null queue gives
                // `None`.
                if let Some(queue) = unsafe { ComRef::from_raw(changes.getParameterData(index)) } {
                    // SAFETY: `queue` is a live queue of `changes`.
                    let id = unsafe { queue.getParameterId() } as usize;
                    if id >= 2 {
                        continue;
                    }
                    // SAFETY: `queue` is a live queue of `changes`.
                    for point in 0..unsafe { queue.getPointCount() } {
                        let (mut offset, mut value) = (0, 0.0);
                        // SAFETY: `queue` is live, the point index is below its count, and both
                        // outputs are locals.
                        if unsafe { queue.getPoint(point, &mut offset, &mut value) } == kResultOk {
                            points.push((offset.max(0) as usize, id, value));
                            lock(&self.values)[id] = value;
                        }
                    }
                }
            }
        }
        if frames > 0 {
            *lock(&self.gain_points) = points.iter().filter(|(_, id, _)| *id == 0).count();
        }
        let reading = seed_probe::block(points.iter().any(|(_, id, _)| *id == 0));
        let gain: Vec<_> = points
            .iter()
            .filter(|(_, id, _)| *id == 0)
            .map(|&(offset, _, value)| (offset, value))
            .collect();
        let mut values = crate::frame_values(initial, frames, points);
        if controller::ramps() {
            for (frame, value) in values.iter_mut().enumerate() {
                value[0] = interpolated(initial[0], &gain, frame);
            }
        }
        if reading {
            values.fill([seed_probe::READING, 0.0]);
        }
        // SAFETY: `data` is the host's process data for this call.
        unsafe { self.events(data) };
        if frames == 0 {
            return kResultOk;
        }
        if data.numInputs != 2 || data.numOutputs != 2 {
            return kResultFalse;
        }
        // SAFETY: the host passes `numInputs` buffers, two as checked above.
        let inputs = unsafe { std::slice::from_raw_parts(data.inputs, 2) };
        // SAFETY: the host passes `numOutputs` buffers, two as checked above.
        let outputs = unsafe { std::slice::from_raw_parts_mut(data.outputs, 2) };
        if data.symbolicSampleSize == int32(SymbolicSampleSizes_::kSample64) {
            // SAFETY: the buses' channels hold `frames` 64-bit samples, as the sample size says.
            unsafe { self.run::<f64>(inputs, outputs, frames, &values, |x| x) }
        } else {
            // SAFETY: the buses' channels hold `frames` 32-bit samples, as the sample size says.
            unsafe { self.run::<f32>(inputs, outputs, frames, &values, |x| x as f32) }
        };
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}
impl Routing {
    /// Captures the active input buses, then writes each active output bus's channels from them.
    ///
    /// # Safety
    ///
    /// Each bus's non-null channel pointers point to `frames` samples of type `S`.
    unsafe fn run<S: Copy + Into<f64>>(
        &self,
        inputs: &[AudioBusBuffers],
        outputs: &mut [AudioBusBuffers],
        frames: usize,
        values: &[[f64; 2]],
        convert: fn(f64) -> S,
    ) {
        let active = *lock(&self.active);
        let mut captured = Vec::new();
        for (bus, input) in inputs.iter().enumerate() {
            let mut channels = Vec::new();
            for channel in 0..input.numChannels as usize {
                // SAFETY: the union's pointer fields share one representation; `S` picks the sample
                // type.
                let pointers = unsafe { input.__field0.channelBuffers32 }.cast::<*mut S>();
                let samples = if active[0][bus] && !pointers.is_null() {
                    // SAFETY: `pointers` holds `numChannels` channel pointers.
                    let p = unsafe { *pointers.add(channel) };
                    if p.is_null() {
                        vec![0.0; frames]
                    } else {
                        // SAFETY: a non-null channel pointer points to `frames` samples.
                        unsafe { std::slice::from_raw_parts(p, frames) }
                            .iter()
                            .map(|x| (*x).into())
                            .collect()
                    }
                } else {
                    vec![0.0; frames]
                };
                channels.push(samples);
            }
            captured.push(channels);
        }
        let read = |bus: usize, channel: usize, frame: usize| {
            captured[bus].get(channel).map_or(0.0, |s| s[frame])
        };
        for (bus, output) in outputs.iter_mut().enumerate() {
            // SAFETY: the union's pointer fields share one representation; `S` picks the sample
            // type.
            let pointers = unsafe { output.__field0.channelBuffers32 }.cast::<*mut S>();
            if pointers.is_null() {
                continue;
            }
            for channel in 0..output.numChannels as usize {
                // SAFETY: `pointers` holds `numChannels` channel pointers.
                let ptr = unsafe { *pointers.add(channel) };
                if ptr.is_null() {
                    continue;
                }
                // SAFETY: a non-null channel pointer points to `frames` samples, which this bus
                // owns.
                let samples = unsafe { std::slice::from_raw_parts_mut(ptr, frames) };
                for (frame, sample) in samples.iter_mut().enumerate() {
                    // The key input and auxiliary output come first, then the main ones.
                    *sample = convert(crate::output_sample(
                        active[1][bus],
                        bus == 0,
                        channel,
                        |channel| read(1, channel, frame),
                        read(0, 0, frame),
                        values[frame],
                    ));
                }
            }
            output.silenceFlags = 0;
        }
    }
}

/// The gain at `frame` moving linearly from the previous block's value, at the sample before
/// this block, through the queue's `points`, in offset order, and holding after the last.
fn interpolated(initial: f64, points: &[(usize, f64)], frame: usize) -> f64 {
    let mut before = (-1.0, initial);
    for &(offset, value) in points {
        if offset >= frame {
            let (start, from) = before;
            let span = offset as f64 - start;
            return from + (value - from) * (frame as f64 - start) / span;
        }
        before = (offset as f64, value);
    }
    before.1
}
