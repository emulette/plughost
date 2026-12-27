//! The VST 3.8.1 transport and orchestral interfaces, absent from the vst3 bindings.

use std::ffi::c_void;

use plughost_core::{ArticulationCatalog, ParameterEvent, TransportPosition, TransportRequest};
use vst3::Steinberg::{FUnknown, FUnknownVtbl, TUID, kInvalidArgument, kResultOk, tresult};
use vst3::com_scrape_types::{Construct, Guid, Header, Inherits, Unknown, Wrapper};
use vst3::{ComPtr, Interface};

use super::host::ComponentHandler;

// uid() accounts for the platform's byte order. COM treats each byte as unsigned.
const fn guid(id: TUID) -> Guid {
    let mut bytes = [0; 16];
    let mut i = 0;
    while i < id.len() {
        bytes[i] = id[i] as u8;
        i += 1;
    }
    bytes
}

macro_rules! interface {
    ($name:ident, $table:ident, $id:expr) => {
        #[repr(C)]
        #[derive(Clone, Copy)]
        pub(crate) struct $name {
            vtbl: *const $table,
        }

        impl Unknown for $name {
            unsafe fn query_interface(this: *mut Self, iid: &Guid) -> Option<*mut c_void> {
                // SAFETY: the live interface starts with FUnknown's three methods.
                unsafe { FUnknown::query_interface(this.cast(), iid) }
            }
            unsafe fn add_ref(this: *mut Self) -> usize {
                // SAFETY: the caller holds a live interface with an FUnknown prefix.
                unsafe { FUnknown::add_ref(this.cast()) }
            }
            unsafe fn release(this: *mut Self) -> usize {
                // SAFETY: the caller owns this reference to an FUnknown interface.
                unsafe { FUnknown::release(this.cast()) }
            }
        }

        // SAFETY: the SDK interface is one pointer to this C table starting with FUnknown.
        unsafe impl Interface for $name {
            type Vtbl = $table;
            const IID: Guid = guid($id);

            fn inherits(iid: &Guid) -> bool {
                *iid == Self::IID || FUnknown::inherits(iid)
            }
        }

        // SAFETY: the first field of the table is FUnknownVtbl.
        unsafe impl Inherits<FUnknown> for $name {}
    };
}

interface!(
    ITransportControl,
    TransportTable,
    vst3::uid(0xD752F52D, 0x004348A0, 0xB431B045, 0xF0DCA49C)
);

#[repr(C)]
pub(crate) struct TransportTable {
    base: FUnknownVtbl,
    request_action:
        unsafe extern "system" fn(*mut ITransportControl, i32, *const Position) -> tresult,
    is_action_supported: unsafe extern "system" fn(*mut ITransportControl, i32) -> tresult,
}

#[repr(C)]
struct Position {
    unit: i32,
    value: PositionValue,
}

#[repr(C)]
union PositionValue {
    samples: i64,
    beats: f64,
}

/// Translate the SDK's TransportPositionType and Action numbers. A non-locating
/// action needs no position and never reads the pointer.
///
/// # Safety
///
/// For an action requiring a position, a non-null pointer must refer to a live
/// TransportPosition with the union member indicated by its unit initialized.
unsafe fn action_request(action: i32, position: *const Position) -> Option<TransportRequest> {
    use TransportRequest as Request;

    let at = || {
        // SAFETY: called only for a locating or cycle boundary action.
        let position = unsafe { position.as_ref() }?;
        // SAFETY: the unit discriminates the two SDK union members.
        unsafe {
            match position.unit {
                0 => Some(TransportPosition::Samples(position.value.samples)),
                1 => Some(TransportPosition::Beats(position.value.beats)),
                _ => None,
            }
        }
    };
    let request = match action {
        0 => Request::Locate(at()?),
        1 => Request::Start,
        2 => Request::Stop,
        3 => Request::LocateAndStart(at()?),
        4 => Request::StopAndLocate(at()?),
        5 => Request::StartRecording,
        6 => Request::LocateAndStartRecording(at()?),
        7 => Request::StopRecording,
        8 => Request::StopRecordingAndPlayback,
        9 => Request::StopRecordingAndLocate(at()?),
        10 => Request::SetLoopStart(at()?),
        11 => Request::SetLoopEnd(at()?),
        12 => Request::EnableLoop(true),
        13 => Request::EnableLoop(false),
        _ => return None,
    };
    request.is_valid().then_some(request)
}

/// # Safety
///
/// `this` is a live interface of a ComponentHandler at `OFFSET` in its header, on the
/// UI thread. The position meets [`action_request`]'s contract.
unsafe extern "system" fn request_action<W: Wrapper<ComponentHandler>, const OFFSET: isize>(
    this: *mut ITransportControl,
    action: i32,
    position: *const Position,
) -> tresult {
    let _audit = plughost_core::audit::callback();
    // SAFETY: the plugin supplies the SDK position for this action.
    let Some(request) = (unsafe { action_request(action, position) }) else {
        return kInvalidArgument;
    };
    // SAFETY: the COM wrapper builds the table at OFFSET in its live header.
    let handler = unsafe {
        let header = this
            .cast::<u8>()
            .offset(-OFFSET)
            .cast::<Header<ComponentHandler>>();
        &*W::data_from_header(header)
    };
    handler
        .events
        .record(ParameterEvent::TransportRequested(request));
    kResultOk
}

/// # Safety
///
/// `this` is the component handler the editor calls on the UI thread.
unsafe extern "system" fn is_action_supported(
    _this: *mut ITransportControl,
    action: i32,
) -> tresult {
    if (0..=13).contains(&action) {
        kResultOk
    } else {
        kInvalidArgument
    }
}

// SAFETY: the vtable is for the component handler at this header offset, with the
// SDK's two methods following the wrapper's FUnknown methods.
unsafe impl<W: Wrapper<ComponentHandler>, const OFFSET: isize>
    Construct<ComponentHandler, W, OFFSET> for ITransportControl
{
    const OBJ: Self = Self {
        vtbl: &TransportTable {
            base: FUnknown::make_vtbl::<ComponentHandler, W, OFFSET>(),
            request_action: request_action::<W, OFFSET>,
            is_action_supported,
        },
    };
}

// NoteOnOrchestralArticulation::IInfo is queried on the edit controller.
interface!(
    ArticulationInfo,
    ArticulationTable,
    vst3::uid(0x7D34A9B4, 0x89CA45F4, 0x9284A9FD, 0x4DD9C906)
);

#[repr(C)]
pub(crate) struct ArticulationTable {
    base: FUnknownVtbl,
    get_variations:
        unsafe extern "system" fn(*mut ArticulationInfo, i32, i16, *mut Variations) -> tresult,
}

// The SDK includes an additional reserved class after the sixteen attribute codes.
#[repr(C)]
#[derive(Default)]
struct Variations {
    classes: [[u8; 16]; 16],
    reserved: [u8; 16],
}

pub(super) fn catalog(
    info: &ComPtr<ArticulationInfo>,
    bus: i32,
    channel: i16,
) -> Option<ArticulationCatalog> {
    let mut variations = Variations::default();
    let this = info.as_ptr();
    // SAFETY: info keeps the controller interface alive for this UI-thread call.
    // The local structure has all seventeen rows and is writable for the call.
    let result = unsafe { ((*(*this).vtbl).get_variations)(this, bus, channel, &mut variations) };
    (result == kResultOk).then(|| ArticulationCatalog::new(variations.classes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vst3::ComWrapper;
    use vst3::Steinberg::Vst::{IComponentHandler, IComponentHandlerTrait, RestartFlags_};

    #[test]
    fn position_actions_require_a_position_in_units_the_host_knows() {
        let handler = ComWrapper::new(ComponentHandler::default());
        let component = handler.to_com_ptr::<IComponentHandler>().unwrap();
        let control = component.cast::<ITransportControl>().unwrap();
        let this = control.as_ptr();
        // SAFETY: control owns the live component interface and its vtable.
        let table = unsafe { &*(*this).vtbl };
        let position = Position {
            unit: 0,
            value: PositionValue { samples: i64::MIN },
        };
        let beats = Position {
            unit: 1,
            value: PositionValue { beats: -1.25 },
        };
        let invalid = Position {
            unit: 1,
            value: PositionValue { beats: f64::NAN },
        };
        let unknown = Position {
            unit: 2,
            value: PositionValue { samples: 0 },
        };
        let send = |code, at: Option<&Position>| {
            // SAFETY: each optional position lives through the call, with the indicated
            // member initialized for each known unit.
            unsafe {
                (table.request_action)(this, code, at.map_or(std::ptr::null(), std::ptr::from_ref))
            }
        };
        for code in -1..=14 {
            // SAFETY: the interface is alive throughout and the action is passed by value.
            let support = unsafe { (table.is_action_supported)(this, code) };
            if (0..=13).contains(&code) {
                assert_eq!(support, kResultOk);
            } else {
                assert_eq!(support, kInvalidArgument);
                assert_eq!(send(code, None), kInvalidArgument);
            }
        }
        for action in [0, 3, 4, 6, 9, 10, 11] {
            for bad in [None, Some(&invalid), Some(&unknown)] {
                assert_eq!(send(action, bad), kInvalidArgument);
            }
        }
        assert_eq!(send(3, Some(&position)), kResultOk);
        assert_eq!(send(11, Some(&beats)), kResultOk);
        assert_eq!(send(12, None), kResultOk);
        assert_eq!(
            handler.events.take().events,
            [
                TransportRequest::LocateAndStart(TransportPosition::Samples(i64::MIN)),
                TransportRequest::SetLoopEnd(TransportPosition::Beats(-1.25)),
                TransportRequest::EnableLoop(true),
            ]
            .map(ParameterEvent::TransportRequested)
        );
    }

    struct Orchestra;

    impl vst3::Class for Orchestra {
        type Interfaces = (ArticulationInfo,);
    }

    /// # Safety
    ///
    /// The caller provides storage for all seventeen rows for the duration of the call.
    unsafe extern "system" fn variations(
        _this: *mut ArticulationInfo,
        bus: i32,
        channel: i16,
        out: *mut Variations,
    ) -> tresult {
        if bus != 2 {
            return vst3::Steinberg::kResultFalse;
        }
        // SAFETY: the host passes a live, writable buffer for the full SDK table.
        let out = unsafe { &mut *out };
        out.reserved.fill(0xff);
        if channel == 15 {
            out.classes[15][15] = 16;
        }
        kResultOk
    }

    // SAFETY: the test controller supplies IInfo's SDK method after the wrapper's prefix.
    unsafe impl<W: Wrapper<Orchestra>, const OFFSET: isize> Construct<Orchestra, W, OFFSET>
        for ArticulationInfo
    {
        const OBJ: Self = Self {
            vtbl: &ArticulationTable {
                base: FUnknown::make_vtbl::<Orchestra, W, OFFSET>(),
                get_variations: variations,
            },
        };
    }

    #[test]
    fn an_empty_catalog_is_distinct_from_no_answer_and_excludes_the_reserved_row() {
        let controller = ComWrapper::new(Orchestra);
        let info = controller.to_com_ptr::<ArticulationInfo>().unwrap();
        assert_eq!(catalog(&info, 1, 15), None);
        assert_eq!(catalog(&info, 2, 0), Some(ArticulationCatalog::default()));
        let mut expected = ArticulationCatalog::default();
        expected.variations[15][15] = 16;
        assert_eq!(catalog(&info, 2, 15), Some(expected));
    }

    #[test]
    fn articulation_changes_cover_both_controller_mappings_and_reconfiguration() {
        let handler = ComponentHandler::default();
        for flags in [
            RestartFlags_::kKeyswitchChanged,
            RestartFlags_::kNoteExpressionChanged,
            RestartFlags_::kIoChanged,
            RestartFlags_::kReloadComponent,
        ] {
            // SAFETY: the component handler is live, called on its owning thread with plain flags.
            unsafe { handler.restartComponent(flags) };
            assert!(
                handler
                    .events
                    .take()
                    .events
                    .contains(&ParameterEvent::ArticulationsChanged)
            );
        }
        // SAFETY: the handler remains live on this thread.
        unsafe { handler.restartComponent(RestartFlags_::kLatencyChanged) };
        assert_eq!(
            handler.events.take().events,
            [ParameterEvent::LatencyChanged]
        );
    }
}
