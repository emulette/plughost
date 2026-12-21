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
    /// The notes and pedals the application received from each output, the chain's then each
    /// chosen slot's, before a reset, which each block sends releases of until one completes.
    /// Until then, the outputs leave out the releases the slots owe: what an output delivered
    /// is what its own ledger knows, events still waiting for the audio included.
    output_ending: Vec<NoteLedger>,
    after_reset: bool,
}

/// The event delay lines of a prepared chain for its timing.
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
    delays: LineDelays,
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
    pub(crate) fn new(
        config: &RoutedChainConfig,
        timing: &AudioTiming,
        dry: &[Option<DryPath>],
    ) -> EventLines {
        let delays = LineDelays::new(config, timing);
        let max_block = config.max_block_size;
        let line = |delay: u32| EventDelay::new(delay as usize, max_block);
        EventLines {
            bypass: delays
                .bypass
                .iter()
                .zip(dry)
                .map(|(&delay, dry)| dry.as_ref().map(|_| line(delay)))
                .collect(),
            external: delays
                .external
                .iter()
                .enumerate()
                .map(|(slot, &delay)| {
                    let routed = config.slots[slot]
                        .events
                        .inputs
                        .iter()
                        .any(|route| matches!(route.source, EventSource::External { .. }));
                    (slot > 0 && routed && delay > 0).then(|| line(delay))
                })
                .collect(),
            outputs: delays
                .outputs
                .iter()
                .map(|&delay| (delay > 0).then(|| line(delay)))
                .collect(),
            delays,
        }
    }

    /// Puts `lines`, of the same plan at another timing, in place of these, which go back in
    /// `lines` to be dropped. What waits in a line moves by the change of delay, to no earlier
    /// than the next block's start: into the new line where that has room for it, or in the
    /// line it waits in otherwise, which stays at the new delay.
    pub(crate) fn retime(&mut self, lines: &mut EventLines) {
        retime(&mut self.bypass, &mut lines.bypass, &lines.delays.bypass);
        retime(
            &mut self.external,
            &mut lines.external,
            &lines.delays.external,
        );
        retime(&mut self.outputs, &mut lines.outputs, &lines.delays.outputs);
        std::mem::swap(&mut self.delays, &mut lines.delays);
    }
}

/// [`EventLines::retime`] for the lines of one kind, at `delays`.
fn retime(old: &mut [Option<EventDelay>], new: &mut [Option<EventDelay>], delays: &[u32]) {
    for ((old, new), &delay) in old.iter_mut().zip(new).zip(delays) {
        let (events, bytes) = old.as_ref().map_or((0, 0), EventDelay::waiting);
        let fits = new.as_ref().map_or(events == 0, |line| {
            events <= line.room && bytes <= line.sysex_room
        });
        match (old.as_mut(), new.as_mut()) {
            (Some(line), _) if !fits => line.shift(delay as usize),
            (Some(old), Some(new)) => new.take(old),
            _ => {}
        }
        if fits {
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
    /// How many bytes of system exclusive data the waiting room holds.
    sysex_room: usize,
    notes: NoteLedger,
}

/// The most blocks' events a line's events wait in.
const DELAY_BLOCKS: usize = 2;

impl EventDelay {
    /// A line `delay` frames long, for blocks of at most `max_block` frames.
    fn new(delay: usize, max_block: usize) -> EventDelay {
        let blocks = delay.div_ceil(max_block.max(1)).clamp(1, DELAY_BLOCKS);
        let waiting = (delay > 0).then(|| {
            let room =
                || Events::with_room(blocks * MAX_BLOCK_EVENTS, blocks * MAX_BLOCK_SYSEX_BYTES);
            (room(), room())
        });
        let blocks = if delay > 0 { blocks } else { 0 };
        EventDelay {
            delay,
            room: blocks * MAX_BLOCK_EVENTS,
            sysex_room: blocks * MAX_BLOCK_SYSEX_BYTES,
            waiting,
            notes: NoteLedger::new(),
        }
    }

    /// How many events wait, and their bytes of system exclusive data.
    fn waiting(&self) -> (usize, usize) {
        self.waiting.as_ref().map_or((0, 0), |(waiting, _)| {
            (waiting.len(), waiting.sysex_bytes())
        })
    }

    /// Takes what waits in `old`, and its ledger, which the room of this line holds, as
    /// [`retime`] checks.
    fn take(&mut self, old: &mut EventDelay) {
        std::mem::swap(&mut self.notes, &mut old.notes);
        let before = old.delay;
        if let (Some((waiting, _)), Some((pending, _))) = (&mut self.waiting, &old.waiting) {
            for event in pending {
                let offset = (event.offset + self.delay).saturating_sub(before);
                let _ = waiting.push_within_capacity(event.at(offset));
            }
        }
    }

    /// Becomes `delay` frames long, moving what waits by the change in the room it has.
    fn shift(&mut self, delay: usize) {
        let before = std::mem::replace(&mut self.delay, delay);
        let Some((waiting, next)) = &mut self.waiting else {
            return;
        };
        next.clear();
        for event in &*waiting {
            let offset = (event.offset + delay).saturating_sub(before);
            let _ = next.push_within_capacity(event.at(offset));
        }
        std::mem::swap(waiting, next);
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
        // What waited goes on first, so that the room holds the events of the blocks the delay
        // spans, not those and the block's own; it waited from earlier blocks, so it is due
        // sooner than any of the block's own.
        next.clear();
        for event in &*waiting {
            if event.offset < frames {
                deliver(event, &mut lost);
            } else if !next.push_within_capacity(event.at(event.offset - frames)) {
                lost += 1;
            }
        }
        for event in events {
            let due = event.offset + self.delay;
            if due < frames {
                self.notes.record(&event);
                deliver(event.at(due), &mut lost);
            } else if !self.notes.admit(event.at(due - frames), next, self.room) {
                lost += 1;
            }
        }
        std::mem::swap(waiting, next);
        lost
    }
}

impl EventBuffers {
    /// After the plugins were reset, with fresh lines: they hold no notes, and each slot owes
    /// releases for the notes it sent, on top of those a block has not delivered yet. What
    /// waited in the lines is dropped: the application gets the releases of the notes each
    /// output delivered, at the start of the next block, in place of those the slot owes.
    pub(crate) fn reset(&mut self) {
        for notes in &mut self.external_notes {
            notes.clear();
        }
        let outputs = std::iter::once(&mut self.output_notes).chain(&mut self.slot_output_notes);
        for (ending, notes) in self.output_ending.iter_mut().zip(outputs) {
            ending.absorb(notes);
        }
        self.after_reset = true;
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
    pub(crate) fn complete(&mut self) {
        self.after_reset = false;
        for ending in self.ending.iter_mut().chain(&mut self.output_ending) {
            if !ending.is_empty() {
                ending.clear();
            }
        }
    }
}

impl EventPlan {
    /// Plans validated routing against each prepared slot's native event ports.
    pub(crate) fn new(
        config: &RoutedChainConfig,
        ports: &[Vec<EventPortInfo>],
    ) -> Result<Self, String> {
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
    pub(crate) fn buffers(&self) -> EventBuffers {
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
            output_ending: std::iter::once(())
                .chain(self.output_slots.iter().map(|_| ()))
                .map(|()| NoteLedger::new())
                .collect(),
            after_reset: false,
        }
    }

    /// What `slot` sends in this block of `frames`: the releases it owes after a reset or a
    /// host bypass switch, at offset 0, then what its plugin produced, or, while its host bypass
    /// is on (`bypassed`), its input events late by its latency, from each event input to the
    /// event output of its index; the plugin has no output for the others. Events that find no
    /// room count as refused.
    pub(crate) fn send(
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
    pub(crate) fn gather(
        &self,
        slot: usize,
        chain: &Events,
        buffers: &mut EventBuffers,
        lines: &mut EventLines,
        automation: usize,
        frames: usize,
    ) -> Result<(), InputError> {
        let EventBuffers {
            inputs,
            gathered,
            sent,
            released,
            received_notes,
            refused,
            external,
            external_notes,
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
        let routes = &self.slots[slot].inputs;
        // The chain's events this slot routes wait for its audio arrival. The line moves on
        // with the slot, as its external audio does.
        let chain = match &mut lines.external[slot] {
            Some(line) => {
                let into = &mut external[slot];
                into.clear();
                let routed = chain.iter().filter(|event| {
                    routes
                        .iter()
                        .any(|(_, source)| matches!(*source, Source::External(port) if port == event.port))
                });
                let notes = &mut external_notes[slot];
                refused[slot] += line.pass(routed, frames, Some((into, notes)), MAX_BLOCK_EVENTS);
                &*into
            }
            None => chain,
        };
        gathered.clear();
        let mut lost = 0;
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
    /// chosen slot's into `slot_outputs`, from what each slot sent in a block of `frames`, late
    /// by the latency of the audio path after the slot. Each output's ledger admits them, and
    /// those that do not fit count as refused by the slot that sent them.
    pub(crate) fn output(&self, buffers: &mut EventBuffers, lines: &mut EventLines, frames: usize) {
        let EventBuffers {
            sent,
            output,
            slot_outputs,
            output_notes,
            slot_output_notes,
            refused,
            collected,
            output_ending,
            after_reset,
            released,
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
        for (((slot, into, notes), line), ending) in
            outputs.zip(&mut lines.outputs).zip(&*output_ending)
        {
            into.clear();
            // After a reset, the releases of what the application received go first, in place
            // of those the slot owes.
            let owed = if *after_reset {
                refused[slot] += ending.releases(0, into);
                released[slot]
            } else {
                0
            };
            let ports = &self.slots[slot].outputs;
            let events = sent[slot].iter().skip(owed).filter_map(|event| {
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
