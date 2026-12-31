//! Host VST3, Audio Unit and CLAP plugins from Rust, offline and in realtime.
//!
//! Plugin code never runs in the application's process. A [`Scanner`] finds installed plugins,
//! running one short-lived helper per bundle; a [`Chain`] loads plugins into one helper and
//! processes audio through them in order. If a plugin crashes or hangs, only its helper ends,
//! and errors report the last known plugin slot when available.
//!
//! The helper is a small executable the application builds around `plughost_helper::run`. On
//! macOS it is a background `.app` signed with the Hardened Runtime
//! and the `disable-library-validation` and `allow-unsigned-executable-memory` entitlements.
//!
//! The helper's main thread runs the operating system's events between requests, whether or not an
//! editor is open. About every 10 ms it dispatches the messages waiting on Windows, `WM_TIMER`
//! among them, and the events waiting on macOS, where it also runs the main run loop in its default
//! mode while it waits for a request, so run loop sources, timers of the common modes and the main
//! dispatch queue run. On Linux it dispatches the X11 events of the editors' windows, and the
//! timers and file descriptors plugins register. On those turns it also collects the plugins'
//! parameter events and follows changes to their latency and tail. The helper runs no events while
//! it handles a request, except that on Windows a request waiting for the processing thread handles
//! the messages other threads send the main thread. A plugin that reports from a timer or a queued
//! callback is therefore seen at a later turn: an application waiting for such a report, a
//! parameter event or a changed latency, asks again with [`Chain::take_parameter_events`] or
//! [`Chain::take_changes`] until it arrives or a deadline passes. There is no call that runs the
//! helper's events.
//!
//! [`Chain::take_diagnostics`] drains structured plugin logs and helper operation failures.
//! Startup errors and arbitrary plugin stderr remain on standard error; plugin stdout is discarded.
//!
//! [`Chain::prepare_audio`] selects native buses, explicit routing and f32 or f64 precision;
//! [`Chain::main_bus_config`] builds the common serial main-bus configuration. Rendering retains the
//! prepared sample type. For instruments with an empty input slice, specify
//! `render::<f32, _>` or `render::<f64, _>` so Rust can infer the output precision.
//!
//! With the `file` feature, the `file` module renders WAV files through a chain, converting their
//! sample rate, and plays Standard MIDI Files through a chain into WAV files, also together with
//! a WAV file and automation, writing the chain's output events to another Standard MIDI File if
//! asked.
//!
//! # Stereo effect rendering
//!
//! ```
//! use std::path::Path;
//! use plughost::{
//!     Chain, Events, Layout, PluginRef, RenderOptions, SpawnOptions, render,
//! };
//!
//! fn render_effect(
//!     helper: &Path,
//!     plugin: PluginRef,
//!     left: &[f32],
//!     right: &[f32],
//! ) -> Result<Vec<Vec<f32>>, plughost::Error> {
//!     let mut chain = Chain::spawn(helper, &[plugin.into()], &SpawnOptions::default())?;
//!     let config = chain.main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])?;
//!     chain.prepare_audio(&config)?;
//!     let output = render(
//!         &mut chain,
//!         &[left, right],
//!         left.len(),
//!         &Events::new(),
//!         &RenderOptions::default(),
//!     )?;
//!     Ok(output.channels)
//! }
//! ```

#![warn(missing_docs)]
#![warn(clippy::unwrap_used)]

mod chain;
mod document;
mod errors;
#[cfg(feature = "file")]
pub mod file;
mod helper;
mod preset_paths;
mod presets;
mod read;
mod realtime;
pub mod remote;
mod scan;
mod write;

pub use chain::definition::{
    CHAIN_DEFINITION_SCHEMA, ChainDefinition, DefinitionError, ParameterAddress, ParameterSetting,
    ParameterValue, SlotDefinition, SlotState,
};
pub use chain::{Chain, ChainSlot, ChainSnapshot, SpawnOptions, Timeouts};
pub use errors::Error;
pub use helper::{ChainCanceller, HelperMonitor};
pub use plughost_core::render::{
    AutomationRamp, BlockAutomation, Delivery, Process, RenderInput, RenderOptions, RenderProgress,
    RenderSchedule, RenderSession, RenderStatus, Rendered, SessionState, Tail, TailPolicy,
    TransportChange, render, render_stream, render_with_schedule,
};
pub use plughost_core::{ArticulationCatalog, Chord, TransportPosition, TransportRequest};
pub use plughost_core::{AuMidiMapping, AuMigrationSource};
pub use plughost_core::{
    AudioBusConfig, AudioBusInfo, AudioBusRole, AudioConfiguration, AudioDirection,
    AudioInputRoute, AudioSource, AutomationEvent, BarPosition, BlockContext, BypassState,
    CHANGE_CAPACITY, Capabilities, CapabilityReport, ChainLayout, ChangeBatch, ChannelAdaptation,
    ClassId, DIAGNOSTIC_CAPACITY, DIAGNOSTIC_MESSAGE_BYTES, Diagnostic, DiagnosticBatch,
    DiagnosticSeverity, DiscoveredPreset, Event, EventConfig, EventData, EventInputRoute,
    EventPortInfo, EventSource, Events, EventsIter, ExpressionKind, FactoryPreset, FactoryPresetId,
    Failure, FailureKind, HostIdentity, InputError, Layout, LoopRegion, MAX_ALIGNMENT_BYTES,
    MAX_AUDIO_BUSES, MAX_AUDIO_CHANNELS, MAX_BLOCK_EVENTS, MAX_BLOCK_SYSEX_BYTES, MAX_EVENT_PORTS,
    MAX_FACTORY_PRESETS, MAX_NOTE_ID, MAX_PRESET_BYTES, MAX_REMOTE_CONTROL_PAGES,
    MAX_RENDER_QUALITY, MAX_STATE_BYTES, MAX_STATE_FILE_BYTES, Message, Note, NoteExpression,
    NoteParameter, NoteScope, PARAMETER_CHOICE_PAGE_SIZE, PARAMETER_EVENT_CAPACITY,
    PARAMETER_TEXT_BYTES, PRESET_DISCOVERY_TEXT_BYTES, ParameterChange, ParameterChoice,
    ParameterChoicePage, ParameterDetails, ParameterEvent, ParameterEventBatch, ParameterFlags,
    ParameterFunction, ParameterGroup, ParameterInfo, ParameterTitleError, PluginFormat, PluginId,
    PluginInfo, PluginKind, PluginMetadata, PluginRef, PluginState, PluginTiming, PresetDiscovery,
    PresetDiscoveryTarget, PresetFileFailure, PresetFileType, PresetFlags, PresetInfo,
    PresetLocation, PresetLocationInfo, PresetMetadata, PresetPluginId, PresetProviderInfo,
    PresetSoundpack, ProcessMode, REMOTE_CONTROLS_PER_PAGE, RemoteControlPage, RenderError,
    RoutedChainConfig, Sample, SampleFormat, SlotAudioConfig, SlotChange, SlotEventConfig,
    StatePurpose, Support, TRACK_NAME_BYTES, TimeSignature, TrackColor, TrackInfo, TrackKind,
    Transport, UserPreset,
};
pub use plughost_core::{
    MAX_MINI_CURVE_POINTS, MAX_MINI_CURVES, MAX_RESPONSE_FREQUENCIES, MiniCurve,
};
pub use plughost_core::{ProjectElement, ProjectElementKind, ProjectTrackKind, VoiceInfo};
pub use preset_paths::{
    PresetDirectory, PresetFile, PresetSearchError, discover_preset_files,
    standard_preset_directories,
};
pub use presets::{PresetQueryOptions, discover_presets, preset_providers};
pub use read::within as read_within;
pub use realtime::{
    Fallback, FallbackReason, RealtimeConfig, RealtimeEndpoint, RealtimeFailure, RealtimeOutput,
    RealtimeStatus,
};
pub use scan::{
    BundleScan, Catalog, HoldReason, ScanAction, ScanControl, ScanEvent, ScanItem, ScanOutcome,
    ScanPolicy, ScanStage, ScanTarget, Scanner, Source, default_directories,
};
pub use write::whole as write_whole;

// Parser entry points for cargo-fuzz; absent from normal builds.
#[cfg(fuzzing)]
#[doc(hidden)]
pub mod fuzz {
    #[cfg(feature = "file")]
    pub use crate::file::fuzz::*;
    pub use crate::scan::fuzz::*;
}

// The owners and errors move and are shared across threads, the endpoint moves to the audio
// callback's thread, and cancellers and monitors are called from control threads.
const _: () = {
    const fn shared<T: Send + Sync>() {}
    const fn movable<T: Send>() {}
    shared::<Chain>();
    shared::<Scanner>();
    shared::<Error>();
    shared::<ChainCanceller>();
    shared::<HelperMonitor>();
    movable::<RealtimeEndpoint>();
};
