use objc2_audio_toolbox::{
    AUAudioUnit, AUAudioUnitV2Bridge, AudioUnitGetPropertyInfo, kAudioUnitProperty_BypassEffect,
    kAudioUnitScope_Global,
};
use plughost_core::{PluginKind, Support};

use super::Plugin;

/// Whether the unit has a native bypass. A version 2 unit of any kind has one when
/// `kAudioUnitProperty_BypassEffect` is a writable `UInt32`, as instruments and MIDI processors
/// may have too, though `AUBase`'s music device does not. A version 3 unit has no such property
/// to ask: `AUAudioUnit` stores `shouldBypassEffect` whether the unit heeds it or not, so only an
/// effect's bypass is taken as possible.
pub(super) fn support(unit: &AUAudioUnit, kind: PluginKind) -> Support {
    let Some(bridge) = unit.downcast_ref::<AUAudioUnitV2Bridge>() else {
        return if matches!(
            kind,
            PluginKind::Effect | PluginKind::MidiEffect | PluginKind::MusicEffect
        ) {
            Support::Unknown
        } else {
            Support::Unsupported
        };
    };
    let mut bytes = 0;
    let mut writable = 0;
    // SAFETY: the bridge's AudioUnit lives as long as the bridge, and the outputs are locals.
    let status = unsafe {
        AudioUnitGetPropertyInfo(
            bridge.audioUnit(),
            kAudioUnitProperty_BypassEffect,
            kAudioUnitScope_Global,
            0,
            &mut bytes,
            &mut writable,
        )
    };
    (status == 0 && writable != 0 && bytes == size_of::<u32>() as u32).into()
}

impl Plugin {}
