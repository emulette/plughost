//! The host's `clap.track-info` extension. clack-extensions 0.2.0 has a plugin write the track's
//! name only from a buffer that lives as long as the host's main-thread handler, while the
//! application may change it at any time, so this writes the C structure itself.

use std::ffi::CStr;

use clack_host::extensions::wrapper::HostWrapper;
use clack_host::extensions::{
    Extension, ExtensionImplementation, HostExtensionSide, RawExtension, RawExtensionImplementation,
};
use clap_sys::color::clap_color;
use clap_sys::ext::track_info::{
    CLAP_EXT_TRACK_INFO, CLAP_EXT_TRACK_INFO_COMPAT, CLAP_TRACK_INFO_HAS_TRACK_COLOR,
    CLAP_TRACK_INFO_HAS_TRACK_NAME, CLAP_TRACK_INFO_IS_FOR_BUS, CLAP_TRACK_INFO_IS_FOR_MASTER,
    CLAP_TRACK_INFO_IS_FOR_RETURN_TRACK, clap_host_track_info, clap_track_info,
};
use clap_sys::host::clap_host;
use plughost_core::{TrackInfo, TrackKind};

use super::host::Host;

/// Registers the host's track info extension; never made from a plugin's.
#[derive(Clone, Copy)]
pub(super) struct HostTrackInfo;

// SAFETY: the identifiers name the extension `IMPLEMENTATION` implements, on the host's side.
unsafe impl Extension for HostTrackInfo {
    const IDENTIFIERS: &'static [&'static CStr] =
        &[CLAP_EXT_TRACK_INFO, CLAP_EXT_TRACK_INFO_COMPAT];
    type ExtensionSide = HostExtensionSide;

    unsafe fn from_raw(_raw: RawExtension<Self::ExtensionSide>) -> Self {
        Self
    }
}

// SAFETY: the implementation is the `clap_host_track_info` the identifiers name, whose callback
// takes the `clap_host` of a `Host`.
unsafe impl ExtensionImplementation<Host> for HostTrackInfo {
    const IMPLEMENTATION: RawExtensionImplementation =
        RawExtensionImplementation::new(&clap_host_track_info { get: Some(get) });
}

/// Fills `info` with the track the application told, or answers `false` when it told none.
///
/// # Safety
///
/// `host` is the `clap_host` of a [`Host`], which CLAP lets a plugin call on its main thread,
/// and `info` points to a `clap_track_info` the plugin passes to fill, or is null.
unsafe extern "C" fn get(host: *const clap_host, info: *mut clap_track_info) -> bool {
    if info.is_null() {
        return false;
    }
    // SAFETY: the caller's promise for `host`.
    unsafe {
        HostWrapper::<Host>::handle_main_thread(host, |main| {
            let Some(track) = main.track_info() else {
                return Ok(false);
            };
            // SAFETY: `info` is not null, checked above, and the caller passes it to fill; the
            // enclosing unsafe block covers the write.
            info.write(native(&track));
            Ok(true)
        })
    }
    .unwrap_or(false)
}

/// `track` as CLAP gives it: its name, cut to the buffer at a character boundary, which a valid
/// [`TrackInfo`] never needs, its color, and its kind.
fn native(track: &TrackInfo) -> clap_track_info {
    let mut flags = match track.kind {
        TrackKind::Return => CLAP_TRACK_INFO_IS_FOR_RETURN_TRACK,
        TrackKind::Bus => CLAP_TRACK_INFO_IS_FOR_BUS,
        TrackKind::Master => CLAP_TRACK_INFO_IS_FOR_MASTER,
        _ => 0,
    };
    let mut name = [0; clap_sys::string_sizes::CLAP_NAME_SIZE];
    if let Some(text) = &track.name {
        flags |= CLAP_TRACK_INFO_HAS_TRACK_NAME;
        let mut end = text.len().min(name.len() - 1);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        for (slot, byte) in name.iter_mut().zip(&text.as_bytes()[..end]) {
            *slot = *byte as std::ffi::c_char;
        }
    }
    let color = track.color.map_or(
        clap_color {
            alpha: 0,
            red: 0,
            green: 0,
            blue: 0,
        },
        |color| {
            flags |= CLAP_TRACK_INFO_HAS_TRACK_COLOR;
            clap_color {
                alpha: color.alpha,
                red: color.red,
                green: color.green,
                blue: color.blue,
            }
        },
    );
    clap_track_info {
        flags,
        name,
        color,
        audio_channel_count: 0,
        audio_port_type: std::ptr::null(),
    }
}
