//! PreSonus `IGainReductionInfo` on the edit controller (ipslgainreduction.h).
use vst3::ComPtr;
use vst3::Steinberg::Vst::IEditController;
use vst3::Steinberg::{FUnknown, FUnknownVtbl};
use vst3::com_scrape_types::Unknown;

use crate::errors::{Error, Repr};

// The public-domain PreSonus Plug-In Extensions define one method after FUnknown.
#[repr(C)]
struct ReductionTable {
    base: FUnknownVtbl,
    get_gain_reduction_value_in_db: unsafe extern "system" fn(*mut FUnknown) -> f64,
}

pub(super) fn read(controller: &ComPtr<IEditController>) -> Result<f64, Error> {
    // uid arranges the native TUID bytes for the target, including COM byte order on Windows.
    let iid = vst3::uid(0x8e3c292c, 0x95924f9d, 0xb2590b1e, 0x100e4198).map(|byte| byte as u8);
    // SAFETY: IEditController derives from FUnknown. A successful query gives us a reference
    // to the requested interface, whose FUnknown prefix lets ComPtr release it on return.
    let meter = unsafe {
        FUnknown::query_interface(controller.as_ptr().cast(), &iid)
            .and_then(|raw| ComPtr::<FUnknown>::from_raw(raw.cast()))
    }
    .ok_or_else(|| Error::new(Repr::GainMeterUnsupported))?;
    // SAFETY: the requested IID identifies ReductionTable. The owning thread calls the getter
    // on the queried controller interface, kept alive by meter for the entire call.
    let db = unsafe {
        let table = (*meter.as_ptr()).vtbl.cast::<ReductionTable>();
        ((*table).get_gain_reduction_value_in_db)(meter.as_ptr())
    };
    if db.is_finite() {
        Ok(db)
    } else {
        Err(Error::new(Repr::InvalidReading))
    }
}
