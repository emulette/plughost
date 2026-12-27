//! Playing a chain through an audio device, for `plughost run` and the MCP server alike: a
//! [`Session`] is a chain with what looks after it while it plays. A helper that crashes or hangs
//! is replaced by a new one from the last snapshot, and the plugins' bundles, built again, take the
//! place of the ones that play without a gap, all while the device plays on.

mod build;
mod callback;
mod heard;
mod held;
mod histogram;
mod measure;
mod midi;
mod player;
mod source;
mod tape;

use std::collections::{HashMap, hash_map::Entry};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use plughost::{
    Chain, ChainLayout, ChainSlot, ChainSnapshot, FailureKind, PluginFormat, PluginRef,
    SpawnOptions, StatePurpose,
};
use serde::Serialize;

pub(crate) use build::Copies;
use build::{Print, Watch};
pub(crate) use heard::Heard;
pub(crate) use measure::Measurements;
pub(crate) use midi::{Midi, Ports};
pub(crate) use player::{History, MAX_QUANTUM, Opener, Player, Settings};
pub(crate) use source::Choice;
pub(crate) use tape::SECONDS;

use crate::devices::SYSTEM_SOUND;
use crate::errors::{CHAIN, MICROPHONE_DENIED};
use crate::json::Class;
use crate::target::{Dialogs, Discovery, Target, discover};
use crate::{ToolError, describe, open};

/// Seconds between snapshots of a chain that is well.
const SNAPSHOT_EVERY: u32 = 3;
/// How long the helper may go without completing a quantum before the processing counts as hung:
/// many quanta, and long enough not to mistake a slow moment for a hang.
const HANG_AFTER: Duration = Duration::from_millis(500);
/// How long the helper is given, once the endpoint asks to be resynchronized, to finish the quanta
/// submitted before: a tenth of [`HANG_AFTER`], the stall a helper that counts as well stays under.
const DRAIN: Duration = Duration::from_millis(50);
/// How long a session that ends waits for a build that is being opened: longer than most take.
const BUILDING: Duration = Duration::from_secs(2);
/// Checks, a second apart, at which an input gave nothing but zeros before people are told: a
/// microphone, however quiet the room, gives some noise.
const SILENT_CHECKS: u32 = 3;

/// What wakes the control loop before its next check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wake {
    /// A line on the standard input that ends the run.
    End,
    /// A line on the standard input that asks for a reload.
    Reload,
    /// The endpoint plays its fallback until it is resynchronized.
    Resync,
    /// The build that was to be opened is, or is not.
    Built,
}

/// Waits until `until` for what wakes the control loop sooner, and answers `None` at `until`.
///
/// # Errors
///
/// The player that wakes it is gone.
pub(crate) fn wait(wakes: &Receiver<Wake>, until: Instant) -> Result<Option<Wake>, ()> {
    match wakes.recv_timeout(until.saturating_duration_since(Instant::now())) {
        Ok(wake) => Ok(Some(wake)),
        Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(()),
    }
}

/// How a reload ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub(crate) enum SwapResult {
    /// The new build took the place of the old one.
    Swapped,
    /// The new build could not open in the current layout or was superseded before the switch.
    NotOpened,
    /// The current state could not be saved or the new build would not take it.
    StateRefused,
    /// The new build's helper crashed or hung.
    Crashed,
    /// The new build opened, but no audio of its own came in time.
    NotPlayed,
}

impl SwapResult {
    /// The result of `error`, which is `otherwise` unless the helper crashed or hung.
    fn of(error: &plughost::Error, otherwise: SwapResult) -> SwapResult {
        match error.kind() {
            FailureKind::Crashed | FailureKind::TimedOut => SwapResult::Crashed,
            _ => otherwise,
        }
    }
}

/// Why a build did not take the place of the one that plays.
#[derive(Debug)]
pub(crate) struct Refused {
    result: SwapResult,
    reason: String,
}

impl Refused {
    fn new(result: SwapResult, reason: String) -> Refused {
        Refused { result, reason }
    }
}

/// A reload, as `--json` and the MCP server say it.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Reloaded {
    /// The build that now plays, counted from 1, the one opened first.
    pub(crate) generation: u32,
    /// How the reload ended; after any but `swapped`, the build before plays on.
    pub(crate) result: SwapResult,
    /// Why the build did not take over, as a text for people.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub(crate) reason: Option<String>,
    /// The frame, counted from the start of playing, from which the build plays alone; absent when
    /// nothing plays.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    pub(crate) from: Option<u64>,
}

impl Reloaded {
    /// The reload as a line for people.
    pub(crate) fn line(&self) -> String {
        match &self.reason {
            None => format!("reloaded: build {} plays", self.generation),
            Some(reason) => format!(
                "not reloaded, build {} plays on: {}: {reason}",
                self.generation,
                match self.result {
                    SwapResult::StateRefused => "the state could not be transferred",
                    SwapResult::Crashed => "the new build crashed or hung",
                    SwapResult::NotPlayed => "the new build did not play",
                    _ => "the new build was not taken",
                }
            ),
        }
    }
}

/// What a chain is told once it is opened, as the track it plays on.
pub(crate) type Dress = Arc<dyn Fn(&mut Chain) -> Result<(), plughost::Error> + Send + Sync>;

/// What opens the bundles of a session as they are now, apart from the session, which goes on.
pub(crate) struct Rebuild {
    /// The build whose state we took.
    generation: u32,
    helper: PathBuf,
    plugins: Vec<PluginRef>,
    slots: Vec<ChainSlot>,
    dress: Dress,
}

/// A build opened, or why not.
pub(crate) struct Built {
    generation: u32,
    /// The original paths of the bundles that were copied.
    plugins: Vec<PluginRef>,
    /// The slots it was opened with.
    slots: Vec<ChainSlot>,
    print: Print,
    made: Result<(Chain, Copies, Vec<Class>), Refused>,
}

impl Rebuild {
    /// Opens copies of the bundles in a new helper with the state the session had.
    pub(crate) fn open(self) -> Built {
        let before = Print::of(&self.plugins);
        let copies = Copies::new(&self.plugins);
        let print = copies.as_ref().map_or(before, |copies| copies.print);
        let made = match copies {
            Ok(copies) => self.spawn(&copies.plugins).and_then(|chain| {
                let classes = self.classes(&chain)?;
                Ok((chain, copies, classes))
            }),
            Err(error) => Err(Refused::new(
                SwapResult::NotOpened,
                format!("could not copy the bundle: {error}"),
            )),
        };
        Built {
            generation: self.generation,
            plugins: self.plugins,
            slots: self.slots,
            print,
            made,
        }
    }

    /// A loaded VST3 instance does not list the classes it replaces. Read them from the
    /// copied bundle as on first opening, once per bundle and off the control loop.
    fn classes(&self, chain: &Chain) -> Result<Vec<Class>, Refused> {
        let mut scans = HashMap::new();
        let mut classes = Vec::with_capacity(chain.plugins().len());
        let refused = |reason| Refused::new(SwapResult::NotOpened, reason);
        for (plugin, info) in chain.references().iter().zip(chain.plugins()) {
            let info = if plugin.id().format() == PluginFormat::Vst3
                && let Some(path) = plugin.bundle()
            {
                let scan = match scans.entry(path) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        let target = Target::Bundle(path.to_owned());
                        match discover(&self.helper, &target, None, None, Dialogs::Unattended)
                            .map_err(|error| refused(error.to_string()))?
                        {
                            Discovery::Found(found) => entry.insert(found),
                            Discovery::Failed(reason) => return Err(refused(reason)),
                        }
                    }
                };
                let (_, found) = scan
                    .iter()
                    .find(|(other, _)| other.id() == plugin.id())
                    .ok_or_else(|| refused(crate::errors::NO_CLASS.to_owned()))?;
                found
            } else {
                info
            };
            classes.push(Class::new(plugin, info));
        }
        Ok(classes)
    }

    fn spawn(&self, plugins: &[PluginRef]) -> Result<Chain, Refused> {
        let mut slots = self.slots.clone();
        for (slot, plugin) in slots.iter_mut().zip(plugins) {
            slot.plugin = plugin.clone();
        }
        let options = SpawnOptions::default();
        let refused = |result, error: &plughost::Error| {
            Refused::new(SwapResult::of(error, result), describe(error))
        };
        let mut chain = Chain::spawn(&self.helper, &slots, &options).map_err(|error| {
            // A build that opens without the state refused it.
            slots.iter_mut().for_each(|slot| slot.state = None);
            let opens = Chain::spawn(&self.helper, &slots, &options).is_ok();
            refused(
                if opens {
                    SwapResult::StateRefused
                } else {
                    SwapResult::NotOpened
                },
                &error,
            )
        })?;
        (self.dress)(&mut chain).map_err(|error| refused(SwapResult::NotOpened, &error))?;
        Ok(chain)
    }
}

/// A chain kept open, and what plays it when something does.
pub(crate) struct Session {
    pub(crate) player: Option<Player>,
    pub(crate) chain: Chain,
    pub(crate) classes: Vec<Class>,
    /// What a new helper takes over from.
    pub(crate) snapshot: ChainSnapshot,
    /// The layout of the chain's definition.
    pub(crate) layout: Option<ChainLayout>,
    /// The build that plays, counted from 1.
    pub(crate) generation: u32,
    pub(crate) reloads: Vec<Reloaded>,
    helper: PathBuf,
    /// The slots' plugins where they were opened from.
    plugins: Vec<PluginRef>,
    dress: Dress,
    watch: Option<Watch>,
    /// The build being opened.
    building: Option<Receiver<Built>>,
    /// The chains replaced, whose helpers end.
    retiring: Vec<JoinHandle<()>>,
    /// Checks so far, and those in a row at which the input gave only zeros.
    checks: u32,
    silent: u32,
    /// Dropped after the chain that has them open.
    copies: Option<Copies>,
}

impl Session {
    /// Keeps `chain`, whose slots are `plugins`, opened from their bundles or from `copies` of
    /// them.
    pub(crate) fn new(
        helper: PathBuf,
        // Before the chain, as in `Session::put`.
        copies: Option<Copies>,
        mut chain: Chain,
        classes: Vec<Class>,
        plugins: Vec<PluginRef>,
        dress: Dress,
    ) -> Result<Session, ToolError> {
        let snapshot = chain
            .snapshot()
            .map_err(|error| ToolError::new(CHAIN, &error))?;
        Ok(Session {
            player: None,
            chain,
            classes,
            snapshot,
            layout: None,
            generation: 1,
            reloads: Vec::new(),
            helper,
            plugins,
            dress,
            watch: None,
            building: None,
            retiring: Vec::new(),
            checks: 0,
            silent: 0,
            copies,
        })
    }

    /// Keeps what the chain now holds for a new helper to take over from.
    pub(crate) fn keep(&mut self) -> Result<(), ToolError> {
        self.snapshot = self
            .chain
            .snapshot()
            .map_err(|error| ToolError::new(CHAIN, &error))?;
        Ok(())
    }

    /// Plays the chain. Whoever gets the receiver looks after the session with
    /// [`Session::attend`], at each wake and once a second, until the player is gone.
    pub(crate) fn play(
        &mut self,
        settings: Settings,
        opener: Opener,
        ports: (Ports, Midi),
    ) -> Result<Receiver<Wake>, ToolError> {
        let (player, wakes) = Player::start(&mut self.chain, settings, opener, ports)?;
        self.player = Some(player);
        (self.checks, self.silent) = (0, 0);
        Ok(wakes)
    }

    /// Stops playing and gives what happened. The chain stays open, no longer prepared.
    pub(crate) fn stop(&mut self) -> Option<(History, Settings)> {
        let stopped = self.player.take()?.stop();
        // A helper that ended has nothing left to stop.
        let _ = self.chain.stop_realtime();
        Some(stopped)
    }

    /// Prepares the chain that plays no more as it is kept open.
    pub(crate) fn rest(&mut self) -> Result<(), ToolError> {
        let error = |error| ToolError::new(CHAIN, &error);
        self.chain.stop_realtime().map_err(error)?;
        open::prepare(&mut self.chain, open::RATE, self.layout.as_ref()).map_err(error)?;
        Ok(())
    }

    /// Whether the chain plays no more, for a device or a helper that failed.
    pub(crate) fn ended(&self) -> bool {
        self.player.as_ref().is_none_or(|player| {
            player.history.device_stopped.is_some() || player.history.recovery_failed.is_some()
        })
    }

    /// The last `seconds` that played, or as many as there are of the build that plays now.
    pub(crate) fn heard(&self, seconds: f64) -> Option<Heard> {
        let player = self.player.as_ref()?;
        Some(Heard::new(
            Arc::clone(&player.tape),
            seconds,
            player.began,
            self.generation,
        ))
    }

    /// Reloads the plugins on its own from now on when a build changes their bundles, or no more.
    pub(crate) fn watch(&mut self, watch: bool) {
        if !watch {
            self.watch = None;
        } else if self.watch.is_none() {
            let taken = (self.copies.as_ref())
                .map_or_else(|| Print::of(&self.plugins), |copies| copies.print);
            self.watch = Some(Watch::new(&self.plugins, taken));
        }
    }

    pub(crate) fn watches(&self) -> bool {
        self.watch.is_some()
    }

    /// Looks after the chain that plays, for `wake`, or for `None` once a second, and says in lines
    /// for people what it did.
    pub(crate) fn attend(&mut self, wake: Option<Wake>) -> Vec<String> {
        if wake == Some(Wake::Built) {
            // One that comes before its build is of a build that another one took the place of.
            return match self.building.as_ref().map(Receiver::try_recv) {
                Some(Ok(built)) => {
                    self.building = None;
                    vec![self.take(built).line()]
                }
                Some(Err(mpsc::TryRecvError::Disconnected)) => {
                    self.building = None;
                    Vec::new()
                }
                Some(Err(mpsc::TryRecvError::Empty)) | None => Vec::new(),
            };
        }
        if self.ended() {
            return Vec::new();
        }
        match wake {
            Some(Wake::Resync) => {
                // The endpoint plays its fallback until then, so this is not left to the check.
                if let Some(player) = &mut self.player {
                    player.resync(&mut self.chain);
                }
                Vec::new()
            }
            Some(Wake::Reload) => match self.reload_apart() {
                Ok(()) => Vec::new(),
                Err(error) => vec![format!("not reloaded: {error}")],
            },
            Some(Wake::End | Wake::Built) => Vec::new(),
            None => self.check(),
        }
    }

    fn check(&mut self) -> Vec<String> {
        let Some(player) = &mut self.player else {
            return Vec::new();
        };
        self.checks += 1;
        let mut lines = player.check_device(&mut self.chain);
        for line in player.ports.changes() {
            player.history.notes.push(line.clone());
            lines.push(line);
        }
        if player.history.device_stopped.is_some() {
            return lines;
        }
        if let Some(line) = silent_input(player, &mut self.silent) {
            player.history.notes.push(line.clone());
            lines.push(line);
        }
        let exit = self.chain.helper_monitor().exit_status();
        let Some(status) = self.chain.realtime_status() else {
            return lines;
        };
        let mut recover = exit.is_some() || status.stalled > HANG_AFTER;
        // A helper that hung or died since the check above fails the resynchronization.
        if player::asks_for_resync(status) && !recover {
            match self.chain.resync_realtime() {
                Ok(latency) => player.latency = latency,
                Err(_) => recover = true,
            }
        }
        if recover {
            lines.extend(self.recover());
            return lines;
        }
        if !status.resync && (status.restart_required || status.latency_changed) {
            lines.extend(self.prepare_again(status.restart_required));
        } else if self.checks.is_multiple_of(SNAPSHOT_EVERY)
            && !status.resync
            && status.stalled < HANG_AFTER / 10
        {
            // A helper that died since the check above fails the snapshot; the next check finds
            // its exit and recovers from the previous one.
            let _ = self.keep();
        }
        if self.building.is_none() && self.watch.as_mut().is_some_and(Watch::look) {
            lines.push("the bundle changed; opening the new build".to_owned());
            if let Err(error) = self.reload_apart() {
                lines.push(format!("not reloaded: {error}"));
            }
        }
        lines
    }

    /// Moves the endpoint to a new helper from the last snapshot; on a failure it stays with this
    /// chain, playing its fallback.
    pub(crate) fn recover(&mut self) -> Vec<String> {
        let mut lines = vec!["the helper stopped; recovering from the last snapshot".to_owned()];
        let Some(player) = &mut self.player else {
            return lines;
        };
        let mut notes = Vec::new();
        player.measure.replacing(&self.chain, &mut notes);
        player.history.notes.extend(notes.iter().cloned());
        lines.extend(notes);
        match self.chain.recover_realtime(&self.snapshot.slots) {
            Ok(recovered) => {
                self.chain = recovered;
                player.history.recoveries += 1;
            }
            Err(error) => {
                let failed = describe(&error);
                lines.push(format!(
                    "recovering the plugin in a new helper failed: {failed}"
                ));
                player.interrupt();
                player.history.recovery_failed = Some(failed);
            }
        }
        lines
    }

    /// Takes a plugin's new latency, or prepares again the plugins that asked for it.
    fn prepare_again(&mut self, restart: bool) -> Vec<String> {
        let prepared = (|| {
            if restart {
                let changes = self.chain.take_changes()?;
                let asks = |timing: &plughost::PluginTiming| timing.restart_required;
                let changed = changes
                    .changes
                    .iter()
                    .map(|change| (change.slot, change.timing));
                let known = (changes.snapshot.iter().enumerate())
                    .filter_map(|(slot, timing)| Some((slot, (*timing)?)));
                let mut slots: Vec<usize> = changed
                    .chain(known)
                    .filter(|(_, timing)| asks(timing))
                    .map(|(slot, _)| slot)
                    .collect();
                slots.sort_unstable();
                slots.dedup();
                match slots[..] {
                    [] => {}
                    [slot] => self.chain.reprepare_slot(slot)?,
                    // One slot alone is refused while another asks.
                    _ => return Ok(None),
                }
            }
            self.chain.resync_realtime().map(Some)
        })();
        let Some(player) = &mut self.player else {
            return Vec::new();
        };
        let before = player.latency;
        let prepared = match prepared {
            Ok(Some(latency)) => Ok(latency),
            Ok(None) => (player.prepare_again(&mut self.chain))
                .map(|()| player.latency)
                .map_err(|error| error.to_string()),
            Err(error) => Err(describe(&error)),
        };
        let line = match prepared {
            Ok(latency) if latency == before => return Vec::new(),
            Ok(latency) => {
                player.latency = latency;
                format!("the plugin's latency changed: the latency is now {latency} frames")
            }
            // The endpoint asks to be resynchronized, or its helper is gone: the next check sees.
            Err(error) => format!("preparing the plugin again failed: {error}"),
        };
        player.history.notes.push(line.clone());
        vec![line]
    }

    /// What opens the plugins' bundles again, with the state they have now.
    pub(crate) fn rebuild(&mut self) -> Result<Rebuild, ToolError> {
        // Recovery can use an older snapshot. A reload would silently roll back edits.
        if let Err(error) = self.keep() {
            self.report_reload(Err(Refused::new(
                SwapResult::StateRefused,
                error.to_string(),
            )));
            return Err(error);
        }
        Ok(Rebuild {
            generation: self.generation,
            helper: self.helper.clone(),
            plugins: self.plugins.clone(),
            slots: self.snapshot.slots.clone(),
            dress: Arc::clone(&self.dress),
        })
    }

    /// Opens the new build on a thread of its own, which wakes the control loop once it did.
    fn reload_apart(&mut self) -> Result<(), ToolError> {
        let Some(wake) = self.player.as_ref().map(Player::waker) else {
            return Ok(());
        };
        if self.building.is_some() {
            return Err(ToolError::message("a build is being opened".to_owned()));
        }
        let rebuild = self.rebuild()?;
        let (built, building) = mpsc::sync_channel(1);
        self.building = Some(building);
        std::thread::spawn(move || {
            let _ = built.send(rebuild.open());
            let _ = wake.send(Wake::Built);
        });
        Ok(())
    }

    /// Puts `built` in the place of the chain, without a gap where that plays.
    pub(crate) fn take(&mut self, built: Built) -> Reloaded {
        // Manual and watched reloads can overlap. Neither a late result nor a bundle
        // already superseded on disk may take over or move the watch back.
        if built.generation != self.generation
            || (built.made.is_ok() && built.print != Print::of(&built.plugins))
        {
            return self.report_reload(Err(Refused::new(
                SwapResult::NotOpened,
                "another build took its place".to_owned(),
            )));
        }
        if let Some(watch) = &mut self.watch {
            watch.take(built.print);
        }
        let taken = (built.made)
            .and_then(|(chain, copies, classes)| self.put(copies, chain, classes, &built.slots));
        self.report_reload(taken)
    }

    fn report_reload(&mut self, taken: Result<(), Refused>) -> Reloaded {
        let reloaded = Reloaded {
            generation: self.generation,
            result: taken
                .as_ref()
                .map_or_else(|refused| refused.result, |()| SwapResult::Swapped),
            from: (self.player.as_ref())
                .filter(|_| taken.is_ok() && !self.ended())
                .map(|player| player.began),
            reason: taken.err().map(|refused| refused.reason),
        };
        self.reloads.push(reloaded.clone());
        reloaded
    }

    fn put(
        &mut self,
        // Before the chain, as parameters drop from the last to the first: Windows removes no
        // bundle that a refused chain still has open.
        copies: Copies,
        mut new: Chain,
        classes: Vec<Class>,
        opened_with: &[ChainSlot],
    ) -> Result<(), Refused> {
        // Carry edits made while the other helper opened its build. A snapshot taken here
        // also gives recovery the latest state if the new build cannot save its own.
        self.keep()
            .map_err(|error| Refused::new(SwapResult::StateRefused, error.to_string()))?;
        let refused = |error: plughost::Error| {
            Refused::new(
                SwapResult::of(&error, SwapResult::StateRefused),
                describe(&error),
            )
        };
        for (slot, (now, then)) in self.snapshot.slots.iter().zip(opened_with).enumerate() {
            if let Some(state) = &now.state
                && now.state != then.state
            {
                new.restore_state(slot, state, StatePurpose::Project)
                    .map_err(refused)?;
            }
            if let Some(enabled) = now.bypass
                && now.bypass != then.bypass
                && new.bypass(slot).map_err(refused)?.enabled != Some(enabled)
            {
                new.set_bypass(slot, enabled).map_err(refused)?;
            }
            if now.host_bypass != then.host_bypass {
                new.set_host_bypass(slot, now.host_bypass)
                    .map_err(refused)?;
            }
        }
        let editors: Vec<usize> = (0..self.classes.len())
            .filter(|slot| self.chain.editor_open(*slot).unwrap_or(false))
            .collect();
        let ended = self.ended();
        match &mut self.player {
            Some(player) if !ended => player.fade(&mut self.chain, &mut new)?,
            stopped => {
                open::prepare(&mut new, open::RATE, self.layout.as_ref()).map_err(|error| {
                    Refused::new(
                        SwapResult::of(&error, SwapResult::NotOpened),
                        describe(&error),
                    )
                })?;
                if let Some(player) = stopped {
                    player.replaced(&self.chain);
                }
            }
        }
        self.generation += 1;
        self.classes = classes;
        for (slot, plugin) in self.snapshot.slots.iter_mut().zip(new.references()) {
            slot.plugin = plugin.clone();
        }
        let old = std::mem::replace(&mut self.chain, new);
        let old = (old, self.copies.replace(copies));
        // Its helper takes a while to end.
        self.retiring.retain(|retiring| !retiring.is_finished());
        self.retiring.push(std::thread::spawn(move || drop(old)));
        // The state of the new build; one that cannot give it keeps the old one's.
        let _ = self.keep();
        for slot in editors {
            if let Err(error) = self.chain.open_editor_without_focus(slot)
                && let Some(player) = &mut self.player
            {
                (player.history.notes).push(format!(
                    "the editor did not open again: {}",
                    describe(&error)
                ));
            }
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // The device calls the chain no more before the chain goes.
        self.player = None;
        // A build still being opened takes its copies with it, which a process that ends first
        // leaves behind.
        if let Some(building) = self.building.take() {
            let _ = building.recv_timeout(BUILDING);
        }
        for retiring in self.retiring.drain(..) {
            let _ = retiring.join();
        }
    }
}

/// Tells people once when the input gives nothing but zeros, as a system does that keeps the
/// microphone from a program.
fn silent_input(player: &Player, silent: &mut u32) -> Option<String> {
    let input = player.settings.recorded()?;
    if *silent > SILENT_CHECKS {
        return None;
    }
    let second = (player.tape).last(player.shape.sample_rate as u64, player.began);
    if second.input.iter().flatten().any(|sample| *sample != 0.0) {
        *silent = 0;
        return None;
    }
    *silent += 1;
    (*silent > SILENT_CHECKS).then(|| {
        use plughost_device::audio::{InputAccess, input_access};
        let why = match input_access() {
            // It needs a permission on macOS alone.
            _ if *input == SYSTEM_SOUND && !cfg!(target_os = "macos") => "no other program plays",
            _ if *input == SYSTEM_SOUND => {
                "no other program plays, or the system does not let this program, or the terminal that runs it, record its sound"
            }
            InputAccess::Denied => MICROPHONE_DENIED,
            InputAccess::NotAsked => "the system has not asked yet whether it may use the microphone",
            _ => "nothing comes in at the device",
        };
        format!("the input is silent: {why}")
    })
}

#[cfg(test)]
pub(crate) mod tests;
