//! Event routing between the chain's event inputs, its slots and its event outputs. The plan
//! resolves native port IDs to the indices processors use, on the control thread; blocks reuse
//! storage reserved with it.
//!
//! Events keep to the chain's audio timeline as its audio does. A slot's events pass to the next
//! slot as the plugin produced them, on the timeline of its output. The chain's input events to
//! a later slot wait for the slot's audio arrival, as its external audio inputs do, and the
//! events an output collects from a slot wait for the latency of the audio path after that slot,
//! so that they stand where the chain's output audio is.
use plughost_core::internal::{NoteLedger, sent_events, validate_event_budget};
use plughost_core::{
    AudioDirection, Event, EventPortInfo, EventSource, Events, InputError, MAX_BLOCK_EVENTS,
    MAX_BLOCK_SYSEX_BYTES, RoutedChainConfig,
};

use super::audio_timing::AudioTiming;
use super::prepared::DryPath;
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
    /// The chain's input events each later slot receives in this block, late by its arrival,
    /// and the notes and pedals among them.
    external: Vec<Events>,
    external_notes: Vec<NoteLedger>,
    /// An output's events from a slot before they wait for the audio after it.
    collected: Events,
}

/// The event delay lines of a prepared chain for its timing. A line with latency has room for
/// what waits; one without is there only to take the events another line left waiting when the
/// latency changes.
pub(crate) struct EventLines {
    /// Each slot's input events on their way through its host bypass, late by its latency, for
    /// the slots with a dry path. Like the dry audio, a line runs whether or not the bypass is
    /// on, so that the events of the latency before a switch come out after it.
    bypass: Vec<Option<EventDelay>>,
    /// The chain's input events on their way to each later slot that routes them, late by the
    /// slot's audio arrival.
    external: Vec<Option<EventDelay>>,
    /// The chain's output events, then each chosen slot's, late by the latency of the audio
    /// path after the slot that sent them.
    outputs: Vec<Option<EventDelay>>,
}

/// The delays of each kind of line, in frames.
struct LineDelays {
    bypass: Vec<u32>,
    external: Vec<u32>,
    outputs: Vec<u32>,
}

impl LineDelays {
    fn new(config: &RoutedChainConfig, timing: &AudioTiming) -> LineDelays {
        let arrivals = timing.arrivals();
        let natives = timing.native_latencies();
        let last = natives.len().saturating_sub(1);
        LineDelays {
            bypass: natives.to_vec(),
            external: arrivals.clone(),
            outputs: std::iter::once(last)
                .chain(config.event_output_slots.iter().copied())
                .map(|slot| {
                    timing
                        .latency()
                        .saturating_sub(arrivals[slot].saturating_add(natives[slot]))
                })
                .collect(),
        }
    }
}

impl EventLines {
    /// The lines of `config` at `timing`, with a bypass line for each slot with a `dry` path.
    /// `previous` is the timing of the lines these replace, if any: a line whose delay was not
    /// zero there takes what waited in it, and so has room whatever its own delay.
    pub fn new(
        config: &RoutedChainConfig,
        timing: &AudioTiming,
        dry: &[Option<DryPath>],
        previous: Option<&AudioTiming>,
    ) -> EventLines {
        let delays = LineDelays::new(config, timing);
        let before = previous.map(|previous| LineDelays::new(config, previous));
        let max_block = config.max_block_size;
        let line = |delay: u32, before: Option<&u32>| {
            EventDelay::new(
                delay as usize,
                before.copied().unwrap_or(0) as usize,
                max_block,
            )
        };
        let waits = |delay: u32, before: Option<&u32>| delay > 0 || before.is_some_and(|&d| d > 0);
        EventLines {
            bypass: delays
                .bypass
                .iter()
                .enumerate()
                .map(|(slot, &delay)| {
                    dry[slot]
                        .as_ref()
                        .map(|_| line(delay, before.as_ref().map(|b| &b.bypass[slot])))
                })
                .collect(),
            external: delays
                .external
                .iter()
                .enumerate()
                .map(|(slot, &delay)| {
                    let before = before.as_ref().map(|b| &b.external[slot]);
                    let routed = config.slots[slot]
                        .events
                        .inputs
                        .iter()
                        .any(|route| matches!(route.source, EventSource::External { .. }));
                    (slot > 0 && routed && waits(delay, before)).then(|| line(delay, before))
                })
                .collect(),
            outputs: delays
                .outputs
                .iter()
                .enumerate()
                .map(|(index, &delay)| {
                    let before = before.as_ref().map(|b| &b.outputs[index]);
                    waits(delay, before).then(|| line(delay, before))
                })
                .collect(),
        }
    }

    /// Puts `lines`, of the same plan at another timing, in place of these, which go back in
    /// `lines`. Each takes what waits in the line it replaces, moved by the change of delay and
    /// no earlier than the next block's start.
    pub fn retime(&mut self, lines: &mut EventLines) {
        let pairs = self
            .bypass
            .iter_mut()
            .zip(&mut lines.bypass)
            .chain(self.external.iter_mut().zip(&mut lines.external))
            .chain(self.outputs.iter_mut().zip(&mut lines.outputs));
        for (old, new) in pairs {
            if let (Some(old), Some(new)) = (old.as_mut(), new.as_mut()) {
                new.take(old);
            }
            std::mem::swap(old, new);
        }
    }
}

/// Events on their way through a line, late by its delay. Events not due in the block wait in
/// room for as many blocks as the delay spans, up to [`DELAY_BLOCKS`], and a ledger of the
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
    /// A line `delay` frames long, for blocks of at most `max_block` frames, which takes the
    /// events of a line `before` frames long.
    fn new(delay: usize, before: usize, max_block: usize) -> EventDelay {
        let blocks = if before > 0 {
            DELAY_BLOCKS
        } else {
            delay.div_ceil(max_block.max(1)).clamp(1, DELAY_BLOCKS)
        };
        let waiting = (delay > 0 || before > 0).then(|| {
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

    /// Takes what waits in `old`, moved by the change of delay and no earlier than the next
    /// block's start. Its room is at least as large as the old line's, so all of it fits.
    fn take(&mut self, old: &mut EventDelay) {
        std::mem::swap(&mut self.notes, &mut old.notes);
        if let (Some((waiting, _)), Some((pending, _))) = (&mut self.waiting, &old.waiting) {
            for event in pending {
                let offset = (event.offset + self.delay).saturating_sub(old.delay);
                let _ = waiting.push_within_capacity(event.at(offset));
            }
        }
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
    /// After the plugins were reset, with fresh lines: they hold no notes, and each slot owes
    /// releases for the notes it sent, on top of those a block has not delivered yet.
    pub fn reset(&mut self) {
        for notes in &mut self.external_notes {
            notes.clear();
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

    /// Reserved buffers for the plan.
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
            bypassed: vec![false; self.slots.len()],
            external: self
                .slots
                .iter()
                .enumerate()
                .map(|(slot, plan)| {
                    let routed = plan
                        .inputs
                        .iter()
                        .any(|(_, source)| matches!(source, Source::External(_)));
                    if slot > 0 && routed {
                        block()
                    } else {
                        Events::new()
                    }
                })
                .collect(),
            external_notes: self.slots.iter().map(|_| NoteLedger::new()).collect(),
            collected: sent_events(),
        }
    }

    /// What `slot` sends in this block of `frames`: the releases it owes after a reset or a
    /// host bypass switch, at offset 0, then what its plugin produced, or, while its host bypass
    /// is on (`bypassed`), its input events late by its latency, from each event input to the
    /// event output of its index; the plugin has no output for the others. Events that find no
    /// room count as refused.
    pub fn send(
        &self,
        slot: usize,
        buffers: &mut EventBuffers,
        lines: &mut EventLines,
        bypassed: bool,
        frames: usize,
    ) {
        let EventBuffers {
            inputs,
            produced,
            sent,
            released,
            sent_notes,
            refused,
            ending,
            bypassed: was,
            ..
        } = buffers;
        let delays = &mut lines.bypass;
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
        lines: &EventLines,
        automation: usize,
    ) -> Result<(), InputError> {
        let EventBuffers {
            inputs,
            gathered,
            sent,
            released,
            received_notes,
            refused,
            external,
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
        let chain = if lines.external[slot].is_some() {
            &external[slot]
        } else {
            chain
        };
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

    /// Passes the chain's input events of a block of `frames` through the lines of the later
    /// slots that route them, once the first slot took its own. The events that find no room
    /// count as refused by the slot they wait for.
    pub fn delay_external(
        &self,
        chain: &Events,
        buffers: &mut EventBuffers,
        lines: &mut EventLines,
        frames: usize,
    ) {
        let EventBuffers {
            external,
            external_notes,
            refused,
            ..
        } = buffers;
        for (slot, line) in lines.external.iter_mut().enumerate() {
            if let Some(line) = line {
                let into = &mut external[slot];
                into.clear();
                let notes = &mut external_notes[slot];
                refused[slot] +=
                    line.pass(chain.iter(), frames, Some((into, notes)), MAX_BLOCK_EVENTS);
            }
        }
    }

    /// The chain's output events, the last slot's collected outputs, into `output`, and each
    /// chosen slot's into `slot_outputs`, from what each slot sent in a block of `frames`, late
    /// by the latency of the audio path after the slot. Each output's ledger admits them, and
    /// those that do not fit count as refused by the slot that sent them.
    pub fn output(&self, buffers: &mut EventBuffers, lines: &mut EventLines, frames: usize) {
        let EventBuffers {
            sent,
            output,
            slot_outputs,
            output_notes,
            slot_output_notes,
            refused,
            collected,
            ..
        } = buffers;
        let last = self.slots.len() - 1;
        let outputs = std::iter::once((last, output, output_notes)).chain(
            self.output_slots
                .iter()
                .copied()
                .zip(slot_outputs)
                .zip(slot_output_notes)
                .map(|((slot, into), notes)| (slot, into, notes)),
        );
        for ((slot, into, notes), line) in outputs.zip(&mut lines.outputs) {
            into.clear();
            let ports = &self.slots[slot].outputs;
            let events = sent[slot].iter().filter_map(|event| {
                let port = ports.iter().position(|&native| native == event.port)?;
                Some(event.on_port(port))
            });
            refused[slot] += match line {
                Some(line) => {
                    collected.clear();
                    for event in events {
                        let _ = collected.push_within_capacity(event);
                    }
                    line.pass(
                        collected.iter(),
                        frames,
                        Some((into, notes)),
                        MAX_BLOCK_EVENTS,
                    )
                }
                None => {
                    let mut lost = 0;
                    for event in events {
                        if !notes.admit(event, into, MAX_BLOCK_EVENTS) {
                            lost += 1;
                        }
                    }
                    lost
                }
            };
        }
    }
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
