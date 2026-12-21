export function postStereoBlock(port, buf) {
  if (!(buf instanceof Float32Array) || buf.length % 2 ||
      buf.byteOffset !== 0 || buf.byteLength !== buf.buffer.byteLength) {
    throw new TypeError("Expected interleaved stereo frames spanning the entire buffer");
  }
  port.postMessage(buf, [buf.buffer]);
}

export class StereoRing {
  #samples;
  #head = 0;
  bufferedFrames = 0;
  underruns = 0;

  constructor(capacityFrames = 4096) {
    if (!Number.isSafeInteger(capacityFrames) || capacityFrames < 1) {
      throw new RangeError("Invalid frame capacity");
    }
    this.#samples = new Float32Array(2 * capacityFrames);
  }

  get capacityFrames() {
    return this.#samples.length / 2;
  }

  push(block) {
    if (!(block instanceof Float32Array) || block.length % 2) return 0;
    const count = Math.min(block.length / 2, this.capacityFrames - this.bufferedFrames);
    let tail = (this.#head + 2 * this.bufferedFrames) % this.#samples.length;
    for (let i = 0; i < 2 * count; i++) {
      this.#samples[tail++] = block[i];
      if (tail === this.#samples.length) tail = 0;
    }
    this.bufferedFrames += count;
    return count;
  }

  pop(left, right) {
    const count = Math.min(left.length, this.bufferedFrames);
    for (let i = 0; i < count; i++) {
      left[i] = this.#samples[this.#head++];
      const sample = this.#samples[this.#head++];
      if (right) right[i] = sample;
      else left[i] = (left[i] + sample) * 0.5;
      if (this.#head === this.#samples.length) this.#head = 0;
    }
    this.bufferedFrames -= count;
    if (count < left.length) {
      left.fill(0, count);
      right?.fill(0, count);
      this.underruns++;
    }
    return count;
  }
}

if (typeof AudioWorkletProcessor === "function" && typeof registerProcessor === "function") {
  class StereoProcessor extends AudioWorkletProcessor {
    constructor(options) {
      super();
      this.ring = new StereoRing(options?.processorOptions?.capacityFrames);
      this.port.onmessage = ({ data }) => this.ring.push(data);
      this.requestFrames();
    }

    requestFrames() {
      const { bufferedFrames, capacityFrames, underruns } = this.ring;
      this.port.postMessage({ type: "low_water", bufferedFrames, targetFrames: capacityFrames, underruns });
      this.retryIn = 8;
    }

    process(_inputs, outputs) {
      const channels = outputs[0];
      if (!channels?.length) return true;
      const lowWater = this.ring.capacityFrames / 2;
      if (this.ring.bufferedFrames > lowWater) this.retryIn = 0;
      this.ring.pop(channels[0], channels[1]);
      if (this.ring.bufferedFrames <= lowWater && --this.retryIn <= 0) this.requestFrames();
      return true;
    }
  }

  registerProcessor("strata-stereo", StereoProcessor);
}
