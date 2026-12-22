//! The locale the plugins' code runs in: the user's, but for numbers, whose decimal separator is
//! always a point. A plugin that sets the process's locale, as some toolkits do, would otherwise
//! have every plugin of the chain read and write "0,5" for the "0.5" of its states and presets
//! where the user's language has a comma.

/// Gives the calling thread that locale, whatever a plugin sets for the process afterwards.
/// Threads that plugins start have the process's.
pub(crate) fn enter() {
    let numbers = c"C".as_ptr();
    let none = std::ptr::null_mut();
    // SAFETY: the names are NUL-terminated literals, `newlocale` takes the locale it made before
    // or none, and the thread's locale is never freed. The environment is only read, which the
    // helper never changes.
    unsafe {
        // The user's locale may not be installed.
        let mut user = libc::newlocale(libc::LC_ALL_MASK, c"".as_ptr(), none);
        if user.is_null() {
            user = libc::newlocale(libc::LC_ALL_MASK, c"C.UTF-8".as_ptr(), none);
        }
        let locale = libc::newlocale(libc::LC_NUMERIC_MASK, numbers, user);
        if !locale.is_null() {
            libc::uselocale(locale);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::{CStr, c_double};

    use super::*;

    unsafe extern "C" {
        fn atof(text: *const std::ffi::c_char) -> c_double;
    }

    /// What C code of this thread reads "0.5" as.
    fn half() -> f64 {
        // SAFETY: the text is a NUL-terminated literal.
        unsafe { atof(c"0.5".as_ptr()) }
    }

    #[test]
    fn numbers_keep_their_point_when_a_plugin_sets_a_locale_with_a_comma() {
        const COMMA: [&CStr; 3] = [c"de_DE.UTF-8", c"fr_FR.UTF-8", c"en_DK.UTF-8"];
        // SAFETY: the names are NUL-terminated literals, and no other test of this executable
        // depends on the process's locale.
        let set = |name: &CStr| unsafe { !libc::setlocale(libc::LC_ALL, name.as_ptr()).is_null() };
        assert!(
            COMMA.into_iter().any(set),
            "the test needs one of the locales {COMMA:?}"
        );
        let (without, with) = std::thread::spawn(|| {
            let without = half();
            enter();
            (without, half())
        })
        .join()
        .unwrap();
        set(c"C");
        assert_eq!((without, with), (0.0, 0.5));
    }
}
