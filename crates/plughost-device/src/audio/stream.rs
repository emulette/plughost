//! An open device, and the callback running on it.

use std::any::Any;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use super::block::AudioBlock;
use super::driver::{Counters, Driver};
use super::format::StreamFormat;
use crate::AudioError;
use crate::ports::next_change;

/// What a device calls with each block. It runs on the device's thread, where the next block is
/// due in as little as a millisecond: it must not allocate, lock or wait. A panic in it may end the
/// process.
///
/// A closure `FnMut(&mut AudioBlock<'_>)` is one.
pub trait AudioCallback: Any + Send {
    /// Reads the block's input and fills its output.
    fn process(&mut self, block: &mut AudioBlock<'_>);
}

impl<F: FnMut(&mut AudioBlock<'_>) + Send + 'static> AudioCallback for F {
    fn process(&mut self, block: &mut AudioBlock<'_>) {
        self(block);
    }
}

/// The way audio goes through a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    /// From the device into the application.
    Input,
    /// From the application out of the device.
    Output,
}

/// A change in a stream's device. The stream does not follow it on its own: the application decides
/// whether to stop it and open a device again, with the same callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StreamChange {
    /// The device of this direction left the system: the output's, where both directions are on one
    /// device. The callback is called no more.
    Disconnected(Direction),
    /// The device now runs at another rate or with other buffers than the stream's
    /// [`StreamFormat`]. The callback is called no more.
    FormatChanged,
    /// The system's default device of this direction, which the stream opened as
    /// [`DeviceChoice::Default`](super::DeviceChoice::Default), is now another one. The stream goes
    /// on with the one before. Not told of ALSA's `default` on Linux, where a sound server takes the
    /// stream along to the new one.
    DefaultChanged(Direction),
    /// The device stopped calling, for a reason the system does not tell.
    Stopped,
}

/// An open device not started yet.
#[doc(hidden)]
pub trait Opened: Send {
    /// Starts calling `driver`.
    ///
    /// # Errors
    ///
    /// [`AudioError`], with `driver`, when the device does not start.
    fn start(
        self: Box<Self>,
        driver: Box<Driver>,
    ) -> Result<Box<dyn Running>, (AudioError, Box<Driver>)>;
}

/// A device that calls its [`Driver`].
#[doc(hidden)]
pub trait Running: Send {
    /// Stops the device and gives the driver back, once no call runs or will come.
    fn stop(self: Box<Self>) -> Box<Driver>;
}

/// An open device that waits for its callback. Dropping it closes the device.
pub struct OpenStream {
    format: StreamFormat,
    device: Box<dyn Opened>,
}

impl OpenStream {
    /// A stream on `device`, which runs at `format`.
    #[doc(hidden)]
    #[must_use]
    pub fn new(format: StreamFormat, device: Box<dyn Opened>) -> OpenStream {
        OpenStream { format, device }
    }

    /// What the device runs at.
    #[must_use]
    pub fn format(&self) -> &StreamFormat {
        &self.format
    }

    /// Starts the device, which calls `callback` from now on.
    ///
    /// # Errors
    ///
    /// [`StartError`](crate::StartError), with the callback, when the device does not start.
    pub fn start<C: AudioCallback>(self, callback: C) -> Result<Stream<C>, crate::StartError<C>> {
        let (driver, counters, changes) = Driver::new(&self.format, Box::new(callback));
        match self.device.start(driver) {
            Ok(running) => Ok(Stream {
                format: self.format,
                running: Some(running),
                counters,
                changes,
                callback: PhantomData,
            }),
            Err((error, driver)) => Err(crate::StartError::new(error, own(driver))),
        }
    }
}

impl std::fmt::Debug for OpenStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenStream")
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}

/// A device that runs a callback. Dropping it stops the device and drops the callback;
/// [`Stream::stop`] keeps the callback.
pub struct Stream<C> {
    format: StreamFormat,
    /// Taken only as the stream ends.
    running: Option<Box<dyn Running>>,
    counters: Arc<Counters>,
    changes: Receiver<StreamChange>,
    callback: PhantomData<fn() -> C>,
}

impl<C: AudioCallback> Stream<C> {
    /// What the device ran at when the stream started.
    #[must_use]
    pub fn format(&self) -> &StreamFormat {
        &self.format
    }

    /// Stops the device and returns the callback, which is called no more.
    #[must_use = "dropping the stream stops it too"]
    #[expect(
        clippy::missing_panics_doc,
        reason = "the device runs until the stream ends, which takes the stream"
    )]
    pub fn stop(mut self) -> C {
        let running = self.running.take().expect("a stream runs until it ends");
        own(running.stop())
    }

    /// How often the device lost audio since the stream started: underruns of its output and
    /// overruns of its input.
    #[must_use]
    pub fn xruns(&self) -> u64 {
        self.counters.xruns()
    }

    /// How often the device called since the stream started. One that stands still belongs to a
    /// device that stopped without telling.
    #[must_use]
    pub fn callbacks(&self) -> u64 {
        self.counters.callbacks()
    }

    /// The next change in the device, waiting up to `timeout` for one; `None` when none came. A
    /// zero `timeout` does not wait.
    #[must_use]
    pub fn next_change(&self, timeout: Duration) -> Option<StreamChange> {
        next_change(&self.changes, timeout)
    }
}

/// The callback `driver` was made with.
fn own<C: AudioCallback>(driver: Box<Driver>) -> C {
    let callback: Box<dyn Any> = driver.into_callback();
    // The stream's type names the callback it was started with, and a device can only return the
    // driver it was given or one of another stream, which is a bug of that device.
    *callback
        .downcast()
        .expect("a device returns the driver it was started with")
}

impl<C> std::fmt::Debug for Stream<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stream")
            .field("format", &self.format)
            .field("xruns", &self.counters.xruns())
            .finish_non_exhaustive()
    }
}

impl<C> Drop for Stream<C> {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            drop(running.stop());
        }
    }
}
