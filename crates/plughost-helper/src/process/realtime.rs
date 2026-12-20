//! The realtime worker. While the application's endpoint runs, the processing thread waits on the
//! ring's doorbell instead of the queue. Each wake it first runs the commands the main thread
//! queued, which ring the doorbell too, and then processes every submitted quantum in order into
//! its lane, with the time the chain spent on it after its input was copied in and before its
//! output was published. A quantum's failure is reported in its lane; the worker goes on with the
//! next. A resync command switches it to a new generation between quanta, without leaving its
//! loop.

mod schedule;

use std::io;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use plughost_core::ipc::AudioSamples;
use plughost_core::ipc::shared::realtime::{Control, Finished, Quantum, Ring};
use plughost_core::{AutomationEvent, Events, Failure, FailureKind, InputError, MAX_BLOCK_EVENTS};

use super::{Command, HandBack, Pipeline, Work, audio};
use crate::Responder;
use schedule::Schedule;

/// The installed ring and the worker's local copy of the quantum it processes.
pub(crate) struct Transport {
    ring: Ring,
    /// The worker passes the controllers no MIDI mapping assigns to the plugins' MIDI learn.
    midi_learn: bool,
    input: AudioSamples,
    automation: Vec<AutomationEvent>,
    events: Events,
}

impl Transport {
    pub fn new(ring: Ring, midi_learn: bool) -> io::Result<Transport> {
        let input = ring.descriptor().config.input_storage()?;
        Ok(Transport {
            ring,
            midi_learn,
            input,
            automation: Vec::with_capacity(MAX_BLOCK_EVENTS),
            events: Events::for_block(),
        })
    }

    pub fn ring(&self) -> &Ring {
        &self.ring
    }
}

/// What a realtime command does to the worker.
pub(crate) enum Realtime {
    /// Replaces the installed ring, or removes it.
    Install(Option<Box<Transport>>),
    /// Runs the worker for the generation the application started.
    Start,
    /// Returns the processing thread to its queue.
    Stop,
    /// Adopts the generation the application published in the ring, numbered from 1, without
    /// leaving the worker.
    Resync,
}

/// Hands `start` back once the worker is scheduled, so that the application's first quanta find
/// it ready, and runs it until a stop command. Returns false once the connection closed.
pub(super) fn run(
    pipeline: &mut Pipeline,
    start: Command,
    queue: &Receiver<Work>,
    handed_back: &HandBack,
    responder: &Responder,
) -> bool {
    let (Some(transport), Some(config)) = (&pipeline.realtime, &pipeline.audio_config) else {
        return handed_back.send(start);
    };
    let control = transport.ring.control();
    let (generation, deadline) = transport.ring.started();
    let quantum = transport.ring.descriptor().config.max_frames as f64 / config.sample_rate;
    let midi_learn = transport.midi_learn;
    // A chain prepared at a vanishing sample rate has quanta longer than a `Duration`.
    let period = Duration::try_from_secs_f64(quantum).unwrap_or(Duration::MAX);
    let schedule = Schedule::enter(period, deadline, responder);
    defer_restarts(pipeline, true);
    pass_live_controllers(pipeline, midi_learn);
    if !handed_back.send(start) {
        return false;
    }
    let connected = work(
        pipeline,
        &schedule,
        &control,
        generation,
        queue,
        handed_back,
        responder,
    );
    defer_restarts(pipeline, false);
    pass_live_controllers(pipeline, false);
    // Blocks from now on switch host bypass from their first frame.
    pipeline.host_bypass.settle();
    connected
}

/// The stream goes on with the plugins' current activations while a restart request waits; the
/// application prepares the chain again after it stops the endpoint.
fn defer_restarts(pipeline: &mut Pipeline, deferred: bool) {
    pipeline.restart_deferred = deferred;
    for processor in &pipeline.processors {
        processor.defer_restart(deferred);
    }
}

/// MIDI learn takes live input only: the quanta of an endpoint that enabled it, not blocks.
fn pass_live_controllers(pipeline: &mut Pipeline, enabled: bool) {
    pipeline.midi_learn = enabled;
    for processor in &pipeline.processors {
        processor.set_midi_learn(enabled);
    }
}

fn work(
    pipeline: &mut Pipeline,
    schedule: &Schedule,
    control: &Control,
    mut generation: u64,
    queue: &Receiver<Work>,
    handed_back: &HandBack,
    responder: &Responder,
) -> bool {
    let mut processed = 0;
    loop {
        let bell = control.bell_count();
        loop {
            match queue.try_recv() {
                Ok(Work::Command(mut command)) => {
                    let stop = matches!(command, Command::Realtime(Realtime::Stop));
                    // The application cleared the submitted sequence before it asked, and its
                    // callback submits nothing until the answer: what is submitted from now on
                    // belongs to the adopted generation.
                    if let (Command::Realtime(Realtime::Resync), Some(transport)) =
                        (&command, &pipeline.realtime)
                    {
                        generation = transport.ring.adopt();
                        processed = 0;
                    }
                    pipeline.apply(&mut command);
                    if !handed_back.send(command) {
                        return false;
                    }
                    if stop || pipeline.realtime.is_none() {
                        return true;
                    }
                }
                Ok(Work::Observe(slot, timing)) => pipeline.changes.observe(slot, timing),
                // The application does not send blocks while its endpoint runs.
                Ok(Work::Block { .. }) => {
                    let failure =
                        Failure::new(FailureKind::Processing, crate::errors::REALTIME_RUNNING);
                    if responder.fail(None, failure).is_err() {
                        return false;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
        let submitted = pipeline
            .realtime
            .as_ref()
            .map_or(processed, |transport| transport.ring.submitted());
        while processed < submitted {
            processed += 1;
            let _audit = plughost_core::audit::processing();
            crate::events::with_pool(|| quantum(pipeline, schedule, generation, processed));
        }
        control.wait(bell);
    }
}

/// Processes quantum `sequence` into its lane.
fn quantum(pipeline: &mut Pipeline, schedule: &Schedule, generation: u64, sequence: u64) {
    let Some(mut transport) = pipeline.realtime.take() else {
        return;
    };
    let Transport {
        ring,
        input,
        automation,
        events,
        ..
    } = &mut *transport;
    let taken = match input {
        AudioSamples::F32(input) => ring.take(generation, sequence, input, automation, events),
        AudioSamples::F64(input) => ring.take(generation, sequence, input, automation, events),
    };
    // A lane the application could not have written, or that failed to publish, fails alone.
    let _ = match taken {
        Ok(quantum) => {
            let _interval = schedule.interval(quantum.submitted_at);
            let mut sink = Lane {
                ring,
                quantum: &quantum,
            };
            let processed = audio::process(
                pipeline,
                input,
                &quantum.context,
                plughost_core::render::BlockAutomation::new(automation, &[]),
                events,
                &mut sink,
            );
            processed.or_else(|_| {
                ring.fail(
                    generation,
                    sequence,
                    Some(&quantum),
                    None,
                    FailureKind::Protocol,
                )
            })
        }
        Err(_) => ring.fail(generation, sequence, None, None, FailureKind::Protocol),
    };
    pipeline.realtime = Some(transport);
}

/// A quantum's result, published in its lane.
struct Lane<'a> {
    ring: &'a mut Ring,
    quantum: &'a Quantum,
}

impl Lane<'_> {
    fn failed(&mut self, slot: Option<usize>, kind: FailureKind) -> io::Result<()> {
        let quantum = self.quantum;
        self.ring.fail(
            quantum.generation,
            quantum.sequence,
            Some(quantum),
            slot,
            kind,
        )
    }
}

impl audio::Sink for Lane<'_> {
    fn fail(&mut self, slot: Option<usize>, failed: audio::Failed) -> io::Result<()> {
        self.failed(slot, failed.kind())
    }

    fn reject(&mut self, slot: Option<usize>, _error: InputError) -> io::Result<()> {
        self.failed(slot, FailureKind::InvalidInput)
    }

    fn complete_f32(
        &mut self,
        output: &[&[f32]],
        events: &Events,
        slot_events: &[Events],
        timing: audio::ChainTiming,
        refused: &[u64],
    ) -> io::Result<()> {
        let finished = Finished {
            latency: timing.latency,
            latency_changed: timing.latency_changed,
            restart_required: timing.restart_required,
            tail: timing.tail,
            refused: refused.iter().sum(),
        };
        self.ring
            .complete(self.quantum, output, events, slot_events, finished)
    }

    fn complete_f64(
        &mut self,
        output: &[&[f64]],
        events: &Events,
        slot_events: &[Events],
        timing: audio::ChainTiming,
        refused: &[u64],
    ) -> io::Result<()> {
        let finished = Finished {
            latency: timing.latency,
            latency_changed: timing.latency_changed,
            restart_required: timing.restart_required,
            tail: timing.tail,
            refused: refused.iter().sum(),
        };
        self.ring
            .complete(self.quantum, output, events, slot_events, finished)
    }
}
