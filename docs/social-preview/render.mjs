import { createRequire } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';
const require = createRequire(import.meta.url);
let chromium;
try { ({ chromium } = require('playwright')); }
catch { ({ chromium } = require(path.join(require('node:child_process').execSync('npm root -g').toString().trim(), 'playwright'))); }

const dir = path.dirname(fileURLToPath(import.meta.url));
const names = ['dark-hero', 'light', 'dark-centered'];
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 640 }, deviceScaleFactor: 1 });
for (const name of names) {
  await page.goto(pathToFileURL(path.join(dir, `${name}.svg`)).href);
  await page.evaluate(async () => {
    await document.fonts.ready;
    await Promise.all([...document.querySelectorAll('image')].map(async (el) => {
      const src = el.href.baseVal;
      const img = new Image(); img.src = src; await img.decode();
    }));
  });
  await page.waitForTimeout(200);
  await page.screenshot({ path: path.join(dir, `${name}.png`) });
  console.log('rendered', name);
}
await browser.close();
