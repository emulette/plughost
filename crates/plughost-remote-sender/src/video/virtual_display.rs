//! A virtual display for a Mac without a display besides its main one, made with CoreGraphics' private
//! `CGVirtualDisplay`.

use std::ffi::CString;
use std::time::{Duration, Instant};

use dispatch2::DispatchQueue;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool, VerificationError};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_app_kit::NSApplication;
use objc2_core_foundation::CGSize;
use objc2_core_graphics::CGDisplayCopyDisplayMode;
use objc2_foundation::{NSArray, NSDate, NSRunLoop, NSString};

use crate::video::displays;
use crate::video::errors::DisplayError;

/// A 24-inch 16:9 display: one sized to its pixels reads as a television, and macOS asks how to use it before
/// bringing it up.
const MILLIMETERS: CGSize = CGSize {
    width: 531.0,
    height: 299.0,
};
const REFRESH_RATE: f64 = 60.0;
const NAME: &str = "plughost Sessions";
/// "PH", for the vendor and the product.
const VENDOR: u32 = 0x5048;
/// The same serial in every run, so macOS takes the display for the one it saw before instead of remembering a new
/// one.
const SERIAL: u32 = 0x5048_0001;
/// How long the display may take to come up among the active displays with a mode.
const LISTING: Duration = Duration::from_secs(5);
/// How long the main run loop runs between looks at the active displays.
const LISTING_EVERY: Duration = Duration::from_millis(50);

/// A virtual display sessions show on, for a Mac without a display besides its main one; it is there until this
/// value is dropped or its process ends. It is not built in, and while another display stays the main one the sender
/// takes it for a session display like an HDMI dummy plug: name its [`id`](Self::id) in [`SenderConfig::displays`] or
/// let the sender use every session display. On a Mac with no other display it becomes the main one, which the sender
/// does not use, as the menu bar and the Dock are there; such a Mac needs a dummy plug.
///
/// Experimental. `CGVirtualDisplay` is a private CoreGraphics class reached by name, so a macOS update may change or
/// remove it; [`new`](Self::new) checks the classes and the methods it calls and reports a change as an error. Each
/// display made and removed, a failed [`new`](Self::new) included, leaves ColorSync work that only a restart clears,
/// and after a few the window server stops answering display queries. Make one per login session and do not retry in
/// a loop: a process that runs from login to logout makes it and gives the sender its identifier. The serial is the
/// same every time, so macOS takes it for the display it saw before; two at once would share it.
///
/// The value stays on the thread that made it, the main thread: it is neither `Send` nor `Sync`.
///
/// It is 1920 by 1080 points at scale 1 (at 2, small text is sharper but each frame takes longer to encode and input
/// reaches the picture later), and stays where macOS arranges it, as moving it while editors are open moves their
/// windows out of their regions.
///
/// [`SenderConfig::displays`]: crate::SenderConfig::displays
#[derive(Debug)]
pub struct VirtualDisplay {
    /// Held for its release, which removes the display.
    _display: Retained<AnyObject>,
    id: u32,
}

impl VirtualDisplay {
    /// The display's width in points and pixels.
    pub const WIDTH: u32 = 1920;
    /// The display's height in points and pixels.
    pub const HEIGHT: u32 = 1080;

    /// Makes the display and waits, running the main run loop, until it is among the active displays with a mode, the
    /// one the sender keeps it at. Call it on the main thread of a process in the logged-in GUI session.
    ///
    /// # Errors
    ///
    /// Fails when it is not called on the main thread, when CoreGraphics lacks a `CGVirtualDisplay` class or a method
    /// of one as this crate calls it, when CoreGraphics does not make the display, and when the display is not active
    /// with a mode within 5 seconds.
    pub fn new() -> Result<Self, DisplayError> {
        let main_thread = MainThreadMarker::new().ok_or(DisplayError::NotMainThread)?;
        let _application = NSApplication::sharedApplication(main_thread);
        let (display, id) = create()?;
        let started = Instant::now();
        while !displays::is_active(id)? || CGDisplayCopyDisplayMode(id).is_none() {
            if started.elapsed() > LISTING {
                return Err(DisplayError::NotListed);
            }
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(
                LISTING_EVERY.as_secs_f64(),
            ));
        }
        tracing::info!(
            display = id,
            width = Self::WIDTH,
            height = Self::HEIGHT,
            "made a virtual display"
        );
        Ok(Self {
            _display: display,
            id,
        })
    }

    /// The display's CoreGraphics identifier.
    pub fn id(&self) -> u32 {
        self.id
    }
}

impl Drop for VirtualDisplay {
    fn drop(&mut self) {
        tracing::info!(display = self.id, "releasing the virtual display");
    }
}

/// The private class `name`, with each of its instance methods `check` sends checked to take and give the types it
/// gives them.
fn class(
    name: &'static str,
    check: impl FnOnce(&AnyClass) -> Result<(), VerificationError>,
) -> Result<&'static AnyClass, DisplayError> {
    let unsupported = DisplayError::Unsupported(name);
    let class = CString::new(name)
        .ok()
        .and_then(|name| AnyClass::get(&name))
        .ok_or(unsupported)?;
    check(class).map_err(|error| {
        tracing::warn!(class = name, %error, "a private CoreGraphics class changed");
        unsupported
    })?;
    Ok(class)
}

/// The private classes that make a virtual display.
struct Classes {
    descriptor: &'static AnyClass,
    display: &'static AnyClass,
    mode: &'static AnyClass,
    settings: &'static AnyClass,
}

/// The private classes, each checked to have the methods `create` sends.
fn classes() -> Result<Classes, DisplayError> {
    type Object = *mut AnyObject;
    let descriptor = class("CGVirtualDisplayDescriptor", |class| {
        class.verify_sel::<(Object,), ()>(sel!(setName:))?;
        class.verify_sel::<(u32,), ()>(sel!(setMaxPixelsWide:))?;
        class.verify_sel::<(u32,), ()>(sel!(setMaxPixelsHigh:))?;
        class.verify_sel::<(CGSize,), ()>(sel!(setSizeInMillimeters:))?;
        class.verify_sel::<(u32,), ()>(sel!(setSerialNum:))?;
        class.verify_sel::<(u32,), ()>(sel!(setProductID:))?;
        class.verify_sel::<(u32,), ()>(sel!(setVendorID:))?;
        class.verify_sel::<(Object,), ()>(sel!(setQueue:))
    })?;
    let display = class("CGVirtualDisplay", |class| {
        class.verify_sel::<(Object,), Object>(sel!(initWithDescriptor:))?;
        class.verify_sel::<(Object,), Bool>(sel!(applySettings:))?;
        class.verify_sel::<(), u32>(sel!(displayID))
    })?;
    let mode = class("CGVirtualDisplayMode", |class| {
        class.verify_sel::<(u32, u32, f64), Object>(sel!(initWithWidth:height:refreshRate:))
    })?;
    let settings = class("CGVirtualDisplaySettings", |class| {
        class.verify_sel::<(Object,), ()>(sel!(setModes:))?;
        class.verify_sel::<(u32,), ()>(sel!(setHiDPI:))
    })?;
    Ok(Classes {
        descriptor,
        display,
        mode,
        settings,
    })
}

/// Creates the display and returns it with its ID. It goes away when the returned object is released.
fn create() -> Result<(Retained<AnyObject>, u32), DisplayError> {
    let classes = classes()?;
    let queue: *const AnyObject = std::ptr::from_ref::<DispatchQueue>(DispatchQueue::main()).cast();
    let (width, height) = (VirtualDisplay::WIDTH, VirtualDisplay::HEIGHT);
    // SAFETY: `classes` checked that each class has the instance methods sent below, with these argument and return
    // types; `new` and `alloc` are NSObject's. Each object is used only while retained here, and the main queue lives
    // for the process.
    unsafe {
        let descriptor: Retained<AnyObject> = msg_send![classes.descriptor, new];
        let _: () = msg_send![&descriptor, setName: &*NSString::from_str(NAME)];
        let _: () = msg_send![&descriptor, setMaxPixelsWide: width];
        let _: () = msg_send![&descriptor, setMaxPixelsHigh: height];
        let _: () = msg_send![&descriptor, setSizeInMillimeters: MILLIMETERS];
        let _: () = msg_send![&descriptor, setSerialNum: SERIAL];
        let _: () = msg_send![&descriptor, setProductID: VENDOR];
        let _: () = msg_send![&descriptor, setVendorID: VENDOR];
        let _: () = msg_send![&descriptor, setQueue: queue];
        let allocated: Allocated<AnyObject> = msg_send![classes.display, alloc];
        let display: Option<Retained<AnyObject>> =
            msg_send![allocated, initWithDescriptor: &*descriptor];
        let display = display.ok_or(DisplayError::NotCreated)?;
        let allocated: Allocated<AnyObject> = msg_send![classes.mode, alloc];
        let mode: Option<Retained<AnyObject>> =
            msg_send![allocated, initWithWidth: width, height: height, refreshRate: REFRESH_RATE];
        let mode = mode.ok_or(DisplayError::NotCreated)?;
        let settings: Retained<AnyObject> = msg_send![classes.settings, new];
        let _: () = msg_send![&settings, setModes: &*NSArray::from_retained_slice(&[mode])];
        let _: () = msg_send![&settings, setHiDPI: 0u32];
        let applied: bool = msg_send![&display, applySettings: &*settings];
        if !applied {
            return Err(DisplayError::NotCreated);
        }
        let id: u32 = msg_send![&display, displayID];
        Ok((display, id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coregraphics_has_the_private_classes_with_the_methods_a_virtual_display_is_made_with() {
        if let Err(error) = classes() {
            panic!("{error}");
        }
    }
}
