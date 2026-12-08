/**
 * Plays a plug-in session's preview: a ring of interleaved stereo frames that
 * starts once 160 ms are buffered, over the network's jitter. A buffer 100 ms
 * past that is cut back to it, so what piles up in a burst does not stay as delay.
 */
class PreviewPlayer extends AudioWorkletProcessor {
  constructor() {
    super();
    this.ring = new Float32Array(sampleRate * 2 * 2);
    this.read = 0;
    this.write = 0;
    this.frames = 0;
    this.playing = false;
    this.target = Math.round(0.16 * sampleRate);
    this.port.onmessage = (event) => {
      const samples = event.data;
      for (let i = 0; i < samples.length; i++) {
        this.ring[this.write] = samples[i];
        this.write = (this.write + 1) % this.ring.length;
      }
      this.frames += samples.length / 2;
      if (this.frames > this.target + 0.1 * sampleRate) {
        const drop = this.frames - this.target;
        this.read = (this.read + drop * 2) % this.ring.length;
        this.frames -= drop;
      }
    };
  }

  process(_inputs, outputs) {
    const [left, right] = outputs[0];
    const count = left.length;
    if (!this.playing && this.frames >= this.target) this.playing = true;
    if (this.playing && this.frames >= count) {
      for (let i = 0; i < count; i++) {
        left[i] = this.ring[this.read];
        right[i] = this.ring[this.read + 1];
        this.read = (this.read + 2) % this.ring.length;
      }
      this.frames -= count;
    } else if (this.playing) {
      this.playing = false;
    }
    return true;
  }
}

registerProcessor("plughost-preview-player", PreviewPlayer);
