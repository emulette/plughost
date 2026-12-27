//! Owned, bounded standard input events; Clack supplies the native list callbacks.
use super::parameter_cache::Target;
use super::*;
use clack_host::events::event_types::{
    Midi2Event, MidiSysExEvent, NoteChokeEvent, NoteExpressionEvent, NoteExpressionType,
    ParamModEvent,
};
use clack_host::events::io::InputEventBuffer;
use clack_host::events::{Event as _, EventFlags, UnknownEvent};
use plughost_core::internal::{Midi1, SYSEX_PACKET_BYTES, ToMidi2, to_midi1, to_note_event};
use plughost_core::{EventData, ExpressionKind};

// Pending control edits and the current block each have their own bounded input budget: its
// events, and the packets past the first that its system exclusive bytes take on a port that
// takes them as MIDI 2.0 alone.
const CAPACITY: usize = 2
    * (plughost_core::MAX_BLOCK_EVENTS
        + plughost_core::MAX_BLOCK_SYSEX_BYTES.div_ceil(SYSEX_PACKET_BYTES));
/// Room for the system exclusive messages packets translate to: a packet holds at most six
/// bytes, eight with F0 and F7, and a block at most `MAX_BLOCK_EVENTS` packets.
const PACKET_SYSEX_BYTES: usize = (SYSEX_PACKET_BYTES + 2) * plughost_core::MAX_BLOCK_EVENTS;

enum NativeEvent {
    Parameter(ParamValueEvent),
    Modulation(ParamModEvent),
    NoteOn(NoteOnEvent),
    NoteOff(NoteOffEvent),
    Choke(NoteChokeEvent),
    Expression(NoteExpressionEvent),
    Midi(ClapMidiEvent),
    /// Points into the block's input events, which outlive the process call, or into the
    /// buffer's own bytes.
    SysEx(MidiSysExEvent),
    Midi2(Midi2Event),
}
impl NativeEvent {
    fn mark_live(&mut self) {
        let flags = EventFlags::IS_LIVE;
        match self {
            Self::Parameter(event) => event.set_flags(flags),
            Self::Modulation(event) => event.set_flags(flags),
            Self::NoteOn(event) => event.set_flags(flags),
            Self::NoteOff(event) => event.set_flags(flags),
            Self::Choke(event) => event.set_flags(flags),
            Self::Expression(event) => event.set_flags(flags),
            Self::Midi(event) => event.set_flags(flags),
            Self::SysEx(event) => event.set_flags(flags),
            Self::Midi2(event) => event.set_flags(flags),
        }
    }

    fn unknown(&self) -> &UnknownEvent {
        match self {
            Self::Parameter(event) => event.as_unknown(),
            Self::Modulation(event) => event.as_unknown(),
            Self::NoteOn(event) => event.as_unknown(),
            Self::NoteOff(event) => event.as_unknown(),
            Self::Choke(event) => event.as_unknown(),
            Self::Expression(event) => event.as_unknown(),
            Self::Midi(event) => event.as_unknown(),
            Self::SysEx(event) => event.as_unknown(),
            Self::Midi2(event) => event.as_unknown(),
        }
    }
}

/// CLAP's channel and key wildcards are independent. The port is the one the route selects.
fn address(port: u16, channel: u8, key: u8, id: Option<u32>) -> Pckn {
    let part = |number| {
        if number == plughost_core::Note::ANY {
            Match::All
        } else {
            Match::Specific(u16::from(number))
        }
    };
    Pckn::new(
        port,
        part(channel),
        part(key),
        id.map_or(Match::All, Match::Specific),
    )
}

/// The CLAP expression of a portable one.
fn expression_type(kind: ExpressionKind) -> Option<NoteExpressionType> {
    Some(match kind {
        ExpressionKind::Volume => NoteExpressionType::Volume,
        ExpressionKind::Pan => NoteExpressionType::Pan,
        ExpressionKind::Tuning => NoteExpressionType::Tuning,
        ExpressionKind::Vibrato => NoteExpressionType::Vibrato,
        ExpressionKind::Expression => NoteExpressionType::Expression,
        ExpressionKind::Brightness => NoteExpressionType::Brightness,
        ExpressionKind::Pressure => NoteExpressionType::Pressure,
        _ => return None,
    })
}

/// Whether a port with `dialects` gets MPE as CLAP notes with IDs and note expressions while MPE
/// is on: one that takes CLAP notes but not MIDI with MPE.
pub(super) fn expresses_mpe(dialects: NoteDialects) -> bool {
    dialects.supports(NoteDialect::Clap) && !dialects.supports(NoteDialect::MidiMpe)
}

pub(super) struct InputBuffer {
    events: Vec<(usize, NativeEvent)>,
    /// Per input port, the translation of events to MIDI 2.0 for a port that takes them in no
    /// other form, as of the last block the plugin processed.
    midi2: Vec<ToMidi2>,
    /// The translations as the block being queued changes them, which become `midi2` once the
    /// plugin processed it ([`Self::begin`], [`Self::commit`]).
    staged: Vec<ToMidi2>,
    /// The system exclusive messages packets of the block translate to, which its events point
    /// into. It never grows past the room reserved, so the pointers stay valid.
    sysex: Vec<u8>,
}
impl InputBuffer {
    /// A buffer for a plugin with `ports` note input ports.
    pub(super) fn new(ports: usize) -> Result<Self, ClapError> {
        let mut events = Vec::new();
        events
            .try_reserve_exact(CAPACITY)
            .map_err(|_| ClapError::EventStorage)?;
        let mut sysex = Vec::new();
        sysex
            .try_reserve_exact(PACKET_SYSEX_BYTES)
            .map_err(|_| ClapError::EventStorage)?;
        let mut midi2 = Vec::new();
        midi2
            .try_reserve_exact(ports)
            .map_err(|_| ClapError::EventStorage)?;
        midi2.resize_with(ports, ToMidi2::default);
        let mut staged = Vec::new();
        staged
            .try_reserve_exact(ports)
            .map_err(|_| ClapError::EventStorage)?;
        staged.resize_with(ports, ToMidi2::default);
        Ok(Self {
            events,
            midi2,
            staged,
            sysex,
        })
    }
    pub(super) fn clear(&mut self) {
        self.events.clear();
        self.sysex.clear();
    }
    /// Forgets the controller selections and banks translation keeps, as a reset does.
    pub(super) fn reset(&mut self) {
        self.midi2.iter_mut().for_each(ToMidi2::clear);
        self.staged.iter_mut().for_each(ToMidi2::clear);
    }
    /// Starts a block's translation from the state of the last block the plugin processed, so
    /// that a block refused or failed changes nothing.
    pub(super) fn begin(&mut self) {
        self.staged.clone_from_slice(&self.midi2);
    }
    /// Keeps the translation state of the block the plugin processed.
    pub(super) fn commit(&mut self) {
        self.midi2.clone_from_slice(&self.staged);
    }
    /// How many more events the buffer takes without allocating.
    pub(super) fn room(&self) -> usize {
        CAPACITY - self.events.len()
    }
    fn push(&mut self, event: NativeEvent) {
        self.events.push((self.events.len(), event));
    }
    pub(super) fn parameter(&mut self, offset: u32, target: Target, value: f64) {
        self.push(NativeEvent::Parameter(target.value(
            offset,
            Pckn::match_all(),
            value,
        )));
    }
    /// Queues a modulation of `target` by `amount`, in plain units, for every note.
    pub(super) fn modulation(&mut self, offset: u32, target: Target, amount: f64) {
        self.push(NativeEvent::Modulation(target.modulation(
            offset,
            Pckn::match_all(),
            amount,
        )));
    }
    /// Queues `change`, a note parameter event, as a value or a modulation of `target` by `plain`,
    /// for the notes it addresses on its port.
    pub(super) fn note_parameter(
        &mut self,
        event: &plughost_core::Event,
        target: Target,
        plain: f64,
    ) {
        let EventData::NoteParameter(change) = event.data else {
            return;
        };
        let pckn = address(
            event.port as u16,
            change.channel,
            change.key,
            change.note_id,
        );
        let time = event.offset as u32;
        let mut native = if change.modulation {
            NativeEvent::Modulation(target.modulation(time, pckn, plain))
        } else {
            NativeEvent::Parameter(target.value(time, pckn, plain))
        };
        if event.live {
            native.mark_live();
        }
        self.push(native);
    }
    /// How many native events [`Self::note`] makes of `event` on a port with `dialects`, at most.
    pub(super) fn needed(event: &plughost_core::Event, dialects: NoteDialects) -> usize {
        let midi2 = dialects.supports(NoteDialect::Midi2);
        match event.data {
            EventData::Ump(words) if !midi2 => {
                let mut count = 0;
                to_midi1(&words, |_| count += 1);
                count.max(1)
            }
            EventData::SysEx(bytes) if midi2 && !dialects.supports(NoteDialect::Midi) => bytes
                .len()
                .saturating_sub(2)
                .div_ceil(SYSEX_PACKET_BYTES)
                .max(1),
            _ => 1,
        }
    }
    /// Queues `event` for its port, whose dialects decide the native form, and returns whether
    /// it was delivered. Ports that take MIDI 2.0 get packets as they are. Ports that take the
    /// CLAP dialect get notes and expressions as CLAP note and note expression events, and MIDI
    /// notes as CLAP notes too, as well as MIDI poly pressure as pressure when they take no MIDI;
    /// ports that take MIDI or MIDI with MPE get the other channel messages, and the MIDI 1.0
    /// form of notes and pressure where they have no CLAP dialect nor MIDI 2.0, and the system
    /// messages. System exclusive data goes to ports that take MIDI. What a port takes in none
    /// of these forms, it gets as MIDI 2.0 when it takes that. A packet of group 0 reaches a port
    /// without MIDI 2.0 as the note event or the MIDI 1.0 messages it translates to. The rest
    /// are not delivered, and note parameters are queued apart ([`Self::note_parameter`]). A
    /// system exclusive event refers to the bytes of the `Events` holding `event`, or to the
    /// buffer's own, which the process call reading the buffer must not outlive.
    pub(super) fn note(&mut self, event: &plughost_core::Event, dialects: NoteDialects) -> bool {
        let first = self.events.len();
        let delivered = self.encode(event, dialects);
        // Translation may split one performance event into several messages.
        if event.live {
            for (_, native) in &mut self.events[first..] {
                native.mark_live();
            }
        }
        delivered
    }
    fn encode(&mut self, event: &plughost_core::Event, dialects: NoteDialects) -> bool {
        let midi2 = dialects.supports(NoteDialect::Midi2);
        let time = event.offset as u32;
        let port = event.port as u16;
        match event.data {
            EventData::Ump(words) if midi2 => {
                self.push(NativeEvent::Midi2(Midi2Event::new(time, port, words)));
                return true;
            }
            EventData::Ump(words) => return self.packet(event, words, dialects),
            EventData::NoteParameter(_) => return false,
            // Notes keep more of their velocity and expressions as MIDI 2.0 than as MIDI 1.0.
            EventData::NoteOn(_)
            | EventData::NoteOff(_)
            | EventData::Choke(_)
            | EventData::Expression(_)
                if midi2 && !dialects.supports(NoteDialect::Clap) =>
            {
                return self.translated(event);
            }
            _ => {}
        }
        self.native(event, dialects) || (midi2 && self.translated(event))
    }
    /// Queues the MIDI 2.0 form of `event` for its port.
    fn translated(&mut self, event: &plughost_core::Event) -> bool {
        let Some(translator) = self.staged.get_mut(event.port) else {
            return false;
        };
        let (time, port) = (event.offset as u32, event.port as u16);
        let events = &mut self.events;
        translator.translate(&event.data, |words| {
            let native = NativeEvent::Midi2(Midi2Event::new(time, port, words));
            events.push((events.len(), native));
        })
    }
    /// Queues what packet `words` of group 0 translates to for a port without MIDI 2.0: the note
    /// event of a per-note message for a port that takes CLAP notes, or else its MIDI 1.0
    /// messages, as [`Self::native`] takes them.
    fn packet(
        &mut self,
        event: &plughost_core::Event,
        words: [u32; 4],
        dialects: NoteDialects,
    ) -> bool {
        if dialects.supports(NoteDialect::Clap)
            && let Some(data) = to_note_event(&words)
        {
            return self.native(
                &plughost_core::Event::new(event.offset, data).on_port(event.port),
                dialects,
            );
        }
        let mut delivered = false;
        to_midi1(&words, |message| match message {
            Midi1::Message(bytes) => {
                let midi = plughost_core::Event::midi(event.offset, bytes).on_port(event.port);
                delivered |= self.native(&midi, dialects);
            }
            Midi1::SysEx(bytes) => {
                let start = self.sysex.len();
                if dialects.supports(NoteDialect::Midi) && bytes.len() <= PACKET_SYSEX_BYTES - start
                {
                    self.sysex.extend_from_slice(bytes);
                    // SAFETY: the bytes stay in this buffer, which never grows past its room and
                    // is cleared only before the next block's events are queued.
                    let sysex = unsafe {
                        MidiSysExEvent::new(
                            event.offset as u32,
                            event.port as u16,
                            &self.sysex[start..],
                        )
                    };
                    self.push(NativeEvent::SysEx(sysex));
                    delivered = true;
                }
            }
        });
        delivered
    }
    /// Queues `event` in the forms of the CLAP and MIDI 1.0 dialects, and returns whether the
    /// port took it in one of them.
    fn native(&mut self, event: &plughost_core::Event, dialects: NoteDialects) -> bool {
        let time = event.offset as u32;
        let port = event.port as u16;
        let pckn = |channel, key, id| address(port, channel, key, id);
        let clap_notes = dialects.supports(NoteDialect::Clap);
        let midi = dialects.supports(NoteDialect::Midi) || dialects.supports(NoteDialect::MidiMpe);
        match &event.data {
            EventData::SysEx(bytes) => {
                if dialects.supports(NoteDialect::Midi) {
                    // SAFETY: the bytes belong to the caller's `Events`, which outlives the process
                    // call that reads the buffer; the next call clears the buffer before use.
                    let sysex = unsafe { MidiSysExEvent::new(time, port, bytes) };
                    self.push(NativeEvent::SysEx(sysex));
                    return true;
                }
                return false;
            }
            EventData::NoteOn(note) if clap_notes => {
                let pckn = pckn(note.channel, note.key, note.id);
                self.push(NativeEvent::NoteOn(NoteOnEvent::new(
                    time,
                    pckn,
                    note.velocity,
                )));
                return true;
            }
            EventData::NoteOff(note) if clap_notes => {
                let pckn = pckn(note.channel, note.key, note.id);
                self.push(NativeEvent::NoteOff(NoteOffEvent::new(
                    time,
                    pckn,
                    note.velocity,
                )));
                return true;
            }
            EventData::Choke(note) if clap_notes => {
                let pckn = pckn(note.channel, note.key, note.id);
                self.push(NativeEvent::Choke(NoteChokeEvent::new(time, pckn)));
                return true;
            }
            EventData::Expression(expression) if clap_notes => {
                let Some(kind) = expression_type(expression.kind) else {
                    return false;
                };
                let pckn = pckn(expression.channel, expression.key, expression.id);
                self.push(NativeEvent::Expression(NoteExpressionEvent::new(
                    time,
                    pckn,
                    kind,
                    expression.value,
                )));
                return true;
            }
            _ => {}
        }
        match event.message() {
            Some(Message::NoteOn {
                channel,
                key,
                velocity,
            }) if clap_notes => {
                self.push(NativeEvent::NoteOn(NoteOnEvent::new(
                    time,
                    pckn(channel, key, None),
                    f64::from(velocity) / 127.0,
                )));
            }
            Some(Message::NoteOff {
                channel,
                key,
                velocity,
            }) if clap_notes => {
                self.push(NativeEvent::NoteOff(NoteOffEvent::new(
                    time,
                    pckn(channel, key, None),
                    f64::from(velocity) / 127.0,
                )));
            }
            Some(Message::PolyPressure {
                channel,
                key,
                pressure,
            }) if clap_notes && !midi => {
                self.push(NativeEvent::Expression(NoteExpressionEvent::new(
                    time,
                    pckn(channel, key, None),
                    NoteExpressionType::Pressure,
                    f64::from(pressure) / 127.0,
                )));
            }
            _ if midi => {
                let Some(data) = event.data.to_midi() else {
                    return false;
                };
                self.push(NativeEvent::Midi(ClapMidiEvent::new(time, port, data)));
            }
            _ => return false,
        }
        true
    }
    /// Whether [`Self::note`] drops `event` as a MIDI system message on a port with `dialects`:
    /// only the MIDI dialects, and MIDI 2.0, carry them.
    pub(super) fn drops_system_message(
        event: &plughost_core::Event,
        dialects: NoteDialects,
    ) -> bool {
        let midi = dialects.supports(NoteDialect::Midi)
            || dialects.supports(NoteDialect::MidiMpe)
            || dialects.supports(NoteDialect::Midi2);
        !midi && matches!(event.data, EventData::Midi([0xF0..=0xFF, _, _]))
    }
    pub(super) fn sort(&mut self) {
        // Insertion order breaks ties, preserving pending edits, automation, then MIDI at a time.
        self.events
            .sort_unstable_by_key(|(order, event)| (event.unknown().header().time(), *order));
    }
}
impl InputEventBuffer for InputBuffer {
    fn len(&self) -> u32 {
        let _audit = plughost_core::audit::callback();
        self.events.len() as u32
    }
    fn get(&self, index: u32) -> Option<&UnknownEvent> {
        let _audit = plughost_core::audit::callback();
        self.events
            .get(index as usize)
            .map(|(_, event)| event.unknown())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clack_host::events::spaces::CoreEventSpace;
    use plughost_core::{Event, Note, NoteExpression};

    #[test]
    fn ordered_native_events_keep_duplicate_edits_and_note_off_after_note_on() {
        let mut input = InputBuffer::new(2).unwrap();
        input.parameter(0, Target::without_cookie(ClapId::new(7)), 0.25);
        input.parameter(2, Target::without_cookie(ClapId::new(7)), 0.5);
        input.parameter(2, Target::without_cookie(ClapId::new(7)), 0.75);
        input.note(&Event::note_on(1, 0, 60, 127), NoteDialects::CLAP);
        input.note(&Event::note_off(1, 0, 60, 0), NoteDialects::CLAP);
        input.note(&Event::midi(2, [0xb0, 1, 64]), NoteDialects::MIDI);
        input.sort();
        let events = InputEvents::from_buffer(&input);
        let times: Vec<_> = events.iter().map(|e| e.header().time()).collect();
        assert_eq!(times, [0, 1, 1, 2, 2, 2]);
        assert!(matches!(
            input.get(1).unwrap().as_core_event(),
            Some(CoreEventSpace::NoteOn(_))
        ));
        assert!(matches!(
            input.get(2).unwrap().as_core_event(),
            Some(CoreEventSpace::NoteOff(_))
        ));
        for (index, expected) in [(0, 0.25), (3, 0.5), (4, 0.75)] {
            let Some(CoreEventSpace::ParamValue(event)) = input.get(index).unwrap().as_core_event()
            else {
                panic!("expected a parameter value");
            };
            assert_eq!(event.value(), expected);
        }
        assert!(matches!(
            input.get(5).unwrap().as_core_event(),
            Some(CoreEventSpace::Midi(_))
        ));
        input.clear();
        input.note(&Event::note_off(0, 3, 65, 0), NoteDialects::MIDI);
        assert_eq!(input.len(), 1);
        assert!(matches!(
            input.get(0).unwrap().as_core_event(),
            Some(CoreEventSpace::Midi(_))
        ));
    }

    #[test]
    fn notes_keep_their_ids_on_clap_ports_and_take_their_midi_form_elsewhere() {
        let note = Note::new(2, 64, 0.25).with_id(7);
        let tuning = NoteExpression::new(2, 64, ExpressionKind::Tuning, 1.5).with_id(7);
        let pressure = NoteExpression::new(2, 64, ExpressionKind::Pressure, 1.0);
        let events = [
            Event::new(0, EventData::NoteOn(note)).on_port(1),
            Event::new(1, EventData::Expression(tuning)).on_port(1),
            Event::new(2, EventData::Expression(pressure)).on_port(1),
        ];
        let mut input = InputBuffer::new(2).unwrap();
        for event in &events {
            input.note(event, NoteDialects::CLAP | NoteDialects::MIDI);
        }
        let Some(CoreEventSpace::NoteOn(on)) = input.get(0).unwrap().as_core_event() else {
            panic!("expected a note on");
        };
        assert_eq!(on.pckn(), Pckn::new(1u16, 2u16, 64u16, 7u32));
        assert_eq!(on.velocity(), 0.25);
        let Some(CoreEventSpace::NoteExpression(expression)) =
            input.get(1).unwrap().as_core_event()
        else {
            panic!("expected a note expression");
        };
        assert_eq!(
            expression.expression_type(),
            Some(NoteExpressionType::Tuning)
        );
        assert_eq!(expression.value(), 1.5);
        assert_eq!(expression.pckn().note_id, Match::Specific(7));
        let Some(CoreEventSpace::NoteExpression(expression)) =
            input.get(2).unwrap().as_core_event()
        else {
            panic!("expected a note expression");
        };
        assert_eq!(expression.pckn().note_id, Match::All);

        input.clear();
        for event in &events {
            input.note(event, NoteDialects::MIDI_MPE);
        }
        let midi: Vec<_> = (0..input.len())
            .map(|index| match input.get(index).unwrap().as_core_event() {
                Some(CoreEventSpace::Midi(midi)) => midi.data(),
                _ => panic!("expected MIDI"),
            })
            .collect();
        // Tuning has no MIDI 1.0 form.
        assert_eq!(midi, [[0x92, 64, 32], [0xA2, 64, 127]]);
    }

    #[test]
    fn midi_poly_pressure_reaches_a_port_without_midi_as_pressure() {
        let mut input = InputBuffer::new(2).unwrap();
        input.note(
            &Event::midi(3, [0xA2, 64, 127]).on_port(1),
            NoteDialects::CLAP,
        );
        let Some(CoreEventSpace::NoteExpression(pressure)) = input.get(0).unwrap().as_core_event()
        else {
            panic!("expected a note expression");
        };
        assert_eq!(
            pressure.expression_type(),
            Some(NoteExpressionType::Pressure)
        );
        assert_eq!(pressure.value(), 1.0);
        assert_eq!(pressure.pckn(), Pckn::new(1u16, 2u16, 64u16, Match::All));
    }

    #[test]
    fn system_messages_reach_midi_ports_only() {
        let events = [
            Event::midi(1, [0xF2, 0x10, 0x01]),
            Event::midi(2, [0xF8, 0, 0]),
            Event::midi(3, [0xFA, 0, 0]),
        ];
        for dialects in [NoteDialects::MIDI, NoteDialects::MIDI_MPE] {
            let mut input = InputBuffer::new(2).unwrap();
            for event in &events {
                assert!(!InputBuffer::drops_system_message(event, dialects));
                input.note(event, dialects);
            }
            let midi: Vec<_> = (0..input.len())
                .map(|index| match input.get(index).unwrap().as_core_event() {
                    Some(CoreEventSpace::Midi(midi)) => (midi.header().time(), midi.data()),
                    _ => panic!("expected MIDI"),
                })
                .collect();
            assert_eq!(
                midi,
                [
                    (1, [0xF2, 0x10, 0x01]),
                    (2, [0xF8, 0, 0]),
                    (3, [0xFA, 0, 0])
                ]
            );
        }
        let mut input = InputBuffer::new(2).unwrap();
        for event in &events {
            assert!(InputBuffer::drops_system_message(event, NoteDialects::CLAP));
            input.note(event, NoteDialects::CLAP);
        }
        assert_eq!(input.len(), 0);
        let note = Event::note_on(0, 0, 60, 1);
        assert!(!InputBuffer::drops_system_message(
            &note,
            NoteDialects::CLAP
        ));
    }

    fn native(input: &InputBuffer) -> Vec<CoreEventSpace<'_>> {
        (0..input.len())
            .map(|index| input.get(index).unwrap().as_core_event().unwrap())
            .collect()
    }

    fn packets(input: &InputBuffer) -> Vec<[u32; 4]> {
        native(input)
            .into_iter()
            .map(|event| match event {
                CoreEventSpace::Midi2(event) => event.data(),
                _ => panic!("expected MIDI 2.0"),
            })
            .collect()
    }

    #[test]
    fn a_block_s_system_exclusive_bytes_fit_a_midi_2_0_port_as_packets() {
        let mut input = InputBuffer::new(1).unwrap();
        let mut bytes = vec![1; plughost_core::MAX_BLOCK_SYSEX_BYTES];
        bytes[0] = 0xF0;
        *bytes.last_mut().unwrap() = 0xF7;
        let event = Event::sysex(0, &bytes);
        assert!(InputBuffer::needed(&event, NoteDialects::MIDI2) <= input.room());
        assert!(input.note(&event, NoteDialects::MIDI2));
    }

    #[test]
    fn a_block_the_plugin_did_not_process_leaves_the_translation_as_it_was() {
        let mut input = InputBuffer::new(1).unwrap();
        let entry = Event::control_change(0, 0, 6, 12);
        // A selection in a block that is refused, then data entry in the next.
        input.begin();
        for controller in [101, 100] {
            assert!(input.note(
                &Event::control_change(0, 0, controller, 0),
                NoteDialects::MIDI2
            ));
        }
        input.clear();
        input.begin();
        assert!(input.note(&entry, NoteDialects::MIDI2));
        assert_eq!(packets(&input)[0][0] >> 16, 0x40B0);
        // The same selection in a block the plugin processed.
        input.clear();
        input.begin();
        for controller in [101, 100] {
            assert!(input.note(
                &Event::control_change(0, 0, controller, 0),
                NoteDialects::MIDI2
            ));
        }
        input.commit();
        input.clear();
        input.begin();
        assert!(input.note(&entry, NoteDialects::MIDI2));
        assert_eq!(packets(&input)[0][0] >> 16, 0x4020);
    }

    #[test]
    fn a_midi_2_0_port_takes_packets_as_they_are_and_the_rest_translated() {
        let mut input = InputBuffer::new(2).unwrap();
        let group_3 = [0x4390_3C00, 0xFFFF_0000, 0, 0];
        for event in [
            Event::new(0, EventData::Ump(group_3)).on_port(1),
            Event::control_change(1, 2, 7, 127).on_port(1),
            Event::new(2, EventData::NoteOn(Note::new(2, 64, 0.5))).on_port(1),
            Event::sysex(3, &[0xF0, 1, 2, 3, 4, 5, 6, 7, 0xF7]).on_port(1),
        ] {
            assert!(input.note(&event, NoteDialects::MIDI2));
        }
        assert_eq!(
            packets(&input),
            [
                group_3,
                [0x40B2_0700, u32::MAX, 0, 0],
                [0x4092_4000, 0x8000_0000, 0, 0],
                [0x3016_0102, 0x0304_0506, 0, 0],
                [0x3031_0700, 0, 0, 0],
            ]
        );
        // A port that takes MIDI 1.0 too gets MIDI 1.0 as it is.
        input.clear();
        assert!(input.note(
            &Event::control_change(0, 2, 7, 127),
            NoteDialects::MIDI | NoteDialects::MIDI2
        ));
        assert!(matches!(native(&input)[..], [CoreEventSpace::Midi(_)]));
    }

    #[test]
    fn a_registered_controller_over_two_blocks_reaches_a_midi_2_0_port_as_one_message() {
        let mut input = InputBuffer::new(1).unwrap();
        for bytes in [[0xB0, 101, 0], [0xB0, 100, 2]] {
            assert!(input.note(&Event::midi(0, bytes), NoteDialects::MIDI2));
        }
        assert!(packets(&input).is_empty());
        input.clear();
        assert!(input.note(&Event::midi(0, [0xB0, 6, 64]), NoteDialects::MIDI2));
        assert_eq!(packets(&input), [[0x4020_0002, 0x8000_0000, 0, 0]]);
        // A reset forgets the selection.
        input.clear();
        input.reset();
        assert!(input.note(&Event::midi(0, [0xB0, 6, 64]), NoteDialects::MIDI2));
        assert_eq!(packets(&input), [[0x40B0_0600, 0x8000_0000, 0, 0]]);
    }

    #[test]
    fn a_packet_of_group_0_reaches_other_ports_translated_and_of_another_group_does_not() {
        let mut input = InputBuffer::new(1).unwrap();
        let on = Event::new(0, EventData::Ump([0x4090_3C00, 0xFFFF_0000, 0, 0]));
        assert!(input.note(&on, NoteDialects::CLAP));
        let Some(CoreEventSpace::NoteOn(note)) = input.get(0).unwrap().as_core_event() else {
            panic!("expected a note on");
        };
        assert_eq!((note.key(), note.velocity()), (Match::Specific(60), 1.0));
        input.clear();
        // A registered controller is four controllers, and a short system exclusive message one.
        let registered = Event::new(1, EventData::Ump([0x4020_0102, u32::MAX, 0, 0]));
        let sysex = Event::new(2, EventData::Ump([0x3002_0102, 0, 0, 0]));
        assert_eq!(InputBuffer::needed(&registered, NoteDialects::MIDI), 4);
        for event in [registered.with_live(true), sysex] {
            assert!(input.note(&event, NoteDialects::MIDI));
        }
        let flags: Vec<_> = InputEvents::from_buffer(&input)
            .iter()
            .map(|event| event.header().flags().contains(EventFlags::IS_LIVE))
            .collect();
        assert_eq!(flags, [true, true, true, true, false]);
        let events = native(&input);
        assert_eq!(events.len(), 5);
        let Some(CoreEventSpace::MidiSysEx(bytes)) = events.last().copied() else {
            panic!("expected system exclusive data");
        };
        // SAFETY: the buffer holding the bytes is alive.
        assert_eq!(unsafe { bytes.data() }, [0xF0, 1, 2, 0xF7]);
        input.clear();
        let other = Event::new(0, EventData::Ump([0x4590_3C00, 0xFFFF_0000, 0, 0]));
        assert!(!input.note(&other, NoteDialects::MIDI | NoteDialects::CLAP));
        assert_eq!(input.len(), 0);
    }

    #[test]
    fn a_live_wildcard_addresses_only_the_parts_it_names() {
        let mut input = InputBuffer::new(2).unwrap();
        let data = [
            EventData::Choke(Note::new(3, Note::ANY, 0.0)),
            EventData::NoteOff(Note::new(Note::ANY, Note::ANY, 0.5).with_id(7)),
            EventData::Expression(NoteExpression::new(
                Note::ANY,
                60,
                ExpressionKind::Pan,
                0.25,
            )),
        ];
        for data in data {
            let event = Event::new(1, data).on_port(1).with_live(true);
            assert!(input.note(&event, NoteDialects::CLAP));
            assert!(!input.note(&event, NoteDialects::MIDI));
        }
        let addresses: Vec<_> = InputEvents::from_buffer(&input)
            .iter()
            .map(|event| {
                assert!(event.header().flags().contains(EventFlags::IS_LIVE));
                match event.as_core_event().unwrap() {
                    CoreEventSpace::NoteChoke(choke) => choke.pckn(),
                    CoreEventSpace::NoteOff(off) => off.pckn(),
                    CoreEventSpace::NoteExpression(change) => change.pckn(),
                    _ => panic!("unexpected event"),
                }
            })
            .collect();
        assert_eq!(
            addresses,
            [
                Pckn::new(1u16, 3u16, Match::All, Match::All),
                Pckn::new(1u16, Match::All, Match::All, 7u32),
                Pckn::new(1u16, Match::All, 60u16, Match::All),
            ]
        );
    }

    #[test]
    fn a_note_parameter_addresses_its_notes() {
        let mut input = InputBuffer::new(2).unwrap();
        let change = plughost_core::NoteParameter::modulation(9, 3, 61, 0.5).with_note_id(4);
        let event = Event::new(5, EventData::NoteParameter(change)).on_port(1);
        assert!(!input.note(&event, NoteDialects::CLAP));
        input.note_parameter(&event, Target::without_cookie(ClapId::new(9)), 0.25);
        let Some(CoreEventSpace::ParamMod(modulation)) = input.get(0).unwrap().as_core_event()
        else {
            panic!("expected a modulation");
        };
        assert_eq!(modulation.pckn(), Pckn::new(1u16, 3u16, 61u16, 4u32));
        assert_eq!(modulation.amount(), 0.25);

        let mut info = ParameterInfo::new(9, "Gain");
        info.flags.note_automation.channel = true;
        let all = plughost_core::NoteParameter::value(9, Note::ANY, Note::ANY, 0.5);
        assert!(info.note_change_value(&all).is_err());
        let change = plughost_core::NoteParameter::value(9, 3, Note::ANY, 0.5);
        assert_eq!(info.note_change_value(&change).unwrap(), 0.5);
        let event = Event::new(6, EventData::NoteParameter(change))
            .on_port(1)
            .with_live(true);
        input.note_parameter(&event, Target::without_cookie(ClapId::new(9)), 0.5);
        let Some(CoreEventSpace::ParamValue(value)) = input.get(1).unwrap().as_core_event() else {
            panic!("expected a value");
        };
        assert!(value.header().flags().contains(EventFlags::IS_LIVE));
        assert_eq!(value.pckn(), Pckn::new(1u16, 3u16, Match::All, Match::All));
        info.flags.note_automation.port = true;
        assert_eq!(info.note_change_value(&all).unwrap(), 0.5);
    }
}
