//! The MIDI ports `plughost run` plays from and to: messages from the input port go to the chain's
//! event input in the quantum after the one they arrived in, at the offset where they arrived, and
//! the chain's output events go to the output port as the device plays the frame each is at.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use plughost::{Event, Events};
use plughost_device::{
    MidiInput, MidiOutput, MidiReceiver, MidiSender, PortChange, frame_time, quantum_offset,
};

use crate::ToolError;

/// The ports the run opened, on the control thread's side.
pub(crate) struct Ports {
    input: Option<MidiInput>,
    input_lost: Arc<AtomicBool>,
    output: Option<MidiOutput>,
}

/// The audio callback's side of the ports.
pub(crate) struct Midi {
    receiver: Option<MidiReceiver>,
    input_lost: Arc<AtomicBool>,
    sender: Option<MidiSender>,
    /// When the previous quantum started, which places the messages the next one takes.
    previous: Option<Instant>,
}

impl Ports {
    /// Opens the input and output ports named, if any.
    pub(crate) fn open(
        input: Option<&str>,
        output: Option<&str>,
    ) -> Result<(Ports, Midi), ToolError> {
        let (input, receiver) = match input {
            Some(name) => {
                let (input, receiver) = MidiInput::open(name).map_err(|error| {
                    ToolError::new("could not open the MIDI input port", &error)
                })?;
                (Some(input), Some(receiver))
            }
            None => (None, None),
        };
        let (output, sender) = match output {
            Some(name) => {
                let (output, sender) = MidiOutput::open(name).map_err(|error| {
                    ToolError::new("could not open the MIDI output port", &error)
                })?;
                (Some(output), Some(sender))
            }
            None => (None, None),
        };
        let ports = Ports {
            input,
            output,
            input_lost: Arc::new(AtomicBool::new(false)),
        };
        let midi = Midi {
            receiver,
            sender,
            input_lost: Arc::clone(&ports.input_lost),
            previous: None,
        };
        Ok((ports, midi))
    }

    /// Lines for people that say what the ports do.
    pub(crate) fn lines(&self) -> Vec<String> {
        let input = self.input.iter().map(|input| {
            format!(
                "playing MIDI from {:?}, a quantum after it arrives",
                input.port()
            )
        });
        let output = self.output.iter().map(|output| {
            format!(
                "sending the plugin's MIDI to {:?}, as the audio it comes with plays",
                output.port()
            )
        });
        input.chain(output).collect()
    }

    /// The ports' changes since the last look, as lines for people.
    pub(super) fn changes(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(input) = &self.input {
            while let Some(change) = input.next_change(Duration::ZERO) {
                if change == PortChange::Disconnected {
                    self.input_lost.store(true, Ordering::Relaxed);
                }
                lines.push(change_line("input", input.port(), change));
            }
        }
        if let Some(output) = &self.output {
            while let Some(change) = output.next_change(Duration::ZERO) {
                lines.push(change_line("output", output.port(), change));
            }
        }
        lines
    }

    /// Stops the messages of the audio stream that just ended.
    pub(super) fn release(&mut self) {
        if let Some(output) = &mut self.output {
            output.release_notes();
        }
    }

    /// The messages the ports dropped over the run, as lines for people; none when none were.
    pub(super) fn dropped(&self) -> Vec<String> {
        let input = self
            .input
            .iter()
            .filter(|input| input.dropped() > 0)
            .map(|input| {
                format!(
                    "{} MIDI messages from {:?} dropped: they came faster than the plugin took them",
                    input.dropped(),
                    input.port()
                )
            });
        let output = self
            .output
            .iter()
            .filter(|output| output.dropped() > 0)
            .map(|output| {
                format!(
                    "{} MIDI messages to {:?} dropped: they came faster than the port took them, or the port was away",
                    output.dropped(),
                    output.port()
                )
            });
        input.chain(output).collect()
    }
}

impl Drop for Ports {
    fn drop(&mut self) {
        // Closing a session can drop the player without an explicit stop.
        self.release();
    }
}

/// A port's change as a line for people.
fn change_line(direction: &str, port: &str, change: PortChange) -> String {
    let what = match change {
        PortChange::Disconnected => "disconnected",
        PortChange::Connected => "connected again",
        _ => "changed",
    };
    format!("MIDI {direction} {port:?} {what}")
}

impl Midi {
    /// Leaves out messages that arrived while nothing was playing.
    pub(super) fn restart(&mut self) {
        self.input_lost.store(false, Ordering::Relaxed);
        self.discard_before(Instant::now());
    }

    fn discard_before(&mut self, start: Instant) {
        self.previous = None;
        if let Some(receiver) = &mut self.receiver {
            while receiver.pop_before(start).is_some() {}
        }
    }

    /// The keyboard has gone, so the chain must let go of its keys without waiting for note offs.
    pub(super) fn lost_input(&mut self, start: Instant) -> bool {
        if self.input_lost.load(Ordering::Relaxed) && self.input_lost.swap(false, Ordering::Relaxed)
        {
            self.discard_before(start);
            return true;
        }
        false
    }

    /// Adds the messages that arrived before the quantum that starts at `start` to `events`, at
    /// their offsets in it. Messages the chain cannot take, such as active sensing, are left out,
    /// as are those beyond the room `events` has.
    pub(super) fn take(
        &mut self,
        start: Instant,
        quantum: usize,
        sample_rate: f64,
        events: &mut Events,
    ) {
        let previous = self.previous.replace(start);
        let Some(receiver) = &mut self.receiver else {
            return;
        };
        while let Some(message) = receiver.pop_before(start) {
            let offset = previous.map_or(0, |previous| {
                quantum_offset(message.arrival(), previous, quantum, sample_rate)
            });
            let mut bytes = [0; 3];
            bytes[..message.bytes().len()].copy_from_slice(message.bytes());
            let event = Event::midi(offset, bytes).with_live(true);
            if event.is_valid() {
                let _ = events.push(event);
            }
        }
    }

    /// Gives the output port the `events` the chain gave with a block whose first frame plays at
    /// `plays`. Events without a MIDI 1.0 form of three bytes or fewer, system exclusive messages,
    /// expressions other than pressure and packets that translate to no single message, are left
    /// out.
    pub(super) fn give(&mut self, plays: Instant, sample_rate: f64, events: &Events) {
        let Some(sender) = &mut self.sender else {
            return;
        };
        for (time, bytes) in due(plays, sample_rate, events) {
            sender.send(time, &bytes[..length(bytes[0])]);
        }
    }
}

impl Midi {
    /// Ends the notes the output port was sent, on every channel, at `time`.
    pub(super) fn release(&mut self, time: Instant) {
        /// The controller that ends all notes.
        const ALL_NOTES_OFF: u8 = 123;
        if let Some(sender) = &mut self.sender {
            for channel in 0..16 {
                sender.send(time, &[0xB0 | channel, ALL_NOTES_OFF, 0]);
            }
        }
    }
}

/// The MIDI 1.0 messages of `events`, each due when its frame of the block plays, whose first does
/// at `plays`.
fn due(
    plays: Instant,
    sample_rate: f64,
    events: &Events,
) -> impl Iterator<Item = (Instant, [u8; 3])> {
    events.iter().filter_map(move |event| {
        let bytes = event.data.to_midi()?;
        Some((frame_time(plays, event.offset, sample_rate), bytes))
    })
}

/// The length of the MIDI 1.0 message `status` begins, as [`plughost::EventData::to_midi`] gives
/// it.
fn length(status: u8) -> usize {
    match status {
        0xC0..=0xDF => 2,
        0xF8..=0xFF => 1,
        _ => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_due_as_its_frame_plays() {
        let mut events = Events::for_block();
        for offset in [0, 480] {
            events.push(Event::note_on(offset, 0, 60, 100)).unwrap();
        }
        let plays = Instant::now();
        let times: Vec<Instant> = (due(plays, 48_000.0, &events).map(|(time, _)| time)).collect();
        assert_eq!(times, [plays, plays + Duration::from_millis(10)]);
    }

    #[test]
    fn a_message_s_length_follows_its_status() {
        for (event, bytes) in [
            (Event::note_on(0, 1, 60, 100), &[0x91, 60, 100][..]),
            (Event::midi(0, [0xC2, 5, 0]), &[0xC2, 5]),
            (Event::midi(0, [0xD0, 7, 0]), &[0xD0, 7]),
            (Event::midi(0, [0xE0, 0, 64]), &[0xE0, 0, 64]),
            (Event::midi(0, [0xF2, 1, 2]), &[0xF2, 1, 2]),
            (Event::midi(0, [0xFA, 0, 0]), &[0xFA]),
        ] {
            let midi = event.data.to_midi().unwrap();
            assert_eq!(&midi[..length(midi[0])], bytes);
        }
    }
}
