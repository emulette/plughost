// The delay fixture's variants: which fault or feature a copy of its binary plays, named by the
// module the host loaded. The fixture includes this file, and so do the tests and benches that load
// its variants, so that this table is the one place that names and numbers them.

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
    Hot,
    Resizable,
    RefuseWrites,
    Unrecoverable,
    MidiLearn,
    BusyProcess,
    SupportFolder,
    Square,
    SubnormalCost,
    Sleepwalk,
    Lfo,
    Semantics,
    TrackInfo,
    Modulation,
    ThreadPool,
    Compatibility,
    LateState,
}

/// Module file name (without extension), class number, and plugin name of each variant. The
/// build scripts copy the binary under each module name, read from this table: keep each name
/// a string literal on a line of its own.
pub const VARIANTS: [(Variant, &str, u32, &str); 49] = [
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
        Variant::Hot,
        "plughost-test-hot",
        0x79000023,
        "plughost test hot",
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
    /// The variant whose module is named `module`, without its extension.
    pub fn of_module(module: &str) -> Option<Variant> {
        VARIANTS
            .iter()
            .find(|entry| entry.1 == module)
            .map(|entry| entry.0)
    }

    fn entry(self) -> &'static (Variant, &'static str, u32, &'static str) {
        VARIANTS.iter().find(|entry| entry.0 == self).unwrap()
    }

    /// The class number, the last 32 bits of the VST3 class ID and the hexadecimal end of the
    /// CLAP plugin ID.
    pub fn id(self) -> u32 {
        self.entry().2
    }

    pub fn name(self) -> &'static str {
        self.entry().3
    }

    /// The CLAP plugin ID.
    pub fn clap_id(self) -> String {
        format!("com.studio.plughost.test-delay.{:x}", self.id())
    }
}
