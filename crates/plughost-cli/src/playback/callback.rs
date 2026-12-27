//! The device callback that plays a chain, and what the control thread hands it: another source,
//! or the endpoint of another chain, which it runs beside the one that plays until it gives its
//! audio, and then fades to.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender};
use std::time::Duration;

use plughost::{
    BlockContext, Events, FallbackReason, Layout, RealtimeEndpoint, RealtimeOutput, Transport,
};
use plughost_device::audio::{AudioBlock, AudioCallback};

use super::Wake;
use super::held::Held;
use super::histogram::Histogram;
use super::midi::Midi;
use super::source::Source;
use super::tape::Tape;

/// The channels the callback passes a chain, in each direction: the most any layout has.
const MOST_CHANNELS: usize = Layout::Ambisonics7.channels();
const _: () = {
    let mut index = 0;
    while index < Layout::ALL.len() {
        assert!(Layout::ALL[index].channels() <= MOST_CHANNELS);
        index += 1;
    }
};

/// A chain as the callback plays it: its endpoint, and the buffers of a quantum.
pub(super) struct Deck {
    endpoint: RealtimeEndpoint,
    /// Whether its plugins hold no note yet, or no more: they are given those that are held.
    fresh: bool,
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
}

impl Deck {
    pub(super) fn new(
        endpoint: RealtimeEndpoint,
        inputs: usize,
        outputs: usize,
        quantum: usize,
    ) -> Deck {
        Deck {
            endpoint,
            fresh: true,
            input: vec![vec![0.0; quantum]; inputs.min(MOST_CHANNELS)],
            output: vec![vec![0.0; quantum]; outputs.min(MOST_CHANNELS)],
        }
    }

    pub(super) fn channels(&self) -> (usize, usize) {
        (self.input.len(), self.output.len())
    }

    /// Processes a quantum of the deck's input into its output; `None` for one the endpoint
    /// refused, which is silent.
    fn play(
        &mut self,
        context: &BlockContext,
        notes: &Notes,
        produced: &mut Events,
    ) -> Option<RealtimeOutput> {
        let notes = if self.fresh {
            &notes.opening
        } else {
            &notes.events
        };
        // The channels go to the chain as slices on the stack, so that nothing allocates.
        let input: [&[f32]; MOST_CHANNELS] =
            std::array::from_fn(|channel| self.input.get(channel).map_or(&[][..], Vec::as_slice));
        let (inputs, outputs) = (self.input.len(), self.output.len());
        let mut channels = self.output.iter_mut();
        let mut output: [&mut [f32]; MOST_CHANNELS] =
            std::array::from_fn(|_| channels.next().map_or(&mut [][..], Vec::as_mut_slice));
        let played = self.endpoint.process_audio_f32(
            context,
            &input[..inputs],
            &mut output[..outputs],
            &[],
            notes,
            produced,
        );
        if played.is_err() {
            produced.clear();
            for channel in &mut self.output {
                channel.fill(0.0);
            }
        }
        // A resynchronization ends the notes the plugins hold, and takes none until it is done.
        self.fresh = matches!(
            played,
            Err(_) | Ok(RealtimeOutput::Fallback(FallbackReason::Resync))
        );
        played.ok()
    }
}

/// The notes of a quantum, and the keys held before it.
pub(super) struct Notes {
    events: Events,
    /// The events after a note on for each key held, for a deck whose plugins do not hold them.
    opening: Events,
    /// The keys the source holds, and those of the MIDI input port.
    source: Held,
    port: Held,
    /// Whether another source took the place of the one that holds keys.
    changed: bool,
}

impl Notes {
    pub(super) fn new() -> Notes {
        Notes {
            events: Events::for_block(),
            opening: Events::for_block(),
            source: Held::new(),
            port: Held::new(),
            changed: false,
        }
    }

    /// Takes the notes of a quantum, which `source` and `port` add; `opens` says whether a deck is
    /// to begin with it.
    fn take(
        &mut self,
        opens: bool,
        lost_input: bool,
        source: impl FnOnce(&mut Events),
        port: impl FnOnce(&mut Events),
    ) {
        self.opening.clear();
        self.events.clear();
        if lost_input {
            self.port.release(&mut self.events);
        } else if opens {
            self.port.press(&mut self.opening);
        }
        if std::mem::take(&mut self.changed) {
            self.source.release(&mut self.events);
        } else if opens {
            self.source.press(&mut self.opening);
        }
        let first = self.events.len();
        source(&mut self.events);
        self.source.follow(&self.events, first);
        let first = self.events.len();
        port(&mut self.events);
        self.port.follow(&self.events, first);
        if opens {
            for event in &self.events {
                let _ = self.opening.push(event);
            }
        }
    }
}

/// A chain that is to take the place of the one that plays.
pub(super) struct Coming {
    pub(super) deck: Deck,
    /// Quanta it is to give its own audio for, one after another, before it is faded to.
    pub(super) warm: u64,
    /// Those it gave so far.
    pub(super) given: u64,
    /// Where it is recorded: the tape of the chain that plays, or one of its own channels.
    pub(super) tape: Arc<Tape>,
}

/// What the control thread hands the callback.
pub(super) enum Order {
    Source(Box<Source>),
    /// Fade to this chain once it is warm.
    Fade(Box<Coming>),
    /// Give the chain that is coming back.
    Cancel,
}

/// What the callback hands back, to be dropped outside of it.
pub(super) enum Kept {
    Source {
        #[expect(
            dead_code,
            reason = "it is only kept from being dropped in the callback"
        )]
        before: Box<Source>,
    },
    /// The chain that played until frame `at`, in the place of the one that came.
    Faded {
        #[expect(
            dead_code,
            reason = "it is only kept from being dropped in the callback"
        )]
        before: Box<Coming>,
        at: u64,
    },
    /// The chain that was coming.
    Cancelled {
        #[expect(
            dead_code,
            reason = "it is only kept from being dropped in the callback"
        )]
        coming: Box<Coming>,
    },
}

/// Wakes the control loop once each time the endpoint starts playing its fallback until it is
/// resynchronized, which it does not do on its own. The channel is bounded and never waited on, as
/// the audio thread must not wait: when it is full, the loop's next check resynchronizes.
pub(super) struct ResyncSignal {
    wake: SyncSender<Wake>,
    asking: bool,
}

impl ResyncSignal {
    pub(super) fn new(wake: SyncSender<Wake>) -> ResyncSignal {
        ResyncSignal {
            wake,
            asking: false,
        }
    }

    /// Notes whether a quantum played the fallback for want of a resynchronization.
    fn played(&mut self, resync: bool) {
        if resync && !self.asking {
            let _ = self.wake.try_send(Wake::Resync);
        }
        self.asking = resync;
    }
}

/// The audio callback's state, all reserved before the stream starts. It is called with blocks of
/// one quantum.
pub(super) struct Callback {
    pub(super) deck: Deck,
    pub(super) coming: Option<Box<Coming>>,
    pub(super) source: Box<Source>,
    /// Counts the processing times of the quanta that play.
    pub(super) processed: Arc<Histogram>,
    pub(super) tape: Arc<Tape>,
    /// Frames played.
    pub(super) position: u64,
    /// Quanta since the source began, which time the notes.
    pub(super) quanta: u64,
    pub(super) notes: Notes,
    /// The events the chains produced, in room reserved up front.
    pub(super) produced: Events,
    pub(super) unheard: Events,
    /// The transport at the next quantum: playing, from the first frame on.
    pub(super) transport: Transport,
    /// The MIDI ports' messages in and out.
    pub(super) midi: Midi,
    /// Tells the control loop when the endpoint asks to be resynchronized.
    pub(super) resync: ResyncSignal,
    pub(super) orders: Receiver<Order>,
    /// Has room for all there can be to give back, so that nothing is dropped here.
    pub(super) kept: SyncSender<Kept>,
}

impl Callback {
    /// A new play request after an interruption starts its source from the beginning. No queued
    /// source change, unfinished fade or held note belongs to the new deck.
    pub(super) fn restart(&mut self) {
        self.orders.try_iter().for_each(drop);
        self.coming = None;
        self.quanta = 0;
        self.notes = Notes::new();
        self.midi.restart();
        self.resync.asking = false;
    }

    fn take_orders(&mut self) {
        while let Ok(order) = self.orders.try_recv() {
            let kept = match order {
                Order::Source(mut source) => {
                    std::mem::swap(&mut self.source, &mut source);
                    self.quanta = 0;
                    self.notes.changed = true;
                    Some(Kept::Source { before: source })
                }
                Order::Fade(coming) => {
                    (self.coming.replace(coming)).map(|coming| Kept::Cancelled { coming })
                }
                Order::Cancel => (self.coming.take()).map(|coming| Kept::Cancelled { coming }),
            };
            if let Some(kept) = kept {
                let _ = self.kept.try_send(kept);
            }
        }
    }

    /// Fades from the chain that played to the one that came, over the quantum both gave.
    fn fade(&mut self, mut coming: Box<Coming>, quantum: usize) {
        for (channel, new) in coming.deck.output.iter_mut().enumerate() {
            let old = self.deck.output.get(channel);
            for (frame, sample) in new.iter_mut().enumerate() {
                let share = (frame + 1) as f32 / quantum as f32;
                let old = old.map_or(0.0, |old| old[frame]);
                *sample = old * (1.0 - share) + *sample * share;
            }
        }
        std::mem::swap(&mut self.deck, &mut coming.deck);
        if !Arc::ptr_eq(&self.tape, &coming.tape) {
            coming.tape.begin(self.position);
            std::mem::swap(&mut self.tape, &mut coming.tape);
        }
        let _ = self.kept.try_send(Kept::Faded {
            before: coming,
            at: self.position,
        });
    }
}

impl AudioCallback for Callback {
    fn process(&mut self, block: &mut AudioBlock<'_>) {
        self.take_orders();
        let (quantum, rate, start) = (block.frames(), block.sample_rate(), block.start());
        let plays = (block.output()).map_or(start, |output| output.time().instant());
        let device = block.input();
        let opens = self.deck.fresh || self.coming.as_ref().is_some_and(|coming| coming.deck.fresh);
        self.notes.take(
            opens,
            self.midi.lost_input(start),
            |notes| self.source.notes(self.quanta, quantum, rate, notes),
            |notes| self.midi.take(start, quantum, rate, notes),
        );
        let context = BlockContext::new(quantum).with_transport(self.transport);

        (self.source).fill(self.position, rate, device, &mut self.deck.input);
        let played = (self.deck).play(&context, &self.notes, &mut self.produced);
        let resync = Some(RealtimeOutput::Fallback(FallbackReason::Resync));
        self.resync.played(played == resync);
        if played.is_some() {
            self.midi.give(plays, rate, &self.produced);
        }
        if let Some(mut coming) = self.coming.take() {
            (self.source).fill(self.position, rate, device, &mut coming.deck.input);
            let given = (coming.deck).play(&context, &self.notes, &mut self.unheard);
            coming.given = match given {
                Some(RealtimeOutput::Processed) => coming.given + 1,
                _ => 0,
            };
            if coming.given > coming.warm {
                // The notes the old chain sent on have nothing left that would end them.
                self.midi.release(plays);
                self.fade(coming, quantum);
            } else {
                self.coming = Some(coming);
            }
        }
        if let Some(processing) = self.deck.endpoint.last_processing() {
            self.processed.record(processing);
        }

        self.tape
            .record(&self.deck.input, &self.deck.output, quantum);
        if let Some(output) = block.output() {
            // The device plays as many of the chain's channels as it has, and silence on any more.
            for (played, samples) in output.channels_mut().zip(&self.deck.output) {
                played.copy_from_slice(samples);
            }
        }
        self.source.advance(quantum);
        // A transport that would leave the range plugins can represent, after many years of
        // playing, stays at its last position.
        if let Ok(next) = self.transport.advanced(quantum, rate) {
            self.transport = next;
        }
        self.quanta += 1;
        self.position += quantum as u64;
    }
}

/// How many quanta of `quantum` frames a chain of `latency` frames is to give its audio for
/// before it is faded to: those its latency leaves silent, and a tenth of a second in which one
/// that fails as it first processes does.
pub(super) fn warm(latency: u32, quantum: usize, sample_rate: f64) -> u64 {
    const TRIED: Duration = Duration::from_millis(100);
    let tried = (TRIED.as_secs_f64() * sample_rate) as u64;
    (u64::from(latency) + tried).div_ceil(quantum as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_control_loop_is_woken_once_each_time_a_resynchronization_is_asked() {
        let (wake, wakes) = std::sync::mpsc::sync_channel(8);
        let mut signal = ResyncSignal::new(wake);
        for resync in [false, true, true, true, false, true] {
            signal.played(resync);
        }
        assert_eq!(wakes.try_iter().collect::<Vec<_>>(), [Wake::Resync; 2]);
    }
}
