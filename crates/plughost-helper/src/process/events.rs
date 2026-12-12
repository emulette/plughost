//! Event routing between the chain's event inputs, its slots and its event outputs. The plan
//! resolves native port IDs to the indices processors use, on the control thread; blocks reuse
//! storage reserved with it.
use plughost_core::internal::{NoteLedger, sent_events, validate_event_budget};
use plughost_core::{
    AudioDirection, EventPortInfo, EventSource, Events, InputError, MAX_BLOCK_EVENTS,
    RoutedChainConfig,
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
/// sends on, the chain's output, and each chosen slot's; the notes and pedals each slot
/// received and sent, and those of the outputs; and the events each slot's block left out.
/// Capacity for a full block each, and for the releases of a full ledger in what slots send, is
/// reserved when the plan is made.
///
/// Where a later slot's input or an output has no room for all its events, its ledger admits
/// them: it keeps the releases of the notes and pedals it holds in place and refuses new notes
/// and other events once the room left is theirs.
pub(crate) struct EventBuffers {
    pub inputs: Vec<Events>,
    /// A later slot's routed events before they are admitted to its input.
    gathered: Events,
    pub produced: Vec<Events>,
    /// What each slot sends to the next and to the outputs: the releases it owes, then its
    /// plugin's events.
    pub sent: Vec<Events>,
    /// How many of each slot's sent events, at their start, are releases it owes.
    released: Vec<usize>,
    pub output: Events,
    pub slot_outputs: Vec<Events>,
    output_notes: NoteLedger,
    slot_output_notes: Vec<NoteLedger>,
    pub received_notes: Vec<NoteLedger>,
    pub sent_notes: Vec<NoteLedger>,
    /// The events each slot's plugin, input, sending or outputs left out in this block because
    /// a block's room was full.
    pub refused: Vec<u64>,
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
    /// what its plugin produced. Events that find no room count as refused.
    pub fn send(&mut self, slot: usize) {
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
        self.refused[slot] += lost;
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
            gathered: sent_events(),
            produced: self.slots.iter().map(|_| block()).collect(),
            sent: self.slots.iter().map(|_| sent_events()).collect(),
            output: block(),
            slot_outputs: self.output_slots.iter().map(|_| block()).collect(),
            released: vec![0; self.slots.len()],
            output_notes: NoteLedger::new(),
            slot_output_notes: self
                .output_slots
                .iter()
                .map(|_| NoteLedger::new())
                .collect(),
            refused: vec![0; self.slots.len()],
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
    ///
    /// The first slot's events are the application's, which must fit. A later slot's ledger of
    /// the notes it received admits them, and those that do not fit count as refused.
    ///
    /// # Errors
    ///
    /// Fails with the first slot's events that do not fit the block.
    pub fn gather(
        &self,
        slot: usize,
        chain: &Events,
        buffers: &mut EventBuffers,
        automation: usize,
    ) -> Result<(), InputError> {
        let EventBuffers {
            inputs,
            gathered,
            sent,
            released,
            received_notes,
            refused,
            ..
        } = buffers;
        let into = &mut inputs[slot];
        into.clear();
        if slot == 0 {
            for (native, source) in &self.slots[0].inputs {
                if let Source::External(port) = *source {
                    for event in chain.iter().filter(|event| event.port == port) {
                        into.push(event.on_port(*native))?;
                    }
                }
            }
            validate_event_budget(automation, into)?;
            into.sort_by_offset();
            return Ok(());
        }
        let (previous, released) = (&sent[slot - 1], released[slot - 1]);
        gathered.clear();
        let mut lost = 0;
        let routes = &self.slots[slot].inputs;
        for releases in [true, false] {
            for (native, source) in routes {
                let (events, port, skip, take) = match *source {
                    Source::External(_) if releases => continue,
                    Source::External(port) => (chain, port, 0, usize::MAX),
                    Source::Previous(port) if releases => (previous, port, 0, released),
                    Source::Previous(port) => (previous, port, released, usize::MAX),
                };
                for event in events
                    .iter()
                    .skip(skip)
                    .take(take)
                    .filter(|event| event.port == port)
                {
                    if !gathered.push_within_capacity(event.on_port(*native)) {
                        lost += 1;
                    }
                }
            }
        }
        gathered.sort_by_offset();
        let limit = MAX_BLOCK_EVENTS.saturating_sub(automation);
        let notes = &mut received_notes[slot];
        for event in &*gathered {
            if !notes.admit(event, into, limit) {
                lost += 1;
            }
        }
        refused[slot] += lost;
        Ok(())
    }

    /// The chain's output events, the last slot's collected outputs, into `output`, and each
    /// chosen slot's into `slot_outputs`, from what each slot sent. Each output's ledger admits
    /// them, and those that do not fit count as refused by the slot that sent them.
    pub fn output(&self, buffers: &mut EventBuffers) {
        let EventBuffers {
            sent,
            output,
            slot_outputs,
            output_notes,
            slot_output_notes,
            refused,
            ..
        } = buffers;
        let last = self.slots.len() - 1;
        refused[last] += self.collect(last, &sent[last], output, output_notes);
        for ((&slot, into), notes) in self
            .output_slots
            .iter()
            .zip(slot_outputs)
            .zip(slot_output_notes)
        {
            refused[slot] += self.collect(slot, &sent[slot], into, notes);
        }
    }

    /// `slot`'s collected outputs, numbered by their position in the requested outputs. Returns
    /// how many `notes` refused.
    fn collect(
        &self,
        slot: usize,
        sent: &Events,
        into: &mut Events,
        notes: &mut NoteLedger,
    ) -> u64 {
        into.clear();
        let outputs = &self.slots[slot].outputs;
        let mut lost = 0;
        for event in sent {
            if let Some(port) = outputs.iter().position(|&native| native == event.port)
                && !notes.admit(event.on_port(port), into, MAX_BLOCK_EVENTS)
            {
                lost += 1;
            }
        }
        lost
    }
}
