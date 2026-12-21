//! An AUv3 instrument this test registers in its own process that gives no block to schedule MIDI
//! events, so nothing can reach it: it has no event input port, as it has no note input.

#![cfg(target_os = "macos")]

mod au_unit;

use std::cell::OnceCell;
use std::sync::Once;

use objc2::rc::{Allocated, Retained};
use objc2::{DefinedClass, define_class, msg_send};
use objc2_audio_toolbox::{
    AUAudioUnit, AUAudioUnitBusArray, AUScheduleMIDIEventBlock, AudioComponentDescription,
    AudioComponentInstantiationOptions, kAudioUnitType_MusicDevice,
};
use objc2_foundation::NSError;
use plughost_core::{AudioDirection, Support};
use plughost_formats::HostedPlugin;
use plughost_formats::au::Plugin;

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
        let (inputs, outputs) = au_unit::bus_arrays(&this, 0, 1)?;
        let _ = this.ivars().inputs.set(inputs);
        let _ = this.ivars().outputs.set(outputs);
        Some(this)
    }
}

/// Registers the unit once and returns its class ID.
fn class_id() -> String {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        au_unit::register::<DeafUnit>(kAudioUnitType_MusicDevice, *b"deaf", "deaf instrument");
    });
    au_unit::class_id(kAudioUnitType_MusicDevice, "deaf instrument")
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
