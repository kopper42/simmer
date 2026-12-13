'use strict';
// A stand-in for an OpenAI-style picture service ("Create a picture with AI",
// docs/IMAGES.md, "Pictures made by AI"), for the real-server browser tests. examples/ui_server.rs started
// with `--image-gen <model>` points the server's real image client at its own relay
// (`POST /__imagestub/v1/images/generations`); this module answers those requests from the test
// process by polling `/__test/imagegen/next` and replying through `/__test/imagegen/reply` (the
// docker host's firewall does not let the server's container call a server started here).
//
// Answers: a freshly drawn PNG (different for every request) as `data[0].b64_json`. Controls:
// - `svc.hold()`: requests wait until the returned `release()` is called;
// - `svc.mode = 'ok' | 'error' | 'not_a_picture'`: `error` answers 500 with an error body,
//   `not_a_picture` answers 200 with base64 that is not a picture;
// - `svc.requests`: every request body the image client sent (model, prompt, n, size,
//   response_format), in order; `svc.answered`: how many were answered;
// - `svc.waitFor(n)`: resolves when `n` requests have arrived.

const zlib = require('node:zlib');

const CRC = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; t[n] = c >>> 0; }
  return t;
})();
function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) c = CRC[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function chunk(type, data) {
  const len = Buffer.alloc(4); len.writeUInt32BE(data.length);
  const td = Buffer.concat([Buffer.from(type, 'ascii'), data]);
  const crc = Buffer.alloc(4); crc.writeUInt32BE(crc32(td));
  return Buffer.concat([len, td, crc]);
}

/** A `w`×`h` RGB PNG of soft rings (a "dish"), varied by `seed`. */
function drawPng(w, h, seed) {
  const raw = Buffer.alloc((w * 3 + 1) * h);
  const cx = w / 2, cy = h / 2, r0 = Math.min(w, h) * 0.42;
  const hue = (seed * 67) % 360;
  for (let y = 0; y < h; y++) {
    const row = y * (w * 3 + 1);
    raw[row] = 0;
    for (let x = 0; x < w; x++) {
      const d = Math.hypot(x - cx, y - cy);
      let r, g, b;
      if (d < r0 * 0.75) { // food: warm colours with rings
        const k = 0.5 + 0.5 * Math.sin(d / 9 + seed);
        r = 150 + 90 * k; g = 70 + 60 * Math.sin((hue + x) / 40) * k + 40; b = 40 + 30 * k;
      } else if (d < r0) { r = g = b = 238 - (d - r0 * 0.75) / 2; } // plate
      else { r = 120 + (x * 7 + seed * 13) % 30; g = 90 + (y * 3) % 20; b = 70; } // table
      const i = row + 1 + x * 3;
      raw[i] = r; raw[i + 1] = g; raw[i + 2] = b;
    }
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4); ihdr[8] = 8; ihdr[9] = 2; ihdr[10] = 0; ihdr[11] = 0; ihdr[12] = 0;
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk('IHDR', ihdr), chunk('IDAT', zlib.deflateSync(raw)), chunk('IEND', Buffer.alloc(0))]);
}

/**
 * Start answering the picture requests of `server` (from real-server.cjs's startServer, started
 * with `--image-gen`). Returns the controls described at the top. `stop()` ends the polling.
 * @param {{ url: string }} server
 * @param {{ width?: number, height?: number }} [opts]
 */
function startImageService(server, { width = 768, height = 512 } = {}) {
  const svc = {
    mode: 'ok', requests: [], answered: 0, replies: [], stopped: false,
    gate: null,
    hold() {
      let release;
      svc.gate = new Promise((r) => { release = r; });
      return () => { svc.gate = null; release(); };
    },
    async waitFor(n, timeoutMs = 30000) {
      const t0 = Date.now();
      while (svc.requests.length < n) {
        if (Date.now() - t0 > timeoutMs) throw new Error(`picture service: ${svc.requests.length} requests, expected ${n}`);
        await new Promise((r) => setTimeout(r, 50));
      }
    },
    /** Ids of requests whose caller is still waiting on the server side. */
    async open() { return (await (await fetch(server.url + '/__test/imagegen/open')).json()).ids; },
    stop() { svc.stopped = true; },
  };
  async function answer(call) {
    while (svc.gate) await svc.gate;
    const n = svc.requests.length;
    let reply;
    if (svc.mode === 'error') reply = { status: 500, json: { error: { message: 'CUDA out of memory (stand-in failure)' } } };
    else if (svc.mode === 'not_a_picture') reply = { status: 200, json: { created: 1, data: [{ b64_json: Buffer.from('<html>not a picture</html>').toString('base64') }] } };
    else reply = { status: 200, json: { created: Math.floor(Date.now() / 1000), data: [{ b64_json: drawPng(width, height, n + 3).toString('base64') }] } };
    const r = await fetch(server.url + '/__test/imagegen/reply', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ id: call.id, ...reply }) });
    svc.replies.push({ id: call.id, status: reply.status, delivered: r.ok });
    svc.answered++;
  }
  (async () => {
    let failures = 0;
    while (!svc.stopped) {
      let r;
      try { r = await fetch(server.url + '/__test/imagegen/next?wait_ms=500'); failures = 0; } catch {
        // the server is gone (the test ended, also by failing): stop, so nothing keeps the test process alive
        if (svc.stopped || ++failures > 10) break;
        await new Promise((ok) => setTimeout(ok, 100));
        continue;
      }
      if (r.status !== 200) continue;
      const call = await r.json();
      svc.requests.push(call.body);
      answer(call).catch(() => {});
    }
  })();
  return svc;
}

module.exports = { startImageService, drawPng };
