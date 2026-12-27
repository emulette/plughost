//! The CLAP transport-control/2 table. clap-sys 0.5 binds only version 1.
//! The host passes requests to the caller and never moves its playback cursor.

use std::ffi::CStr;

use clack_extensions::thread_check::HostThreadCheckImpl;
use clack_host::extensions::wrapper::HostWrapper;
use clack_host::extensions::{
    Extension, ExtensionImplementation, HostExtensionSide, RawExtension, RawExtensionImplementation,
};
use clap_sys::fixedpoint::{CLAP_BEATTIME_FACTOR, clap_beattime};
use clap_sys::host::clap_host;
use plughost_core::{
    ParameterEvent, TimeSignature, TransportPosition, TransportRequest as Request,
};

use super::host::Host;

#[derive(Clone, Copy)]
pub(super) struct HostTransportControl;

// SAFETY: the identifier names the host table defined below.
unsafe impl Extension for HostTransportControl {
    const IDENTIFIERS: &[&CStr] = &[c"clap.transport-control/2"];
    type ExtensionSide = HostExtensionSide;

    unsafe fn from_raw(_raw: RawExtension<Self::ExtensionSide>) -> Self {
        Self
    }
}

fn beats(value: clap_beattime) -> f64 {
    value as f64 / CLAP_BEATTIME_FACTOR as f64
}

// Keep the callback signatures, SDK field order and the table initialization together.
macro_rules! transport_table {
    ($($name:ident($($arg:ident: $ty:ty),*) => $request:expr),+ $(,)?) => {
        #[repr(C)]
        struct Table {
            $($name: unsafe extern "C" fn(*const clap_host, $($ty),*),)+
        }

        $(
            /// # Safety
            ///
            /// CLAP calls this on the main thread with the live host that provided the table.
            unsafe extern "C" fn $name(host: *const clap_host, $($arg: $ty),*) {
                let _audit = plughost_core::audit::callback();
                let request = $request;
                // SAFETY: only a clack Host returns our table, and the plugin passes it back.
                unsafe {
                    HostWrapper::<Host>::handle(host, |host| {
                        let shared = host.shared();
                        if shared.is_main_thread() && request.is_valid() {
                            shared.parameter_events.record(ParameterEvent::TransportRequested(request));
                        }
                        Ok(())
                    });
                }
            }
        )+

        // SAFETY: all callbacks are non-null and take the arguments of the CLAP v2 table.
        unsafe impl ExtensionImplementation<Host> for HostTransportControl {
            const IMPLEMENTATION: RawExtensionImplementation =
                RawExtensionImplementation::new(&Table { $($name,)+ });
        }
    };
}

transport_table! {
    request_start() => Request::Restart,
    request_stop() => Request::StopAndReturn,
    request_continue() => Request::Start,
    request_pause() => Request::Stop,
    request_toggle_play() => Request::TogglePlay,
    request_jump(position: clap_beattime) => Request::Locate(TransportPosition::Beats(beats(position))),
    request_loop_region(start: clap_beattime, duration: clap_beattime) => Request::SetLoopRegion {
        start: beats(start),
        duration: beats(duration),
    },
    request_toggle_loop() => Request::ToggleLoop,
    request_enable_loop(enabled: bool) => Request::EnableLoop(enabled),
    request_record(recording: bool) => Request::Record(recording),
    request_toggle_record() => Request::ToggleRecord,
    request_tempo(tempo: f64) => Request::SetTempo(tempo),
    request_time_signature(numerator: u16, denominator: u16) =>
        Request::SetTimeSignature(TimeSignature::new(numerator, denominator)),
}
