# plughost-helper

The helper process for [plughost](https://crates.io/crates/plughost): the process that loads
plugins and runs them. Build the app and the helper from the same plughost version, patch
release included; a helper of another version fails the handshake with `Error::ProtocolVersion`.

The simplest app is its own helper. Make this the first line of its `main`, and pass
`std::env::current_exe()` as the helper path to `plughost::Scanner` and `plughost::Chain`:

```rust
if plughost_helper::started_as_helper() {
    return plughost_helper::run();
}
```

That suits tools and unsigned apps. A signed, notarized macOS app keeps the helper as a separate
executable, so that only the helper carries the entitlements plugins need. Its `main` is:

```rust
fn main() -> std::process::ExitCode {
    plughost_helper::run()
}
```

## Shipping on macOS

Package the helper as a background (`LSUIElement`) app signed with Hardened Runtime and the
`disable-library-validation` and `allow-unsigned-executable-memory` entitlements, and pass the
executable inside its `Contents/MacOS` to plughost.
[package-app.sh](https://github.com/emulette/plughost/blob/v0.5.2/scripts/macos/package-app.sh) and
[helper.entitlements](https://github.com/emulette/plughost/blob/v0.5.2/scripts/macos/helper.entitlements)
build a local, ad-hoc signed example; signing for distribution and notarization are up to your app.

Licensed under either the Apache License, Version 2.0 or the MIT license, at your option.
