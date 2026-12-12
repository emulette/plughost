//! Event routing between the chain's event inputs, its slots and its event outputs. The plan
//! resolves native port IDs to the indices processors use, on the control thread; blocks reuse
//! storage reserved with it.
use plughost_core::internal::{NoteLedger, sent_events, validate_event_budget};
use plughost_core::{
    AudioDirection, Event, EventPortInfo, EventSource, Events, InputError, MAX_BLOCK_EVENTS,
    MAX_BLOCK_SYSEX_BYTES, RoutedChainConfig,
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
    /// How many event output ports the plugin has.
    output_ports: usize,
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
    /// The notes and pedals each slot sent before a reset or a host bypass switch, which each
    /// block sends releases of until one completes.
    ending: Vec<NoteLedger>,
    /// Whether each slot's host bypass was on in the last block.
    bypassed: Vec<bool>,
    /// Each slot's input events on their way through its host bypass, for the slots that have a
    /// dry path.
    delays: Vec<Option<EventDelay>>,
}

/// A slot's input events on their way through its host bypass, late by the slot's latency, as
/// its dry audio is. Like the dry audio, the line runs whether or not the bypass is on, so that
/// the events of the latency before a switch come out after it. Events not due in the block wait
/// in room for as many blocks as the latency spans, up to [`DELAY_BLOCKS`], and a ledger of the
/// notes and pedals let in keeps room for their releases there.
pub(crate) struct EventDelay {
    delay: usize,
    /// Events not yet due, by their offset from the next block's start, and room to move them
    /// on: `None` without latency.
    waiting: Option<(Events, Events)>,
    /// How many events the waiting room holds.
    room: usize,
    notes: NoteLedger,
}

/// The most blocks' events a bypassed slot's events wait in.
const DELAY_BLOCKS: usize = 2;

impl EventDelay {
    /// A line `delay` frames long, for blocks of at most `max_block` frames.
    pub fn new(delay: usize, max_block: usize) -> EventDelay {
        let blocks = delay.div_ceil(max_block.max(1)).min(DELAY_BLOCKS);
        let waiting = (delay > 0).then(|| {
            let room =
                || Events::with_room(blocks * MAX_BLOCK_EVENTS, blocks * MAX_BLOCK_SYSEX_BYTES);
            (room(), room())
        });
        EventDelay {
            delay,
            waiting,
            room: blocks * MAX_BLOCK_EVENTS,
            notes: NoteLedger::new(),
        }
    }

    fn clear(&mut self) {
        if let Some((waiting, _)) = &mut self.waiting {
            waiting.clear();
        }
        self.notes.clear();
    }

    /// Lets `events` in, late by the delay, and moves those due in a block of `frames` into
    /// `into`, which `sent` admits up to `limit` events, or drops them without `into`. Returns
    /// how many found no room.
    fn pass<'a>(
        &mut self,
        events: impl Iterator<Item = Event<'a>>,
        frames: usize,
        mut into: Option<(&mut Events, &mut NoteLedger)>,
        limit: usize,
    ) -> u64 {
        let mut lost = 0;
        let mut deliver = |event: Event<'_>, lost: &mut u64| {
            if let Some((into, sent)) = &mut into
                && !sent.admit(event, into, limit)
            {
                *lost += 1;
            }
        };
        let Some((waiting, next)) = &mut self.waiting else {
            for event in events {
                deliver(event, &mut lost);
            }
            return lost;
        };
        for event in events {
            if !self
                .notes
                .admit(event.at(event.offset + self.delay), waiting, self.room)
            {
                lost += 1;
            }
        }
        next.clear();
        for event in &*waiting {
            if event.offset < frames {
                deliver(event, &mut lost);
            } else if !next.push_within_capacity(event.at(event.offset - frames)) {
                lost += 1;
            }
        }
        std::mem::swap(waiting, next);
        lost
    }
}

impl EventBuffers {
    /// After the plugins were reset: they hold no notes, and each slot owes releases for the
    /// notes it sent, on top of those a block has not delivered yet.
    /// Puts `delay` in place of `slot`'s event delay, which goes back in `delay`.
    pub fn replace_delay(&mut self, slot: usize, delay: &mut Option<EventDelay>) {
        std::mem::swap(&mut self.delays[slot], delay);
    }

    pub fn reset(&mut self) {
        for delay in self.delays.iter_mut().flatten() {
            delay.clear();
        }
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
                let output_ports = ports[slot]
                    .iter()
                    .filter(|port| port.direction == AudioDirection::Output)
                    .count();
                Ok(SlotPlan {
                    inputs,
                    output_ports,
                    outputs,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            slots,
            output_slots: config.event_output_slots.clone(),
        })
    }

    /// Reserved buffers for the plan, with an event delay for each slot with a dry path, as
    /// long as its latency in `delays`, for blocks of at most `max_block` frames.
    pub fn buffers(&self, delays: &[Option<usize>], max_block: usize) -> EventBuffers {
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
            bypassed: vec![false; self.slots.len()],
            delays: delays
                .iter()
                .map(|delay| delay.map(|delay| EventDelay::new(delay, max_block)))
                .collect(),
        }
    }

    /// What `slot` sends in this block of `frames`: the releases it owes after a reset or a
    /// host bypass switch, at offset 0, then what its plugin produced, or, while its host bypass
    /// is on (`bypassed`), its input events late by its latency, from each event input to the
    /// event output of its index; the plugin has no output for the others. Events that find no
    /// room count as refused.
    pub fn send(&self, slot: usize, buffers: &mut EventBuffers, bypassed: bool, frames: usize) {
        let EventBuffers {
            inputs,
            produced,
            sent,
            released,
            sent_notes,
            refused,
            ending,
            bypassed: was,
            delays,
            ..
        } = buffers;
        // The plugin's events stop, or start again, from the block's start: the notes either
        // side sent end there.
        if was[slot] != bypassed {
            was[slot] = bypassed;
            ending[slot].absorb(&mut sent_notes[slot]);
        }
        let sent = &mut sent[slot];
        let notes = &mut sent_notes[slot];
        sent.clear();
        let mut lost = ending[slot].releases(0, sent);
        released[slot] = sent.len();
        let delay = delays[slot].as_mut();
        if let Some(delay) = delay {
            let ports = self.slots[slot].output_ports;
            let events = inputs[slot].iter().filter(|event| event.port < ports);
            // As many as a plugin's own output holds.
            let limit = sent.len() + MAX_BLOCK_EVENTS;
            if bypassed {
                lost += delay.pass(events, frames, Some((&mut *sent, &mut *notes)), limit);
            } else {
                delay.pass(events, frames, None, limit);
            }
        }
        if !bypassed || delays[slot].is_none() {
            for event in &produced[slot] {
                if sent.push_within_capacity(event) {
                    notes.record(&event);
                } else {
                    lost += 1;
                }
            }
        }
        refused[slot] += lost;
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

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
