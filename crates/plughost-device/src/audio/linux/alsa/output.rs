//! The loop of an output: one period of the callback's audio at a time, whenever the device has
//! room for it within the frames that are kept queued.

use std::time::Instant;

use super::pcm::{Device, Fault, rest};
use super::worker::Shared;
use crate::audio::backend::{Call, Driver, Follower};
use crate::audio::clock::Evened;

/// The input of an output's calls.
pub(super) enum Input {
    None,
    /// That of another device.
    Bridged(Box<Follower>),
    /// That of the output's own card, at its rate and with its period.
    SameCard(Device),
}

/// A device that plays.
pub(super) struct Playing {
    pub output: Device,
    input: Input,
    plays: Evened,
    /// When the last call began.
    last: Option<Instant>,
    /// What was lost since the last call.
    lost: Option<u64>,
    /// A call was made since the last start.
    called: bool,
}

impl Playing {
    pub(super) fn new(output: Device, input: Input) -> Playing {
        Playing {
            output,
            input,
            plays: Evened::default(),
            last: None,
            lost: None,
            called: false,
        }
    }

    pub(super) fn start(&mut self) -> Result<(), Fault> {
        self.called = false;
        self.output.fill()?;
        if let Input::SameCard(input) = &self.input {
            input.start()?;
        }
        self.output.start()
    }

    /// Starts anew after `fault`.
    fn restart(&mut self, fault: Fault) -> Result<(), Fault> {
        // A device that fails again at once does not keep the thread from ever sleeping.
        rest(self.output.length(0.25));
        self.output.halt(fault)?;
        let short = matches!(fault, Fault::Lost) && !self.called;
        // Linked devices stop together, so neither is made ready before both have stopped, and
        // which of them lost shows only in what it holds.
        let mut full = false;
        if let Input::SameCard(input) = &mut self.input {
            input.halt(Fault::Lost)?;
            full = short && input.is_full();
            if full {
                input.lengthen()?;
            }
            input.prepare()?;
        }
        if short && !full {
            self.output.lengthen()?;
        }
        self.output.prepare()?;
        self.start()
    }

    /// Calls `driver` until `stream` is over, or the device ends with the fault returned.
    pub(super) fn run(&mut self, stream: &Shared, driver: &mut Driver) -> Result<(), Fault> {
        while let Err(fault) = self.play(stream, driver) {
            // The callback heard nothing of a start that no call followed.
            if self.called {
                self.lost = Some(0);
            }
            self.restart(fault)?;
        }
        Ok(())
    }

    fn play(&mut self, stream: &Shared, driver: &mut Driver) -> Result<(), Fault> {
        let (period, rate) = (self.output.period, self.output.sample_rate);
        while !stream.is_over() {
            let look = self.output.look()?;
            let missing = (look.waiting + period).saturating_sub(self.output.queued);
            if missing > 0 {
                self.output.wait(missing, stream)?;
                continue;
            }
            let mut recorded = None;
            if let Input::SameCard(input) = &mut self.input {
                let look = input.look()?;
                if look.waiting < period {
                    input.wait(period - look.waiting, stream)?;
                    continue;
                }
                recorded = look.arrived(0, rate);
            }
            // After a hold-up several periods are due at once. A callback that hands each to another
            // process needs time to get one back before the next.
            let left = self.last.map(|last| {
                (last + self.output.length(0.5)).saturating_duration_since(Instant::now())
            });
            if let Some(time) = left.filter(|left| !left.is_zero()) {
                rest(time);
                continue;
            }
            // A plug-in may run dry without telling.
            if look.delay == 0 {
                self.lost = Some(0);
            }
            if let Input::SameCard(input) = &mut self.input {
                input.read()?;
            }
            let lost = self.lost.take();
            if lost.is_some() {
                self.plays.restart();
            }
            self.last = Some(look.now);
            self.called = true;
            let dry = look.plays(rate);
            let call = Call {
                frames: period,
                now: look.now,
                input: recorded,
                output: Some(self.plays.next(dry, self.output.length(1.0).as_secs_f64())),
                lost,
            };
            let output = &mut self.output;
            let write = |channel, first, from: &[f32]| output.put(channel, first, from);
            match &mut self.input {
                Input::None => driver.run(&call, |_, _, _| {}, write),
                Input::Bridged(follower) => {
                    let call = follower.follow(&call);
                    let read =
                        |channel, first, into: &mut [f32]| follower.read(channel, first, into);
                    driver.run(&call, read, write);
                }
                Input::SameCard(input) => {
                    let read = |channel, first, into: &mut [f32]| input.get(channel, first, into);
                    driver.run(&call, read, write);
                }
            }
            // The callback took longer than what was queued.
            if dry <= Instant::now() && self.output.look()?.delay == 0 {
                self.lost = Some(0);
            }
            self.output.write()?;
        }
        Ok(())
    }
}
