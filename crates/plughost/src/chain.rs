//! A chain of plugins processed in order in one helper process.

mod au_special;
mod audio;
pub(crate) mod definition;
mod meters;
mod project;
mod realtime;
mod recovery;
mod shared;
mod slots;
mod state;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use plughost_core::internal::{validate_choice_page, validate_parameter_text};
use plughost_core::ipc::{Request, Response};
use plughost_core::render::Tail;
use plughost_core::{
    CapabilityReport, Events, HostIdentity, ParameterInfo, PluginInfo, PluginRef, PluginState,
    TrackInfo,
};

use crate::errors::Error;
use crate::helper::{Helper, Mode};
use crate::remote;

pub use recovery::ChainSnapshot;

/// How long each kind of operation may go without a response from the helper. Start from
/// [`Timeouts::default`] and change the fields that need other values. A duration too long to
/// end at a representable instant, such as [`Duration::MAX`], waits without a deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Timeouts {
    /// Loading plugins, restoring state, importing/loading presets, selecting factory presets,
    /// opening editors, preparing a slot again and preparing an already configured chain again
    /// (which stages fresh instances restored from their states, and deactivates and activates a
    /// CLAP slot again). Large instruments take minutes. Loading a chain and
    /// preparing it again go through the plugins one at a time, and each plugin that finishes
    /// renews the timeout for the next.
    pub load: Duration,
    /// Initial preparation, resetting, saving state, parameter access and other control calls.
    pub control: Duration,
    /// Processing one block.
    pub process: Duration,
    /// How long an AppKit menu a remote editor's plugin opens stays open without a choice. The
    /// helper's main thread is in the menu's loop meanwhile; the helper closes it then.
    pub menu: Duration,
}

impl Default for Timeouts {
    fn default() -> Timeouts {
        Timeouts {
            load: Duration::from_secs(300),
            control: Duration::from_secs(60),
            process: Duration::from_secs(10),
            menu: Duration::from_secs(60),
        }
    }
}

/// One plugin of a chain to start, with what its fresh instance takes before the chain is
/// returned. Build it with [`ChainSlot::new`] (or from a [`PluginRef`]) and the `with_` methods.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChainSlot {
    /// The plugin class to load.
    pub plugin: PluginRef,
    /// A state saved with [`plughost_core::StatePurpose::Project`] that the loaded instance
    /// restores in place, before anything else, or `None` for its initial state.
    pub state: Option<PluginState>,
    /// The native bypass to set once the state is restored, or `None` to leave it as the plugin
    /// has it.
    pub bypass: Option<bool>,
    /// Whether the slot's host bypass is on (see [`Chain::set_host_bypass`]).
    pub host_bypass: bool,
}

impl ChainSlot {
    /// `plugin` with its initial state and bypass, and host bypass off.
    #[must_use]
    pub fn new(plugin: PluginRef) -> ChainSlot {
        ChainSlot {
            plugin,
            state: None,
            bypass: None,
            host_bypass: false,
        }
    }

    /// Restores `state` into the loaded instance.
    #[must_use]
    pub fn with_state(mut self, state: PluginState) -> ChainSlot {
        self.state = Some(state);
        self
    }

    /// Sets the native bypass after the state.
    #[must_use]
    pub fn with_bypass(mut self, enabled: bool) -> ChainSlot {
        self.bypass = Some(enabled);
        self
    }

    /// Turns the slot's host bypass on or off.
    #[must_use]
    pub fn with_host_bypass(mut self, enabled: bool) -> ChainSlot {
        self.host_bypass = enabled;
        self
    }
}

impl From<PluginRef> for ChainSlot {
    fn from(plugin: PluginRef) -> ChainSlot {
        ChainSlot::new(plugin)
    }
}

/// How [`Chain::spawn`] starts a chain: the host identity it presents to plugins, its timeouts,
/// remote mode, whether its helper is a regular application, helper environment and subnormal
/// numbers, which recovered chains keep, and the canceller that ends its start. Start from [`SpawnOptions::default`] and set the fields to change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpawnOptions {
    /// The calling application's identity.
    pub host: HostIdentity,
    /// How long the chain's operations may go without a response from the helper.
    pub timeouts: Timeouts,
    /// Whether the chain shows its editors remotely, to someone not in front of the machine
    /// (macOS only; elsewhere starting fails as unsupported). Its helper never activates itself,
    /// so it does not take the focus from other sessions on the machine, tells plugins that check
    /// that it is active, and opens editors only with [`Chain::open_remote_editor`]. When the
    /// application has accessibility access, the machine's own mouse does not reach its windows;
    /// without it a warning diagnostic says so. Recovered chains keep it.
    pub remote: bool,
    /// Whether the helper is a regular application while it shows an editor, with an icon in the
    /// Dock, so that tools that control the screen, such as an AI model's computer use, find the
    /// editor (macOS only; no effect elsewhere or with [`SpawnOptions::remote`]). By default it
    /// stays a background application that they do not list.
    ///
    /// Quitting it from the Dock closes its editors and leaves the chain running. As the user logs
    /// out or shuts down, its editors close, and it ends a few seconds later unless the chain
    /// drops before: save what was edited once [`Chain::editor_open`] tells that the editor
    /// closed.
    ///
    /// A helper whose executable is not in a `.app` bundle starts through a link in a temporary one,
    /// with the identifier `com.studio.plughost.editor`, which is removed once the helper ended.
    /// Recovered chains keep the mode.
    pub regular_app: bool,
    /// A canceller made with [`ChainCanceller::new`](crate::ChainCanceller::new) that ends the
    /// start from another thread, such as a plugin that does not finish loading or restoring its
    /// state, and then the chain's calls as its [`Chain::canceller`] does. `None` leaves the start
    /// bounded by the load timeout alone. Recovered chains do not keep it.
    pub canceller: Option<crate::ChainCanceller>,
    /// Variables set in the helper's environment on top of the application's, such as `HOME` (or
    /// `APPDATA` and `LOCALAPPDATA` on Windows, and on Linux also `XDG_CONFIG_HOME`,
    /// `XDG_DATA_HOME` and `XDG_STATE_HOME` where they are set, which go before `HOME`) to move the
    /// support folders and logs of the plugins it loads, without changing the application's own
    /// environment. A later entry for the same name wins. Recovered chains keep them. A name or
    /// value the system refuses, such as one with a NUL, fails the start with
    /// [`Error::HelperStart`].
    pub environment: Vec<(OsString, OsString)>,
    /// Whether the chain's plugins process with subnormal numbers as they come, rather than
    /// flushed to zero as audio hosts commonly run them (default: `false`). Kept, a plugin that
    /// does not flush them itself pays their cost, which on x86-64 can be many times a block's
    /// usual time, and can output them: for measuring that cost. Recovered chains keep it.
    pub keep_subnormals: bool,
}

impl SpawnOptions {
    /// Starts chains that present `host` to plugins, with `timeouts`.
    #[must_use]
    pub fn new(host: HostIdentity, timeouts: Timeouts) -> SpawnOptions {
        SpawnOptions {
            host,
            timeouts,
            remote: false,
            regular_app: false,
            canceller: None,
            environment: Vec::new(),
            keep_subnormals: false,
        }
    }
}

/// Plugins processed in order in a helper process of their own.
///
/// # Helper failures
///
/// A method that asks the helper fails with [`Error::Crashed`] when the helper ends, as when a
/// plugin crashes, [`Error::TimedOut`] when it does not answer within the operation's
/// [`Timeouts`], [`Error::Cancelled`] after a [`Chain::canceller`] ended it, and
/// [`Error::Protocol`] when its answer breaks the protocol. The application then decides whether
/// to [`Chain::recover`], or [`Chain::recover_realtime`] for a chain with a realtime endpoint. A
/// method's own `# Errors` section lists what else it fails with.
pub struct Chain {
    identity: HostIdentity,
    helper_path: PathBuf,
    helper: ChainHelper,
    /// The mode the helper runs in.
    mode: Mode,
    /// Variables set in the helper's environment, kept for recovery.
    environment: Vec<(OsString, OsString)>,
    plugins: Vec<PluginRef>,
    slot_contexts: Vec<plughost_core::internal::SlotContext>,
    infos: Vec<PluginInfo>,
    timeouts: Timeouts,
    config: Option<plughost_core::RoutedChainConfig>,
    shared: Option<shared::Transport>,
    generation: u64,
    latency: u32,
    tail: Tail,
    realtime: Option<realtime::Realtime>,
    /// Whether the helper has MPE on ([`crate::Process::set_mpe`]).
    mpe: bool,
    /// The track the helper's plugins were told ([`Chain::set_track_info`]).
    track: Option<TrackInfo>,
    /// The render quality the helper's Audio Units were given ([`Chain::set_render_quality`]).
    render_quality: Option<u8>,
}

/// A chain's helper. A chain [`Chain::recover_realtime`] replaced ends it on another thread as it
/// drops: its helper crashed or hung, and ending one waits for it, which would hold up the thread
/// that recovers and goes on to control the new chain.
struct ChainHelper {
    helper: Option<Helper>,
    replaced: bool,
}

impl std::ops::Deref for ChainHelper {
    type Target = Helper;

    fn deref(&self) -> &Helper {
        self.helper
            .as_ref()
            .expect("a chain's helper is taken only as the chain drops")
    }
}

impl std::ops::DerefMut for ChainHelper {
    fn deref_mut(&mut self) -> &mut Helper {
        self.helper
            .as_mut()
            .expect("a chain's helper is taken only as the chain drops")
    }
}

impl Drop for ChainHelper {
    fn drop(&mut self) {
        if self.replaced
            && let Some(helper) = self.helper.take()
        {
            // A thread that cannot start drops the helper here, as it returns it.
            let _ = std::thread::Builder::new()
                .name("plughost replaced helper".to_owned())
                .spawn(move || drop(helper));
        }
    }
}

impl std::fmt::Debug for Chain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chain")
            .field("helper", &self.helper.monitor())
            .field("plugins", &self.infos)
            .field("config", &self.config)
            .field("prepared", &self.shared.is_some())
            .field("latency", &self.latency)
            .field("tail", &self.tail)
            .finish_non_exhaustive()
    }
}

impl Chain {
    /// Starts a helper and loads the `slots`' plugins into it, in chain order. Each loaded
    /// instance restores its slot's state in place and then takes its bypass and host bypass,
    /// before the chain is returned; a state of another plugin class fails with `FailureKind::StateMismatch` for its
    /// slot. `options.host` identifies the calling application to plugins and is retained across
    /// resets and recovery.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::HelperStart`], [`Error::Handshake`] or [`Error::ProtocolVersion`] when
    /// the helper does not start as this plughost's, [`Error::Input`] for invalid `options` or
    /// slots, [`Error::Operation`] when a plugin does not load or take its state, bypass or host
    /// bypass, and a [helper failure](crate::Chain#helper-failures).
    pub fn spawn(
        helper: &Path,
        slots: &[ChainSlot],
        options: &SpawnOptions,
    ) -> Result<Chain, Error> {
        options
            .host
            .validate()
            .map_err(|error| Error::Input { slot: None, error })?;
        // Set last, so neither the application's environment nor an entry of the caller's
        // decides it.
        let mut environment = options.environment.clone();
        environment.push((
            plughost_core::ipc::KEEP_SUBNORMALS_VARIABLE.into(),
            OsString::from(if options.keep_subnormals { "1" } else { "0" }),
        ));
        start(
            helper,
            slots,
            &options.host,
            options.timeouts,
            if options.remote {
                Mode::Remote
            } else if options.regular_app {
                Mode::RegularApp
            } else {
                Mode::Host
            },
            &environment,
            options.canceller.as_ref(),
        )
    }

    /// Starts a separate chain of `slots` with this chain's helper, host identity, timeouts,
    /// remote mode, [`SpawnOptions::regular_app`], helper environment,
    /// [`SpawnOptions::keep_subnormals`], MPE
    /// ([`Chain::set_mpe`]), track ([`Chain::set_track_info`]) and render quality
    /// ([`Chain::set_render_quality`]), as [`Chain::spawn`] does. Reapplies the CLAP
    /// [project path](Self::set_project_location) and [octave](Self::set_middle_c_octave) by
    /// slot index, and the [AU nickname](Self::au_set_nickname) for the same class at that
    /// index, then prepares it with this chain's configuration when this chain has one.
    /// Take the slots from [`Chain::snapshot`]. Each holds
    /// the slot's plugin, its state saved with [`plughost_core::StatePurpose::Project`], its
    /// native bypass and its host bypass; for the plugins' initial states, take
    /// [`Chain::references`]. The slots are not checked against this chain's plugins: other
    /// plugins are prepared with this chain's configuration, which can fail or route them
    /// differently. This chain is left as it is, crashed or not: the application switches to the returned chain when it is
    /// ready, and keeps this one to retry after a failure. The recovered chain holds only what
    /// the slots hold: edits made after the states were saved and DSP history such as tails are
    /// not recovered, and editors are closed. The realtime endpoint stays with this chain: it is
    /// not moved to the recovered one, as [`Chain::recover_realtime`] does.
    ///
    /// # Errors
    ///
    /// As [`Chain::spawn`], and as [`Chain::prepare_audio`] when this chain is prepared.
    pub fn recover(&self, slots: &[ChainSlot]) -> Result<Chain, Error> {
        self.recover_cancellable(slots, None)
    }

    /// [`Chain::recover`], ended by `canceller` when it cancels: while the new helper starts,
    /// loads the slots and prepares them, and in the recovered chain's later calls. Make it with
    /// [`ChainCanceller::new`](crate::ChainCanceller::new); this chain's own canceller ends only
    /// this chain's helper.
    ///
    /// # Errors
    ///
    /// As [`Chain::recover`], and [`Error::Cancelled`] when `canceller` cancels the recovery or
    /// has cancelled before.
    pub fn recover_with_canceller(
        &self,
        slots: &[ChainSlot],
        canceller: &crate::ChainCanceller,
    ) -> Result<Chain, Error> {
        self.recover_cancellable(slots, Some(canceller))
    }

    fn recover_cancellable(
        &self,
        slots: &[ChainSlot],
        canceller: Option<&crate::ChainCanceller>,
    ) -> Result<Chain, Error> {
        let mut chain = start(
            &self.helper_path,
            slots,
            &self.identity,
            self.timeouts,
            self.mode,
            &self.environment,
            canceller,
        )?;
        chain.turn_mpe(self.mpe)?;
        self.restore_slot_contexts(&mut chain)?;
        if self.track.is_some() {
            chain.set_track_info(self.track.clone())?;
        }
        if let Some(quality) = self.render_quality {
            chain.set_render_quality(quality)?;
        }
        if let Some(config) = &self.config {
            chain.prepare_audio(config)?;
        }
        Ok(chain)
    }

    /// Loaded plugin metadata in zero-based chain slot order.
    pub fn plugins(&self) -> &[PluginInfo] {
        &self.infos
    }

    /// The references this chain loaded its plugins from, in slot order: for example to recover
    /// it in the plugins' initial states, with `ChainSlot::from` for each.
    pub fn references(&self) -> &[PluginRef] {
        &self.plugins
    }

    /// Observes this helper's exit without issuing IPC requests, including while the chain is
    /// idle. The handle stays attached to this helper after recovery or Chain drop.
    pub fn helper_monitor(&self) -> crate::HelperMonitor {
        self.helper.monitor()
    }

    /// Ends a call this chain is blocked in from another thread, such as a plugin that does not
    /// return from restoring state, loading a preset, opening its editor, preparing again or
    /// processing, by terminating this helper. The chain and this canceller exist only once
    /// [`Chain::spawn`] or recovery is done: to end those, give them a canceller made before (see
    /// [`SpawnOptions::canceller`] and [`Chain::recover_with_canceller`]). The handle stays
    /// attached to this helper after recovery or Chain drop.
    pub fn canceller(&self) -> crate::ChainCanceller {
        self.helper.canceller()
    }

    /// Drains bounded plugin and helper diagnostics. Poll from application/control code.
    /// Unread child-local logs are lost when the helper exits.
    ///
    /// # Errors
    ///
    /// Fails with a [helper failure](crate::Chain#helper-failures).
    pub fn take_diagnostics(&mut self) -> Result<plughost_core::DiagnosticBatch, Error> {
        match self.request(Request::Diagnostics, self.timeouts.control)? {
            Response::Diagnostics(batch) => Ok(batch),
            _ => Err(self.protocol_error()),
        }
    }

    /// Queries the loaded plugin without opening its editor or saving state. Results are a
    /// fresh snapshot, separate from scan/cache metadata. Re-query after configuration changes.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn capabilities(&mut self, slot: usize) -> Result<CapabilityReport, Error> {
        match self.request(Request::Capabilities { slot }, self.timeouts.control)? {
            Response::Capabilities(report) => Ok(report),
            _ => Err(self.protocol_error()),
        }
    }

    /// Drains coalesced timing notifications. This is a pull channel independent of diagnostics;
    /// an idle consumer cannot backpressure processing or shutdown. A recovered chain has its own
    /// stream.
    ///
    /// # Errors
    ///
    /// Fails with a [helper failure](crate::Chain#helper-failures).
    pub fn take_changes(&mut self) -> Result<plughost_core::ChangeBatch, Error> {
        match self.request(Request::Changes, self.timeouts.control)? {
            Response::Changes(batch) => Ok(batch),
            _ => Err(self.protocol_error()),
        }
    }

    /// Explicitly reactivates the saved configuration once. A repeated plugin restart request
    /// remains visible and never causes an automatic retry loop, but for a CLAP plugin that asks
    /// as it activates, which is activated again up to ten times. DSP history may be discarded.
    /// [`Chain::reprepare_slot`] prepares one slot again, also while the realtime endpoint runs.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::NotPrepared`] when the chain was never prepared, and as
    /// [`Chain::prepare_audio`].
    pub fn reprepare(&mut self) -> Result<(), Error> {
        let config = self.config.clone().ok_or(Error::NotPrepared)?;
        self.prepare_audio(&config).map(|_| ())
    }

    /// Latest reported latency of the whole chain in samples, cached between helper responses.
    pub fn latency(&self) -> u32 {
        self.latency
    }

    /// Latest reported tail of the whole chain, cached between helper responses.
    pub fn tail(&self) -> Tail {
        self.tail
    }

    /// Each parameter of the plugin in `slot`, with its current normalized value, clamped to
    /// `0..=1`, or `None` when the plugin does not give one, or gives one or a range that is not
    /// finite.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn parameters(&mut self, slot: usize) -> Result<Vec<(ParameterInfo, Option<f64>)>, Error> {
        match self.request(Request::Parameters { slot }, self.timeouts.control)? {
            Response::Parameters(parameters) => Ok(parameters),
            _ => Err(self.protocol_error()),
        }
    }

    /// One parameter's current normalized value, as [`Chain::parameters`] gives it, without
    /// reading the others: `None` when the plugin does not give one, or gives one or a range that
    /// is not finite.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or a parameter its plugin
    /// does not have, [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn parameter_value(&mut self, slot: usize, id: u64) -> Result<Option<f64>, Error> {
        match self.request(Request::ParameterValue { slot, id }, self.timeouts.control)? {
            Response::CurrentParameterValue(value) => Ok(value),
            _ => Err(self.protocol_error()),
        }
    }

    /// The parameter the plugin in `slot` names for `function`, by its ID, or `None` when it
    /// names none. Only VST3 plugins name parameters so, with `IParameterFunctionName` in their
    /// root unit; others answer `None`.
    ///
    /// ```no_run
    /// # fn run(chain: &mut plughost::Chain) -> Result<(), plughost::Error> {
    /// use plughost::ParameterFunction;
    ///
    /// if let Some(id) = chain.parameter_for_function(0, ParameterFunction::LowLatencyMode)? {
    ///     chain.set_parameter(0, id, 1.0)?;
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have, [`Error::Operation`] when
    /// the plugin or the helper cannot do it, and a [helper failure](crate::Chain#helper-failures).
    pub fn parameter_for_function(
        &mut self,
        slot: usize,
        function: plughost_core::ParameterFunction,
    ) -> Result<Option<u64>, Error> {
        match self.request(
            Request::ParameterForFunction { slot, function },
            self.timeouts.control,
        )? {
            Response::ParameterForFunction(id) => Ok(id),
            _ => Err(self.protocol_error()),
        }
    }

    /// The parameter of the slot's plugin that takes the place of parameter `old` of
    /// `old_class`, a class it replaces as [`PluginInfo::replaces`] lists, by its ID, or `None` when the plugin names none. An application that loads a
    /// session of the replaced class moves its automation and values to it. Only VST3 plugins
    /// name one, with `IRemapParamID`, whose IDs a VST2 plugin's parameter indices are; other
    /// plugins answer `None`.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have, [`Error::Operation`] when
    /// the plugin or the helper cannot do it, and a [helper failure](crate::Chain#helper-failures).
    pub fn compatible_parameter(
        &mut self,
        slot: usize,
        old_class: &plughost_core::PluginId,
        old: u64,
    ) -> Result<Option<u64>, Error> {
        let request = Request::CompatibleParameter {
            slot,
            old_class: old_class.clone(),
            old,
        };
        match self.request(request, self.timeouts.control)? {
            Response::CompatibleParameter(id) => Ok(id),
            _ => Err(self.protocol_error()),
        }
    }

    /// The remote controls pages of the plugin in `slot`, in its order: the parameters it maps to
    /// eight controls a page, for a hardware controller or quick controls. Only CLAP plugins give
    /// pages, with `remote-controls`; others give none, and a plugin gives at most
    /// [`MAX_REMOTE_CONTROL_PAGES`](crate::MAX_REMOTE_CONTROL_PAGES). A plugin that changes its
    /// pages records
    /// [`ParameterEvent::RemoteControlsChanged`](crate::ParameterEvent::RemoteControlsChanged),
    /// which [`Chain::take_parameter_events`] returns; read the pages again then.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have, [`Error::Operation`] when
    /// the plugin or the helper cannot do it, and a [helper failure](crate::Chain#helper-failures).
    pub fn remote_control_pages(
        &mut self,
        slot: usize,
    ) -> Result<Vec<plughost_core::RemoteControlPage>, Error> {
        match self.request(Request::RemoteControlPages { slot }, self.timeouts.control)? {
            Response::RemoteControlPages(pages) => Ok(pages),
            _ => Err(self.protocol_error()),
        }
    }

    /// Reads current native range, default availability and group identity without editing.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn parameter_details(
        &mut self,
        slot: usize,
        id: u64,
    ) -> Result<plughost_core::ParameterDetails, Error> {
        use plughost_core::internal::{AU_MAX_RECORDS, validate_normalized};

        match self.request(
            Request::ParameterDetails { slot, id },
            self.timeouts.control,
        )? {
            Response::ParameterDetails(details)
                if details.info.id == id
                    && details.dependents.len() <= AU_MAX_RECORDS
                    && details
                        .overview_index
                        .is_none_or(|index| (index as usize) < AU_MAX_RECORDS)
                    && details
                        .info
                        .default_value
                        .is_none_or(|value| validate_normalized(value).is_ok())
                    && details.plain_at_zero.is_finite()
                    && details.plain_at_one.is_finite()
                    && details.value.is_none_or(f64::is_finite) =>
            {
                Ok(details)
            }
            _ => Err(self.protocol_error()),
        }
    }

    /// Native discrete labels/values in pages of up to 256, without changing the parameter.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or a page that is empty,
    /// longer than 256 entries or starts past `u32::MAX + 1`, [`Error::Operation`] when the plugin
    /// or the helper cannot do it, and a [helper failure](crate::Chain#helper-failures).
    pub fn parameter_choices(
        &mut self,
        slot: usize,
        id: u64,
        start: u64,
        count: u32,
    ) -> Result<plughost_core::ParameterChoicePage, Error> {
        validate_choice_page(start, count).map_err(|error| Error::Input {
            slot: Some(slot),
            error,
        })?;
        match self.request(
            Request::ParameterChoices {
                slot,
                id,
                start,
                count,
            },
            self.timeouts.control,
        )? {
            Response::ParameterChoices(page) => Ok(page),
            _ => Err(self.protocol_error()),
        }
    }

    /// Changes a parameter the way an edit in the plugin's editor does.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn set_parameter(&mut self, slot: usize, id: u64, value: f64) -> Result<(), Error> {
        self.request_edit(Request::SetParameter { slot, id, value })
    }

    /// Uses the native formatter without changing the parameter.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn parameter_text(&mut self, slot: usize, id: u64, value: f64) -> Result<String, Error> {
        match self.request(
            Request::ParameterText { slot, id, value },
            self.timeouts.control,
        )? {
            Response::ParameterText(text) => Ok(text),
            _ => Err(self.protocol_error()),
        }
    }

    /// Parses and edits in one helper operation; rejected text does not queue an edit.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or text that is too long,
    /// holds a NUL or the plugin does not parse, [`Error::Operation`] when the plugin or the helper
    /// cannot do it, and a [helper failure](crate::Chain#helper-failures).
    pub fn set_parameter_text(&mut self, slot: usize, id: u64, text: &str) -> Result<(), Error> {
        validate_parameter_text(text).map_err(|error| Error::Input {
            slot: Some(slot),
            error,
        })?;
        self.request_edit(Request::SetParameterText {
            slot,
            id,
            text: text.to_owned(),
        })
    }

    /// Parses native display text into a normalized value without editing the parameter.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or text that is too long,
    /// holds a NUL or the plugin does not parse, [`Error::Operation`] when the plugin or the helper
    /// cannot do it, and a [helper failure](crate::Chain#helper-failures).
    pub fn parameter_from_text(&mut self, slot: usize, id: u64, text: &str) -> Result<f64, Error> {
        validate_parameter_text(text).map_err(|error| Error::Input {
            slot: Some(slot),
            error,
        })?;
        match self.request(
            Request::ParameterFromText {
                slot,
                id,
                text: text.to_owned(),
            },
            self.timeouts.control,
        )? {
            Response::ParameterValue(value) => Ok(value),
            _ => Err(self.protocol_error()),
        }
    }

    /// Converts a normalized value to the plugin's native parameter units.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn parameter_to_plain(&mut self, slot: usize, id: u64, value: f64) -> Result<f64, Error> {
        match self.request(
            Request::ParameterToPlain { slot, id, value },
            self.timeouts.control,
        )? {
            Response::ParameterValue(value) => Ok(value),
            _ => Err(self.protocol_error()),
        }
    }

    /// Converts native parameter units to a normalized value without editing it.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn parameter_to_normalized(
        &mut self,
        slot: usize,
        id: u64,
        plain: f64,
    ) -> Result<f64, Error> {
        match self.request(
            Request::ParameterToNormalized { slot, id, plain },
            self.timeouts.control,
        )? {
            Response::ParameterValue(value) => Ok(value),
            _ => Err(self.protocol_error()),
        }
    }

    /// Clears every plugin's internal state (tails, delay lines), keeping its settings. Refused
    /// while the realtime endpoint runs; [`Chain::resync_realtime`] resets the plugins under it.
    /// A reset that fails at one slot, after earlier slots were reset, leaves the chain to be
    /// prepared again.
    ///
    /// The reset ends the notes and pedals each slot sent on and did not release: the next
    /// processed block starts, at offset 0, with a note off for each time a key was pressed and
    /// a controller 64 or 66 of value 0 for each sustain or sostenuto pedal held, which go to the
    /// next slot, ahead of its other events, and to the event outputs as the slot's own events.
    /// The note offs carry no note ID: a MIDI note off for a note started as MIDI, and a note
    /// off event otherwise. Blocks that fail before one completes send them again. A slot that
    /// passes on the releases it receives sends a note's release twice: its own, and the one it
    /// passes on.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::RealtimeRunning`] while the realtime endpoint runs, [`Error::Operation`]
    /// when a plugin's reset fails, and a [helper failure](crate::Chain#helper-failures).
    pub fn reset(&mut self) -> Result<(), Error> {
        self.refuse_while_realtime()?;
        self.request_refreshed(Request::Reset)
    }

    /// Turns MPE on or off for the blocks after it, as [`crate::Process::set_mpe`] does, for blocks of
    /// either precision. [`Chain::recover`] keeps it.
    ///
    /// # Errors
    ///
    /// Fails with a [helper failure](crate::Chain#helper-failures).
    pub fn set_mpe(&mut self, enabled: bool) -> Result<(), Error> {
        self.turn_mpe(enabled)
    }

    /// Tells the chain's plugins the track they play on, or with `None` that they play on none
    /// it tells: a CLAP plugin through `track-info`, which gives it the track's kind too, a VST3
    /// plugin through `IInfoListener`, and an Audio Unit the track's name alone, as its context
    /// name. Plugins without the interface are told nothing. Plugins that replace a slot's,
    /// those of [`Chain::insert_slot`] and those [`Chain::recover`] loads are told the track too;
    /// a chain never told one tells its plugins nothing.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a name [`TrackInfo::validate`] refuses, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn set_track_info(&mut self, track: Option<TrackInfo>) -> Result<(), Error> {
        if let Some(track) = &track {
            track
                .validate()
                .map_err(|error| Error::Input { slot: None, error })?;
        }
        self.request_done(
            Request::SetTrackInfo {
                track: track.clone(),
            },
            self.timeouts.control,
        )?;
        self.track = track;
        Ok(())
    }

    /// Gives the chain's Audio Units `quality`, from 0 to
    /// [`MAX_RENDER_QUALITY`](crate::MAX_RENDER_QUALITY), as their render quality, which a unit
    /// may trade against CPU, as `kAudioUnitProperty_RenderQuality`. The units get it at once,
    /// prepared or not, also while the realtime endpoint runs. Units loaded later get it as they
    /// load: those that replace a slot's, those [`Chain::insert_slot`] adds, and those of a chain
    /// [`Chain::recover`] or [`Chain::recover_realtime`] starts. A chain never given one leaves
    /// each unit its own default; VST3 and CLAP plugins have no render quality and are given
    /// nothing.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `quality` over
    /// [`MAX_RENDER_QUALITY`](crate::MAX_RENDER_QUALITY), and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn set_render_quality(&mut self, quality: u8) -> Result<(), Error> {
        if quality > plughost_core::MAX_RENDER_QUALITY {
            return Err(Error::Input {
                slot: None,
                error: plughost_core::InputError::RenderQuality,
            });
        }
        self.request_done(Request::SetRenderQuality { quality }, self.timeouts.control)?;
        self.render_quality = Some(quality);
        Ok(())
    }

    /// Turns MPE on or off in the helper, unless it already is.
    pub(crate) fn turn_mpe(&mut self, enabled: bool) -> Result<(), Error> {
        if self.mpe != enabled {
            self.request_done(Request::SetMpe { enabled }, self.timeouts.control)?;
            self.mpe = enabled;
        }
        Ok(())
    }

    /// Opens the editor of the plugin in `slot` in a window of the helper, or shows it again when
    /// it is open, in front: the helper becomes the active application and the editor gets
    /// keyboard focus. The chain keeps processing while it is open, and edits in it reach the
    /// processor.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have, [`Error::Operation`] when
    /// the plugin has no editor or it cannot open, as without a display, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn open_editor(&mut self, slot: usize) -> Result<(), Error> {
        self.request_done(
            Request::OpenEditor {
                slot,
                activate: true,
            },
            self.timeouts.load,
        )
    }

    /// Opens the editor as [`Chain::open_editor`] does, in front of other windows, but leaves the
    /// active application active and its keyboard focus where it is: for an editor no one uses
    /// yet, as in tests, checks and measurements. A click in the window activates the helper, as
    /// the plugin's own request to open or show its editor does; the helper returns the
    /// activation once its last window closes.
    ///
    /// # Errors
    ///
    /// As [`Chain::open_editor`].
    pub fn open_editor_without_focus(&mut self, slot: usize) -> Result<(), Error> {
        self.request_done(
            Request::OpenEditor {
                slot,
                activate: false,
            },
            self.timeouts.load,
        )
    }

    /// Closes the helper-owned editor window for this slot, if open.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn close_editor(&mut self, slot: usize) -> Result<(), Error> {
        self.request_done(Request::CloseEditor { slot }, self.timeouts.control)
    }

    /// Keeps the helper's windows, its editors and the windows their plugins open, in front of
    /// other applications' windows from now on (macOS only). An editor that draws only while its
    /// window can be seen, as one presenting through a Metal layer does, stops while other windows
    /// cover it completely; kept in front, an editor watched or measured while another
    /// application is in front draws on. Menus and modal dialogs keep their own levels. A remote
    /// chain, whose helper places its windows itself, fails as unsupported.
    #[cfg(target_os = "macos")]
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Operation`] for a remote chain, which does not support it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn keep_editors_in_front(&mut self) -> Result<(), Error> {
        self.request_done(Request::KeepEditorsInFront, self.timeouts.control)
    }

    /// The native ID of the window the editor of `slot` is open in: its `CGWindowID` on macOS,
    /// which `plughost_capture::Capture::start_window` captures, its `HWND` on Windows and its X11
    /// window on Linux.
    /// `None` when the editor is not open, or when the plugin draws in a window of its own, which
    /// plughost does not know.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn editor_window(&mut self, slot: usize) -> Result<Option<u64>, Error> {
        match self.request(Request::EditorWindow { slot }, self.timeouts.control)? {
            Response::EditorWindow(window) => Ok(window),
            _ => Err(self.protocol_error()),
        }
    }

    /// The size the open editor of `slot` reports when asked now (VST3 `IPlugView::getSize`,
    /// CLAP `gui.get_size`, an Audio Unit view's frame), in points on macOS and physical pixels on
    /// Windows and Linux. After [`Chain::resize_editor`] it should be the size the editor took. `None` when
    /// the editor is not open.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn editor_size(&mut self, slot: usize) -> Result<Option<(u32, u32)>, Error> {
        match self.request(Request::EditorSize { slot }, self.timeouts.control)? {
            Response::EditorSize(size) => Ok(size),
            _ => Err(self.protocol_error()),
        }
    }

    /// Asks the open editor of `slot` to take `width` by `height`, as a user dragging its window
    /// there would: the editor may adjust the size first (VST3 `checkSizeConstraint`, CLAP
    /// `gui.adjust_size`), and its window takes the size the editor took, which this returns. On
    /// macOS a size larger than the window's screen shows is cut to it first. A
    /// window the system keeps to another size, within the screen or no smaller than its
    /// smallest window, offers the editor that size in turn, and this returns the size the
    /// editor took then. `None` when the editor keeps its own size: it is not open, hidden, draws
    /// in a window of its own, takes no host sizes, or refused this one. A size of zero or over `i32::MAX` in a
    /// dimension fails as [`InputError::EditorSize`](crate::InputError::EditorSize).
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or a size of zero or over
    /// `i32::MAX`, [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn resize_editor(
        &mut self,
        slot: usize,
        width: u32,
        height: u32,
    ) -> Result<Option<(u32, u32)>, Error> {
        let fits = |length: u32| length > 0 && i32::try_from(length).is_ok();
        if !(fits(width) && fits(height)) {
            return Err(Error::Input {
                slot: Some(slot),
                error: plughost_core::InputError::EditorSize,
            });
        }
        let request = Request::ResizeEditor {
            slot,
            width,
            height,
        };
        match self.request(request, self.timeouts.control)? {
            Response::EditorSize(size) => Ok(size),
            _ => Err(self.protocol_error()),
        }
    }

    /// Whether the editor of `slot` is open; the user may have closed its window.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn editor_open(&mut self, slot: usize) -> Result<bool, Error> {
        match self.request(Request::EditorOpen { slot }, self.timeouts.control)? {
            Response::EditorOpen(open) => Ok(open),
            _ => Err(self.protocol_error()),
        }
    }

    /// Sets where a remote chain shows its remote editors and moves those open there. The region
    /// must have a finite position and a positive size within an existing display, or it fails
    /// as [`InputError::RemoteRegion`](crate::InputError::RemoteRegion) and nothing changes.
    /// Moving editors to another display changes their scale, which plugins redraw for; closing
    /// and opening them again there avoids that.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a region that is not on a display, [`Error::Operation`] for
    /// a chain that is not remote, and a [helper failure](crate::Chain#helper-failures).
    pub fn set_remote_region(&mut self, region: remote::Region) -> Result<(), Error> {
        self.request_done(Request::SetRemoteRegion { region }, self.timeouts.control)
    }

    /// Opens the editor of the plugin in `slot` for someone not in front of the machine, in a
    /// borderless window [`remote::EDITOR_INSET`] points in from the top-left corner of the
    /// region [`Chain::set_remote_region`] set, which the application reads and shows them. The
    /// editor is shown and the remote editor shown before is hidden, not closed, so it keeps its
    /// state; an editor already open is shown again. Returns the editor and its size.
    ///
    /// Needs a remote chain ([`SpawnOptions::remote`]) and a region, without which it fails as
    /// [`InputError::RemoteRegion`](crate::InputError::RemoteRegion). An Audio Unit v3 editor,
    /// which runs in its extension's process, and an editor that draws only in its own window
    /// fail as unsupported. Close it with [`Chain::close_editor`].
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or without a region,
    /// [`Error::Operation`] for a chain that is not remote or an editor that cannot open in one,
    /// and a [helper failure](crate::Chain#helper-failures).
    pub fn open_remote_editor(&mut self, slot: usize) -> Result<remote::Opened, Error> {
        match self.request(Request::OpenRemoteEditor { slot }, self.timeouts.load)? {
            Response::RemoteEditorOpened(opened) => Ok(opened),
            _ => Err(self.protocol_error()),
        }
    }

    /// Shows the open remote editor of `slot` and hides the one shown before.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Input`] for a `slot` the chain does not have or input it rejects,
    /// [`Error::Operation`] when the plugin or the helper cannot do it, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn show_remote_editor(&mut self, slot: usize) -> Result<(), Error> {
        self.request_done(Request::ShowRemoteEditor { slot }, self.timeouts.control)
    }

    /// Starts a remote session (macOS only): the channel on which the helper tells what happens
    /// to its remote editors as it happens, beginning with the current state. A later session
    /// ends this one. Needs a remote chain ([`SpawnOptions::remote`]).
    #[cfg(target_os = "macos")]
    ///
    /// # Errors
    ///
    /// Fails with [`Error::RemoteChannel`] when the session's channel cannot be made,
    /// [`Error::Operation`] for a chain that is not remote, and a
    /// [helper failure](crate::Chain#helper-failures).
    pub fn remote_session(&mut self) -> Result<remote::Session, Error> {
        let (commands_read, commands_write) = remote::pipe().map_err(Error::RemoteChannel)?;
        let (notices_read, notices_write) = remote::pipe().map_err(Error::RemoteChannel)?;
        let commands = self.helper.send_channel(&commands_read)?;
        let notices = self.helper.send_channel(&notices_write)?;
        drop((commands_read, notices_write));
        let menu_timeout_ms = u64::try_from(self.timeouts.menu.as_millis()).unwrap_or(u64::MAX);
        self.request_done(
            Request::RemoteSession {
                commands,
                notices,
                menu_timeout_ms,
            },
            self.timeouts.control,
        )?;
        Ok(remote::Session::new(notices_read, commands_write))
    }

    fn request(&mut self, request: Request<'_>, timeout: Duration) -> Result<Response, Error> {
        let result = self.helper.request(request, timeout);
        if matches!(
            result,
            Err(Error::Protocol
                | Error::Crashed { .. }
                | Error::TimedOut { .. }
                | Error::Cancelled { .. })
        ) {
            self.shared = None;
        }
        result
    }

    fn request_done(&mut self, request: Request<'_>, timeout: Duration) -> Result<(), Error> {
        match self.request(request, timeout)? {
            Response::Done => Ok(()),
            _ => Err(self.protocol_error()),
        }
    }

    /// Reads the chain's latency and tail from the helper, and whether a plugin announced a
    /// latency that is not applied yet.
    fn read_timing(&mut self) -> Result<bool, Error> {
        if !self.is_prepared() {
            return Ok(false);
        }
        self.request_timing(Request::Timing)
    }

    /// Sends a parameter edit, after which the helper reads the timing again, except under a
    /// running realtime endpoint, whose timing changes arrive through [`Chain::take_changes`].
    fn request_edit(&mut self, request: Request<'_>) -> Result<(), Error> {
        if self.realtime_running() {
            return self.request_done(request, self.timeouts.control);
        }
        self.request_refreshed(request)
    }

    /// Sends a change after which the helper reads the timing again. A change that took effect
    /// while a slot's timing could not be read is answered without the timing, keeping the
    /// cached one; the helper's diagnostics name the slot.
    fn request_refreshed(&mut self, request: Request<'_>) -> Result<(), Error> {
        match self.request(request, self.timeouts.control)? {
            Response::Timing { latency, tail, .. } => {
                self.latency = latency;
                self.tail = tail;
                Ok(())
            }
            Response::Done => Ok(()),
            _ => Err(self.protocol_error()),
        }
    }

    fn request_timing(&mut self, request: Request<'_>) -> Result<bool, Error> {
        match self.request(request, self.timeouts.control)? {
            Response::Timing {
                latency,
                tail,
                latency_changed,
            } => {
                self.latency = latency;
                self.tail = tail;
                Ok(latency_changed)
            }
            _ => Err(self.protocol_error()),
        }
    }

    fn is_prepared(&self) -> bool {
        self.shared.is_some()
    }
}

/// Starts a helper and loads the slots' plugins, restoring each state as its plugin loads and
/// then setting the bypass and the host bypass.
fn start(
    helper: &Path,
    slots: &[ChainSlot],
    host: &HostIdentity,
    timeouts: Timeouts,
    mode: Mode,
    environment: &[(OsString, OsString)],
    canceller: Option<&crate::ChainCanceller>,
) -> Result<Chain, Error> {
    if matches!(mode, Mode::Remote) && !cfg!(target_os = "macos") {
        return Err(Error::Operation {
            slot: None,
            failure: plughost_core::Failure::new(
                plughost_core::FailureKind::Unsupported,
                "remote mode is available on macOS only",
            ),
        });
    }
    if slots.is_empty() {
        return Err(Error::Input {
            slot: None,
            error: plughost_core::InputError::EmptyChain,
        });
    }
    for (slot, spec) in slots.iter().enumerate() {
        validate_slot(slot, spec)?;
    }
    let plugins: Vec<PluginRef> = slots.iter().map(|spec| spec.plugin.clone()).collect();
    let plugins = plugins.as_slice();
    let mut process = match canceller {
        Some(canceller) => {
            let process =
                Helper::spawn_controlled(helper, mode, environment, &|| canceller.is_cancelled())?
                    .ok_or(Error::Cancelled { slot: None })?;
            process.cancel_with(canceller);
            process
        }
        None => Helper::spawn(helper, mode, environment)?,
    };
    let infos = match process.load(host, plugins, timeouts.load)? {
        Response::Loaded(infos) if infos.len() == plugins.len() => infos,
        _ => return Err(Error::Protocol),
    };
    for (slot, spec) in slots.iter().enumerate() {
        if let Some(state) = &spec.state {
            let request = Request::LoadState {
                slot,
                state: std::borrow::Cow::Borrowed(state),
            };
            expect_done(process.request(request, timeouts.load)?)?;
        }
    }
    let mut chain = Chain {
        identity: host.clone(),
        helper_path: helper.to_path_buf(),
        helper: ChainHelper {
            helper: Some(process),
            replaced: false,
        },
        mode,
        environment: environment.to_vec(),
        plugins: plugins.to_vec(),
        slot_contexts: vec![Default::default(); plugins.len()],
        infos,
        timeouts,
        config: None,
        shared: None,
        generation: 0,
        latency: 0,
        tail: Tail::Samples(0),
        realtime: None,
        mpe: false,
        track: None,
        render_quality: None,
    };
    for (slot, spec) in slots.iter().enumerate() {
        if let Some(enabled) = spec.bypass {
            chain.set_bypass(slot, enabled)?;
        }
        if spec.host_bypass {
            chain.set_host_bypass(slot, true)?;
        }
    }
    Ok(chain)
}

/// Refuses a slot whose bundle path the helper cannot be given or whose state is malformed.
fn validate_slot(slot: usize, spec: &ChainSlot) -> Result<(), Error> {
    if spec
        .plugin
        .bundle()
        .is_some_and(|path| path.to_str().is_none())
    {
        return Err(Error::Input {
            slot: Some(slot),
            error: plughost_core::InputError::PathEncoding,
        });
    }
    if let Some(state) = &spec.state {
        state.validate().map_err(|error| Error::Input {
            slot: Some(slot),
            error,
        })?;
    }
    Ok(())
}

fn expect_done(response: Response) -> Result<(), Error> {
    match response {
        Response::Done => Ok(()),
        _ => Err(Error::Protocol),
    }
}
