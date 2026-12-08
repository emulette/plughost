# plughost-remote-sender

Serves [plughost](https://crates.io/crates/plughost) remote editor sessions to a browser. Each
session shows a chain's editor in a region of a session display of its own, sends the region's
picture as H.264 (VideoToolbox) and the preview's sound over WebRTC, and takes the viewer's
input. The sender keeps the sessions, their displays and viewer tokens, and serves the
management API and the signaling endpoint as an axum `Router`; the application gives it the
plugins, reads and writes their states, and supplies the audio the preview plays.

macOS only; on other platforms the crate is empty. The process needs screen
recording and accessibility permissions, and each session a display of its own.

## Wire

A viewer offers once with its candidates gathered and gets an answer with the sender's; nothing
trickles. The sender and `plughost-remote-receiver` come from the same plughost release: the
first message, `hello`, tells the wire's protocol version, and a receiver of another version
closes the connection. The connection carries:

- `control`, a reliable data channel the viewer opens: JSON text messages both ways, a `t` field
  naming each kind. The JSON Schemas of these messages and of the management API ship with the
  `plughost-remote-receiver` package, in its `schema/` folder.
- `audio`, a data channel the viewer opens unordered and without retransmits: binary messages from
  the sender. A message whose first byte is 2 is a block of the preview's sound: the rest is
  16-bit little-endian interleaved stereo at 48 kHz. A lost block is not sent again and blocks
  carry no sequence number, so a viewer plays them as they come.
- The picture, one video track the sender sends: H.264 Constrained Baseline, at the level
  VideoToolbox picks for the region and frame rate. The answer takes the payload type the viewer's
  offer gives `profile-level-id=42e01f` with `packetization-mode=1`, which browsers offer. When the
  offer includes the `playout-delay` extension, as Chrome's does, every packet carries it at 0 and
  0 so the browser shows each frame as soon as it is decoded. A key frame carries the stream's SPS
  and PPS before its own units. A `frame` message on `control`, sent before each frame's packets,
  gives its RTP timestamp and the last input it followed.

Licensed under either the Apache License, Version 2.0 or the MIT license, at your option.
