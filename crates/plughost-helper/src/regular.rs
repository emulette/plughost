//! A helper that is a regular application while it shows an editor, with an icon in the Dock. The
//! Dock and the end of the user's session ask it to quit with an Apple event. AppKit's own answer
//! ends the process, and with it edits that the application has yet to save.

use std::cell::{Cell, OnceCell};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager};

/// `kCoreEventClass`.
const CORE_EVENT: u32 = u32::from_be_bytes(*b"aevt");
/// `kAEQuitApplication`.
const QUIT: u32 = u32::from_be_bytes(*b"quit");
/// `kAEQuitReason`, which a quit event has as the user logs out, restarts or shuts down.
const REASON: u32 = u32::from_be_bytes(*b"why?");

/// How long the application has to save what was edited and drop the chain once its editors closed
/// as the session ends. `plughost edit` looks for that every 200 ms, and macOS gives up ending the
/// session when an application has not quit in about 45 seconds.
const SAVING: Duration = Duration::from_secs(5);

thread_local! {
    static ENABLED: Cell<bool> = const { Cell::new(false) };
    /// How many editors are open.
    static EDITORS: Cell<u32> = const { Cell::new(0) };
    static HANDLER: OnceCell<Retained<Handler>> = const { OnceCell::new() };
    /// The editors are to close.
    static CLOSE: Cell<bool> = const { Cell::new(false) };
    /// When the helper ends, once the session does.
    static END: Cell<Option<Instant>> = const { Cell::new(None) };
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PlughostQuitHandler"]
    struct Handler;

    impl Handler {
        /// Only notes the event, as it may come in a loop a plugin runs.
        #[unsafe(method(quit:reply:))]
        fn quit(&self, event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            CLOSE.set(true);
            // SAFETY: the method takes a four-character code and returns a descriptor or nil.
            let reason: Option<Retained<NSAppleEventDescriptor>> =
                unsafe { msg_send![event, attributeDescriptorForKeyword: REASON] };
            if reason.is_some() && END.get().is_none() {
                END.set(Some(Instant::now() + SAVING));
            }
        }
    }
);

/// Has the helper be a regular application while an editor is open. Takes the quit events from
/// AppKit, which sets its handler as the application finishes launching: call it after that.
pub(crate) fn enable(mtm: MainThreadMarker) {
    ENABLED.set(true);
    HANDLER.with(|handler| {
        let handler = handler.get_or_init(|| {
            // SAFETY: NSObject's `init` on a fresh allocation of a class without instance variables.
            unsafe { msg_send![Handler::alloc(mtm), init] }
        });
        let manager = NSAppleEventManager::sharedAppleEventManager();
        // SAFETY: the handler implements the selector with the two descriptors that the manager
        // passes, and lives as long as the thread, the main one.
        unsafe {
            let _: () = msg_send![
                &manager,
                setEventHandler: &**handler,
                andSelector: sel!(quit:reply:),
                forEventClass: CORE_EVENT,
                andEventID: QUIT,
            ];
        }
    });
}

/// Counts a local editor as open until it drops.
pub(crate) struct OpenEditor(MainThreadMarker);

impl OpenEditor {
    /// Call it just before the editor's window comes to the front: the front application then stays
    /// active as the helper becomes a regular one.
    pub(crate) fn new(mtm: MainThreadMarker) -> OpenEditor {
        EDITORS.set(EDITORS.get() + 1);
        if ENABLED.get() && EDITORS.get() == 1 {
            NSApplication::sharedApplication(mtm)
                .setActivationPolicy(NSApplicationActivationPolicy::Regular);
        }
        OpenEditor(mtm)
    }
}

impl Drop for OpenEditor {
    fn drop(&mut self) {
        EDITORS.set(EDITORS.get() - 1);
        if ENABLED.get() && EDITORS.get() == 0 {
            NSApplication::sharedApplication(self.0)
                .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        }
    }
}

/// Whether a quit event came since the last call, for which the editors are to close.
pub(crate) fn take_close() -> bool {
    CLOSE.take()
}

/// Whether the user's session ends and the application had its time to save.
pub(crate) fn session_over() -> bool {
    END.get().is_some_and(|end| Instant::now() >= end)
}
