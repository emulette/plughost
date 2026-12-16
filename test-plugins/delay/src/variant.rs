//! Which fault a copy of this binary plays. The build scripts copy the one binary under several
//! bundle names, and the name of the module the host loaded picks the variant, so the faults
//! still trigger at the native entry points (`GetPluginFactory`, the CLAP entry, `process`).

use std::sync::OnceLock;

use crate::errors;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Delay,
    CrashInProcess,
    HangInProcess,
    CrashOnScan,
    HangOnScan,
    NoopReset,
    LatencyOverflow,
    LargeState,
    StallMainThread,
    ArrangementFalse,
    Editor,
    RestartOnActivate,
    Timers,
    LatencyChange,
    ThreadCheck,
    StartFailure,
    FlushRequest,
    MpePorts,
    ContextRequired,
    MappingProbe,
    CrashOnDestroy,
    NoFactory,
    SlowUnload,
    StallInProcess,
    StallInState,
    FloatMode,
    SlowLoad,
    ResetFailure,
    Meters,
    Transport,
    SlowProcess,
    Repaint,
    LyingSize,
    BlockSteps,
    Hot,
    Dc,
    Endless,
    CrashOnTruncatedState,
    Resizable,
    RefuseWrites,
    Unrecoverable,
    BlockStartAutomation,
    UnseededNoise,
    MidiLearn,
    BusyProcess,
    SupportFolder,
    Square,
    SubnormalCost,
    Sleepwalk,
    SlottedChoice,
    FaintSteps,
    Ringing,
    Lfo,
    Semantics,
    TrackInfo,
    Modulation,
    ThreadPool,
    StickyLatency,
    Compatibility,
    LateState,
}

/// Module file name (without extension), class ID suffix, and plugin name of each variant.
const VARIANTS: [(Variant, &str, u32, &str); 60] = [
    (
        Variant::Delay,
        "plughost-test-delay",
        0x79000001,
        "plughost test delay",
    ),
    (
        Variant::CrashInProcess,
        "plughost-test-crash-in-process",
        0x79000002,
        "plughost test crash in process",
    ),
    (
        Variant::HangInProcess,
        "plughost-test-hang-in-process",
        0x79000003,
        "plughost test hang in process",
    ),
    (
        Variant::CrashOnScan,
        "plughost-test-crash-on-scan",
        0x79000004,
        "plughost test crash on scan",
    ),
    (
        Variant::HangOnScan,
        "plughost-test-hang-on-scan",
        0x79000005,
        "plughost test hang on scan",
    ),
    (
        Variant::NoopReset,
        "plughost-test-noop-reset",
        0x79000006,
        "plughost test noop reset",
    ),
    (
        Variant::LatencyOverflow,
        "plughost-test-latency-overflow",
        0x79000007,
        "plughost test latency overflow",
    ),
    (
        Variant::LargeState,
        "plughost-test-large-state",
        0x79000008,
        "plughost test large state",
    ),
    (
        Variant::StallMainThread,
        "plughost-test-stall-main-thread",
        0x79000009,
        "plughost test stall main thread",
    ),
    (
        Variant::ArrangementFalse,
        "plughost-test-arrangement-false",
        0x7900000A,
        "plughost test arrangement false",
    ),
    (
        Variant::Editor,
        "plughost-test-editor",
        0x7900000B,
        "plughost test editor",
    ),
    (
        Variant::RestartOnActivate,
        "plughost-test-restart-on-activate",
        0x7900000C,
        "plughost test restart on activate",
    ),
    (
        Variant::Timers,
        "plughost-test-timers",
        0x7900000D,
        "plughost test timers",
    ),
    (
        Variant::LatencyChange,
        "plughost-test-latency-change",
        0x7900000E,
        "plughost test latency change",
    ),
    (
        Variant::ThreadCheck,
        "plughost-test-thread-check",
        0x7900000F,
        "plughost test thread check",
    ),
    (
        Variant::StartFailure,
        "plughost-test-start-failure",
        0x79000010,
        "plughost test start failure",
    ),
    (
        Variant::FlushRequest,
        "plughost-test-flush-request",
        0x79000011,
        "plughost test flush request",
    ),
    (
        Variant::MpePorts,
        "plughost-test-mpe-ports",
        0x79000012,
        "plughost test MPE ports",
    ),
    (
        Variant::ContextRequired,
        "plughost-test-context-required",
        0x79000013,
        "plughost test context required",
    ),
    (
        Variant::MappingProbe,
        "plughost-test-mapping-probe",
        0x79000014,
        "plughost test mapping probe",
    ),
    (
        Variant::CrashOnDestroy,
        "plughost-test-crash-on-destroy",
        0x79000015,
        "plughost test crash on destroy",
    ),
    (
        Variant::NoFactory,
        "plughost-test-no-factory",
        0x79000016,
        "plughost test no factory",
    ),
    (
        Variant::SlowUnload,
        "plughost-test-slow-unload",
        0x79000017,
        "plughost test slow unload",
    ),
    (
        Variant::StallInProcess,
        "plughost-test-stall-in-process",
        0x79000018,
        "plughost test stall in process",
    ),
    (
        Variant::StallInState,
        "plughost-test-stall-in-state",
        0x79000019,
        "plughost test stall in state",
    ),
    (
        Variant::FloatMode,
        "plughost-test-float-mode",
        0x7900001A,
        "plughost test float mode",
    ),
    (
        Variant::SlowLoad,
        "plughost-test-slow-load",
        0x7900001B,
        "plughost test slow load",
    ),
    (
        Variant::ResetFailure,
        "plughost-test-reset-failure",
        0x7900001C,
        "plughost test reset failure",
    ),
    (
        Variant::Meters,
        "plughost-test-meters",
        0x7900001D,
        "plughost test meters",
    ),
    (
        Variant::Transport,
        "plughost-test-transport",
        0x7900001E,
        "plughost test transport",
    ),
    (
        Variant::SlowProcess,
        "plughost-test-slow-process",
        0x7900001F,
        "plughost test slow process",
    ),
    (
        Variant::Repaint,
        "plughost-test-repaint",
        0x79000020,
        "plughost test repaint",
    ),
    (
        Variant::LyingSize,
        "plughost-test-lying-size",
        0x79000021,
        "plughost test lying size",
    ),
    (
        Variant::BlockSteps,
        "plughost-test-block-steps",
        0x79000022,
        "plughost test block steps",
    ),
    (
        Variant::Hot,
        "plughost-test-hot",
        0x79000023,
        "plughost test hot",
    ),
    (
        Variant::Dc,
        "plughost-test-dc",
        0x79000024,
        "plughost test dc",
    ),
    (
        Variant::Endless,
        "plughost-test-endless",
        0x79000025,
        "plughost test endless",
    ),
    (
        Variant::CrashOnTruncatedState,
        "plughost-test-crash-on-truncated-state",
        0x79000026,
        "plughost test crash on truncated state",
    ),
    (
        Variant::Resizable,
        "plughost-test-resizable",
        0x79000027,
        "plughost test resizable",
    ),
    (
        Variant::RefuseWrites,
        "plughost-test-refuse-writes",
        0x79000028,
        "plughost test refuse writes",
    ),
    (
        Variant::Unrecoverable,
        "plughost-test-unrecoverable",
        0x79000029,
        "plughost test unrecoverable",
    ),
    (
        Variant::BlockStartAutomation,
        "plughost-test-block-start-automation",
        0x7900002A,
        "plughost test block start automation",
    ),
    (
        Variant::UnseededNoise,
        "plughost-test-unseeded-noise",
        0x7900002B,
        "plughost test unseeded noise",
    ),
    (
        Variant::MidiLearn,
        "plughost-test-midi-learn",
        0x7900002C,
        "plughost test midi learn",
    ),
    (
        Variant::BusyProcess,
        "plughost-test-busy-process",
        0x7900002D,
        "plughost test busy process",
    ),
    (
        Variant::SupportFolder,
        "plughost-test-support-folder",
        0x7900002E,
        "plughost test support folder",
    ),
    (
        Variant::Square,
        "plughost-test-square",
        0x7900002F,
        "plughost test square",
    ),
    (
        Variant::SubnormalCost,
        "plughost-test-subnormal-cost",
        0x79000030,
        "plughost test subnormal cost",
    ),
    (
        Variant::Sleepwalk,
        "plughost-test-sleepwalk",
        0x79000031,
        "plughost test sleepwalk",
    ),
    (
        Variant::SlottedChoice,
        "plughost-test-slotted-choice",
        0x79000032,
        "plughost test slotted choice",
    ),
    (
        Variant::FaintSteps,
        "plughost-test-faint-steps",
        0x79000033,
        "plughost test faint steps",
    ),
    (
        Variant::Ringing,
        "plughost-test-ringing",
        0x79000034,
        "plughost test ringing",
    ),
    (
        Variant::Lfo,
        "plughost-test-lfo",
        0x79000035,
        "plughost test lfo",
    ),
    (
        Variant::Semantics,
        "plughost-test-semantics",
        0x79000036,
        "plughost test semantics",
    ),
    (
        Variant::TrackInfo,
        "plughost-test-track-info",
        0x79000037,
        "plughost test track info",
    ),
    (
        Variant::Modulation,
        "plughost-test-modulation",
        0x79000038,
        "plughost test modulation",
    ),
    (
        Variant::ThreadPool,
        "plughost-test-thread-pool",
        0x79000039,
        "plughost test thread pool",
    ),
    (
        Variant::StickyLatency,
        "plughost-test-sticky-latency",
        0x7900003A,
        "plughost test sticky latency",
    ),
    (
        Variant::Compatibility,
        "plughost-test-compatibility",
        0x7900003B,
        "plughost test compatibility",
    ),
    (
        Variant::LateState,
        "plughost-test-late-state",
        0x7900003C,
        "plughost test late state",
    ),
];

impl Variant {
    fn entry(self) -> &'static (Variant, &'static str, u32, &'static str) {
        VARIANTS.iter().find(|entry| entry.0 == self).unwrap()
    }

    pub fn id(self) -> u32 {
        self.entry().2
    }

    pub fn name(self) -> &'static str {
        self.entry().3
    }
}

/// The variant named by the module this code was loaded from.
pub fn variant() -> Variant {
    static VARIANT: OnceLock<Variant> = OnceLock::new();
    *VARIANT.get_or_init(|| {
        let module = module_file_stem();
        VARIANTS
            .iter()
            .find(|entry| entry.1 == module)
            .expect(errors::UNKNOWN_VARIANT)
            .0
    })
}

#[cfg(target_os = "macos")]
fn module_file_stem() -> String {
    // SAFETY: `dladdr` fills `info` for an address inside this loaded image, and `dli_fname` is a
    // NUL-terminated path that stays valid while the image is loaded.
    let path = unsafe {
        let mut info = std::mem::zeroed::<libc::Dl_info>();
        assert_ne!(
            libc::dladdr(variant as *const std::ffi::c_void, &mut info),
            0,
            "{}",
            errors::MODULE_PATH
        );
        std::ffi::CStr::from_ptr(info.dli_fname)
            .to_string_lossy()
            .into_owned()
    };
    file_stem(&path)
}

#[cfg(target_os = "windows")]
fn module_file_stem() -> String {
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
            variant as *const u16,
            &mut module,
        );
        assert_ne!(found, 0, "{}", errors::MODULE_PATH);
        GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) as usize
    };
    file_stem(&String::from_utf16_lossy(&path[..length]))
}

fn file_stem(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .expect(errors::MODULE_PATH)
        .to_string_lossy()
        .into_owned()
}
