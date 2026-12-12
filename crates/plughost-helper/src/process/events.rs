//! Event routing between the chain's event inputs, its slots and its event outputs. The plan
//! resolves native port IDs to the indices processors use, on the control thread; blocks reuse
//! storage reserved with it.
use plughost_core::internal::{NoteLedger, sent_events, validate_event_budget};
use plughost_core::{
    AudioDirection, EventPortInfo, EventSource, Events, InputError, RoutedChainConfig,
};

use crate::errors::EVENT_PORT_PLAN;

#[derive(Clone, Copy)]
enum Source {
    External(usize),
    /// A native output index of the previous slot.
    Previous(usize),
}

struct SlotPlan {
    /// Native input index and its source, in route order.
    inputs: Vec<(usize, Source)>,
    /// Native output indices collected, in the order of the requested output IDs.
    outputs: Vec<usize>,
}

pub(crate) struct EventPlan {
    slots: Vec<SlotPlan>,
    /// The slots whose collected outputs the application receives apart from the chain's.
    output_slots: Vec<usize>,
}

/// Per-slot events of one block: what each slot receives, what its plugin produced and what it
/// sends on, the chain's output, and each chosen slot's; and the notes and pedals each slot
/// received and sent. Capacity for a full block each, and for the releases of a full ledger in
/// what slots send, is reserved when the plan is made.
pub(crate) struct EventBuffers {
    pub inputs: Vec<Events>,
    pub produced: Vec<Events>,
    /// What each slot sends to the next and to the outputs: the releases it owes, then its
    /// plugin's events.
    pub sent: Vec<Events>,
    /// How many of each slot's sent events, at their start, are releases it owes.
    released: Vec<usize>,
    pub output: Events,
    pub slot_outputs: Vec<Events>,
    pub received_notes: Vec<NoteLedger>,
    pub sent_notes: Vec<NoteLedger>,
    /// The notes and pedals each slot sent before a reset, which each block sends releases of
    /// until one completes.
    ending: Vec<NoteLedger>,
}

impl EventBuffers {
    /// After the plugins were reset: they hold no notes, and each slot owes releases for the
    /// notes it sent, on top of those a block has not delivered yet.
    pub fn reset(&mut self) {
        for ((received, sent), ending) in self
            .received_notes
            .iter_mut()
            .zip(&mut self.sent_notes)
            .zip(&mut self.ending)
        {
            received.clear();
            ending.absorb(sent);
        }
    }

    /// What `slot` sends in this block: the releases it owes after a reset, at offset 0, then
    /// what its plugin produced. Returns how many events found no room.
    pub fn send(&mut self, slot: usize) -> u64 {
        let sent = &mut self.sent[slot];
        sent.clear();
        let mut lost = self.ending[slot].releases(0, sent);
        self.released[slot] = sent.len();
        for event in &self.produced[slot] {
            if sent.push_within_capacity(event) {
                self.sent_notes[slot].record(&event);
            } else {
                lost += 1;
            }
        }
        lost
    }

    /// The block completed: the releases it sent reached the outputs, and are owed no more.
    pub fn complete(&mut self) {
        for ending in &mut self.ending {
            if !ending.is_empty() {
                ending.clear();
            }
        }
    }
}

impl EventPlan {
    /// Plans validated routing against each prepared slot's native event ports.
    pub fn new(config: &RoutedChainConfig, ports: &[Vec<EventPortInfo>]) -> Result<Self, String> {
        let index = |slot: usize, direction, id: u64| {
            ports[slot]
                .iter()
                .find(|port| port.direction == direction && port.id == id)
                .map(|port| port.index as usize)
                .ok_or_else(|| format!("{EVENT_PORT_PLAN} (slot {slot}, port {id})"))
        };
        let slots = config
            .slots
            .iter()
            .enumerate()
            .map(|(slot, setup)| {
                let inputs = setup
                    .events
                    .inputs
                    .iter()
                    .map(|route| {
                        let source = match route.source {
                            EventSource::External { port } => Source::External(port),
                            EventSource::Previous { port } => {
                                Source::Previous(index(slot - 1, AudioDirection::Output, port)?)
                            }
                            _ => return Err(format!("{EVENT_PORT_PLAN} (slot {slot})")),
                        };
                        Ok((index(slot, AudioDirection::Input, route.port)?, source))
                    })
                    .collect::<Result<_, String>>()?;
                let outputs = setup
                    .events
                    .outputs
                    .iter()
                    .map(|&port| index(slot, AudioDirection::Output, port))
                    .collect::<Result<_, String>>()?;
                Ok(SlotPlan { inputs, outputs })
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            slots,
            output_slots: config.event_output_slots.clone(),
        })
    }

    pub fn buffers(&self) -> EventBuffers {
        let block = Events::for_block;
        EventBuffers {
            inputs: self.slots.iter().map(|_| block()).collect(),
            produced: self.slots.iter().map(|_| block()).collect(),
            sent: self.slots.iter().map(|_| sent_events()).collect(),
            output: block(),
            slot_outputs: self.output_slots.iter().map(|_| block()).collect(),
            released: vec![0; self.slots.len()],
            received_notes: self.slots.iter().map(|_| NoteLedger::new()).collect(),
            sent_notes: self.slots.iter().map(|_| NoteLedger::new()).collect(),
            ending: self.slots.iter().map(|_| NoteLedger::new()).collect(),
        }
    }

    /// The events `slot` receives on its native input indices: the releases the previous slot
    /// owes after a reset first, then each route's source events in route order, then ordered by
    /// offset, keeping that order at equal offsets. `buffers` holds what the chain's input and
    /// the previous slot sent in this block. They share the block's budget with the slot's
    /// `automation` points.
    pub fn gather(
        &self,
        slot: usize,
        chain: &Events,
        buffers: &mut EventBuffers,
        automation: usize,
    ) -> Result<(), InputError> {
        let (sent, released) = match slot {
            0 => (None, 0),
            _ => (Some(&buffers.sent[slot - 1]), buffers.released[slot - 1]),
        };
        let into = &mut buffers.inputs[slot];
        into.clear();
        let routes = &self.slots[slot].inputs;
        for releases in [true, false] {
            for (native, source) in routes {
                let (events, port, skip, take) = match (*source, sent) {
                    (Source::External(_), _) if releases => continue,
                    (Source::External(port), _) => (chain, port, 0, usize::MAX),
                    (Source::Previous(port), Some(sent)) if releases => (sent, port, 0, released),
                    (Source::Previous(port), Some(sent)) => (sent, port, released, usize::MAX),
                    (Source::Previous(_), None) => continue,
                };
                for event in events
                    .iter()
                    .skip(skip)
                    .take(take)
                    .filter(|event| event.port == port)
                {
                    into.push(event.on_port(*native))?;
                }
            }
        }
        validate_event_budget(automation, into)?;
        into.sort_by_offset();
        Ok(())
    }

    /// The chain's output events, the last slot's collected outputs, into `output`, and each
    /// chosen slot's into `slot_outputs`, from what each slot `sent`.
    pub fn output(&self, sent: &[Events], output: &mut Events, slot_outputs: &mut [Events]) {
        let last = self.slots.len() - 1;
        self.collect(last, &sent[last], output);
        for (&slot, into) in self.output_slots.iter().zip(slot_outputs) {
            self.collect(slot, &sent[slot], into);
        }
    }

    /// `slot`'s collected outputs, numbered by their position in the requested outputs.
    fn collect(&self, slot: usize, sent: &Events, into: &mut Events) {
        into.clear();
        let outputs = &self.slots[slot].outputs;
        for event in sent {
            if let Some(port) = outputs.iter().position(|&native| native == event.port) {
                let _ = into.push(event.on_port(port));
            }
        }
    }
}
