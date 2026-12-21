import assert from "node:assert/strict";
import test from "node:test";
import { createAssetCache, openSaveStore } from "../storage_shim.js";

const abc = Uint8Array.of(97, 98, 99);
const sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

function fakeDirectory() {
  const files = new Map();
  return {
    files,
    async getFileHandle(key, options) {
      if (!options?.create && !files.has(key)) throw new DOMException("Missing", "NotFoundError");
      return {
        getFile: async () => files.get(key),
        async createWritable() {
          let pending;
          return {
            async write(bytes) { pending = new Blob([bytes]); },
            async close() { files.set(key, pending); },
          };
        },
      };
    },
  };
}

test("Web Crypto verifies the complete blob before OPFS admission and on read", async () => {
  const dir = fakeDirectory();
  const cache = createAssetCache({ getDirectory: () => dir });
  await cache.put(Uint8Array.from(Buffer.from(sha, "hex")), new Blob(["abc"]));
  assert.equal(await dir.files.get(sha).text(), "abc");
  assert.deepEqual(await cache.get(sha), abc);
  dir.files.set(sha, new Blob(["abd"]));
  await assert.rejects(cache.get(sha), /SHA-256 mismatch/);
});

test("a last-byte mismatch or truncated ID cannot reach any storage", async () => {
  let accesses = 0;
  const cache = createAssetCache({
    getDirectory() { accesses++; throw new Error("unavailable"); },
    digest: () => Buffer.from(sha, "hex"),
  });
  const wrong = sha.slice(0, -2) + "00";
  await assert.rejects(cache.put(wrong, abc), /SHA-256 mismatch/);
  await assert.rejects(cache.put(sha.slice(0, 32), abc), /full SHA-256/);
  assert.equal(accesses, 0);
  assert.equal(await cache.get(wrong), undefined);
  await assert.rejects(cache.get(wrong, () => abc), /SHA-256 mismatch/);
  assert.equal(await cache.get(wrong), undefined);
});

test("unavailable OPFS keeps a private snapshot even if the caller reuses its buffer", async () => {
  const cache = createAssetCache({ getDirectory: () => { throw new Error("unavailable"); } });
  const input = abc.slice();
  const pending = cache.put(sha, input);
  input.fill(0);
  await pending;
  (await cache.get(sha)).fill(0);
  assert.deepEqual(await cache.get(sha), abc);
});

test("quota failure at close aborts the stream and falls back to memory", async () => {
  let aborted = false;
  const stream = {
    async write() {},
    async close() { throw new DOMException("Full", "QuotaExceededError"); },
    async abort() { aborted = true; },
  };
  const cache = createAssetCache({
    getDirectory: () => ({ getFileHandle: () => ({ createWritable: () => stream }) }),
  });
  await cache.put(sha, abc);
  assert.equal(aborted, true);
  assert.deepEqual(await cache.get(sha), abc);
});

test("an evicted file refills into memory only after re-verification", async () => {
  const dir = fakeDirectory();
  const cache = createAssetCache({ getDirectory: () => dir });
  assert.deepEqual(await cache.get(sha, () => abc), abc);
  assert.equal(dir.files.delete(sha), true);
  await assert.rejects(cache.get(sha, () => new Blob(["bad"])), /SHA-256 mismatch/);
  assert.equal(await cache.get(sha), undefined);
  assert.deepEqual(await cache.get(sha, () => abc), abc);
  assert.equal(dir.files.size, 0);
  assert.deepEqual(await cache.get(sha), abc);
});

function fakeIDB() {
  const records = new Map();
  const transactions = [];
  const db = {
    createObjectStore(name) { this.store = name; },
    transaction(name, mode) {
      assert.equal(name, this.store);
      let pending;
      const tx = {
        mode,
        objectStore(storeName) {
          assert.equal(storeName, name);
          return {
            put(bytes, key) {
              pending = [key, structuredClone(bytes)];
              return { result: key };
            },
            get(key) { return { result: structuredClone(records.get(key)) }; },
          };
        },
        complete() {
          if (pending) records.set(...pending);
          tx.oncomplete();
        },
      };
      transactions.push(tx);
      return tx;
    },
    close() { this.closed = true; },
  };
  return {
    transactions, db,
    open() {
      const request = { result: db };
      queueMicrotask(() => {
        request.onupgradeneeded();
        request.onsuccess();
      });
      return request;
    },
  };
}

test("one transaction per save, with completion and rollback decided by IndexedDB", async () => {
  const idb = fakeIDB();
  const store = await openSaveStore("test", idb);
  const tx = idb.transactions;
  const first = store.commit("a", abc);
  const second = store.commit("b", Uint8Array.of(4));
  assert.deepEqual(tx.map(t => t.mode), ["readwrite", "readwrite"]);
  tx[0].complete();
  tx[1].complete();
  await Promise.all([first, second]);

  const update = store.commit("a", Uint8Array.of(5));
  tx[2].error = new Error("commit failed");
  tx[2].onabort();
  await assert.rejects(update, /commit failed/);
  const a = store.load("a");
  const b = store.load("b");
  assert.deepEqual(tx.slice(2).map(t => t.mode), ["readwrite", "readonly", "readonly"]);
  tx[3].complete();
  tx[4].complete();
  assert.deepEqual(await a, abc);
  assert.deepEqual(await b, Uint8Array.of(4));
  store.close();
  assert.equal(idb.db.closed, true);
});
