//! The factory programs' data through `IProgramListData`: each program's gain, as eight bytes of
//! a little-endian `f64`, which a host can read and replace. Data of the selected program takes
//! effect at once. Gains other than the factory ones are kept in the state, after its own gain,
//! so a state without them leaves out nothing a host checks byte for byte.
use super::*;
use vst3::Steinberg::Vst::{IProgramListDataTrait, ProgramListID};

/// The gain of each program at first: Unity, Quarter and Half.
pub(crate) const GAINS: [f64; 3] = [1.0, 0.25, 0.5];
/// The program list's ID, as `IUnitInfo` gives it.
pub(crate) const LIST: ProgramListID = 100;
/// Marks the program gains in the state.
const TAG: &[u8; 4] = b"prog";

/// Writes the program gains to a state stream, when they are not the factory ones.
///
/// # Safety
///
/// `stream` is live for the duration of the call.
pub(crate) unsafe fn write(stream: &ComRef<'_, IBStream>, gains: [f64; 3]) -> tresult {
    if gains == GAINS {
        return kResultOk;
    }
    let mut bytes = TAG.to_vec();
    bytes.extend(gains.iter().flat_map(|gain| gain.to_le_bytes()));
    let mut written = 0;
    // SAFETY: the caller keeps `stream` live, and it only reads `bytes`, whose length is passed.
    unsafe {
        stream.write(
            bytes.as_mut_ptr().cast(),
            bytes.len() as int32,
            &mut written,
        )
    }
}

/// Reads the program gains after a state's own gain: the factory ones when the state has none.
///
/// # Safety
///
/// `state` is a valid stream, or null, for the duration of the call.
pub(crate) unsafe fn read(state: *mut IBStream) -> [f64; 3] {
    // SAFETY: the caller passes a valid stream or null, which gives `None`.
    let Some(stream) = (unsafe { ComRef::from_raw(state) }) else {
        return GAINS;
    };
    let mut bytes = [0u8; 28];
    let mut read = 0;
    // SAFETY: `stream` is live for this call and `bytes` has room for the bytes asked for.
    let result = unsafe { stream.read(bytes.as_mut_ptr().cast(), 28, &mut read) };
    if result != kResultOk || read != 28 || &bytes[..4] != TAG {
        return GAINS;
    }
    std::array::from_fn(|index| {
        let start = 4 + index * 8;
        f64::from_le_bytes(bytes[start..start + 8].try_into().unwrap())
    })
}

impl<L: Learn> Delay<L> {
    /// The gain of the program the program-change parameter's normalized `value` selects.
    pub(crate) fn program_gain(&self, value: f64) -> f64 {
        lock(&self.programs)[(value * 2.0).round() as usize]
    }
}

impl<L: Learn> IProgramListDataTrait for Delay<L> {
    unsafe fn programDataSupported(&self, list: ProgramListID) -> tresult {
        if list == LIST {
            kResultTrue
        } else {
            kResultFalse
        }
    }

    unsafe fn getProgramData(
        &self,
        list: ProgramListID,
        index: int32,
        data: *mut IBStream,
    ) -> tresult {
        let Some(gain) = usize::try_from(index)
            .ok()
            .filter(|_| list == LIST)
            .and_then(|index| lock(&self.programs).get(index).copied())
        else {
            return kInvalidArgument;
        };
        // SAFETY: the host passes a valid stream, or null, which gives `None`.
        let Some(stream) = (unsafe { ComRef::from_raw(data) }) else {
            return kInvalidArgument;
        };
        let bytes = gain.to_le_bytes();
        let mut written = 0;
        // SAFETY: `stream` is live and only reads the 8 bytes of `bytes`.
        let result = unsafe { stream.write(bytes.as_ptr().cast_mut().cast(), 8, &mut written) };
        if result == kResultOk && written == 8 {
            kResultOk
        } else {
            kResultFalse
        }
    }

    unsafe fn setProgramData(
        &self,
        list: ProgramListID,
        index: int32,
        data: *mut IBStream,
    ) -> tresult {
        let Some(index) = usize::try_from(index)
            .ok()
            .filter(|&index| list == LIST && index < GAINS.len())
        else {
            return kInvalidArgument;
        };
        // SAFETY: the host passes a valid stream, or null, which gives `None`.
        let Some(gain) = (unsafe { Self::read_gain(data) }).filter(|gain| gain.is_finite()) else {
            return kResultFalse;
        };
        lock(&self.programs)[index] = gain;
        let mut values = lock(&self.values);
        if (values[PROGRAM as usize] * 2.0).round() as usize == index {
            values[GAIN as usize] = gain;
            *lock(&self.gain) = gain;
        }
        kResultOk
    }
}
