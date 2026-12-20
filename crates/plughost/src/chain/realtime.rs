//! The chain's control of its realtime endpoint: creating it for the prepared configuration, and
//! starting, resynchronizing and stopping the helper's worker. While the endpoint runs, the chain
//! replaces one slot's instance between quanta and refuses what would reconfigure or reset the
//! chain under it.

use std::sync::Arc;
use std::time::Duration;

use plughost_core::InputError;
use plughost_core::ipc::shared::realtime::{Completions, Control, MAX_LANES, Ring, RingDescriptor};
use plughost_core::ipc::shared::{SlotConfig, clock};

use super::*;
use crate::realtime::{
    DryDelay, Fallback, RealtimeConfig, RealtimeEndpoint, RealtimeStatus, State,
};

/// The control thread's handle on the chain's endpoint.
pub(super) struct Realtime {
    pub(super) state: Arc<State>,
    /// The control mapping of the chain's ring.
    pub(super) control: Arc<Control>,
    pub(super) config: RealtimeConfig,
    /// The helper's worker runs.
    pub(super) running: bool,
    /// The dry path's storage capacity the callback has, in frames.
    dry_capacity: usize,
    /// When the current generation started, in [`clock`] ticks.
    started: u64,
    /// Completion counts from the rings the endpoint stopped using in recoveries.
    pub(super) left: Completions,
}

impl Realtime {
    /// Frames the endpoint adds to the chain's latency.
    fn added(&self) -> u32 {
        (self.config.latency * self.config.quantum) as u32
    }

    /// The time since the worker last completed a quantum, or since the generation started,
    /// while a submitted quantum is outstanding. The worker stamps its heartbeat only when it
    /// completes one.
    fn stalled(&self, running: bool) -> Duration {
        let (submitted, completed) = self.control.progress();
        if !running || submitted <= completed {
            return Duration::ZERO;
        }
        let heartbeat = self.control.heartbeat();
        clock::duration(clock::now().saturating_sub(heartbeat.max(self.started)))
    }
}

impl Drop for Realtime {
    fn drop(&mut self) {
        self.state.close();
    }
}

impl Chain {
    /// Creates the realtime endpoint for the prepared chain, replacing one created before, which
    /// then plays its fallback from now on, as does an endpoint whose chain is
    /// prepared again or dropped; [`Chain::recover_realtime`] moves it to another chain. Each
    /// callback is one quantum of `config.quantum` frames, at most the prepared maximum block
    /// size, in the prepared precision. Move the returned endpoint to the audio callback's thread;
    /// it plays its fallback until [`Chain::start_realtime`].
    ///
    /// # Errors
    ///
    /// Fails with [`Error::RealtimeRunning`] while an endpoint runs, [`Error::NotPrepared`] for a
    /// chain that is not prepared, [`Error::Input`] for a quantum, latency or dry setting the chain
    /// cannot take, and [`Error::Crashed`], [`Error::TimedOut`], [`Error::Cancelled`] or
    /// [`Error::Protocol`] when the helper fails.
    pub fn realtime_endpoint(
        &mut self,
        config: &RealtimeConfig,
    ) -> Result<RealtimeEndpoint, Error> {
        self.refuse_while_realtime()?;
        let chain = self.config.as_ref().ok_or(Error::NotPrepared)?;
        let invalid = |error| Error::Input { slot: None, error };
        if config.quantum == 0 || config.quantum > chain.max_block_size {
            return Err(invalid(InputError::RealtimeQuantum));
        }
        if !(1..=MAX_LANES - 2).contains(&config.latency) {
            return Err(invalid(InputError::RealtimeLatency));
        }
        let dry = config.fallback == Fallback::Dry;
        if dry && chain.input_channels() != chain.output_channels() {
            return Err(invalid(InputError::RealtimeDry));
        }
        let added = config.latency * config.quantum;
        let dry_delay = (self.latency as usize).saturating_add(added);
        let dry_capacity = dry_delay.saturating_add(config.quantum);
        // Refused before the ring is installed, which would replace the helper's current one.
        let dry = if dry {
            let mut delay = dry_storage(chain.input_channels(), dry_capacity)
                .ok_or(invalid(InputError::RealtimeDry))?;
            delay.set_delay(dry_delay);
            Some(delay)
        } else {
            None
        };
        let ring = self.install_ring(config)?;
        let chain = self.config.as_ref().ok_or(Error::NotPrepared)?;
        let state = Arc::new(State::default());
        let control = ring.control();
        let endpoint = RealtimeEndpoint::new(ring, Arc::clone(&state), config, chain, dry);
        self.realtime = Some(Realtime {
            control,
            state,
            config: *config,
            running: false,
            dry_capacity,
            started: 0,
            left: Completions::default(),
        });
        Ok(endpoint)
    }

    /// Creates a ring of `config`'s shape for the prepared chain and installs it in the helper.
    pub(super) fn install_ring(&mut self, config: &RealtimeConfig) -> Result<Ring, Error> {
        self.config.as_ref().ok_or(Error::NotPrepared)?;
        self.turn_mpe(config.mpe)?;
        let chain = self.config.as_ref().ok_or(Error::NotPrepared)?;
        let lanes = config.latency + 2;
        let first = self.generation + 1;
        self.generation = first + lanes as u64;
        let descriptor = RingDescriptor {
            control: first,
            first_lane: first + 1,
            lanes,
            config: SlotConfig {
                sample_format: chain.sample_format,
                max_frames: config.quantum,
                input_channels: chain.input_channels(),
                output_channels: chain.output_channels(),
                event_slots: chain.event_output_slots.len(),
            },
        };
        let ring = Ring::new(descriptor).map_err(shared::storage_error)?;
        let response = self.helper.install_ring(
            &ring,
            |tokens| Request::RealtimeInstall {
                ring: descriptor,
                tokens,
                midi_learn: config.midi_learn,
            },
            self.timeouts.control,
        )?;
        expect_done(response)?;
        Ok(ring)
    }

    /// Starts the realtime endpoint: its callbacks submit their quanta from now on, numbered
    /// from 1, and play the chain's output `latency` callbacks later. Returns the endpoint's
    /// whole latency in frames, the chain's plus `latency * quantum`. After a resync, call
    /// [`Chain::resync_realtime`]; stopping the endpoint, [`Chain::reset`]ting the chain and
    /// starting it again works too.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::NotPrepared`] without an endpoint or a prepared chain,
    /// [`Error::Operation`] when the helper's worker cannot start, and [`Error::Crashed`],
    /// [`Error::TimedOut`], [`Error::Cancelled`] or [`Error::Protocol`] when the helper fails.
    pub fn start_realtime(&mut self) -> Result<u32, Error> {
        self.start_generation(None)
    }

    /// Starts the endpoint's next generation once the helper's worker runs, handing the callback
    /// `ring` for it.
    pub(super) fn start_generation(&mut self, ring: Option<Box<Ring>>) -> Result<u32, Error> {
        let realtime = self.realtime.as_ref().ok_or(Error::NotPrepared)?;
        if realtime.running {
            return Ok(self.latency.saturating_add(realtime.added()));
        }
        let config = self.config.as_ref().ok_or(Error::NotPrepared)?;
        let generation = realtime.state.generation() + 1;
        let quantum_seconds =
            (realtime.config.latency * realtime.config.quantum) as f64 / config.sample_rate;
        // A chain prepared at a vanishing sample rate has quanta longer than a `Duration`.
        let deadline =
            clock::ticks(Duration::try_from_secs_f64(quantum_seconds).unwrap_or(Duration::MAX));
        let added = realtime.added();
        let dry_delay = self.dry_delay()?;
        let realtime = self.realtime.as_ref().ok_or(Error::NotPrepared)?;
        realtime.control.start(generation, deadline);
        let response = self.request(Request::RealtimeStart, self.timeouts.control)?;
        expect_done(response)?;
        let latency = self.latency;
        let realtime = self.realtime.as_mut().ok_or(Error::NotPrepared)?;
        if let Some(ring) = ring {
            realtime.state.send_ring(ring);
        }
        realtime.started = clock::now();
        realtime.state.start(generation, latency, dry_delay as u64);
        realtime.running = true;
        Ok(latency.saturating_add(added))
    }

    /// Resynchronizes the running realtime endpoint without stopping it, and returns its whole
    /// latency in frames, as [`Chain::start_realtime`] does. Call it from the control thread once
    /// [`RealtimeStatus::resync`] is set; nothing resynchronizes on its own. The callbacks stop
    /// submitting and play the fallback ([`crate::FallbackReason::Resync`]) while every plugin is
    /// reset as by [`Chain::reset`], which ends the notes the plugins hold and applies a latency
    /// they announced. The helper's worker goes on and numbers the new generation's quanta from
    /// 1; its first output plays as is `latency` callbacks later, as after a start, and the
    /// first callback ends the notes earlier outputs delivered through `produced`, and those of
    /// the event output slots through [`RealtimeEndpoint::slot_events`]. The reset's own
    /// releases, as [`Chain::reset`] describes, arrive in the new generation's first output, so
    /// a note may receive more than one note off.
    ///
    /// A plugin whose reset does not return within the control timeout, as when it holds up
    /// the worker, fails it with [`Error::TimedOut`], and the endpoint plays its fallback until
    /// the application recovers. A stopped endpoint has nothing to resynchronize: the call
    /// returns its latency, as [`Chain::start_realtime`] would, and changes nothing.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::NotPrepared`] without an endpoint, [`Error::TimedOut`] when a plugin's
    /// reset does not return in time, and [`Error::Crashed`], [`Error::TimedOut`],
    /// [`Error::Cancelled`] or [`Error::Protocol`] when the helper fails.
    pub fn resync_realtime(&mut self) -> Result<u32, Error> {
        let realtime = self.realtime.as_ref().ok_or(Error::NotPrepared)?;
        if !realtime.running {
            return Ok(self.latency.saturating_add(realtime.added()));
        }
        realtime.state.halt();
        let generation = realtime.state.generation() + 1;
        // No callback submits now, so the control thread may clear the submitted sequence; the
        // worker adopts the generation before the helper resets the plugins.
        realtime.control.resync(generation);
        match self.request(Request::RealtimeResync, self.timeouts.control)? {
            Response::Timing { latency, tail, .. } => {
                self.latency = latency;
                self.tail = tail;
            }
            _ => return Err(self.protocol_error()),
        }
        let dry_delay = self.dry_delay()?;
        let latency = self.latency;
        let realtime = self.realtime.as_mut().ok_or(Error::NotPrepared)?;
        realtime.started = clock::now();
        realtime.state.start(generation, latency, dry_delay as u64);
        Ok(latency.saturating_add(realtime.added()))
    }

    /// The dry path's delay for a generation at the chain's current latency. The callback gets
    /// storage enough for it, which it takes as it follows the generation.
    fn dry_delay(&mut self) -> Result<usize, Error> {
        let config = self.config.as_ref().ok_or(Error::NotPrepared)?;
        let realtime = self.realtime.as_mut().ok_or(Error::NotPrepared)?;
        let delay = (self.latency as usize).saturating_add(realtime.added() as usize);
        let capacity = delay.saturating_add(realtime.config.quantum);
        // Past the budget the callback keeps the line it has, too short for the delay, and its
        // dry fallback plays silence.
        if realtime.config.fallback == Fallback::Dry
            && capacity > realtime.dry_capacity
            && let Some(dry) = dry_storage(config.input_channels(), capacity)
        {
            realtime.state.send_dry(dry);
            realtime.dry_capacity = capacity;
        }
        Ok(delay)
    }

    /// Stops the realtime endpoint between quanta; its callbacks play the fallback until it is
    /// started again. A callback in progress is waited for, as [`Chain::resync_realtime`] and
    /// [`Chain::recover_realtime`] do, so that none submits after the endpoint stopped.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::Operation`] when the helper cannot do it, and [`Error::Crashed`],
    /// [`Error::TimedOut`], [`Error::Cancelled`] or [`Error::Protocol`] when the helper fails.
    pub fn stop_realtime(&mut self) -> Result<(), Error> {
        let Some(realtime) = &mut self.realtime else {
            return Ok(());
        };
        if !realtime.running {
            return Ok(());
        }
        realtime.state.stop();
        realtime.running = false;
        let response = self.request(Request::RealtimeStop, self.timeouts.control)?;
        expect_done(response)
    }

    /// The realtime endpoint's status, or `None` without an endpoint. Call it from a control
    /// thread: it also releases the ring the endpoint stopped using after a recovery.
    pub fn realtime_status(&self) -> Option<RealtimeStatus> {
        let realtime = self.realtime.as_ref()?;
        realtime.state.reclaim();
        let running = realtime.state.running();
        Some(realtime.state.status(
            realtime.left.and(realtime.control.completions()),
            realtime.stalled(running),
            realtime.added(),
        ))
    }

    pub(super) fn realtime_running(&self) -> bool {
        self.realtime
            .as_ref()
            .is_some_and(|realtime| realtime.running)
    }

    /// Refuses what would reconfigure or reset the chain under a running endpoint.
    pub(super) fn refuse_while_realtime(&self) -> Result<(), Error> {
        if self.realtime_running() {
            return Err(Error::RealtimeRunning);
        }
        Ok(())
    }
}

/// The dry fallback's delay line of `capacity` frames on `channels` channels, or `None` past
/// [`crate::MAX_ALIGNMENT_BYTES`]: its length is the latency the plugins report, so its storage
/// has the budget the chain's own delays have.
fn dry_storage(channels: usize, capacity: usize) -> Option<Box<DryDelay>> {
    channels
        .checked_mul(capacity)
        .and_then(|samples| samples.checked_mul(size_of::<f64>()))
        .filter(|&bytes| bytes <= crate::MAX_ALIGNMENT_BYTES)?;
    Some(Box::new(DryDelay::new(channels, capacity)))
}
