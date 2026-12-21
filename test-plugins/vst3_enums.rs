//! The VST3 SDK's enum constants as the integers that fields and calls take. The constants have the
//! platform's C enum type, `i32` on Windows and `u32` elsewhere, so each conversion is the identity
//! on one platform and a reinterpretation on the other.

#[cfg(target_os = "windows")]
pub(crate) const fn int32(value: std::ffi::c_int) -> i32 {
    value
}

#[cfg(not(target_os = "windows"))]
pub(crate) const fn int32(value: std::ffi::c_uint) -> i32 {
    value.cast_signed()
}

#[cfg(target_os = "windows")]
pub(crate) const fn uint32(value: std::ffi::c_int) -> u32 {
    value.cast_unsigned()
}

#[cfg(not(target_os = "windows"))]
pub(crate) const fn uint32(value: std::ffi::c_uint) -> u32 {
    value
}
