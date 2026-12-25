# plughost-for-asio

[![crates.io](https://img.shields.io/crates/v/plughost-for-asio.svg)](https://crates.io/crates/plughost-for-asio)
[![docs.rs](https://docs.rs/plughost-for-asio/badge.svg)](https://docs.rs/plughost-for-asio)
[![License](https://img.shields.io/crates/l/plughost-for-asio.svg)](https://github.com/emulette/plughost#license)

Opens ASIO drivers on Windows as audio devices of
[plughost-device](https://crates.io/crates/plughost-device). An audio interface's ASIO driver goes
around the system's mixer, and so around its latency, and gives the interface's input and output in
one call. The crate has no part of a plugin host. It is empty on other systems.

`devices` lists the drivers whose hardware is there, and `open` opens one for a `StreamRequest` that
names it by its ID. For a request that names none, `open` returns `AudioError::NoDevice` without
loading any, so that an application can go on to the system's devices:

```rust,no_run
use plughost_device::AudioError;
use plughost_device::audio::{AudioBlock, DeviceChoice, OpenStream, StreamRequest};

fn open(request: &StreamRequest) -> Result<OpenStream, AudioError> {
    match plughost_for_asio::open(request) {
        Err(AudioError::NoDevice) => request.open(),
        opened => opened,
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let driver = plughost_for_asio::devices()?.into_iter().next().ok_or("no driver")?;
    let request = StreamRequest::output(DeviceChoice::Id(driver.id)).with_frames(128);
    let opened = open(&request)?;
    println!("{}: {:?}", driver.name, opened.format());
    let stream = opened.start(|block: &mut AudioBlock<'_>| {
        // Fill the block's output, which is silence, here.
        let _ = block.output();
    })?;
    std::thread::park();
    drop(stream);
    Ok(())
}
```

- A process has one stream of this crate at a time. A driver's input goes only with its own output.
- When a driver asks to be opened again, as after a change in its control panel, the stream tells
  `StreamChange::FormatChanged` and is silent from then on: open the driver again with the same
  callback. ASIO does not tell that hardware was unplugged. A driver that notices asks to be opened
  again, which then fails with its reason.
- The driver's own thread calls the callback, at the priority the driver gave it.

## Building

The crate holds nothing of Steinberg's ASIO SDK, whose headers its build needs. The build fetches
SDK 2.3.5 from `download.steinberg.net` with Windows' own `curl` and checks it against a SHA-256
hash. Where the variable `ASIO_SDK_DIR` names the folder of an unpacked SDK, the one that has
`common/iasiodrv.h`, it uses that one and fetches nothing. It also needs a C++ compiler, such as the
one of Visual Studio's C++ build tools.

## License

This crate is licensed under either the Apache License, Version 2.0 or the MIT license, at your
option, and holds nothing of the ASIO SDK. A program built with it contains code of the ASIO SDK,
which Steinberg licenses under an agreement of its own or under the GPLv3. Whoever distributes such
a program either signs Steinberg's agreement, which is free of charge, or distributes the program
under the GPLv3. Developing and testing without distributing the program needs neither. The SDK's
`LICENSE.txt` and
[Steinberg's developer page](https://www.steinberg.net/en/company/developers.html) have the terms.

ASIO is a registered trademark of Steinberg Media Technologies GmbH.
