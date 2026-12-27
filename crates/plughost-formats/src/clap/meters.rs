//! CLAP's draft meters and displays. Their versioned tables are absent from clap-sys 0.5.

use std::cell::Cell;
use std::ffi::{CStr, c_char};

use clack_host::extensions::wrapper::HostWrapper;
use clack_host::extensions::{
    Extension, ExtensionImplementation, HostExtensionSide, PluginExtensionSide, RawExtension,
    RawExtensionImplementation,
};
use clack_host::prelude::{PluginAudioProcessorHandle, PluginMainThreadHandle};
use clap_sys::host::clap_host;
use clap_sys::plugin::clap_plugin;
use plughost_core::internal::AXIS_NAME_BYTES;
use plughost_core::{MAX_MINI_CURVES, MiniCurve};

use super::host::Host;
use crate::errors::{Error, Repr};

const DISPLAY_ID: &CStr = c"clap.mini-curve-display/3";

#[repr(C)]
#[derive(Clone, Copy)]
struct GainTable {
    get: Option<unsafe extern "C" fn(*const clap_plugin) -> f64>,
}

#[derive(Clone, Copy)]
pub(super) struct Gain(RawExtension<PluginExtensionSide, GainTable>);

// SAFETY: the identifier selects the audio-thread gain-adjustment-metering/0 table.
unsafe impl Extension for Gain {
    const IDENTIFIERS: &[&CStr] = &[c"clap.gain-adjustment-metering/0"];
    type ExtensionSide = PluginExtensionSide;

    unsafe fn from_raw(raw: RawExtension<Self::ExtensionSide>) -> Self {
        // SAFETY: the caller looked up the identifier above.
        Self(unsafe { raw.cast() })
    }
}

impl Gain {
    pub(super) fn read(self, handle: PluginAudioProcessorHandle<'_>) -> Result<f64, Error> {
        let get = handle
            .shared()
            .use_extension(&self.0)
            .get
            .ok_or_else(|| Error::new(Repr::GainMeterUnsupported))?;
        // SAFETY: the processor handle keeps this extension's plugin alive on its audio thread.
        let db = unsafe { get(handle.as_raw_ptr()) };
        if db.is_finite() {
            Ok(db)
        } else {
            Err(Error::new(Repr::InvalidReading))
        }
    }
}

#[repr(C)]
struct CurveInput {
    kind: i32,
    values: *mut u16,
    count: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PluginTable {
    count: Option<unsafe extern "C" fn(*const clap_plugin) -> u32>,
    render: Option<unsafe extern "C" fn(*const clap_plugin, *mut CurveInput, u32) -> u32>,
    observe: Option<unsafe extern "C" fn(*const clap_plugin, bool)>,
    axes: Option<
        unsafe extern "C" fn(*const clap_plugin, u32, *mut c_char, *mut c_char, u32) -> bool,
    >,
}

#[derive(Clone, Copy)]
pub(super) struct PluginDisplay(RawExtension<PluginExtensionSide, PluginTable>);

// SAFETY: the identifier selects the plugin's mini-curve-display/3 table.
unsafe impl Extension for PluginDisplay {
    const IDENTIFIERS: &[&CStr] = &[DISPLAY_ID];
    type ExtensionSide = PluginExtensionSide;

    unsafe fn from_raw(raw: RawExtension<Self::ExtensionSide>) -> Self {
        // SAFETY: the caller looked up the identifier above.
        Self(unsafe { raw.cast() })
    }
}

impl PluginDisplay {
    pub(super) fn observe(
        self,
        handle: PluginMainThreadHandle<'_>,
        observed: bool,
    ) -> Result<(), Error> {
        let observe = handle
            .shared()
            .use_extension(&self.0)
            .observe
            .ok_or_else(|| Error::new(Repr::CurvesUnsupported))?;
        // SAFETY: this is the extension's plugin on its main thread.
        unsafe { observe(handle.as_raw_ptr(), observed) };
        Ok(())
    }

    pub(super) fn render(
        self,
        handle: PluginMainThreadHandle<'_>,
        points: u32,
    ) -> Result<Vec<MiniCurve>, Error> {
        let table = handle.shared().use_extension(&self.0);
        let (Some(count), Some(render)) = (table.count, table.render) else {
            return Err(Error::new(Repr::CurvesUnsupported));
        };
        let plugin = handle.as_raw_ptr();
        // SAFETY: this plugin is live on the main thread and the extension belongs to it.
        let count = unsafe { count(plugin) };
        if count as usize > MAX_MINI_CURVES {
            return Err(Error::new(Repr::InvalidReading));
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        // Each curve keeps its allocation until after render, even if the plugin replaces
        // pointers in the descriptors. Only the original host-owned buffers are read.
        let mut values = vec![vec![0u16; points as usize]; count as usize];
        let mut curves: Vec<_> = values
            .iter_mut()
            .map(|v| CurveInput {
                kind: 0,
                values: v.as_mut_ptr(),
                count: points,
            })
            .collect();
        // SAFETY: the host is observing on the main thread and the table and all buffers
        // remain writable for their specified lengths until the synchronous call returns.
        let rendered = unsafe { render(plugin, curves.as_mut_ptr(), count) };
        if rendered > count || rendered == 0 {
            return Err(Error::new(Repr::InvalidReading));
        }
        let mut out = Vec::with_capacity(rendered as usize);
        for (index, (curve, values)) in curves
            .into_iter()
            .zip(values)
            .take(rendered as usize)
            .enumerate()
        {
            let (mut x, mut y) = ([0u8; AXIS_NAME_BYTES], [0u8; AXIS_NAME_BYTES]);
            let named = table.axes.is_some_and(|axes| {
                // SAFETY: index names a rendered curve. Each writable array is exactly the
                // capacity handed to the plugin, valid for this main-thread call.
                unsafe {
                    axes(
                        plugin,
                        index as u32,
                        x.as_mut_ptr().cast(),
                        y.as_mut_ptr().cast(),
                        AXIS_NAME_BYTES as u32,
                    )
                }
            });
            let (x, y) = if named {
                (axis(&x)?, axis(&y)?)
            } else {
                (String::new(), String::new())
            };
            out.push(MiniCurve::new(curve.kind, values, x, y));
        }
        Ok(out)
    }
}

fn axis(bytes: &[u8]) -> Result<String, Error> {
    CStr::from_bytes_until_nul(bytes)
        .ok()
        .and_then(|s| s.to_str().ok())
        .map(str::to_owned)
        .ok_or_else(|| Error::new(Repr::InvalidReading))
}

#[repr(C)]
struct Hints {
    x_min: f64,
    x_max: f64,
    y_min: f64,
    y_max: f64,
}

#[repr(C)]
struct HostTable {
    hints: unsafe extern "C" fn(*const clap_host, u32, *mut Hints) -> bool,
    dynamic: unsafe extern "C" fn(*const clap_host, bool),
    changed: unsafe extern "C" fn(*const clap_host, u32),
}

#[derive(Clone, Copy)]
pub(super) struct HostDisplay;

// SAFETY: HostTable is the main-thread host side of mini-curve-display/3.
unsafe impl Extension for HostDisplay {
    const IDENTIFIERS: &[&CStr] = &[DISPLAY_ID];
    type ExtensionSide = HostExtensionSide;

    unsafe fn from_raw(_raw: RawExtension<Self::ExtensionSide>) -> Self {
        Self
    }
}

// SAFETY: the three callbacks take the clap_host of a Host and match HostTable's ABI.
unsafe impl ExtensionImplementation<Host> for HostDisplay {
    const IMPLEMENTATION: RawExtensionImplementation =
        RawExtensionImplementation::new(&HostTable {
            hints,
            dynamic,
            changed,
        });
}

/// The host supplies no range preference. Use the plugin's ranges.
extern "C" fn hints(_: *const clap_host, _: u32, _: *mut Hints) -> bool {
    false
}

/// # Safety
///
/// `host` belongs to a live Host on its CLAP main thread.
unsafe extern "C" fn dynamic(host: *const clap_host, dynamic: bool) {
    // SAFETY: the plugin is calling the host it received, on its main thread.
    unsafe {
        HostWrapper::<Host>::handle_main_thread(host, |main| {
            main.display.set_dynamic(dynamic);
            Ok(())
        })
    };
}

/// # Safety
///
/// `host` belongs to a live Host on its CLAP main thread.
unsafe extern "C" fn changed(host: *const clap_host, flags: u32) {
    // SAFETY: the plugin is calling the host it received, on its main thread.
    unsafe {
        HostWrapper::<Host>::handle_main_thread(host, |main| {
            main.display.invalidate(flags);
            Ok(())
        })
    };
}

/// The CLAP main thread owns the observation and its invalidations.
pub(super) struct Display {
    pub observed: Cell<bool>,
    pub stale: Cell<bool>,
    dynamic: Cell<bool>,
}

impl Default for Display {
    fn default() -> Self {
        Self {
            observed: Cell::new(false),
            stale: Cell::new(true),
            // A plugin can opt into explicit invalidation with set_dynamic(false).
            dynamic: Cell::new(true),
        }
    }
}

impl Display {
    fn set_dynamic(&self, dynamic: bool) {
        if self.dynamic.replace(dynamic) != dynamic {
            self.stale.set(true);
        }
    }

    fn invalidate(&self, flags: u32) {
        // The snapshot contains both the curve points and the names of the axes.
        if flags != 0 {
            self.stale.set(true);
        }
    }

    pub(super) fn needs_render(&self) -> bool {
        !self.observed.get() || self.dynamic.get() || self.stale.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn either_static_change_stays_pending_until_render_and_dynamic_curves_always_need_render() {
        let display = Display::default();
        display.set_dynamic(false);
        assert!(display.needs_render());
        display.observed.set(true);
        for flag in [1, 2] {
            display.stale.set(false);
            assert!(!display.needs_render());
            display.invalidate(flag);
            assert!(display.needs_render());
            assert!(display.needs_render());
        }
        display.set_dynamic(true);
        display.stale.set(false);
        assert!(display.needs_render());
        display.set_dynamic(false);
        assert!(display.needs_render());
        display.stale.set(false);
        display.observed.set(false);
        assert!(display.needs_render());
    }

    #[test]
    fn axis_names_end_at_the_first_nul_and_preserve_utf8() {
        assert_eq!(axis("주파수\0x".as_bytes()).unwrap(), "주파수");
        assert!(axis(b"no terminator").is_err());
        assert!(axis(&[255, 0]).is_err());
    }
}
