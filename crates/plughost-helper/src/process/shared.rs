//! Local input storage filled from the shared mapping, and shared-output publication, on the
//! processing thread.
use std::io;

use plughost_core::ipc::shared::{Descriptor, SharedAudio, Submission, transfer};
use plughost_core::ipc::{AudioSamples, Response};
use plughost_core::render::{AutomationRamp, BlockAutomation};
use plughost_core::{
    AutomationEvent, BlockContext, Events, Failure, FailureKind, InputError, MAX_BLOCK_EVENTS,
};

use super::{Pipeline, audio};
use crate::Responder;

pub(crate) struct Transport {
    memory: SharedAudio,
    input: AudioSamples,
    automation: Vec<AutomationEvent>,
    ramps: Vec<AutomationRamp>,
    events: Events,
}

impl Transport {
    pub fn receive(
        receiver: &transfer::Receiver,
        descriptor: Descriptor,
        handle: u64,
    ) -> io::Result<Self> {
        // SAFETY: the parent creates and transfers one immutable-size backing file per request.
        // The private connection supplies its exact descriptor and unique handle token once.
        let memory = unsafe { receiver.receive(descriptor, handle) }?;
        let input = descriptor.config.input_storage()?;
        Ok(Self {
            memory,
            input,
            automation: Vec::with_capacity(MAX_BLOCK_EVENTS),
            // A segment takes the room of two points.
            ramps: Vec::with_capacity(MAX_BLOCK_EVENTS / 2),
            events: Events::for_block(),
        })
    }
    pub fn descriptor(&self) -> Descriptor {
        self.memory.descriptor()
    }
}

pub(super) fn process(
    pipeline: &mut Pipeline,
    context: &BlockContext,
    submission: Submission,
    responder: &Responder,
) -> io::Result<()> {
    let Some(mut transport) = pipeline.transport.take() else {
        return responder.fail(
            None,
            Failure::new(
                FailureKind::NotPrepared,
                plughost_core::messages::CHAIN_NOT_PREPARED,
            ),
        );
    };
    let result = (|| {
        let read = match &mut transport.input {
            AudioSamples::F32(input) => transport.memory.read_ramped_input(
                submission,
                input,
                &mut transport.automation,
                &mut transport.ramps,
                &mut transport.events,
            ),
            AudioSamples::F64(input) => transport.memory.read_ramped_input(
                submission,
                input,
                &mut transport.automation,
                &mut transport.ramps,
                &mut transport.events,
            ),
        };
        if let Err(error) = read {
            return responder.fail(None, Failure::new(FailureKind::Protocol, error.to_string()));
        }
        let mut completion = Completion {
            memory: &mut transport.memory,
            submission,
            responder,
        };
        audio::process(
            pipeline,
            &transport.input,
            context,
            BlockAutomation::new(&transport.automation, &transport.ramps),
            &transport.events,
            &mut completion,
        )
    })();
    pipeline.transport = Some(transport);
    result
}

/// The reply to the application's block request: output through the shared slot, the rest over
/// the connection.
pub(super) struct Completion<'a> {
    memory: &'a mut SharedAudio,
    submission: Submission,
    responder: &'a Responder,
}

macro_rules! complete {
    ($sample:ty, $name:ident) => {
        fn $name(
            &mut self,
            output: &[&[$sample]],
            events: &Events,
            slot_events: &[Events],
            timing: audio::ChainTiming,
            refused: &[u64],
        ) -> io::Result<()> {
            for (slot, &count) in refused.iter().enumerate() {
                if count > 0 {
                    self.responder.diagnostics.record_count(
                        plughost_core::DiagnosticSeverity::Warning,
                        crate::errors::refused_events,
                        count,
                        Some(slot),
                        None,
                    );
                }
            }
            let result = self
                .memory
                .write_output(self.submission, output, events)
                .and_then(|()| {
                    slot_events
                        .iter()
                        .enumerate()
                        .try_for_each(|(index, events)| {
                            self.memory
                                .write_slot_events(self.submission, index, events)
                        })
                });
            if let Err(error) = result {
                return self
                    .responder
                    .fail(None, Failure::new(FailureKind::Protocol, error.to_string()));
            }
            self.responder.send(&Response::Processed {
                submission: self.submission,
                events: events.len(),
                latency: timing.latency,
                tail: timing.tail,
            })
        }
    };
}

impl audio::Sink for Completion<'_> {
    fn fail(&mut self, slot: Option<usize>, failed: audio::Failed) -> io::Result<()> {
        self.responder.fail(slot, failed.failure())
    }

    fn reject(&mut self, slot: Option<usize>, error: InputError) -> io::Result<()> {
        self.responder.send(&Response::Rejected { slot, error })
    }

    complete!(f32, complete_f32);
    complete!(f64, complete_f64);
}
