// Written by scripts/generate-wire.mjs from schema/*.json. Do not edit.

/**
 * A pointer shape: a CSS cursor name, or an image.
 */
export type Cursor =
  | string
  | {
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
       * The shown editor.
       */
      editor: number;
      height: number;
      idleLimitMs: number;
      /**
       * Each slot's plugin title, in slot order.
       */
      plugins: string[];
      /**
       * Encoded pixels per region point.
       */
      scale: number;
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
       * The shown editor.
       */
      editor: number;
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
       * @minItems 4
       * @maxItems 4
       */
      frame: [number, number, number, number] | null;
      items: MenuItem[];
      menu: number;
      t: "menu-opened";
    }
  | {
      menu: number;
      t: "menu-closed";
    }
  | {
      /**
       * The panel picks folders rather than files.
       */
      directories: boolean;
      directory: string;
      files: string[];
      kind: PanelKind;
      message: string;
      multiple: boolean;
      /**
       * The name a save panel suggests.
       */
      name: string;
      panel: number;
      t: "panel";
      /**
       * The file types it takes.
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
      detail: string;
      t: "warning";
    }
  | {
      c: number;
      t: "pong";
    }
  | {
      encodeMicros: number;
      input: number;
      t: "frame";
      ts: number;
    }
  | {
      bytes: number;
      dropped: number;
      encodeMicros: number;
      frames: number;
      t: "stats";
      uptime: number;
    }
  | {
      bypass: boolean;
      /**
       * The file's length before the tail room.
       */
      end: number;
      /**
       * The file playing, of the `files` the preview may play.
       */
      file: number;
      files: number;
      /**
       * The application's ID of the file.
       */
      id: string;
      /**
       * The file's length with the tail room after it.
       */
      length: number;
      loop: boolean;
      playing: boolean;
      position: number;
      t: "transport";
    };
export type PointerAction = "down" | "up" | "move";
export type PointerButton = "left" | "right" | "middle";
export type WheelStep = "line" | "point";
/**
 * A message from the viewer: input to the shown editor, answers to its menus and panels, and the preview's controls.
 * Inputs carry a sequence number that the frames encoded after the sender applied it repeat back.
 */
export type ViewerMessage =
  | {
      button: PointerButton;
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
      bare: string;
      chars: string;
      code: number;
      down: boolean;
      mods: number;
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
  | "ambisonics4";
export type ProblemCode = "START_FAILED";

/**
 * One item of a menu the plugin opened.
 */
export interface MenuItem {
  enabled: boolean;
  index: number;
  separator: boolean;
  state: MenuItemState;
  submenu: MenuItem[];
  title: string;
}
/**
 * A window the plugin has open.
 */
export interface WindowInfo {
  h: number;
  id: number;
  kind: WindowKind;
  /**
   * The window lies outside the session's region.
   */
  outside: boolean;
  w: number;
  x: number;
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
    | "ambisonics4";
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
    | "ambisonics4";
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
  height: number;
  id: number;
  session: number | null;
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
 * A plug-in to load into a slot.
 */
export interface InsertRequest {
  plugin: {
    class_id: string;
    format: "vst3" | "audio-unit" | "clap";
  };
  /**
   * Where the plug-in goes; the chain's length appends it.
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
   * The plug-ins the session starts with, in order.
   */
  slots: OpenSlot[];
  /**
   * The slot whose plug-in turns a mono chain stereo, counted from 0.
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
  accessibility: boolean;
  screenRecording: boolean;
}
/**
 * A plug-in sessions may load, as the management API lists it.
 */
export interface ListedPlugin {
  name: string;
  plugin: {
    class_id: string;
    format: "vst3" | "audio-unit" | "clap";
  };
  /**
   * Empty when the plug-in names none.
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
 * A plug-in to load into a slot.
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
  credential?: string;
  urls: string[];
  username?: string;
}
/**
 * A viewer's token for one session, with the ICE servers the viewer connects through.
 */
export interface TokenResponse {
  iceServers: IceServer[];
  token: string;
}
