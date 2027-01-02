# plughost-helper

The helper process for [plughost](https://crates.io/crates/plughost): the process that loads
plugins and runs them. Build the app and the helper from the same plughost version, patch
release included; a helper of another version fails the handshake with `Error::ProtocolVersion`.

The simplest app is its own helper. Make this the start of its `main`, and pass
`std::env::current_exe()` as the helper path to `plughost::Scanner` and `plughost::Chain`:

```rust,no_run
fn main() -> std::process::ExitCode {
    if plughost_helper::started_as_helper() {
        return plughost_helper::run();
    }
    // The application's own work.
    std::process::ExitCode::SUCCESS
}
```

That suits tools and unsigned apps. A signed, notarized macOS app keeps the helper as a separate
executable, so that only the helper carries the entitlements plugins need. Its `main` is:

```rust,no_run
fn main() -> std::process::ExitCode {
    plughost_helper::run()
}
```

## Shipping on macOS

Package the helper as a background (`LSUIElement`) app signed with Hardened Runtime and the
`disable-library-validation` and `allow-unsigned-executable-memory` entitlements, and pass the
executable inside its `Contents/MacOS` to plughost.
[package-app.sh](https://github.com/emulette/plughost/blob/v0.7.1/scripts/macos/package-app.sh) and
[helper.entitlements](https://github.com/emulette/plughost/blob/v0.7.1/scripts/macos/helper.entitlements)
build a local, ad-hoc signed example; signing for distribution and notarization are up to your app.
With `SpawnOptions::regular_app` the helper has an icon in the Dock while it shows an editor, under
the name, icon and identifier of its bundle.

## How it runs

The application starts the helper with `<mode> <socket name> <parent pid>`, the mode being `scan`,
`host`, or on macOS `remote` for remote editors, and puts the token the helper greets it with
first on its standard input; the helper connects back for control messages and completion
notifications. PCM and events use prepared shared memory. On Unix, host and remote startup takes
a handle-transfer socket from stdin and restores null stdin before loading plugins. Standard
output remains available to plugins and is never used for protocol messages.

An IPC thread receives requests and passes audio blocks to a processing thread, so a main thread
held up by a plugin (a modal dialog, a window being dragged) does not stall audio. The processing
thread owns the chain's processing state and also makes the audio-thread calls plugins need
between blocks. The main thread makes every other plugin call, runs the editors, and runs the OS
event loop between requests, since plugins' dialogs, timers, and editors depend on it. Both
threads record the slot they are calling in the application's activity mapping.

On Linux a helper that crashes leaves no core dump, whose writing would delay the application's
notice of the crash. Set `PLUGHOST_CORE_DUMPS=1` in the helper's environment to get one.

Licensed under either the Apache License, Version 2.0 or the MIT license, at your option.
