//! Audio Unit bus negotiation against an AUv3 this test registers in its own process, once as an
//! instrument and once as an effect. Like JUCE's units, it has a stereo input and output and lists
//! only the channel pairs with its input on: 1 in 1 out, and 2 in 2 out.

#![cfg(target_os = "macos")]

mod au_unit;

use std::cell::OnceCell;
use std::sync::Once;

use block2::{DynBlock, RcBlock};
use objc2::rc::{Allocated, Retained};
use objc2::{DefinedClass, define_class, msg_send};
use objc2_audio_toolbox::{
    AUAudioUnit, AUAudioUnitBusArray, AudioComponentDescription,
    AudioComponentInstantiationOptions, kAudioUnitType_Effect, kAudioUnitType_MusicDevice,
};
use objc2_foundation::{NSArray, NSError, NSNumber};
use plughost_core::{Layout, ProcessConfig, SampleFormat};
use plughost_formats::HostedPlugin;
use plughost_formats::au::Plugin;

#[derive(Default)]
struct Ivars {
    inputs: OnceCell<Retained<AUAudioUnitBusArray>>,
    outputs: OnceCell<Retained<AUAudioUnitBusArray>>,
    render: OnceCell<RcBlock<au_unit::InternalRender>>,
}

define_class!(
    #[unsafe(super(AUAudioUnit))]
    #[ivars = Ivars]
    struct PairedUnit;

    impl PairedUnit {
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

        #[unsafe(method_id(channelCapabilities))]
        fn channel_capabilities(&self) -> Retained<NSArray<NSNumber>> {
            NSArray::from_retained_slice(&[1, 1, 2, 2].map(NSNumber::new_i32))
        }

        #[unsafe(method(internalRenderBlock))]
        fn internal_render_block(&self) -> *mut DynBlock<au_unit::InternalRender> {
            let render = self.ivars().render.get_or_init(au_unit::silent_render);
            RcBlock::as_ptr(render)
        }
    }
);

impl PairedUnit {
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
        let (inputs, outputs) = au_unit::bus_arrays(&this, 1, 1)?;
        let _ = this.ivars().inputs.set(inputs);
        let _ = this.ivars().outputs.set(outputs);
        Some(this)
    }
}

/// Registers the class once under both types and returns the class ID of `kind`.
fn class_id(kind: u32) -> String {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        for kind in [kAudioUnitType_MusicDevice, kAudioUnitType_Effect] {
            au_unit::register::<PairedUnit>(kind, *b"pair", "paired");
        }
    });
    au_unit::class_id(kind, "paired")
}

fn prepare(kind: u32, input: Layout) -> Result<(), plughost_formats::Error> {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    unsafe { Plugin::new(&class_id(kind)) }
        .unwrap()
        .prepare(&ProcessConfig::new(
            48_000.0,
            512,
            SampleFormat::F32,
            input,
            Layout::Stereo,
        ))
}

#[test]
fn an_instrument_leaves_its_input_off_whatever_channel_pairs_it_lists() {
    prepare(kAudioUnitType_MusicDevice, Layout::None).unwrap();
    prepare(kAudioUnitType_MusicDevice, Layout::Stereo).unwrap();
}

#[test]
fn an_effect_keeps_to_its_channel_pairs() {
    assert_eq!(
        prepare(kAudioUnitType_Effect, Layout::None)
            .unwrap_err()
            .kind(),
        plughost_core::FailureKind::Configuration
    );
    prepare(kAudioUnitType_Effect, Layout::Stereo).unwrap();
}
