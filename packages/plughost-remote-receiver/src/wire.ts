import { z } from "zod";
import type { ServerMessage, ViewerMessage } from "./wire.generated.js";
import {
  serverMessageJsonSchema,
  viewerMessageJsonSchema,
} from "./wire-schemas.generated.js";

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
