// Screenshots of the editor for the README, taken against the mock host like ui/editor/e2e.mjs.
//   node assets/readme/shoot.mjs
// Writes editor-slate.png (the default theme, 2×) and themes.png (all six themes at 1×, 3 × 2 grid).
// The committed files are quantized to 256 colours afterwards (Pillow, median cut, no dither):
//   python3 -c "from PIL import Image as I; [I.open(f).convert('RGB').quantize(256, I.Quantize.MEDIANCUT, dither=I.Dither.NONE).save(f, optimize=True) for f in ['editor-slate.png', 'themes.png']]"
import { createServer } from 'node:http';
import { readFile, writeFile } from 'node:fs/promises';
import { dirname, join, extname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const { chromium } = require('playwright');
const out = dirname(fileURLToPath(import.meta.url));
const editor = join(out, '../../ui/editor');
const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css' };

const server = createServer(async (req, res) => {
  try {
    const path = decodeURIComponent(new URL(req.url, 'http://x').pathname);
    const body = await readFile(join(editor, path));
    res.writeHead(200, { 'content-type': types[extname(path)] || 'application/octet-stream' });
    res.end(body);
  } catch { res.writeHead(404); res.end(); }
}).listen(0);
const base = `http://127.0.0.1:${server.address().port}`;

async function shot(browser, theme, scale) {
  const page = await browser.newPage({ viewport: { width: 1100, height: 700 }, deviceScaleFactor: scale });
  await page.addInitScript((t) => { window.SCHACHTEL_MOCK_THEME = t; }, theme);
  await page.goto(`${base}/dev.html`);
  await page.waitForFunction(() => document.querySelectorAll('.sg-knob .val').length > 0);
  await page.evaluate(() => document.fonts.ready);
  await page.waitForTimeout(400);
  const png = await page.screenshot();
  await page.close();
  return png;
}

const browser = await chromium.launch();
try {
  await writeFile(join(out, 'editor-slate.png'), await shot(browser, 'slate', 2));
  const themes = ['bone', 'obsidian', 'dark', 'vellum', 'slate', 'canopy'];
  const shots = [];
  for (const t of themes) shots.push((await shot(browser, t, 1)).toString('base64'));
  // Compose the 3 × 2 grid in the page itself: a 1 px Bone rule between the cells.
  const page = await browser.newPage({ viewport: { width: 3302, height: 1401 }, deviceScaleFactor: 1 });
  await page.setContent(`<body style="margin:0;background:#1c1b19;display:grid;grid-template-columns:1100px 1100px 1100px;gap:1px;width:3302px">${
    shots.map((s) => `<img src="data:image/png;base64,${s}" width="1100" height="700" style="display:block">`).join('')}</body>`);
  await page.waitForTimeout(200);
  await writeFile(join(out, 'themes.png'), await page.screenshot());
  await page.close();
} finally {
  await browser.close();
  server.close();
}
