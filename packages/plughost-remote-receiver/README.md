# plughost-remote-receiver

Works a [plughost](https://crates.io/crates/plughost) remote editor session in the browser, from
the server that `plughost-remote-sender` runs: it connects over WebRTC, shows the editor's
picture as a `MediaStream`, plays the preview's sound through an AudioWorklet, turns the viewer's
pointer and keyboard into input for the editor, and keeps the session's state (windows, menus,
panels, transport, idle time) for the application's interface to draw. It depends on no UI
framework; React applications subscribe to the session with `useSyncExternalStore`.

The AudioWorklet loads only on secure pages (HTTPS or localhost). The package loads it with
`new URL("./preview-player.worklet.js", import.meta.url)`, which webpack, Next.js and Vite
resolve. Webpack and Next.js emit the worklet as a file; a Vite production build inlines it as a
`data:` URL, which a Content Security Policy must allow in `script-src` unless
`build.assetsInlineLimit` keeps it a file.

The wire's contract is a pair of JSON Schemas made from the sender's Rust types, shipped in
`schema/`: `remote-management.json` for the management API's requests and answers, which an
application's server can make its client's types from, and `remote-viewer.json` for the messages
on the `control` channel. Both import as `plughost-remote-receiver/schema/<name>.json`. The package's types and its check of each server message come from
them; a message the contract does not hold is dropped. The package and `plughost-remote-sender`
come from the same plughost release: a sender whose `hello` tells another `PROTOCOL_VERSION`, or
none, is left, and the session's state says so in `otherProtocol`. `npm run generate` makes the types
again after the schemas change.

Licensed under either the Apache License, Version 2.0 or the MIT license, at your option.
