import assert from "node:assert/strict";
import { afterEach, test } from "node:test";

import { PROTOCOL_VERSION, createRemoteSession } from "../dist/index.js";

/** The browser the session runs in: its peer connections and the signaling server answering them. */
function browser() {
  const peers = [];
  const offers = [];
  class Channel {
    readyState = "open";
    sent = [];
    onmessage = null;
    onclose = null;
    constructor(label) {
      this.label = label;
    }
    send(text) {
      this.sent.push(JSON.parse(text));
    }
    close() {
      this.readyState = "closed";
    }
  }
  class Peer {
    connectionState = "new";
    iceGatheringState = "complete";
    localDescription = null;
    onconnectionstatechange = null;
    ontrack = null;
    channels = new Map();
    closed = false;
    constructor() {
      peers.push(this);
    }
    createDataChannel(label) {
      const channel = new Channel(label);
      this.channels.set(label, channel);
      return channel;
    }
    addTransceiver() {}
    addEventListener() {}
    async createOffer() {
      return { type: "offer", sdp: "v=0" };
    }
    async setLocalDescription(description) {
      this.localDescription = description;
    }
    async setRemoteDescription() {}
    async getStats() {
      return new Map();
    }
    close() {
      this.closed = true;
    }
    /** The server sends `message` on the control channel. */
    tell(message) {
      this.channels.get("control").onmessage({ data: JSON.stringify(message) });
    }
    become(state) {
      this.connectionState = state;
      this.onconnectionstatechange();
    }
    /** The server closes its side of the control channel. */
    hangUp() {
      const control = this.channels.get("control");
      control.readyState = "closed";
      control.onclose();
    }
    get sent() {
      return this.channels.get("control").sent;
    }
  }
  globalThis.RTCPeerConnection = Peer;
  globalThis.fetch = async (url, init) => {
    offers.push({ url, authorization: init.headers.authorization, signal: init.signal });
    return { ok: true, json: async () => ({ type: "answer", sdp: "v=0" }) };
  };
  /** An element that keeps its listeners, for the key sink the input puts after the picture. */
  class Element {
    listeners = new Map();
    style = {};
    value = "";
    focused = 0;
    removed = false;
    setAttribute() {}
    getAttribute() {
      return null;
    }
    addEventListener(type, handler) {
      this.listeners.set(type, handler);
    }
    removeEventListener(type) {
      this.listeners.delete(type);
    }
    focus() {
      this.focused += 1;
    }
    blur() {
      this.fire("blur");
    }
    remove() {
      this.removed = true;
    }
    /** The browser fires `type` with `fields` at the element; whether the default action was prevented. */
    fire(type, fields = {}) {
      let prevented = false;
      this.listeners.get(type)?.({ ...fields, preventDefault: () => (prevented = true), stopPropagation() {} });
      return prevented;
    }
  }
  const sinks = [];
  globalThis.document = {
    pointerLockElement: null,
    activeElement: null,
    exitPointerLock() {},
    createElement() {
      const element = new Element();
      sinks.push(element);
      return element;
    },
  };
  globalThis.requestAnimationFrame = () => 0;
  globalThis.cancelAnimationFrame = () => {};
  const video = {
    srcObject: null,
    videoWidth: 0,
    videoHeight: 0,
    style: { touchAction: "auto" },
    listeners: new Map(),
    addEventListener(type, handler) {
      this.listeners.set(type, handler);
    },
    removeEventListener(type) {
      this.listeners.delete(type);
    },
    /** The browser fires `type` with `fields` at the picture. */
    fire(type, fields = {}) {
      this.listeners.get(type)?.({ timeStamp: 0, preventDefault() {}, ...fields });
    },
    setPointerCapture() {},
    focus() {},
    getAttribute: () => null,
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 1280, height: 720 }),
    after() {},
    play: async () => {},
  };
  return { peers, offers, video, sinks };
}

const settled = () => new Promise((resolve) => setImmediate(resolve));
const hello = {
  t: "hello",
  protocol: PROTOCOL_VERSION,
  session: 3,
  editor: 7,
  plugins: ["Vendor Plugin"],
  bypass: [false],
  shown: 0,
  stereoFrom: null,
  audio: true,
  width: 1280,
  height: 720,
  scale: 1,
  idleLimitMs: 300000,
  idleLeftMs: 300000,
};

let opened = [];
afterEach(() => {
  for (const session of opened) session.close();
  opened = [];
});

function open(page, overrides = {}) {
  let tokens = 0;
  const session = createRemoteSession({
    video: page.video,
    getToken: async () => {
      tokens += 1;
      return { signalingUrl: "https://example.com/remote/rtc", token: `token-${tokens}`, iceServers: [] };
    },
    checkSession: async () => true,
    ...overrides,
  });
  opened.push(session);
  return session;
}

test("a viewer offers with a fresh token at the signaling URL and takes the server's hello", async () => {
  const page = browser();
  const session = open(page);
  await settled();

  assert.deepEqual(page.offers.map(({ url, authorization }) => ({ url, authorization })), [
    { url: "https://example.com/remote/rtc", authorization: "Bearer token-1" },
  ]);
  const [peer] = page.peers;
  peer.become("connected");
  peer.tell(hello);

  const state = session.getState();
  assert.equal(state.connection, "open");
  assert.deepEqual(state.region, { width: 1280, height: 720 });
  assert.ok(state.idleEndsAt > Date.now());
  assert.equal(state.lost, false);
});

test("dialogs keep the frames of the windows in front of them and menus are chosen once", async () => {
  const page = browser();
  const session = open(page);
  await settled();
  const [peer] = page.peers;
  peer.tell({
    t: "windows",
    windows: [
      { id: 1, kind: "menu", x: 0, y: 0, w: 100, h: 50, outside: false, closable: false },
      { id: 2, kind: "dialog", x: 10, y: 20, w: 300, h: 200, outside: false, closable: true },
      { id: 3, kind: "editor", x: 0, y: 0, w: 800, h: 600, outside: false, closable: false },
    ],
  });
  peer.tell({ t: "menu-opened", menu: 5, items: [], frame: [1, 2, 90, 40] });

  const { windows, menuWindows, menu } = session.getState();
  assert.deepEqual(windows.map(({ id, front }) => ({ id, front })), [
    { id: 2, front: [{ x: 0, y: 0, w: 100, h: 50 }] },
  ]);
  assert.deepEqual(menuWindows.map(({ id }) => id), [1]);
  assert.deepEqual(menu.at, { x: 1, y: 2, width: 90 });

  session.chooseMenu([0, 2]);
  const sent = peer.sent.length;
  session.chooseMenu([0, 3]);

  assert.equal(session.getState().menu, null);
  assert.equal(peer.sent.length, sent);
  assert.deepEqual(peer.sent.at(-1), { t: "menu-choose", menu: 5, path: [0, 2] });
});

test("panels wait their turn and the first is answered first", async () => {
  const page = browser();
  const session = open(page);
  await settled();
  const [peer] = page.peers;
  const panel = (id) => ({
    t: "panel",
    panel: id,
    kind: "open",
    name: "",
    types: [],
    multiple: false,
    directories: false,
    message: "",
    folder: "Samples",
    files: ["a.wav"],
    omitted: 0,
  });
  peer.tell(panel(1));
  peer.tell(panel(2));

  assert.equal(session.getState().panel.panel, 1);
  session.answerPanel(["a.wav"]);

  assert.deepEqual(peer.sent.at(-1), { t: "panel-answer", panel: 1, names: ["a.wav"] });
  assert.equal(session.getState().panel.panel, 2);
  peer.tell({ t: "panel-finished", panel: 2 });
  assert.equal(session.getState().panel, null);
});

test("keys an input method composes with are left to it, and the composed text goes as typed text", async () => {
  const page = browser();
  open(page);
  await settled();
  const [peer] = page.peers;
  peer.become("connected");
  const [sink] = page.sinks;

  const composing = { key: "Process", code: "KeyG", keyCode: 229, isComposing: false, repeat: false };
  assert.equal(sink.fire("keydown", composing), false);
  assert.equal(sink.fire("keydown", { ...composing, isComposing: true }), false);
  sink.value = "한";
  sink.fire("compositionend", { data: "한" });
  const typed = { key: "a", code: "KeyA", keyCode: 65, isComposing: false, repeat: false };
  assert.equal(sink.fire("keydown", typed), true);

  assert.deepEqual(
    peer.sent.filter((message) => message.t === "text" || message.t === "key").map((message) => [message.t, message.text ?? message.chars]),
    [
      ["text", "한"],
      ["key", "a"],
    ],
  );
  assert.equal(sink.value, "");
});

test("the plugin hears the modifiers change and the keys it holds come up while an input method composes", async () => {
  const page = browser();
  open(page);
  await settled();
  const [peer] = page.peers;
  peer.become("connected");
  const [sink] = page.sinks;
  const key = (key, code, fields = {}) => ({ key, code, keyCode: 0, isComposing: false, repeat: false, shiftKey: false, ...fields });

  sink.fire("keydown", key("Shift", "ShiftLeft", { shiftKey: true }));
  sink.fire("keydown", key("ArrowLeft", "ArrowLeft"));
  sink.fire("compositionstart");
  assert.equal(sink.fire("keyup", key("Shift", "ShiftLeft", { keyCode: 229, isComposing: true })), false);
  assert.equal(sink.fire("keyup", key("ArrowLeft", "ArrowLeft", { keyCode: 229, isComposing: true })), false);
  sink.fire("keydown", key("ArrowRight", "ArrowRight", { keyCode: 229, isComposing: true }));
  sink.fire("keyup", key("ArrowRight", "ArrowRight", { keyCode: 229, isComposing: true }));

  assert.deepEqual(
    peer.sent.filter((message) => message.t === "mods" || message.t === "key").map((message) => [message.t, message.code ?? null, message.down ?? null, message.mods]),
    [
      ["mods", null, null, 1],
      ["key", 123, true, 0],
      ["mods", null, null, 0],
      ["key", 123, false, 0],
    ],
  );
});

test("what a keyboard writes in the keys and takes back goes as typed text and Backspace", async () => {
  const page = browser();
  open(page);
  await settled();
  const [peer] = page.peers;
  peer.become("connected");
  const [sink] = page.sinks;
  const key = (key, code, keyCode) => ({ key, code, keyCode, isComposing: false, repeat: false });
  // The browser writes in the sink what a key it is left gives, then fires input.
  const write = (value) => {
    sink.value = value;
    sink.fire("input", { isComposing: false });
  };

  // An iPhone's Korean keyboard joins a vowel to the letter before it by replacing that letter.
  assert.equal(sink.fire("keydown", key("ㅎ", "Unidentified", 0)), false);
  write("ㅎ");
  sink.fire("keyup", key("ㅎ", "Unidentified", 0));
  assert.equal(sink.fire("keydown", key("ㅏ", "Unidentified", 0)), false);
  write("");
  write("하");
  assert.equal(sink.fire("keydown", key(" ", "Space", 32)), true);
  sink.fire("keyup", key(" ", "Space", 32));
  assert.equal(sink.value, "");
  write("🎹");
  assert.equal(sink.fire("keydown", key("Backspace", "Backspace", 8)), false);
  write("");
  sink.fire("keyup", key("Backspace", "Backspace", 8));
  assert.equal(sink.fire("keydown", key("Backspace", "Backspace", 8)), true);
  sink.value = "하";
  sink.fire("input", { isComposing: true });

  assert.deepEqual(
    peer.sent
      .filter((message) => message.t === "text" || message.t === "key")
      .map((message) => (message.t === "text" ? message.text : `${message.code}${message.down ? "↓" : "↑"}`)),
    ["ㅎ", "51↓", "51↑", "하", "49↓", "49↑", "🎹", "51↓", "51↑", "51↓"],
  );
});

test("a lost connection asks whether the session runs and ends it when the server no longer has it", async () => {
  const page = browser();
  let running = true;
  const asked = [];
  const session = open(page, {
    checkSession: async () => {
      asked.push(running);
      return running;
    },
  });
  await settled();
  const [peer] = page.peers;
  peer.become("connected");
  peer.become("failed");
  await settled();

  assert.equal(session.getState().connection, "closed");
  assert.equal(session.getState().lost, true);
  assert.equal(session.getState().ended, null);
  assert.deepEqual(asked, [true]);

  running = false;
  session.reconnect();
  await settled();
  page.peers[1].become("failed");
  await settled();

  assert.deepEqual(session.getState().ended, { reason: null });
  assert.equal(session.getState().lost, false);
});

test("the server closing the control channel is a lost connection at once, after its end no loss", async () => {
  const page = browser();
  const session = open(page);
  await settled();
  const [peer] = page.peers;
  peer.become("connected");
  peer.hangUp();
  await settled();

  assert.equal(session.getState().connection, "closed");
  assert.equal(session.getState().lost, true);

  session.reconnect();
  await settled();
  const second = page.peers[1];
  second.become("connected");
  second.tell({ t: "ended", reason: "CLOSED" });
  second.hangUp();
  await settled();

  assert.deepEqual(session.getState().ended, { reason: "CLOSED" });
  assert.equal(session.getState().lost, false);
});

test("reconnecting takes a fresh token and drops what the earlier connection still says", async () => {
  const page = browser();
  const session = open(page);
  await settled();
  const [first] = page.peers;
  first.tell({ t: "nested", depth: 1 });

  session.reconnect();
  await settled();
  first.tell({ t: "nested", depth: 2 });

  assert.equal(first.closed, true);
  assert.deepEqual(
    page.offers.map(({ authorization }) => authorization),
    ["Bearer token-1", "Bearer token-2"],
  );
  assert.equal(session.getState().nested, 0);
  assert.equal(session.getState().chainChangeable, false);
  page.peers[1].become("connected");
  page.peers[1].tell(hello);
  assert.equal(session.getState().chainChangeable, true);
  page.peers[1].tell({ t: "nested", depth: 1 });
  assert.equal(session.getState().chainChangeable, false);
});

test("a hello replaces the state the viewer held, and it and each pong tell how long the session has before it idles out", async () => {
  const page = browser();
  const session = open(page);
  await settled();
  const [peer] = page.peers;
  peer.become("connected");
  assert.equal(session.getState().chainChangeable, false);
  peer.tell({
    t: "windows",
    windows: [{ id: 2, kind: "dialog", x: 10, y: 20, w: 300, h: 200, outside: false, closable: true }],
  });
  peer.tell({ t: "nested", depth: 1 });
  peer.tell({
    t: "panel",
    panel: 1,
    kind: "open",
    name: "",
    types: [],
    multiple: false,
    directories: false,
    message: "",
    folder: "Samples",
    files: [],
    omitted: 0,
  });

  const before = Date.now();
  peer.tell({ ...hello, idleLeftMs: 60000 });
  const after = Date.now();

  const state = session.getState();
  assert.deepEqual(state.windows, []);
  assert.equal(state.nested, 0);
  assert.equal(state.panel, null);
  assert.equal(state.chainChangeable, true);
  assert.ok(state.idleEndsAt >= before + 60000 && state.idleEndsAt <= after + 60000);

  const ponged = Date.now();
  peer.tell({ t: "pong", c: performance.now(), idleLeftMs: 30000 });
  const idleEndsAt = session.getState().idleEndsAt;
  assert.ok(idleEndsAt >= ponged + 30000 && idleEndsAt <= Date.now() + 30000);
});

test("closing the viewer ends the offer still waiting for its answer", async () => {
  const page = browser();
  const session = open(page);
  await settled();

  session.close();

  assert.equal(page.offers[0].signal.aborted, true);
});

test("a press the browser cancels comes up where the pointer last was, and a touch drag is not the page's", async () => {
  const page = browser();
  const session = open(page);
  await settled();
  const [peer] = page.peers;
  peer.become("connected");
  peer.tell(hello);
  const { video } = page;
  assert.equal(video.style.touchAction, "none");

  video.fire("pointerdown", { button: 0, pointerId: 1, clientX: 100, clientY: 50 });
  video.fire("pointermove", { clientX: 200, clientY: 100 });
  video.fire("pointercancel");
  video.fire("lostpointercapture");

  const pointers = peer.sent.filter((message) => message.t === "pointer" && message.kind !== "move");
  assert.deepEqual(
    pointers.map(({ kind, x, y }) => [kind, x, y]),
    [
      ["down", 100, 50],
      ["up", 200, 100],
    ],
  );
  session.close();
  assert.equal(video.style.touchAction, "auto");
});

test("a key without a code that AppKit knows by name goes as that key", async () => {
  const page = browser();
  open(page);
  await settled();
  const [peer] = page.peers;
  peer.become("connected");
  const [sink] = page.sinks;

  assert.equal(sink.fire("keydown", { key: "Backspace", code: "", keyCode: 8, isComposing: false, repeat: false }), true);
  sink.fire("keyup", { key: "Backspace", code: "", keyCode: 8, isComposing: false, repeat: false });
  assert.equal(sink.fire("keydown", { key: "Enter", code: "", keyCode: 13, isComposing: false, repeat: false }), true);

  assert.deepEqual(
    peer.sent.filter((message) => message.t === "key").map((message) => `${message.code}${message.down ? "↓" : "↑"}`),
    ["51↓", "51↑", "36↓"],
  );
});

test("a phone keyboard's Backspace without a code over typed text is left to the textarea", async () => {
  const page = browser();
  open(page);
  await settled();
  const [peer] = page.peers;
  peer.become("connected");
  const [sink] = page.sinks;
  const backspace = { key: "Backspace", code: "", keyCode: 8, isComposing: false, repeat: false };
  sink.value = "ㅎ";
  sink.fire("input", { isComposing: false });

  assert.equal(sink.fire("keydown", backspace), false);
  sink.value = "";
  sink.fire("input", { isComposing: false });
  sink.fire("keyup", backspace);

  assert.deepEqual(
    peer.sent
      .filter((message) => message.t === "text" || message.t === "key")
      .map((message) => (message.t === "text" ? message.text : `${message.code}${message.down ? "↓" : "↑"}`)),
    ["ㅎ", "51↓", "51↑"],
  );
});

test("on a Mac, Command's release releases the keys pressed with it, whose own release the browser never tells", async () => {
  const real = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  Object.defineProperty(globalThis, "navigator", {
    value: { userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)" },
    configurable: true,
  });
  try {
    const page = browser();
    open(page);
    await settled();
    const [peer] = page.peers;
    peer.become("connected");
    const [sink] = page.sinks;
    const key = (key, code, fields = {}) => ({ key, code, keyCode: 0, isComposing: false, repeat: false, metaKey: true, ...fields });

    sink.fire("keydown", key("Meta", "MetaLeft"));
    sink.fire("keydown", key("z", "KeyZ"));
    sink.fire("keyup", key("Meta", "MetaLeft", { metaKey: false }));
    sink.fire("keyup", key("z", "KeyZ", { metaKey: false }));

    assert.deepEqual(
      peer.sent.filter((message) => message.t === "mods" || message.t === "key").map((message) => [message.t, message.code ?? null, message.down ?? null, message.mods]),
      [
        ["mods", null, null, 8],
        ["key", 6, true, 8],
        ["key", 6, false, 0],
        ["mods", null, null, 0],
      ],
    );
  } finally {
    Object.defineProperty(globalThis, "navigator", real);
  }
});

test("no token is a lost connection, and a sender of another protocol is no loss", async () => {
  const page = browser();
  const refused = open(page, {
    getToken: async () => {
      throw new Error("the application refused");
    },
  });
  await settled();

  assert.equal(refused.getState().lost, true);

  const session = open(page);
  await settled();
  page.peers[0].tell({ ...hello, protocol: 99 });

  assert.deepEqual(session.getState().otherProtocol, { server: 99 });
  assert.equal(session.getState().connection, "closed");
  assert.equal(session.getState().lost, false);
  assert.equal(page.peers[0].closed, true);
});

test("the server's end ends the session without a loss", async () => {
  const page = browser();
  const session = open(page);
  await settled();
  page.peers[0].tell({ t: "ended", reason: "IDLE" });

  assert.deepEqual(session.getState().ended, { reason: "IDLE" });
  page.peers[0].become("closed");
  assert.equal(session.getState().lost, false);
});
