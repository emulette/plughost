//! An AUv3 instrument this test registers in its own process that gives no block to schedule MIDI
//! events, so nothing can reach it: it has no event input port, as it has no note input.

#![cfg(target_os = "macos")]

use std::cell::OnceCell;
use std::sync::Once;

use objc2::rc::{Allocated, Retained};
use objc2::{AnyThread, ClassType, DefinedClass, define_class, msg_send};
use objc2_audio_toolbox::{
    AUAudioUnit, AUAudioUnitBus, AUAudioUnitBusArray, AUAudioUnitBusType, AUScheduleMIDIEventBlock,
    AudioComponentDescription, AudioComponentInstantiationOptions, kAudioUnitType_MusicDevice,
};
use objc2_avf_audio::AVAudioFormat;
use objc2_foundation::{NSArray, NSError, NSString};
use plughost_core::{AudioDirection, Support};
use plughost_formats::HostedPlugin;
use plughost_formats::au::{self, Plugin};

#[derive(Default)]
struct Ivars {
    inputs: OnceCell<Retained<AUAudioUnitBusArray>>,
    outputs: OnceCell<Retained<AUAudioUnitBusArray>>,
}

define_class!(
    #[unsafe(super(AUAudioUnit))]
    #[ivars = Ivars]
    struct DeafUnit;

    impl DeafUnit {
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

        #[unsafe(method(scheduleMIDIEventBlock))]
        fn schedule_midi_event_block(&self) -> AUScheduleMIDIEventBlock {
            std::ptr::null_mut()
        }
    }
);

impl DeafUnit {
    fn build(
        this: Allocated<Self>,
        description: AudioComponentDescription,
        options: AudioComponentInstantiationOptions,
        error: *mut *mut NSError,
    ) -> Option<Retained<Self>> {
        let this = this.set_ivars(Ivars::default());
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
        let _ = this
            .ivars()
            .outputs
            .set(array(AUAudioUnitBusType::Output, &[bus.ok()?]));
        Some(this)
    }
}

/// Registers the unit once and returns its class ID.
fn class_id() -> String {
    static REGISTER: Once = Once::new();
    // SAFETY: the class is an AUAudioUnit subclass, and the description and name are values.
    REGISTER.call_once(|| unsafe {
        AUAudioUnit::registerSubclass_asComponentDescription_name_version(
            DeafUnit::class(),
            AudioComponentDescription {
                componentType: kAudioUnitType_MusicDevice,
                componentSubType: u32::from_be_bytes(*b"deaf"),
                componentManufacturer: u32::from_be_bytes(*b"Plgh"),
                componentFlags: 0,
                componentFlagsMask: 0,
            },
            &NSString::from_str("plughost: deaf instrument"),
            1,
        );
    });
    au::components()
        .into_iter()
        .find(|component| component.name == "deaf instrument")
        .unwrap()
        .id
        .class_id()
        .to_string()
}

#[test]
fn an_instrument_without_a_midi_event_block_has_no_event_input() {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
    assert_eq!(
        plugin.capabilities().unwrap().note_input,
        Support::Unsupported
    );
    let inputs: Vec<_> = plugin
        .event_ports()
        .unwrap()
        .into_iter()
        .filter(|port| port.direction == AudioDirection::Input)
        .collect();
    assert!(inputs.is_empty(), "{inputs:?}");
}
