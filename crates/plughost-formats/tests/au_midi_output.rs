//! Audio Unit MIDI output, from an AUv3 MIDI processor this test registers in its own process.
//! The unit sends back the MIDI it receives on its first output, and on request several messages
//! in one call, a message on its second output, or more events than a block holds. A second
//! registration of it has no audio outputs.

#![cfg(target_os = "macos")]

use std::cell::OnceCell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, Once};

use block2::{DynBlock, RcBlock};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::Bool;
use objc2::{AnyThread, ClassType, DefinedClass, define_class, msg_send};
use objc2_audio_toolbox::{
    AUAudioUnit, AUAudioUnitBus, AUAudioUnitBusArray, AUAudioUnitBusType, AUEventSampleTime,
    AudioComponentDescription, AudioComponentInstantiationOptions, kAudioUnitType_MIDIProcessor,
};
use objc2_avf_audio::AVAudioFormat;
use objc2_core_audio_types::AudioBufferList;
use objc2_foundation::{NSArray, NSError, NSInteger, NSString};
use plughost_core::{
    AudioBusConfig, AudioConfig, AudioDirection, Event, EventConfig, Events, Layout,
    MAX_BLOCK_EVENTS, MAX_BLOCK_SYSEX_BYTES, SampleFormat,
};
use plughost_formats::au::{self, Plugin};
use plughost_formats::{Error, HostedPlugin};

type OutputEvent = dyn Fn(AUEventSampleTime, u8, NSInteger, NonNull<u8>) -> i32;
type InternalRender = dyn Fn(
    *mut c_void,
    *const c_void,
    u32,
    NSInteger,
    *mut AudioBufferList,
    *const c_void,
    *mut c_void,
) -> i32;

/// AUMIDIEvent, which begins like every AURenderEvent. System exclusive bytes continue past
/// `data`.
#[repr(C)]
struct RenderEvent {
    next: *const RenderEvent,
    time: AUEventSampleTime,
    kind: u8,
    reserved: u8,
    length: u16,
    cable: u8,
    data: [u8; 3],
}
const MIDI: u8 = 8;
const SYSEX: u8 = 9;

/// The registrations of the unit, by subtype.
const ECHO: [u8; 4] = *b"echo";
const SILENT: [u8; 4] = *b"echn";

/// The bus and the number of buffers of each render of a unit of the `SILENT` registration.
static SILENT_RENDERS: Mutex<Vec<(NSInteger, u32)>> = Mutex::new(Vec::new());

#[derive(Default)]
struct Ivars {
    /// Whether the unit is of the `SILENT` registration.
    silent: bool,
    inputs: OnceCell<Retained<AUAudioUnitBusArray>>,
    outputs: OnceCell<Retained<AUAudioUnitBusArray>>,
    send: Arc<Mutex<Option<RcBlock<OutputEvent>>>>,
    render: OnceCell<RcBlock<InternalRender>>,
}

/// Answers one received message.
fn respond(send: &RcBlock<OutputEvent>, time: AUEventSampleTime, bytes: &[u8]) {
    let out = |cable: u8, bytes: &[u8]| {
        send.call((
            time,
            cable,
            bytes.len() as NSInteger,
            NonNull::from(bytes).cast(),
        ));
    };
    match bytes {
        [0x90, 127, _] => {
            for _ in 0..=MAX_BLOCK_EVENTS {
                out(0, &[0x90, 1, 1]);
            }
        }
        // Two notes under running status, a clock, active sensing and a system exclusive
        // message.
        [0xB0, 127, _] => out(0, &[0x90, 1, 2, 3, 4, 0xF8, 0xFE, 0xF0, 0x7D, 0x01, 0xF7]),
        [0xB0, 126, value] => out(1, &[0xB0, 126, *value]),
        // Fragments at the byte limit, optionally interrupted by clocks.
        [0xB0, 125, mode] => {
            let length = match mode {
                0 => MAX_BLOCK_SYSEX_BYTES,
                1 => MAX_BLOCK_SYSEX_BYTES + 1,
                _ => MAX_BLOCK_SYSEX_BYTES - 1,
            };
            let mut message = vec![1; length];
            message[0] = 0xF0;
            out(0, &message[..2]);
            if *mode == 1 {
                out(0, &[0xF8]);
                message.push(0xF8);
            }
            out(0, &message[2..]);
        }
        [0xB0, 124, _] => out(0, &[0xF7]),
        _ => out(0, bytes),
    }
}

define_class!(
    #[unsafe(super(AUAudioUnit))]
    #[ivars = Ivars]
    struct EchoUnit;

    impl EchoUnit {
        #[unsafe(method_id(initWithComponentDescription:options:error:))]
        fn init(
            this: Allocated<Self>,
            description: AudioComponentDescription,
            options: AudioComponentInstantiationOptions,
            error: *mut *mut NSError,
        ) -> Option<Retained<Self>> {
            Self::build(this, description, options, error)
        }

        #[unsafe(method_id(inputBusses))]
        fn input_busses(&self) -> Retained<AUAudioUnitBusArray> {
            self.ivars().inputs.get().unwrap().clone()
        }

        #[unsafe(method_id(outputBusses))]
        fn output_busses(&self) -> Retained<AUAudioUnitBusArray> {
            self.ivars().outputs.get().unwrap().clone()
        }

        #[unsafe(method_id(MIDIOutputNames))]
        fn midi_output_names(&self) -> Retained<NSArray<NSString>> {
            NSArray::from_retained_slice(&[NSString::from_str("Echo"), NSString::from_str("Second")])
        }

        #[unsafe(method(allocateRenderResourcesAndReturnError:))]
        fn allocate(&self, error: *mut *mut NSError) -> Bool {
            let allocated: Bool =
                // SAFETY: forwards the error out-parameter AudioToolbox passed to the superclass.
                unsafe { msg_send![super(self), allocateRenderResourcesAndReturnError: error] };
            *self.ivars().send.lock().unwrap() =
                // SAFETY: the getter returns the host's live MIDI output block or null.
                unsafe { RcBlock::copy(self.MIDIOutputEventBlock()) };
            allocated
        }

        #[unsafe(method(internalRenderBlock))]
        fn internal_render_block(&self) -> *mut DynBlock<InternalRender> {
            let send = Arc::clone(&self.ivars().send);
            let silent = self.ivars().silent;
            let render = self.ivars().render.get_or_init(|| {
                RcBlock::new(
                    move |_: *mut c_void,
                          _: *const c_void,
                          _: u32,
                          bus: NSInteger,
                          output: *mut AudioBufferList,
                          events: *const c_void,
                          _: *mut c_void| {
                        if silent {
                            // SAFETY: the host passes its buffer list or null.
                            let buffers = unsafe { output.as_ref() }
                                .map_or(0, |list| list.mNumberBuffers);
                            SILENT_RENDERS.lock().unwrap().push((bus, buffers));
                        }
                        // SAFETY: the host passes its buffer list, with every buffer it declares.
                        let buffers = unsafe {
                            std::slice::from_raw_parts_mut(
                                (*output).mBuffers.as_mut_ptr(),
                                (*output).mNumberBuffers as usize,
                            )
                        };
                        for buffer in buffers.iter().filter(|buffer| !buffer.mData.is_null()) {
                            // SAFETY: a non-null buffer holds `mDataByteSize` bytes.
                            unsafe {
                                std::ptr::write_bytes(
                                    buffer.mData.cast::<u8>(),
                                    0,
                                    buffer.mDataByteSize as usize,
                                )
                            };
                        }
                        let send = send.lock().unwrap();
                        let Some(send) = send.as_ref() else {
                            return 0;
                        };
                        let mut event = events.cast::<RenderEvent>();
                        // SAFETY: the list and its MIDI bytes are valid during this call.
                        while let Some(current) = unsafe { event.as_ref() } {
                            if matches!(current.kind, MIDI | SYSEX) {
                                // SAFETY: the event's bytes hold `length` bytes, valid during this
                                // call.
                                let bytes = unsafe {
                                    std::slice::from_raw_parts(
                                        current.data.as_ptr(),
                                        usize::from(current.length),
                                    )
                                };
                                respond(send, current.time, bytes);
                            }
                            event = current.next;
                        }
                        0
                    },
                )
            });
            RcBlock::as_ptr(render)
        }
    }
);

impl EchoUnit {
    fn build(
        this: Allocated<Self>,
        description: AudioComponentDescription,
        options: AudioComponentInstantiationOptions,
        error: *mut *mut NSError,
    ) -> Option<Retained<Self>> {
        let this = this.set_ivars(Ivars {
            silent: description.componentSubType == u32::from_be_bytes(SILENT),
            ..Ivars::default()
        });
        // SAFETY: forwards the arguments AudioToolbox passed to the superclass's initializer.
        let this: Option<Retained<Self>> = unsafe {
            msg_send![super(this), initWithComponentDescription: description, options: options, error: error]
        };
        let this = this?;
        // SAFETY: the allocation is fresh.
        let format = unsafe {
            AVAudioFormat::initStandardFormatWithSampleRate_channels(
                AVAudioFormat::alloc(),
                48_000.0,
                2,
            )
        }?;
        let bus: Result<Retained<AUAudioUnitBus>, Retained<NSError>> =
            // SAFETY: the allocation is fresh, `format` is live, and the error returns through
            // objc2's out-parameter.
            unsafe { msg_send![AUAudioUnitBus::alloc(), initWithFormat: &*format, error: _] };
        // SAFETY: the allocation is fresh, `this` is the initialized unit, and the buses are live.
        let array = |kind, buses: &[Retained<AUAudioUnitBus>]| unsafe {
            AUAudioUnitBusArray::initWithAudioUnit_busType_busses(
                AUAudioUnitBusArray::alloc(),
                &this,
                kind,
                &NSArray::from_retained_slice(buses),
            )
        };
        let _ = this
            .ivars()
            .inputs
            .set(array(AUAudioUnitBusType::Input, &[]));
        let outputs = if this.ivars().silent {
            Vec::new()
        } else {
            vec![bus.ok()?]
        };
        let _ = this
            .ivars()
            .outputs
            .set(array(AUAudioUnitBusType::Output, &outputs));
        Some(this)
    }
}

fn description(subtype: [u8; 4]) -> AudioComponentDescription {
    AudioComponentDescription {
        componentType: kAudioUnitType_MIDIProcessor,
        componentSubType: u32::from_be_bytes(subtype),
        componentManufacturer: u32::from_be_bytes(*b"Plgh"),
        componentFlags: 0,
        componentFlagsMask: 0,
    }
}

/// Registers the unit's registrations once and returns the class ID of the one with `subtype`.
fn registered(subtype: [u8; 4]) -> String {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        for (subtype, name) in [
            (ECHO, "plughost: MIDI echo"),
            (SILENT, "plughost: MIDI echo without audio"),
        ] {
            // SAFETY: the class is an AUAudioUnit subclass, and the description and name are
            // values.
            unsafe {
                AUAudioUnit::registerSubclass_asComponentDescription_name_version(
                    EchoUnit::class(),
                    description(subtype),
                    &NSString::from_str(name),
                    1,
                );
            }
        }
    });
    let id = format!(
        "{:08X}{:08X}{:08X}",
        kAudioUnitType_MIDIProcessor,
        u32::from_be_bytes(subtype),
        u32::from_be_bytes(*b"Plgh")
    );
    assert!(
        au::components()
            .iter()
            .any(|component| component.id.class_id().to_string() == id)
    );
    id
}

fn class_id() -> String {
    registered(ECHO)
}

/// The unit's stereo output with MIDI input and the given MIDI outputs.
fn config(plugin: &mut Plugin, outputs: Vec<u64>) -> AudioConfig {
    let output = plugin
        .audio_buses()
        .unwrap()
        .into_iter()
        .find(|bus| bus.direction == AudioDirection::Output)
        .unwrap();
    AudioConfig::new(
        48_000.0,
        512,
        SampleFormat::F32,
        Vec::new(),
        vec![AudioBusConfig::new(output.id, Layout::Stereo, true)],
    )
    .with_events(EventConfig::new(vec![0], outputs))
}

fn prepared(outputs: Vec<u64>) -> Plugin {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
    let config = config(&mut plugin, outputs);
    plugin.prepare_audio(&config).unwrap();
    plugin
}

fn block(plugin: &mut Plugin, events: &Events) -> Result<Events, Error> {
    let mut output = vec![vec![0.0f32; 512]; 2];
    let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    let mut produced = Events::for_block();
    plugin.processor().process_audio_f32(
        &plughost_core::BlockContext::new(512),
        &[],
        &mut outputs,
        &[],
        events,
        &mut produced,
    )?;
    Ok(produced)
}

#[test]
fn midi_outputs_are_listed_as_event_ports_by_cable() {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
    let outputs: Vec<_> = plugin
        .event_ports()
        .unwrap()
        .into_iter()
        .filter(|port| port.direction == AudioDirection::Output)
        .map(|port| (port.id, port.index, port.name))
        .collect();
    assert_eq!(
        outputs,
        [(0, 0, "Echo".to_owned()), (1, 1, "Second".to_owned())]
    );
}

#[test]
fn sent_midi_arrives_at_its_block_offset_as_separate_messages() {
    let mut plugin = prepared(vec![0]);
    let sysex = vec![0xF0, 0x7D, 0x01, 0x02, 0xF7];
    let produced = block(
        &mut plugin,
        &Events::from_iter([
            Event::note_on(100, 0, 60, 100),
            Event::sysex(200, &sysex),
            Event::control_change(300, 0, 127, 0),
        ]),
    )
    .unwrap();
    assert_eq!(
        produced,
        [
            Event::note_on(100, 0, 60, 100),
            Event::sysex(200, &sysex),
            Event::midi(300, [0x90, 1, 2]),
            Event::midi(300, [0x90, 3, 4]),
            Event::midi(300, [0xF8, 0, 0]),
            Event::sysex(300, &[0xF0, 0x7D, 0x01, 0xF7]),
        ]
    );
    // Active sensing has no event form; it is reported, not delivered.
    let diagnostics = plugin.take_diagnostics().records;
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(
        diagnostics[0]
            .message
            .strip_prefix(plughost_core::messages::UNCONVERTIBLE_OUTPUT_EVENTS)
            .map(str::trim),
        Some("1"),
        "{diagnostics:?}"
    );

    // Offsets are relative to each block.
    let produced = block(
        &mut plugin,
        &Events::from_iter([Event::note_off(5, 0, 60, 0)]),
    )
    .unwrap();
    assert_eq!(produced, [Event::note_off(5, 0, 60, 0)]);
}

#[test]
fn system_messages_reach_the_unit_at_their_length_and_come_back_at_their_offsets() {
    let mut plugin = prepared(vec![0]);
    let input = plugin
        .event_ports()
        .unwrap()
        .into_iter()
        .find(|port| port.direction == AudioDirection::Input)
        .unwrap();
    assert_eq!(input.system, plughost_core::Support::Supported);
    let events = Events::from_iter([
        Event::midi(10, [0xF2, 0x10, 0x01]),
        Event::midi(20, [0xFA, 0, 0]),
        Event::midi(30, [0xF8, 0, 0]),
        Event::midi(40, [0xFB, 0, 0]),
        Event::midi(50, [0xFC, 0, 0]),
    ]);
    // The unit sends back the bytes it receives: a clock sent as three bytes would come back with
    // two data bytes that no status precedes.
    assert_eq!(block(&mut plugin, &events).unwrap(), events);
    let diagnostics = plugin.take_diagnostics().records;
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn only_prepared_outputs_deliver_their_messages() {
    let second = Events::from_iter([Event::control_change(10, 0, 126, 42)]);
    let mut first_only = prepared(vec![0]);
    assert_eq!(block(&mut first_only, &second).unwrap(), []);

    let mut both = prepared(vec![0, 1]);
    assert_eq!(
        block(&mut both, &second).unwrap(),
        [Event::control_change(10, 0, 126, 42).on_port(1)]
    );

    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
    let config = config(&mut plugin, vec![2]);
    let error = plugin.prepare_audio(&config).unwrap_err();
    assert_eq!(error.kind(), plughost_core::FailureKind::InvalidInput);
}

#[test]
fn a_block_with_too_many_events_refuses_the_rest_and_the_next_one_delivers() {
    let mut plugin = prepared(vec![0]);
    let processor = plugin.processor();
    // The unit sends one note on more than a block holds; each keeps room for its note off.
    let produced = block(
        &mut plugin,
        &Events::from_iter([Event::note_on(0, 0, 127, 1)]),
    )
    .unwrap();
    assert!(produced.len() < MAX_BLOCK_EVENTS, "{}", produced.len());
    assert_eq!(
        processor.take_refused_events(),
        (MAX_BLOCK_EVENTS + 1 - produced.len()) as u64
    );
    assert_eq!(
        block(
            &mut plugin,
            &Events::from_iter([Event::note_on(7, 0, 60, 1)])
        )
        .unwrap(),
        [Event::note_on(7, 0, 60, 1)]
    );
}

#[test]
fn system_exclusive_byte_limits_include_the_terminator() {
    let mut plugin = prepared(vec![0]);
    // Leave one byte for F7 and finish in the next block: the full budget is valid.
    assert!(
        block(
            &mut plugin,
            &Events::from_iter([Event::control_change(0, 0, 125, 2)])
        )
        .unwrap()
        .is_empty()
    );
    let mut message = vec![1; MAX_BLOCK_SYSEX_BYTES];
    message[0] = 0xF0;
    message[MAX_BLOCK_SYSEX_BYTES - 1] = 0xF7;
    assert_eq!(
        block(
            &mut plugin,
            &Events::from_iter([Event::control_change(5, 0, 124, 0)])
        )
        .unwrap(),
        [Event::sysex(5, &message)]
    );
    // Reaching the limit without F7 cannot produce a valid message within the budget: it is
    // refused.
    let processor = plugin.processor();
    assert!(
        block(
            &mut plugin,
            &Events::from_iter([Event::control_change(0, 0, 125, 0)])
        )
        .unwrap()
        .is_empty()
    );
    assert_eq!(processor.take_refused_events(), 1);
    assert!(
        block(
            &mut plugin,
            &Events::from_iter([Event::control_change(0, 0, 124, 0)])
        )
        .unwrap()
        .is_empty()
    );
    let note = Event::note_on(7, 0, 60, 1);
    assert_eq!(
        block(&mut plugin, &Events::from_iter([note])).unwrap(),
        [note]
    );
}

#[test]
fn clocks_do_not_hide_system_exclusive_byte_overflow() {
    let mut plugin = prepared(vec![0]);
    let processor = plugin.processor();
    let produced = block(
        &mut plugin,
        &Events::from_iter([Event::control_change(0, 0, 125, 1)]),
    )
    .unwrap();
    // The clocks inside the message go out, the one after its overflow too; the message does
    // not.
    assert_eq!(produced, [Event::midi(0, [0xF8, 0, 0]); 2]);
    assert_eq!(processor.take_refused_events(), 1);
}

#[test]
fn the_main_configuration_prepares_the_first_output() {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
    plugin
        .prepare(&plughost_core::ProcessConfig::new(
            48_000.0,
            512,
            SampleFormat::F32,
            Layout::None,
            Layout::Stereo,
        ))
        .unwrap();
    let produced = block(
        &mut plugin,
        &Events::from_iter([Event::note_on(3, 0, 64, 90)]),
    )
    .unwrap();
    assert_eq!(produced, [Event::note_on(3, 0, 64, 90)]);
}

#[test]
fn oversized_system_exclusive_input_is_rejected() {
    let mut plugin = prepared(vec![0]);
    let message = |length: usize| {
        let mut bytes = vec![1; length];
        bytes[0] = 0xF0;
        bytes[length - 1] = 0xF7;
        bytes
    };
    let longest = message(u16::MAX as usize);
    let events = Events::from_iter([Event::sysex(7, &longest), Event::note_on(8, 0, 60, 90)]);
    let produced = block(&mut plugin, &events).unwrap();
    assert_eq!(produced.len(), 2);
    assert_eq!(produced.get(0), events.get(0));
    assert_eq!(produced.get(1), events.get(1));

    let rejected = block(
        &mut plugin,
        &Events::from_iter([
            Event::note_on(3, 0, 64, 90),
            Event::sysex(7, &message(MAX_BLOCK_SYSEX_BYTES)),
        ]),
    );
    assert_eq!(
        rejected.unwrap_err().input_error(),
        Some(plughost_core::InputError::EventCapacity)
    );
    // Nothing of the rejected block reached the unit.
    assert!(block(&mut plugin, &Events::new()).unwrap().is_empty());
}

#[test]
fn a_unit_prepared_with_no_output_receives_and_sends_midi_as_it_renders() {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
    let buses = plugin
        .prepare_audio(
            &AudioConfig::new(48_000.0, 512, SampleFormat::F32, Vec::new(), Vec::new())
                .with_events(EventConfig::new(vec![0], vec![0])),
        )
        .unwrap();
    assert!(
        buses
            .iter()
            .all(|bus| bus.direction != AudioDirection::Output || bus.active == Some(false)),
        "{buses:?}"
    );
    let note = Event::note_on(3, 0, 64, 90);
    let mut produced = Events::for_block();
    plugin
        .processor()
        .process_audio_f32(
            &plughost_core::BlockContext::new(512),
            &[],
            &mut [],
            &[],
            &Events::from_iter([note]),
            &mut produced,
        )
        .unwrap();
    assert_eq!(produced, [note]);
}

#[test]
fn a_unit_without_audio_outputs_renders_into_no_buffers_and_sends_midi() {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&registered(SILENT)) }.unwrap();
    let buses = plugin
        .prepare_audio(
            &AudioConfig::new(48_000.0, 512, SampleFormat::F32, Vec::new(), Vec::new())
                .with_events(EventConfig::new(vec![0], vec![0])),
        )
        .unwrap();
    assert_eq!(buses, []);
    SILENT_RENDERS.lock().unwrap().clear();
    let note = Event::note_on(3, 0, 64, 90);
    for _ in 0..2 {
        let mut produced = Events::for_block();
        plugin
            .processor()
            .process_audio_f32(
                &plughost_core::BlockContext::new(512),
                &[],
                &mut [],
                &[],
                &Events::from_iter([note]),
                &mut produced,
            )
            .unwrap();
        assert_eq!(produced, [note]);
    }
    assert_eq!(*SILENT_RENDERS.lock().unwrap(), [(0, 0); 2]);
}
