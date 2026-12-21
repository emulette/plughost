//! The file stem of the module a test plug-in's code was loaded from, which tells the copies of one
//! binary, each under its own bundle name, apart. The fixtures include this file by path.

/// The file stem of the loaded module that holds this code, such as `plughost-test-delay`.
///
/// # Panics
///
/// If the system does not know the module, which a loaded module always is to it.
#[cfg(target_os = "macos")]
pub(crate) fn module_stem() -> String {
    // SAFETY: `dladdr` fills `info` for an address inside this loaded image, and `dli_fname` is a
    // NUL-terminated path that stays valid while the image is loaded.
    let path = unsafe {
        let mut info = std::mem::zeroed::<libc::Dl_info>();
        assert_ne!(
            libc::dladdr(module_stem as *const std::ffi::c_void, &mut info),
            0,
            "the system does not know the test plug-in's module"
        );
        std::ffi::CStr::from_ptr(info.dli_fname)
            .to_string_lossy()
            .into_owned()
    };
    file_stem(&path)
}

/// The file stem of the loaded module that holds this code, such as `plughost-test-delay`.
///
/// # Panics
///
/// If the system does not know the module, which a loaded module always is to it.
#[cfg(target_os = "windows")]
pub(crate) fn module_stem() -> String {
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    let mut path = [0u16; 1024];
    // SAFETY: the address is inside this module, and the buffer length is passed along.
    let length = unsafe {
        let mut module = std::ptr::null_mut();
        let found = GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            module_stem as *const u16,
            &mut module,
        );
        assert_ne!(
            found, 0,
            "the system does not know the test plug-in's module"
        );
        GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) as usize
    };
    file_stem(&String::from_utf16_lossy(&path[..length]))
}

fn file_stem(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned())
}
