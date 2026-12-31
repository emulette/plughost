//! Xlib's error handler. The helper does not use Xlib, but plugins do, and Xlib's own handler ends
//! the process on any error, such as one about a window that is gone by then.

use std::ffi::{c_int, c_uchar, c_ulong, c_void};
use std::sync::OnceLock;

use plughost_core::DiagnosticSeverity;
use plughost_core::internal::DiagnosticBuffer;

/// Xlib's `XErrorEvent`.
#[repr(C)]
struct ErrorEvent {
    kind: c_int,
    display: *mut c_void,
    resource: c_ulong,
    serial: c_ulong,
    error: c_uchar,
    request: c_uchar,
    minor: c_uchar,
}

type Handler = unsafe extern "C" fn(*mut c_void, *mut ErrorEvent) -> c_int;
type SetErrorHandler = unsafe extern "C" fn(Option<Handler>) -> Option<Handler>;

/// Where the errors go. Xlib calls its handler with nothing of the host's.
static DIAGNOSTICS: OnceLock<DiagnosticBuffer> = OnceLock::new();

/// Has [`handle_errors`] report to `diagnostics`.
pub(crate) fn report_errors_in(diagnostics: &DiagnosticBuffer) {
    DIAGNOSTICS.get_or_init(|| diagnostics.clone());
}

/// Has Xlib report errors and go on. It is called before each editor opens, not once: a toolkit
/// that ends with its plugin puts back the handler that it found, which may be Xlib's own.
pub(super) fn handle_errors() {
    static SET: OnceLock<Option<SetErrorHandler>> = OnceLock::new();
    let set = SET.get_or_init(|| {
        let find = function(c"XSetErrorHandler")?;
        // SAFETY: Xlib declares `XSetErrorHandler` with this signature.
        Some(unsafe { std::mem::transmute::<*mut c_void, SetErrorHandler>(find) })
    });
    if let Some(set) = set {
        // SAFETY: Xlib is never unloaded, and `report` is a handler as Xlib declares them.
        unsafe { set(Some(report)) };
    }
}

/// The Xlib function `name`, in the library the plugins use too; `None` where it is not installed.
fn function(name: &std::ffi::CStr) -> Option<*mut c_void> {
    // SAFETY: loading Xlib runs no code that asks anything of this process. It stays loaded, so
    // the function outlives every use.
    let library = unsafe { libc::dlopen(c"libX11.so.6".as_ptr(), libc::RTLD_LAZY) };
    if library.is_null() {
        return None;
    }
    // SAFETY: `library` was loaded above, and `name` ends with a null.
    let function = unsafe { libc::dlsym(library, name.as_ptr()) };
    (!function.is_null()).then_some(function)
}

/// # Safety
///
/// Xlib calls it, on the thread that uses the connection, with a valid `event`.
unsafe extern "C" fn report(_display: *mut c_void, event: *mut ErrorEvent) -> c_int {
    // SAFETY: Xlib passes a valid event for the duration of the call.
    let event = unsafe { &*event };
    if let Some(diagnostics) = DIAGNOSTICS.get() {
        let message = format!(
            "a plugin's X11 request {}.{} failed with error {}",
            event.request, event.minor, event.error
        );
        diagnostics.record(DiagnosticSeverity::Warning, &message, None, None);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs Xlib and an X11 display"]
    fn an_error_of_a_plugin_s_x11_request_is_reported_and_does_not_end_the_process() {
        type Open = unsafe extern "C" fn(*const std::ffi::c_char) -> *mut c_void;
        type Unmap = unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int;
        type Sync = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
        type Close = unsafe extern "C" fn(*mut c_void) -> c_int;
        let function = |name| function(name).unwrap();
        // SAFETY: Xlib declares each function with the signature of its type.
        let (open, unmap, sync, close) = unsafe {
            (
                std::mem::transmute::<*mut c_void, Open>(function(c"XOpenDisplay")),
                std::mem::transmute::<*mut c_void, Unmap>(function(c"XUnmapWindow")),
                std::mem::transmute::<*mut c_void, Sync>(function(c"XSync")),
                std::mem::transmute::<*mut c_void, Close>(function(c"XCloseDisplay")),
            )
        };
        let diagnostics = DiagnosticBuffer::default();
        report_errors_in(&diagnostics);
        handle_errors();
        const NO_WINDOW: c_ulong = 1;
        // SAFETY: the display is open until it is closed last; an unknown window is the fault.
        unsafe {
            let display = open(std::ptr::null());
            assert!(!display.is_null());
            unmap(display, NO_WINDOW);
            sync(display, 0);
            close(display);
        }
        assert_eq!(diagnostics.take().records.len(), 1);
    }
}
