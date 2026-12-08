import { RemoteAudio } from "./audio.js";
import {
  RemoteConnection,
  type RemoteConnectionState,
  type RemoteJoin,
} from "./connection.js";
import type {
  RemoteFrame,
  RemoteMenuAt,
  RemotePoint,
  RemoteSize,
  RemoteWindow,
} from "./geometry.js";
import { attachInput, type RemoteInput } from "./input.js";
import {
  countsAsAction,
  type CursorMessage,
  type EndReason,
  type MenuItem,
  type PanelMessage,
  type ServerMessage,
  type TransportMessage,
  type ViewerMessage,
  type WarningCode,
} from "./wire.js";

/** How often the viewer measures the round trip and checks for lost pictures. */
const PING_MS = 2000;

/** How often a lost connection checks whether the server still has the session. */
const LOST_CHECK_MS = 10_000;

/** How seldom the viewer's own actions alone move `idleEndsAt` and tell listeners. */
const ACTION_NOTICE_MS = 1000;

/** A menu the plugin opened, drawn by the viewer. */
export interface RemoteMenu {
  menu: number;
  items: MenuItem[];
  /** Where its window is in region points; none when the plugin gave no frame. */
  at: RemoteMenuAt | null;
}

/** A plugin's menu window, which the viewer covers while it draws the menu itself. */
export interface RemoteMenuWindow extends RemoteFrame {
  id: number;
}

/** Something the plugin or the server told the viewer that a person should see. */
export type RemoteNote =
  | { kind: "editorClosed"; slot: number }
  | { kind: "displayLost" }
  | { kind: "pictureStopped" }
  | { kind: "openUrl"; url: string }
  | { kind: "reveal"; names: string[] }
  | { kind: "warning"; code: WarningCode };

export interface RemoteState {
  connection: RemoteConnectionState;
  /**
   * The connection closed, or no token came for it, while the session may
   * still run; checked until it is known. Not while `ended` or
   * `otherProtocol` is set.
   */
  lost: boolean;
  /** The session ended: with the server's reason, or none when the server was found no longer to have it. */
  ended: { reason: EndReason | null } | null;
  /**
   * The sender speaks another protocol version than this receiver's
   * `PROTOCOL_VERSION`, `server`, or none: the connection closed and is not
   * made again until `reconnect`. The two come from the same plughost release.
   */
  otherProtocol: { server: number | null } | null;
  region: RemoteSize | null;
  /** The plugin's cursor as CSS. */
  cursor: string;
  rttMs: number | null;
  transport: TransportMessage | null;
  /** How deep the plugin is in its own dialogs, menus or panels. */
  nested: number;
  /** Whether the chain may change: once the open connection's `hello` came, and not while the plugin is nested. */
  chainChangeable: boolean;
  /** When the server ends the session unless a person acts first (ms since the epoch); unknown before `hello`. */
  idleEndsAt: number | null;
  menu: RemoteMenu | null;
  menuWindows: RemoteMenuWindow[];
  /** The plugin's dialogs and popups, front to back. */
  windows: RemoteWindow[];
  /** The plugin's open or save panel to answer first; others wait behind it. */
  panel: PanelMessage | null;
  /** The latest note and when it came (ms since the epoch). */
  note: { note: RemoteNote; at: number } | null;
  audioOn: boolean;
}

export interface RemoteSessionOptions {
  /** Where the editor's picture shows and its input is taken. */
  video: HTMLVideoElement;
  /** A fresh token for each connection. */
  getToken: () => Promise<RemoteJoin>;
  /** Whether the server still has the session, asked while the connection is lost. */
  checkSession: () => Promise<boolean>;
}

export interface RemoteSession {
  getState(): RemoteState;
  /** Calls `listener` after each change of the state; returns what unsubscribes it. */
  subscribe(listener: () => void): () => void;
  chooseMenu(path: number[]): void;
  /** Closes the menu without a choice; true if one was open. */
  dismissMenu(): boolean;
  answerPanel(names: string[] | null): void;
  /** Moves a plugin window so its top-left corner is at `at` in region points. */
  moveWindow(window: number, at: RemotePoint): void;
  /** Closes a plugin window as its close button does; a window without one stays. */
  closeWindow(window: number): void;
  /** Starts the preview's sound; false when the browser gives none. */
  startAudio(): Promise<boolean>;
  /** Plays the preview, starting its sound first; false when there is no sound to play it with. */
  play(): Promise<boolean>;
  stop(): void;
  seek(position: number): void;
  loop(on: boolean): void;
  bypass(on: boolean): void;
  /** Plays the file `index` of the preview from its start. */
  file(index: number): void;
  /** Counts something a person did through the application, which the server counts too. */
  acted(): void;
  /** Connects again with a fresh token. */
  reconnect(): void;
  close(): void;
}

function cssCursor(message: CursorMessage): string {
  if (message.hidden) return "none";
  if (typeof message.shape === "string") return message.shape;
  const { png, hot } = message.shape;
  return `url(data:image/png;base64,${png}) ${Math.round(hot[0])} ${Math.round(hot[1])}, default`;
}

/**
 * One viewer of a plugin editor session: it joins with a fresh token,
 * shows the editor's picture in `video`, turns input there into the
 * plugin's, plays the preview when asked and keeps what the server tells
 * it. While its connection is lost it asks whether the session still runs.
 */
export function createRemoteSession(
  options: RemoteSessionOptions,
): RemoteSession {
  const { video } = options;
  const listeners = new Set<() => void>();
  let state: RemoteState = {
    connection: "connecting",
    lost: false,
    ended: null,
    otherProtocol: null,
    region: null,
    cursor: "default",
    rttMs: null,
    transport: null,
    nested: 0,
    chainChangeable: false,
    idleEndsAt: null,
    menu: null,
    menuWindows: [],
    windows: [],
    panel: null,
    note: null,
    audioOn: false,
  };
  let panels: PanelMessage[] = [];
  let cursorHidden = false;
  let idleLimitMs: number | null = null;
  let lastActionAt = Date.now();
  let actionNoticedAt = 0;
  // The open connection's server said hello: the state it sends since is the whole of it.
  let welcomed = false;
  let tokenFailed = false;
  let closed = false;
  let connection: RemoteConnection | null = null;
  let input: RemoteInput | null = null;
  let audio: RemoteAudio | null = null;
  let pinging: ReturnType<typeof setInterval> | null = null;
  let checking: ReturnType<typeof setInterval> | null = null;
  // Each connection's number: what an earlier one still reports is dropped.
  let joins = 0;

  const update = (change: Partial<RemoteState>): void => {
    const next = { ...state, ...change };
    next.chainChangeable =
      welcomed && next.nested === 0 && next.connection === "open";
    next.panel = panels[0] ?? null;
    next.idleEndsAt = idleLimitMs === null ? null : lastActionAt + idleLimitMs;
    next.lost =
      next.ended === null &&
      next.otherProtocol === null &&
      (next.connection === "closed" || tokenFailed);
    state = next;
    watchLost();
    for (const listener of listeners) listener();
  };

  const stopChecking = (): void => {
    if (checking !== null) clearInterval(checking);
    checking = null;
  };

  // A lost connection is the session's end only when the server no longer has it; while lost, that is checked again and again.
  function watchLost(): void {
    if (!state.lost || closed) {
      stopChecking();
      return;
    }
    if (checking !== null) return;
    const check = (): void =>
      void options
        .checkSession()
        .then((running) => {
          if (!running && state.lost && !closed) {
            update({ ended: { reason: null } });
          }
        })
        .catch(() => undefined);
    checking = setInterval(check, LOST_CHECK_MS);
    check();
  }

  const noteAction = (): void => {
    lastActionAt = Date.now();
    if (lastActionAt - actionNoticedAt < ACTION_NOTICE_MS) return;
    actionNoticedAt = lastActionAt;
    update({});
  };

  const send = (message: ViewerMessage): void => {
    const sent = connection?.send(message) ?? false;
    if (sent && countsAsAction(message)) noteAction();
  };

  const tell = (note: RemoteNote): void =>
    update({ note: { note, at: Date.now() } });

  const showPanels = (next: PanelMessage[]): void => {
    panels = next;
    update({});
  };

  const dismissMenu = (): boolean => {
    const open = state.menu;
    if (!open) return false;
    send({ t: "menu-close", menu: open.menu });
    update({ menu: null });
    return true;
  };

  const onText = (message: ServerMessage): void => {
    switch (message.t) {
      case "hello":
        // A hello starts the server's whole state again: what follows replaces what was held.
        welcomed = true;
        idleLimitMs = message.idleLimitMs;
        lastActionAt = Date.now() + message.idleLeftMs - message.idleLimitMs;
        panels = [];
        cursorHidden = false;
        update({
          region: { width: message.width, height: message.height },
          nested: 0,
          menu: null,
          menuWindows: [],
          windows: [],
          cursor: "default",
        });
        input?.updateLock();
        break;
      case "region":
        update({ region: { width: message.width, height: message.height } });
        break;
      case "cursor":
        cursorHidden = message.hidden;
        update({ cursor: cssCursor(message) });
        input?.updateLock();
        break;
      case "windows": {
        const frames = message.windows.map(({ x, y, w, h }) => ({
          x,
          y,
          w,
          h,
        }));
        update({
          menuWindows: message.windows
            .filter((window) => window.kind === "menu")
            .map(({ id, x, y, w, h }) => ({ id, x, y, w, h })),
          windows: message.windows.flatMap(
            ({ id, kind, x, y, w, h, closable }, index) =>
              kind === "dialog" || kind === "popup"
                ? [
                    {
                      id,
                      kind,
                      closable,
                      x,
                      y,
                      w,
                      h,
                      front: frames.slice(0, index),
                    },
                  ]
                : [],
          ),
        });
        break;
      }
      case "nested":
        update({ nested: message.depth });
        break;
      case "menu-opened": {
        const [x, y, width] = message.frame ?? [];
        update({
          menu: {
            menu: message.menu,
            items: message.items,
            at:
              x !== undefined && y !== undefined && width !== undefined
                ? { x, y, width }
                : null,
          },
        });
        break;
      }
      case "menu-closed":
        if (state.menu?.menu === message.menu) update({ menu: null });
        break;
      case "panel":
        showPanels([
          ...panels.filter((open) => open.panel !== message.panel),
          message,
        ]);
        break;
      case "panel-finished":
        showPanels(panels.filter((open) => open.panel !== message.panel));
        break;
      case "transport":
        update({ transport: message });
        break;
      case "pong":
        update({ rttMs: Math.max(0, performance.now() - message.c) });
        break;
      case "ended":
        update({ ended: { reason: message.reason } });
        break;
      case "stopped":
        // The picture stopped; the session and its chain go on until closed.
        tell({ kind: "pictureStopped" });
        break;
      case "editor-closed":
        tell({ kind: "editorClosed", slot: message.slot });
        break;
      case "display-lost":
        tell({ kind: "displayLost" });
        break;
      case "open-url":
        tell({ kind: "openUrl", url: message.url });
        break;
      case "reveal":
        tell({ kind: "reveal", names: message.names });
        break;
      case "warning":
        tell({ kind: "warning", code: message.code });
        break;
      case "chain":
      case "frame":
      case "stats":
        break;
    }
  };

  /** Ends the connection there is, if any, and what goes with it. */
  const disconnect = (): void => {
    welcomed = false;
    if (pinging !== null) clearInterval(pinging);
    pinging = null;
    input?.detach();
    input = null;
    connection?.close();
    connection = null;
    audio?.close();
    audio = null;
    video.srcObject = null;
  };

  const connect = (): void => {
    disconnect();
    joins += 1;
    const join = joins;
    tokenFailed = false;
    panels = [];
    cursorHidden = false;
    // A new connection starts from what the server tells it, not what an earlier one left.
    update({
      connection: "connecting",
      otherProtocol: null,
      transport: null,
      nested: 0,
      menu: null,
      menuWindows: [],
      windows: [],
      cursor: "default",
      audioOn: false,
    });
    options
      .getToken()
      .then((token) => {
        if (closed || join !== joins) return;
        start(token, join);
      })
      .catch(() => {
        if (closed || join !== joins) return;
        tokenFailed = true;
        update({ connection: "closed" });
      });
  };

  const start = (token: RemoteJoin, join: number): void => {
    const current = (): boolean => !closed && join === joins;
    const opened = new RemoteConnection(token, {
      text: (message) => {
        if (current()) onText(message);
      },
      otherProtocol: (server) => {
        if (!current()) return;
        disconnect();
        update({
          connection: "closed",
          otherProtocol: { server },
          audioOn: false,
        });
      },
      audio: (pcm) => audio?.push(pcm),
      state: (next) => {
        if (current()) update({ connection: next });
      },
      stream: (stream) => {
        video.srcObject = stream;
        void video.play().catch(() => undefined);
      },
    });
    connection = opened;
    input = attachInput(video, {
      send,
      region: () =>
        state.region ?? { width: video.videoWidth, height: video.videoHeight },
      cursorHidden: () => cursorHidden,
      dismissMenu,
    });
    let lostPictures = 0;
    pinging = setInterval(() => {
      opened.send({ t: "ping", c: performance.now() });
      // The browser lost a picture it needs: the server sends a key frame on request.
      void opened.pictureLossCount().then((count) => {
        if (count > lostPictures) opened.send({ t: "key-frame" });
        lostPictures = count;
      });
    }, PING_MS);
  };

  const startAudio = async (): Promise<boolean> => {
    if (!RemoteAudio.available()) return false;
    const starting = new RemoteAudio();
    try {
      await starting.start();
    } catch {
      starting.close();
      return false;
    }
    // The viewer closed or lost its connection while the player loaded.
    if (closed || !connection) {
      starting.close();
      return false;
    }
    audio?.close();
    audio = starting;
    connection.startAudio();
    update({ audioOn: true });
    return true;
  };

  connect();

  return {
    getState: () => state,
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    chooseMenu(path) {
      const open = state.menu;
      if (!open) return;
      send({ t: "menu-choose", menu: open.menu, path });
      update({ menu: null });
    },
    dismissMenu,
    answerPanel(names) {
      const [open, ...rest] = panels;
      if (!open) return;
      send({ t: "panel-answer", panel: open.panel, names });
      showPanels(rest);
    },
    moveWindow(window, at) {
      send({ t: "window-move", window, x: at.x, y: at.y });
    },
    closeWindow(window) {
      send({ t: "window-close", window });
    },
    startAudio,
    async play() {
      if (!state.audioOn && !(await startAudio())) return false;
      send({ t: "play" });
      return true;
    },
    stop: () => send({ t: "stop" }),
    seek: (position) => send({ t: "seek", position }),
    loop: (on) => send({ t: "loop", on }),
    bypass: (on) => send({ t: "bypass", on }),
    file: (index) => send({ t: "file", index }),
    acted: noteAction,
    reconnect: connect,
    close() {
      closed = true;
      stopChecking();
      disconnect();
      listeners.clear();
    },
  };
}
