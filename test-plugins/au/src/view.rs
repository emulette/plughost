//! The editor: the view factory class the unit names in `kAudioUnitProperty_CocoaUI`, in the
//! unit's own bundle. The class is registered with the runtime the first time the unit names it,
//! under one name for every bundle of this binary.

use std::ffi::{CStr, OsStr, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyProtocol, ClassBuilder, NSObject, Sel};
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::NSView;
use objc2_audio_toolbox::{AudioUnit, AudioUnitCocoaViewInfo};
use objc2_core_foundation::{CFRetained, CFString, CFURL};
use objc2_foundation::{NSPoint, NSRect, NSSize};

const FACTORY: &CStr = c"PlughostTestAUViewFactory";
const WIDTH: f64 = 400.0;
const HEIGHT: f64 = 200.0;

/// The factory class, registered once in the process. Another bundle of this binary may have
/// registered it first; its methods are the same.
fn register() {
    let Some(mut builder) = ClassBuilder::new(FACTORY, NSObject::class()) else {
        return;
    };
    // SAFETY: each function has the signature its selector's method takes.
    unsafe {
        builder.add_method(
            sel!(interfaceVersion),
            interface_version as unsafe extern "C-unwind" fn(*mut NSObject, Sel) -> u32,
        );
        builder.add_method(
            sel!(uiViewForAudioUnit:withSize:),
            view as unsafe extern "C-unwind" fn(
                *mut NSObject,
                Sel,
                AudioUnit,
                NSSize,
            ) -> *mut NSView,
        );
    }
    if let Some(protocol) = AnyProtocol::get(c"AUCocoaUIBase") {
        builder.add_protocol(protocol);
    }
    builder.register();
}

unsafe extern "C-unwind" fn interface_version(_: *mut NSObject, _: Sel) -> u32 {
    0
}

unsafe extern "C-unwind" fn view(_: *mut NSObject, _: Sel, _: AudioUnit, _: NSSize) -> *mut NSView {
    let Some(mtm) = MainThreadMarker::new() else {
        return std::ptr::null_mut();
    };
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, HEIGHT));
    Retained::autorelease_return(NSView::initWithFrame(NSView::alloc(mtm), frame))
}

/// The bundle this binary was loaded from: `<bundle>/Contents/MacOS/<executable>`.
fn bundle() -> Option<CFRetained<CFURL>> {
    // SAFETY: Dl_info is plain data, which dladdr fills.
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    // SAFETY: the address is a function of this binary.
    if unsafe { libc::dladdr(bundle as *const c_void, &mut info) } == 0 || info.dli_fname.is_null()
    {
        return None;
    }
    // SAFETY: dladdr returned a NUL-terminated path that lives as long as the image.
    let executable = OsStr::from_bytes(unsafe { CStr::from_ptr(info.dli_fname) }.to_bytes());
    let bundle = Path::new(executable).parent()?.parent()?.parent()?;
    CFURL::from_directory_path(bundle)
}

/// The view factory's bundle and class, retained for the caller of the property to release.
pub(crate) fn info() -> Option<AudioUnitCocoaViewInfo> {
    if AnyClass::get(FACTORY).is_none() {
        register();
    }
    let location = bundle()?;
    let class = CFString::from_str(FACTORY.to_str().ok()?);
    Some(AudioUnitCocoaViewInfo {
        mCocoaAUViewBundleLocation: CFRetained::into_raw(location),
        mCocoaAUViewClass: [CFRetained::into_raw(class)],
    })
}
