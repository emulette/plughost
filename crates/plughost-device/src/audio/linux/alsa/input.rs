//! The loop of an input: every whole period the device has, at each wake.

use super::pcm::{Device, Fault, rest};
use super::worker::Shared;
use crate::audio::backend::{Call, Driver, Feeder};

/// What gets an input's periods.
pub(super) enum Sink<'a> {
    Driver(&'a mut Driver),
    Feeder(&'a mut Feeder),
}

/// A device that records.
pub(super) struct Recording {
    pub device: Device,
    /// What was lost since the last call.
    lost: Option<u64>,
    /// A call was made since the last start.
    called: bool,
}

impl Recording {
    pub(super) fn new(device: Device) -> Recording {
        Recording {
            device,
            lost: None,
            called: false,
        }
    }

    /// Gives `sink` the periods until `stream` is over, or the device ends with the fault
    /// returned.
    pub(super) fn run(&mut self, stream: &Shared, sink: &mut Sink<'_>) -> Result<(), Fault> {
        while let Err(fault) = self.record(stream, sink) {
            // The sink heard nothing of a start that no call followed.
            if self.called {
                self.lost = Some(0);
            }
            self.restart(fault)?;
        }
        Ok(())
    }

    /// Starts anew after `fault`.
    fn restart(&mut self, fault: Fault) -> Result<(), Fault> {
        // A device that fails again at once does not keep the thread from ever sleeping.
        rest(self.device.length(0.25));
        self.device.halt(fault)?;
        if matches!(fault, Fault::Lost) && !self.called {
            self.device.lengthen()?;
        }
        self.called = false;
        self.device.prepare()?;
        self.device.start()
    }

    fn record(&mut self, stream: &Shared, sink: &mut Sink<'_>) -> Result<(), Fault> {
        let (period, rate) = (self.device.period, self.device.sample_rate);
        while !stream.is_over() {
            let look = self.device.look()?;
            if look.waiting < period {
                self.device.wait(period - look.waiting, stream)?;
                continue;
            }
            for index in 0..look.waiting / period {
                self.device.read()?;
                self.called = true;
                let call = Call {
                    frames: period,
                    now: look.now,
                    input: look.arrived(index * period, rate),
                    output: None,
                    lost: self.lost.take(),
                };
                let device = &self.device;
                let read = |channel, first, into: &mut [f32]| device.get(channel, first, into);
                match sink {
                    Sink::Driver(driver) => driver.run(&call, read, |_, _, _| {}),
                    Sink::Feeder(feeder) => feeder.feed(&call, read),
                }
            }
        }
        Ok(())
    }
}
