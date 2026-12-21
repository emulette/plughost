//! Serial, explicitly routed audio. Preparation resolves native bus identities to channel ranges.
//! Blocks arrive validated by the application, which shares this crate's version.
use super::*;
use plughost_core::ipc::AudioSamples;
use plughost_core::ipc::shared::Caller;
use plughost_core::messages::CHAIN_NOT_PREPARED;
use plughost_core::{Events, Failure, FailureKind, InputError, Sample};
use std::io;
use std::ops::{Add, Mul};

/// Why a block failed, made into a [`Failure`] with its text only where a reply sends it: a
/// realtime lane reports the kind alone, and the processing thread makes no text for it.
#[derive(Debug)]
pub(crate) enum Failed {
    /// The host's reason, with its fixed text.
    Host(FailureKind, &'static str),
    /// The plugin's error.
    Plugin(plughost_formats::Error),
}

impl Failed {
    pub fn kind(&self) -> FailureKind {
        match self {
            Failed::Host(kind, _) => *kind,
            Failed::Plugin(error) => error.kind(),
        }
    }

    pub fn failure(self) -> Failure {
        match self {
            Failed::Host(kind, text) => Failure::new(kind, text),
            Failed::Plugin(error) => error.failure(),
        }
    }
}

/// The chain's timing after a block.
#[derive(Clone, Copy, Debug)]
pub(super) struct ChainTiming {
    /// The latency the chain aligns to.
    pub latency: u32,
    pub tail: plughost_core::render::Tail,
    /// A plugin reported a new latency, which the chain applies when it is prepared again or
    /// reset.
    pub latency_changed: bool,
    /// A plugin asked to be prepared again, which a realtime lane defers.
    pub restart_required: bool,
}

/// Where a block's result goes: the reply to the application's request, or a realtime lane.
pub(super) trait Sink {
    /// The block failed in `slot`, or in the chain, after DSP may have advanced.
    fn fail(&mut self, slot: Option<usize>, failed: Failed) -> io::Result<()>;
    /// The block's input was invalid; nothing advanced.
    fn reject(&mut self, slot: Option<usize>, error: InputError) -> io::Result<()>;
    /// The block completed with the chain's output, its output events, and the output events of
    /// each slot the application chose; `refused` holds the events each slot's block left out
    /// because a block's room was full.
    fn complete_f32(
        &mut self,
        output: &[&[f32]],
        events: &Events,
        slot_events: &[Events],
        timing: ChainTiming,
        refused: &[u64],
    ) -> io::Result<()>;
    fn complete_f64(
        &mut self,
        output: &[&[f64]],
        events: &Events,
        slot_events: &[Events],
        timing: ChainTiming,
        refused: &[u64],
    ) -> io::Result<()>;
}

trait WireSample: Sample + Add<Output = Self> + Mul<Output = Self> + From<f32> {
    fn call(
        processor: &dyn BlockProcessor,
        context: &plughost_core::BlockContext,
        input: &[&[Self]],
        output: &mut [&mut [Self]],
        changes: &[plughost_core::ParameterChange],
        events: &Events,
        produced: &mut Events,
    ) -> Result<(), plughost_formats::Error>;
    fn respond(
        output: &[&[Self]],
        events: &Events,
        slot_events: &[Events],
        timing: ChainTiming,
        refused: &[u64],
        sink: &mut dyn Sink,
    ) -> io::Result<()>;
}
macro_rules! wire_sample {
    ($sample:ty, $method:ident, $finish:ident) => {
        impl WireSample for $sample {
            fn call(
                p: &dyn BlockProcessor,
                c: &plughost_core::BlockContext,
                i: &[&[Self]],
                o: &mut [&mut [Self]],
                a: &[plughost_core::ParameterChange],
                e: &Events,
                produced: &mut Events,
            ) -> Result<(), plughost_formats::Error> {
                p.$method(c, i, o, a, e, produced)
            }
            fn respond(
                output: &[&[Self]],
                events: &Events,
                slot_events: &[Events],
                timing: ChainTiming,
                refused: &[u64],
                sink: &mut dyn Sink,
            ) -> io::Result<()> {
                sink.$finish(output, events, slot_events, timing, refused)
            }
        }
    };
}
wire_sample!(f32, process_audio_f32, complete_f32);
wire_sample!(f64, process_audio_f64, complete_f64);

/// Whether `slot` takes the ramps of parameter `id` as segments: its processor takes them, and
/// the parameter is automatable and continuous.
pub(super) fn takes_ramps(
    processors: &[Box<dyn BlockProcessor>],
    parameters: &[super::Parameters],
    slot: usize,
    id: u64,
) -> bool {
    processors
        .get(slot)
        .is_some_and(|processor| processor.takes_ramps())
        && parameters
            .get(slot)
            .and_then(|parameters| parameters.get(id).ok())
            .is_some_and(|info| {
                info.flags.automatable && !info.flags.discrete && info.step_count == 0
            })
}

/// Checks a block's automation before any slot advances: each point's slot, parameter and value,
/// and that each segment's slot took its ramp, as `TakeRamps` answered, and that it fits the
/// block. The application checked the block already, but it comes through shared memory, which
/// is not trusted to hold what was written: a slot the chain does not have is refused as
/// [`InputError::Slot`].
fn check_automation(
    processors: &[Box<dyn BlockProcessor>],
    parameters: &[super::Parameters],
    automation: plughost_core::render::BlockAutomation<'_>,
    frames: usize,
) -> Result<(), (usize, InputError)> {
    for event in automation.points {
        parameters
            .get(event.slot)
            .ok_or(InputError::Slot)
            .and_then(|parameters| parameters.get(event.change.id))
            .and_then(|info| info.change_value(&event.change))
            .map_err(|error| (event.slot, error))?;
    }
    for ramp in automation.ramps {
        let fits = takes_ramps(processors, parameters, ramp.slot, ramp.id)
            && ramp.start <= ramp.end
            && ramp.end < frames
            && [ramp.from, ramp.to].iter().all(|&value| {
                parameters
                    .get(ramp.slot)
                    .ok_or(InputError::Slot)
                    .and_then(|parameters| parameters.get(ramp.id))
                    .and_then(|info| {
                        info.change_value(&plughost_core::ParameterChange::new(ramp.id, 0, value))
                    })
                    .is_ok()
            });
        if !fits {
            return Err((ramp.slot, InputError::Automation));
        }
    }
    Ok(())
}

pub(super) fn process(
    pipeline: &mut Pipeline,
    input: &AudioSamples,
    context: &plughost_core::BlockContext,
    automation: plughost_core::render::BlockAutomation<'_>,
    events: &Events,
    sink: &mut dyn Sink,
) -> io::Result<()> {
    let Some(config) = &pipeline.audio_config else {
        return sink.fail(
            None,
            Failed::Host(FailureKind::NotPrepared, CHAIN_NOT_PREPARED),
        );
    };
    if pipeline.resync {
        return sink.fail(
            None,
            Failed::Host(FailureKind::Processing, crate::errors::EVENT_RESYNC),
        );
    }
    if let Err((slot, error)) = check_automation(
        &pipeline.processors,
        &pipeline.parameters,
        automation,
        context.frames,
    ) {
        return sink.reject(Some(slot), error);
    }
    let step = super::bypass::step(config.sample_rate);
    let (Some(alignment), Some((events_plan, event_buffers))) =
        (&mut pipeline.alignment, &mut pipeline.events)
    else {
        return sink.fail(
            None,
            Failed::Host(FailureKind::NotPrepared, CHAIN_NOT_PREPARED),
        );
    };
    match (
        input,
        &mut pipeline.prepared,
        &mut alignment.delays32,
        &mut alignment.delays64,
    ) {
        (AudioSamples::F32(input), Some(prepared::Prepared::F32(storage)), Some(delays), _) => run(
            AudioState {
                plan: &alignment.timing,
                processors: &pipeline.processors,
                calls: &pipeline.calls,
                changes: &mut pipeline.changes,
                storage,
                delays,
                lines: &mut alignment.events,
                events_plan,
                event_buffers,
                resync: &mut pipeline.resync,
                restart_deferred: pipeline.restart_deferred,
                host_bypass: &mut pipeline.host_bypass,
                step,
            },
            input,
            context,
            automation,
            events,
            sink,
        ),
        (AudioSamples::F64(input), Some(prepared::Prepared::F64(storage)), _, Some(delays)) => run(
            AudioState {
                plan: &alignment.timing,
                processors: &pipeline.processors,
                calls: &pipeline.calls,
                changes: &mut pipeline.changes,
                storage,
                delays,
                lines: &mut alignment.events,
                events_plan,
                event_buffers,
                resync: &mut pipeline.resync,
                restart_deferred: pipeline.restart_deferred,
                host_bypass: &mut pipeline.host_bypass,
                step,
            },
            input,
            context,
            automation,
            events,
            sink,
        ),
        _ => sink.fail(
            None,
            Failed::Host(FailureKind::NotPrepared, CHAIN_NOT_PREPARED),
        ),
    }
}
struct AudioState<'a, S: Sample> {
    plan: &'a audio_timing::AudioTiming,
    processors: &'a [Box<dyn BlockProcessor>],
    calls: &'a Calls,
    changes: &'a mut Changes,
    storage: &'a mut prepared::Routed<S>,
    delays: &'a mut audio_timing::DelayBank<S>,
    lines: &'a mut events::EventLines,
    events_plan: &'a events::EventPlan,
    event_buffers: &'a mut events::EventBuffers,
    resync: &'a mut bool,
    restart_deferred: bool,
    host_bypass: &'a mut super::bypass::HostBypass,
    /// How far a host bypass crossfade moves per frame.
    step: f32,
}

/// A plugin that asked to be prepared again is refused before any slot advances, unless the
/// restart is deferred. Other timing changes surface when the timing is read once after the
/// block, which also reports it.
fn run<S: WireSample>(
    state: AudioState<'_, S>,
    input: &[Vec<S>],
    context: &plughost_core::BlockContext,
    automation: plughost_core::render::BlockAutomation<'_>,
    events: &Events,
    sink: &mut dyn Sink,
) -> io::Result<()> {
    if let Some(slot) = state
        .processors
        .iter()
        .position(|processor| processor.restart_required())
        .filter(|_| !state.restart_deferred)
    {
        return sink.fail(Some(slot), audio_timing::restart_required());
    }
    let event_buffers = &mut *state.event_buffers;
    event_buffers.refused.fill(0);
    for (slot, processor) in state.processors.iter().enumerate() {
        // A segment takes the room of its two ends.
        let slot_automation = automation
            .points
            .iter()
            .filter(|event| event.slot == slot)
            .count()
            + 2 * automation
                .ramps
                .iter()
                .filter(|ramp| ramp.slot == slot)
                .count();
        if let Err(error) = state.events_plan.gather(
            slot,
            events,
            event_buffers,
            state.lines,
            slot_automation,
            context.frames,
        ) {
            return sink.reject(Some(slot), error);
        }
        let produced = &mut event_buffers.produced[slot];
        let slot_events = &event_buffers.inputs[slot];
        let (past, next) = state.storage.slots.split_at_mut(slot);
        let buffers = &mut next[0];
        buffers.begin(slot, context.frames, automation);
        let previous = if slot == 0 {
            &[][..]
        } else {
            past[slot - 1].output.as_slice()
        };
        let result = {
            let _call = state.calls.enter(Caller::Processing, slot);
            buffers.process(
                input,
                previous,
                context.frames,
                state.delays,
                slot,
                |inputs, outputs, changes, ramps| {
                    processor.stage_ramps(ramps)?;
                    S::call(
                        processor.as_ref(),
                        context,
                        inputs,
                        outputs,
                        changes,
                        slot_events,
                        produced,
                    )
                },
            )
        };
        event_buffers.refused[slot] += processor.take_refused_events();
        if let Err(error) = result {
            if slot == 0
                && let Some(error) = error.input_error()
            {
                return sink.reject(Some(slot), error);
            }
            // A later slot's native events can outgrow its block after earlier slots advanced,
            // and the notes they forwarded may be held.
            if slot > 0 && error.input_error() == Some(InputError::EventCapacity) {
                *state.resync = true;
            }
            return sink.fail(Some(slot), Failed::Plugin(error));
        }
        buffers.bypass(
            input,
            previous,
            context.frames,
            state.delays,
            slot,
            state.host_bypass.slot(slot, state.step),
        );
        // A later slot's ledger followed its input as it admitted it.
        if slot == 0 {
            event_buffers.received_notes[0].record_all(&event_buffers.inputs[0]);
        }
        state.events_plan.send(
            slot,
            event_buffers,
            state.lines,
            state.host_bypass.enabled()[slot],
            context.frames,
        );
    }
    for (slot, (processor, timing)) in state
        .processors
        .iter()
        .zip(&mut state.storage.timings)
        .enumerate()
    {
        let _call = state.calls.enter(Caller::Processing, slot);
        *timing = match processor.timing() {
            Ok(timing) => timing,
            Err(error) => return sink.fail(Some(slot), Failed::Plugin(error)),
        };
        state.changes.observe(slot, *timing);
    }
    // A deferred restart keeps the activations, and so the alignment, the chain was planned for.
    let bypassed = state.host_bypass.enabled();
    let tail = if state.restart_deferred {
        state.plan.current_tail(&state.storage.timings, bypassed)
    } else {
        match state.plan.tail(&state.storage.timings, bypassed) {
            Ok(tail) => tail,
            Err((slot, failure)) => return sink.fail(Some(slot), failure),
        }
    };
    let timing = ChainTiming {
        latency: state.plan.latency(),
        tail,
        latency_changed: state
            .storage
            .timings
            .iter()
            .any(|timing| timing.latency_changed),
        restart_required: state
            .storage
            .timings
            .iter()
            .any(|timing| timing.restart_required),
    };
    // The outputs' ledgers follow only what a completed block delivers.
    state
        .events_plan
        .output(state.event_buffers, state.lines, context.frames);
    state.event_buffers.complete();
    // A prepared chain has a slot: its configuration was validated as it was prepared.
    let Some(last) = state.storage.slots.last_mut() else {
        return sink.fail(
            None,
            Failed::Host(FailureKind::NotPrepared, CHAIN_NOT_PREPARED),
        );
    };
    last.with_output(|output| {
        S::respond(
            output,
            &state.event_buffers.output,
            &state.event_buffers.slot_outputs,
            timing,
            &state.event_buffers.refused,
            sink,
        )
    })
}

#[cfg(test)]
#[path = "audio_tests.rs"]
mod tests;
