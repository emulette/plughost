# plughost-thread

[![crates.io](https://img.shields.io/crates/v/plughost-thread.svg)](https://crates.io/crates/plughost-thread)
[![docs.rs](https://docs.rs/plughost-thread/badge.svg)](https://docs.rs/plughost-thread)
[![License](https://img.shields.io/crates/l/plughost-thread.svg)](https://github.com/emulette/plughost#license)

Realtime scheduling for a thread that processes audio, on macOS (the time-constraint policy),
Windows (the MMCSS "Pro Audio" task) and Linux (`SCHED_FIFO`, or through rtkit the policy it gives).
[plughost](https://crates.io/crates/plughost)'s helper runs its realtime worker with it. It has no
part of a plugin host and depends on no other crate of plughost.

A thread takes the scheduling with `Realtime::enter` and has it until it drops the value. On Linux
this can lower a limit of the whole process, under which the system ends a process whose realtime
thread does not block in time: read the documentation of
[`Realtime`](https://docs.rs/plughost-thread/0.7.1/plughost_thread/struct.Realtime.html) first.

```rust
use std::time::Duration;

use plughost_thread::Realtime;

let worker = std::thread::spawn(|| {
    // 256 frames at 48 kHz.
    let period = Duration::from_secs_f64(256.0 / 48_000.0);
    let realtime = Realtime::enter(period);
    if let Err(error) = &realtime {
        eprintln!("{error}");
    }
    // Wait for each block and process it here, while `realtime` lives.
});
worker.join().unwrap();
```

Licensed under either the Apache License, Version 2.0 or the MIT license, at your option.
