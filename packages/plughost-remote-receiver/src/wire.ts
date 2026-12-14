import { z } from "zod";
import type { ServerMessage, ViewerMessage } from "./wire.generated.js";
import {
  PROTOCOL_VERSION,
  serverMessageJsonSchema,
  viewerMessageJsonSchema,
} from "./wire-schemas.generated.js";

export { PROTOCOL_VERSION };

/*
 * What a viewer of a remote editor session and the sender send each other on
 * the session's `control` data channel, and the management API's bodies. The
 * types and the schemas come from the JSON Schemas the sender's types make.
 */

export type * from "./wire.generated.js";

/** Checks a message the sender sends a viewer. */
export const ServerMessageSchema = z.fromJSONSchema(
  serverMessageJsonSchema,
) as z.ZodType<ServerMessage>;

/** Checks a message a viewer sends the sender. */
export const ViewerMessageSchema = z.fromJSONSchema(
  viewerMessageJsonSchema,
) as z.ZodType<ViewerMessage>;

export type PanelMessage = Extract<ServerMessage, { t: "panel" }>;
export type CursorMessage = Extract<ServerMessage, { t: "cursor" }>;
export type TransportMessage = Extract<ServerMessage, { t: "transport" }>;

/** Whether the server counts `message` as a person's action: every message but `ping` and `key-frame`. */
export function countsAsAction(message: ViewerMessage): boolean {
  return message.t !== "ping" && message.t !== "key-frame";
}

/** The first byte of a preview block on the `audio` channel. */
export const AUDIO_BLOCK = 2;

/**
 * What a text message of the server is to this viewer: a message of the
 * contract; the `hello` of a sender of another {@link PROTOCOL_VERSION}, or of
 * none (`protocol` null); or `unread`, not JSON or a message the contract does
 * not hold.
 */
export type ServerText =
  | { kind: "message"; message: ServerMessage }
  | { kind: "otherProtocol"; protocol: number | null }
  | { kind: "unread" };

/**
 * A `hello`'s version, read before the contract checks it: a sender of
 * another version may send another `hello`.
 */
const HelloSchema = z.object({
  t: z.literal("hello"),
  protocol: z.unknown().optional(),
});

/** What the server's text message `text` is to this viewer. */
export function parseServerText(text: string): ServerText {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    return { kind: "unread" };
  }
  const hello = HelloSchema.safeParse(raw);
  if (hello.success && hello.data.protocol !== PROTOCOL_VERSION) {
    const { protocol } = hello.data;
    return {
      kind: "otherProtocol",
      protocol: typeof protocol === "number" ? protocol : null,
    };
  }
  const parsed = ServerMessageSchema.safeParse(raw);
  return parsed.success
    ? { kind: "message", message: parsed.data }
    : { kind: "unread" };
}
