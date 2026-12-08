import { z } from "zod";

/*
 * What a viewer of a remote editor session and the sender send each other on
 * the session's `control` data channel. The sender's tests check what it
 * sends against a copy of this contract's JSON Schema.
 */

const SlotIndexSchema = z.number().int().nonnegative();

/** Why a session ended, as its `ended` message says. */
export const EndReasonSchema = z.enum([
  /** No one acted in the session for its idle limit. */
  "IDLE",
  /** The application closed it through the management API. */
  "CLOSED",
  /** The plug-in server stopped. */
  "SERVER_STOPPED",
  /** The plug-in host's session broke while it ran. */
  "SESSION_FAILED",
]);
export type EndReason = z.infer<typeof EndReasonSchema>;

/** What went wrong in a session that runs on, as its `warning` message says. */
export const WarningCodeSchema = z.enum([
  /** A change a plug-in refused was not undone. */
  "NOT_UNDONE",
  /** The preview did not start again. */
  "PREVIEW_NOT_STARTED",
  /** No video encoder could be made for the capture. */
  "VIDEO_NOT_STARTED",
  /** The target file a viewer chose could not be played. */
  "FILE_NOT_LOADED",
  /** After a refused change, the editor shown before could not be shown again. */
  "EDITOR_NOT_SHOWN",
  /** The capture's region or the chain's region could not grow. */
  "REGION_NOT_GROWN",
]);
export type WarningCode = z.infer<typeof WarningCodeSchema>;

/** One item of a menu a plug-in opened, as the plug-in server lists it. */
export interface MenuItem {
  index: number;
  title: string;
  enabled: boolean;
  state: "off" | "on" | "mixed";
  separator: boolean;
  submenu: MenuItem[];
}

const MenuItemSchema: z.ZodType<MenuItem> = z.lazy(() =>
  z.object({
    index: z.number(),
    title: z.string(),
    enabled: z.boolean(),
    state: z.enum(["off", "on", "mixed"]),
    separator: z.boolean(),
    submenu: z.array(MenuItemSchema),
  }),
);

const CursorImageSchema = z.object({
  png: z.string(),
  width: z.number(),
  height: z.number(),
  hot: z.tuple([z.number(), z.number()]),
});

/** The chain a viewer is told of: plug-in titles, bypasses and the shown editor. */
const ViewerChainShape = {
  plugins: z.array(z.string()),
  bypass: z.array(z.boolean()),
  stereoFrom: SlotIndexSchema.nullable(),
  shown: SlotIndexSchema,
  editor: z.number(),
  audio: z.boolean(),
};

/**
 * What the plug-in server sends a viewer on the `control` channel. English
 * text the server gives is `detail`, for logs; the application words what it
 * shows.
 */
export const ServerMessageSchema = z.discriminatedUnion("t", [
  z.object({
    t: z.literal("hello"),
    session: z.number(),
    ...ViewerChainShape,
    width: z.number(),
    height: z.number(),
    /** Encoded pixels per region point. */
    scale: z.number(),
    /** How long the session lives without anything a person did. */
    idleLimitMs: z.number().int().positive(),
  }),
  z.object({ t: z.literal("chain"), ...ViewerChainShape }),
  z.object({ t: z.literal("region"), width: z.number(), height: z.number() }),
  z.object({
    t: z.literal("windows"),
    windows: z.array(
      z.object({
        id: z.number(),
        kind: z.string(),
        x: z.number(),
        y: z.number(),
        w: z.number(),
        h: z.number(),
        /** The window lies outside the session's region. */
        outside: z.boolean(),
      }),
    ),
  }),
  z.object({
    t: z.literal("cursor"),
    shape: z.union([z.string(), CursorImageSchema]),
    hidden: z.boolean(),
  }),
  z.object({ t: z.literal("nested"), depth: z.number() }),
  z.object({
    t: z.literal("menu-opened"),
    menu: z.number(),
    items: z.array(MenuItemSchema),
    frame: z.tuple([z.number(), z.number(), z.number(), z.number()]).nullable(),
  }),
  z.object({ t: z.literal("menu-closed"), menu: z.number() }),
  z.object({
    t: z.literal("panel"),
    panel: z.number(),
    kind: z.enum(["open", "save"]),
    name: z.string(),
    types: z.array(z.string()),
    multiple: z.boolean(),
    /** The panel picks folders rather than files. */
    directories: z.boolean(),
    message: z.string(),
    directory: z.string(),
    files: z.array(z.string()),
  }),
  z.object({ t: z.literal("panel-finished"), panel: z.number() }),
  z.object({ t: z.literal("open-url"), url: z.string() }),
  z.object({ t: z.literal("reveal"), names: z.array(z.string()) }),
  z.object({ t: z.literal("editor-closed"), slot: z.number() }),
  z.object({ t: z.literal("display-lost") }),
  /** The picture stopped; the session and its chain go on until closed. */
  z.object({ t: z.literal("stopped"), detail: z.string() }),
  z.object({
    t: z.literal("ended"),
    reason: EndReasonSchema,
    detail: z.string().optional(),
  }),
  z.object({
    t: z.literal("warning"),
    code: WarningCodeSchema,
    detail: z.string(),
  }),
  z.object({ t: z.literal("pong"), c: z.number() }),
  /** Sent before each video frame: its RTP timestamp and the last input it shows. */
  z.object({
    t: z.literal("frame"),
    ts: z.number(),
    input: z.number(),
    encodeMicros: z.number(),
  }),
  /** The encoder's totals since the session started. */
  z.object({
    t: z.literal("stats"),
    frames: z.number(),
    bytes: z.number(),
    dropped: z.number(),
    encodeMicros: z.number(),
    /** Seconds since the session started. */
    uptime: z.number(),
  }),
  z.object({
    t: z.literal("transport"),
    file: z.number(),
    id: z.string(),
    files: z.number(),
    position: z.number(),
    length: z.number(),
    end: z.number(),
    playing: z.boolean(),
    loop: z.boolean(),
    bypass: z.boolean(),
  }),
]);
export type ServerMessage = z.infer<typeof ServerMessageSchema>;

/** What a viewer sends the server on the `control` channel; inputs carry a sequence number. */
export const ViewerMessageSchema = z.discriminatedUnion("t", [
  z.object({
    t: z.literal("pointer"),
    seq: z.number(),
    kind: z.enum(["down", "up", "move"]),
    button: z.enum(["left", "right", "middle"]),
    x: z.number(),
    y: z.number(),
    clicks: z.number(),
    mods: z.number(),
  }),
  z.object({
    t: z.literal("motion"),
    seq: z.number(),
    dx: z.number(),
    dy: z.number(),
    mods: z.number(),
  }),
  z.object({
    t: z.literal("wheel"),
    seq: z.number(),
    x: z.number(),
    y: z.number(),
    dx: z.number(),
    dy: z.number(),
    unit: z.enum(["line", "point"]),
    mods: z.number(),
  }),
  z.object({
    t: z.literal("key"),
    seq: z.number(),
    down: z.boolean(),
    code: z.number(),
    chars: z.string(),
    bare: z.string(),
    repeat: z.boolean(),
    mods: z.number(),
  }),
  z.object({ t: z.literal("text"), seq: z.number(), text: z.string() }),
  z.object({ t: z.literal("mods"), seq: z.number(), mods: z.number() }),
  z.object({ t: z.literal("release") }),
  z.object({
    t: z.literal("menu-choose"),
    menu: z.number(),
    path: z.array(z.number()),
  }),
  z.object({ t: z.literal("menu-close"), menu: z.number() }),
  z.object({
    t: z.literal("window-move"),
    window: z.number(),
    x: z.number(),
    y: z.number(),
  }),
  z.object({ t: z.literal("window-close"), window: z.number() }),
  z.object({
    t: z.literal("panel-answer"),
    panel: z.number(),
    names: z.array(z.string()).nullable(),
  }),
  z.object({ t: z.literal("key-frame") }),
  z.object({ t: z.literal("ping"), c: z.number() }),
  z.object({ t: z.literal("play") }),
  z.object({ t: z.literal("stop") }),
  z.object({ t: z.literal("seek"), position: z.number() }),
  z.object({ t: z.literal("loop"), on: z.boolean() }),
  z.object({ t: z.literal("bypass"), on: z.boolean() }),
  z.object({ t: z.literal("file"), index: z.number() }),
]);
export type ViewerMessage = z.infer<typeof ViewerMessageSchema>;

export type PanelMessage = Extract<ServerMessage, { t: "panel" }>;
export type CursorMessage = Extract<ServerMessage, { t: "cursor" }>;
export type TransportMessage = Extract<ServerMessage, { t: "transport" }>;

/** The messages the server does not count as a person's action. */
export function countsAsAction(message: ViewerMessage): boolean {
  return message.t !== "ping" && message.t !== "key-frame";
}

/** The first byte of a preview block on the `audio` channel. */
export const AUDIO_BLOCK = 2;

/**
 * A text message of the server, or null when it is not one this viewer reads:
 * a kind not in the contract is dropped.
 */
export function parseServerText(
  text: string,
): ServerMessage | null {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    return null;
  }
  const parsed = ServerMessageSchema.safeParse(raw);
  return parsed.success ? parsed.data : null;
}
