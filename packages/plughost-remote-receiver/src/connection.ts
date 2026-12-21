import {
  parseServerText,
  AUDIO_BLOCK,
  type ViewerMessage,
  type ServerMessage,
} from "./wire.js";
import { RECEIVER_ERROR_MESSAGES } from "./receiver.errors.js";

/** How long the browser gathers its candidates before it offers; the server gathers its own for up to 5 seconds before it answers. */
const GATHERING_MS = 4000;

/** How long the offer waits for the server's answer, which comes after its own gathering, before the connection is lost. */
const SIGNALING_MS = 15_000;

export type RemoteConnectionState = "connecting" | "open" | "closed";

/** What a viewer joins a session with: a fresh token for each connection, which admits one offer. */
export interface RemoteJoin {
  /**
   * The URL of the signaling endpoint the offer goes to: the sender's `/rtc`
   * where the application serves it, such as `https://example.com/remote/rtc`
   * behind a proxy that serves the sender under `/remote`.
   */
  signalingUrl: string;
  token: string;
  iceServers: RTCIceServer[];
  /** `relay` connects only through TURN; `all`, the default, tries the server's address first. */
  iceTransportPolicy?: RTCIceTransportPolicy;
}

export interface RemoteConnectionEvents {
  text(message: ServerMessage): void;
  /** The sender speaks another protocol version, `protocol`, or none; the connection closes. */
  otherProtocol(protocol: number | null): void;
  /** One preview block: interleaved 48 kHz stereo 16-bit PCM. */
  audio(pcm: Int16Array): void;
  state(state: RemoteConnectionState): void;
  /** The editor's picture, for a `<video>` element. */
  stream(stream: MediaStream): void;
}

/**
 * What a peer connection's state says of the connection, or none when it
 * says nothing new: `disconnected` is ICE losing its path for a while, which
 * it finds again by itself or turns `failed`.
 */
export function connectionState(
  state: RTCPeerConnectionState,
): RemoteConnectionState | null {
  if (state === "connected") return "open";
  if (state === "failed" || state === "closed") return "closed";
  return null;
}

/**
 * The viewer's one WebRTC connection to a plugin editor session. ICE takes the
 * server's office address when it can and falls back to TURN. The picture is
 * an RTP track; input and notices go on the ordered `control` channel, and
 * the preview sound on the unordered `audio` channel that never retransmits.
 */
export class RemoteConnection {
  private readonly pc: RTCPeerConnection;
  private readonly control: RTCDataChannel;
  private wantAudio = false;
  private closed = false;
  /** Ends the offer still waiting for its answer. */
  private readonly signaling = new AbortController();

  constructor(
    join: RemoteJoin,
    private readonly events: RemoteConnectionEvents,
  ) {
    events.state("connecting");
    this.pc = new RTCPeerConnection({
      iceServers: join.iceServers,
      iceTransportPolicy: join.iceTransportPolicy ?? "all",
    });
    this.control = this.pc.createDataChannel("control");
    const audio = this.pc.createDataChannel("audio", {
      ordered: false,
      maxRetransmits: 0,
    });
    audio.binaryType = "arraybuffer";
    this.pc.addTransceiver("video", { direction: "recvonly" });
    this.pc.ontrack = (event) => {
      // Each frame shows as soon as it can be decoded.
      event.receiver.jitterBufferTarget = 0;
      events.stream(event.streams[0] ?? new MediaStream([event.track]));
    };
    this.control.onmessage = (event: MessageEvent<unknown>) => {
      if (typeof event.data !== "string") return;
      const read = parseServerText(event.data);
      if (read.kind === "message") events.text(read.message);
      else if (read.kind === "otherProtocol") {
        this.close();
        events.otherProtocol(read.protocol);
      }
    };
    audio.onmessage = (event: MessageEvent<unknown>) => {
      if (!this.wantAudio || !(event.data instanceof ArrayBuffer)) return;
      if (new DataView(event.data).getUint8(0) !== AUDIO_BLOCK) {
        return;
      }
      events.audio(new Int16Array(event.data.slice(1)));
    };
    this.pc.onconnectionstatechange = () => {
      const state = connectionState(this.pc.connectionState);
      if (state) events.state(state);
    };
    // The sender closing its side closes the channel at once; ICE would tell it only on failing, about 30 s later.
    this.control.onclose = () => {
      if (!this.closed) events.state("closed");
    };
    void this.negotiate(join.signalingUrl, join.token).catch(() => {
      if (!this.closed) events.state("closed");
    });
  }

  private async negotiate(signalingUrl: string, token: string): Promise<void> {
    await this.pc.setLocalDescription(await this.pc.createOffer());
    await new Promise<void>((resolve) => {
      if (this.pc.iceGatheringState === "complete") {
        resolve();
        return;
      }
      this.pc.addEventListener("icegatheringstatechange", () => {
        if (this.pc.iceGatheringState === "complete") resolve();
      });
      setTimeout(resolve, GATHERING_MS);
    });
    // Closed while it gathered: the server is not asked for a connection no one takes.
    if (this.closed) return;
    const timeout = setTimeout(() => this.signaling.abort(), SIGNALING_MS);
    let answer: RTCSessionDescriptionInit;
    try {
      const response = await fetch(signalingUrl, {
        method: "POST",
        headers: {
          authorization: `Bearer ${token}`,
          "content-type": "application/json",
        },
        body: JSON.stringify(this.pc.localDescription),
        signal: this.signaling.signal,
      });
      if (!response.ok)
        throw new Error(RECEIVER_ERROR_MESSAGES.OFFER_REFUSED);
      const body: unknown = await response.json();
      if (
        typeof body !== "object" ||
        body === null ||
        !("type" in body) ||
        body.type !== "answer" ||
        !("sdp" in body) ||
        typeof body.sdp !== "string"
      )
        throw new Error(RECEIVER_ERROR_MESSAGES.NOT_AN_ANSWER);
      answer = { type: "answer", sdp: body.sdp };
    } finally {
      clearTimeout(timeout);
    }
    if (this.closed) return;
    await this.pc.setRemoteDescription(answer);
  }

  /** Sends a message on the control channel; false when it is not open, so nothing went. */
  send(message: ViewerMessage): boolean {
    if (this.control.readyState !== "open") return false;
    this.control.send(JSON.stringify(message));
    return true;
  }

  /** Starts taking the preview sound. */
  startAudio(): void {
    this.wantAudio = true;
  }

  /** How many times the browser asked for a picture it could not decode. */
  async pictureLossCount(): Promise<number> {
    const report = await this.pc.getStats();
    let count = 0;
    report.forEach((entry: RTCStats) => {
      if (entry.type !== "inbound-rtp") return;
      const inbound = entry as RTCInboundRtpStreamStats;
      if (inbound.kind === "video" && typeof inbound.pliCount === "number") {
        count = inbound.pliCount;
      }
    });
    return count;
  }

  close(): void {
    this.closed = true;
    this.signaling.abort();
    this.pc.close();
  }
}
