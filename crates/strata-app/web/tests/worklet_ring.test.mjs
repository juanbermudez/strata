import assert from "node:assert/strict";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { MessageChannel } from "node:worker_threads";
import { postStereoBlock, StereoRing } from "../audio_worklet.js";

test("stereo frames wrap in order and overflow preserves queued frames", () => {
  const ring = new StereoRing(3);
  const left = new Float32Array(3);
  const right = new Float32Array(3);
  assert.equal(ring.push(Float32Array.of(1, -1, 2, -2)), 2);
  assert.equal(ring.pop(left.subarray(0, 1), right.subarray(0, 1)), 1);
  assert.deepEqual([left[0], right[0]], [1, -1]);
  assert.equal(ring.push(Float32Array.of(3, -3, 4, -4, 5, -5)), 2);
  assert.equal(ring.push(Float32Array.of(6, -6)), 0);
  assert.equal(ring.bufferedFrames, 3);
  assert.equal(ring.pop(left, right), 3);
  assert.deepEqual([...left], [2, 3, 4]);
  assert.deepEqual([...right], [-2, -3, -4]);
  assert.equal(ring.bufferedFrames, 0);
  assert.equal(ring.underruns, 0);
});

test("partial and empty reads silence the missing frames and count once each", () => {
  const ring = new StereoRing(2);
  const left = Float32Array.of(7, 7);
  const right = Float32Array.of(8, 8);
  ring.push(Float32Array.of(1, 2));
  assert.equal(ring.pop(left, right), 1);
  assert.deepEqual([...left, ...right], [1, 0, 2, 0]);
  assert.equal(ring.underruns, 1);
  assert.equal(ring.pop(left, right), 0);
  assert.deepEqual([...left, ...right], [0, 0, 0, 0]);
  assert.equal(ring.underruns, 2);
});

test("the worklet requests a refill at half capacity and retries while starved", { timeout: 3000 }, async t => {
  const { port1, port2 } = new MessageChannel();
  t.after(() => {
    port1.close();
    port2.close();
    delete globalThis.AudioWorkletProcessor;
    delete globalThis.registerProcessor;
  });
  let Processor;
  globalThis.AudioWorkletProcessor = class { port = port1 };
  globalThis.registerProcessor = (name, ctor) => {
    assert.equal(name, "strata-stereo");
    Processor = ctor;
  };
  await import("../audio_worklet.js?processor");
  const processor = new Processor({ processorOptions: { capacityFrames: 4 } });
  const notice = { type: "low_water", bufferedFrames: 0, targetFrames: 4, underruns: 0 };
  assert.deepEqual(await once(port2, "message"), [notice]);

  const buf = Float32Array.of(1, 2, 3, 4, 5, 6, 7, 8);
  assert.throws(() => postStereoBlock(port2, buf.subarray(0, 4)), TypeError);
  assert.throws(() => postStereoBlock(port2, buf.subarray(4)), TypeError);
  assert.equal(buf.length, 8);
  const received = once(port1, "message");
  postStereoBlock(port2, buf);
  assert.equal(buf.byteLength, 0);
  await received;
  const output = [new Float32Array(2), new Float32Array(2)];
  assert.equal(processor.process([], [output]), true);
  assert.deepEqual(output.map(channel => [...channel]), [[1, 3], [2, 4]]);
  assert.deepEqual(await once(port2, "message"), [{ ...notice, bufferedFrames: 2 }]);
  for (let i = 0; i < 8; i++) processor.process([], [output]);
  assert.deepEqual(output.map(channel => [...channel]), [[0, 0], [0, 0]]);
  assert.deepEqual(await once(port2, "message"), [{ ...notice, underruns: 7 }]);
});

test("worklet source has no shared memory dependency", async () => {
  const source = await readFile(new URL("../audio_worklet.js", import.meta.url), "utf8");
  assert.doesNotMatch(source, new RegExp("Shared" + "ArrayBuffer"));
});
