import { createHash } from "node:crypto";
import { readFile, realpath } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, join, resolve, sep } from "node:path";
import { brotliDecompressSync } from "node:zlib";

export const defaultDist = resolve(import.meta.dirname, "../../../.tmp/web-bundle-dist");
export const sha256 = bytes => createHash("sha256").update(bytes).digest("hex");

const types = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".json": "application/json",
  ".ktx2": "image/ktx2",
  ".str2": "application/octet-stream",
  ".ttf": "font/ttf",
  ".woff2": "font/woff2",
};

export async function serveBundle(dir = defaultDist) {
  const root = await realpath(dir);
  const receipts = new Map();
  async function read(name) {
    const file = await realpath(join(root, name));
    if (!file.startsWith(root + sep)) throw new Error("Outside bundle");
    return readFile(file);
  }
  const server = createServer(async (req, res) => {
    res.setHeader("Cache-Control", "no-store");
    try {
      const path = new URL(req.url, "http://127.0.0.1").pathname;
      const name = path === "/" ? "index.html" : path.slice(1);
      const type = types[extname(name)];
      if (!type || !/^[\w./-]+$/.test(name) || !["GET", "HEAD"].includes(req.method)) {
        res.writeHead(404).end();
        return;
      }
      const raw = await read(name);
      let body = raw;
      const offersBr = req.headers["accept-encoding"]?.split(",").some(value => {
        const [token, quality] = value.trim().split(/\s*;\s*q=/);
        return token === "br" && (quality === undefined || Number(quality) > 0);
      });
      if (offersBr) {
        const br = await read(name + ".br").catch(error => {
          if (error.code !== "ENOENT") throw error;
        });
        if (br) {
          if (!brotliDecompressSync(br).equals(raw)) throw new Error("Stale Brotli sidecar");
          body = br;
          res.setHeader("Content-Encoding", "br");
        }
      }
      // Product identity always covers decoded bytes, including the index itself.
      const digest = sha256(raw);
      if (name === "manifest.json") res.setHeader("X-Strata-Product", "manifest@" + digest);
      const id = String(receipts.size + 1);
      const request = [req.method + " " + req.url + " HTTP/" + req.httpVersion];
      for (let i = 0; i < req.rawHeaders.length; i += 2) {
        request.push(req.rawHeaders[i] + ": " + req.rawHeaders[i + 1]);
      }
      receipts.set(id, {
        path, sha256: digest, wireBytes: body.length,
        requestBytes: Buffer.byteLength(request.join("\r\n") + "\r\n\r\n", "latin1"),
      });
      res.writeHead(200, {
        "Content-Type": type, "Content-Length": body.length,
        "X-Strata-Request": id, Vary: "Accept-Encoding",
      }).end(body);
    } catch (error) {
      res.writeHead(error.code === "ENOENT" ? 404 : 500).end();
    }
  });
  await new Promise((resolve, reject) => server.once("error", reject).listen(0, "127.0.0.1", resolve));
  return {
    url: "http://127.0.0.1:" + server.address().port + "/", receipts,
    close: () => new Promise(resolve => server.close(resolve)),
  };
}

if (import.meta.main) console.log((await serveBundle(process.argv[2])).url);
