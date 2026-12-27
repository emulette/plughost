// Written by scripts/generate-wire.mjs from schema/*.json. Do not edit.

/** The version of the messages this receiver reads and sends, which the sender's `hello` tells. */
export const PROTOCOL_VERSION = 2;

/**
 * A pointer shape: a CSS cursor name, or an image.
 */
export type Cursor =
  | string
  | {
      /**
       * Its height, in points.
       */
      height: number;
      /**
       * The hot spot, in points from the image's top-left corner.
       *
       * @minItems 2
       * @maxItems 2
       */
      hot: [number, number];
      /**
       * The PNG, in base64.
       */
      png: string;
      /**
       * Its width, in points.
       */
      width: number;
    };
/**
 * Why a session ended.
 */
export type EndReason = "IDLE" | "CLOSED" | "SERVER_STOPPED" | "SESSION_FAILED";
export type MenuItemState = "off" | "on" | "mixed";
export type PanelKind = "open" | "save";
/**
 * What went wrong in a session that runs on.
 */
export type WarningCode =
  | "NOT_UNDONE"
  | "PREVIEW_NOT_STARTED"
  | "VIDEO_NOT_STARTED"
  | "FILE_NOT_LOADED"
  | "EDITOR_NOT_SHOWN"
  | "REGION_NOT_GROWN";
export type WindowKind = "editor" | "menu" | "dialog" | "popup" | "other";
/**
 * A message to a viewer.
 */
export type ServerMessage =
  | {
      /**
       * Whether the preview runs.
       */
      audio: boolean;
      /**
       * Whether each slot is off.
       */
      bypass: boolean[];
      /**
       * The shown editor's number, which changes when another editor is shown.
       */
      editor: number;
      /**
       * The region's height, in points.
       */
      height: number;
      /**
       * How long, in milliseconds, of the idle limit is left now: the session ends this long from now unless a
       * person does something in it. Anything a viewer or the management API did counts, so it may be less than
       * the limit when the viewer joins.
       */
      idleLeftMs: number;
      /**
       * How long, in milliseconds, the session lives without anything a person did.
       */
      idleLimitMs: number;
      /**
       * No editor is shown: the shown slot's editor closed, as when the shown slot was removed or replaced, and no
       * slot's editor opened in its place. `shown` is then the slot whose editor was to be shown and `editor` the
       * editor that closed, which input does not reach. Left out while an editor is shown.
       */
      noEditor?: boolean;
      /**
       * Each slot's plugin title, in slot order.
       */
      plugins: string[];
      /**
       * The protocol version the sender speaks: the version of the messages and audio blocks it sends and reads.
       */
      protocol: number;
      /**
       * Encoded pixels per region point.
       */
      scale: number;
      /**
       * The session's number.
       */
      session: number;
      /**
       * The slot whose editor is shown.
       */
      shown: number;
      /**
       * The slot whose plugin turns a mono chain stereo.
       */
      stereoFrom: number | null;
      t: "hello";
      /**
       * The region's width, in points.
       */
      width: number;
    }
  | {
      /**
       * Whether the preview runs.
       */
      audio: boolean;
      /**
       * Whether each slot is off.
       */
      bypass: boolean[];
      /**
       * The shown editor's number, which changes when another editor is shown.
       */
      editor: number;
      /**
       * No editor is shown: the shown slot's editor closed, as when the shown slot was removed or replaced, and no
       * slot's editor opened in its place. `shown` is then the slot whose editor was to be shown and `editor` the
       * editor that closed, which input does not reach. Left out while an editor is shown.
       */
      noEditor?: boolean;
      /**
       * Each slot's plugin title, in slot order.
       */
      plugins: string[];
      /**
       * The slot whose editor is shown.
       */
      shown: number;
      /**
       * The slot whose plugin turns a mono chain stereo.
       */
      stereoFrom: number | null;
      t: "chain";
    }
  | {
      height: number;
      t: "region";
      width: number;
    }
  | {
      t: "windows";
      windows: WindowInfo[];
    }
  | {
      /**
       * The plugin hid the pointer, as for a drag that turns a knob without end, or set one with nothing to see.
       */
      hidden: boolean;
      shape: Cursor;
      t: "cursor";
    }
  | {
      depth: number;
      t: "nested";
    }
  | {
      /**
       * Null when its window did not show within half a second of the menu opening.
       *
       * @minItems 4
       * @maxItems 4
       */
      frame: [number, number, number, number] | null;
      /**
       * Its items, hidden ones left out.
       */
      items: MenuItem[];
      /**
       * The menu's number, which `menu-choose` and `menu-close` name it by.
       */
      menu: number;
      t: "menu-opened";
    }
  | {
      menu: number;
      t: "menu-closed";
    }
  | {
      /**
       * Whether it takes folders.
       */
      directories: boolean;
      /**
       * The entries of that folder but hidden ones: files, folders and bundles such as `.vst3`, whatever their type.
       */
      files: string[];
      /**
       * The name of the folder it lists, never its path; empty for a folder without one, such as `/`.
       */
      folder: string;
      kind: PanelKind;
      /**
       * The message it shows, which may be empty.
       */
      message: string;
      /**
       * Whether it takes several entries.
       */
      multiple: boolean;
      /**
       * The name a save panel suggests.
       */
      name: string;
      /**
       * How many more entries the folder has, last by name, which `files` leaves out as they do not fit a message.
       */
      omitted: number;
      /**
       * The panel's number, which `panel-answer` names it by.
       */
      panel: number;
      t: "panel";
      /**
       * The file name extensions it takes, none for any.
       */
      types: string[];
    }
  | {
      panel: number;
      t: "panel-finished";
    }
  | {
      t: "open-url";
      url: string;
    }
  | {
      names: string[];
      t: "reveal";
    }
  | {
      slot: number;
      t: "editor-closed";
    }
  | {
      t: "display-lost";
    }
  | {
      /**
       * Why, in English for logs.
       */
      detail: string;
      t: "stopped";
    }
  | {
      /**
       * The error that ended it, for a failed session.
       */
      detail?: string;
      reason: EndReason;
      t: "ended";
    }
  | {
      code: WarningCode;
      /**
       * What went wrong, in English for logs.
       */
      detail: string;
      t: "warning";
    }
  | {
      c: number;
      idleLeftMs: number;
      t: "pong";
    }
  | {
      /**
       * How long the frame took to encode, in microseconds.
       */
      encodeMicros: number;
      /**
       * The `seq` of the last input passed on to the editor when the frame was handed to the encoder.
       */
      input: number;
      t: "frame";
      /**
       * The frame's RTP timestamp.
       */
      ts: number;
    }
  | {
      /**
       * Bytes encoded.
       */
      bytes: number;
      /**
       * Frames the encoder refused or failed.
       */
      dropped: number;
      /**
       * The time spent encoding, in microseconds.
       */
      encodeMicros: number;
      /**
       * Frames encoded.
       */
      frames: number;
      t: "stats";
      /**
       * Seconds since the session started.
       */
      uptime: number;
    }
  | {
      /**
       * Whether it plays the file as if the chain were not there.
       */
      bypass: boolean;
      /**
       * The file's length before the tail room.
       */
      end: number;
      /**
       * The file playing, of the `files` the preview may play.
       */
      file: number;
      /**
       * How many files the preview may play.
       */
      files: number;
      /**
       * The application's ID of the file.
       */
      id: string;
      /**
       * The file's length with the tail room after it.
       */
      length: number;
      /**
       * Whether it plays the file over and over.
       */
      loop: boolean;
      playing: boolean;
      /**
       * Where the preview stands.
       */
      position: number;
      t: "transport";
    };
export type PointerAction = "down" | "up" | "move";
export type PointerButton = "left" | "right" | "middle";
export type WheelStep = "line" | "point";
/**
 * A message from the viewer: input to the shown editor, answers to its menus and panels, and the preview's controls.
 * Inputs carry a sequence number that the frames encoded after the sender applied it repeat back, and modifiers as
 * bits: 1 Shift, 2 Control, 4 Option, 8 Command, 16 Caps Lock.
 */
export type ViewerMessage =
  | {
      button: PointerButton;
      /**
       * The click count of a down or up: 2 for the second click of a double click.
       */
      clicks: number;
      kind: PointerAction;
      mods: number;
      seq: number;
      t: "pointer";
      x: number;
      y: number;
    }
  | {
      dx: number;
      dy: number;
      mods: number;
      seq: number;
      t: "motion";
    }
  | {
      dx: number;
      dy: number;
      mods: number;
      seq: number;
      t: "wheel";
      unit: WheelStep;
      x: number;
      y: number;
    }
  | {
      /**
       * The characters it types with Shift but no other modifier, as AppKit's `charactersIgnoringModifiers`.
       */
      bare: string;
      /**
       * The characters it types, as AppKit's `characters`.
       */
      chars: string;
      /**
       * Its macOS virtual key code.
       */
      code: number;
      down: boolean;
      mods: number;
      /**
       * Whether the key is held and repeats.
       */
      repeat: boolean;
      seq: number;
      t: "key";
    }
  | {
      seq: number;
      t: "text";
      text: string;
    }
  | {
      mods: number;
      seq: number;
      t: "mods";
    }
  | {
      t: "release";
    }
  | {
      menu: number;
      path: number[];
      t: "menu-choose";
    }
  | {
      menu: number;
      t: "menu-close";
    }
  | {
      t: "window-move";
      window: number;
      x: number;
      y: number;
    }
  | {
      t: "window-close";
      window: number;
    }
  | {
      names?: string[] | null;
      panel: number;
      t: "panel-answer";
    }
  | {
      t: "key-frame";
    }
  | {
      c: number;
      t: "ping";
    }
  | {
      t: "play";
    }
  | {
      t: "stop";
    }
  | {
      position: number;
      t: "seek";
    }
  | {
      on: boolean;
      t: "loop";
    }
  | {
      on: boolean;
      t: "bypass";
    }
  | {
      index: number;
      t: "file";
    };
/**
 * What a session description is.
 */
export type DescriptionKind = "offer" | "answer";
/**
 * The name of a layout with channels, such as `stereo` or `surround51`.
 */
export type LayoutName =
  | "mono"
  | "stereo"
  | "surround51"
  | "surround71"
  | "lcr"
  | "quad"
  | "surround50"
  | "surround70"
  | "surround512"
  | "surround514"
  | "surround712"
  | "surround714"
  | "surround916"
  | "ambisonics1"
  | "ambisonics2"
  | "ambisonics3"
  | "ambisonics4"
  | "surround716"
  | "surround702"
  | "lcrs"
  | "surround60"
  | "surround61"
  | "surround70sdds"
  | "surround71sdds"
  | "surround502"
  | "surround504"
  | "surround704"
  | "surround706"
  | "surround904"
  | "surround914"
  | "surround906"
  | "ambisonics5"
  | "ambisonics6"
  | "ambisonics7"
  | "surround916itu";
export type ProblemCode = "START_FAILED";

/**
 * One item of a menu the plugin opened.
 */
export interface MenuItem {
  /**
   * Whether it can be chosen.
   */
  enabled: boolean;
  /**
   * Its place among all its menu's items, hidden ones included: `menu-choose` names items by it, as titles may be
   * empty or repeat.
   */
  index: number;
  /**
   * Whether it is a separator line.
   */
  separator: boolean;
  state: MenuItemState;
  /**
   * The items of its submenu, if it opens one.
   */
  submenu: MenuItem[];
  title: string;
}
/**
 * A window the plugin has open.
 */
export interface WindowInfo {
  /**
   * Whether it has a close button, which `window-close` presses; closing a window without one does nothing.
   */
  closable: boolean;
  /**
   * Its height, in points.
   */
  h: number;
  /**
   * The window's number, which stays the same while the window exists.
   */
  id: number;
  kind: WindowKind;
  /**
   * Part of the window lies outside the session's region, which is not captured.
   */
  outside: boolean;
  /**
   * Its width, in points.
   */
  w: number;
  /**
   * Its left edge, in points from the region's.
   */
  x: number;
  /**
   * Its top edge, in points from the region's.
   */
  y: number;
}
/**
 * A session description as a viewer offers it and is answered: its kind and its SDP.
 */
export interface Answer {
  sdp: string;
  type: DescriptionKind;
}
export interface BypassRequest {
  bypass: boolean;
}
/**
 * A slot of the chain.
 */
export interface ChainSlot {
  /**
   * Whether it is off.
   */
  bypass: boolean;
  /**
   * The name of its main input's layout, such as `stereo`; none while the chain is not prepared.
   */
  input: LayoutName | null;
  /**
   * Its vendor and name.
   */
  name: string;
  /**
   * The name of its main output's layout; none while the chain is not prepared.
   */
  output: LayoutName | null;
  /**
   * Its plugin.
   */
  plugin: {
    class_id: string;
    format: "vst3" | "audio-unit" | "clap";
  };
}
/**
 * The layout a plugin refused, at its slot counted from 0.
 */
export interface Refusal {
  /**
   * The name of a layout with channels, such as `stereo` or `surround51`.
   */
  input:
    | "mono"
    | "stereo"
    | "surround51"
    | "surround71"
    | "lcr"
    | "quad"
    | "surround50"
    | "surround70"
    | "surround512"
    | "surround514"
    | "surround712"
    | "surround714"
    | "surround916"
    | "ambisonics1"
    | "ambisonics2"
    | "ambisonics3"
    | "ambisonics4"
    | "surround716"
    | "surround702"
    | "lcrs"
    | "surround60"
    | "surround61"
    | "surround70sdds"
    | "surround71sdds"
    | "surround502"
    | "surround504"
    | "surround704"
    | "surround706"
    | "surround904"
    | "surround914"
    | "surround906"
    | "ambisonics5"
    | "ambisonics6"
    | "ambisonics7"
    | "surround916itu";
  /**
   * The name of a layout with channels, such as `stereo` or `surround51`.
   */
  output:
    | "mono"
    | "stereo"
    | "surround51"
    | "surround71"
    | "lcr"
    | "quad"
    | "surround50"
    | "surround70"
    | "surround512"
    | "surround514"
    | "surround712"
    | "surround714"
    | "surround916"
    | "ambisonics1"
    | "ambisonics2"
    | "ambisonics3"
    | "ambisonics4"
    | "surround716"
    | "surround702"
    | "lcrs"
    | "surround60"
    | "surround61"
    | "surround70sdds"
    | "surround71sdds"
    | "surround502"
    | "surround504"
    | "surround704"
    | "surround706"
    | "surround904"
    | "surround914"
    | "surround906"
    | "ambisonics5"
    | "ambisonics6"
    | "ambisonics7"
    | "surround916itu";
  /**
   * The slot, counted from 0.
   */
  slot: number;
}
/**
 * The chain as the management API tells it.
 */
export interface ChainResponse {
  /**
   * Whether the preview runs.
   */
  audio: boolean;
  /**
   * No editor is shown: the shown slot's editor closed, as when the shown slot was removed or replaced, and no
   * slot's editor opened in its place. `shown` is then the slot whose editor was to be shown. Left out while an
   * editor is shown.
   */
  noEditor?: boolean;
  /**
   * The slots, in order.
   */
  plugins: ChainSlot[];
  /**
   * What a plugin refused when the chain could not be prepared for the preview.
   */
  refused: Refusal | null;
  /**
   * The slot whose editor is shown.
   */
  shown: number;
  /**
   * The slot whose plugin turns a mono chain stereo.
   */
  stereoFrom: number | null;
}
export interface ConfirmRequest {
  /**
   * Where each slot's state goes, in slot order, as the application names it.
   */
  states: unknown[];
}
/**
 * A state stored: its plugin, size and SHA-256, and whether its slot is off.
 */
export interface StoredState {
  bypass: boolean;
  bytes: number;
  plugin: {
    class_id: string;
    format: "vst3" | "audio-unit" | "clap";
  };
  sha256: string;
}
/**
 * The states a confirmation stored, in slot order, and the stereo start: the chain as it was heard.
 */
export interface ConfirmResponse {
  states: StoredState[];
  stereoFrom: number | null;
}
/**
 * A session display, its size in points, and the session that holds it.
 */
export interface DisplayInfo {
  /**
   * Its height in points.
   */
  height: number;
  /**
   * The display's identifier, as `SenderConfig::displays` names it.
   */
  id: number;
  /**
   * The session that holds it, also while that session's helper exits after the session ended.
   */
  session: number | null;
  /**
   * Its width in points.
   */
  width: number;
}
/**
 * The session displays and the sessions on them.
 */
export interface DisplaysResponse {
  displays: DisplayInfo[];
}
export interface EditorRequest {
  slot: number;
}
/**
 * A plugin to load into a slot.
 */
export interface InsertRequest {
  plugin: {
    class_id: string;
    format: "vst3" | "audio-unit" | "clap";
  };
  /**
   * Where the plugin goes; the chain's length appends it.
   */
  slot: number;
  /**
   * Where the state it starts in is, as the application names it; its own initial state without one.
   */
  state?: unknown;
}
export interface MoveRequest {
  to: number;
}
/**
 * A session description as a viewer offers it and is answered: its kind and its SDP.
 */
export interface Offer {
  sdp: string;
  type: DescriptionKind;
}
export interface OpenChain {
  /**
   * The plugins the session starts with, in order.
   */
  slots: OpenSlot[];
  /**
   * The slot whose plugin turns a mono chain stereo, counted from 0.
   */
  stereoFrom?: number | null;
}
/**
 * A slot of the chain a session opens with.
 */
export interface OpenSlot {
  /**
   * Whether it starts off.
   */
  bypass: boolean;
  plugin: {
    class_id: string;
    format: "vst3" | "audio-unit" | "clap";
  };
  /**
   * Where the state it starts in is, as the application names it; its own initial state without one.
   */
  state?: unknown;
}
export interface OpenRequest {
  chain: OpenChain;
  [k: string]: unknown;
}
/**
 * A session just opened: its chain, its number, the size of its region, and how long it lives without anything a
 * person did.
 */
export interface OpenResponse {
  /**
   * Whether the preview runs.
   */
  audio: boolean;
  height: number;
  idleLimitMs: number;
  /**
   * No editor is shown: the shown slot's editor closed, as when the shown slot was removed or replaced, and no
   * slot's editor opened in its place. `shown` is then the slot whose editor was to be shown. Left out while an
   * editor is shown.
   */
  noEditor?: boolean;
  /**
   * The slots, in order.
   */
  plugins: ChainSlot[];
  /**
   * What a plugin refused when the chain could not be prepared for the preview.
   */
  refused: Refusal | null;
  session: number;
  /**
   * The slot whose editor is shown.
   */
  shown: number;
  /**
   * The slot whose plugin turns a mono chain stereo.
   */
  stereoFrom: number | null;
  width: number;
}
/**
 * Whether macOS lets the sender capture the screen and keep the machine's own mouse and keyboard from the editors.
 */
export interface PermissionsResponse {
  /**
   * Accessibility: without it the Mac's own mouse and keyboard still reach the editors.
   */
  accessibility: boolean;
  /**
   * Screen Recording: without it no session sends a picture.
   */
  screenRecording: boolean;
}
/**
 * A plugin sessions may load, as the management API lists it.
 */
export interface ListedPlugin {
  /**
   * Its name.
   */
  name: string;
  /**
   * Its identifier, which open and insert requests name it by.
   */
  plugin: {
    class_id: string;
    format: "vst3" | "audio-unit" | "clap";
  };
  /**
   * Empty when the plugin names none.
   */
  vendor: string;
}
/**
 * The plugins sessions may load.
 */
export interface PluginsResponse {
  plugins: ListedPlugin[];
}
/**
 * What went wrong, in English for logs; the application words what it shows.
 */
export interface Problem {
  /**
   * Set when a session did not start.
   */
  code?: "START_FAILED";
  error: string;
  input?: LayoutName;
  output?: LayoutName;
  /**
   * The slot whose plugin refused a layout, counted from 0, and the main input and output it refused.
   */
  slot?: number;
}
/**
 * A plugin to load into a slot.
 */
export interface ReplaceRequest {
  plugin: {
    class_id: string;
    format: "vst3" | "audio-unit" | "clap";
  };
  /**
   * Where the state it starts in is, as the application names it; its own initial state without one.
   */
  state?: unknown;
}
/**
 * A running session: its chain, its number, and the seconds since it opened.
 */
export interface SessionInfo {
  /**
   * Whether the preview runs.
   */
  audio: boolean;
  /**
   * No editor is shown: the shown slot's editor closed, as when the shown slot was removed or replaced, and no
   * slot's editor opened in its place. `shown` is then the slot whose editor was to be shown. Left out while an
   * editor is shown.
   */
  noEditor?: boolean;
  /**
   * The slots, in order.
   */
  plugins: ChainSlot[];
  /**
   * What a plugin refused when the chain could not be prepared for the preview.
   */
  refused: Refusal | null;
  session: number;
  /**
   * The slot whose editor is shown.
   */
  shown: number;
  /**
   * The slot whose plugin turns a mono chain stereo.
   */
  stereoFrom: number | null;
  uptime: number;
}
/**
 * The sessions running.
 */
export interface SessionsResponse {
  sessions: SessionInfo[];
}
export interface StereoFromRequest {
  slot?: number | null;
}
/**
 * One ICE server as browsers and the WebRTC stack take it.
 */
export interface IceServer {
  /**
   * The TURN password, empty for a STUN server.
   */
  credential?: string;
  /**
   * The server's `stun:`, `turn:` or `turns:` URLs.
   */
  urls: string[];
  /**
   * The TURN user name, empty for a STUN server.
   */
  username?: string;
}
/**
 * A viewer's token for one session, with the ICE servers the viewer connects through.
 */
export interface TokenResponse {
  iceServers: IceServer[];
  token: string;
}
