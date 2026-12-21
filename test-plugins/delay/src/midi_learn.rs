//! The `midi-learn` variant's MIDI learn. Its VST3 side keeps each live MIDI controller the host
//! passes to `onLiveMIDIControllerInput` and saves them, in the order they came, as its controller
//! state: nine bytes each, the event bus (`i32`), channel (`i16`) and controller number (`i16`),
//! little endian, then 1 when the call came on the thread that created the plugin and 0 when not.
//! Every other variant has no MIDI learn and saves no controller state.

use std::sync::Mutex;

use vst3::Class;
use vst3::Steinberg::Vst::{
    CtrlNumber, IAudioProcessor, IComponent, IEditController, IMidiLearn, IMidiLearnTrait,
    IMidiMapping, IProcessContextRequirements, IUnitInfo,
};
use vst3::Steinberg::{int16, int32, kResultOk, tresult};

use crate::{Delay, lock};

/// A plugin's MIDI learn, or none.
pub(crate) trait Learn: Default + Send + Sync + 'static {
    /// The controller state.
    fn saved(&self) -> Vec<u8>;
}

/// No MIDI learn.
#[derive(Default)]
pub(crate) struct NoLearn;

impl Learn for NoLearn {
    fn saved(&self) -> Vec<u8> {
        Vec::new()
    }
}

/// The controllers the host passed, as saved.
#[derive(Default)]
pub(crate) struct Learned(Mutex<Vec<u8>>);

impl Learn for Learned {
    fn saved(&self) -> Vec<u8> {
        lock(&self.0).clone()
    }
}

impl Class for Delay<Learned> {
    type Interfaces = (
        IComponent,
        IAudioProcessor,
        IEditController,
        IMidiMapping,
        IMidiLearn,
        IProcessContextRequirements,
        IUnitInfo,
    );
}

impl IMidiLearnTrait for Delay<Learned> {
    unsafe fn onLiveMIDIControllerInput(
        &self,
        bus: int32,
        channel: int16,
        controller: CtrlNumber,
    ) -> tresult {
        let owner = std::thread::current().id() == self.owner;
        let mut saved = lock(&self.learn.0);
        saved.extend_from_slice(&bus.to_le_bytes());
        saved.extend_from_slice(&channel.to_le_bytes());
        saved.extend_from_slice(&controller.to_le_bytes());
        saved.push(u8::from(owner));
        kResultOk
    }
}
