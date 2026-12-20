use super::*;
use clack_extensions::note_ports::*;
use clack_plugin::events::event_types::{
    MidiEvent, MidiSysExEvent, NoteEndEvent, NoteOnEvent, ParamValueEvent,
};
use clack_plugin::events::{Match, Pckn};

impl PluginNotePortsImpl for MainThread<'_> {
    fn count(&self, input: bool) -> u32 {
        if input {
            crate::CLAP_EVENT_INPUTS
        } else if COUNTS.load(std::sync::atomic::Ordering::Relaxed) {
            u32::MAX
        } else {
            1 + u32::from(
                self.shared
                    .extra_port
                    .load(std::sync::atomic::Ordering::Relaxed),
            )
        }
    }
    fn get(&self, index: u32, input: bool, writer: &mut NotePortInfoWriter) {
        if !input && COUNTS.load(std::sync::atomic::Ordering::Relaxed) {
            writer.set(&NotePortInfo {
                id: ClapId::new(index),
                name: b"Count",
                supported_dialects: NoteDialects::empty(),
                preferred_dialect: None,
            });
            return;
        }
        let name: &[u8] = match (input, index) {
            (false, 0) => b"Notes out",
            (false, 1)
                if self
                    .shared
                    .extra_port
                    .load(std::sync::atomic::Ordering::Relaxed) =>
            {
                b"More notes out"
            }
            (true, 0)
                if self
                    .shared
                    .renamed
                    .load(std::sync::atomic::Ordering::Relaxed) =>
            {
                b"Renamed notes"
            }
            (true, 0) => b"Notes",
            (true, 1) => b"Octave notes",
            (true, 2) => b"Expressions",
            (true, 3) => b"MIDI 2.0",
            _ => return,
        };
        // The second input takes MIDI with MPE only, as MPE controllers' ports do, or CLAP notes
        // too in the `routing-mpe` bundle; the third takes CLAP notes only, the fourth MIDI 2.0
        // only, and the output sends all three.
        let mpe = MPE_VARIANT.load(std::sync::atomic::Ordering::Relaxed);
        let (supported_dialects, preferred_dialect) = match (input, index) {
            (true, 1) if mpe => (
                NoteDialects::CLAP | NoteDialects::MIDI_MPE,
                NoteDialect::MidiMpe,
            ),
            (true, 1) => (NoteDialects::MIDI_MPE, NoteDialect::MidiMpe),
            (true, 2) => (NoteDialects::CLAP, NoteDialect::Clap),
            (true, 3) => (NoteDialects::MIDI2, NoteDialect::Midi2),
            (false, _) => (
                NoteDialects::MIDI | NoteDialects::CLAP | NoteDialects::MIDI2,
                NoteDialect::Midi,
            ),
            _ => (NoteDialects::MIDI, NoteDialect::Midi),
        };
        writer.set(&NotePortInfo {
            id: ClapId::new(index),
            name,
            supported_dialects,
            preferred_dialect: Some(preferred_dialect),
        });
    }
}

/// Moves input events to output port 0. CLAP note events, note expressions and MIDI 2.0 packets
/// leave unchanged.
/// MIDI song position, clock, start, continue and stop, and the sustain and sostenuto pedals,
/// leave as they came; MIDI notes leave transposed by [`crate::transpose`], each note on with
/// controller `KEY_CONTROLLER` carrying its input key. System exclusive messages are echoed. With
/// the faults enabled, a note off on `LATE_KEY` leaves at the block's length with the note's end,
/// `MALFORMED` brings [`malformed`] events, `FLOOD` is echoed `FLOOD_EVENTS` times, and
/// `OVERSIZED` is echoed declaring `u32::MAX` bytes.
pub(super) fn route(input: &InputEvents, output: &mut OutputEvents, frames: u32) {
    let output_port = |pckn: Pckn| Pckn {
        port_index: Match::Specific(0),
        ..pckn
    };
    for event in input {
        match event.as_core_event() {
            Some(CoreEventSpace::NoteOn(on)) => {
                let _ = output.try_push(on.with_pckn(output_port(on.pckn())));
            }
            Some(CoreEventSpace::NoteOff(off)) => {
                let _ = output.try_push(off.with_pckn(output_port(off.pckn())));
            }
            Some(CoreEventSpace::NoteExpression(expression)) => {
                let _ = output.try_push(expression.with_pckn(output_port(expression.pckn())));
            }
            Some(CoreEventSpace::NoteChoke(choke)) => {
                let _ = output.try_push(choke.with_pckn(output_port(choke.pckn())));
            }
            Some(CoreEventSpace::Midi2(packet)) => {
                let _ = output.try_push(packet.with_port_index(0));
            }
            Some(CoreEventSpace::Midi(midi)) => {
                let time = midi.header().time();
                let [status, key, velocity] = midi.data();
                if matches!(status, 0xF2 | 0xF8 | 0xFA..=0xFC)
                    || (status & 0xF0 == 0xB0 && matches!(key, crate::SUSTAIN | crate::SOSTENUTO))
                {
                    let _ = output.try_push(MidiEvent::new(time, 0, midi.data()));
                    continue;
                }
                if matches!(status & 0xF0, 0x80 | 0x90) {
                    let port = usize::from(midi.port_index());
                    let note = [status, crate::transpose(port, key), velocity];
                    if status & 0xF0 == 0x80
                        && key == crate::LATE_KEY
                        && FAULTS.load(std::sync::atomic::Ordering::Relaxed)
                    {
                        let channel = u16::from(status & 0x0F);
                        let end = Pckn::new(0u16, channel, u16::from(note[1]), Match::All);
                        let _ = output.try_push(MidiEvent::new(frames, 0, note));
                        let _ = output.try_push(NoteEndEvent::new(frames, end));
                        continue;
                    }
                    let _ = output.try_push(MidiEvent::new(time, 0, note));
                    if status & 0xF0 == 0x90 && velocity > 0 {
                        let channel = status & 0x0F;
                        let controller = [0xB0 | channel, crate::KEY_CONTROLLER, key];
                        let _ = output.try_push(MidiEvent::new(time, 0, controller));
                    }
                }
            }
            Some(CoreEventSpace::MidiSysEx(sysex)) => {
                // SAFETY: the host's buffer is valid during this process call, and the host
                // copies it as it takes the output event.
                let bytes = unsafe { sysex.data() };
                if bytes == crate::MALFORMED && FAULTS.load(std::sync::atomic::Ordering::Relaxed) {
                    malformed(output, sysex.header().time());
                    continue;
                }
                // SAFETY: `bytes` is the host's buffer, valid until the host copies the output
                // event.
                let mut echo = unsafe { MidiSysExEvent::new(sysex.header().time(), 0, bytes) };
                if bytes == crate::OVERSIZED && FAULTS.load(std::sync::atomic::Ordering::Relaxed) {
                    // SAFETY: a size past the buffer is the fault; a host that compares it with
                    // the block's budget first does not read it.
                    unsafe { echo.as_raw_mut() }.size = u32::MAX;
                }
                let copies =
                    if bytes == crate::FLOOD && FAULTS.load(std::sync::atomic::Ordering::Relaxed) {
                        crate::FLOOD_EVENTS
                    } else {
                        1
                    };
                for _ in 0..copies {
                    let _ = output.try_push(echo);
                }
            }
            _ => {}
        }
    }
}

/// A note on and a parameter value whose headers give only the header's size, as a plugin that
/// fills in the size wrongly sends them.
fn malformed(output: &mut OutputEvents, time: u32) {
    let header = size_of::<clack_plugin::events::EventHeader>() as u32;
    let mut on = NoteOnEvent::new(time, Pckn::new(0u16, 0u16, 60u16, 1u32), 1.0);
    let mut value = ParamValueEvent::new(time, ClapId::new(0), Pckn::match_all(), 0.5);
    // SAFETY: the events stay whole; only the size the host reads from them is wrong.
    unsafe {
        on.raw_header_mut().size = header;
        value.raw_header_mut().size = header;
    }
    let _ = output.try_push(on);
    let _ = output.try_push(value);
}
