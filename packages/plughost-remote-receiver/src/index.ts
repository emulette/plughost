export { RemoteAudio } from "./audio.js";
export {
  RemoteConnection,
  type RemoteConnectionEvents,
  type RemoteConnectionState,
  type RemoteJoin,
} from "./connection.js";
export {
  createWindowDrag,
  headerCovered,
  headerStrip,
  menuPlacement,
  type RemoteFrame,
  type RemoteMenuAt,
  type RemoteMenuPlacement,
  type RemotePoint,
  type RemoteSize,
  type RemoteStrip,
  type RemoteWindow,
  type RemoteWindowDrag,
} from "./geometry.js";
export {
  attachInput,
  countClick,
  keyMessage,
  type RemoteClick,
  type RemoteInput,
  type RemoteInputHost,
} from "./input.js";
export {
  createRemoteSession,
  type RemoteMenu,
  type RemoteMenuWindow,
  type RemoteNote,
  type RemoteSession,
  type RemoteSessionOptions,
  type RemoteState,
} from "./session.js";
export {
  PROTOCOL_VERSION,
  ServerMessageSchema,
  ViewerMessageSchema,
  countsAsAction,
  parseServerText,
  type CursorMessage,
  type PanelMessage,
  type ServerText,
  type TransportMessage,
} from "./wire.js";
export type * from "./wire.generated.js";
