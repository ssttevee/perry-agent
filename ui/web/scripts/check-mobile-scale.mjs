#!/usr/bin/env node
// Check that taps and clicks hit the right place at phone width for several device pixel ratios.
// It needs Node 22 (built-in WebSocket and fetch) and a Chrome with remote debugging:
//
//   open -na "Google Chrome" --args --remote-debugging-port=9333 --user-data-dir=/tmp/perry-chrome
//   node ui/web/scripts/check-mobile-scale.mjs https://perry.localhost:9443
//
// Environment: CDP (default http://127.0.0.1:9333), DPRS (default "1,2,3"),
// BUTTON (default "30,26": the sidebar button, in CSS px), SHOTS (a directory for screenshots).
// The script opens its own tab and closes it at the end. Exit code 1 means a check failed.
import { writeFileSync, mkdirSync } from 'node:fs';

const url = process.argv[2] ?? 'https://perry.localhost:9443';
const cdpBase = process.env.CDP ?? 'http://127.0.0.1:9333';
const dprs = (process.env.DPRS ?? '1,2,3').split(',').map(Number);
const [bx, by] = (process.env.BUTTON ?? '30,26').split(',').map(Number);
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
const evaluate = async (expression) =>
  (await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true })).result.value;

// A screenshot as base64 PNG.
const shot = async () => (await send('Page.captureScreenshot', { format: 'png' })).data;

// Share of changed pixels between two PNGs in the left part of the screen (where the drawer is).
// The decode runs in the page, so the script needs no image library.
const diffRatio = (a, b) =>
  evaluate(`(async () => {
    const load = async (b64) => {
      const bmp = await createImageBitmap(await (await fetch('data:image/png;base64,' + b64)).blob());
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
      await sleep(6000); // The wasm needs time to start and to draw.
      const before = await shot();
      await tap(kind, bx, by);
      await sleep(1200);
      const after = await shot();
      const ratio = await diffRatio(before, after);
      // An open drawer changes a large part of the left side. A miss changes almost nothing.
      const ok = ratio > 0.1;
      if (shots) {
        mkdirSync(shots, { recursive: true });
        writeFileSync(`${shots}/dpr${dpr}-${kind}-before.png`, Buffer.from(before, 'base64'));
        writeFileSync(`${shots}/dpr${dpr}-${kind}-after.png`, Buffer.from(after, 'base64'));
      }
      console.log(`${ok ? 'PASS' : 'FAIL'} dpr=${dpr} ${kind} tap at ${bx},${by}: changed ${(ratio * 100).toFixed(1)}%`);
      if (!ok) failed++;
    }
  }
} finally {
  ws.close();
  await fetch(`${cdpBase}/json/close/${target.id}`).catch(() => {});
}
process.exit(failed ? 1 : 0);
