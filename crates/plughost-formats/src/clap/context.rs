//! CLAP draft project-location/2, octave-number/1 and param-hovered/1. These C tables
//! are not in clap-sys.

use std::ffi::{CStr, c_char};
use std::sync::atomic::Ordering;

use clack_host::extensions::wrapper::HostWrapper;
use clack_host::extensions::{
    Extension, ExtensionImplementation, HostExtensionSide, PluginExtensionSide, RawExtension,
    RawExtensionImplementation,
};
use clack_host::plugin::PluginMainThreadHandle;
use clap_sys::color::clap_color;
use clap_sys::host::clap_host;
use clap_sys::plugin::clap_plugin;
use clap_sys::string_sizes::{CLAP_NAME_SIZE, CLAP_PATH_SIZE};
use plughost_core::{ProjectElement, ProjectElementKind, ProjectTrackKind};

use super::host::Host;

#[repr(C)]
struct HoverTable {
    update: Option<unsafe extern "C" fn(*const clap_host, u32)>,
}

#[derive(Clone, Copy)]
pub(super) struct HostParamHovered;

// SAFETY: the identifier and side refer to the host's parameter hover update callback.
unsafe impl Extension for HostParamHovered {
    const IDENTIFIERS: &[&CStr] = &[c"clap.param-hovered/1"];
    type ExtensionSide = HostExtensionSide;

    unsafe fn from_raw(_raw: RawExtension<Self::ExtensionSide>) -> Self {
        Self
    }
}

// SAFETY: the table implements the pointer-sized callback with the CLAP host ABI.
unsafe impl ExtensionImplementation<Host> for HostParamHovered {
    const IMPLEMENTATION: RawExtensionImplementation =
        RawExtensionImplementation::new(&HoverTable {
            update: Some(hovered),
        });
}

/// Records the parameter the pointer is over, or the invalid ID when it leaves.
///
/// # Safety
///
/// The plugin must pass its live host and call on the host's main thread.
unsafe extern "C" fn hovered(host: *const clap_host, id: u32) {
    // SAFETY: the plugin uses its live host on the main thread for this callback.
    unsafe {
        HostWrapper::<Host>::handle_main_thread(host, |main| {
            main.shared.hovered.store(id, Ordering::Relaxed);
            Ok(())
        });
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct OctaveTable {
    set_note60_octave: Option<unsafe extern "C" fn(*const clap_plugin, i8)>,
}

#[derive(Clone, Copy)]
pub(super) struct PluginOctaveNumber(RawExtension<PluginExtensionSide, OctaveTable>);

// SAFETY: OctaveTable has the layout and ABI of the octave-number/1 plugin table.
unsafe impl Extension for PluginOctaveNumber {
    const IDENTIFIERS: &[&CStr] = &[c"clap.octave-number/1"];
    type ExtensionSide = PluginExtensionSide;

    unsafe fn from_raw(raw: RawExtension<Self::ExtensionSide>) -> Self {
        // SAFETY: the caller supplied the table with this identifier.
        Self(unsafe { raw.cast() })
    }
}

impl PluginOctaveNumber {
    pub(super) fn set(self, plugin: &PluginMainThreadHandle<'_>, octave: i8) {
        if let Some(set) = plugin.use_extension(&self.0).set_note60_octave {
            // SAFETY: this is the live plugin's own table, called on its main thread.
            unsafe { set(plugin.as_raw(), octave) };
        }
    }
}

#[repr(C)]
struct Element {
    flags: u64,
    kind: u32,
    track_kind: u32,
    index: u32,
    id: [c_char; CLAP_PATH_SIZE],
    name: [c_char; CLAP_NAME_SIZE],
    color: clap_color,
}

const HAS_INDEX: u64 = 1;
const HAS_COLOR: u64 = 2;

/// NUL-terminated UTF-8. Validation before conversion ensures all bytes fit.
fn field<const N: usize>(text: Option<&str>) -> [c_char; N] {
    let mut result = [0; N];
    if let Some(text) = text {
        debug_assert!(text.len() < N);
        for (slot, byte) in result.iter_mut().zip(text.bytes()) {
            *slot = byte as c_char;
        }
    }
    result
}

fn native(element: &ProjectElement) -> Element {
    let kind = match element.kind {
        ProjectElementKind::Project => 1,
        ProjectElementKind::TrackGroup => 2,
        ProjectElementKind::Track => 3,
        ProjectElementKind::Device => 4,
        ProjectElementKind::DeviceChain => 5,
        _ => 0,
    };
    let track_kind = match element.track {
        Some(ProjectTrackKind::Instrument) => 1,
        Some(ProjectTrackKind::Audio) => 2,
        Some(ProjectTrackKind::Hybrid) => 3,
        Some(ProjectTrackKind::Return) => 4,
        Some(ProjectTrackKind::Master) => 5,
        _ => 0,
    };
    let mut flags = if element.index.is_some() {
        HAS_INDEX
    } else {
        0
    };
    let mut color = clap_color {
        alpha: 0,
        red: 0,
        green: 0,
        blue: 0,
    };
    if let Some(value) = element.color {
        flags |= HAS_COLOR;
        color = clap_color {
            alpha: value.alpha,
            red: value.red,
            green: value.green,
            blue: value.blue,
        };
    }
    Element {
        flags,
        kind,
        track_kind,
        index: element.index.unwrap_or_default(),
        id: field(element.id.as_deref()),
        name: field(element.name.as_deref()),
        color,
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LocationTable {
    set: Option<unsafe extern "C" fn(*const clap_plugin, *const Element, u32)>,
}

#[derive(Clone, Copy)]
pub(super) struct PluginProjectLocation(RawExtension<PluginExtensionSide, LocationTable>);

// SAFETY: LocationTable and Element mirror the project-location/2 C definitions.
unsafe impl Extension for PluginProjectLocation {
    const IDENTIFIERS: &[&CStr] = &[c"clap.project-location/2"];
    type ExtensionSide = PluginExtensionSide;

    unsafe fn from_raw(raw: RawExtension<Self::ExtensionSide>) -> Self {
        // SAFETY: the caller supplied the table with this identifier.
        Self(unsafe { raw.cast() })
    }
}

impl PluginProjectLocation {
    pub(super) fn set(self, plugin: &PluginMainThreadHandle<'_>, path: &[ProjectElement]) {
        if let Some(set) = plugin.use_extension(&self.0).set {
            let elements: Vec<_> = path.iter().map(native).collect();
            // SAFETY: the main-thread handle owns this table. The validated path fits u32
            // and the element array is live until the callback returns.
            unsafe { set(plugin.as_raw(), elements.as_ptr(), elements.len() as u32) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_index_is_different_from_no_index() {
        let mut track = ProjectElement::new(ProjectElementKind::Track);
        assert_eq!(native(&track).flags, 0);
        track.index = Some(0);
        track.name = Some("대사".to_owned());
        track.track = Some(ProjectTrackKind::Return);
        track.color = Some(plughost_core::TrackColor::rgb(4, 5, 6));
        let element = native(&track);
        assert_eq!(element.flags, HAS_INDEX | HAS_COLOR);
        assert_eq!((element.kind, element.track_kind, element.index), (3, 4, 0));
        let name = element.name.map(|c| c as u8);
        assert_eq!(
            CStr::from_bytes_until_nul(&name).unwrap().to_bytes(),
            "대사".as_bytes()
        );
        let color = element.color;
        assert_eq!(
            [color.red, color.green, color.blue, color.alpha],
            [4, 5, 6, 255]
        );
    }
}
