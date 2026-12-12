//! Snapshots of a chain's plugin settings, and recovering a realtime endpoint in a new helper
//! from one while the audio callback keeps the endpoint.

use plughost_core::StatePurpose;

use super::*;

/// What recovery restores of a chain's plugins, from [`Chain::snapshot`], in chain order.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChainSnapshot {
    /// Each slot's plugin, its state saved with [`StatePurpose::Project`] or `None` for a plugin
    /// that saves no state, its native bypass as [`Chain::bypass`] reported it, or `None` where
    /// unavailable, and its host bypass.
    pub slots: Vec<ChainSlot>,
}

impl Chain {
    /// Saves each slot's plugin, project state, native bypass and host bypass for
    /// [`Chain::recover`] and [`Chain::recover_realtime`], or for [`Chain::spawn`] in another
    /// helper. It works while the realtime endpoint runs, as [`Chain::save_state`] and
    /// [`Chain::bypass`] do; plughost never takes one by itself. A slot whose plugin cannot save
    /// its state ([`crate::FailureKind::Unsupported`]) has no state in the snapshot, so recovery
    /// loads it as a new instance. Take
    /// snapshots while the helper is well: a plugin hanging in its processing may also hold up
    /// saving its state.
    ///
    /// # Errors
    ///
    /// As [`Chain::save_state`], [`Chain::bypass`] and [`Chain::host_bypass`], except for a plugin
    /// that cannot save its state.
    pub fn snapshot(&mut self) -> Result<ChainSnapshot, Error> {
        let mut slots = Vec::with_capacity(self.plugins.len());
        for slot in 0..self.plugins.len() {
            slots.push(ChainSlot {
                plugin: self.plugins[slot].clone(),
                state: match self.save_state(slot, StatePurpose::Project) {
                    Ok(state) => Some(state),
                    Err(error) if error.kind() == plughost_core::FailureKind::Unsupported => None,
                    Err(error) => return Err(error),
                },
                bypass: self.bypass(slot)?.enabled,
                host_bypass: self.host_bypass(slot)?,
            });
        }
        Ok(ChainSnapshot { slots })
    }

    /// Recovers this chain's realtime endpoint in a new helper, typically after its helper
    /// crashed (see [`Chain::helper_monitor`]) or hung (see
    /// [`crate::RealtimeStatus::stalled`]), while the audio callback keeps the same
    /// [`crate::RealtimeEndpoint`]. The endpoint plays its fallback from the call on, as in a
    /// resync. A new chain of `slots`, normally the [`ChainSnapshot::slots`] of
    /// [`Chain::snapshot`], is prepared as by [`Chain::recover`]. The endpoint then moves to
    /// the new chain with its configuration and counters and starts again there: after `latency`
    /// priming callbacks it plays the new chain's output, as after [`Chain::start_realtime`].
    /// The new chain holds only what the slots hold; see [`Chain::recover`].
    ///
    /// This chain's helper is not contacted. A hung one may go on until this chain is dropped,
    /// but only with this chain's shared memory, never the new chain's. Switch to the returned
    /// chain and drop this one, which no longer has the endpoint: dropping it returns at once and
    /// ends its helper on another thread, so that the thread that recovers goes on controlling
    /// the new chain. The shared memory the endpoint left is released by the new chain's
    /// [`Chain::realtime_status`] or [`Chain::stop_realtime`].
    ///
    /// Without an endpoint this returns [`Error::NotPrepared`]. On any other failure the endpoint
    /// stays with this chain, playing its fallback with `resync` set, and nothing is retried: the
    /// application recovers again, or stops the endpoint, resets this chain and starts it again
    /// when its helper is well.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::NotPrepared`] without an endpoint, and as [`Chain::recover`] and
    /// [`Chain::start_realtime`].
    pub fn recover_realtime(&mut self, slots: &[ChainSlot]) -> Result<Chain, Error> {
        self.recover_realtime_cancellable(slots, None)
    }

    /// [`Chain::recover_realtime`], ended by `canceller` when it cancels, as
    /// [`Chain::recover_with_canceller`] is. A cancelled recovery leaves the endpoint with this
    /// chain, as any other failure does.
    ///
    /// # Errors
    ///
    /// As [`Chain::recover_realtime`], and [`Error::Cancelled`] when `canceller` cancels the
    /// recovery or has cancelled before.
    pub fn recover_realtime_with_canceller(
        &mut self,
        slots: &[ChainSlot],
        canceller: &crate::ChainCanceller,
    ) -> Result<Chain, Error> {
        self.recover_realtime_cancellable(slots, Some(canceller))
    }

    fn recover_realtime_cancellable(
        &mut self,
        slots: &[ChainSlot],
        canceller: Option<&crate::ChainCanceller>,
    ) -> Result<Chain, Error> {
        let realtime = self.realtime.as_ref().ok_or(Error::NotPrepared)?;
        realtime.state.suspend();
        let config = realtime.config;
        let mut chain = self.recover_cancellable(slots, canceller)?;
        let ring = chain.install_ring(&config)?;
        let mut realtime = self.realtime.take().ok_or(Error::NotPrepared)?;
        let control = std::mem::replace(&mut realtime.control, ring.control());
        let running = std::mem::replace(&mut realtime.running, false);
        // The counters go on from what this chain's ring counted.
        let left = realtime.left;
        realtime.left = left.and(control.completions());
        chain.realtime = Some(realtime);
        match chain.start_generation(Some(Box::new(ring))) {
            Ok(_) => {
                self.helper.replaced = true;
                Ok(chain)
            }
            Err(error) => {
                // The callback has not been handed the ring; the endpoint returns to this chain
                // before the new one is dropped, so that dropping it does not close the endpoint.
                if let Some(mut realtime) = chain.realtime.take() {
                    realtime.control = control;
                    realtime.running = running;
                    realtime.left = left;
                    self.realtime = Some(realtime);
                }
                Err(error)
            }
        }
    }
}
