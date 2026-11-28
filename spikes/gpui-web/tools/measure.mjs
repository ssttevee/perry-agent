// Drive the web build in a real, visible Chrome and measure it.
// Usage: node tools/measure.mjs [url] [out-dir]
// Needs `npm install` in tools/ and a running `serve.py`. Chrome opens a window.
import fs from "node:fs";
import puppeteer from "puppeteer-core";

const url = process.argv[2] ?? "http://127.0.0.1:8080/index.html";
const outDir = process.argv[3] ?? "out";
const chrome =
  process.env.CHROME_BIN ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
fs.mkdirSync(outDir, { recursive: true });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = {};

const browser = await puppeteer.launch({
  executablePath: chrome,
  headless: false,
  defaultViewport: null,
  args: [
    "--window-size=1280,900",
    "--window-position=0,0",
    "--enable-unsafe-webgpu",
    "--disable-background-timer-throttling",
    "--disable-renderer-backgrounding",
    ...(process.env.CHROME_ARGS ? process.env.CHROME_ARGS.split(" ") : []),
  ],
});
const page = (await browser.pages())[0] ?? (await browser.newPage());
const logs = [];
page.on("console", (m) => logs.push(`${m.type()}: ${m.text().slice(0, 300)}`));
page.on("pageerror", (e) => logs.push(`pageerror: ${e.message}`));
await browser
  .defaultBrowserContext()
  .overridePermissions(new URL(url).origin, ["clipboard-read", "clipboard-write", "clipboard-sanitized-write"]);

// Frame sampler. It runs in the page. Call `window.__sample(ms)`.
await page.evaluateOnNewDocument(() => {
  window.__sample = (ms) =>
    new Promise((resolve) => {
      const ts = [];
      const t0 = performance.now();
      const tick = (t) => {
        ts.push(t);
        if (t - t0 < ms) requestAnimationFrame(tick);
        else {
          const d = [];
          for (let i = 1; i < ts.length; i++) d.push(ts[i] - ts[i - 1]);
          d.sort((a, b) => a - b);
          const q = (p) => d[Math.min(d.length - 1, Math.floor(d.length * p))];
          resolve({
            frames: d.length,
            median: +q(0.5).toFixed(2),
            p95: +q(0.95).toFixed(2),
            p99: +q(0.99).toFixed(2),
            max: +d[d.length - 1].toFixed(1),
            over20ms: d.filter((x) => x > 20).length,
            over34ms: d.filter((x) => x > 34).length,
            over50ms: d.filter((x) => x > 50).length,
          });
        }
      };
      requestAnimationFrame(tick);
    });
});

const t0 = Date.now();
await page.goto(url, { waitUntil: "load" });
await page.waitForFunction(
  () => {
    const c = document.querySelector("canvas");
    return c && c.width > 300;
  },
  { timeout: 60000 },
);
results.timeToCanvasConfiguredMs = Date.now() - t0;
await sleep(2000);
results.env = {
  userAgent: await page.evaluate(() => navigator.userAgent),
  version: await browser.version(),
  webgpu: await page.evaluate(() => !!navigator.gpu),
  gpuLogs: logs.filter((l) => /Browser graphics initialized/.test(l)).map((l) => l.slice(0, 160)),
};
const wheel = async (n, dy) => {
  await page.mouse.move(700, 300);
  for (let i = 0; i < n; i++) {
    await page.mouse.wheel({ deltaY: dy });
    await sleep(8);
  }
};
const sampleWhile = async (label, ms, action) => {
  const p = page.evaluate((m) => window.__sample(m), ms);
  if (action) await action();
  results[label] = await p;
};

await sampleWhile("idle_stream_on_5s", 5000);
await sampleWhile("scroll_stream_on_6s", 6000, async () => {
  for (let k = 0; k < 6; k++) {
    await wheel(40, k % 2 ? 60 : -60);
  }
});
// Stream off: click the toggle in the header.
const vp = await page.evaluate(() => ({ w: innerWidth, h: innerHeight, dpr: devicePixelRatio }));
results.viewport = vp;
await page.mouse.click(vp.w - 60, 23);
await sleep(500);
await sampleWhile("idle_stream_off_3s", 3000);
await sampleWhile("scroll_stream_off_6s", 6000, async () => {
  for (let k = 0; k < 6; k++) {
    await wheel(40, k % 2 ? 60 : -60);
  }
});
await page.screenshot({ path: `${outDir}/scrolled.png` });

// Typing. The hidden textarea mirrors the input text.
await page.mouse.click(700, vp.h - 60);
await sleep(300);
await page.keyboard.type("Hello from Chrome, typing test 123", { delay: 15 });
await sleep(300);
results.typing = await page.evaluate(() => {
  const t = document.querySelector("textarea");
  return { mirrorValue: t ? t.value : null, hasTextarea: !!t };
});
await page.keyboard.down("Shift");
await page.keyboard.press("Enter");
await page.keyboard.up("Shift");
await page.keyboard.type("second line");
await sleep(300);
await page.screenshot({ path: `${outDir}/typed.png` });
results.typingMultiline = await page.evaluate(() => document.querySelector("textarea")?.value);

// Paste. Write to the clipboard, then press Cmd+V.
results.clipboardWrite = await page
  .evaluate(() => navigator.clipboard.writeText("PASTED line one\nPASTED line two").then(() => "ok"))
  .catch((e) => String(e));
await page.keyboard.down("Meta");
await page.keyboard.press("KeyV", { commands: ["Paste"] });
await page.keyboard.up("Meta");
await sleep(400);
results.paste = await page.evaluate(() => document.querySelector("textarea")?.value);

// Select all and copy.
await page.keyboard.down("Meta");
await page.keyboard.press("KeyA");
await page.keyboard.press("KeyC", { commands: ["Copy"] });
await page.keyboard.up("Meta");
await sleep(300);
results.copyAll = await page.evaluate(() => navigator.clipboard.readText()).catch((e) => String(e));
await page.screenshot({ path: `${outDir}/selected.png` });

// Submit with Enter. A new message must appear at the end.
await page.keyboard.press("Enter");
await sleep(800);
await page.screenshot({ path: `${outDir}/submitted.png` });
results.afterSubmit = await page.evaluate(() => document.querySelector("textarea")?.value);

// IME composition through CDP. This tests the event path, not a real IME.
const client = await page.createCDPSession();
await page.mouse.click(700, vp.h - 60);
await sleep(200);
await client.send("Input.imeSetComposition", {
  text: "にほん",
  selectionStart: 3,
  selectionEnd: 3,
});
await sleep(300);
await page.screenshot({ path: `${outDir}/ime-composing.png` });
results.imeComposing = await page.evaluate(() => document.querySelector("textarea")?.value);
await client.send("Input.insertText", { text: "日本" });
await sleep(300);
results.imeCommitted = await page.evaluate(() => document.querySelector("textarea")?.value);
await page.screenshot({ path: `${outDir}/ime-committed.png` });

// Resize.
const { windowId } = await client.send("Browser.getWindowForTarget");
await client.send("Browser.setWindowBounds", { windowId, bounds: { width: 800, height: 600 } });
await sleep(900);
results.resize = await page.evaluate(() => {
  const c = document.querySelector("canvas");
  return { cssW: c.clientWidth, cssH: c.clientHeight, pxW: c.width, pxH: c.height, dpr: devicePixelRatio };
});
await page.screenshot({ path: `${outDir}/resized.png` });

// Accessibility tree: what does the page expose?
const ax = await page.accessibility.snapshot({ interestingOnly: false });
const count = (n) => 1 + (n.children ?? []).reduce((a, c) => a + count(c), 0);
results.accessibility = {
  nodes: ax ? count(ax) : 0,
  roles: ax ? [...new Set(JSON.stringify(ax).match(/"role":"[^"]+"/g))].slice(0, 12) : [],
};
results.errors = logs.filter((l) => /error|panic/i.test(l)).slice(0, 10);
results.performanceMemory = await page.evaluate(() =>
  performance.memory ? Math.round(performance.memory.usedJSHeapSize / 1e6) : null,
);
fs.writeFileSync(`${outDir}/results.json`, JSON.stringify(results, null, 2));
console.log(JSON.stringify(results, null, 2));
await browser.close();
