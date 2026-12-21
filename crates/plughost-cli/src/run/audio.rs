//! What `plughost run` plays into the chain, and the device callback that plays it. A WAV file is
//! read and converted to the device's rate before the stream starts, so the callback only copies.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use plughost::{
    BlockContext, Event, Events, FallbackReason, Layout, RealtimeEndpoint, RealtimeOutput,
    Transport,
};

use super::Wake;
use super::histogram::Histogram;
use super::midi::Midi;
use crate::ToolError;
use crate::errors::INPUT_FILE;

/// The tone effects hear without a file, and the instruments' note.
const PITCH: f64 = 220.0;
const KEY: u8 = 57;
/// The channels the callback passes the chain, in each direction: the most any layout has.
const MOST_CHANNELS: usize = 25;
const _: () = {
    let mut index = 0;
    while index < Layout::ALL.len() {
        assert!(Layout::ALL[index].channels() <= MOST_CHANNELS);
        index += 1;
    }
};

/// The chain's input: a file looped, a tone, or for an instrument a note held one second of every
/// two, or nothing but what a MIDI input port plays.
pub(super) enum Source {
    File {
        audio: Vec<Vec<f32>>,
        position: usize,
    },
    Tone,
    Note,
    Played,
}

/// The file's audio at `sample_rate` on `channels` channels: a channel the file lacks repeats its
/// last one. A file without a frame is refused, as the callback loops at least one.
pub(super) fn read_wav(
    path: &Path,
    channels: usize,
    sample_rate: u32,
) -> Result<Vec<Vec<f32>>, ToolError> {
    let audio = plughost::file::read_wav(path, sample_rate)
        .map_err(|error| ToolError::new(INPUT_FILE, &error))?;
    if audio.first().is_none_or(Vec::is_empty) {
        return Err(ToolError::message(format!(
            "the input file has no audio to play: {}",
            path.display()
        )));
    }
    Ok((0..channels)
        .map(|channel| audio[channel.min(audio.len() - 1)].clone())
        .collect())
}

/// The audio callback's state, all reserved before the stream starts: the endpoint, the quantum
/// it played last, the input it is fed, and the processing times of the quanta it played.
pub(super) struct Callback {
    pub endpoint: RealtimeEndpoint,
    pub processed: Arc<Histogram>,
    /// Frames per quantum: each endpoint call processes one.
    pub quantum: usize,
    pub sample_rate: f64,
    pub source: Source,
    /// The chain's output channels, of which the device plays as many as it has.
    pub output: Vec<Vec<f32>>,
    /// Frames of `output` already given to the device.
    pub played: usize,
    /// The chain's input channels; none for an instrument.
    pub input: Vec<Vec<f32>>,
    /// Quanta processed, which time the tone and the notes.
    pub quanta: u64,
    /// The quantum's notes and the events the chain produced, in room reserved up front.
    pub notes: Events,
    pub produced: Events,
    /// The transport at the next quantum: playing, from the first frame on.
    pub transport: Transport,
    /// The MIDI ports' messages in and out.
    pub midi: Midi,
    /// Tells the control loop when the endpoint asks to be resynchronized.
    pub resync: ResyncSignal,
}

/// Wakes the control loop once each time the endpoint starts playing its fallback until it is
/// resynchronized, which it does not do on its own. The channel is bounded and never waited on, as
/// the audio thread must not wait: when it is full, the loop's next check resynchronizes.
pub(super) struct ResyncSignal {
    wake: SyncSender<Wake>,
    asking: bool,
}

impl ResyncSignal {
    pub(super) fn new(wake: SyncSender<Wake>) -> ResyncSignal {
        ResyncSignal {
            wake,
            asking: false,
        }
    }

    /// Notes whether a callback played the fallback for want of a resynchronization.
    fn played(&mut self, resync: bool) {
        if resync && !self.asking {
            let _ = self.wake.try_send(Wake::Resync);
        }
        self.asking = resync;
    }
}

impl Callback {
    /// A callback of quanta of `quantum` frames at `sample_rate`, for a chain whose main output is
    /// in `layout`, and its input too unless the source is an instrument's, which records the
    /// quanta it `processed` and gives the control loop its `resync` requests.
    pub(super) fn new(
        endpoint: RealtimeEndpoint,
        (processed, resync): (Arc<Histogram>, ResyncSignal),
        (quantum, sample_rate): (usize, f64),
        layout: Layout,
        source: Source,
        transport: Transport,
        midi: Midi,
    ) -> Callback {
        let inputs = if matches!(source, Source::Note | Source::Played) {
            0
        } else {
            layout.channels()
        };
        Callback {
            endpoint,
            processed,
            quantum,
            sample_rate,
            source,
            output: vec![vec![0.0; quantum]; layout.channels()],
            played: quantum,
            input: vec![vec![0.0; quantum]; inputs],
            quanta: 0,
            notes: Events::for_block(),
            produced: Events::for_block(),
            transport,
            midi,
            resync,
        }
    }

    /// Fills an interleaved device buffer of `channels` channels, from a callback that started at
    /// `start`, with the chain's first output channels and silence on any channels past them. A
    /// quantum that starts within the buffer starts as many frames after `start`.
    pub(super) fn fill(&mut self, data: &mut [f32], channels: usize, start: Instant) {
        for (index, frame) in data.chunks_mut(channels).enumerate() {
            if self.played == self.quantum {
                let after = Duration::from_secs_f64(index as f64 / self.sample_rate);
                self.next(start + after);
            }
            for (channel, sample) in frame.iter_mut().enumerate() {
                *sample = self
                    .output
                    .get(channel)
                    .map_or(0.0, |output| output[self.played]);
            }
            self.played += 1;
        }
    }

    /// Fills the next quantum's input from the source.
    fn feed(&mut self) {
        let start = self.quanta * self.quantum as u64;
        match &mut self.source {
            Source::File { audio, position } => {
                let length = audio[0].len();
                for frame in 0..self.quantum {
                    for (input, channel) in self.input.iter_mut().zip(audio.iter()) {
                        input[frame] = channel[*position];
                    }
                    *position = (*position + 1) % length;
                }
            }
            Source::Tone => {
                if let Some((first, others)) = self.input.split_first_mut() {
                    for (frame, sample) in first.iter_mut().enumerate() {
                        let time = (start + frame as u64) as f64 / self.sample_rate;
                        *sample = 0.1 * (time * PITCH * std::f64::consts::TAU).sin() as f32;
                    }
                    for other in others {
                        other.copy_from_slice(first);
                    }
                }
            }
            Source::Played => {}
            Source::Note => {
                let second = quanta_per_second(self.sample_rate, self.quantum);
                let note = match self.quanta % (2 * second) {
                    0 => Some(Event::note_on(0, 0, KEY, 100)),
                    phase if phase == second => Some(Event::note_off(0, 0, KEY, 0)),
                    _ => None,
                };
                if let Some(note) = note {
                    // The notes have room for a block's events, and a quantum has one.
                    let _ = self.notes.push(note);
                }
            }
        }
    }

    /// Processes the next quantum, which starts at `start`.
    fn next(&mut self, start: Instant) {
        self.notes.clear();
        self.feed();
        self.midi
            .take(start, self.quantum, self.sample_rate, &mut self.notes);
        // The channels go to the chain as slices on the stack, so that nothing allocates.
        let input: [&[f32]; MOST_CHANNELS] =
            std::array::from_fn(|channel| self.input.get(channel).map_or(&[][..], Vec::as_slice));
        let inputs = self.input.len().min(MOST_CHANNELS);
        let outputs = self.output.len().min(MOST_CHANNELS);
        let mut channels = self.output.iter_mut();
        let mut output: [&mut [f32]; MOST_CHANNELS] =
            std::array::from_fn(|_| channels.next().map_or(&mut [][..], Vec::as_mut_slice));
        let played = self.endpoint.process_audio_f32(
            &BlockContext::new(self.quantum).with_transport(self.transport),
            &input[..inputs],
            &mut output[..outputs],
            &[],
            &self.notes,
            &mut self.produced,
        );
        self.resync.played(matches!(
            played,
            Ok(RealtimeOutput::Fallback(FallbackReason::Resync))
        ));
        // Invalid buffers leave the output as it was; play silence instead.
        if played.is_err() {
            for channel in &mut self.output {
                channel.fill(0.0);
            }
        } else {
            self.midi
                .give(start, self.quantum, self.sample_rate, &self.produced);
        }
        if let Some(processing) = self.endpoint.last_processing() {
            self.processed.record(processing);
        }
        // A transport that would leave the range plugins can represent, after many years of
        // playing, stays at its last position.
        if let Ok(next) = self.transport.advanced(self.quantum, self.sample_rate) {
            self.transport = next;
        }
        self.quanta += 1;
        self.played = 0;
    }
}

/// The whole quanta of `quantum` frames in a second at `sample_rate`, and at least one, so that a
/// device rate below the quantum still times the note.
fn quanta_per_second(sample_rate: f64, quantum: usize) -> u64 {
    ((sample_rate / quantum as f64) as u64).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quantum_longer_than_a_second_still_times_the_note() {
        assert_eq!(quanta_per_second(4_000.0, 8_192), 1);
    }

    #[test]
    fn the_control_loop_is_woken_once_each_time_a_resynchronization_is_asked() {
        let (wake, wakes) = std::sync::mpsc::sync_channel(8);
        let mut signal = ResyncSignal::new(wake);
        for resync in [false, true, true, true, false, true] {
            signal.played(resync);
        }
        assert_eq!(wakes.try_iter().collect::<Vec<_>>(), [Wake::Resync; 2]);
    }

    #[test]
    fn an_input_file_without_frames_is_refused() {
        let file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        hound::WavWriter::create(file.path(), spec)
            .unwrap()
            .finalize()
            .unwrap();
        assert!(read_wav(file.path(), 2, 48_000).is_err());
    }
}
