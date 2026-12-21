//! The displays plugin editor sessions show on: every active display that is neither built in nor the main one, so the
//! menu bar, the Dock and what a person looks at stay off them. On the audio Mac these are HDMI dummy plugs. Each is
//! used at the size and scale macOS gives it, which is chosen in System Settings › Displays. Plugs can be taken out and
//! put in while the sender runs, so the displays are listed again every second.
//!
//! A remote desktop client that connects to the Mac can set a display to the client's size, which leaves a session's
//! region outside its display, so the mode each display had when it was first seen is set back when it changes, also
//! after the display was taken out and put back in under the same identifier.
//!
//! The modes are watched on the main thread with AppKit connected and the main run loop running. A process without
//! that, once it has set a mode itself, goes on reading the mode it set after another process changes it, so a second
//! change would stay.

use std::collections::BTreeMap;
use std::time::Duration;

use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    CGBeginDisplayConfiguration, CGCancelDisplayConfiguration, CGCompleteDisplayConfiguration,
    CGConfigureDisplayWithDisplayMode, CGConfigureOption, CGDisplayBounds, CGDisplayConfigRef,
    CGDisplayCopyDisplayMode, CGDisplayIsBuiltin, CGDisplayIsMain, CGDisplayMode, CGError,
    CGGetActiveDisplayList,
};

use objc2_foundation::{NSDate, NSRunLoop};

use crate::video::errors::DisplayError;

/// More displays than a Mac drives at once.
const MOST_DISPLAYS: u32 = 16;
/// How often the displays are listed and their modes compared with the ones they were first seen with.
const WATCH_EVERY: Duration = Duration::from_secs(1);

/// A display plugin editor sessions show on, with its size in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Display {
    pub id: u32,
    pub width: f64,
    pub height: f64,
}

/// The active displays' identifiers, in the order macOS lists them.
fn active() -> Result<Vec<u32>, DisplayError> {
    let mut ids = [0u32; MOST_DISPLAYS as usize];
    let mut count = 0u32;
    // SAFETY: the list has room for `MOST_DISPLAYS` identifiers and `count` is a valid place for their number.
    let error = unsafe { CGGetActiveDisplayList(MOST_DISPLAYS, ids.as_mut_ptr(), &mut count) };
    if error != CGError::Success {
        return Err(DisplayError::List(error.0));
    }
    Ok(ids[..count as usize].to_vec())
}

/// Whether the display `id` is active.
pub(crate) fn is_active(id: u32) -> Result<bool, DisplayError> {
    Ok(active()?.contains(&id))
}

/// The displays plugin editor sessions show on, in the order macOS lists them.
pub(crate) fn session_displays() -> Result<Vec<Display>, DisplayError> {
    Ok(active()?
        .into_iter()
        .filter(|&id| !CGDisplayIsBuiltin(id) && !CGDisplayIsMain(id))
        .map(|id| {
            let bounds = CGDisplayBounds(id);
            Display {
                id,
                width: bounds.size.width,
                height: bounds.size.height,
            }
        })
        .collect())
}

/// A display seen since the watch began, as it was first seen, with the mode it is kept at.
struct Seen {
    display: Display,
    mode: Option<CFRetained<CGDisplayMode>>,
}

/// Watches the session displays `used` keeps until `stop` says to end, starting from `displays`, the ones listed
/// last. Each time a display comes or goes, `changed` gets the ones there now; each is told at the size it had when
/// first seen, the size its mode is set back to. A display `used` leaves out is neither told nor kept at its mode.
/// Call it on the main thread, which it keeps running AppKit's run loop.
pub(crate) fn watch(
    displays: &[Display],
    used: impl Fn(&[Display]) -> Vec<Display>,
    changed: impl Fn(&[Display]),
    stop: impl Fn() -> bool,
) -> Result<(), DisplayError> {
    let main_thread = MainThreadMarker::new().ok_or(DisplayError::NotMainThread)?;
    let _application = NSApplication::sharedApplication(main_thread);
    let mut seen: BTreeMap<u32, Seen> = BTreeMap::new();
    let mut there: Vec<u32> = remember(&mut seen, displays);
    while !stop() {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(
            WATCH_EVERY.as_secs_f64(),
        ));
        match session_displays() {
            Ok(listed) => {
                let now = remember(&mut seen, &used(&listed));
                if now != there {
                    let displays: Vec<Display> = now.iter().map(|id| seen[id].display).collect();
                    tracing::info!(?displays, "the session displays changed");
                    changed(&displays);
                    there = now;
                }
            }
            Err(error) => tracing::warn!(%error, "the session displays were not listed again"),
        }
        for id in &there {
            if let Some(mode) = &seen[id].mode {
                keep_mode(*id, mode);
            }
        }
    }
    Ok(())
}

/// Adds the displays not seen before, or seen before without a mode, to `seen` with their modes now, and gives every
/// listed display's identifier. A display still coming up may give no mode yet.
fn remember(seen: &mut BTreeMap<u32, Seen>, listed: &[Display]) -> Vec<u32> {
    for display in listed {
        let entry = seen.entry(display.id).or_insert_with(|| Seen {
            display: *display,
            mode: None,
        });
        if entry.mode.is_none() {
            entry.mode = CGDisplayCopyDisplayMode(display.id);
        }
    }
    listed.iter().map(|display| display.id).collect()
}

/// The mode's size in points and in pixels.
fn size(mode: &CGDisplayMode) -> [usize; 4] {
    let mode = Some(mode);
    [
        CGDisplayMode::width(mode),
        CGDisplayMode::height(mode),
        CGDisplayMode::pixel_width(mode),
        CGDisplayMode::pixel_height(mode),
    ]
}

/// Sets the display `id` back to `wanted` when something changed its mode.
fn keep_mode(id: u32, wanted: &CGDisplayMode) {
    let Some(current) = CGDisplayCopyDisplayMode(id) else {
        return;
    };
    let [width, height, ..] = size(&current);
    if size(&current) == size(wanted) {
        return;
    }
    match set_mode(id, wanted) {
        Ok(()) => tracing::warn!(
            display = id,
            width,
            height,
            "a session display's mode was changed; set back"
        ),
        Err(error) => tracing::error!(
            display = id,
            width,
            height,
            error = error.0,
            "a session display's mode was changed and could not be set back"
        ),
    }
}

/// Sets the display to `mode` for this login session.
fn set_mode(id: u32, mode: &CGDisplayMode) -> Result<(), CGError> {
    let done = |error: CGError| {
        if error == CGError::Success {
            Ok(())
        } else {
            Err(error)
        }
    };
    let mut config: CGDisplayConfigRef = std::ptr::null_mut();
    // SAFETY: `config` is a valid place for the configuration these calls begin, change and end; a configuration
    // that could not be changed is cancelled, which ends it too.
    unsafe {
        done(CGBeginDisplayConfiguration(&mut config))?;
        if let Err(error) = done(CGConfigureDisplayWithDisplayMode(
            config,
            id,
            Some(mode),
            None,
        )) {
            CGCancelDisplayConfiguration(config);
            return Err(error);
        }
        done(CGCompleteDisplayConfiguration(
            config,
            CGConfigureOption::ForSession,
        ))
    }
}
