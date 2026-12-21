//! Whether this process has the two permissions a plugin editor session needs: screen recording, which the capture
//! reads the region with, and accessibility, without which the Mac's own mouse still reaches the editors. Each is only
//! looked at; nothing asks the person at the Mac for it.

use objc2_core_graphics::CGPreflightScreenCaptureAccess;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

/// Whether this process may record the screen.
pub(crate) fn screen_recording() -> bool {
    CGPreflightScreenCaptureAccess()
}

/// Whether this process is trusted for accessibility.
pub(crate) fn accessibility() -> bool {
    // SAFETY: AXIsProcessTrusted takes no argument and only reads this process's trust.
    unsafe { AXIsProcessTrusted() }
}
