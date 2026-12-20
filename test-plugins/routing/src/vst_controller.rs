use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

/// The bypass parameter.
const BYPASS: ParamID = 1;
/// Read-only: how many points the last block with audio brought for the gain, in hundredths.
const GAIN_POINTS: ParamID = 2;
/// Read-only, in the `routing-strict` bundle: how many times the host wrote the bypass
/// parameter with `setParamNormalized`, in hundredths.
const BYPASS_WRITES: ParamID = 3;
/// The channel of the first event input whose controllers the MIDI mappings assign to the gain:
/// controllers 3 and 6, and the assignable controller (NRPN) of bank 1, index 2. Other channels
/// keep their controllers, which other tests send.
const MAPPED_CHANNEL: u8 = 1;
const MAPPED_CONTROLLERS: [CtrlNumber; 2] = [3, 6];
const MAPPED_ASSIGNABLE: (u8, u8) = (1, 2);
/// A controller of the mapped channel that the MIDI 1.0 half of `IMidiMapping2` assigns to the
/// gain too and `IMidiMapping` does not, as a host that takes `IMidiMapping2` reads it there. The
/// `routing-strict` bundle lists no MIDI 1.0 assignments there, as a controller that uses
/// `IMidiMapping2` for MIDI 2.0 controllers alone, so hosts read its `IMidiMapping`.
const MAPPING2_CONTROLLER: CtrlNumber = 9;

pub(super) struct Controller {
    pub(super) connection: connection::Connection,
    values: Mutex<[f64; 2]>,
    bypass_writes: AtomicU32,
}

impl Controller {
    pub(super) fn new() -> Self {
        Self {
            connection: connection::Connection::default(),
            // The host must copy component state; sharing one Rust object can hide this step.
            values: Mutex::new([0.0, 1.0]),
            bypass_writes: AtomicU32::new(0),
        }
    }
}

/// The name of the module this copy of the fixture was loaded from, without its extension.
fn module_stem() -> &'static str {
    static STEM: OnceLock<String> = OnceLock::new();
    STEM.get_or_init(|| {
        std::path::Path::new(&module_path())
            .file_stem()
            .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned())
    })
}

/// Whether this copy of the fixture is the `routing-strict` bundle.
fn strict() -> bool {
    module_stem() == "plughost-test-routing-strict"
}

/// Whether this copy of the fixture is the `routing-forgets-bypass` bundle, whose states hold its
/// bypass as off whatever it is.
pub(super) fn forgets_bypass() -> bool {
    module_stem() == "plughost-test-routing-forgets-bypass"
}

/// Whether this copy of the fixture is the `routing-no-controller` bundle, whose component names
/// no controller class and activates without a connection.
pub(super) fn no_controller() -> bool {
    module_stem() == "plughost-test-routing-no-controller"
}

/// Whether this copy of the fixture is the `routing-ramps` bundle, whose gain moves linearly
/// between the points of its queue, as VST3 lets a plugin, rather than stepping at each point.
pub(super) fn ramps() -> bool {
    module_stem() == "plughost-test-routing-ramps"
}

#[cfg(target_os = "macos")]
fn module_path() -> String {
    // SAFETY: `dladdr` fills `info` for an address inside this loaded image, and `dli_fname` is a
    // NUL-terminated path that stays valid while the image is loaded.
    unsafe {
        let mut info = std::mem::zeroed::<libc::Dl_info>();
        assert_ne!(
            libc::dladdr(module_stem as *const std::ffi::c_void, &mut info),
            0,
            "{}",
            crate::errors::MODULE_PATH
        );
        std::ffi::CStr::from_ptr(info.dli_fname)
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(target_os = "windows")]
fn module_path() -> String {
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    let mut path = [0u16; 1024];
    // SAFETY: the address is inside this module, and the buffer length is passed along.
    let length = unsafe {
        let mut module = std::ptr::null_mut();
        let found = GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            module_stem as *const u16,
            &mut module,
        );
        assert_ne!(found, 0, "{}", crate::errors::MODULE_PATH);
        GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) as usize
    };
    String::from_utf16_lossy(&path[..length])
}
impl Class for Controller {
    type Interfaces = (
        IEditController,
        IConnectionPoint,
        IMidiMapping,
        IMidiMapping2,
    );
}
impl IMidiMappingTrait for Controller {
    unsafe fn getMidiControllerAssignment(
        &self,
        bus: int32,
        channel: int16,
        controller: CtrlNumber,
        id: *mut ParamID,
    ) -> tresult {
        if bus != 0
            || channel != i16::from(MAPPED_CHANNEL)
            || !MAPPED_CONTROLLERS.contains(&controller)
        {
            return kResultFalse;
        }
        // SAFETY: the host passes a valid ParamID to fill.
        unsafe { *id = 0 };
        kResultTrue
    }
}
impl IMidiMapping2Trait for Controller {
    unsafe fn getNumMidi2ControllerAssignments(&self, direction: BusDirections) -> uint32 {
        u32::from(direction == BusDirections_::kInput)
    }
    unsafe fn getMidi2ControllerAssignments(
        &self,
        direction: BusDirections,
        list: *const Midi2ControllerParamIDAssignmentList,
    ) -> tresult {
        // SAFETY: the host passes a valid list, or null, for the duration of the call.
        let Some(list) = (unsafe { list.as_ref() }) else {
            return kInvalidArgument;
        };
        if direction != BusDirections_::kInput || list.count < 1 || list.map.is_null() {
            return kResultFalse;
        }
        let (bank, index) = MAPPED_ASSIGNABLE;
        // SAFETY: the list holds `count` assignments, at least one.
        unsafe {
            *list.map = Midi2ControllerParamIDAssignment {
                pId: 0,
                busIndex: 0,
                channel: MAPPED_CHANNEL,
                controller: Midi2Controller {
                    bank,
                    registered: 0,
                    index,
                    reserved: 0,
                },
            }
        };
        kResultTrue
    }
    unsafe fn getNumMidi1ControllerAssignments(&self, direction: BusDirections) -> uint32 {
        if direction == BusDirections_::kInput && !strict() {
            MAPPED_CONTROLLERS.len() as uint32 + 1
        } else {
            0
        }
    }
    unsafe fn getMidi1ControllerAssignments(
        &self,
        direction: BusDirections,
        list: *const Midi1ControllerParamIDAssignmentList,
    ) -> tresult {
        // SAFETY: the host passes a valid list, or null, for the duration of the call.
        let Some(list) = (unsafe { list.as_ref() }) else {
            return kInvalidArgument;
        };
        let controllers = MAPPED_CONTROLLERS.into_iter().chain([MAPPING2_CONTROLLER]);
        if strict() {
            return kResultOk;
        }
        if direction != BusDirections_::kInput
            || (list.count as usize) < controllers.clone().count()
            || list.map.is_null()
        {
            return kResultFalse;
        }
        for (index, controller) in controllers.enumerate() {
            // SAFETY: the list holds `count` assignments, at least one per controller.
            unsafe {
                *list.map.add(index) = Midi1ControllerParamIDAssignment {
                    pId: 0,
                    busIndex: 0,
                    channel: MAPPED_CHANNEL,
                    controller,
                }
            };
        }
        kResultTrue
    }
}
impl IPluginBaseTrait for Controller {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        // SAFETY: the host passes its context, or null, for the duration of the call.
        unsafe { self.connection.initialize(context) }
    }
    unsafe fn terminate(&self) -> tresult {
        self.connection.terminate()
    }
}
impl IEditControllerTrait for Controller {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        if !self.connection.ready() {
            return kResultFalse;
        }
        // SAFETY: the host passes a valid stream, or null, for the duration of the call.
        let result = unsafe { load_values(&self.values, state) };
        seed_probe::arm(lock(&self.values)[0]);
        result
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        // SAFETY: the host passes a valid stream, or null, for the duration of the call.
        unsafe { load_values(&self.values, state) }
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        // SAFETY: the host passes a valid stream, or null, for the duration of the call.
        unsafe { save_values(&self.values, state) }
    }
    unsafe fn getParameterCount(&self) -> int32 {
        if strict() { 4 } else { 3 }
    }
    unsafe fn getParameterInfo(&self, index: int32, info: *mut ParameterInfo) -> tresult {
        // SAFETY: `getParameterCount` reads no pointer.
        if !(0..unsafe { self.getParameterCount() }).contains(&index) {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a valid ParameterInfo to fill; `index` is checked above.
        let info = unsafe { &mut *info };
        if index == GAIN_POINTS as i32 || index == BYPASS_WRITES as i32 {
            info.id = index as ParamID;
            copy_wide(
                if index == GAIN_POINTS as i32 {
                    "Gain points"
                } else {
                    "Bypass writes"
                },
                &mut info.title,
            );
            info.shortTitle = info.title;
            info.units = [0; 128];
            info.stepCount = 0;
            info.defaultNormalizedValue = 0.0;
            info.unitId = 0;
            info.flags = ParameterInfo_::ParameterFlags_::kIsReadOnly;
            return kResultOk;
        }
        info.id = index as u32;
        copy_wide(if index == 0 { "Gain" } else { "Bypass" }, &mut info.title);
        info.shortTitle = info.title;
        info.units = [0; 128];
        info.stepCount = index;
        info.defaultNormalizedValue = if index == 0 { 1.0 } else { 0.0 };
        info.unitId = 0;
        info.flags = ParameterInfo_::ParameterFlags_::kCanAutomate
            | if index == 1 {
                ParameterInfo_::ParameterFlags_::kIsBypass
            } else {
                0
            };
        kResultOk
    }
    unsafe fn getParamStringByValue(
        &self,
        _id: ParamID,
        value: ParamValue,
        text: *mut String128,
    ) -> tresult {
        // SAFETY: the host passes a valid String128 to fill.
        copy_wide(&value.to_string(), unsafe { &mut *text });
        kResultOk
    }
    unsafe fn getParamValueByString(
        &self,
        _id: ParamID,
        _text: *mut TChar,
        _value: *mut ParamValue,
    ) -> tresult {
        kNotImplemented
    }
    unsafe fn normalizedParamToPlain(&self, _id: ParamID, value: ParamValue) -> ParamValue {
        value
    }
    unsafe fn plainParamToNormalized(&self, _id: ParamID, value: ParamValue) -> ParamValue {
        value
    }
    unsafe fn getParamNormalized(&self, id: ParamID) -> ParamValue {
        if id == GAIN_POINTS {
            return self.connection.gain_points();
        }
        if id == BYPASS_WRITES {
            return f64::from(self.bypass_writes.load(Ordering::Relaxed)) / 100.0;
        }
        if id == 0 {
            seed_probe::reading();
        }
        lock(&self.values)
            .get(id as usize)
            .copied()
            .unwrap_or_default()
    }
    unsafe fn setParamNormalized(&self, id: ParamID, value: ParamValue) -> tresult {
        let mut values = lock(&self.values);
        let Some(slot) = values.get_mut(id as usize) else {
            return kInvalidArgument;
        };
        *slot = value;
        if !strict() {
            return kResultOk;
        }
        if id == BYPASS {
            self.bypass_writes.fetch_add(1, Ordering::Relaxed);
        }
        // The value is taken, but reported as refused.
        kResultFalse
    }
    unsafe fn setComponentHandler(&self, _handler: *mut IComponentHandler) -> tresult {
        kResultOk
    }
    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        std::ptr::null_mut()
    }
}
