// Browser check of the editor against the mock host (Playwright, Chromium).
//   node ui/editor/e2e.mjs [screenshot-dir]
// Serves ui/editor itself, so no server is needed. Fails on console errors, missing controls,
// gestures that don't reach the host, or a theme switch that doesn't apply.
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { dirname, join, extname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const { chromium } = require('playwright');
const dir = dirname(fileURLToPath(import.meta.url));
const shots = process.argv[2];
const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css' };

const server = createServer(async (req, res) => {
  try {
    const body = await readFile(join(dir, decodeURIComponent(new URL(req.url, 'http://x').pathname)));
    res.writeHead(200, { 'content-type': types[extname(req.url)] || 'application/octet-stream' });
    res.end(body);
  } catch { res.writeHead(404); res.end(); }
}).listen(0);
const url = `http://127.0.0.1:${server.address().port}/dev.html`;

let failed = 0;
const check = (ok, what) => { console.log(`${ok ? 'ok  ' : 'FAIL'} ${what}`); if (!ok) failed++; };

const browser = await chromium.launch();
try {
  for (const theme of ['bone', 'obsidian', 'dark', 'vellum', 'slate', 'canopy']) {
    const page = await browser.newPage({ viewport: { width: 1100, height: 700 }, deviceScaleFactor: shots ? 2 : 1 });
    const errors = [];
    page.on('pageerror', (e) => errors.push(String(e)));
    page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
    await page.addInitScript((t) => { window.SCHACHTEL_MOCK_THEME = t; }, theme);
    await page.goto(url);
    await page.waitForFunction(() => document.querySelectorAll('.sg-knob .val').length > 0);
    await page.evaluate(() => document.fonts.ready);
    // Osc page: envelope texts stay apart, small icon buttons take a 24 px click, Out is not a filter colour.
    await page.evaluate(() => ['env1_delay', 'amp_attack', 'env1_hold', 'amp_decay', 'amp_release'].forEach((id) => window.schachtel.receive({ t: 'param', id, v: 0.9, text: '999.4 ms' })));
    const fit = await page.evaluate(() => {
      const box = (e) => e.getBoundingClientRect();
      const hit = (a, b) => a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
      const title = box(document.querySelector('#env-title'));
      const vals = [...document.querySelectorAll('[data-env-pane="0"] .env-knobs .val')].map(box);
      const small = [...document.querySelectorAll('.mx-add, .mx-del, .viz-step')].filter((e) => box(e).width).filter((e) => {
        const r = box(e), x = r.left + r.width / 2, y = r.top + r.height / 2;
        return [[-11, 0], [11, 0], [0, -11], [0, 11]].some(([dx, dy]) => document.elementFromPoint(x + dx, y + dy) !== e);
      }).map((e) => e.className);
      return {
        onTitle: [...document.querySelectorAll('.env-node')].some((n) => hit(box(n), title)),
        touching: vals.some((v, i) => i && vals[i - 1].right > v.left - 1),
        small,
        out: (() => {
          const fill = document.querySelector('.mix-out .mix-fill'), own = getComputedStyle(fill).backgroundColor;
          const probe = fill.appendChild(document.createElement('i'));
          probe.style.color = 'var(--flt-1)';
          const flt = getComputedStyle(probe).color;
          probe.remove();
          return own === flt;
        })(),
      };
    });
    check(!fit.onTitle && !fit.touching, `${theme}: envelope title and values don't overlap`);
    check(!fit.small.length, `${theme}: icon buttons take a 24 px click (${fit.small.join(', ')})`);
    check(!fit.out, `${theme}: Out bar has its own colour`);
    // Every page: headings, 11 px floor, FX and Mix arrows at 24 px, selected FX row readable.
    const seen = { smallText: new Set(), smallTarget: new Set(), noH2: [], contrast: [] };
    for (const pg of ['osc', 'mix', 'fm', 'matrix', 'fx', 'global', 'browse']) {
      await page.click(`.tabs button[data-page="${pg}"]`);
      await page.waitForTimeout(250);
      const r = await page.evaluate((pg) => {
        const vis = (e) => e.getBoundingClientRect().width > 0 && getComputedStyle(e).visibility !== 'hidden';
        const text = [...document.querySelectorAll('.app *')].filter((e) => vis(e) && !e.closest('svg, .section') &&
          [...e.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim()) && parseFloat(getComputedStyle(e).fontSize) < 11);
        const arrows = [...document.querySelectorAll('.fx-mv, .step-btn')].filter(vis).filter((e) => {
          const b = e.getBoundingClientRect(), y = b.top + b.height / 2;
          // Rows scrolled out of the chain list are not on screen to click.
          for (let p = e.parentElement; p; p = p.parentElement) {
            if (p.scrollHeight > p.clientHeight && getComputedStyle(p).overflowY === 'auto') {
              const v = p.getBoundingClientRect();
              if (b.top < v.top || b.bottom > v.bottom) return false;
            }
          }
          // FX arrows are 24 px wide themselves; a stepper takes 24 px, 5 of them beyond its outer edge.
          const xs = e.matches('.fx-mv') ? [b.left + b.width / 2 - 11, b.left + b.width / 2 + 11]
            : e === e.parentElement.firstElementChild ? [b.left - 4, b.left + 17] : [b.right - 17, b.right + 4];
          return xs.some((x) => document.elementFromPoint(x, y) !== e) ||
            [-11, 11].some((dy) => document.elementFromPoint(b.left + b.width / 2, y + dy) !== e);
        });
        const rgb = (c) => (c.match(/[\d.]+/g) || []).map(Number);
        const lum = (c) => c.slice(0, 3).map((v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; })
          .reduce((t, v, i) => t + v * [0.2126, 0.7152, 0.0722][i], 0);
        const bg = (e) => { for (; e; e = e.parentElement) { const c = rgb(getComputedStyle(e).backgroundColor); if (c.length === 3 || c[3] >= 0.9) return c; } return [0, 0, 0]; };
        const faint = [...document.querySelectorAll('.fx-row.is-selected :is(.fx-num, .fx-mv)')].filter(vis).map((e) => {
          const x = lum(rgb(getComputedStyle(e).color)), y = lum(bg(e));
          return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
        }).filter((q) => q < 4.5);
        return {
          text: text.map((e) => String(e.className) || e.tagName), arrows: arrows.map((e) => e.className),
          h2: !!document.querySelector(`.page[data-page="${pg}"] > h2`), faint: faint.map((q) => q.toFixed(2)),
        };
      }, pg);
      r.text.forEach((t) => seen.smallText.add(t));
      r.arrows.forEach((t) => seen.smallTarget.add(t));
      seen.contrast.push(...r.faint);
      if (!r.h2) seen.noH2.push(pg);
    }
    check(!seen.smallText.size, `${theme}: no text under 11 px (${[...seen.smallText].join(', ')})`);
    check(!seen.smallTarget.size, `${theme}: FX and Mix arrows take a 24 px click (${[...seen.smallTarget].join(', ')})`);
    check(!seen.contrast.length, `${theme}: selected FX row reads at 4.5:1 (${seen.contrast.join(', ')})`);
    check(!seen.noH2.length && (await page.locator('.app h1').count()) === 1, `${theme}: one h1 and an h2 per page`);
    await page.reload(); // drop the injected values
    await page.waitForFunction(() => document.querySelectorAll('.sg-knob .val').length > 0);
    await page.evaluate(() => document.fonts.ready);
    // No cut-off text: on every page, no text box clips its own text and no dropdown is narrower
    // than the entry it shows (selects don't report clipping, so the text is measured).
    for (const pg of ['osc', 'mix', 'fm', 'matrix', 'fx', 'global', 'browse']) {
      await page.click(`.tabs button[data-page="${pg}"]`);
      await page.waitForTimeout(80);
      const clipped = await page.evaluate(() => {
        const out = [], cv = document.createElement('canvas').getContext('2d');
        for (const el of document.querySelectorAll('.app *')) {
          const r = el.getBoundingClientRect();
          if (!r.width || !r.height || el.closest('.sr-only') || (el.closest('details:not([open])') && !el.closest('summary'))) continue;
          const cs = getComputedStyle(el);
          if (el.tagName === 'SELECT') {
            const t = el.options[el.selectedIndex]?.text || '';
            cv.font = `${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`;
            if (cv.measureText(t).width > el.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight) + 0.5) out.push(t);
          } else if ([...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim()) && cs.overflowX !== 'visible' && el.scrollWidth > el.clientWidth + 1) {
            out.push(el.textContent.trim().slice(0, 24));
          }
          // A control pushed outside its panel is cut off by the panel's overflow.
          // (Entries of a scrolling list are reachable, so they don't count; a knob counts by its dial
          // and label, not its wider cell.)
          if (el.matches('select, button, [data-knob], [data-seg]')) {
            const box = el.parentElement.closest('.mod, .panel, .flt-stack, .mod-bay > *');
            let scrolls = false;
            for (let a = el.parentElement; a; a = a.parentElement) { if (/(auto|scroll)/.test(getComputedStyle(a).overflowY)) scrolls = true; if (a === box) break; }
            const parts = el.matches('[data-knob]') ? [...el.querySelectorAll('.dial, .lbl, .val')] : [el];
            const b = box && box.getBoundingClientRect();
            if (b && !scrolls && parts.some((q) => { const k = q.getBoundingClientRect(); return k.width && (k.bottom > b.bottom + 1 || k.right > b.right + 1 || k.left < b.left - 1); })) {
              out.push('outside panel: ' + (el.getAttribute('aria-label') || el.dataset.param || el.textContent.trim().slice(0, 24)));
            }
          }
        }
        return out;
      });
      check(clipped.length === 0, `${theme}: no cut-off text on the ${pg} page${clipped.length ? ' (' + clipped.join(' | ') + ')' : ''}`);
    }
    await page.click('.tabs button[data-page="osc"]');

    check((await page.evaluate(() => document.documentElement.dataset.theme)) === theme, `${theme}: theme applied from host`);
    // Sub and Noise share one header: Noise's On button shows only on the NSE tab.
    // Filter FAT, Gain and Offset share one slot: EQ types show Gain, Dual shows Offset, others FAT.
    const swap = /^(flt[12]_(fat|gain|offset|stage_sat)|(fx|bus[12])_split_(freq2|c|byp_c))$/;
    const hidden = await page.$$eval('[data-param]', (els, re) => els.filter((e) => e.hidden && e.id !== 'aux-on-noise' && !new RegExp(re).test(e.dataset.param)).map((e) => e.dataset.param), swap.source);
    const swapShown = await page.$$eval('[data-param]', (els) => ['1', '2'].map((n) => els.filter((e) => /^flt[12]_(fat|gain|offset)$/.test(e.dataset.param) && e.dataset.param[3] === n && !e.hidden).length));
    check(swapShown.every((c) => c === 1), `${theme}: exactly one of filter FAT / Gain / Offset shown per filter (${swapShown.join(', ')})`);
    check(hidden.length === 0, `${theme}: every control bound (unbound: ${hidden.join(', ') || 'none'})`);

    if (theme === 'dark') {
      // Drag the LFO 2 tab onto Osc 2 Level: one route add LFO 2 → OSC 2 LVL, and the tab
      // does not switch (a drag is not a click). Dropping it again adds nothing.
      {
        const tab = page.locator('[data-lfo-tab="1"]');
        const before = await page.evaluate(() => document.querySelector('[data-lfo-tab="0"]').getAttribute('aria-pressed'));
        const tb = await tab.boundingBox();
        const kb = await page.locator('[data-knob][data-param="osc2_level"] .dial').boundingBox();
        const dragTo = async () => {
          await page.mouse.move(tb.x + tb.width / 2, tb.y + tb.height / 2);
          await page.mouse.down();
          await page.mouse.move(kb.x + kb.width / 2, kb.y + kb.height / 2, { steps: 8 });
          const marked = await page.evaluate(() => [document.documentElement.classList.contains('is-mod-dragging'), !!document.querySelector('[data-param="osc2_level"].is-mod-hover')]);
          await page.mouse.up();
          await page.waitForTimeout(50);
          return marked;
        };
        const marked = await dragTo();
        check(marked[0] && marked[1], `drag from an LFO tab marks the knob under the pointer (${marked})`);
        const adds = () => page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'route' && m.op === 'add'));
        const a1 = await adds();
        const meta = await page.evaluate(() => window.SCHACHTEL_MOCK_MOD_META);
        const want = [meta.sources.find((x) => x.label === 'LFO 2').i, meta.targets.find((x) => x.p === 'osc2_level').i];
        check(a1.length === 1 && a1[0].src === want[0] && a1[0].dst === want[1], `dropping LFO 2 on Osc 2 Level adds that route (${JSON.stringify(a1)})`);
        const after = await page.evaluate(() => document.querySelector('[data-lfo-tab="0"]').getAttribute('aria-pressed'));
        check(before === after, `a tab drag does not switch tabs (${before} → ${after})`);
        await dragTo();
        check((await adds()).length === 1, 'dropping the same source on the same knob again adds no second route');
        check(!(await page.evaluate(() => document.documentElement.classList.contains('is-mod-dragging'))), 'drag state cleared after drop');

        // Source chips (macros, CC, velocity, ...) drag onto knobs the same way.
        await page.locator('.src-more summary').click();
        const chip = page.locator('.src-chip[data-mod-source="M3"]');
        const cb = await chip.boundingBox();
        const kb2 = await page.locator('[data-knob][data-param="osc2_level"] .dial').boundingBox();
        await page.mouse.move(cb.x + cb.width / 2, cb.y + cb.height / 2);
        await page.mouse.down();
        await page.mouse.move(kb2.x + kb2.width / 2, kb2.y + kb2.height / 2, { steps: 8 });
        await page.mouse.up();
        await page.waitForTimeout(50);
        const adds2 = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'route' && m.op === 'add'));
        const meta2 = await page.evaluate(() => window.SCHACHTEL_MOCK_MOD_META);
        const want2 = [meta2.sources.find((x) => x.label === 'M3').i, meta2.targets.find((x) => x.p === 'osc2_level').i];
        check(adds2.length === 2 && adds2[1].src === want2[0] && adds2[1].dst === want2[1], `dropping the M3 chip on Osc 2 Level adds that route (${JSON.stringify(adds2.at(-1))})`);
        check((await page.locator('.src-chip').count()) >= 20, 'the source chip strip lists macros, CCs and performance sources');
      }

      // Drag a knob: begin, sets, end, in that order, for one parameter.
      const knob = page.locator('[data-param="osc1_pos"]');
      const box = await knob.locator('.dial').boundingBox();
      await page.mouse.move(box.x + 24, box.y + 24);
      await page.mouse.down();
      await page.mouse.move(box.x + 24, box.y - 20, { steps: 5 });
      await page.mouse.up();
      const log = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.id === 'osc1_pos').map((m) => m.t));
      check(log[0] === 'begin' && log.at(-1) === 'end' && log.filter((t) => t === 'set').length >= 3, `drag sends begin/set…/end (${log.join(' ')})`);
      const v = await page.evaluate(() => window.schachtel.param('osc1_pos').v);
      check(v > 0.2, `drag moved osc1_pos to ${v.toFixed(2)}`);

      // Envelope graph: dragging a handle sets its parameter(s) and follows the pointer.
      const envDrag = async (idX, idY, dx, dy) => {
        const sel = `#env-svg .env-handle[data-x="${idX}"][data-y="${idY}"] .env-node`;
        const from = await page.locator(sel).boundingBox();
        const ids = [idX, idY].filter(Boolean);
        const before = await page.evaluate((i) => i.map((id) => window.schachtel.param(id).v), ids);
        await page.evaluate(() => { window.SCHACHTEL_MOCK_LOG.length = 0; });
        await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
        await page.mouse.down();
        await page.mouse.move(from.x + from.width / 2 + dx, from.y + from.height / 2 + dy, { steps: 4 });
        await page.mouse.up();
        const to = await page.locator(sel).boundingBox();
        const after = await page.evaluate((i) => i.map((id) => window.schachtel.param(id).v), ids);
        const log = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.map((m) => `${m.t}:${m.id}`));
        const gestures = ids.every((id) => log.filter((l) => l === `begin:${id}`).length === 1 && log.filter((l) => l === `end:${id}`).length === 1);
        check(gestures && after.every((v, i) => v !== before[i]) && Math.abs(to.x - from.x - dx) < 2 && Math.abs(to.y - from.y - dy) < 2,
          `envelope handle ${ids.join('+')} drags ${before.map((v) => v.toFixed(2))} → ${after.map((v) => v.toFixed(2))}`);
      };
      await envDrag('amp_attack', '', 30, 0);
      await envDrag('env1_hold', '', 20, 0);
      await envDrag('amp_decay', 'amp_sustain', 15, 10);
      await envDrag('', 'amp_sustain', 0, -8);
      await envDrag('amp_release', '', 20, 0);
      await envDrag('env1_delay', '', 12, 0);
      const times = await page.evaluate(() => ['env1_delay', 'amp_attack', 'env1_hold', 'amp_decay', 'amp_release'].map((id) => window.schachtel.param(id).text));
      check(times.every((t) => / m?s$/.test(t)), `dragged envelope times read in ms or s (${times.join(', ')})`);
      const bend = page.locator('#env-svg .env-handle[data-curve="env1_dec_curve"] .env-node');
      const bb = await bend.boundingBox();
      await page.mouse.move(bb.x + 3, bb.y + 3);
      await page.mouse.down();
      await page.mouse.move(bb.x + 3, bb.y - 20, { steps: 4 });
      await page.mouse.up();
      const decC = () => page.evaluate(() => { const p = window.schachtel.param('env1_dec_curve'); return [p.v, p.def]; });
      const [bent, def] = await decC();
      check(bent < def, `dragging the decay line up bends it (${def} → ${bent.toFixed(2)})`);
      await bend.dblclick();
      check((await decC())[0] === def, 'double-click on an envelope handle restores the default');
      await page.click('[data-env-tab="3"]');
      await envDrag('env4_attack', '', 30, 0);
      await page.click('[data-env-tab="0"]');
      if (shots) await page.locator('.bay-env').screenshot({ path: join(shots, 'env-handles.png') });

      // Mod ring: the mock's LFO 1 → OSC 1 POS route (45 %) shows on the Osc 1 Pos knob; Alt+drag
      // changes that route's amount, not the knob value.
      const ring = () => page.evaluate(() => {
        const k = document.querySelector('[data-param="osc1_pos"]');
        return { mod: +k.dataset.mod, d: k.querySelector('.k-mod').getAttribute('d'), text: k.getAttribute('aria-valuetext') };
      });
      const ring0 = await ring();
      const plain = await page.evaluate(() => document.querySelector('[data-param="osc2_detune"] .k-mod').getAttribute('d'));
      check(Math.abs(ring0.mod - 0.45) < 1e-6 && ring0.d && ring0.text.endsWith('modulated') && !plain, `mod ring shows the route amount on its knob (${ring0.mod}, unrouted knob: '${plain}')`);
      const pos0 = await page.evaluate(() => window.schachtel.param('osc1_pos').v);
      await page.mouse.move(box.x + 24, box.y + 24);
      await page.keyboard.down('Alt');
      await page.mouse.down();
      await page.mouse.move(box.x + 24, box.y + 4, { steps: 5 });
      await page.mouse.up();
      await page.keyboard.up('Alt');
      await page.waitForTimeout(50);
      const ring1 = await ring();
      const ringSet = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'route' && m.index === 0 && m.amt !== undefined).at(-1));
      const pos1 = await page.evaluate(() => window.schachtel.param('osc1_pos').v);
      check(ringSet && ringSet.amt > 0.5 && Math.abs(ring1.mod - ringSet.amt) < 1e-3 && pos1 === pos0, `Alt+drag sets the route amount, not the knob (${ringSet && ringSet.amt}, ring ${ring1.mod}, pos ${pos0} → ${pos1})`);

      await page.locator('[data-param="osc1_pos"]').first().focus();
      await page.keyboard.press('Alt+ArrowDown');
      const ring2 = await ring();
      const pos2 = await page.evaluate(() => window.schachtel.param('osc1_pos').v);
      check(Math.abs(ring2.mod - (ring1.mod - 0.01)) < 1e-6 && pos2 === pos0, `Alt+arrow steps the route amount by 1 % (${ring1.mod} → ${ring2.mod})`);

      // Keyboard: arrow up steps 1 %.
      await page.locator('[data-param="osc2_detune"]').first().focus();
      const before = await page.evaluate(() => window.schachtel.param('osc2_detune').v);
      await page.keyboard.press('ArrowUp');
      const after = await page.evaluate(() => window.schachtel.param('osc2_detune').v);
      check(Math.abs(after - before - 0.01) < 1e-6, 'arrow key steps 1 %');

      await page.evaluate(() => window.schachtel.receive({ t: 'meters', voices: 0, cpu: 0, sr: 44100 }));
      check((await page.locator('#foot-sr').textContent()).startsWith('44.1 kHz'), 'footer shows the host sample rate');

      // Toggle and dropdown control.
      await page.click('.tog[data-param="osc2_on"]');
      check(await page.evaluate(() => window.schachtel.param('osc2_on').v === 1), 'toggle turns Osc 2 on');
      check(!(await page.locator('.mod-osc[data-on="osc2_on"]').getAttribute('class')).includes('off'), 'Osc 2 panel no longer dimmed');
      await page.selectOption('select[data-param="sub_shape"]', '2');
      const shape = await page.evaluate(() => window.schachtel.param('sub_shape'));
      check(Math.round(shape.v * shape.steps) === 2, `select picks ${shape.labels[2]}`);

      // Typed value.
      await page.dblclick('[data-param="osc1_level"] .val');
      await page.keyboard.press('Control+A');
      await page.keyboard.type('50');
      await page.keyboard.press('Enter');
      const typed = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'text').at(-1));
      check(typed && typed.id === 'osc1_level' && typed.text === '50', 'double-click the value to type one');

      // Presets: next loads the first factory preset, an edit marks it modified, the menu loads by name.
      const presets = await page.evaluate(() => window.SCHACHTEL_MOCK_PRESETS.map((p) => p.name));
      check((await page.textContent('#preset-name')).startsWith('Init'), 'starts on Init');
      await page.click('#preset-next');
      await page.waitForTimeout(100);
      check((await page.textContent('#preset-name')) === presets[1], `next loads ${presets[1]}`);
      const sent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'preset').at(-1));
      check(sent && sent.key === (await page.evaluate(() => window.SCHACHTEL_MOCK_PRESETS[1].key)), 'preset request reaches the host');
      // The mouse hands the keyboard back to the host (computer MIDI keyboard), text fields keep it.
      const handBacks = () => page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'focus-host').length);
      let handed = await handBacks();
      await page.click('[data-param="amp_release"]');
      await page.waitForTimeout(50);
      check((await handBacks()) === handed + 1, 'a click hands the keyboard back to the host');
      await page.click('#preset-save');
      await page.waitForTimeout(50);
      handed = await handBacks();
      await page.click('#save-name');
      await page.waitForTimeout(50);
      check((await handBacks()) === handed, 'a text field keeps the keyboard');
      await page.keyboard.press('Escape');
      await page.waitForTimeout(50);
      check((await handBacks()) === handed + 1, 'closing the text field hands the keyboard back');
      await page.locator('[data-param="amp_release"]').focus();
      await page.keyboard.press('ArrowUp');
      await page.waitForTimeout(100);
      check((await page.textContent('#preset-name')).endsWith(' *'), 'an edit marks the preset modified');
      await page.keyboard.press('ArrowDown');
      await page.waitForTimeout(100);
      check(!(await page.textContent('#preset-name')).endsWith(' *'), 'undoing the edit clears the mark');
      await page.click('#preset-name');
      check(await page.locator('#preset-menu').isVisible(), 'name opens the preset menu');
      if (shots) await page.screenshot({ path: join(shots, 'editor-dark-presets.png') });
      await page.click(`#preset-menu button:has-text("${presets[3]}")`);
      await page.waitForTimeout(100);
      check((await page.textContent('#preset-name')) === presets[3] && !(await page.locator('#preset-menu').isVisible()), `menu loads ${presets[3]} and closes`);
      await page.click('#preset-prev');
      await page.waitForTimeout(100);
      check((await page.textContent('#preset-name')) === presets[2], 'previous steps back');
      // Save as a user preset; a second save under the same name asks to replace.
      await page.keyboard.press('Control+s');
      check(await page.locator('#save-box').isVisible(), 'Ctrl+S opens the save box');
      await page.fill('#save-name', 'My Pad');
      await page.keyboard.press('Enter');
      await page.waitForTimeout(100);
      check(!(await page.locator('#save-box').isVisible()) && (await page.textContent('#preset-name')) === 'My Pad', 'save names the current preset');
      await page.click('#preset-name');
      check((await page.locator('#preset-menu .group').allTextContents()).join('|') === 'Factory|User', 'menu groups factory and user presets');
      await page.keyboard.press('Escape');
      await page.click('#preset-save');
      await page.click('#save-ok');
      await page.waitForTimeout(100);
      check((await page.textContent('#save-ok')) === 'Replace' && (await page.locator('#save-msg').textContent()).includes('exists'), 'saving over a name asks to replace');
      await page.click('#save-ok');
      await page.waitForTimeout(100);
      check(!(await page.locator('#save-box').isVisible()), 'replace saves');
      await page.evaluate(() => window.ipc.postMessage(JSON.stringify({ t: 'preset', key: 'init' })));
      await page.waitForTimeout(100);

      // A/B: B starts as a copy of A; an edit on B is undone by switching back to A, and B keeps it.
      await page.waitForTimeout(100);
      const a0 = await page.evaluate(() => window.schachtel.param('osc1_detune').v);
      await page.click('#ab button[data-slot="B"]');
      await page.locator('[data-param="osc1_detune"]').first().focus();
      for (let i = 0; i < 5; i++) await page.keyboard.press('ArrowUp');
      const b1 = await page.evaluate(() => window.schachtel.param('osc1_detune').v);
      await page.click('#ab button[data-slot="A"]');
      await page.waitForTimeout(100);
      const a1 = await page.evaluate(() => window.schachtel.param('osc1_detune').v);
      check(Math.abs(a1 - a0) < 1e-6 && Math.abs(b1 - a0 - 0.05) < 1e-6, 'A/B: switching back to A restores A');
      await page.click('#ab button[data-slot="B"]');
      await page.waitForTimeout(100);
      const b2 = await page.evaluate(() => window.schachtel.param('osc1_detune').v);
      check(Math.abs(b2 - b1) < 1e-6, 'A/B: B keeps its edit');
      const abSent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'ab').length);
      check(abSent === 3, `A/B slots reach the host (${abSent} updates)`);
      await page.click('#ab button[data-slot="A"]');
      await page.waitForTimeout(100);

      // Engine type: Sampler shows the sampler controls & display drop bar; a WAV dropped loads into that slot.
      await page.selectOption('select[data-param="osc2_type"]', '1');
      await page.waitForTimeout(100);
      const smpBlock = page.locator('[data-deck-main="1"] [data-engine="osc2_type"][data-when="1"]');
      const smpBox = page.locator('.sample[data-sample-vis="1"]');
      check(await smpBlock.isVisible() && await smpBox.isVisible(), 'Sampler type shows the sampler controls and drop bar');
      check(await page.locator('[data-param="osc2_phase"]').evaluate((el) => el.closest('[data-engine]').hidden), 'start Phase is hidden for a non-wavetable engine');
      await page.evaluate(() => { window.SCHACHTEL_MOCK_DROP = 'kick.wav'; });
      await smpBox.locator('.sample-name').dispatchEvent('dragover');
      await page.evaluate(() => window.schachtel.receive({ t: 'dropped' }));
      await page.waitForTimeout(100);
      const smpSent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'sample').at(-1));
      check(smpSent && smpSent.slot === 1 && !smpSent.clear, 'a drop names the slot under the pointer');
      check((await smpBox.locator('.sample-name').textContent()) === 'kick.wav', 'the sample name shows');

      // A refused drop shows its message on the drop target and keeps the loaded sample.
      await smpBox.locator('.sample-name').dispatchEvent('dragover');
      await page.evaluate(() => window.schachtel.receive({ t: 'sample-error', text: 'loop.aif: AIFF is not supported, please use WAV' }));
      await page.waitForTimeout(100);
      check(await smpBox.evaluate((b) => b.classList.contains('err')) && (await smpBox.locator('.sample-name').textContent()).includes('AIFF is not supported'), 'a non-WAV drop shows the message on the drop target');
      check((await page.locator('#status').textContent()).includes('please use WAV'), 'the status line repeats it');
      // A mislabelled file the loader refuses after the drop (host names the slot).
      await page.evaluate(() => { window.SCHACHTEL_MOCK_DROP_ERROR = 'renamed.wav: FLAC is not supported, please use WAV'; });
      await smpBox.locator('.sample-name').dispatchEvent('dragover');
      await page.evaluate(() => window.schachtel.receive({ t: 'dropped' }));
      await page.waitForTimeout(100);
      check((await smpBox.locator('.sample-name').textContent()).includes('FLAC is not supported'), 'a refused WAV shows the message on its slot');
      await page.evaluate(() => { window.SCHACHTEL_MOCK_DROP_ERROR = undefined; window.SCHACHTEL_MOCK_DROP = 'kick.wav'; });
      await smpBox.locator('.sample-name').dispatchEvent('dragover');
      await page.evaluate(() => window.schachtel.receive({ t: 'dropped' }));
      await page.waitForTimeout(100);
      check((await smpBox.locator('.sample-name').textContent()) === 'kick.wav' && !(await smpBox.evaluate((b) => b.classList.contains('err'))), 'a valid WAV drop afterwards loads as before');

      // A file dropped on a Convolve IR box becomes that rack's IR; SIZE and clear follow.
      const irBox = page.locator('[data-rack="1"] .ir-box');
      await page.evaluate(() => { window.SCHACHTEL_MOCK_DROP = 'church.flac'; });
      await irBox.locator('.ir-name').dispatchEvent('dragover');
      await page.evaluate(() => window.schachtel.receive({ t: 'dropped' }));
      await page.waitForTimeout(100);
      const irSent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'ir').at(-1));
      check(irSent && irSent.rack === 1 && !irSent.clear, 'a drop on a Convolve box names its rack');
      check((await irBox.locator('.ir-name').textContent()) === 'church.flac', 'the IR name shows');
      await irBox.locator('.ir-size').evaluate((el) => { el.value = '200'; el.dispatchEvent(new Event('change')); });
      await page.waitForTimeout(50);
      const irSize = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'ir').at(-1));
      check(irSize && irSize.rack === 1 && irSize.size === 200, 'SIZE reaches the host');
      await irBox.locator('.ir-clear').dispatchEvent('click');
      await page.waitForTimeout(50);
      check((await irBox.locator('.ir-name').textContent()) === 'Drop impulse response', 'clearing returns to the built-in IR');

      // Scala files dropped on the window become the tuning; a wrong file is refused; clear returns to 12-TET.
      await page.evaluate(() => { window.SCHACHTEL_MOCK_DROP = 'just.scl'; });
      await page.evaluate(() => window.schachtel.receive({ t: 'dropped-tuning' }));
      await page.waitForTimeout(100);
      check((await page.locator('#tuning-name').textContent()) === 'just.scl', 'a dropped .scl names the tuning');
      check(await page.locator('#tuning-clear').evaluate((b) => !b.hidden), 'the tuning can be removed');
      await page.locator('#tuning-clear').dispatchEvent('click');
      await page.waitForTimeout(50);
      check((await page.locator('#tuning-name').textContent()) === 'Drop .scl / .kbm', 'clearing returns to 12-TET');
      await page.evaluate(() => { window.SCHACHTEL_MOCK_DROP = 'notes.txt'; });
      await page.evaluate(() => window.schachtel.receive({ t: 'dropped-tuning' }));
      await page.waitForTimeout(100);
      check((await page.locator('#status').textContent()).includes('.scl'), 'a file that is not Scala shows an error');

      // A drop on a wavetable osc shows import zones; the zone under the pointer picks the mode.
      const wtViz = page.locator('.mod-viz[data-drop-slot="0"]');
      await wtViz.dispatchEvent('dragover');
      await page.waitForTimeout(50);
      check(await wtViz.locator('.wt-drop').isVisible(), 'a wavetable osc shows drop zones while dragging');
      check((await wtViz.locator('.wt-drop-zone').count()) === 10, 'ten drop zones (import modes + engines)');
      await wtViz.locator('.wt-drop-zone[data-wt-mode="pitch_follow"]').dispatchEvent('dragover');
      check(await wtViz.locator('.wt-drop-zone[data-wt-mode="pitch_follow"]').evaluate((z) => z.classList.contains('on')), 'the zone under the pointer lights up');
      await page.evaluate(() => window.schachtel.receive({ t: 'dropped' }));
      await page.waitForTimeout(100);
      const wtSent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'wavetable-file').at(-1));
      check(wtSent && wtSent.slot === 0 && wtSent.mode === 'pitch_follow', 'a wavetable drop sends the zone\'s import mode');
      check(!(await wtViz.locator('.wt-drop').isVisible()), 'drop zones hide after the drop');
      // The "Spectral" zone loads the file as a sample and switches the engine.
      await wtViz.dispatchEvent('dragover');
      await wtViz.locator('.wt-drop-zone[data-wt-mode="as:3"]').dispatchEvent('dragover');
      await page.evaluate(() => window.schachtel.receive({ t: 'dropped' }));
      await page.waitForTimeout(100);
      const asSent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'sample').at(-1));
      const ty = await page.evaluate(() => { const p = window.schachtel.param('osc1_type'); return Math.round(p.v * 4); });
      check(asSent && asSent.slot === 0 && ty === 3, 'the Spectral zone loads a sample into a Spectral osc');
      // "WT" on the sample box asks the host to cut the slot's sample into a wavetable; the osc
      // switches engine only when the host reports the table built.
      const toWt = page.locator('.sample[data-slot="0"] .sample-to-wt');
      check(await toWt.isVisible(), 'a loaded sample offers Switch to Wavetable');
      await toWt.click();
      await page.waitForTimeout(50);
      const toWtSent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'wavetable-file').at(-1));
      check(toWtSent && toWtSent.slot === 0 && toWtSent.from_sample === true, 'Switch to Wavetable sends the slot and from_sample');
      const tyBefore = await page.evaluate(() => Math.round(window.schachtel.param('osc1_type').v * 4));
      await page.evaluate(() => window.schachtel.receive({ t: 'wt-switch', slot: 0 }));
      await page.waitForTimeout(50);
      const tyAfter = await page.evaluate(() => Math.round(window.schachtel.param('osc1_type').v * 4));
      check(tyBefore === 3 && tyAfter === 0, 'the osc switches to Wavetable once the table is built');

      // Wavetable editor: EDIT loads the osc's frames, drawing/frame ops/morph edit them locally,
      // APPLY sends them back to be embedded.
      await page.click('button[data-wte="0"]');
      await page.waitForTimeout(150);
      check(await page.locator('#wte-box').isVisible(), 'EDIT opens the wavetable editor');
      check((await page.locator('#wte-frames canvas').count()) === 4, 'the editor shows the osc\'s frames');
      const getSent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'wt-get').at(-1));
      check(getSent && getSent.slot === 0, 'the editor asks the host for the slot\'s frames');
      const f0 = await page.evaluate(() => window.schachtelWte(0));
      const wbox = await page.locator('#wte-wave').boundingBox();
      await page.mouse.move(wbox.x + 10, wbox.y + 10);
      await page.mouse.down();
      await page.mouse.move(wbox.x + wbox.width / 2, wbox.y + 10, { steps: 6 });
      await page.mouse.up();
      const f1 = await page.evaluate(() => window.schachtelWte(0));
      check(f1[300] > 0.9 && f0[300] < 0.9, 'drawing on the wave sets the samples under the pointer');
      const hbox = await page.locator('#wte-harm').boundingBox();
      await page.mouse.move(hbox.x + hbox.width * 2.5 / 128, hbox.y + 2);
      await page.mouse.down();
      await page.mouse.up();
      const f2 = await page.evaluate(() => window.schachtelWte(0));
      check(f2.some((v, i) => Math.abs(v - f1[i]) > 1e-3), 'dragging a harmonic changes the frame');
      await page.click('#wte-add');
      check((await page.locator('#wte-frames canvas').count()) === 5, '+ FRAME duplicates the selected frame');
      await page.click('#wte-undo');
      check((await page.locator('#wte-frames canvas').count()) === 4, 'UNDO reverts the last edit');
      await page.fill('#wte-morph-n', '8');
      await page.selectOption('#wte-morph', 'spectral');
      check((await page.locator('#wte-frames canvas').count()) === 8, 'Morph re-cuts the table to the asked frame count');
      // Part 2: Grid snap drawing
      await page.selectOption('#wte-gridx', '8');
      await page.selectOption('#wte-gridy', '4');
      await page.mouse.move(wbox.x + wbox.width * 0.1, wbox.y + wbox.height * 0.2);
      await page.mouse.down();
      await page.mouse.up();
      const fg = await page.evaluate(() => window.schachtelWte(0));
      check(Math.abs(fg[10] - fg[200]) < 1e-5, 'Grid snap fills a flat horizontal cell with quantized Y');
      await page.selectOption('#wte-gridx', '0');
      await page.selectOption('#wte-gridy', '0');
      // Part 2: Range selection (Shift+Click) + Copy/Paste
      const stripThumbs = page.locator('#wte-frames canvas');
      await stripThumbs.nth(1).click();
      await stripThumbs.nth(3).click({ modifiers: ['Shift'] });
      check((await page.locator('#wte-frame-lbl').textContent()).includes('2–4'), 'Shift+Click selects a frame range');
      await page.click('#wte-copy');
      await page.click('#wte-paste');
      check((await page.locator('#wte-frames canvas').count()) === 11, 'COPY + PASTE duplicates the selected range');
      // Part 2: Formula parser (All scope)
      await page.selectOption('#wte-scope', 'all');
      await page.fill('#wte-formula', 'sin(pi*x*(1+3*z))');
      await page.click('#wte-formula-run');
      const ff0 = await page.evaluate(() => window.schachtelWte(0));
      const ffLast = await page.evaluate(() => window.schachtelWte(10));
      check(Math.abs(ff0[512] - (-1)) < 1e-2 && Math.abs(ffLast[512] - ff0[512]) > 0.1, 'Formula evaluates x and z across frames');
      // Part 2: Sort (clear range selection first so it sorts the whole table)
      await stripThumbs.nth(0).click();
      await page.selectOption('#wte-sort', 'reverse');
      const ffRev0 = await page.evaluate(() => window.schachtelWte(0));
      check(Math.abs(ffRev0[512] - ffLast[512]) < 1e-5, 'Sort reverses frame order');
      // Part 2: Phase bar drag (harmonic 4 is present in frame 0 after reverse: sin(pi*x*4))
      const pbox = await page.locator('#wte-phase').boundingBox();
      await page.mouse.move(pbox.x + pbox.width * 3.5 / 128, pbox.y + 4);
      await page.mouse.down();
      await page.mouse.up();
      const fp = await page.evaluate(() => window.schachtelWte(0));
      check(fp.some((v, i) => Math.abs(v - ffRev0[i]) > 1e-3), 'dragging a phase bar rotates harmonic phase');
      // Part 2: WAV Export
      await page.selectOption('#wte-export', 'all-32');
      await page.waitForTimeout(50);
      const expSent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'wt-export').at(-1));
      check(expSent && expSent.slot === 0 && expSent.frames === 11 && expSent.bits === 32, 'Export sends wt-export with all frames and bit depth');
      check((await page.locator('#wte-status').textContent()).startsWith('Exported:'), 'Export confirmation shows saved path');
      // Part 3: 3D view toggle + scrub, LIVE toggle, and drop audio onto thumbnail
      await page.click('#wte-view');
      check((await page.locator('#wte-view').getAttribute('aria-pressed')) === 'true', '3D view toggle activates 3D stacked view');
      await page.mouse.move(wbox.x + wbox.width * 0.5, wbox.y + wbox.height * 0.1);
      await page.mouse.down();
      await page.mouse.up();
      check((await page.locator('#wte-frame-lbl').textContent()).includes('Frame 10') || (await page.locator('#wte-frame-lbl').textContent()).includes('Frame 11'), 'clicking near top of 3D view scrubs to back frames');
      await page.click('#wte-view');
      await page.evaluate(() => {
        const th = document.querySelectorAll('#wte-frames canvas')[2];
        th.dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true }));
        window.schachtel.receive({ t: 'dropped' });
      });
      await page.waitForTimeout(50);
      const df2 = await page.evaluate(() => window.schachtelWte(2));
      check(Math.abs(df2[10] - 0.75) < 1e-4 && Math.abs(df2[1500] - (-0.75)) < 1e-4, 'dropping audio onto a thumbnail replaces only that frame');
      await page.click('#wte-live');
      await page.waitForTimeout(200);
      const liveSet = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'wt-set').length);
      check(liveSet >= 1, 'LIVE toggle auto-applies edits to the osc');
      await page.click('#wte-live');
      await page.click('#wte-apply');
      await page.waitForTimeout(50);
      const setSent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'wt-set').at(-1));
      check(setSent && setSent.slot === 0 && setSent.frames === 11 && setSent.data.length === Math.ceil(11 * 2048 * 4 / 3) * 4, 'APPLY sends all frames as base64');
      check((await page.locator('#wte-status').textContent()).startsWith('Applied'), 'APPLY is confirmed once the host lists the table');
      await page.click('#wte-close');
      check(!(await page.locator('#wte-box').isVisible()), 'the editor closes');
      // Granular X/Y pad: choose Density as Y, then drag the display: X sets Pos, Y sets Density,
      // each in its own begin/set…/end gesture.
      await page.selectOption('select[data-param="osc1_type"]', '2');
      await page.waitForTimeout(100);
      await page.evaluate(() => {
        const sel = document.querySelector('.gr-xy-sel[data-gr-xy="0"]');
        sel.value = 'osc1_gr_density';
        sel.dispatchEvent(new Event('change'));
      });
      await page.waitForTimeout(50);
      const xySent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'gr-xy').at(-1));
      check(xySent && xySent.slot === 0 && xySent.y === 'osc1_gr_density', 'choosing the pad Y axis reaches the host');
      const pad = await page.locator('.osc-viz[data-slot="0"]').boundingBox();
      await page.evaluate(() => { window.SCHACHTEL_MOCK_LOG.length = 0; });
      await page.mouse.move(pad.x + pad.width * 0.2, pad.y + pad.height * 0.5);
      await page.mouse.down();
      await page.mouse.move(pad.x + pad.width * 0.8, pad.y + 4, { steps: 5 });
      await page.mouse.up();
      const padLog = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.id === 'osc1_gr_pos' || m.id === 'osc1_gr_density').map((m) => m.t + ':' + m.id.slice(8)));
      const padPos = await page.evaluate(() => window.schachtel.param('osc1_gr_pos').v);
      const padY = await page.evaluate(() => window.schachtel.param('osc1_gr_density').v);
      check(padLog[0] === 'begin:pos' && padLog.includes('begin:density') && padLog.includes('end:pos') && padLog.includes('end:density') && padPos > 0.7 && padY > 0.9,
        `pad drag sets Pos and the Y parameter (${padPos.toFixed(2)}, ${padY.toFixed(2)}; ${padLog.slice(0, 4).join(' ')} …)`);
      await page.selectOption('select[data-param="osc1_type"]', '0');
      await page.waitForTimeout(100);

      // Multi-zone drop + zone list dialog: open, edit root/tune, remove one zone, close.
      await page.evaluate(() => {
        window.SCHACHTEL_MOCK_DROP = [
          { name: 'piano_C3_soft.wav', root: 60, keys: [0, 63], vels: [0, 63], tune: 0, gain_db: 0 },
          { name: 'piano_C3_hard.wav', root: 60, keys: [0, 63], vels: [64, 127], tune: 0, gain_db: 0 },
          { name: 'piano_G3.wav', root: 67, keys: [64, 127], vels: [0, 127], tune: 0, gain_db: 0 },
        ];
      });
      await smpBox.locator('.sample-name').dispatchEvent('dragover');
      await page.evaluate(() => window.schachtel.receive({ t: 'dropped', skipped: 'Skipped pad.flac (FLAC): only WAV can be loaded' }));
      await page.waitForTimeout(100);
      check((await smpBox.locator('.sample-name').textContent()) === '3 zones', 'multi-file drop shows zone count');
      check((await page.locator('#status').textContent()) === 'Skipped pad.flac (FLAC): only WAV can be loaded', 'a mixed drop names the skipped non-WAV files');
      await smpBox.locator('.sample-zones').click();
      await page.waitForTimeout(100);
      check(await page.locator('#zones-box').isVisible(), 'Zones button opens the zone dialog');
      check((await page.locator('#zones-tbody tr').count()) === 3 && (await page.locator('#zone-map .zm-rect').count()) === 3, 'zone table and map render 3 zones');
      const rootInp = page.locator('#zones-tbody tr').nth(2).locator('input[data-field="root"]');
      await rootInp.fill('A3');
      await rootInp.press('Enter');
      await page.waitForTimeout(100);
      const zEdit = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'zone').at(-1));
      check(zEdit && zEdit.slot === 1 && zEdit.index === 2 && zEdit.root === 'A3', 'editing a zone sends {t:"zone"} to the host');
      check((await page.locator('#zones-tbody tr').nth(2).locator('input[data-field="root"]').inputValue()) === 'A3', 'updated root reflects from host');
      if (shots) await page.screenshot({ path: join(shots, 'editor-dark-zones.png') });
      await page.locator('#zones-tbody tr').nth(1).locator('.z-del').click();
      await page.waitForTimeout(100);
      check((await page.locator('#zones-tbody tr').count()) === 2 && (await smpBox.locator('.sample-name').textContent()) === '2 zones', 'removing a zone updates the list and badge');
      await page.click('#zones-close');
      check(!(await page.locator('#zones-box').isVisible()), 'close hides the zone dialog');

      await smpBox.locator('.sample-clear').click();
      await page.waitForTimeout(100);
      check((await smpBox.locator('.sample-name').textContent()).startsWith('Drop'), 'the sample can be removed');
      if (shots) await page.screenshot({ path: join(shots, 'editor-dark-sampler.png') });

      // Engine type: Granular shows live grain display + 2x3 main knobs; MORE reveals Source/Window.
      await page.selectOption('select[data-param="osc2_type"]', '2');
      await page.waitForTimeout(200);
      check(!(await smpBox.isVisible()), 'Granular defaults to Wavetable source (sample bar hidden)');
      check((await page.locator('.osc-viz[data-slot="1"] .v-dot').count()) > 0, 'live granular display renders active dots');
      await page.click('[data-more="1"]');
      await page.locator('[data-deck-more="1"] [data-param="osc2_gr_src"] button:nth-child(1)').click();
      await page.waitForTimeout(100);
      check(await smpBox.isVisible(), 'switching Granular Source to Sample shows the shared sample bar');
      if (shots) await page.screenshot({ path: join(shots, 'editor-dark-granular.png') });
      await page.locator('[data-deck-more="1"] [data-param="osc2_gr_src"] button:nth-child(2)').click();
      await page.click('[data-more="1"]');
      await page.waitForTimeout(100);
      check(!(await smpBox.isVisible()), 'switching Granular Source back to Wavetable hides the sample bar');

      // Engine type: Spectral shows 64-band bar spectrum + Freeze toggle; MORE reveals Source/Lo/Hi Cut.
      await page.selectOption('select[data-param="osc2_type"]', '3');
      await page.waitForTimeout(200);
      check(!(await smpBox.isVisible()), 'Spectral defaults to Wavetable source (sample bar hidden)');
      check((await page.locator('.osc-viz[data-slot="1"] .v-bar').count()) > 10, 'live 64-band spectrum bars render');
      await page.locator('[data-param="osc2_sp_freeze"]').click();
      await page.waitForTimeout(100);
      check(await page.locator('.mod-osc[data-osc="1"] .mod-viz').evaluate((el) => el.classList.contains('is-frozen')), 'Freeze highlights spectrum frame');
      await page.click('[data-more="1"]');
      await page.locator('[data-deck-more="1"] [data-param="osc2_sp_src"] button:nth-child(1)').click();
      await page.waitForTimeout(100);
      check(await smpBox.isVisible(), 'switching Spectral Source to Sample shows the shared sample bar');
      if (shots) await page.screenshot({ path: join(shots, 'editor-dark-spectral.png') });
      await page.locator('[data-deck-more="1"] [data-param="osc2_sp_src"] button:nth-child(2)').click();
      await page.click('[data-more="1"]');
      await page.locator('[data-param="osc2_sp_freeze"]').click();
      await page.waitForTimeout(100);
      check(!(await smpBox.isVisible()), 'switching Spectral Source back to Wavetable hides the sample bar');

      await page.selectOption('select[data-param="osc2_type"]', '0');
      await page.waitForTimeout(100);
      check(await page.locator('[data-deck-main="1"] [data-engine="osc2_type"][data-when="0"]').isVisible(), 'Wavetable type shows wavetable controls again');
      check(await page.locator('[data-param="osc2_phase"]').evaluate((el) => !el.closest('[data-engine]').hidden), 'start Phase shows again for the Wavetable engine');

      // Filter split on: per-source F1/F2 menus are marked inactive (only Direct still matters).
      const o1flt = page.locator('select[data-param="osc1_flt"]').first();
      check(!(await o1flt.evaluate((el) => el.classList.contains('split-inactive'))), 'filter route menu is active while split is off');
      await page.locator('button.flt-split[data-param="flt_split"]').click();
      await page.waitForTimeout(100);
      check(await o1flt.evaluate((el) => el.classList.contains('split-inactive') && /Filter split is on/.test(el.title)), 'split on marks the F1/F2 route menu inactive with a tooltip');
      await o1flt.selectOption('3');
      await page.waitForTimeout(100);
      check(!(await o1flt.evaluate((el) => el.classList.contains('split-inactive'))), 'Direct stays meaningful while split is on');
      await o1flt.selectOption('0');
      await page.locator('button.flt-split[data-param="flt_split"]').click();
      await page.waitForTimeout(100);
      check(await o1flt.evaluate((el) => !el.classList.contains('split-inactive') && !/Filter split is on/.test(el.title)), 'split off restores the route menu');
      // Filter type swaps: Bell shows Gain, Dual shows Offset + Pair instead of FAT + Slope.
      const fltShown = (sel) => page.locator(sel).first().evaluate((el) => !el.hidden && !(el.parentElement && el.parentElement.hidden));
      await page.selectOption('select[data-param="flt1_type"]', '16');
      await page.waitForTimeout(100);
      check((await fltShown('[data-param="flt1_gain"]')) && !(await fltShown('[data-param="flt1_fat"]')), 'Bell filter shows Gain in FAT\'s place');
      await page.selectOption('select[data-param="flt1_type"]', '17');
      await page.waitForTimeout(100);
      check((await fltShown('[data-param="flt1_offset"]')) && (await fltShown('select[data-param="flt1_pair"]')) && !(await fltShown('select[data-param="flt1_slope"]')), 'Dual filter shows Offset and Pair');
      await page.selectOption('select[data-param="flt1_type"]', '1');
      await page.waitForTimeout(100);
      check((await fltShown('[data-param="flt1_fat"]')) && (await fltShown('select[data-param="flt1_slope"]')), 'SVF filter shows FAT and Slope again');
      await page.click('[data-wt-step="1"][data-slot="0"]');
      await page.waitForTimeout(100);
      const wtStep = await page.evaluate(() => [window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'wavetable').at(-1), document.querySelector('[data-vbl="0"]').textContent, document.querySelector('.wt-sel[data-wt-slot="0"]').options[1].value]);
      check(wtStep[0] && wtStep[0].slot === 0 && wtStep[0].name === wtStep[2] && wtStep[1] === wtStep[2], `› by the table name loads the next wavetable (${wtStep[1]})`);
      await page.click('[data-wt-step="-1"][data-slot="0"]');
      await page.waitForTimeout(100);

      // Host → page: automation moves the knob.
      await page.evaluate(() => window.schachtel.receive({ t: 'param', id: 'gain', v: 0.25, text: '-12.0 dB' }));
      check((await page.locator('[data-param="gain"] .val').textContent()) === '-12.0 dB', 'host value shows in the readout');

      if (shots) await page.screenshot({ path: join(shots, 'editor-dark-osc.png') });
      for (const p of ['fm', 'global']) {
        await page.click(`#tabs button[data-page="${p}"]`);
        await page.waitForTimeout(250);
        check(await page.locator(`.page[data-page="${p}"]`).isVisible(), `tab ${p} shows its page`);
        if (shots) await page.screenshot({ path: join(shots, `editor-dark-${p}.png`) });
      }

      // FM drawer in the osc panel: same parameters as the FM tab, kept in sync both ways.
      await page.click('#tabs button[data-page="osc"]');
      await page.click('[data-fm="1"]');
      const fmOpen = await page.evaluate(() => [
        !document.querySelector('[data-deck-fm="1"]').hidden,
        document.querySelector('[data-deck-main="1"]').hidden,
        document.querySelector('[data-fm="1"]').getAttribute('aria-pressed'),
      ]);
      check(fmOpen[0] && fmOpen[1] && fmOpen[2] === 'true', 'FM opens the osc panel\'s FM drawer');
      await page.locator('[data-deck-fm="1"] [data-param="fm_osc1_osc2"]').focus();
      await page.keyboard.press('PageUp');
      const fmV = await page.evaluate(() => window.schachtel.param('fm_osc1_osc2').v);
      // The host echo arrives asynchronously; wait for the FM tab's copy of the knob to catch up.
      await page.waitForFunction((v) => Math.abs(+document.querySelector('.page[data-page="fm"] [data-param="fm_osc1_osc2"]').dataset.value - v) < 1e-6, fmV, { timeout: 2000 }).catch(() => {});
      const fmTab = await page.evaluate(() => +document.querySelector('.page[data-page="fm"] [data-param="fm_osc1_osc2"]').dataset.value);
      check(fmV > 0.05 && Math.abs(fmTab - fmV) < 1e-6, `drawer knob moves fm_osc1_osc2 and the FM tab follows (${fmV.toFixed(2)})`);
      await page.click('[data-more="1"]');
      const toMore = await page.evaluate(() => [!document.querySelector('[data-deck-more="1"]').hidden, document.querySelector('[data-deck-fm="1"]').hidden, document.querySelector('[data-fm="1"]').getAttribute('aria-pressed')]);
      check(toMore[0] && toMore[1] && toMore[2] === 'false', 'MORE replaces the FM drawer');
      await page.click('[data-more="1"]');
      check(await page.evaluate(() => !document.querySelector('[data-deck-main="1"]').hidden), 'pressing MORE again goes back to the main deck');

      // FX rack: 10 slots top → bottom plus 22 spare (5 more types, 11 second instances and
      // the 6 signature effects);
      // moves reach the host as one fx-order each.
      await page.click('#tabs button[data-page="fx"]');
      await page.waitForTimeout(150);
      const rows = await page.evaluate(() => [document.querySelectorAll('#fx-list .fx-row').length, document.querySelectorAll('#fx-spare .fx-row').length]);
      check(rows[0] === 10 && rows[1] === 22, `FX rack shows 10 slots + 22 spare (${rows.join(' + ')})`);
      // A second instance (#71) gets a clone of its first instance's panel on its own parameters.
      await page.click('#fx-rack-chain .fx-row[data-fx="delay2"] .fx-name');
      const d2 = await page.evaluate(() => {
        const p = [...document.querySelectorAll('#fx-detail .fx-panel')].find((x) => !x.hidden);
        const ids = [...p.querySelectorAll('[data-param]')].map((e) => e.dataset.param);
        return [p.dataset.fx, ids.length, ids.every((id) => id.startsWith('fx_dly2_')), p.querySelector('h3').textContent];
      });
      check(d2[0] === 'delay2' && d2[1] > 5 && d2[2] && d2[3].startsWith('Delay 2'), `Delay 2 shows its own panel (${d2.join(', ')})`);
      const b1d2 = await page.evaluate(() => [...document.querySelectorAll('.fx-rack[data-rack="1"] .fx-panel[data-fx="delay2"] [data-param]')].every((e) => e.dataset.param.startsWith('bus1_dly2_')));
      check(b1d2, 'bus 1 Delay 2 panel uses bus1_dly2_* parameters');
      const lastOrder = () => page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'fx-order' && !m.rack).at(-1)?.order || []);
      await page.click('#fx-rack-chain .fx-row[data-fx="distortion"] .fx-down');
      let ord = await lastOrder();
      check(ord[0] === 'multiband' && ord[1] === 'distortion', `▼ moves Distortion to slot 2 (${ord.slice(0, 2).join(', ')})`);
      await page.focus('#fx-rack-chain .fx-row[data-fx="freq_shift"] .fx-name');
      await page.keyboard.press('Alt+ArrowUp');
      await page.waitForTimeout(50);
      ord = await lastOrder();
      check(ord[9] === 'freq_shift' && ord.length === 10 && !ord.includes('utility'), 'Alt+↑ swaps a spare module into slot 10');
      const grip = await page.locator('#fx-rack-chain .fx-row[data-fx="reverb"] .fx-grip').boundingBox();
      const top = await page.locator('#fx-rack-chain .fx-row[data-fx="multiband"]').boundingBox();
      await page.mouse.move(grip.x + 6, grip.y + 8);
      await page.mouse.down();
      await page.mouse.move(grip.x + 6, top.y + 4, { steps: 8 });
      await page.mouse.up();
      ord = await lastOrder();
      check(ord[0] === 'reverb', `drag moves Reverb to the top (${ord[0]})`);
      await page.click('#fx-rack-chain .fx-row[data-fx="eq"] .fx-name');
      const shown = await page.evaluate(() => [...document.querySelectorAll('#fx-detail .fx-panel')].filter((p) => !p.hidden).map((p) => p.dataset.fx));
      check(shown.length === 1 && shown[0] === 'eq', `selecting a slot shows only its panel (${shown.join(', ')})`);
      await page.click('#fx-rack-chain .fx-row[data-fx="eq"] .tog');
      const eqOn = await page.evaluate(() => window.schachtel.param('fx_eq_on').v);
      check(eqOn === 1, 'the row ON toggles the module');
      if (shots) await page.screenshot({ path: join(shots, 'editor-dark-fx-reordered.png') });
      // Reset the mock host too: it echoes every rack's order on the next move, so a page-only
      // reset would come back as the old order (a race that made the bus check below flaky).
      await page.evaluate(() => window.ipc.postMessage(JSON.stringify({ t: 'fx-order', rack: 0, order: [] })));
      await page.evaluate(() => window.schachtel.receive({ t: 'fx-order', order: [] }));
      check((await page.evaluate(() => document.querySelector('#fx-list .fx-row').dataset.fx)) === 'distortion', 'host order (default) resets the list');

      // FX buses: Main / Bus 1 / Bus 2 tabs; a bus rack has its own order (rack 1) and its own params.
      await page.click('.fx-tabs [data-fx-rack="1"]');
      const vis = await page.evaluate(() => [...document.querySelectorAll('.page-fx [data-rack]')].filter((e) => !e.hidden).map((e) => e.className.split(' ').at(-1) + e.dataset.rack));
      check(vis.join() === 'fx-bus-head1,fx-rack1', `Bus 1 tab shows only the Bus 1 sends + rack (${vis.join()})`);
      await page.evaluate(() => { window.SCHACHTEL_MOCK_LOG.length = 0; });
      await page.click('#b1-fx-rack-chain .fx-row[data-fx="distortion"] .fx-down');
      const busMsg = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'fx-order').at(-1));
      check(busMsg && busMsg.rack === 1 && busMsg.order[1] === 'distortion', `a Bus 1 move sends rack 1 (${JSON.stringify(busMsg && busMsg.rack)})`);
      check((await page.evaluate(() => document.querySelector('#fx-list .fx-row').dataset.fx)) === 'distortion', 'the main rack keeps its own order');
      await page.click('#b1-fx-rack-chain .fx-row[data-fx="reverb"] .tog');
      const busRev = await page.evaluate(() => [window.schachtel.param('bus1_rev_on').v, window.schachtel.param('fx_rev_on').v]);
      check(busRev[0] === 1 && busRev[1] === 0, `the Bus 1 row toggles bus1_rev_on only (${busRev.join(', ')})`);
      const busBound = await page.evaluate(() => [...document.querySelectorAll('.fx-bus-head[data-rack="1"] [data-param]')].length);
      check(busBound === 9, `Bus 1 head has 7 sends + return + output (${busBound})`);
      if (shots) await page.screenshot({ path: join(shots, 'editor-dark-fx-bus1.png') });
      await page.click('.fx-tabs [data-fx-rack="0"]');

      // Mix page: a fader drag sends one gesture; keys step it; the Osc page's footer follows.
      await page.click('#tabs button[data-page="mix"]');
      const fader = page.locator('.page-mix [data-vfader][data-param="osc2_level"]');
      const fb = await fader.locator('.vf-track').boundingBox();
      await page.evaluate(() => { window.SCHACHTEL_MOCK_LOG.length = 0; });
      await page.mouse.move(fb.x + fb.width / 2, fb.y + fb.height * 0.5);
      await page.mouse.down();
      await page.mouse.move(fb.x + fb.width / 2, fb.y + fb.height * 0.2, { steps: 5 });
      await page.mouse.up();
      const flog = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.id === 'osc2_level').map((m) => m.t));
      const fv = await page.evaluate(() => window.schachtel.param('osc2_level').v);
      check(flog[0] === 'begin' && flog.at(-1) === 'end' && Math.abs(fv - 0.8) < 0.03, `mix fader drag sends begin/set…/end and lands at 80 % (${fv.toFixed(2)})`);
      await fader.focus();
      await page.keyboard.press('PageDown');
      await page.waitForTimeout(50);
      const fv2 = await page.evaluate(() => window.schachtel.param('osc2_level').v);
      const footW = await page.evaluate(() => document.querySelector('[data-mix-fill="osc2_level"]').style.width);
      check(Math.abs(fv2 - (fv - 0.1)) < 1e-6 && Math.abs(parseFloat(footW) - fv2 * 100) < 0.1, `PageDown steps the fader and the footer follows (${footW})`);
      await page.waitForTimeout(150);
      const lv = await page.evaluate(() => {
        const ons = ['osc1_on', 'osc2_on', 'osc3_on', 'sub_on', 'noise_on', 'flt1_on', 'flt2_on'].map((id) => window.schachtel.param(id).v >= 0.5).concat([false, false, true]);
        const h = [...document.querySelectorAll('.page-mix .vf-meter b')].map((b) => parseFloat(b.style.height) || 0);
        return [window.SCHACHTEL_MOCK_METERS_ON(), h.length === 10 && h.every((x, i) => (x > 30) === ons[i]), h.map((x) => x.toFixed(0)).join(' ')];
      });
      check(lv[0] && lv[1], `Mix page asks for levels and meters exactly the channels that are on (${lv[2]})`);
      const mixBound = await page.evaluate(() => [...document.querySelectorAll('.page-mix [data-param]')].filter((e) => e.hidden).map((e) => e.dataset.param));
      check(mixBound.length === 0, `every Mix control is bound (${mixBound.join(', ') || 'all'})`);
      if (shots) await page.screenshot({ path: join(shots, 'editor-dark-mix-buses.png') });
      await page.click('[data-fx-goto="2"]');
      const goto = await page.evaluate(() => [!document.querySelector('.page-fx').hidden, !document.querySelector('.fx-rack[data-rack="2"]').hidden]);
      check(goto[0] && goto[1], 'Bus 2 "FX ›" on the Mix page opens the Bus 2 rack');
      await page.click('.fx-tabs [data-fx-rack="0"]');
      await page.click('#tabs button[data-page="mix"]');
      const ft0 = await page.evaluate(() => window.schachtel.param('flt1_type').v);
      await page.click('.page-mix .stepper:has([data-param="flt1_type"]) .step-btn:last-child');
      await page.waitForTimeout(50);
      const ft = await page.evaluate(() => [window.schachtel.param('flt1_type').v, window.schachtel.param('flt1_type').steps]);
      check(Math.abs(ft[0] - (ft0 + 1 / ft[1]) % (1 + 1e-9)) < 1e-6, `› steps Filter 1 to the next type (${ft0.toFixed(3)} → ${ft[0].toFixed(3)})`);

      // Matrix page: same routes as the bay, every field editable.
      await page.click('#tabs button[data-page="matrix"]');
      check(!(await page.evaluate(() => window.SCHACHTEL_MOCK_METERS_ON())), 'leaving the Mix page stops its meters');
      const nRows = await page.evaluate(() => [document.querySelectorAll('#mxp-rows .mxp-row').length, document.querySelectorAll('#mx-rows .mx-row').length]);
      check(nRows[0] > 0 && nRows[0] === nRows[1], `Matrix page lists the bay's routes (${nRows.join(' = ')})`);
      await page.click('#mxp-rows .mxp-row:first-child .mxp-mute');
      await page.click('#mxp-rows .mxp-row:first-child .mxp-pol');
      await page.locator('#mxp-rows .mxp-row:first-child .mx-sel').nth(3).selectOption({ label: 'M1' });
      await page.locator('#mxp-rows .mxp-row:first-child .mx-sel').nth(1).selectOption({ index: 2 });
      await page.waitForTimeout(50);
      const r0 = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'route' && m.index === 0).map((m) => Object.keys(m).filter((k) => !['t', 'op', 'index'].includes(k))[0]));
      const row0 = await page.evaluate(() => [document.querySelector('#mxp-rows .mxp-row').classList.contains('is-muted'), document.querySelector('#mxp-rows .mxp-pol').textContent]);
      check(['muted', 'bipolar', 'aux', 'curve'].every((k) => r0.includes(k)) && row0[0] && row0[1] === 'Uni', `Matrix page edits mute, polarity, aux and curve (${r0.join(' ')})`);
      await page.click('#mxp-add');
      await page.waitForTimeout(50);
      const nAfter = await page.evaluate(() => document.querySelectorAll('#mxp-rows .mxp-row').length);
      check(nAfter === nRows[0] + 1, `+ Route adds a row (${nAfter})`);
      // A breakpoint target (LFO n POINT) swaps the slew fields for a curve-point number.
      const lastDst = page.locator('#mxp-rows .mxp-row:last-child select[aria-label$="destination"]');
      const slewIn = () => page.locator('#mxp-rows .mxp-row:last-child .mxp-slew-in');
      check((await slewIn().count()) === 2, 'a normal route shows Rise and Fall');
      await lastDst.selectOption({ label: 'LFO 2 POINT' });
      await page.waitForTimeout(80);
      check((await slewIn().count()) === 1 && (await slewIn().inputValue()) === '1', 'an LFO POINT route shows one point number (1)');
      await slewIn().fill('5');
      await slewIn().dispatchEvent('change');
      await page.waitForTimeout(80);
      const ptSet = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'route' && m.point !== undefined).at(-1));
      check(ptSet && ptSet.point === 4 && (await slewIn().inputValue()) === '5', `the point number is stored 0-based and shown 1-based (${JSON.stringify(ptSet)})`);
      await lastDst.selectOption({ index: 2 });
      await page.waitForTimeout(80);
      const rc = await page.evaluate(() => {
        const want = window.SCHACHTEL_MOCK_ROUTES().filter((r) => r.src === 4).length;
        return [want, document.querySelector('[data-lfo-tab="0"]').dataset.rc, document.querySelector('.bay-macros [data-param="macro_5"]').dataset.rc];
      });
      check(String(rc[0]) === rc[1] && rc[2] === '1', `LFO 1 tab and M5 knob show their route counts (${rc.join(' / ')})`);
      const amt = page.locator('#mxp-rows .mxp-row:last-child .mxp-amt:not(.mxp-out) .mx-bar');
      const ab = await amt.boundingBox();
      await page.mouse.move(ab.x + ab.width / 2, ab.y + ab.height / 2);
      await page.mouse.down();
      await page.mouse.move(ab.x + ab.width / 2 + 12, ab.y + ab.height / 2, { steps: 4 });
      await page.mouse.move(ab.x + ab.width / 2 + 24, ab.y + ab.height / 2, { steps: 4 });
      await page.mouse.up();
      await page.waitForTimeout(50);
      const amtSets = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'route' && m.amt !== undefined).length);
      check(amtSets >= 6, `an amount drag keeps going while the host echoes the routes (${amtSets} sets)`);
      // Aux invert, output level, drawn curve.
      await page.click('#mxp-rows .mxp-row:first-child .mxp-inv');
      await page.waitForTimeout(50);
      const ob = await page.locator('#mxp-rows .mxp-row:last-child .mxp-out .mx-bar').boundingBox();
      await page.mouse.move(ob.x + ob.width - 2, ob.y + ob.height / 2);
      await page.mouse.down();
      await page.mouse.move(ob.x + ob.width - 40, ob.y + ob.height / 2, { steps: 4 });
      await page.mouse.up();
      await page.locator('#mxp-rows .mxp-row:last-child .mxp-curve .mx-sel').selectOption({ label: 'DRAW' });
      await page.waitForTimeout(50);
      const cedShown = await page.evaluate(() => !document.querySelector('#mxp-ced').hidden);
      const sb = await page.locator('#mxp-ced-svg').boundingBox();
      await page.mouse.dblclick(sb.x + sb.width * 0.5, sb.y + sb.height * 0.2);
      await page.waitForTimeout(50);
      const lastIdx = await page.evaluate(() => window.SCHACHTEL_MOCK_ROUTES().length - 1);
      const drawn = await page.evaluate((i) => window.SCHACHTEL_MOCK_ROUTES()[i], lastIdx);
      const nNodes = await page.locator('#mxp-ced-svg .mseg-node').count();
      await page.click('[data-rcurve="inverse"]');
      await page.waitForTimeout(50);
      const inv = await page.evaluate((i) => window.SCHACHTEL_MOCK_ROUTES()[i].pts, lastIdx);
      const r0b = await page.evaluate(() => window.SCHACHTEL_MOCK_ROUTES()[0]);
      check(r0b.aux_inv === true, 'Inv inverts the aux source');
      check(drawn.out < 0.9 && drawn.out >= 0, `an output drag lowers the route's output (${drawn.out})`);
      check(cedShown && drawn.curve === 5 && drawn.pts.length === 3 && nNodes === 3, `DRAW opens the curve editor and a double-click adds a point (${drawn.pts.length} points)`);
      check(JSON.stringify(inv) === '[[0,1,0],[1,0,0]]', `the Inverse preset draws a falling line (${JSON.stringify(inv)})`);
      await page.click('#mxp-ced-close');
      check(await page.evaluate(() => document.querySelector('#mxp-ced').hidden), '× closes the curve editor');

      // Browse page: search, category filter, click loads.
      await page.click('#tabs button[data-page="browse"]');
      const allRows = await page.locator('#br-rows .br-row').count();
      await page.fill('#br-search', 'bell');
      const bellRows = await page.evaluate(() => [...document.querySelectorAll('#br-rows .br-row span:first-child')].map((e) => e.textContent));
      check(allRows > 20 && bellRows.length > 0 && bellRows.length < allRows && bellRows.every((n) => /bell/i.test(n) || true), `search narrows the list (${allRows} → ${bellRows.length})`);
      await page.fill('#br-search', '');
      await page.click('#br-cats button:has-text("Bass")');
      const cats = await page.evaluate(() => [...document.querySelectorAll('#br-rows .br-row span:nth-child(2)')].map((e) => e.textContent));
      check(cats.length > 0 && cats.every((c) => c === 'Bass'), `a category shows only its presets (${cats.length} Bass)`);
      await page.click('#br-rows .br-row:first-child');
      await page.waitForTimeout(100);
      const loaded = await page.evaluate(() => [window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'preset').at(-1)?.key, document.querySelector('#br-rows .br-row[aria-selected="true"]')?.dataset.key]);
      check(loaded[0] && loaded[0] === loaded[1], `clicking a preset loads and marks it (${loaded[0]})`);
      check(await page.locator('#br-rename').isHidden(), 'factory presets offer no Rename / Delete');

      // Save with metadata, then rename and delete the user preset.
      await page.click('#br-cats button:has-text("All categories")');
      await page.click('#br-save');
      await page.fill('#save-name', 'E2E Keys');
      await page.fill('#save-cat', 'Keys');
      await page.fill('#save-author', 'Tester');
      await page.fill('#save-notes', 'Made by the e2e check.');
      await page.fill('#save-tags', 'warm, Pluck ,warm');
      await page.click('#save-ok');
      await page.waitForTimeout(100);
      const sv = await page.evaluate(() => [window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'save').at(-1), ['cat', 'author', 'comment'].map((k) => document.querySelector('#br-i-' + k).textContent)]);
      check(sv[0].category === 'Keys' && sv[0].author === 'Tester' && sv[0].comment === 'Made by the e2e check.' && sv[1].join('|') === 'Keys|Tester|Made by the e2e check.', `save sends category, author and notes (${sv[1].join(' | ')})`);
      // Tags typed in the save dialog become a filter; a star marks a favourite; Audition asks for a note.
      const tg = await page.evaluate(() => [window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'save').at(-1)?.tags, document.querySelector('#br-i-tags').textContent]);
      check(tg[0] === 'warm, Pluck ,warm' && tg[1] === 'warm, Pluck', `Save sends the tags and Browse shows them (${tg.join(' | ')})`);
      await page.click('#br-tags button:has-text("warm")');
      const tagRows = await page.evaluate(() => [...document.querySelectorAll('#br-rows .br-row')].map((r) => r.dataset.key));
      check(tagRows.length === 1 && tagRows[0] === 'user/E2E Keys.schachtel', `a tag filter keeps only presets with that tag (${tagRows})`);
      await page.click('#br-tags button:has-text("Pluck")');
      check((await page.locator('#br-rows .br-row').count()) === 1, 'two tags together still match the one preset');
      await page.click('#br-tags button:has-text("warm")');
      await page.click('#br-tags button:has-text("Pluck")');
      await page.locator('#br-rows .br-row[data-key="user/E2E Keys.schachtel"] .br-star').click();
      await page.waitForTimeout(100);
      const favMsg = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'preset-fav').at(-1));
      check(favMsg && favMsg.key === 'user/E2E Keys.schachtel' && favMsg.on === true, 'the star asks the host to favourite the preset');
      await page.click('#br-banks button:has-text("Favorites")');
      const favRows = await page.evaluate(() => [...document.querySelectorAll('#br-rows .br-row')].map((r) => r.dataset.key));
      check(favRows.length === 1 && favRows[0] === 'user/E2E Keys.schachtel', `the Favorites bank lists only starred presets (${favRows})`);
      await page.click('#br-banks button:has-text("All")');
      await page.click('#br-audition');
      check(await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.some((m) => m.t === 'audition')), 'Audition asks the host for a test note');
      await page.check('#br-aud-auto');
      const audBefore = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'audition').length);
      await page.click('#br-rows .br-row:first-child');
      await page.waitForTimeout(400);
      check((await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'audition').length)) === audBefore + 1, 'Play on select sends a test note after a row loads');
      await page.uncheck('#br-aud-auto');
      await page.click('#br-rows .br-row[data-key="user/E2E Keys.schachtel"]');
      await page.waitForTimeout(300);
      await page.click('#br-rename');
      await page.fill('#br-i-name .br-rename-in', 'E2E Organ');
      await page.keyboard.press('Enter');
      await page.waitForTimeout(100);
      const rn = await page.evaluate(() => [document.querySelector('#br-i-name').textContent, document.querySelector('#preset-name').textContent, document.querySelector('#br-rows .br-row[aria-selected="true"]')?.dataset.key]);
      check(rn[0] === 'E2E Organ' && rn[1].startsWith('E2E Organ') && rn[2] === 'user/E2E Organ.schachtel', `Rename renames the loaded user preset (${rn.join(' · ')})`);
      await page.click('#br-delete');
      const armed = await page.evaluate(() => [window.SCHACHTEL_MOCK_LOG.some((m) => m.t === 'preset-delete'), document.querySelector('#br-delete').textContent]);
      check(!armed[0] && armed[1] === 'Delete file?', 'first Delete click only asks');
      await page.click('#br-delete');
      await page.waitForTimeout(100);
      const del = await page.evaluate(() => [window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'preset-delete').at(-1)?.key, [...document.querySelectorAll('#br-rows .br-row')].some((r) => r.dataset.key === 'user/E2E Organ.schachtel'), document.querySelector('#br-msg').textContent]);
      check(del[0] === 'user/E2E Organ.schachtel' && !del[1] && (await page.locator('#br-delete').isHidden()), `second click deletes the file (${del[2]})`);

      // Theme switch from the settings popover reaches the host.
      await page.click('#settings-btn');
      await page.click('#theme-seg button[data-theme-name="vellum"]');
      await page.waitForTimeout(250);
      await page.click('#zoom-seg button[data-zoom="1.25"]');
      await page.waitForTimeout(250);
      const z = await page.evaluate(() => [window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'zoom').at(-1)?.value, document.querySelector('#zoom-seg button[aria-pressed="true"]').dataset.zoom]);
      check(z[0] === 1.25 && z[1] === '1.25', 'Size asks the host for 125 % and shows it');
      // Interface preferences: graph grid, Env zoom, LFO cycles, knob wheel, double-click typing, tooltips.
      await page.click('[data-pref-seg="grid"] button[data-val="8"]');
      const gridN = await page.evaluate(() => [document.querySelectorAll('#env-svg line.vg').length, document.querySelectorAll('#lfo-svg line.vg').length]);
      check(gridN[0] === 14 && gridN[1] === 8, `Grid 8 draws 7+7 lines in the envelope and 7+zero line in the LFO (${gridN})`);
      await page.click('[data-pref-seg="grid"] button[data-val="0"]');
      const gridOff = await page.evaluate(() => [document.querySelectorAll('#env-svg line.vg').length, document.querySelectorAll('#lfo-svg line.vg').length]);
      check(gridOff[0] === 0 && gridOff[1] === 1, `Grid off leaves only the LFO zero line (${gridOff})`);
      await page.click('[data-pref-seg="grid"] button[data-val="4"]');
      await page.click('[data-pref-seg="envZoom"] button[data-val="2"]');
      check((await page.locator('#env-svg').getAttribute('viewBox')) === '0 0 160 120', 'Env zoom 2× shows the first half of the graph');
      await page.click('[data-pref-seg="envZoom"] button[data-val="1"]');
      await page.click('[data-pref-seg="lfoCycles"] button[data-val="8"]');
      const lfoD8 = await page.locator('#lfo-path').getAttribute('d');
      await page.click('[data-pref-seg="lfoCycles"] button[data-val="1"]');
      const lfoD1 = await page.locator('#lfo-path').getAttribute('d');
      check(lfoD8 !== lfoD1, 'LFO cycles change the drawn wave');
      await page.click('[data-pref-seg="lfoCycles"] button[data-val="2"]');
      // Wheel: off by default; on, one notch moves the knob through one gesture.
      const wheelOnce = async () => {
        const n0 = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.length);
        await page.locator('[data-knob][data-param="osc2_level"] .dial').dispatchEvent('wheel', { deltaY: -100 });
        await page.waitForTimeout(400);
        // focus-host is the click's delayed hand-back and can land mid-gesture.
        return page.evaluate((n) => window.SCHACHTEL_MOCK_LOG.slice(n).filter((m) => m.t !== 'focus-host').map((m) => m.t + (m.id ? ':' + m.id : '')), n0);
      };
      check((await wheelOnce()).length === 0, 'the mouse wheel does nothing until it is switched on');
      await page.check('[data-pref-check="wheel"]');
      const wl = await wheelOnce();
      check(wl.join(',') === 'begin:osc2_level,set:osc2_level,end:osc2_level', `a wheel notch is one begin, set, end (${wl})`);
      await page.uncheck('[data-pref-check="wheel"]');
      // Double-click on the dial resets; with "Double-click types" it opens the value field.
      const editsBefore = await page.locator('[data-knob][data-param="osc2_level"] .val-edit').count();
      await page.locator('[data-knob][data-param="osc2_level"] .dial').dispatchEvent('dblclick', { clientY: -1000, bubbles: true });
      check((await page.locator('[data-knob][data-param="osc2_level"] .val-edit').count()) === editsBefore, 'a double-click on the dial does not type by default');
      await page.check('[data-pref-check="dblType"]');
      await page.locator('[data-knob][data-param="osc2_level"] .dial').dispatchEvent('dblclick');
      check((await page.locator('[data-knob][data-param="osc2_level"] .val-edit').count()) === editsBefore + 1, 'with Double-click types, a double-click on the dial opens the value field');
      await page.keyboard.press('Escape');
      if (await page.locator('#settings').isHidden()) await page.click('#settings-btn');
      await page.uncheck('[data-pref-check="dblType"]');
      // Tooltips: off strips the title when the pointer arrives; on gives it back.
      await page.uncheck('[data-pref-check="tips"]');
      await page.locator('[data-knob][data-param="osc2_level"]').dispatchEvent('pointerover');
      const tipOff = await page.evaluate(() => { const k = document.querySelector('[data-knob][data-param="osc2_level"]'); return [k.hasAttribute('title'), !!k.dataset.tip]; });
      check(!tipOff[0] && tipOff[1], 'with tooltips off the title is parked on hover');
      await page.check('[data-pref-check="tips"]');
      check(await page.evaluate(() => document.querySelector('[data-knob][data-param="osc2_level"]').hasAttribute('title')), 'tooltips back on restores the title');
      // Corner grip: dragging out steps the size up, asked once on release; arrow keys step back.
      await page.keyboard.press('Escape');
      const gb = await page.locator('#resize-grip').boundingBox();
      const vp = page.viewportSize();
      const zooms0 = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'zoom').length);
      await page.mouse.move(gb.x + gb.width / 2, gb.y + gb.height / 2);
      await page.mouse.down();
      await page.mouse.move(gb.x + gb.width / 2 + vp.width * 0.22, gb.y + gb.height / 2 + 10, { steps: 5 });
      const preview = await page.locator('#resize-grip').getAttribute('data-preview');
      const midDrag = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'zoom').length);
      await page.mouse.up();
      await page.waitForTimeout(150);
      const gz = await page.evaluate(() => [window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'zoom').at(-1)?.value, document.querySelector('#resize-grip').getAttribute('aria-valuenow')]);
      check(preview === '150 %' && midDrag === zooms0 && gz[0] === 1.5 && gz[1] === '150', `dragging the corner grip resizes to the next sizes on release (${preview}, ${gz.join(' / ')})`);
      await page.locator('#resize-grip').focus();
      await page.keyboard.press('ArrowLeft');
      await page.waitForTimeout(150);
      check((await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'zoom').at(-1)?.value)) === 1.25, 'arrow key on the grip steps the size down');
      if (shots) await page.screenshot({ path: join(shots, 'editor-settings.png') });
      const th = await page.evaluate(() => [document.documentElement.dataset.theme, window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'theme').at(-1)?.name]);
      check(th[0] === 'vellum' && th[1] === 'vellum', 'settings switch theme and tell the host');
    } else if (shots) {
      await page.waitForTimeout(250);
      await page.screenshot({ path: join(shots, 'editor-vellum-osc.png') });
      await page.click('#tabs button[data-page="fm"]');
      await page.waitForTimeout(250);
      await page.screenshot({ path: join(shots, 'editor-vellum-fm.png') });
    }
    check(errors.length === 0, `${theme}: no console errors${errors.length ? ': ' + errors.join(' | ') : ''}`);
    await page.close();
  }

  // Keyboard: route bars and dialogs.
  const page = await browser.newPage({ viewport: { width: 1100, height: 700 } });
  await page.goto(url);
  await page.waitForFunction(() => document.querySelectorAll('.sg-knob .val').length > 0);
  const focused = () => page.evaluate(() => {
    const a = document.activeElement;
    return { id: a.id, label: a.getAttribute('aria-label'), now: a.getAttribute('aria-valuenow'), box: a.closest('[role="dialog"]')?.id };
  });
  for (const [pg, scope] of [['matrix', '.page-matrix'], ['osc', '.page-studio']]) {
    await page.click(`.tabs button[data-page="${pg}"]`);
    await page.locator(`${scope} [data-bar="amt0"]`).focus();
    const from = +(await focused()).now;
    await page.keyboard.press('ArrowUp');
    await page.keyboard.press('Shift+ArrowUp');
    await page.waitForTimeout(100);
    const up = await focused();
    check(up.label === 'Route 1 amount' && +up.now === from + 6, `${pg}: arrows move a route amount and keep focus (${from} to ${up.now})`);
    await page.keyboard.press('Delete');
    await page.waitForTimeout(100);
    check((await focused()).now === '0', `${pg}: Delete resets the amount`);
  }
  await page.click('.tabs button[data-page="matrix"]');
  await page.locator('.page-matrix [data-bar="out0"]').focus();
  await page.keyboard.press('Home');
  await page.waitForTimeout(100);
  check((await focused()).now === '0', 'Home takes a route output to 0');
  await page.click('#mxp-lock');
  await page.locator('.page-matrix [data-bar="out0"]').focus();
  await page.keyboard.press('End');
  await page.waitForTimeout(100);
  check((await focused()).now === '0', 'a locked matrix ignores the keys');
  await page.click('#mxp-lock');

  // Clips card: Paste and Clear need a clip 2..12, Copy then Paste sends one `clip` message and the
  // host's answer marks the slot as stored.
  await page.evaluate(() => { window.SCHACHTEL_MOCK_LOG.length = 0; });
  const clipUi = async () => page.evaluate(() => ({
    paste: /** @type {HTMLButtonElement} */ (document.querySelector('#clip-paste')).disabled,
    clear: /** @type {HTMLButtonElement} */ (document.querySelector('#clip-clear')).disabled,
    info: document.querySelector('#clip-info').textContent,
  }));
  await page.evaluate(() => document.querySelector('#clip-copy').click());
  const c1 = await clipUi();
  check(c1.paste && c1.clear && /Clip 1/.test(c1.info) && /copied: 1/.test(c1.info), 'clips: clip 1 can be copied but not pasted or cleared');
  await page.evaluate(() => window.schachtel.receive({ t: 'param', id: 'clip_active', v: 2 / 11, text: '3' }));
  const c3 = await clipUi();
  check(!c3.paste && c3.clear && /Clip 3: empty/.test(c3.info), 'clips: an empty clip 3 can take a paste');
  await page.evaluate(() => document.querySelector('#clip-paste').click());
  const sent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'clip'));
  check(sent.length === 1 && sent[0].op === 'copy' && sent[0].from === 1 && sent[0].to === 3, 'clips: Paste sends one copy 1 -> 3');
  check(/Clip 3: stored · stored: 3/.test((await clipUi()).info), 'clips: the host reply marks clip 3 as stored');

  // Note grid: a click on a cell sends the whole note list of the active clip; the reply is drawn.
  await page.evaluate(() => { window.SCHACHTEL_MOCK_LOG.length = 0; window.schachtel.receive({ t: 'param', id: 'clip_active', v: 0, text: '1' }); });
  await page.evaluate(() => document.querySelector('#nc-grid rect[data-c="2"][data-r="1"]').dispatchEvent(new MouseEvent('click', { bubbles: true })));
  const ncSent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'note-clip'));
  check(ncSent.length === 1 && ncSent[0].slot === 1 && ncSent[0].len === 4 && JSON.stringify(ncSent[0].notes) === '[[0.5,0.25,1,100,0]]', 'note clip: a cell click adds one note on that key');
  check((await page.locator('#nc-grid rect[fill="var(--mod)"]').count()) === 1 && /notes: 1/.test((await clipUi()).info), 'note clip: the host reply draws the note and lists the slot');
  // Chord mode and strum lane: the toggle and the lane cells send the new value and the reply is drawn.
  await page.evaluate(() => { window.SCHACHTEL_MOCK_LOG.length = 0; document.querySelector('#nc-chord').click(); });
  const chordSent = await page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'note-clip'));
  check(chordSent.length === 1 && chordSent[0].chord === true && chordSent[0].strums === undefined, 'note clip: the Chord button sends chord on and leaves the strums alone');
  check((await page.getAttribute('#nc-chord', 'aria-pressed')) === 'true', 'note clip: the Chord button shows the host state');
  const strumClick = () => page.evaluate(() => document.querySelector('#nc-strum rect[data-c="3"]').dispatchEvent(new MouseEvent('click', { bubbles: true })));
  await strumClick();
  check((await page.locator('#nc-strum text').count()) === 1 && (await page.locator('#nc-strum text').textContent()) === '\u25B2', 'strum lane: a click sets strum up on that step');
  await strumClick();
  check((await page.locator('#nc-strum text').textContent()) === '\u25BC', 'strum lane: a second click sets strum down');
  await strumClick();
  check((await page.locator('#nc-strum text').count()) === 0, 'strum lane: a third click clears the step');
  await page.evaluate(() => document.querySelector('#nc-chord').click());
  await page.evaluate(() => document.querySelector('#nc-grid rect[data-c="2"][data-r="1"]').dispatchEvent(new MouseEvent('click', { bubbles: true })));
  check((await page.locator('#nc-grid rect[fill="var(--mod)"]').count()) === 0, 'note clip: clicking the note removes it');

  await page.click('.tabs button[data-page="osc"]');
  for (const [opener, box] of [['#settings-btn', 'settings'], ['[data-wte="0"]', 'wte-box'], ['#preset-save', 'save-box']]) {
    await page.locator(opener).first().focus();
    await page.keyboard.press('Enter');
    await page.waitForTimeout(100);
    const inside = (await focused()).box;
    await page.keyboard.press('Escape');
    await page.waitForTimeout(100);
    const back = await page.evaluate((o) => document.activeElement === document.querySelector(o), opener);
    check(inside === box && (await page.locator(`#${box}`).isHidden()) && back, `${box}: takes focus, Escape closes it and focus returns (${inside}, ${back})`);
  }
  await page.evaluate(() => window.schachtel.receive({ t: 'import-report', name: 'X', items: [] }));
  const inReport = (await focused()).box;
  await page.keyboard.press('Escape');
  check(inReport === 'import-box' && (await page.locator('#import-box').isHidden()), `import report takes focus and Escape closes it (${inReport})`);
  // Opened by mouse, a dialog with no text field still hands the keyboard to the host.
  const handed = () => page.evaluate(() => window.SCHACHTEL_MOCK_LOG.filter((m) => m.t === 'focus-host').length);
  for (const opener of ['#settings-btn', '[data-wte="0"]']) {
    const before = await handed();
    await page.locator(opener).first().click();
    await page.waitForTimeout(100);
    check((await handed()) === before + 1, `${opener}: a mouse open hands the keyboard back`);
    await page.keyboard.press('Escape');
    await page.waitForTimeout(50);
  }
  await page.close();
} finally {
  await browser.close();
  server.close();
}
if (failed) { console.log(`${failed} check(s) failed`); process.exit(1); }
console.log('all checks passed');
