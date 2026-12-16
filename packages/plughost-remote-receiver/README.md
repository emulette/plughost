# plughost-remote-receiver

Works a [plughost](https://crates.io/crates/plughost) remote editor session in the browser, from
the server that [`plughost-remote-sender`](https://crates.io/crates/plughost-remote-sender) runs:
it connects over WebRTC, shows the editor's picture as a `MediaStream`, plays the preview's sound
through an AudioWorklet, turns the viewer's pointer and keyboard into input for the editor, and
keeps the session's state (windows, menus, panels, transport, idle time) for the application's
interface to draw. It depends on no UI framework; its one peer dependency is
[zod](https://zod.dev).

The [sender's README](https://github.com/emulette/plughost/blob/v0.5.0/crates/plughost-remote-sender/README.md)
describes the whole system: how a session runs, preparing the Mac, the
management API and the network. The
[remote editor example](https://github.com/emulette/plughost/blob/v0.5.0/examples/remote-editor/README.md)
uses this package from a plain page.

## Joining a session

The application's server opens the session through the sender's management API. Its page then
creates the session with a `<video>` element and two callbacks:

```js
import { createRemoteSession } from "plughost-remote-receiver";

const session = createRemoteSession({
  video: document.querySelector("video"),
  // A fresh token for each connection, from the application's server, which asks the sender's
  // POST /sessions/{id}/token with its management key.
  getToken: async () => {
    const { token, iceServers } = await myServer.token(sessionId);
    return {
      signalingUrl: "https://example.com/remote/rtc",
      token,
      iceServers,
      iceTransportPolicy: "all",
    };
  },
  // Whether the session still runs, asked while the connection is lost.
  checkSession: () => myServer.sessionRuns(sessionId),
});
const unsubscribe = session.subscribe(() => draw(session.getState()));
```

- `signalingUrl` is the full URL the application serves the sender's signaling endpoint at.
- `iceTransportPolicy: "relay"` connects only through TURN, to test a relay.
- Give the `<video>` element `tabindex="0"`, `muted`, `playsinline` and `autoplay`. The package
  places a hidden `<textarea>` right after it, which takes the focus when the picture is pressed or
  focused; while it has the focus, every key goes to the plugin except those it takes to write in
  it (see the keys below). The `<video>` itself does not keep the focus, so style a focused picture by the
  textarea that follows it, `video:has(+ textarea:focus)`, rather than with `video:focus`.
- The picture is the region 1:1 in CSS pixels: size the element to `state.region`.
- While the input is attached, the element's `touch-action` is `none`, so a touch drag on it goes
  to the plugin rather than scrolling or zooming the page. Its own value comes back on `close()`.

`getState()` gives a new object after each change, so React applications can use it with
`useSyncExternalStore(session.subscribe, session.getState)`.

## Connection

- `state.connection` is `connecting`, `open` or `closed`.
- Each connection starts with the server's `hello` and its whole state; a `hello` replaces the
  windows, menus, panels and depth the viewer held. The server sends them again when this viewer
  fell behind.
- An offer that has no answer within 15 seconds loses the connection.
- When the connection drops, or no token comes, while the session may still run, `state.lost` is
  set and `checkSession` is called every ten seconds. When it answers false, `state.ended` is set
  with no reason.
- `reconnect()` connects again with a fresh token from `getToken`. The page decides when, for
  example with a button while `lost` is set. Each token admits one offer. The sound stops with
  the old connection; start it again from a person's gesture.
- When the server ends the session, `state.ended.reason` tells why: `IDLE`, `CLOSED`,
  `SERVER_STOPPED` or `SESSION_FAILED`.
- The package and the sender come from the same plughost release. A sender whose `hello` tells
  another `PROTOCOL_VERSION` is left, with `state.otherProtocol` set, until `reconnect()`.
- `close()` ends this viewer's connection; the application's server closes the session.

## Input

- Pointer presses, moves, drags and the wheel over the picture go to the plugin. A press counts as
  a double or triple click when it follows the last with the same button within 500 ms and 4
  pixels. When the plugin hides its cursor during a drag, the drag goes on
  under Pointer Lock, or in absolute moves where the browser refuses it. A press the browser
  cancels, for a gesture or an alert, comes up where the pointer last was.
- Keys go by their macOS virtual key code, taken from `KeyboardEvent.code`, with the characters
  the key gives. Keys an input method, such as Korean or Japanese, composes with, keys without a
  code (a phone keyboard's letters) and Backspace over text written so are left to the textarea:
  what it gains goes to the plugin as typed text and what it loses as Backspace, so a keyboard that
  joins a letter to the one before it, as an iPhone's Korean keyboard does, types the syllable.
  Text that comes in without a key, from an emoji picker, dictation or a paste from the browser's
  menu, goes the same way. Pressing the picture during a composition commits it first. A key
  without a code that has a macOS key code by its `key`, such as a phone keyboard's Enter, goes as
  that key, and so does such a Backspace while the textarea holds no text.
- AltGr only picks the character a key types: the plugin hears no Command, Control or Option with
  it.
- A Mac browser fires no `keyup` for a key released while Command is down, so the plugin hears
  every key it holds come up when Command does.
- On a Mac, the browser applies Option to `key`, so the characters a letter or digit gives
  ignoring modifiers, with Option held, are those a US layout places there.
- `state.cursor` is the plugin's cursor as CSS, for the page to set on the video.

## Sound

Browsers start sound only after a person's gesture, and give audio worklets only to secure pages
(HTTPS or localhost). Call `play()` or `startAudio()` from a click or key handler. Each returns
false when the browser gives no sound. `state.audioOn` tells whether the sound runs.

The package loads its worklet with
`new URL("./preview-player.worklet.js", import.meta.url)`, which webpack, Next.js and Vite
resolve. Webpack and Next.js emit the worklet as a file. A Vite production build inlines it as a
`data:` URL, which a Content Security Policy must allow in `script-src` unless
`build.assetsInlineLimit` keeps it a file.

Under a nonce-based policy with `'strict-dynamic'`, such as
`script-src 'self' 'nonce-…' 'strict-dynamic'`, Chrome loads the worklet when the package was
loaded from a nonced script. A policy with only a nonce, without `'strict-dynamic'` or the
worklet's origin, blocks it.

## Drawing the session

The session's state holds what the page draws over or beside the picture:

- `windows`: the plugin's dialogs and popups, front to back. `headerStrip` and `headerCovered`
  place a title bar the page draws for each. `createWindowDrag` moves one, sending at most one
  move every 50 ms and the last one when dropped. `moveWindow` and `closeWindow` act directly.
- `menu` and `menuWindows`: a menu the plugin opened, which the page draws itself.
  `menuPlacement` places it and the covers over the plugin's own menu windows. `chooseMenu(path)`
  answers with the item's path, and `dismissMenu()` closes it without a choice, as Escape does.
- `panel`: an open or save panel, with the folder's name and its entries' names. Answer it with
  `answerPanel(names)`, or `answerPanel(null)` to cancel. Panels after it wait.
- `transport`: the preview's position, length, file and switches. `play`, `stop`, `seek`, `loop`,
  `bypass` and `file(index)` drive it.
- `nested` and `chainChangeable`: while the plugin shows its own dialog, menu or panel, the
  application should not change the chain. `chainChangeable` is also false until the open
  connection's `hello` came.
- `idleEndsAt`: when this viewer expects the server to end the session, from the time the server
  gave in its `hello`, this viewer's own input and transport since, and the idle limit. The
  viewer's own input moves it at most once a second. The server's clock also restarts on other viewers' input and on
  the management API's changes, such as the application's own controls make; call `acted()` for
  those so `idleEndsAt` follows. `acted()` sends nothing.
- `note`: the latest thing a person should see, such as an editor closing, the display going
  away, or the plugin asking to open a URL. Each kind is an enum value, so the application picks
  its own wording.

## Contract

The wire's contract is a pair of JSON Schemas made from the sender's Rust types, shipped in
`schema/`: `remote-management.json` for the management API's requests and answers, which an
application's server can make its client's types from, and `remote-viewer.json` for the messages
on the `control` channel. Both import as `plughost-remote-receiver/schema/<name>.json`. The
package's types and its check of each server message come from them; a message the contract does
not hold is dropped. `npm run generate` makes the types again after the schemas change.

Licensed under either the Apache License, Version 2.0 or the MIT license, at your option.
