use super::*;
use vst3::Steinberg::Vst::Event_::EventTypes_;

// Event type constants have the platform's C enum type; events store them as integers.
const NOTE_ON: u32 = uint32(EventTypes_::kNoteOnEvent);
const NOTE_OFF: u32 = uint32(EventTypes_::kNoteOffEvent);
const DATA: u32 = uint32(EventTypes_::kDataEvent);
const POLY_PRESSURE: u32 = uint32(EventTypes_::kPolyPressureEvent);
const NOTE_EXPRESSION_VALUE: u32 = uint32(EventTypes_::kNoteExpressionValueEvent);

impl Routing {
    /// Moves input events to output bus 0. Notes, poly pressure and note expression values from
    /// `EXPRESSION_PORT` leave unchanged. From the other inputs, notes leave transposed by
    /// [`crate::transpose`], a note off on `LATE_KEY` at the block's length, and data events
    /// echoed: `FLOOD` `FLOOD_EVENTS` times, and `OVERSIZED` declaring `u32::MAX` bytes. A legacy
    /// controller output carries each note on's input key.
    ///
    /// # Safety
    ///
    /// `data`'s event lists are valid, or null, for the duration of the call.
    pub(super) unsafe fn events(&self, data: &ProcessData) {
        // SAFETY: the host passes both event lists, or null, for the duration of `process`.
        let (Some(input), Some(output)) = (unsafe { ComRef::from_raw(data.inputEvents) }, unsafe {
            ComRef::from_raw(data.outputEvents)
        }) else {
            return;
        };
        // SAFETY: `input` is a live event list for this call.
        for index in 0..unsafe { input.getEventCount() } {
            // SAFETY: Event is plain C data, for which all zeros is a valid value.
            let mut event: Event = unsafe { std::mem::zeroed() };
            // SAFETY: `input` is live, the index is below its count, and `event` is a local to
            // fill.
            if unsafe { input.getEvent(index, &mut event) } != kResultOk {
                continue;
            }
            let bus = event.busIndex as usize;
            event.busIndex = 0;
            if bus == crate::EXPRESSION_PORT {
                if matches!(
                    u32::from(event.r#type),
                    NOTE_ON | NOTE_OFF | POLY_PRESSURE | NOTE_EXPRESSION_VALUE
                ) {
                    // SAFETY: `output` is live and copies the event.
                    unsafe { output.addEvent(&mut event) };
                }
                continue;
            }
            match u32::from(event.r#type) {
                NOTE_ON => {
                    let (key, channel) =
                        // SAFETY: a note on event's union holds `noteOn`.
                        unsafe { (event.__field0.noteOn.pitch, event.__field0.noteOn.channel) };
                    event.__field0.noteOn.pitch = crate::transpose(bus, key as u8).into();
                    // SAFETY: `output` is live and copies the event.
                    unsafe { output.addEvent(&mut event) };
                    let mut cc = Event {
                        r#type: EventTypes_::kLegacyMIDICCOutEvent as u16,
                        __field0: Event__type0 {
                            midiCCOut: LegacyMIDICCOutEvent {
                                controlNumber: crate::KEY_CONTROLLER,
                                channel: channel as i8,
                                value: key as i8,
                                value2: 0,
                            },
                        },
                        ..event
                    };
                    // SAFETY: `output` is live and copies the event.
                    unsafe { output.addEvent(&mut cc) };
                }
                NOTE_OFF => {
                    // SAFETY: a note off event's union holds `noteOff`.
                    let key = unsafe { event.__field0.noteOff.pitch };
                    event.__field0.noteOff.pitch = crate::transpose(bus, key as u8).into();
                    if key == i16::from(crate::LATE_KEY) {
                        event.sampleOffset = data.numSamples;
                    }
                    // SAFETY: `output` is live and copies the event.
                    unsafe { output.addEvent(&mut event) };
                }
                DATA => {
                    // SAFETY: a data event's union holds `data`.
                    let data = unsafe { event.__field0.data };
                    let bytes =
                        // SAFETY: the host's data event points to `size` bytes.
                        unsafe { std::slice::from_raw_parts(data.bytes, data.size as usize) };
                    if bytes == crate::FLOOD {
                        for _ in 0..crate::FLOOD_EVENTS {
                            // SAFETY: `output` is live and copies the event.
                            unsafe { output.addEvent(&mut event) };
                        }
                    } else if bytes == crate::OVERSIZED {
                        event.__field0.data.size = u32::MAX;
                        // SAFETY: `output` is live and copies the event; the size is the oversized
                        // case under test.
                        unsafe { output.addEvent(&mut event) };
                    } else {
                        // SAFETY: `output` is live and copies the event.
                        unsafe { output.addEvent(&mut event) };
                    }
                }
                _ => {}
            }
        }
    }
}
