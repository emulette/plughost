# plughost-remote-sender

Serves [plughost](https://crates.io/crates/plughost) remote editor sessions to a browser. Each
session shows a chain's editor in a region of a session display of its own, sends the region's
picture as H.264 (VideoToolbox) and the preview's sound over WebRTC, and takes the viewer's
input. The sender keeps the sessions, their displays and viewer tokens, and serves the
management API and the signaling endpoint as axum `Router`s; the application gives it the
plugins, reads and writes their states, and supplies the audio the preview plays.

macOS only; on other platforms the crate is empty. The browser side is the npm package
[`plughost-remote-receiver`](https://www.npmjs.com/package/plughost-remote-receiver), from the
same plughost release. The [remote editor example](https://github.com/emulette/plughost/blob/v0.5.0/examples/remote-editor/README.md)
joins the two end to end and starts with one command.

## How a session runs

Four parts take part:

- **The application** runs the sender in its own process. It decides who may edit what, lists the
  plugins sessions may load, keeps the plugins' states and gives the preview's audio. Its own
  server is the only caller of the management API.
- **The sender** (this crate) holds the session displays, opens sessions, issues viewer tokens and
  answers viewers' WebRTC offers.
- **The plughost helper** loads the chain's plugins in a process of its own, places their editor
  windows in the session's region and turns the viewer's input into input for them.
- **The receiver** runs in the viewer's browser: it shows the picture, plays the sound, sends the
  input and keeps the session's state for the application's page to draw.

A session goes like this:

1. **Open.** The application's server calls `POST /sessions` with the chain: each slot's plugin, an
   optional reference to the state it starts in, and whether it is bypassed. The sender asks the
   application for those states and the preview's first file, then takes a free session display,
   starts the helper, loads the chain and shows the editor of the first plugin that has one a
   viewer can see. A plugin without an editor, with an Audio Unit v3 editor or with one that draws
   only in its own window is passed over, so the chain's `shown` slot need not be 0, and a chain
   in which no plugin has such an editor does not open. The answer holds the chain, the session's
   number, its region size and its idle limit.
2. **Join.** The application's server asks `POST /sessions/{id}/token` for each connection and
   hands the token and ICE servers to its page. The receiver posts its offer to the signaling
   endpoint with the token, which admits that one offer.
3. **Picture.** The sender captures the region, encodes it with VideoToolbox and sends it as one
   video track. Frames go only when the picture changed, up to `max_fps`.
4. **Input.** The viewer's pointer, wheel and keys go over the `control` channel and reach the
   plugin's windows as if typed at the Mac.
5. **Sound.** The preview plays the application's file through the chain in real time, and the
   sender sends it to the viewer as 48 kHz stereo over the `audio` channel.
6. **Menus, panels, windows.** A menu the plugin opens is drawn by the viewer and the choice sent
   back. An open or save panel lists a folder on the sender, and the viewer answers with names
   only. The plugin's dialogs and popups are told to the viewer as windows it may move and close.
7. **Save.** `POST /sessions/{id}/confirm` saves every slot's state and has the application keep
   each where the request says.
8. **End.** The application closes the session, or the sender ends it after its idle limit
   without anything a person did, when its helper's session breaks, or when the sender stops.
   The viewer is told why, and the application through `App::ended`.

## Preparing the Mac

- macOS 15 or later on Apple Silicon, with a user logged in to a GUI session. Started from launchd,
  the sender runs as a LaunchAgent of that user, not a LaunchDaemon.
- **Screen Recording** for the process that captures, the sender's. Without it sessions do not
  start: opening answers 502 with the code `START_FAILED`.
- **Accessibility** for the process that starts the helper. Without it the Mac's own mouse and
  keyboard still reach the editors.
- **Documents folder** access, given ahead, for plugins that read `~/Documents`: while macOS asks,
  the plugin's load waits.
- A stable code signing identity. macOS ties these permissions to the signing identifier, team and
  path, so a build signed another way asks again.
- One capturing process. When several processes of the same signature capture and one of them
  ends, the others' captures break.
- `RemoteSender::watch_displays` runs on the main thread, which it keeps running AppKit's run loop.
- Under launchd, set `ProcessType` to `Interactive`. With any other type macOS coalesces timers,
  and the preview, which runs every 10 ms, falls behind.
- List the plugins from a scan cache (`plughost::Scanner`). Scanning loads each plugin, and one
  without a license may show a window to answer, so scan only plugins that are new or changed.

`RemoteSender::preflight` (and `GET /permissions`) tells whether macOS gives the first two permissions,
without asking for them.

## Session displays

Each session shows on a display of its own. A session display is any active display that is
neither built in nor the main one. An HDMI dummy plug at 1920×1080 is the usual one.

- The sender takes the first free session display for each session, so it runs as many sessions
  at once as it has session displays. `SenderConfig::displays` limits it to the ones named.
- `watch_displays` follows displays plugged in and out, and keeps each display at the mode it
  first saw. A remote desktop that changes the mode is undone; a mode already changed before the
  sender started is the one kept, so check the sizes `GET /displays` gives. To change the size on
  purpose, restart the sender.
- Keep displays at scale 1. At scale 2 small text is sharper, but each frame takes longer to
  encode and input shows in the picture later.
- ColorSync rewrites a dummy plug's automatic profile in a loop from boot, and faster after every
  mode change, undone ones included; the load stays until a restart (on a laptop, about 10% CPU
  after boot and about 50% after a dozen mode changes). Keep remote desktop tools from resizing the
  displays, and restart the Mac when the load has grown.

### Virtual display (experimental)

On a Mac without a dummy plug, `VirtualDisplay` makes a 1920×1080 display at scale 1 with
CoreGraphics' private `CGVirtualDisplay` classes. It is made and dropped on the main thread, and
the display goes away with it. A later macOS may change or remove those classes, which
`VirtualDisplay::new` reports as `DisplayError::Unsupported`.

Every virtual display made and removed adds ColorSync load until the Mac restarts. Make one per
login and keep it: run a small process that holds it, as the example's
`plughost-remote-example-display` does, and restart the sender as often as needed while it holds
the display. The sender finds it as a session display or by its identifier in
`SenderConfig::displays`. On a Mac with no other display it becomes the main display, which the
sender does not use.

## Adding it to an application

The example below takes tokio's `rt-multi-thread`, `net` and `signal` features, which the
application enables itself.

```rust,ignore
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use plughost_remote_sender::{RemoteSender, SenderConfig};
use tokio::signal::unix::{SignalKind, signal};

let config = SenderConfig::new(helper, host, management_key, plugins, panel_folder);
let sender = RemoteSender::new(config, Arc::new(MyApp::new()))?;
// The application's own paths sit behind the same management key.
let routes = sender.management(my_routes).merge(sender.signaling());

let stopped = Arc::new(AtomicBool::new(false));
let server = std::thread::spawn({
    let (sender, stopped) = (sender.clone(), Arc::clone(&stopped));
    move || {
        let runtime = tokio::runtime::Runtime::new()?;
        let served = runtime.block_on(async {
            let sweeping = sender.clone();
            tokio::spawn(async move { sweeping.sweep().await });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:8480").await?;
            let mut terminate = signal(SignalKind::terminate())?;
            // Serve until Ctrl-C, or SIGTERM as launchd stops a LaunchAgent, then end every session.
            let served = tokio::select! {
                served = axum::serve(listener, routes) => served,
                _ = tokio::signal::ctrl_c() => Ok(()),
                _ = terminate.recv() => Ok(()),
            };
            sender.close_all().await;
            served
        });
        stopped.store(true, Ordering::Relaxed);
        served
    }
});
// The main thread watches the session displays until the server stops.
sender.watch_displays(|| stopped.load(Ordering::Relaxed))?;
```

- `SenderConfig::new` takes the helper executable, the host identity plugins see, the management
  key, the plugins sessions may load and the panel folder; every other field has the value the
  sender runs with by default. `RemoteSender::new` refuses an empty management key, and a
  `viewer_origins` entry of `*`.
- `App` is the application's side:
  - `load_state` gives the state a reference names;
  - `store_state` keeps one;
  - `open_preview` gives a session's first preview file from what the open request carried besides
    the chain, as `OpenedPreview::new` makes it from a `PreviewAudio::new`, which refuses audio
    without a channel, with channels of unequal length, at no rate, or that ends past its samples;
  - `choose_file` plays another file through `RemoteSession::listen`;
  - `ended` (optional) is told when a session ends, and why, as an `Ending`;
  - `panel_folder` (optional) places or refuses a plugin's file panel.

  State references are JSON values the application defines. The sender passes them through.
- `RemoteSender::sweep` ends idle sessions and those whose helper failed; run it for as long as the
  sender serves. `close_all` ends every session when the application stops: viewers and
  `App::ended` are told the sender stopped, and each helper is asked to quit, and ended if it has
  not within 30 seconds. It waits up to two seconds for the viewers' connections to close, not for
  the helpers, and a session that finishes starting afterwards ends at once. A session's display is
  free for the next one only once its helper has quit.
- The application's own routes on a session can answer as the sender's do, with `chain`,
  `change_problem` and `no_session`. `RemoteSender::session`, `sessions`, `displays`, `preflight` and
  `close` reach the sender directly.

## Management API

The application's server calls it with `Authorization: Bearer <management key>`; browsers never
see the key. Requests and answers are JSON, described by the JSON Schema
`remote-management.json` that ships with `plughost-remote-receiver`.

| Method and path | Does |
| --- | --- |
| `GET /plugins` | The plugins sessions may load |
| `GET /displays` | The session displays and the session each holds |
| `GET /permissions` | Whether macOS gives screen recording and accessibility |
| `GET /sessions` | The running sessions and their chains |
| `POST /sessions` | Opens a session: `{chain: {slots: [{plugin, state?, bypass}], stereoFrom?}, …}`; other fields go to `App::open_preview` |
| `DELETE /sessions/{id}` | Closes a session |
| `POST /sessions/{id}/slots` | Inserts a plugin: `{slot, plugin, state?}` |
| `PUT /sessions/{id}/slots/{slot}` | Replaces a slot's plugin: `{plugin, state?}` |
| `DELETE /sessions/{id}/slots/{slot}` | Removes a slot |
| `POST /sessions/{id}/slots/{slot}/move` | Moves a slot: `{to}` |
| `PUT /sessions/{id}/slots/{slot}/bypass` | Bypasses a slot or turns it back on: `{bypass}` |
| `PUT /sessions/{id}/stereo-from` | Sets the slot the chain turns stereo at, or none: `{slot}` |
| `POST /sessions/{id}/editor` | Shows another slot's editor: `{slot}` |
| `POST /sessions/{id}/confirm` | Saves every slot's state where `{states: [reference, …]}` says, and answers each state's plugin, size, SHA-256 and bypass |
| `POST /sessions/{id}/token` | A token for one viewer connection, with its ICE servers |

A change answers with the chain as it then stands. When the shown slot is removed or replaced, or
reloaded because a refused change was undone, and the editor of the plugin in its place does not
show, whether it has no editor a viewer can see or fails to open, the first other slot whose editor
opens is shown instead. When none opens, the chain holds `"noEditor": true` and no editor is shown until
one is: by `POST /sessions/{id}/editor`, or by an insert or replace whose plugin's editor opens.
Showing a slot without such an editor answers 502. A refusal answers `{"error": message}`, with
an optional `code`, and for a refused layout the slot and its main input and output:

- 400: opening a chain of no plugin or too many, a slot or stereo start the chain does not have,
  a confirmation that names another number of states than the chain has slots, or at `/rtc` a
  description that is not an offer;
- 401: no management key or the wrong one; at `/rtc`, a token not issued, expired or used;
- 404: no such session, or at open a missing plugin or state;
- 409: no session display, every one holding a session, or an insert into a full chain;
- 422: on a session's paths, a missing plugin or state, or a layout a plugin refuses;
- 502: the session did not start (`START_FAILED`), the helper or a plugin failed, the TURN
  service did not answer, or `/rtc` could not answer the offer;
- 500: the sender failed, or a session's start ended before it finished, as when it panicked or
  `close_all` ran meanwhile, which also carries `START_FAILED`.

A body that is not what a path takes is refused before the sender reads it, with the same JSON:
400 for JSON that does not parse or a path number that is not one, 415 without
`Content-Type: application/json`, and 422 for a missing, unknown or mistyped field. The
application's `Problem` takes the status of its `ProblemKind`.

## Signaling and network

`RemoteSender::signaling` serves `POST /rtc`. The receiver posts its offer there, with its candidates
gathered and the session token as its bearer token, and gets the answer with the sender's
candidates; nothing trickles. Nest it under any prefix and give the receiver the full URL, such as
`https://example.com/remote/rtc`. Pages on
another origin need that origin in `SenderConfig::viewer_origins`, which the endpoint answers
across origins.

`SenderConfig::ice` sets where both peers get their ICE servers:

- `IceProvider::None`: only the sender's own address. This works where the viewer reaches the Mac
  directly.
- `IceProvider::Static`: a fixed list, such as a STUN server.
- `IceProvider::SharedSecret`: a TURN server that shares a secret with the sender, as coturn's
  `use-auth-secret` does. The sender makes each token's credentials without a network call.
- `IceProvider::Cloudflare`: Cloudflare Realtime TURN credentials for each token, fetched through
  the system's proxy settings with a ten-second limit.

The media runs over UDP between the viewer and the sender's host candidate, or through TURN. The
host candidate takes the address the default route leaves by, or `SenderConfig::bind`. The
receiver can force TURN with `iceTransportPolicy: "relay"`, to test a relay.

## Security

- The management key gives control of every session. Keep it on the application's server.
- A session token admits one offer, within `token_valid` (ten minutes by default). Issue one for
  each connection; the receiver asks for a new one when it reconnects.
- File panels list folders on the sender. The viewer sees the folder's name and its entries'
  names, never a path, and answers with names: an open panel takes only names it listed, and only
  one unless it takes several. By default a save panel, and an open panel that
  names no folder, lists `SenderConfig::panel_folder`, but an open panel lists the folder its
  plugin names, wherever it is on the Mac. `App::panel_folder` can place a panel elsewhere or
  refuse it.
- Who may open which session, and who may join it, is the application's decision: the sender has
  no users.

## Limits

- One session per session display.
- At most `most_plugins` plugins in a chain, five by default.
- Any number of viewers may join a session. Each sees the same picture, and all of them work it.

## Troubleshooting

| Symptom | Look at |
| --- | --- |
| The sender does not start: no session display | No active display besides the built-in and main ones. Plug in a dummy, hold a virtual display, or check `SenderConfig::displays` |
| Opening answers 502 `START_FAILED` | The error it gives; Screen Recording for the sender's process |
| The session opens but no picture comes, with a `VIDEO_NOT_STARTED` warning | The warning's detail, such as an H.264 encoder VideoToolbox did not make. A viewer that joins later gets the warning too; the sender tries again when the captured picture changes size or a viewer joins or asks for a key frame |
| Moving the Mac's own mouse changes the editor | Accessibility for the process that starts the helper |
| A plugin's load hangs | A permission prompt, such as Documents folder access, waiting at the Mac |
| Viewers outside the network do not connect | An ICE provider with TURN; try `relay` to check the TURN server alone |
| No sound | The page must be secure (HTTPS or localhost), and the sound starts only after a person's gesture |
| The preview stutters | `ProcessType` `Interactive` under launchd |
| ColorSync's CPU use climbs | Mode changes on a dummy or virtual display; restart the Mac |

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
