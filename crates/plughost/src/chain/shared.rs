//! Prepared shared transport. Caller output is written only after the helper completes a block.
use plughost_core::ipc::shared::{Descriptor, SharedAudio, SlotConfig};
use plughost_core::{BlockContext, Events, Failure, FailureKind};

use super::*;

pub(super) struct Transport {
    pub memory: SharedAudio,
    sequence: u64,
    events: Events,
    /// The chosen slots' output events of the last block processed.
    pub slot_events: Vec<Events>,
    /// Room to read them into before the block is known to have succeeded.
    slot_scratch: Vec<Events>,
}

pub(super) fn storage_error(error: std::io::Error) -> Error {
    Error::Operation {
        slot: None,
        failure: Failure::new(FailureKind::Configuration, error.to_string()),
    }
}

impl Chain {
    pub(super) fn prepare_transport(
        &mut self,
        candidate: &Transport,
        request: impl FnOnce(u64) -> Request<'static>,
    ) -> Result<Response, Error> {
        let timeout = if self.config.is_some() {
            self.timeouts.load
        } else {
            self.timeouts.control
        };
        let result = self
            .helper
            .prepare_shared(&candidate.memory, request, timeout);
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
    pub(super) fn transport_candidate(&mut self, config: SlotConfig) -> Result<Transport, Error> {
        let generation = self.generation + 1;
        self.generation = generation;
        let memory = SharedAudio::new(Descriptor { generation, config }).map_err(storage_error)?;
        let blocks = || {
            (0..config.event_slots)
                .map(|_| Events::for_block())
                .collect()
        };
        Ok(Transport {
            memory,
            sequence: 0,
            events: Events::for_block(),
            slot_events: blocks(),
            slot_scratch: blocks(),
        })
    }

    pub(super) fn protocol_error(&mut self) -> Error {
        self.helper.kill(FailureKind::Protocol);
        self.shared = None;
        Error::Protocol
    }
}

impl Chain {
    pub(super) fn process_shared<S: crate::Sample>(
        &mut self,
        context: &BlockContext,
        input: &[&[S]],
        output: &mut [&mut [S]],
        automation: plughost_core::render::BlockAutomation<'_>,
        events: &Events,
        produced: &mut Events,
    ) -> Result<(), Error> {
        let mut transport = self.shared.take().ok_or(Error::NotPrepared)?;
        let result = (|| {
            transport.sequence += 1;
            let submission = transport
                .memory
                .write_ramped_input(
                    transport.sequence,
                    context.frames,
                    input,
                    automation,
                    events,
                )
                .map_err(|_| Error::Protocol)?;
            let reply = self.helper.request(
                Request::Process {
                    context: *context,
                    submission,
                },
                self.timeouts.process,
            )?;
            let Response::Processed {
                submission: completed,
                events: event_count,
                latency,
                tail,
            } = reply
            else {
                return Err(Error::Protocol);
            };
            if completed != submission {
                return Err(Error::Protocol);
            }
            let config = self.config.as_ref().ok_or(Error::NotPrepared)?;
            let event_ports = config.event_outputs();
            for (index, (&slot, events)) in config
                .event_output_slots
                .iter()
                .zip(&mut transport.slot_scratch)
                .enumerate()
            {
                let ports = config.slots[slot].events.outputs.len();
                transport
                    .memory
                    .read_slot_events(submission, index, ports, events)
                    .map_err(|_| Error::Protocol)?;
            }
            transport
                .memory
                .read_output(
                    submission,
                    output,
                    event_count,
                    event_ports,
                    &mut transport.events,
                )
                .map_err(|_| Error::Protocol)?;
            produced.clear();
            for event in &transport.events {
                // A block's events, which one block's room holds.
                produced
                    .push(event)
                    .map_err(|error| Error::Input { slot: None, error })?;
            }
            std::mem::swap(&mut transport.slot_events, &mut transport.slot_scratch);
            self.latency = latency;
            self.tail = tail;
            Ok(())
        })();
        match &result {
            Err(Error::Protocol) => {
                self.helper.kill(FailureKind::Protocol);
            }
            Err(Error::Crashed { .. } | Error::TimedOut { .. } | Error::Cancelled { .. }) => {}
            _ => {
                self.shared = Some(transport);
            }
        }
        result
    }
}
