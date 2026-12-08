# plughost-remote-sender

Serves [plughost](https://crates.io/crates/plughost) remote editor sessions to a browser. Each
session shows a chain's editor in a region of a session display of its own, sends the region's
picture as H.264 (VideoToolbox) and the preview's sound over WebRTC, and takes the viewer's
input. The sender keeps the sessions, their displays and viewer tokens, and serves the
management API and the signaling endpoint as an axum `Router`; the application gives it the
plugins, reads and writes their states, and supplies the audio the preview plays.

macOS only; on other platforms the crate is empty. The process needs screen
recording and accessibility permissions, and each session a display of its own.

Licensed under either the Apache License, Version 2.0 or the MIT license, at your option.
