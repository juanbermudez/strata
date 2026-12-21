import assert from "node:assert/strict";
import test from "node:test";
import { assertNoSubmittedWorkDone, DeviceLostBridge } from "../device_lost_bridge.js";

function fakeDevice(t) {
  const { promise, resolve, reject } = Promise.withResolvers();
  let count = 0;
  t.after(() => assertNoSubmittedWorkDone(count));
  return {
    lost: promise,
    resolve,
    reject,
    queue: { onSubmittedWorkDone() { count++; } },
  };
}

const info = { reason: "destroyed", message: "device removed" };

test("a generation delivers once even with repeated attachment before and after loss", async t => {
  const bridge = new DeviceLostBridge();
  const events = [];
  const device = fakeDevice(t);
  const notify = event => events.push(event);
  const observed = bridge.attach(device, 0, notify);
  bridge.attach(device, 0, notify);
  device.resolve(info);
  await observed;
  await bridge.attach(device, 0, notify);
  assert.deepEqual(events, [{ gen: 0, ...info }]);
});

test("replacement suppresses an already queued loss and ignores stale reattachment", async t => {
  const bridge = new DeviceLostBridge();
  const events = [];
  const first = fakeDevice(t);
  const second = fakeDevice(t);
  const notify = event => events.push(event);
  const pending = bridge.attach(first, 1n, notify);
  first.resolve(info);
  const current = bridge.attach(second, 2n, notify);
  bridge.attach(first, 1n, notify);
  second.resolve({ reason: "unknown", message: "lost" });
  await Promise.all([pending, current]);
  assert.deepEqual(events, [{ gen: 2n, reason: "unknown", message: "lost" }]);
});

test("detach is idempotent and silences a pending observer", async t => {
  const bridge = new DeviceLostBridge();
  const device = fakeDevice(t);
  let calls = 0;
  const pending = bridge.attach(device, 3, () => calls++);
  bridge.detach();
  bridge.detach();
  device.resolve(info);
  await pending;
  assert.equal(calls, 0);
});

test("non-finite generations cannot replace an observer and handler throws are contained", async t => {
  const bridge = new DeviceLostBridge();
  const device = fakeDevice(t);
  let calls = 0;
  const pending = bridge.attach(device, 1, () => { calls++; throw new Error("handler failed"); });
  for (const gen of [NaN, Infinity, -Infinity]) {
    assert.equal(bridge.attach(device, gen, assert.fail), undefined);
  }
  device.resolve(info);
  await assert.doesNotReject(pending);
  assert.equal(calls, 1);
});

test("a rejected loss promise is handled and the next device can report loss", async t => {
  const bridge = new DeviceLostBridge();
  const device = fakeDevice(t);
  const pending = bridge.attach(device, 4, assert.fail);
  device.reject(new Error("unavailable"));
  await pending;
  const next = fakeDevice(t);
  const events = [];
  const current = bridge.attach(next, 5, event => events.push(event));
  next.resolve(info);
  await current;
  assert.deepEqual(events, [{ gen: 5, ...info }]);
});

test("the queue invariant rejects any completion request", () => {
  assert.throws(() => assertNoSubmittedWorkDone(1), /requests: 1/);
});
