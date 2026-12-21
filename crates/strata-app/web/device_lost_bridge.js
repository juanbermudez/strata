export function assertNoSubmittedWorkDone(callCount) {
  if (callCount !== 0) {
    throw new Error(`Unexpected GPU queue completion requests: ${callCount}`);
  }
}

function observe(lost, slot) {
  return lost.then(({ reason, message }) => {
    const notify = slot.onLost;
    slot.onLost = null;
    return notify?.({ gen: slot.gen, reason, message });
  }).catch(() => { slot.onLost = null; });
}

export class DeviceLostBridge {
  #generation = -1;
  #active = null;

  attach(device, gen, onLost) {
    if ((typeof gen !== "bigint" && !Number.isFinite(gen)) || gen <= this.#generation) return;
    this.detach();
    const slot = { gen, onLost };
    this.#generation = gen;
    this.#active = slot;
    slot.observer = observe(device.lost, slot);
    return slot.observer;
  }

  detach() {
    if (!this.#active) return;
    this.#active.onLost = null;
    this.#active.observer = null;
    this.#active = null;
  }
}
