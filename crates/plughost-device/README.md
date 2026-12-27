# plughost-device

[![crates.io](https://img.shields.io/crates/v/plughost-device.svg)](https://crates.io/crates/plughost-device)
[![docs.rs](https://docs.rs/plughost-device/badge.svg)](https://docs.rs/plughost-device)
[![License](https://img.shields.io/crates/l/plughost-device.svg)](https://github.com/emulette/plughost#license)

MIDI input and output devices timed to an application's audio callback, on macOS (CoreMIDI),
Windows (WinMM) and Linux (the ALSA sequencer), through [midir](https://crates.io/crates/midir),
and the audio devices that call it.
It has no part of a plugin host and does not depend on
[plughost](https://crates.io/crates/plughost): the application joins the two, as `plughost run
--midi-input` does, converting each message's bytes to the events of what its callback processes.

- **Input.** `MidiInput::open` returns a `MidiReceiver` the callback takes messages from, each
  with its arrival on the monotonic clock (`Instant`). `quantum_offset` places a message in the
  next quantum at the offset where it arrived in the previous one, so messages keep their spacing
  with one quantum of latency. A message that arrived before the previous quantum started goes at
  offset 0, and one that arrived more than a quantum after it, when a callback comes late, at the
  quantum's last frame.
- **Output.** `MidiOutput::open` returns a `MidiSender` the callback gives messages to, each with
  the time `frame_time` gives it, as an audio device of this crate plays its frame, or, where the
  callback knows only when it was called, `message_time`: a quantum later, plus its offset. A
  thread of the output sends each once its time comes, never before and up to about a millisecond
  after, as it looks at the queue every millisecond, plus the system's sleep precision.
  After stopping the callback, call `MidiOutput::release_notes` on the control thread to cancel
  queued messages and release the notes and pedals sent to the port.
- **Connections.** `next_change` tells when a port leaves the system and when it comes back, which
  the input and output reconnect to on their own: the port of the same system ID where the system
  keeps one (CoreMIDI), otherwise the first port of the same name, which may be another device of
  that name (WinMM, ALSA). On macOS the crate makes its CoreMIDI clients on a thread of its own
  that runs a run loop, through which CoreMIDI tells a process of ports that come and go; an
  application that made a CoreMIDI client of its own before, on a thread without a run loop, hears
  of them only if it runs one there.

- **Audio.** With the feature `audio`, off by default, `audio::StreamRequest` opens an audio device
  on macOS (CoreAudio), Windows (WASAPI, in shared mode) and Linux (PipeWire 1.0 or newer, which is
  loaded where it is there, or ALSA) and calls the application back with planar input and output and
  the time of each. The input may be of another device than the output, or what other programs
  play, on Linux through PipeWire, which macOS and Linux can mute meanwhile and Windows cannot.
  `audio::VirtualDevice` is a device for tests, on every system.

The receiver and the sender sit on queues whose room is reserved when the port opens: the callback
allocates nothing and makes no system call through them. A message that finds a queue full is
dropped and counted. Messages are channel messages and system common and real-time messages of up
to three bytes; system exclusive messages are not carried.

## Playing input in a callback

```rust,no_run
use std::time::Instant;

use plughost_device::{MidiInput, quantum_offset};

fn main() -> Result<(), plughost_device::Error> {
    let (_input, mut receiver) = MidiInput::open("Keyboard")?;
    let (quantum, sample_rate) = (256, 48_000.0);
    let mut previous: Option<Instant> = None;
    // The audio callback, once a quantum:
    let mut callback = move || {
        let start = Instant::now();
        while let Some(message) = receiver.pop_before(start) {
            let offset = previous.map_or(0, |previous| {
                quantum_offset(message.arrival(), previous, quantum, sample_rate)
            });
            // Hand the message's bytes at `offset` to what the callback processes.
            let _ = (message.bytes(), offset);
        }
        previous = Some(start);
    };
    callback();
    Ok(())
}
```

Licensed under either the Apache License, Version 2.0 or the MIT license, at your option.
