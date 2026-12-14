use objc2_audio_toolbox::{
    AUAudioUnit, AUAudioUnitV2Bridge, AudioUnitGetPropertyInfo, kAudioUnitProperty_BypassEffect,
    kAudioUnitScope_Global,
};
use plughost_core::{BypassState, Support};

use super::{AuError, Plugin};

/// Whether the unit has a native bypass, whatever its kind: a version 2 unit has one when
/// `kAudioUnitProperty_BypassEffect` is a writable `UInt32`, as instruments and MIDI processors
/// may have too, though `AUBase`'s music device does not.
fn support(unit: &AUAudioUnit) -> Support {
    let Some(bridge) = unit.downcast_ref::<AUAudioUnitV2Bridge>() else {
        // AUv3 exposes the property but has no independent bypass capability flag.
        return Support::Unknown;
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

impl Plugin {
    pub(crate) fn bypass(&self) -> Result<BypassState, AuError> {
        let unit = self.shared_unit()?;
        let support = support(&unit);
        Ok(BypassState::new(
            support,
            // SAFETY: a Retained keeps the unit alive, and the call takes plain values.
            (support != Support::Unsupported).then(|| unsafe { unit.shouldBypassEffect() }),
        ))
    }

    /// Sets native bypass without replacing state or overriding native latency/tail reports.
    pub(crate) fn set_bypass(&mut self, enabled: bool) -> Result<(), AuError> {
        let unit = self.shared_unit()?;
        if support(&unit) == Support::Unsupported {
            return Err(AuError::BypassUnsupported);
        }
        // SAFETY: a Retained keeps the unit alive, and the call takes plain values.
        unsafe { unit.setShouldBypassEffect(enabled) };
        // SAFETY: a Retained keeps the unit alive, and the call takes plain values.
        if unsafe { unit.shouldBypassEffect() } != enabled {
            return Err(AuError::BypassUnsupported);
        }
        Ok(())
    }
}
