// The delay fixture's variants: which fault or feature a copy of its binary plays, named by the
// module the host loaded. The fixture includes this file, and so do the tests and benches that load
// its variants, so that this table is the one place that names and numbers them.

/// Which variant a copy of the binary plays.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Variant {
    /// The working plugin.
    Delay,
    /// Crashes as it processes.
    CrashInProcess,
    /// Hangs as it processes.
    HangInProcess,
    /// Crashes in `GetPluginFactory` and the CLAP entry.
    CrashOnScan,
    /// Hangs in `GetPluginFactory` and the CLAP entry.
    HangOnScan,
    /// Reproduces a CLAP plugin whose reset leaves audio behind, as does deactivating it.
    NoopReset,
    LatencyOverflow,
    LargeState,
    /// Holds up the host's main thread once, on the CLAP side, connecting to the test barrier
    /// address in the host name and waiting for release.
    StallMainThread,
    ArrangementFalse,
    /// Gives the CLAP side an editor inside the host's window, on macOS and Windows.
    Editor,
    /// Makes the VST3 side report changed buses each time it activates.
    RestartOnActivate,
    /// Gives the CLAP side two timers, the first of which removes the second.
    Timers,
    /// Makes the VST3 side announce a doubled latency with `kLatencyChanged` from the process call
    /// that reaches `LATENCY_CHANGE_AFTER` frames, and take it, as VST3 has it, the next time it
    /// activates. Its latency and tail getters, which VST3 lets only the thread that created the
    /// plugin call, answer 0 and an infinite tail on any other thread.
    LatencyChange,
    /// Makes the CLAP side ask the host's thread check in each function CLAP assigns to the main or
    /// the audio thread, and log a host misbehaving whenever the host calls it on another thread. It
    /// also counts the port scans it sees while active, which CLAP forbids.
    ThreadCheck,
    StartFailure,
    FlushRequest,
    MpePorts,
    ContextRequired,
    MappingProbe,
    /// Crashes as the VST3 component terminates or the CLAP plugin is destroyed.
    CrashOnDestroy,
    /// Returns no VST3 factory after its module entry succeeded.
    NoFactory,
    /// Takes `UNLOAD` to exit its VST3 module or deinitialize its CLAP entry.
    SlowUnload,
    /// Holds up its process call `STALL_AT` the way `StallMainThread` holds up the main thread.
    StallInProcess,
    /// Holds up the VST3 side's first component state save after it processed audio the way
    /// `StallMainThread` holds up the main thread.
    StallInState,
    /// Makes the VST3 side count the activation, processing and flush calls it sees with subnormal
    /// numbers not flushed, in the parameter that reports concurrent mapping for `MappingProbe`.
    FloatMode,
    /// Makes the CLAP side hold up a state save the way `StallMainThread` holds up the main thread,
    /// but running its run loop meanwhile, on macOS.
    WaitInSave,
    ResetFailure,
    Meters,
    /// Makes the CLAP side keep the last transport it processed with and save it after the gain in
    /// its state.
    Transport,
    /// Makes the CLAP side sleep `SLOW_FOR` in every `SLOW_EVERY`th process call, longer than a
    /// realtime quantum.
    SlowProcess,
    /// Gives the CLAP side, on macOS, the `Editor` variant's editor, which presents a frame through a
    /// Metal layer at every frame of the display while a drawable is free, and saves after the gain
    /// how many frames were due, the seconds since the first, and how many it presented.
    Repaint,
    /// Raises the CLAP side's gain by `HOT_GAIN`.
    Hot,
    /// Gives the CLAP side the `Editor` variant's editor, which takes any size and reports it.
    Resizable,
    /// Makes the VST3 controller answer `kResultFalse` to every `setParamNormalized`, as some
    /// commercial plugins do, and take changes only through the processor.
    RefuseWrites,
    /// Makes the CLAP side crash in every state save after its first and refuse every state it is
    /// given to restore, so a helper that saved it once dies at the next save and none can take its
    /// place from that state.
    Unrecoverable,
    /// Makes the VST3 side also implement `IMidiLearn` and save the live MIDI controllers it was given
    /// as its controller state.
    MidiLearn,
    /// Makes the CLAP side spin for `BUSY_FOR` in every process call, without sleeping, so that each
    /// block takes that long to process.
    BusyProcess,
    SupportFolder,
    /// Makes the CLAP side output the square of its delayed output, which folds the harmonics of high
    /// tones back below the Nyquist frequency.
    Square,
    /// Makes the CLAP side keep a level of its input that decays by `SUBNORMAL_DECAY` a sample, which
    /// after the input ends stays at a subnormal number unless those are flushed to zero, and spin
    /// for `SUBNORMAL_COST` in each process call while it does.
    SubnormalCost,
    /// Gives the CLAP side no tail extension and a hum of `HUM_LEVEL` whether or not there is input,
    /// returning `CLAP_PROCESS_SLEEP` and `CLAP_PROCESS_TAIL` in turn.
    Sleepwalk,
    /// Gives the CLAP side no latency and moves its gain with an LFO at `LFO_RATE`, whose phase reset
    /// leaves running.
    Lfo,
    Semantics,
    TrackInfo,
    Modulation,
    ThreadPool,
    /// Lists the classes it replaces and remaps a parameter of one, as the `compatibility` module
    /// says.
    Compatibility,
    /// Makes the CLAP side restore no gain from its state, and add six levels its state leaves out and
    /// then a choice its state keeps, so that the one parameter its state keeps comes late among
    /// those a host edits.
    LateState,
    /// Makes the VST3 side succeed at a process call without audio before it reads the call's
    /// parameter changes, as plugins built on DPF and the LSP plugins do; as DPF does, the first such
    /// call after a restored state reports the restored gain. The CLAP side reads none from
    /// `params.flush`, as Odin2 does not.
    SkipEmptyBlocks,
    /// Makes the CLAP side treat parameter events as plugins built on clap-juce-extensions do: it
    /// finds the parameter an event changes by the cookie it last gave for it, and reports values
    /// with port, channel, key and note ID 0. Those plugins crash without the cookie; this one
    /// ignores the event.
    JuceEvents,
    /// Leaves out the CLAP side's audio input, and delays a constant level in its place.
    Generator,
    /// Gives the CLAP side the render extension with a hard realtime requirement.
    RealtimeOnly,
    /// Makes the CLAP side refuse to activate at sample rates not in `TAKEN_RATES`.
    RateLimit,
}

/// The formats in which the build scripts make a variant's bundles.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bundles {
    Vst3AndClap,
    /// The variant changes only the CLAP side, so a VST3 bundle would be the working plugin again.
    Clap,
}

/// Module file name (without extension), class number, plugin name, and bundle formats of each
/// variant. The build scripts copy the binary under each module name in its formats, read from this
/// table: keep each name a string literal on a line of its own, and its formats on the line after
/// its plugin name.
pub(crate) const VARIANTS: [(Variant, &str, u32, &str, Bundles); 54] = [
    (
        Variant::Delay,
        "plughost-test-delay",
        0x79000001,
        "plughost test delay",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::CrashInProcess,
        "plughost-test-crash-in-process",
        0x79000002,
        "plughost test crash in process",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::HangInProcess,
        "plughost-test-hang-in-process",
        0x79000003,
        "plughost test hang in process",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::CrashOnScan,
        "plughost-test-crash-on-scan",
        0x79000004,
        "plughost test crash on scan",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::HangOnScan,
        "plughost-test-hang-on-scan",
        0x79000005,
        "plughost test hang on scan",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::NoopReset,
        "plughost-test-noop-reset",
        0x79000006,
        "plughost test noop reset",
        Bundles::Clap,
    ),
    (
        Variant::LatencyOverflow,
        "plughost-test-latency-overflow",
        0x79000007,
        "plughost test latency overflow",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::LargeState,
        "plughost-test-large-state",
        0x79000008,
        "plughost test large state",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::StallMainThread,
        "plughost-test-stall-main-thread",
        0x79000009,
        "plughost test stall main thread",
        Bundles::Clap,
    ),
    (
        Variant::ArrangementFalse,
        "plughost-test-arrangement-false",
        0x7900000A,
        "plughost test arrangement false",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::Editor,
        "plughost-test-editor",
        0x7900000B,
        "plughost test editor",
        Bundles::Clap,
    ),
    (
        Variant::RestartOnActivate,
        "plughost-test-restart-on-activate",
        0x7900000C,
        "plughost test restart on activate",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::Timers,
        "plughost-test-timers",
        0x7900000D,
        "plughost test timers",
        Bundles::Clap,
    ),
    (
        Variant::LatencyChange,
        "plughost-test-latency-change",
        0x7900000E,
        "plughost test latency change",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::ThreadCheck,
        "plughost-test-thread-check",
        0x7900000F,
        "plughost test thread check",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::StartFailure,
        "plughost-test-start-failure",
        0x79000010,
        "plughost test start failure",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::FlushRequest,
        "plughost-test-flush-request",
        0x79000011,
        "plughost test flush request",
        Bundles::Clap,
    ),
    (
        Variant::MpePorts,
        "plughost-test-mpe-ports",
        0x79000012,
        "plughost test MPE ports",
        Bundles::Clap,
    ),
    (
        Variant::ContextRequired,
        "plughost-test-context-required",
        0x79000013,
        "plughost test context required",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::MappingProbe,
        "plughost-test-mapping-probe",
        0x79000014,
        "plughost test mapping probe",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::CrashOnDestroy,
        "plughost-test-crash-on-destroy",
        0x79000015,
        "plughost test crash on destroy",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::NoFactory,
        "plughost-test-no-factory",
        0x79000016,
        "plughost test no factory",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::SlowUnload,
        "plughost-test-slow-unload",
        0x79000017,
        "plughost test slow unload",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::StallInProcess,
        "plughost-test-stall-in-process",
        0x79000018,
        "plughost test stall in process",
        Bundles::Clap,
    ),
    (
        Variant::StallInState,
        "plughost-test-stall-in-state",
        0x79000019,
        "plughost test stall in state",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::FloatMode,
        "plughost-test-float-mode",
        0x7900001A,
        "plughost test float mode",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::WaitInSave,
        "plughost-test-wait-in-save",
        0x7900001B,
        "plughost test wait in save",
        Bundles::Clap,
    ),
    (
        Variant::ResetFailure,
        "plughost-test-reset-failure",
        0x7900001C,
        "plughost test reset failure",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::Meters,
        "plughost-test-meters",
        0x7900001D,
        "plughost test meters",
        Bundles::Clap,
    ),
    (
        Variant::Transport,
        "plughost-test-transport",
        0x7900001E,
        "plughost test transport",
        Bundles::Clap,
    ),
    (
        Variant::SlowProcess,
        "plughost-test-slow-process",
        0x7900001F,
        "plughost test slow process",
        Bundles::Clap,
    ),
    (
        Variant::Repaint,
        "plughost-test-repaint",
        0x79000020,
        "plughost test repaint",
        Bundles::Clap,
    ),
    (
        Variant::Hot,
        "plughost-test-hot",
        0x79000023,
        "plughost test hot",
        Bundles::Clap,
    ),
    (
        Variant::Resizable,
        "plughost-test-resizable",
        0x79000027,
        "plughost test resizable",
        Bundles::Clap,
    ),
    (
        Variant::RefuseWrites,
        "plughost-test-refuse-writes",
        0x79000028,
        "plughost test refuse writes",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::Unrecoverable,
        "plughost-test-unrecoverable",
        0x79000029,
        "plughost test unrecoverable",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::MidiLearn,
        "plughost-test-midi-learn",
        0x7900002C,
        "plughost test midi learn",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::BusyProcess,
        "plughost-test-busy-process",
        0x7900002D,
        "plughost test busy process",
        Bundles::Clap,
    ),
    (
        Variant::SupportFolder,
        "plughost-test-support-folder",
        0x7900002E,
        "plughost test support folder",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::Square,
        "plughost-test-square",
        0x7900002F,
        "plughost test square",
        Bundles::Clap,
    ),
    (
        Variant::SubnormalCost,
        "plughost-test-subnormal-cost",
        0x79000030,
        "plughost test subnormal cost",
        Bundles::Clap,
    ),
    (
        Variant::Sleepwalk,
        "plughost-test-sleepwalk",
        0x79000031,
        "plughost test sleepwalk",
        Bundles::Clap,
    ),
    (
        Variant::Lfo,
        "plughost-test-lfo",
        0x79000035,
        "plughost test lfo",
        Bundles::Clap,
    ),
    (
        Variant::Semantics,
        "plughost-test-semantics",
        0x79000036,
        "plughost test semantics",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::TrackInfo,
        "plughost-test-track-info",
        0x79000037,
        "plughost test track info",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::Modulation,
        "plughost-test-modulation",
        0x79000038,
        "plughost test modulation",
        Bundles::Clap,
    ),
    (
        Variant::ThreadPool,
        "plughost-test-thread-pool",
        0x79000039,
        "plughost test thread pool",
        Bundles::Clap,
    ),
    (
        Variant::Compatibility,
        "plughost-test-compatibility",
        0x7900003B,
        "plughost test compatibility",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::LateState,
        "plughost-test-late-state",
        0x7900003C,
        "plughost test late state",
        Bundles::Clap,
    ),
    (
        Variant::SkipEmptyBlocks,
        "plughost-test-skip-empty-blocks",
        0x7900003D,
        "plughost test skip empty blocks",
        Bundles::Vst3AndClap,
    ),
    (
        Variant::JuceEvents,
        "plughost-test-juce-events",
        0x7900003E,
        "plughost test juce events",
        Bundles::Clap,
    ),
    (
        Variant::Generator,
        "plughost-test-generator",
        0x7900003F,
        "plughost test generator",
        Bundles::Clap,
    ),
    (
        Variant::RealtimeOnly,
        "plughost-test-realtime-only",
        0x79000040,
        "plughost test realtime only",
        Bundles::Clap,
    ),
    (
        Variant::RateLimit,
        "plughost-test-rate-limit",
        0x79000041,
        "plughost test rate limit",
        Bundles::Clap,
    ),
];

impl Variant {
    /// The variant whose module is named `module`, without its extension.
    pub(crate) fn of_module(module: &str) -> Option<Variant> {
        VARIANTS
            .iter()
            .find(|entry| entry.1 == module)
            .map(|entry| entry.0)
    }

    fn entry(self) -> &'static (Variant, &'static str, u32, &'static str, Bundles) {
        VARIANTS.iter().find(|entry| entry.0 == self).unwrap()
    }

    /// The class number, the last 32 bits of the VST3 class ID and the hexadecimal end of the
    /// CLAP plugin ID.
    pub(crate) fn id(self) -> u32 {
        self.entry().2
    }

    pub(crate) fn name(self) -> &'static str {
        self.entry().3
    }

    /// The CLAP plugin ID.
    pub(crate) fn clap_id(self) -> String {
        format!("com.studio.plughost.test-delay.{:x}", self.id())
    }
}
