//! Realtime processing in the helper. A [`RealtimeEndpoint`] that the application's audio callback
//! owns hands each callback's quantum to the chain's helper through shared memory, and returns
//! the quantum the helper completed `latency` quanta earlier. The callback never waits for the
//! helper: when that output is missing it plays the configured [`Fallback`], ramping into and
//! out of it over one quantum. The chain starts, resynchronizes and stops the endpoint from the
//! application's control thread and reports its [`RealtimeStatus`].

mod dry;
mod endpoint;
mod mailbox;
mod notes;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence};
use std::time::Duration;

use plughost_core::FailureKind;
use plughost_core::ipc::shared::clock;
use plughost_core::ipc::shared::realtime::{Completions, Ring};

pub use endpoint::{FallbackReason, RealtimeEndpoint, RealtimeOutput};

/// What the endpoint plays while the helper's output is missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Fallback {
    /// Silence.
    Silence,
    /// The callback's input, delayed by the endpoint's whole latency so it lines up with the
    /// processed output. Needs as many output channels as input channels, and a delay line
    /// within [`crate::MAX_ALIGNMENT_BYTES`]; for effects. A latency the plugins announce later
    /// that the line cannot grow to within it makes the fallback silent.
    Dry,
}

/// The shape of a realtime endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RealtimeConfig {
    /// The frames of every callback, at most the chain's prepared maximum block size. Each
    /// callback is one quantum; a callback of another size makes the endpoint resynchronize.
    pub quantum: usize,
    /// Quanta between submitting a quantum and playing its output: 1, 2 or 3. The endpoint adds
    /// `latency * quantum` frames to the chain's latency.
    pub latency: usize,
    /// What plays while the helper's output is missing.
    pub fallback: Fallback,
    /// Passes the MIDI controllers in the callbacks' events (control changes, channel pressure
    /// and pitch bend) that a VST3 plugin's MIDI mapping does not assign to the
    /// plugin's MIDI learn (`IMidiLearn`), as input a player gives live, instead of dropping
    /// them. Turn it on for events from a MIDI input device; off, as by default, events from a
    /// sequence do not reach a plugin's MIDI learn. The helper's main thread passes each event
    /// bus, channel and controller once per idle tick, about every 10 ms; controllers beyond the
    /// 256 it queues between two ticks are dropped and counted in a warning from
    /// [`crate::Chain::take_diagnostics`]. Offline processing never passes them.
    pub midi_learn: bool,
    /// Turns the chain's MPE on or off as the endpoint is installed
    /// ([`Process::set_mpe`](crate::Process::set_mpe)), for input from an MPE
    /// controller. Off by default. The chain keeps it after the endpoint stops.
    pub mpe: bool,
}

impl RealtimeConfig {
    /// Quanta of `quantum` frames with one quantum of added latency, a silent fallback, and
    /// MIDI learn and MPE off.
    #[must_use]
    pub const fn new(quantum: usize) -> RealtimeConfig {
        RealtimeConfig {
            quantum,
            latency: 1,
            fallback: Fallback::Silence,
            midi_learn: false,
            mpe: false,
        }
    }

    /// Turns MPE on or off ([`RealtimeConfig::mpe`]).
    #[must_use]
    pub const fn with_mpe(mut self, mpe: bool) -> RealtimeConfig {
        self.mpe = mpe;
        self
    }

    /// Sets the added latency in quanta.
    #[must_use]
    pub const fn with_latency(mut self, latency: usize) -> RealtimeConfig {
        self.latency = latency;
        self
    }

    /// Sets the fallback.
    #[must_use]
    pub const fn with_fallback(mut self, fallback: Fallback) -> RealtimeConfig {
        self.fallback = fallback;
        self
    }

    /// Sets whether unassigned MIDI controllers reach the plugins' MIDI learn (see
    /// [`RealtimeConfig::midi_learn`]).
    #[must_use]
    pub const fn with_midi_learn(mut self, midi_learn: bool) -> RealtimeConfig {
        self.midi_learn = midi_learn;
        self
    }
}

/// The last quantum the helper reported failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RealtimeFailure {
    /// Zero-based plugin slot when attributable to one slot; otherwise `None`.
    pub slot: Option<usize>,
    /// What failed.
    pub kind: FailureKind,
}

/// A realtime endpoint's counters since it was created, read from the control thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RealtimeStatus {
    /// The endpoint processes: started and not stopped.
    pub running: bool,
    /// The endpoint plays its fallback until [`crate::Chain::resync_realtime`], until it is
    /// stopped, the chain reset and the endpoint started again, or until
    /// [`crate::Chain::recover_realtime`] succeeds: after an overflow, a callback of another size,
    /// invalid input, a failed quantum, a replacement that changed the chain's latency, a resync
    /// that did not complete, or while a recovery is under way.
    pub resync: bool,
    /// Callbacks the endpoint served.
    pub callbacks: u64,
    /// Callbacks that played the chain's output.
    pub processed: u64,
    /// Callbacks whose output the helper had not completed in time; they played the fallback.
    pub missed: u64,
    /// Callbacks that found no free lane because the helper fell behind; each starts a resync.
    pub overflows: u64,
    /// Callbacks whose size was not the quantum; each starts a resync.
    pub size_mismatches: u64,
    /// Quanta the helper reported failed; each starts a resync.
    pub failures: u64,
    /// The most recent of those failures.
    pub last_failure: Option<RealtimeFailure>,
    /// Quanta the helper completed later than `latency` quanta after their submission, whether
    /// or not the callback still waited for them.
    pub late: u64,
    /// Quanta the helper completed, late or not, failed ones included, from the endpoint's
    /// creation on, across recoveries: the quanta `late` counts among, which the callback may
    /// have played or missed.
    pub completions: u64,
    /// The time those quanta took from their submission to their completion, summed: divided by
    /// `completions`, the mean. It includes the time the helper's worker took to wake.
    pub completion_time: Duration,
    /// The longest of those times. One longer than `latency` quanta is late.
    pub longest_completion: Duration,
    /// The time the helper spent processing those quanta, each after its input was copied in from
    /// shared memory and before its output was published, summed: divided by `completions`, the
    /// mean. It is the chain's own processing, without the time the helper's worker took to wake,
    /// so it is a part of `completion_time`.
    pub processing_time: Duration,
    /// The longest of those processing times.
    pub longest_processing: Duration,
    /// Callbacks that played the chain's output with a NaN or infinite sample in it, which the
    /// device received as is. Rendering fails on such output with
    /// [`crate::RenderError::NonFiniteOutput`]; the endpoint plays it and counts it, from the
    /// first output on, where rendering leaves out the chain's latency.
    pub non_finite_outputs: u64,
    /// Events the helper left out because a block's room was full: a plugin's output, a later
    /// slot's input or the event outputs, where the notes and pedals already sent keep room for
    /// their releases and new notes and other events are refused (see
    /// [`crate::Chain::process_audio_f32`]). Output events left out because they go beyond the
    /// room `produced` has reserved, or a block's room for a chosen slot's
    /// ([`crate::RealtimeEndpoint::slot_events`]), which the callback cannot grow without
    /// allocating. A new generation's note offs for the notes
    /// earlier outputs left on count too when they do not fit there, as does each
    /// note on beyond the 256 notes the endpoint keeps track of, and the events of a missed
    /// output ([`crate::FallbackReason::Missed`]) that the helper had completed when a new
    /// generation began before they went out. The events of a missed output the helper had not
    /// completed by then are unknown and not counted.
    pub dropped_events: u64,
    /// Output events of missed outputs ([`crate::FallbackReason::Missed`]) that a later callback
    /// delivered at offset 0, once the helper had completed them: events late by one quantum or
    /// more, which the application may want to know were not on time. Those left out count in
    /// `dropped_events` instead.
    pub late_events: u64,
    /// The endpoint's whole latency in frames: the chain's latency the helper last reported,
    /// plus `latency * quantum`.
    pub latency: u32,
    /// A VST3 plugin or an Audio Unit had reported a new latency by the output last played. The
    /// endpoint keeps the alignment it started with until [`crate::Chain::resync_realtime`]
    /// applies the new latency. [`crate::Chain::take_changes`] names the slot. The flag clears
    /// when a generation starts.
    pub latency_changed: bool,
    /// A plugin had asked to be prepared again by the output last played, as a CLAP plugin does
    /// to change its latency. The endpoint keeps the plugin's activation until
    /// [`crate::Chain::reprepare_slot`] prepares the slot that
    /// [`crate::Chain::take_changes`] names. The flag clears when a generation starts.
    pub restart_required: bool,
    /// While quanta the callback submitted are not all completed, the time since the helper's
    /// worker last completed one, or since the endpoint started, or was recovered, when the
    /// worker has completed none since; zero while none are outstanding or the endpoint is not
    /// running. It grows while a plugin hangs in its processing. How long a stall counts as a
    /// hang is the application's choice, after which it recovers the endpoint with
    /// [`crate::Chain::recover_realtime`]. A crashed helper shows as its exit through
    /// [`crate::Chain::helper_monitor`].
    pub stalled: Duration,
}

/// The kinds a failure is stored as, by index.
const KINDS: [FailureKind; 19] = [
    FailureKind::InvalidInput,
    FailureKind::Unsupported,
    FailureKind::NotFound,
    FailureKind::Load,
    FailureKind::Configuration,
    FailureKind::NotPrepared,
    FailureKind::Closed,
    FailureKind::RestartRequired,
    FailureKind::EditorOpen,
    FailureKind::StateMismatch,
    FailureKind::State,
    FailureKind::Processing,
    FailureKind::Editor,
    FailureKind::Host,
    FailureKind::Protocol,
    FailureKind::Crashed,
    FailureKind::TimedOut,
    FailureKind::Cancelled,
    FailureKind::NoDisplay,
];

/// What the control thread and the callback share, all in atomics.
#[derive(Default)]
pub(crate) struct State {
    running: AtomicBool,
    /// The chain was prepared again or dropped; the endpoint plays its fallback from now on.
    closed: AtomicBool,
    generation: AtomicU64,
    /// The generation a resync stopped: the callback submits nothing more of it.
    halted: AtomicU64,
    /// Odd while a callback runs.
    inside: AtomicU64,
    resync: AtomicBool,
    callbacks: AtomicU64,
    processed: AtomicU64,
    missed: AtomicU64,
    overflows: AtomicU64,
    size_mismatches: AtomicU64,
    failures: AtomicU64,
    non_finite_outputs: AtomicU64,
    /// The kind's index plus one above the slot plus one, or 0.
    last_failure: AtomicU64,
    /// Added to with [`add_saturating`]: a helper's counts can be as large as a `u64` holds.
    dropped_events: AtomicU64,
    late_events: AtomicU64,
    /// The chain's latency the helper last reported.
    latency: AtomicU32,
    /// Whether a plugin reported a latency the chain does not apply yet, with the output last
    /// played.
    latency_changed: AtomicBool,
    /// Whether a plugin asked to be prepared again, with the output last played.
    restart_required: AtomicBool,
    /// The dry path's delay for the current generation, in frames.
    dry_delay: AtomicU64,
    dry: mailbox::Mailbox<dry::DryDelay>,
    /// A recovered chain's ring, which the callback takes when the generation that recovery
    /// started begins, handing back the ring it replaces.
    ring: mailbox::Mailbox<Ring>,
}

impl State {
    fn count(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    fn fail(&self, slot: Option<usize>, kind: FailureKind) {
        Self::count(&self.failures);
        let kind = KINDS.iter().position(|&known| known == kind).unwrap_or(14) as u64 + 1;
        let slot = slot.map_or(0, |slot| slot as u64 + 1);
        self.last_failure
            .store(kind << 32 | slot & u64::from(u32::MAX), Ordering::Relaxed);
        self.resync.store(true, Ordering::Relaxed);
    }

    fn last_failure(&self) -> Option<RealtimeFailure> {
        let stored = self.last_failure.load(Ordering::Relaxed);
        let kind = *KINDS.get(((stored >> 32) as usize).checked_sub(1)?)?;
        let slot = (stored & u64::from(u32::MAX)).checked_sub(1);
        Some(RealtimeFailure {
            slot: slot.map(|slot| slot as usize),
            kind,
        })
    }

    pub(crate) fn status(
        &self,
        completions: Completions,
        stalled: Duration,
        added: u32,
    ) -> RealtimeStatus {
        let load = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        RealtimeStatus {
            running: self.running.load(Ordering::Acquire),
            resync: self.resync.load(Ordering::Relaxed),
            callbacks: load(&self.callbacks),
            processed: load(&self.processed),
            missed: load(&self.missed),
            overflows: load(&self.overflows),
            size_mismatches: load(&self.size_mismatches),
            failures: load(&self.failures),
            last_failure: self.last_failure(),
            late: completions.late,
            completions: completions.count,
            completion_time: clock::duration(completions.ticks),
            longest_completion: clock::duration(completions.longest),
            processing_time: clock::duration(completions.processing),
            longest_processing: clock::duration(completions.longest_processing),
            non_finite_outputs: load(&self.non_finite_outputs),
            dropped_events: load(&self.dropped_events),
            late_events: load(&self.late_events),
            latency: self.latency.load(Ordering::Relaxed).saturating_add(added),
            latency_changed: self.latency_changed.load(Ordering::Relaxed),
            restart_required: self.restart_required.load(Ordering::Relaxed),
            stalled,
        }
    }

    /// Whether the endpoint runs.
    pub(crate) fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// Starts generation `generation` with the chain's current latency, once the helper runs or
    /// adopted it.
    pub(crate) fn start(&self, generation: u64, latency: u32, dry_delay: u64) {
        self.latency.store(latency, Ordering::Relaxed);
        self.latency_changed.store(false, Ordering::Relaxed);
        self.restart_required.store(false, Ordering::Relaxed);
        self.dry_delay.store(dry_delay, Ordering::Relaxed);
        self.resync.store(false, Ordering::Relaxed);
        self.generation.store(generation, Ordering::Release);
        self.running.store(true, Ordering::Release);
    }

    /// Callback: begins a call, which ends when the returned value drops, also when the call
    /// unwinds. Either [`State::halt`] sees the call begin and waits for it to end, or the call
    /// sees the halt.
    fn enter(&self) -> Call<'_> {
        self.inside.fetch_add(1, Ordering::Relaxed);
        fence(Ordering::SeqCst);
        Call(self)
    }

    /// Whether a resync stopped the callback's submissions to `generation`.
    fn halted(&self, generation: u64) -> bool {
        self.halted.load(Ordering::Relaxed) == generation
    }

    /// Stops the callback's submissions to the current generation, and returns once no call
    /// submits any more. A call that began before is waited for. A call that read the current
    /// generation and sees this only after the next start still finds that generation halted; it
    /// submits again once it follows the new one.
    fn exclude(&self) {
        self.halted.store(self.generation(), Ordering::Relaxed);
        fence(Ordering::SeqCst);
        let inside = self.inside.load(Ordering::Acquire);
        // A call never waits, so this ends within one call.
        while inside % 2 == 1 && self.inside.load(Ordering::Acquire) == inside {
            std::thread::yield_now();
        }
    }

    /// Stops the callback's submissions for a resync.
    pub(crate) fn halt(&self) {
        self.resync.store(true, Ordering::Relaxed);
        self.exclude();
    }

    /// Stops the callback's submissions before the helper stops.
    pub(crate) fn stop(&self) {
        self.running.store(false, Ordering::Release);
        self.exclude();
        self.reclaim();
    }

    /// Makes the callback play its fallback without submitting, as after an overflow, until the
    /// next start.
    pub(crate) fn suspend(&self) {
        self.resync.store(true, Ordering::Relaxed);
        self.exclude();
    }

    /// Frees what the callback replaced.
    pub(crate) fn reclaim(&self) {
        self.dry.reclaim();
        self.ring.reclaim();
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.stop();
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    pub(crate) fn send_dry(&self, delay: Box<dry::DryDelay>) {
        self.dry.send(delay);
    }

    /// Hands the callback the ring of the generation started next.
    pub(crate) fn send_ring(&self, ring: Box<Ring>) {
        self.ring.send(ring);
    }
}

/// A callback's call from [`State::enter`] until it drops, after which the control thread sees
/// what the call wrote to the ring.
struct Call<'a>(&'a State);

impl Drop for Call<'_> {
    fn drop(&mut self) {
        self.0.inside.fetch_add(1, Ordering::Release);
    }
}

pub(crate) use dry::DryDelay;

/// Adds `count` to `counter`, which stays at the largest `u64` rather than wrap, so a count a
/// helper wrote past any real one cannot make the total go down. Lock-free, for the audio thread.
fn add_saturating(counter: &AtomicU64, count: u64) {
    // A loop of its own: `fetch_update` is deprecated in later Rust for `try_update`, which the
    // minimum supported version does not have.
    let mut total = counter.load(Ordering::Relaxed);
    while let Err(now) = counter.compare_exchange_weak(
        total,
        total.saturating_add(count),
        Ordering::Relaxed,
        Ordering::Relaxed,
    ) {
        total = now;
    }
}

#[cfg(test)]
mod tests;
