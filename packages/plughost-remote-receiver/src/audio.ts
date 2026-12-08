/** The preview's sample rate, which the server always sends. */
const SAMPLE_RATE = 48_000;
/** The player worklet, which the bundle serves beside this module. */
const WORKLET_URL = new URL(
  "./preview-player.worklet.js",
  import.meta.url,
);

/**
 * Plays the preview blocks the server sends. Browsers start sound only after
 * a person's gesture and give audio worklets only to secure pages, so it
 * starts on demand and reports whether it could.
 */
export class RemoteAudio {
  private context: AudioContext | null = null;
  private node: AudioWorkletNode | null = null;

  static available(): boolean {
    return typeof window !== "undefined" && window.isSecureContext;
  }

  async start(): Promise<void> {
    const context = new AudioContext({
      sampleRate: SAMPLE_RATE,
      latencyHint: "interactive",
    });
    this.context = context;
    await context.audioWorklet.addModule(WORKLET_URL);
    if (this.context !== context) return;
    this.node = new AudioWorkletNode(context, "plughost-preview-player", {
      outputChannelCount: [2],
    });
    this.node.connect(context.destination);
    await context.resume();
  }

  push(pcm: Int16Array): void {
    if (!this.node) return;
    const floats = new Float32Array(pcm.length);
    for (let i = 0; i < pcm.length; i++) floats[i] = (pcm[i] ?? 0) / 32768;
    this.node.port.postMessage(floats, [floats.buffer]);
  }

  close(): void {
    this.node?.disconnect();
    this.node = null;
    void this.context?.close();
    this.context = null;
  }
}
