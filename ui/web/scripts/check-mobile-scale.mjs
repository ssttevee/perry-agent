#!/usr/bin/env node
// Check that taps and clicks hit the right place at phone width for several device pixel ratios.
// It needs Node 22 (built-in WebSocket and fetch) and a Chrome with remote debugging:
//
//   open -na "Google Chrome" --args --remote-debugging-port=9333 --user-data-dir=/tmp/perry-chrome
//   node ui/web/scripts/check-mobile-scale.mjs https://perry.localhost:9443
//
// Environment: CDP (default http://127.0.0.1:9333), DPRS (default "1,2,3"),
// BUTTON (a fixed button position "x,y" in CSS px; the default is to find the visible button in
// the screenshot), SHOTS (a directory for screenshots).
// The script opens its own tab and closes it at the end. Exit code 1 means a check failed.
import { writeFileSync, mkdirSync } from 'node:fs';

const url = process.argv[2] ?? 'https://perry.localhost:9443';
const cdpBase = process.env.CDP ?? 'http://127.0.0.1:9333';
const dprs = (process.env.DPRS ?? '1,2,3').split(',').map(Number);
const fixedButton = process.env.BUTTON?.split(',').map(Number);
const shots = process.env.SHOTS;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const target = await (await fetch(`${cdpBase}/json/new?about:blank`, { method: 'PUT' })).json();
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
let nextId = 1;
const pending = new Map();
ws.onmessage = (ev) => {
  const msg = JSON.parse(ev.data);
  if (msg.id && pending.has(msg.id)) {
    const { res, rej } = pending.get(msg.id);
    pending.delete(msg.id);
    msg.error ? rej(new Error(JSON.stringify(msg.error))) : res(msg.result);
  }
};
const send = (method, params = {}) =>
  new Promise((res, rej) => {
    const id = nextId++;
    pending.set(id, { res, rej });
    ws.send(JSON.stringify({ id, method, params }));
  });
const evaluate = async (expression) => {
  const r = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
  if (r.exceptionDetails) {
    throw new Error(`page script failed: ${r.exceptionDetails.exception?.description ?? r.exceptionDetails.text}`);
  }
  return r.result.value;
};

// A screenshot as base64 PNG.
// The clip with scale 1 gives one image pixel for each CSS pixel at every ratio.
const shot = async () =>
  (await send('Page.captureScreenshot', {
    format: 'png',
    clip: { x: 0, y: 0, width: 390, height: 844, scale: 1 },
  })).data;

// The centre of the sidebar button as the user sees it: the pixels in the top left corner that
// differ from the background. A wrong scale in the app moves this point away from where a tap
// must go, so a fixed point cannot find the bug.
const findButton = (b64) =>
  evaluate(`(async () => {
    const bmp = await createImageBitmap(new Blob([Uint8Array.from(atob('${b64}'), (ch) => ch.charCodeAt(0))], { type: 'image/png' }));
    const c = new OffscreenCanvas(bmp.width, bmp.height);
    const g = c.getContext('2d');
    g.drawImage(bmp, 0, 0);
    const w = Math.min(44, bmp.width), h = Math.min(50, bmp.height);
    const d = g.getImageData(0, 0, w, h).data;
    let sx = 0, sy = 0, n = 0;
    for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) {
      const i = (y * w + x) * 4;
      if (Math.abs(d[i] - d[0]) + Math.abs(d[i + 1] - d[1]) + Math.abs(d[i + 2] - d[2]) > 80) { sx += x; sy += y; n++; }
    }
    return n ? [sx / n, sy / n] : null;
  })()`);

// Share of changed pixels between two PNGs in the left part of the screen (where the drawer is).
// The decode runs in the page (without fetch, which the page policy can block), so the script
// needs no image library.
const diffRatio = (a, b) =>
  evaluate(`(async () => {
    const load = async (b64) => {
      const bmp = await createImageBitmap(new Blob([Uint8Array.from(atob(b64), (ch) => ch.charCodeAt(0))], { type: 'image/png' }));
      const c = new OffscreenCanvas(bmp.width, bmp.height);
      const g = c.getContext('2d');
      g.drawImage(bmp, 0, 0);
      return g.getImageData(0, 0, Math.floor(bmp.width * 0.6), bmp.height).data;
    };
    const [x, y] = await Promise.all([load(${JSON.stringify(a)}), load(${JSON.stringify(b)})]);
    let n = 0;
    for (let i = 0; i < x.length; i += 4) {
      if (Math.abs(x[i] - y[i]) + Math.abs(x[i + 1] - y[i + 1]) + Math.abs(x[i + 2] - y[i + 2]) > 30) n++;
    }
    return n / (x.length / 4);
  })()`);

async function tap(kind, x, y) {
  if (kind === 'touch') {
    await send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] });
    await sleep(60);
    await send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
  } else {
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y });
    await send('Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', clickCount: 1 });
    await sleep(60);
    await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', clickCount: 1 });
  }
}

// Wait until two screenshots in a row are the same: the app has loaded and nothing moves.
async function stableShot(timeoutMs = 30000) {
  const end = Date.now() + timeoutMs;
  let last = await shot();
  while (Date.now() < end) {
    await sleep(700);
    const next = await shot();
    if ((await diffRatio(last, next)) === 0) return next;
    last = next;
  }
  throw new Error('the page did not become stable (is the app loaded and signed in?)');
}

let failed = 0;
try {
  await send('Page.enable');
  for (const dpr of dprs) {
    for (const kind of ['touch', 'mouse']) {
      await send('Emulation.setDeviceMetricsOverride', {
        width: 390, height: 844, deviceScaleFactor: dpr, mobile: true,
      });
      await send('Emulation.setTouchEmulationEnabled', { enabled: kind === 'touch' });
      await send('Page.navigate', { url });
      await sleep(3000); // The wasm needs time to start.
      const before = await stableShot();
      const found = fixedButton ?? (await findButton(before));
      if (!Array.isArray(found)) console.log('button not found, raw:', JSON.stringify(found));
      const [bx, by] = Array.isArray(found) ? found : [30, 26];
      await tap(kind, bx, by);
      await sleep(500);
      const after = await stableShot();
      const ratio = await diffRatio(before, after);
      // An open drawer changes a large part of the left side. A miss changes almost nothing.
      const ok = ratio > 0.03;
      if (shots) {
        mkdirSync(shots, { recursive: true });
        writeFileSync(`${shots}/dpr${dpr}-${kind}-before.png`, Buffer.from(before, 'base64'));
        writeFileSync(`${shots}/dpr${dpr}-${kind}-after.png`, Buffer.from(after, 'base64'));
      }
      console.log(`${ok ? 'PASS' : 'FAIL'} dpr=${dpr} ${kind} tap at ${bx.toFixed(0)},${by.toFixed(0)}: changed ${(ratio * 100).toFixed(1)}%`);
      if (!ok) failed++;
    }
  }
} finally {
  ws.close();
  await fetch(`${cdpBase}/json/close/${target.id}`).catch(() => {});
}
process.exit(failed ? 1 : 0);
