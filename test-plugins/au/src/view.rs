//! The editor: the view factory class the unit names in `kAudioUnitProperty_CocoaUI`. The classes
//! are registered with the runtime the first time the unit names them, under one name for every
//! bundle of this binary. The view of [`Variant::GrowingView`] grows once it is placed in another.

use std::ffi::CStr;

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyProtocol, ClassBuilder, NSObject, Sel};
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, msg_send, sel};
use objc2_app_kit::NSView;
use objc2_audio_toolbox::{AudioUnit, AudioUnitCocoaViewInfo};
use objc2_core_foundation::{CFBundle, CFRetained, CFString};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use crate::Variant;

const FACTORY: &CStr = c"PlughostTestAUViewFactory";
const GROWING_FACTORY: &CStr = c"PlughostTestAUGrowingViewFactory";
const GROWING_VIEW: &CStr = c"PlughostTestAUGrowingView";
const WIDTH: f64 = 400.0;
const HEIGHT: f64 = 200.0;
/// The size the growing view takes once placed.
const GROWN: NSSize = NSSize::new(480.0, 240.0);

type ViewMethod = unsafe extern "C-unwind" fn(*mut NSObject, Sel, AudioUnit, NSSize) -> *mut NSView;

/// Registers the factory class `name`, whose views come from `view`, once in the process. Another
/// bundle of this binary may have registered it first; its methods are the same.
fn register_factory(name: &CStr, view: ViewMethod) {
    let Some(mut builder) = ClassBuilder::new(name, NSObject::class()) else {
        return;
    };
    // SAFETY: each function has the signature its selector's method takes.
    unsafe {
        builder.add_method(
            sel!(interfaceVersion),
            interface_version as unsafe extern "C-unwind" fn(*mut NSObject, Sel) -> u32,
        );
        builder.add_method(sel!(uiViewForAudioUnit:withSize:), view);
    }
    if let Some(protocol) = AnyProtocol::get(c"AUCocoaUIBase") {
        builder.add_protocol(protocol);
    }
    builder.register();
}

/// Registers the growing view's class once in the process.
fn register_growing_view() {
    let Some(mut builder) = ClassBuilder::new(GROWING_VIEW, NSView::class()) else {
        return;
    };
    // SAFETY: the function has the signature the selector's method takes.
    unsafe {
        builder.add_method(
            sel!(viewDidMoveToSuperview),
            moved as unsafe extern "C-unwind" fn(*mut NSView, Sel),
        );
    }
    builder.register();
}

extern "C-unwind" fn interface_version(_: *mut NSObject, _: Sel) -> u32 {
    0
}

fn first_frame() -> NSRect {
    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, HEIGHT))
}

extern "C-unwind" fn view(_: *mut NSObject, _: Sel, _: AudioUnit, _: NSSize) -> *mut NSView {
    let Some(mtm) = MainThreadMarker::new() else {
        return std::ptr::null_mut();
    };
    Retained::autorelease_return(NSView::initWithFrame(NSView::alloc(mtm), first_frame()))
}

extern "C-unwind" fn growing_view(
    _: *mut NSObject,
    _: Sel,
    _: AudioUnit,
    _: NSSize,
) -> *mut NSView {
    if MainThreadMarker::new().is_none() {
        return std::ptr::null_mut();
    }
    let Some(class) = AnyClass::get(GROWING_VIEW) else {
        return std::ptr::null_mut();
    };
    // SAFETY: the class is an NSView subclass, allocated on the main thread.
    let allocated: Allocated<NSView> = unsafe { msg_send![class, alloc] };
    Retained::autorelease_return(NSView::initWithFrame(allocated, first_frame()))
}

/// The growing view's `viewDidMoveToSuperview`, which `NSView` leaves empty: placed at its first
/// size, the view grows, as one that changes its size itself does.
///
/// # Safety
///
/// `this` is a live view of the growing class, called on the main thread as AppKit does.
unsafe extern "C-unwind" fn moved(this: *mut NSView, _: Sel) {
    // SAFETY: AppKit passes the live view the method was sent to.
    let Some(this) = (unsafe { this.as_ref() }) else {
        return;
    };
    // Removed from its window, the view has grown already.
    if this.frame().size == first_frame().size {
        this.setFrameSize(GROWN);
    }
}

/// The view factory's bundle and class for `variant`, retained for the caller of the property to
/// release.
pub(crate) fn info(variant: Variant) -> Option<AudioUnitCocoaViewInfo> {
    let factory = if variant == Variant::GrowingView {
        if AnyClass::get(GROWING_VIEW).is_none() {
            register_growing_view();
        }
        if AnyClass::get(GROWING_FACTORY).is_none() {
            register_factory(GROWING_FACTORY, growing_view);
        }
        GROWING_FACTORY
    } else {
        if AnyClass::get(FACTORY).is_none() {
            register_factory(FACTORY, view);
        }
        FACTORY
    };
    // The classes are made at run time, so they belong to no image: hosts find them with
    // `classNamed:` in the main bundle of their own process, which `bundleForClass:` reports.
    let location = CFBundle::main_bundle()?.bundle_url()?;
    let class = CFString::from_str(factory.to_str().ok()?);
    Some(AudioUnitCocoaViewInfo {
        mCocoaAUViewBundleLocation: CFRetained::into_raw(location),
        mCocoaAUViewClass: [CFRetained::into_raw(class)],
    })
}
