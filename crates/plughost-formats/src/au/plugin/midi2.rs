//! MIDI 2.0 for units that take it: the protocol the host asks a unit to send in, whether the unit
//! takes MIDI 2.0, the event lists it takes its input in, and the event lists it sends.
//! `objc2-audio-toolbox` binds neither event list block, so they are reached by message.
use std::ptr::NonNull;

use block2::{DynBlock, RcBlock};
use objc2::runtime::Sel;
use objc2::{msg_send, sel};
use objc2_audio_toolbox::{
    AUAudioUnit, AUAudioUnitV2Bridge, AUEventSampleTime, AudioUnit, AudioUnitGetProperty,
    AudioUnitSetProperty, MusicDeviceMIDIEventList, kAudioUnitProperty_AudioUnitMIDIProtocol,
    kAudioUnitProperty_HostMIDIProtocol, kAudioUnitScope_Global,
};
use objc2_core_midi::{MIDIEventList, MIDIEventPacket, MIDIProtocolID};
use objc2_foundation::NSInteger;
use plughost_core::MAX_BLOCK_EVENTS;
use plughost_core::internal::ump_words;

/// The words a `MIDIEventPacket` holds.
const PACKET_WORDS: usize = 64;

/// `AUMIDIEventListBlock`, in which a unit takes and sends MIDI event lists.
pub(super) type EventList = dyn Fn(AUEventSampleTime, u8, *const MIDIEventList) -> i32;

/// Asks the unit to send its MIDI output in MIDI 2.0, which a unit can be asked only before it
/// allocates render resources. Apple would have the host ask before it reads the unit's own
/// protocol, so that a unit can match it; the host reads it first, because the host protocol
/// also turns what a unit sends through its MIDI 1.0 output block into MIDI 2.0, and asks only a
/// unit that takes MIDI 2.0. A version 2 unit is asked through its property, which it may not have. The protocol properties
/// are reached by message and property rather than through `objc2-audio-toolbox`'s methods,
/// which declare a 32-bit `MIDIProtocolID` where some of the system's methods take and give an
/// `NSInteger` (see [`Width`]).
pub(super) fn ask_for_midi_2_0(unit: &AUAudioUnit) {
    let protocol = MIDIProtocolID::Protocol_2_0.0;
    if let Some(bridge) = unit.downcast_ref::<AUAudioUnitV2Bridge>() {
        // SAFETY: a Retained keeps the bridge alive, and its AudioUnit with it; the property is
        // an SInt32, which the call reads during the call. A unit without it refuses it.
        let _ = unsafe {
            AudioUnitSetProperty(
                bridge.audioUnit(),
                kAudioUnitProperty_HostMIDIProtocol,
                kAudioUnitScope_Global,
                0,
                std::ptr::from_ref(&protocol).cast(),
                size_of::<i32>() as u32,
            )
        };
        return;
    }
    match Width::of(unit, sel!(setHostMIDIProtocol:), Some(0)) {
        // SAFETY: the unit's method takes an NSInteger, as its encoding says.
        Some(Width::Word) => unsafe {
            let () = msg_send![unit, setHostMIDIProtocol: protocol as NSInteger];
        },
        // SAFETY: the unit's method takes an SInt32, as its encoding says.
        Some(Width::Int) => unsafe {
            let () = msg_send![unit, setHostMIDIProtocol: protocol];
        },
        None => {}
    }
}

/// How a unit's method passes a MIDI protocol. `MIDIProtocolID` is an `SInt32`, and
/// `AUAudioUnit`'s own methods pass it so, but the version 2 bridge's pass an `NSInteger`; a
/// message of the other width is refused, or reads bits the method did not set.
#[derive(Clone, Copy)]
enum Width {
    /// An `NSInteger`.
    Word,
    /// An `SInt32`.
    Int,
}

impl Width {
    /// The width with which `unit`'s method `selector` gives its result, or takes its argument
    /// `argument`, counted from 0, as its type encoding says. `None` for a method the unit does
    /// not have or a type that is neither.
    fn of(unit: &AUAudioUnit, selector: Sel, argument: Option<usize>) -> Option<Width> {
        let method = unit.class().instance_method(selector)?;
        let width = |encoding: &std::ffi::CStr| match encoding.to_bytes() {
            b"q" => Some(Width::Word),
            b"i" => Some(Width::Int),
            _ => None,
        };
        match argument {
            // The encoding counts the receiver and the selector first.
            Some(index) => width(&method.argument_type(index + 2)?),
            None => width(&method.return_type()),
        }
    }
}

/// Whether the unit takes MIDI 2.0 event lists, as it reports; a version 2 unit through its
/// property, as [`ask_for_midi_2_0`] asks it.
pub(super) fn takes_midi_2_0(unit: &AUAudioUnit) -> bool {
    let protocol = MIDIProtocolID::Protocol_2_0.0;
    if let Some(bridge) = unit.downcast_ref::<AUAudioUnitV2Bridge>() {
        let (mut value, mut size) = (0i32, size_of::<i32>() as u32);
        // SAFETY: a Retained keeps the bridge alive, and its AudioUnit with it; the property is
        // an SInt32, written to `value` within `size` bytes.
        let status = unsafe {
            AudioUnitGetProperty(
                bridge.audioUnit(),
                kAudioUnitProperty_AudioUnitMIDIProtocol,
                kAudioUnitScope_Global,
                0,
                NonNull::from(&mut value).cast(),
                NonNull::from(&mut size),
            )
        };
        return status == 0 && value == protocol;
    }
    match Width::of(unit, sel!(AudioUnitMIDIProtocol), None) {
        Some(Width::Word) => {
            // SAFETY: the unit's method gives an NSInteger, as its encoding says.
            let value: NSInteger = unsafe { msg_send![unit, AudioUnitMIDIProtocol] };
            value == protocol as NSInteger
        }
        Some(Width::Int) => {
            // SAFETY: the unit's method gives an SInt32, as its encoding says.
            let value: i32 = unsafe { msg_send![unit, AudioUnitMIDIProtocol] };
            value == protocol
        }
        None => false,
    }
}

/// Installs `block` as the unit's MIDI output event list block, or none for null, before render
/// resources are allocated.
///
/// # Safety
///
/// `block` is null or a block the caller keeps alive while the unit can call it.
pub(super) unsafe fn set_output(unit: &AUAudioUnit, block: *mut DynBlock<EventList>) {
    // SAFETY: AUAudioUnit has the setter on every system this crate supports, and the unit copies
    // the block it is given.
    let () = unsafe { msg_send![unit, setMIDIOutputEventListBlock: block] };
}

/// Where a unit that takes MIDI 2.0 takes its event lists: a version 3 unit through its block,
/// which schedules them at a sample time, and a version 2 unit through `MusicDeviceMIDIEventList`,
/// which takes them at an offset into the next render.
pub(super) enum Input {
    Block(RcBlock<EventList>),
    Device(AudioUnit),
}

impl Input {
    /// Where a unit that takes MIDI 2.0 ([`takes_midi_2_0`]) takes event lists, or None for a
    /// version 3 unit without the block.
    pub(super) fn new(unit: &AUAudioUnit) -> Option<Input> {
        if let Some(bridge) = unit.downcast_ref::<AUAudioUnitV2Bridge>() {
            // SAFETY: a Retained keeps the bridge alive, and its AudioUnit with it.
            return Some(Input::Device(unsafe { bridge.audioUnit() }));
        }
        // SAFETY: AUAudioUnit has the getter on every system this crate supports; it returns an
        // `AUMIDIEventListBlock` or null, which is copied here.
        let block: *mut DynBlock<EventList> =
            unsafe { msg_send![unit, scheduleMIDIEventListBlock] };
        // SAFETY: the block is valid or null, as the getter returns it.
        unsafe { RcBlock::copy(block) }.map(Input::Block)
    }

    /// Sends `words`, one packet, `offset` samples into the render at `position`, as a MIDI 2.0
    /// event list of one packet.
    pub(super) fn send(&self, position: AUEventSampleTime, offset: usize, words: &[u32]) {
        let offset = offset as AUEventSampleTime;
        let time = match self {
            Input::Block(_) => position.saturating_add(offset),
            // `MusicDeviceMIDIEventList` adds the packet's time stamp to the offset it is given.
            Input::Device(_) => 0,
        };
        let mut packet = [0; PACKET_WORDS];
        let count = words.len().min(PACKET_WORDS);
        packet[..count].copy_from_slice(&words[..count]);
        let list = MIDIEventList {
            protocol: MIDIProtocolID::Protocol_2_0,
            numPackets: 1,
            packet: [MIDIEventPacket {
                timeStamp: time as u64,
                wordCount: count as u32,
                words: packet,
            }],
        };
        let _call = crate::float_mode::PluginCall::enter();
        match self {
            Input::Block(block) => {
                block.call((time, 0, std::ptr::from_ref(&list)));
            }
            Input::Device(unit) => {
                // SAFETY: the unit is the bridge's, open while the plugin is, and the list lives
                // for the call, which copies what it keeps. An offset is within a block, so it
                // fits 32 bits.
                unsafe { MusicDeviceMIDIEventList(*unit, offset as u32, NonNull::from(&list)) };
            }
        }
    }
}

/// Gives `each` every Universal MIDI Packet in `list`, with the time stamp of its event packet,
/// as four words with those past its length zero, and returns how many it left out: a packet longer than the words left in its event
/// packet, which ends that event packet, and an event packet longer than its 64 words, which ends
/// the list. A list is read to at most one block's events of event packets.
///
/// # Safety
///
/// `list` is null or a `MIDIEventList` the unit passed, valid during the call, that holds the
/// packets it counts, each followed by the next.
pub(super) unsafe fn packets(
    list: *const MIDIEventList,
    mut each: impl FnMut(u64, [u32; 4]),
) -> u64 {
    if list.is_null() {
        return 0;
    }
    let mut truncated = 0;
    // SAFETY: the list is valid, and its packet count is its second field.
    let count = unsafe { std::ptr::addr_of!((*list).numPackets).read_unaligned() };
    // SAFETY: the first packet follows the list's count.
    let mut packet = unsafe { std::ptr::addr_of!((*list).packet) }.cast::<u8>();
    for _ in 0..(count as usize).min(MAX_BLOCK_EVENTS) {
        // A packet is a time stamp, a word count and the words, packed to 4 bytes.
        let words_offset = std::mem::offset_of!(MIDIEventPacket, words);
        // SAFETY: the packet is one the list counts.
        let length = unsafe {
            packet
                .add(std::mem::offset_of!(MIDIEventPacket, wordCount))
                .cast::<u32>()
                .read_unaligned()
        } as usize;
        if length > PACKET_WORDS {
            truncated += 1;
            break;
        }
        // SAFETY: the packet is one the list counts, and begins with its time stamp.
        let stamp = unsafe {
            packet
                .add(std::mem::offset_of!(MIDIEventPacket, timeStamp))
                .cast::<u64>()
                .read_unaligned()
        };
        // SAFETY: the packet holds `length` words after its count.
        let words = unsafe { packet.add(words_offset) }.cast::<u32>();
        let mut index = 0;
        while index < length {
            // SAFETY: `index` is within the packet's words.
            let first = unsafe { words.add(index).read_unaligned() };
            let size = ump_words(first);
            if index + size > length {
                truncated += 1;
                break;
            }
            let mut ump = [0; 4];
            for (word, at) in ump.iter_mut().zip(index..index + size) {
                // SAFETY: `at` is within the packet's words.
                *word = unsafe { words.add(at).read_unaligned() };
            }
            each(stamp, ump);
            index += size;
        }
        // SAFETY: the next packet follows this one's words, as `MIDIEventPacketNext` finds it.
        packet = unsafe { packet.add(words_offset + length * size_of::<u32>()) };
    }
    truncated
}
