//! The endpoint's callback. Each call submits the callback's quantum and plays the output of the
//! quantum submitted `latency` callbacks before, or the fallback when it is missing. The call
//! allocates nothing, takes no lock and waits for nothing: it copies into and out of the ring,
//! rings the doorbell, updates atomic counters, and keeps track of the notes it delivered.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use plughost_core::internal::level;
use plughost_core::ipc::shared::clock;
use plughost_core::ipc::shared::realtime::{MAX_LANES, Outcome, Ring};
use plughost_core::{
    AutomationEvent, BlockContext, Events, FailureKind, InputError, RoutedChainConfig, Sample,
    SampleFormat,
};

use super::dry::DryDelay;
use super::notes::Notes;
use super::{Fallback, RealtimeConfig, State};
use crate::Error;

/// What a callback played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RealtimeOutput {
    /// The chain's output for the quantum submitted `latency` callbacks before.
    Processed,
    /// The fallback.
    Fallback(FallbackReason),
}

/// Why a callback played the fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FallbackReason {
    /// The endpoint is not running.
    Stopped,
    /// The endpoint started less than `latency` callbacks ago, so no output is due yet. The first
    /// output plays as is, without a crossfade from this fallback.
    Priming,
    /// The helper had not completed the output in time. Its events go out, at offset 0, with
    /// the first callback after the helper completed it, ahead of that callback's own, and count
    /// in [`crate::RealtimeStatus::late_events`], unless a new generation begins first:
    /// a new generation's outputs carry none of the previous one's events, so those the helper
    /// completed by then count in [`crate::RealtimeStatus::dropped_events`].
    Missed,
    /// The endpoint waits for [`crate::Chain::resync_realtime`], to be stopped, the chain reset
    /// and the endpoint started again, or to be recovered; or a resync or recovery is under way.
    /// The first output of the new generation plays as is, as after a start.
    Resync,
}

/// The audio callback's side of a chain's realtime endpoint, from [`crate::Chain::realtime_endpoint`].
/// Move it to the callback's thread and call `process_audio_f32` or `process_audio_f64` there,
/// in the chain's prepared precision, once per callback. Drop it on a control thread: dropping
/// releases shared memory. [`crate::Chain::recover_realtime`] moves the endpoint to the chain it
/// recovers in a new helper, while the callback keeps this value.
///
/// Call it once per quantum's worth of time, as an audio device calls back: the helper works on
/// a quantum until the call `latency` quanta later, so quanta processed in a burst find the
/// previous ones unfinished and play the fallback ([`FallbackReason::Missed`]). Ask the device
/// for callbacks of one quantum; an application that cuts each device callback into several
/// quanta needs a latency of as many quanta as a callback holds.
pub struct RealtimeEndpoint {
    /// Boxed so that recovery can hand the callback another chain's ring without allocating.
    ring: Box<Ring>,
    state: Arc<State>,
    quantum: usize,
    latency: u64,
    fallback: Fallback,
    format: SampleFormat,
    sample_rate: f64,
    input_channels: usize,
    output_channels: usize,
    event_inputs: usize,
    event_outputs: usize,
    slots: usize,
    /// Each chosen slot, by its index, with its collected output ports.
    output_slots: Vec<(usize, usize)>,
    generation: u64,
    sequence: u64,
    /// The previous callback played the chain's output.
    wet: bool,
    /// The previous callback played the fallback for a missed output, which the next output
    /// crossfades from. The first output after a start plays as is.
    crossfade: bool,
    /// Each output channel's last played sample, which a fallback ramps from.
    last: Vec<f64>,
    /// Ticks from submission to completion of the output the last callback played.
    completion: Option<u64>,
    /// Ticks the helper spent processing the output the last callback played.
    processing: Option<u64>,
    dry: Option<Box<DryDelay>>,
    /// The chain latency of the generation's first output. A replacement that changes it waits
    /// for a new generation rather than go on in this one's timeline.
    planned: Option<u32>,
    notes: Notes,
    /// The notes earlier outputs started wait for the new generation's first callback that
    /// returns `Ok` to end them.
    ending: bool,
    /// The quanta of this generation the callback played the fallback for, oldest first, whose
    /// events it delivers once the helper has completed them.
    missed: [u64; MAX_LANES],
    missed_len: usize,
    /// The events of those quanta that this call delivers, at the start of its output.
    late: Events,
    /// Each chosen slot's events of those quanta, likewise.
    slot_late: Vec<Events>,
    /// Each chosen slot's events of the output this call played, after its late events.
    slot_events: Vec<Events>,
    /// Room to read one quantum's events, and to set aside this call's output's.
    scratch: Events,
}

impl std::fmt::Debug for RealtimeEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RealtimeEndpoint")
            .field("quantum", &self.quantum)
            .field("latency", &self.latency)
            .field("fallback", &self.fallback)
            .field("generation", &self.generation)
            .field("sequence", &self.sequence)
            .finish_non_exhaustive()
    }
}

/// The samples the ring carries.
trait Wire: Sample {
    fn from_f64(value: f64) -> Self;
}

impl Wire for f32 {
    fn from_f64(value: f64) -> Self {
        value as f32
    }
}

impl Wire for f64 {
    fn from_f64(value: f64) -> Self {
        value
    }
}

impl RealtimeEndpoint {
    pub(crate) fn new(
        ring: Ring,
        state: Arc<State>,
        config: &RealtimeConfig,
        chain: &RoutedChainConfig,
        dry: Option<Box<DryDelay>>,
    ) -> RealtimeEndpoint {
        let output_channels = chain.output_channels();
        let output_slots: Vec<(usize, usize)> = chain
            .event_output_slots
            .iter()
            .map(|&slot| (slot, chain.slots[slot].events.outputs.len()))
            .collect();
        let blocks = || output_slots.iter().map(|_| Events::for_block()).collect();
        // The system's tick rate, read here, spares the callback's conversions a system call.
        clock::duration(0);
        RealtimeEndpoint {
            ring: Box::new(ring),
            state,
            quantum: config.quantum,
            latency: config.latency as u64,
            fallback: config.fallback,
            format: chain.sample_format,
            sample_rate: chain.sample_rate,
            input_channels: chain.input_channels(),
            output_channels,
            event_inputs: chain.event_inputs,
            event_outputs: chain.event_outputs(),
            slots: chain.slots.len(),
            slot_late: blocks(),
            slot_events: blocks(),
            output_slots,
            generation: 0,
            sequence: 0,
            wet: false,
            crossfade: false,
            last: vec![0.0; output_channels],
            completion: None,
            processing: None,
            dry,
            planned: None,
            notes: Notes::new(),
            ending: false,
            missed: [0; MAX_LANES],
            missed_len: 0,
            late: Events::for_block(),
            scratch: Events::for_block(),
        }
    }

    /// The ring, for a test to play the helper's part in it.
    #[cfg(test)]
    pub(super) fn ring(&mut self) -> &mut Ring {
        &mut self.ring
    }

    /// Validates the callback's events and automation as a chain block, without allocating.
    fn validate(
        &self,
        context: &BlockContext,
        automation: &[AutomationEvent],
        events: &Events,
    ) -> Result<(), InputError> {
        plughost_core::internal::validate_block(
            context,
            self.sample_rate,
            automation.len(),
            events,
            |port| port < self.event_inputs,
        )?;
        if !plughost_core::internal::automation_fits(automation, self.slots, context.frames) {
            return Err(InputError::Automation);
        }
        Ok(())
    }

    fn process<S: Wire>(
        &mut self,
        context: &BlockContext,
        input: &[&[S]],
        output: &mut [&mut [S]],
        automation: &[AutomationEvent],
        events: &Events,
        produced: &mut Events,
    ) -> Result<RealtimeOutput, Error> {
        let _audit = plughost_core::audit::processing();
        let state = Arc::clone(&self.state);
        let _call = state.enter();
        let played = self.serve(context, input, output, automation, events, produced);
        // The new generation's plugins will not end the notes earlier outputs started. A
        // generation's first `latency` callbacks play no output, and a callback that fails sets
        // `resync` until the next generation, so no output of this one has added notes yet.
        if played.is_ok() && std::mem::take(&mut self.ending) {
            let mut dropped = self.notes.end(self.slots - 1, produced);
            for (&(slot, _), events) in self.output_slots.iter().zip(&mut self.slot_events) {
                dropped += self.notes.end(slot, events);
            }
            dropped += self.notes.forget();
            self.state
                .dropped_events
                .fetch_add(dropped, Ordering::Relaxed);
        }
        let (mut delivered, mut dropped) =
            deliver_late(&mut self.late, &mut self.scratch, produced);
        for (late, events) in self.slot_late.iter_mut().zip(&mut self.slot_events) {
            let (slot_delivered, slot_dropped) = deliver_late(late, &mut self.scratch, events);
            delivered += slot_delivered;
            dropped += slot_dropped;
        }
        if delivered > 0 {
            self.state
                .late_events
                .fetch_add(delivered, Ordering::Relaxed);
        }
        self.state
            .dropped_events
            .fetch_add(dropped, Ordering::Relaxed);
        played
    }

    /// The output events of the slots in the chain's
    /// [`RoutedChainConfig::event_output_slots`], in that order, that the last callback
    /// delivered: each slot's as `produced` holds the chain's, for the same output, with its
    /// events of missed outputs first and its note offs after a new generation alike, up to a
    /// block's room each ([`crate::Events::for_block`]), beyond which they count in
    /// [`crate::RealtimeStatus::dropped_events`].
    pub fn slot_events(&self) -> &[Events] {
        &self.slot_events
    }

    /// Reads the events of the missed quanta the helper has completed since. A missed quantum's
    /// lane is reused only once it completed, as an overflow otherwise starts a resync, so each
    /// is read before its lane is.
    fn take_late(&mut self, generation: u64) {
        let mut kept = 0;
        let mut dropped = 0u64;
        for index in 0..self.missed_len {
            let sequence = self.missed[index];
            match self
                .ring
                .read_events(generation, sequence, self.event_outputs, &mut self.scratch)
            {
                Ok(None) => {
                    self.missed[kept] = sequence;
                    kept += 1;
                }
                Ok(Some(skipped)) => {
                    dropped = dropped
                        .saturating_add(skipped)
                        .saturating_add(set_aside(&self.scratch, &mut self.late));
                    for (index, (&(_, ports), late)) in self
                        .output_slots
                        .iter()
                        .zip(&mut self.slot_late)
                        .enumerate()
                    {
                        // A lane the helper rewrote out of turn loses its events.
                        if let Ok(Some(skipped)) = self.ring.read_slot_events(
                            generation,
                            sequence,
                            index,
                            ports,
                            &mut self.scratch,
                        ) {
                            dropped = dropped
                                .saturating_add(skipped)
                                .saturating_add(set_aside(&self.scratch, late));
                        }
                    }
                }
                // A lane the helper rewrote out of turn; its events are lost.
                Err(_) => {}
            }
        }
        self.missed_len = kept;
        self.notes.record(self.slots - 1, &self.late);
        for (&(slot, _), late) in self.output_slots.iter().zip(&self.slot_late) {
            self.notes.record(slot, late);
        }
        self.state
            .dropped_events
            .fetch_add(dropped, Ordering::Relaxed);
    }

    /// Gives up the missed quanta of the generation that ends: the new one's first output plays
    /// as is, with no events of the old one's timeline. Those the helper has completed count as
    /// dropped events; the events of one it has not completed are unknown, and are not counted.
    fn drop_missed(&mut self) {
        let mut dropped = 0u64;
        for index in 0..self.missed_len {
            let sequence = self.missed[index];
            if let Ok(Some(skipped)) = self.ring.read_events(
                self.generation,
                sequence,
                self.event_outputs,
                &mut self.scratch,
            ) {
                dropped = dropped
                    .saturating_add(skipped)
                    .saturating_add(self.scratch.len() as u64);
                for (index, &(_, ports)) in self.output_slots.iter().enumerate() {
                    if let Ok(Some(skipped)) = self.ring.read_slot_events(
                        self.generation,
                        sequence,
                        index,
                        ports,
                        &mut self.scratch,
                    ) {
                        dropped = dropped
                            .saturating_add(skipped)
                            .saturating_add(self.scratch.len() as u64);
                    }
                }
            }
        }
        self.missed_len = 0;
        self.scratch.clear();
        self.state
            .dropped_events
            .fetch_add(dropped, Ordering::Relaxed);
    }

    fn serve<S: Wire>(
        &mut self,
        context: &BlockContext,
        input: &[&[S]],
        output: &mut [&mut [S]],
        automation: &[AutomationEvent],
        events: &Events,
        produced: &mut Events,
    ) -> Result<RealtimeOutput, Error> {
        produced.clear();
        self.slot_events.iter_mut().for_each(Events::clear);
        if S::FORMAT != self.format {
            return Err(Error::Input {
                slot: None,
                error: InputError::AudioSampleFormat,
            });
        }
        let frames = context.frames;
        if output.len() != self.output_channels
            || output.iter().any(|channel| channel.len() != frames)
        {
            return Err(Error::Input {
                slot: None,
                error: InputError::AudioBuffers,
            });
        }
        State::count(&self.state.callbacks);
        // A new generation's dry delay line holds this callback's input already.
        let generation = self.state.generation.load(Ordering::Acquire);
        if generation != self.generation {
            self.begin(generation);
        }
        let input_fits = input.len() == self.input_channels
            && input.iter().all(|channel| channel.len() == frames);
        if let Some(dry) = &mut self.dry {
            dry.push(input_fits.then_some(input), frames);
        }
        if self.state.closed.load(Ordering::Acquire) {
            return Ok(self.fallback(output, FallbackReason::Stopped));
        }
        if !self.state.running.load(Ordering::Acquire) {
            return Ok(self.fallback(output, FallbackReason::Stopped));
        }
        if self.state.resync.load(Ordering::Relaxed) || self.state.halted(self.generation) {
            return Ok(self.fallback(output, FallbackReason::Resync));
        }
        if frames != self.quantum {
            State::count(&self.state.size_mismatches);
            self.state.resync.store(true, Ordering::Relaxed);
            return Ok(self.fallback(output, FallbackReason::Resync));
        }
        let invalid = if input_fits {
            self.validate(context, automation, events)
                .map_err(|error| Error::Input { slot: None, error })
        } else {
            Err(Error::Input {
                slot: None,
                error: InputError::AudioBuffers,
            })
        };
        if let Err(error) = invalid {
            // A quantum that is not submitted breaks the pipeline like an overflow.
            self.state.resync.store(true, Ordering::Relaxed);
            self.fallback(output, FallbackReason::Resync);
            return Err(error);
        }
        let sequence = self.sequence + 1;
        if !self.ring.lane_free(sequence) {
            State::count(&self.state.overflows);
            self.state.resync.store(true, Ordering::Relaxed);
            return Ok(self.fallback(output, FallbackReason::Resync));
        }
        // Before this quantum's submission reuses a missed quantum's lane. Every return from
        // here on is `Ok`, which delivers them.
        if self.missed_len > 0 {
            self.take_late(generation);
        }
        let submitted = self
            .ring
            .submit(generation, sequence, context, input, automation, events);
        if submitted.is_err() {
            self.state.fail(None, FailureKind::Protocol);
            return Ok(self.fallback(output, FallbackReason::Resync));
        }
        self.sequence = sequence;
        if sequence <= self.latency {
            return Ok(self.fallback(output, FallbackReason::Priming));
        }
        let read = self.ring.read(
            generation,
            sequence - self.latency,
            output,
            self.event_outputs,
            produced,
        );
        match read {
            Ok(Some((
                Outcome::Done {
                    latency,
                    latency_changed,
                    restart_required,
                    elapsed,
                    processing,
                    refused,
                    ..
                },
                dropped,
            ))) => {
                if *self.planned.get_or_insert(latency) != latency {
                    produced.clear();
                    self.state.resync.store(true, Ordering::Relaxed);
                    return Ok(self.fallback(output, FallbackReason::Resync));
                }
                let mut dropped = (dropped as u64).saturating_add(refused);
                for (index, (&(_, ports), events)) in self
                    .output_slots
                    .iter()
                    .zip(&mut self.slot_events)
                    .enumerate()
                {
                    match self.ring.read_slot_events(
                        generation,
                        sequence - self.latency,
                        index,
                        ports,
                        events,
                    ) {
                        Ok(Some(skipped)) => dropped = dropped.saturating_add(skipped),
                        _ => {
                            produced.clear();
                            self.slot_events.iter_mut().for_each(Events::clear);
                            self.state.fail(None, FailureKind::Protocol);
                            return Ok(self.fallback(output, FallbackReason::Resync));
                        }
                    }
                }
                State::count(&self.state.processed);
                self.notes.record(self.slots - 1, produced);
                for (&(slot, _), events) in self.output_slots.iter().zip(&self.slot_events) {
                    self.notes.record(slot, events);
                }
                self.completion = Some(elapsed);
                self.processing = Some(processing);
                self.state
                    .dropped_events
                    .fetch_add(dropped, Ordering::Relaxed);
                self.state.latency.store(latency, Ordering::Relaxed);
                self.state
                    .latency_changed
                    .store(latency_changed, Ordering::Relaxed);
                self.state
                    .restart_required
                    .store(restart_required, Ordering::Relaxed);
                self.play(output);
                if level(output, 0..frames).non_finite.is_some() {
                    State::count(&self.state.non_finite_outputs);
                }
                Ok(RealtimeOutput::Processed)
            }
            Ok(Some((Outcome::Failed { slot, kind }, _))) => {
                produced.clear();
                // A slot the chain does not have is the helper's fault, not the slot's.
                match slot {
                    Some(slot) if slot >= self.slots => {
                        self.state.fail(None, FailureKind::Protocol);
                    }
                    _ => self.state.fail(slot, kind),
                }
                Ok(self.fallback(output, FallbackReason::Resync))
            }
            Ok(None) => {
                produced.clear();
                State::count(&self.state.missed);
                if let Some(missed) = self.missed.get_mut(self.missed_len) {
                    *missed = sequence - self.latency;
                    self.missed_len += 1;
                }
                Ok(self.fallback(output, FallbackReason::Missed))
            }
            Err(_) => {
                produced.clear();
                self.state.fail(None, FailureKind::Protocol);
                Ok(self.fallback(output, FallbackReason::Resync))
            }
        }
    }

    /// How long the helper took to complete the output the last callback played, from its
    /// submission; `None` when the callback played the fallback. The callback may call it: it
    /// allocates nothing and makes no system call.
    pub fn last_completion(&self) -> Option<Duration> {
        self.completion.map(clock::duration)
    }

    /// How long the helper spent processing the output the last callback played, after the
    /// quantum's input was copied in from shared memory and before the output was published:
    /// the chain's own processing, without the time the helper took to wake, and a part of
    /// [`RealtimeEndpoint::last_completion`]. `None` when the callback played the fallback, so
    /// collecting it after each callback leaves out the outputs it missed, which
    /// [`crate::RealtimeStatus::longest_processing`] counts. The callback may call it: it
    /// allocates nothing and makes no system call.
    pub fn last_processing(&self) -> Option<Duration> {
        self.processing.map(clock::duration)
    }

    /// Follows a new generation, whose quanta start again from 1, in the ring of the chain that
    /// recovered the endpoint when recovery started it.
    fn begin(&mut self, generation: u64) {
        self.drop_missed();
        self.generation = generation;
        self.sequence = 0;
        self.planned = None;
        self.ending = true;
        self.state.ring.receive(&mut self.ring);
        if let Some(dry) = &mut self.dry {
            self.state.dry.receive(dry);
            dry.set_delay(self.state.dry_delay.load(Ordering::Relaxed) as usize);
        }
    }

    /// The fallback's sample at `frame` of a callback `frames` long.
    fn fallback_sample(&self, channel: usize, frame: usize, frames: usize) -> f64 {
        match (&self.dry, self.fallback) {
            (Some(dry), Fallback::Dry) => dry.delayed(channel, frame, frames),
            _ => 0.0,
        }
    }

    /// Plays the fallback, ramping over the callback from the last sample played, or 0 when it
    /// was not finite, when the previous callback played the chain's output.
    fn fallback<S: Wire>(
        &mut self,
        output: &mut [&mut [S]],
        reason: FallbackReason,
    ) -> RealtimeOutput {
        for (index, channel) in output.iter_mut().enumerate() {
            let frames = channel.len();
            let start = self.fallback_sample(index, 0, frames);
            let held = if self.last[index].is_finite() {
                self.last[index]
            } else {
                0.0
            };
            for (frame, sample) in channel.iter_mut().enumerate() {
                let mut value = self.fallback_sample(index, frame, frames);
                if self.wet {
                    let remaining = 1.0 - (frame + 1) as f64 / frames as f64;
                    value += (held - start) * remaining;
                }
                *sample = S::from_f64(value);
            }
            if let Some(&last) = channel.last() {
                self.last[index] = last.to_f64();
            }
        }
        self.wet = false;
        self.crossfade = reason == FallbackReason::Missed;
        self.completion = None;
        self.processing = None;
        RealtimeOutput::Fallback(reason)
    }

    /// Plays the chain's output, which the ring wrote into `output`, crossfading from the
    /// fallback when the previous callback played it for a missed output.
    fn play<S: Wire>(&mut self, output: &mut [&mut [S]]) {
        for (index, channel) in output.iter_mut().enumerate() {
            let frames = channel.len();
            if self.crossfade {
                for frame in 0..frames {
                    let gain = (frame + 1) as f64 / frames as f64;
                    let fallback = self.fallback_sample(index, frame, frames);
                    channel[frame] =
                        S::from_f64(fallback * (1.0 - gain) + channel[frame].to_f64() * gain);
                }
            }
            if let Some(&last) = channel.last() {
                self.last[index] = last.to_f64();
            }
        }
        self.wet = true;
        self.crossfade = false;
    }
}

/// Puts the `late` events, at offset 0 already, before `produced`'s own within the room
/// `produced` has reserved, setting `produced`'s aside in `scratch`, and empties `late`. Returns
/// how many late events it delivered, and how many events did not fit.
fn deliver_late(late: &mut Events, scratch: &mut Events, produced: &mut Events) -> (u64, u64) {
    if late.is_empty() {
        return (0, 0);
    }
    scratch.clear();
    let (mut delivered, mut dropped) = (0, 0);
    for event in produced.iter() {
        if !scratch.push_within_capacity(event) {
            dropped += 1;
        }
    }
    produced.clear();
    for event in late.iter() {
        if produced.push_within_capacity(event) {
            delivered += 1;
        } else {
            dropped += 1;
        }
    }
    for event in scratch.iter() {
        if !produced.push_within_capacity(event) {
            dropped += 1;
        }
    }
    late.clear();
    (delivered, dropped)
}

/// Sets `events` aside at offset 0 within the room `late` has reserved. Returns how many did not
/// fit.
fn set_aside(events: &Events, late: &mut Events) -> u64 {
    let mut dropped = 0;
    for event in events {
        if !late.push_within_capacity(event.at(0)) {
            dropped += 1;
        }
    }
    dropped
}

macro_rules! endpoint_process {
    ($sample:ty, $method:ident) => {
        impl RealtimeEndpoint {
            /// Serves one audio callback in the chain's prepared precision: submits `input`,
            /// `automation` and `events`, which address the chain as in
            /// [`crate::Chain::process_audio_f32`], and plays into `output` the chain's output
            /// for the quantum submitted `latency` callbacks before, or the fallback. Each slice
            /// is the callback's frames long, which must be the quantum. `produced` is replaced
            /// with that output's events, system exclusive ones included, up to the room it has
            /// reserved: pass [`crate::Events::for_block`] to receive them all without
            /// allocating. The events of outputs the callback missed come first, at offset 0,
            /// once the helper has completed them, unless a new generation begins first. The
            /// first callback that returns `Ok` after a start, a resync or a recovery puts there
            /// instead a note off at offset 0 for each note earlier outputs started and did not
            /// end, in the form it started in: a MIDI note off, or a note off with the note's ID.
            /// The chosen slots' events of the same output are in
            /// [`RealtimeEndpoint::slot_events`] afterwards.
            ///
            /// A callback of another size than the quantum is not an error: it starts a resync
            /// and returns the fallback. While the endpoint is stopped or resynchronizing, the
            /// callback returns the fallback without checking its input, automation or events.
            /// Otherwise invalid input is an error and starts a resync; the fallback then plays.
            /// Wrong output buffers or precision are an error and leave `output` unchanged.
            ///
            /// # Errors
            ///
            /// Fails with [`Error::Input`] for a precision other than the prepared one, output
            /// buffers that are not the callback's frames or the chain's channels, and, while the
            /// endpoint runs in step, input buffers that are not the callback's frames or the
            /// chain's channels and automation or events the chain rejects.
            pub fn $method(
                &mut self,
                context: &BlockContext,
                input: &[&[$sample]],
                output: &mut [&mut [$sample]],
                automation: &[AutomationEvent],
                events: &Events,
                produced: &mut Events,
            ) -> Result<RealtimeOutput, Error> {
                self.process(context, input, output, automation, events, produced)
            }
        }
    };
}
endpoint_process!(f32, process_audio_f32);
endpoint_process!(f64, process_audio_f64);
