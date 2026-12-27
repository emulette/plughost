//! Audio Unit v2 frequency responses use the same buffer for input Hz and output magnitudes.

use objc2_audio_toolbox::{
    AUAudioUnit, AUAudioUnitV2Bridge, AudioUnitFrequencyResponseBin, AudioUnitGetProperty,
    AudioUnitGetPropertyInfo, kAudioUnitErr_InvalidProperty, kAudioUnitProperty_FrequencyResponse,
    kAudioUnitScope_Global, kNumberOfResponseFrequencies,
};
use plughost_core::MAX_RESPONSE_FREQUENCIES;
use std::ptr::NonNull;

use crate::au::AuError;
use crate::errors::{Error, Repr};

const _: () = assert!(MAX_RESPONSE_FREQUENCIES == kNumberOfResponseFrequencies as usize);
type Bins = [AudioUnitFrequencyResponseBin; MAX_RESPONSE_FREQUENCIES];

fn bins(hz: &[f64]) -> Bins {
    // Apple's first negative frequency terminates a short request. A missing magnitude is
    // different from a legitimate zero, including a flat EQ reporting its gain in decibels.
    let mut bins = [AudioUnitFrequencyResponseBin {
        mFrequency: -1.0,
        mMagnitude: f64::NAN,
    }; MAX_RESPONSE_FREQUENCIES];
    for (bin, &frequency) in bins.iter_mut().zip(hz) {
        bin.mFrequency = frequency;
    }
    bins
}

pub(super) fn read(unit: &AUAudioUnit, hz: &[f64]) -> Result<Vec<f64>, Error> {
    let bridge = unit
        .downcast_ref::<AUAudioUnitV2Bridge>()
        .ok_or_else(|| Error::new(Repr::FrequencyResponseUnsupported))?;
    // SAFETY: the retained bridge owns the AudioUnit throughout both property reads.
    let audio = unsafe { bridge.audioUnit() };
    let property = kAudioUnitProperty_FrequencyResponse;
    let mut bytes = 0;
    // SAFETY: the output size lives through the call. Writability is an optional output.
    let status = unsafe {
        AudioUnitGetPropertyInfo(
            audio,
            property,
            kAudioUnitScope_Global,
            0,
            &mut bytes,
            std::ptr::null_mut(),
        )
    };
    if status == kAudioUnitErr_InvalidProperty {
        return Err(Error::new(Repr::FrequencyResponseUnsupported));
    }
    if status != 0 {
        return Err(AuError::FrequencyResponse(status).into());
    }
    if bytes as usize != size_of::<Bins>() {
        return Err(Error::new(Repr::InvalidReading));
    }
    let mut bins = bins(hz);
    // SAFETY: the property takes an initialized full-size array, writable for exactly bytes.
    // The AudioUnit uses the pointers only during the call.
    let status = unsafe {
        AudioUnitGetProperty(
            audio,
            property,
            kAudioUnitScope_Global,
            0,
            NonNull::from(&mut bins).cast(),
            NonNull::from(&mut bytes),
        )
    };
    if status != 0 {
        return Err(AuError::FrequencyResponse(status).into());
    }
    if bytes as usize != size_of::<Bins>()
        || bins
            .iter()
            .zip(hz)
            .any(|(bin, &frequency)| bin.mFrequency != frequency || !bin.mMagnitude.is_finite())
    {
        return Err(Error::new(Repr::InvalidReading));
    }
    Ok(bins
        .iter()
        .take(hz.len())
        .map(|bin| bin.mMagnitude)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_preserves_dc_and_repeated_bins_and_marks_the_end() {
        let short = bins(&[0.0, 440.0, 440.0]);
        assert_eq!(short.len(), kNumberOfResponseFrequencies as usize);
        assert_eq!(
            short[..3]
                .iter()
                .map(|bin| bin.mFrequency)
                .collect::<Vec<_>>(),
            [0.0, 440.0, 440.0]
        );
        assert!(short[3].mFrequency < 0.0);
        let full = bins(&[1.0; MAX_RESPONSE_FREQUENCIES]);
        assert_eq!(full.last().unwrap().mFrequency, 1.0);
    }
}
