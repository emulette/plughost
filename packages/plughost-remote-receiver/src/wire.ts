import { PROTOCOL_VERSION, type ServerMessage } from "./wire.generated.js";

/*
 * What a viewer of a remote editor session and the sender send each other on
 * the session's `control` data channel, and the management API's bodies. The
 * types and the schemas come from the JSON Schemas the sender's types make.
 */

export type * from "./wire.generated.js";
export { PROTOCOL_VERSION };

export type PanelMessage = Extract<ServerMessage, { t: "panel" }>;
export type CursorMessage = Extract<ServerMessage, { t: "cursor" }>;
export type TransportMessage = Extract<ServerMessage, { t: "transport" }>;

/** The first byte of a preview block on the `audio` channel. */
export const AUDIO_BLOCK = 2;

/**
 * What a text message of the server is to this viewer: a message, by its
 * `t`; the `hello` of a sender of another {@link PROTOCOL_VERSION}, or of none
 * (`protocol` null); or `unread`, not a JSON object with a `t`. A sender of
 * this version sends the messages its types hold, so a message is not checked
 * further, and one of a kind the viewer does not know is left by its reader.
 */
export type ServerText =
  | { kind: "message"; message: ServerMessage }
  | { kind: "otherProtocol"; protocol: number | null }
  | { kind: "unread" };

/** What the server's text message `text` is to this viewer. */
export function parseServerText(text: string): ServerText {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    return { kind: "unread" };
  }
  if (typeof raw !== "object" || raw === null || !("t" in raw)) {
    return { kind: "unread" };
  }
  if (typeof raw.t !== "string") return { kind: "unread" };
  // A sender of another version may send another `hello`, so its version is read before the rest.
  if (raw.t === "hello") {
    const protocol = "protocol" in raw ? raw.protocol : undefined;
    if (protocol !== PROTOCOL_VERSION) {
      return {
        kind: "otherProtocol",
        protocol: typeof protocol === "number" ? protocol : null,
      };
    }
  }
  return { kind: "message", message: raw as ServerMessage };
}
