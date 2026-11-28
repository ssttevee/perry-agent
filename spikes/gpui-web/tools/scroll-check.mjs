// Scroll up a long way and save a screenshot. It checks that the wheel moves the list.
import puppeteer from "puppeteer-core";
const chrome = process.env.CHROME_BIN ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const browser = await puppeteer.launch({ executablePath: chrome, headless: false, defaultViewport: null, args: ["--window-size=1280,900", "--enable-unsafe-webgpu"] });
const page = (await browser.pages())[0];
await page.goto(process.argv[2] ?? "http://127.0.0.1:8080/index.html");
await page.waitForFunction(() => document.querySelector("canvas")?.width > 300);
await new Promise((r) => setTimeout(r, 2000));
await page.mouse.move(700, 300);
for (let i = 0; i < 200; i++) {
  await page.mouse.wheel({ deltaY: -400 });
  await new Promise((r) => setTimeout(r, 8));
}
await new Promise((r) => setTimeout(r, 500));
await page.screenshot({ path: "out/scroll-check.png" });
await browser.close();
