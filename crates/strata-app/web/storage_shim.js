function productKey(id) {
  if (id instanceof Uint8Array && id.length === 32) {
    return Array.from(id, byte => byte.toString(16).padStart(2, "0")).join("");
  }
  if (typeof id === "string" && /^[0-9a-f]{64}$/i.test(id)) return id.toLowerCase();
  throw new TypeError("Expected a full SHA-256 product ID");
}

export function createAssetCache({
  digest = bytes => crypto.subtle.digest("SHA-256", bytes),
  getDirectory = () => navigator.storage.getDirectory(),
} = {}) {
  const memory = new Map();
  const persisted = new Set();

  async function verify(key, bytes) {
    const hash = new Uint8Array(await digest(bytes));
    if (productKey(hash) !== key) throw new Error("SHA-256 mismatch");
  }

  async function admit(key, source, memoryOnly) {
    let bytes;
    if (source instanceof Blob) bytes = new Uint8Array(await source.arrayBuffer());
    else if (source instanceof ArrayBuffer) bytes = new Uint8Array(source.slice(0));
    else if (source instanceof Uint8Array) bytes = new Uint8Array(source);
    else throw new TypeError("Expected binary asset data");
    await verify(key, bytes);
    if (memoryOnly) {
      memory.set(key, bytes);
      return bytes;
    }

    let stream;
    try {
      const directory = await getDirectory();
      const file = await directory.getFileHandle(key, { create: true });
      stream = await file.createWritable();
      await stream.write(bytes);
      await stream.close();
      persisted.add(key);
      memory.delete(key);
    } catch {
      memory.set(key, bytes);
      await stream?.abort().catch(() => {});
    }
    return bytes;
  }

  async function put(id, source) {
    await admit(productKey(id), source, false);
  }

  async function get(id, refill) {
    const key = productKey(id);
    if (memory.has(key)) return memory.get(key).slice();
    let bytes;
    try {
      const directory = await getDirectory();
      const handle = await directory.getFileHandle(key);
      const file = await handle.getFile();
      bytes = new Uint8Array(await file.arrayBuffer());
    } catch (error) {
      if (!refill) return undefined;
      const memoryOnly = persisted.has(key) || error.name !== "NotFoundError";
      bytes = await admit(key, await refill(), memoryOnly);
      return bytes.slice();
    }
    await verify(key, bytes);
    persisted.add(key);
    return bytes;
  }

  return { put, get };
}

export function openSaveStore(name, idb = globalThis.indexedDB) {
  return new Promise((resolve, reject) => {
    const request = idb.open(name, 1);
    request.onupgradeneeded = () => request.result.createObjectStore("saves");
    request.onerror = () => reject(request.error);
    request.onsuccess = () => {
      const db = request.result;
      db.onversionchange = () => db.close();

      function transact(mode, operation) {
        return new Promise((resolve, reject) => {
          const tx = db.transaction("saves", mode);
          const result = operation(tx.objectStore("saves"));
          tx.oncomplete = () => resolve(result.result);
          tx.onabort = () => reject(tx.error ?? new Error("Save transaction aborted"));
        });
      }

      resolve({
        commit: (key, bytes) => transact("readwrite", store => store.put(bytes, key)),
        load: key => transact("readonly", store => store.get(key)),
        close: () => db.close(),
      });
    };
  });
}
