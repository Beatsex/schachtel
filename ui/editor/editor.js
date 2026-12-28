// @ts-check
// schachtel Studio Grid editor: binds controls (bundle.js) and live displays to host parameters.
// Bridge protocol:
//   page → host  window.ipc.postMessage(JSON): {t:"hello"} · {t:"begin"|"set"|"end", id, v} · {t:"focus-host"} ·
//                {t:"text", id, text} · {t:"theme", name} · {t:"preset", key} ·
//                {t:"save", name, overwrite} · {t:"apply", values:{id:v}} · {t:"ab", state} ·
//                {t:"zoom", value} · {t:"sample", slot, clear?} · {t:"ir", rack, clear?, size?, min_phase?} · {t:"tuning", clear?} · {t:"preset-fav", key, on} · {t:"audition"} · {t:"wavetable-file", slot, mode, from_sample?} · {t:"wt-get", slot} · {t:"wt-set", slot, name, frames, data} · {t:"zone", slot, index, ...}
//   host → page  window.schachtel.receive(msg): {t:"params", list, theme, zoom} · {t:"zoom", value, ok} ·
//                {t:"param", id, v, text} · {t:"preset", ...} · {t:"saved", ...} · {t:"ab", state} ·
//                {t:"samples", list, irs} · {t:"dropped"} · {t:"sample-error", text, slot?} · {t:"viz", pts} ·
//                {t:"grains", slots} · {t:"spectrum", slots} · {t:"meters", voices, cpu}
(function () {
  'use strict';
  var params = {};      // id → {id, name, short, info, v, def, steps, text, labels}
  var controls = {};    // id → [element]
  var active = null;    // id under an open gesture
  var send = function (m) { if (window.ipc) window.ipc.postMessage(JSON.stringify(m)); };
  // A clicked webview holds the OS keyboard, so the host's computer MIDI keyboard goes silent:
  // hand it back after every mouse action, unless the user is in a text field or an open list.
  var TYPING = 'textarea, select, input:not([type=range]):not([type=checkbox]):not([type=radio]):not([type=button])';
  var handBack = function () {
    setTimeout(function () { // after the click handlers, which may focus a field
      var a = document.activeElement;
      // No hasFocus(): the user is in another window already, don't pull them back.
      if (document.hasFocus() && !(a && a.matches(TYPING))) send({ t: 'focus-host' });
    }, 0);
  };
  var byMouse = false; // keyboard users stay in the editor
  window.addEventListener('pointerdown', function () { byMouse = true; }, true);
  window.addEventListener('keydown', function () { byMouse = false; }, true);
  window.addEventListener('pointerup', handBack, true);
  window.addEventListener('focusout', function (e) { if (/** @type {Element} */ (e.target).matches(TYPING)) handBack(); }, true);
  window.addEventListener('change', function (e) {
    var el = /** @type {HTMLElement} */ (e.target);
    if (byMouse && el.tagName === 'SELECT') el.blur(); // the list closes outside the page: no pointerup follows
  }, true);
  var $ = function (s, r) { return (r || document).querySelector(s); };
  var $$ = function (s, r) { return [].slice.call((r || document).querySelectorAll(s)); };

  // Narrow knob cells (the 4-up filter decks) shorten kilohertz so the value stays in its column.
  function display(p, el) {
    // Envelope cells are about 40 px wide: whole milliseconds from 10 ms, or neighbours touch.
    if (el && el.closest('.env-knobs')) return p.text.replace(/^([\d.]+) ms$/, function (_, n) { return (n >= 10 ? Math.round(n) : +n) + ' ms'; });
    return el && el.closest('.flt-knobs-4') ? p.text.replace(/ kHz$/, 'k') : p.text;
  }

  // ---- gestures -------------------------------------------------------------------------------
  function begin(id) { if (active !== id) { if (active) end(active); active = id; send({ t: 'begin', id: id }); } }
  function end(id) { if (active === id) { send({ t: 'end', id: id }); active = null; } }
  function set(id, v) {
    var p = params[id];
    if (!p) return;
    linkLoopEnd(id, v - p.v);
    p.v = v;
    send({ t: 'set', id: id, v: v });
    markPreset();
  }
  // Sampler Loop Link: dragging Loop In moves Loop Out by the same amount (its own gesture, so
  // the Loop In gesture stays open). Both are 0..1, so normalized and plain values agree.
  /** @param {string} id @param {number} d */
  function linkLoopEnd(id, d) {
    var m = /^osc([123])_loop_start$/.exec(id);
    if (!m || !d) return;
    var lk = params['osc' + m[1] + '_loop_link'];
    var leId = 'osc' + m[1] + '_loop_end';
    var le = params[leId];
    if (!lk || !le || lk.v < 0.5) return;
    var nv = Math.min(1, Math.max(0, le.v + d));
    if (nv === le.v) return;
    le.v = nv;
    send({ t: 'begin', id: leId });
    send({ t: 'set', id: leId, v: nv });
    send({ t: 'end', id: leId });
  }
  function oneShot(id, v) { begin(id); set(id, v); end(id); }

  // ---- interface preferences (kept in the webview's storage, per user) -------------------------
  /** wheel: mouse wheel changes knobs · dblType: double-click anywhere on a knob types a value ·
   *  tips: native tooltips · envZoom / lfoCycles / grid: how the Env and LFO graphs are drawn. */
  var prefs = { wheel: false, dblType: false, tips: true, envZoom: 1, lfoCycles: 2, grid: 4 };
  (function loadPrefs() {
    try {
      var o = JSON.parse(localStorage.getItem('schachtel.prefs') || '{}');
      Object.keys(prefs).forEach(function (k) { if (typeof o[k] === typeof prefs[k]) prefs[k] = o[k]; });
    } catch (e) { /* no storage, or damaged: defaults */ }
  })();
  function savePrefs() {
    try { localStorage.setItem('schachtel.prefs', JSON.stringify(prefs)); } catch (e) { /* no storage */ }
  }

  // ---- knobs ----------------------------------------------------------------------------------
  function bindKnob(el, p) {
    el.dataset.default = p.def;
    el.title = p.info || p.name;
    var dragging = false;
    // Alt+drag / Alt+arrows on a modulated knob set the amount of its first route instead of the
    // value. Capture phase on the knob, so the knob's own drag or step never starts. The route is
    // looked up again on every move: a host echo (preset load, undo) may replace the list mid-drag.
    /** @type {{y0: number, a0: number}|null} */
    var modDrag = null;
    /** @param {number} a @returns {boolean} false when the knob no longer has a route */
    var setModAmt = function (a) {
      var idx = knobRoutes(p.id)[0];
      if (idx === undefined) return false;
      modRoutes[idx].amt = +Math.max(-1, Math.min(1, a)).toFixed(3);
      send({ t: 'route', op: 'set', index: idx, amt: modRoutes[idx].amt });
      renderKnobMods(p.id);
      return true;
    };
    el.addEventListener('pointerdown', function (e) {
      var idx = e.altKey ? knobRoutes(p.id)[0] : undefined;
      if (idx === undefined) return;
      e.stopPropagation(); e.preventDefault();
      el.setPointerCapture(e.pointerId);
      modDrag = { y0: e.clientY, a0: modRoutes[idx].amt };
      routeDrag = true;
    }, true);
    el.addEventListener('pointermove', function (e) {
      if (modDrag && !setModAmt(modDrag.a0 + (modDrag.y0 - e.clientY) / (e.shiftKey ? 800 : 160))) stopMod();
    });
    el.addEventListener('keydown', function (e) {
      var step = { ArrowUp: 1, ArrowRight: 1, ArrowDown: -1, ArrowLeft: -1 }[e.key];
      var idx = e.altKey && step ? knobRoutes(p.id)[0] : undefined;
      if (idx === undefined) return;
      e.stopPropagation(); e.preventDefault();
      setModAmt(modRoutes[idx].amt + step * (e.shiftKey ? 0.05 : 0.01));
    }, true);
    var stopMod = function () {
      if (!modDrag) return;
      modDrag = null; routeDrag = false;
      if (routesPending) { routesPending = false; renderRoutes(); }
    };
    el.addEventListener('pointerup', stopMod);
    el.addEventListener('pointercancel', stopMod);
    el.addEventListener('lostpointercapture', stopMod);
    el.addEventListener('pointerdown', function (e) { if (e.target.closest('.val-edit')) return; dragging = true; begin(p.id); });
    var stop = function () { if (dragging) { dragging = false; end(p.id); } };
    el.addEventListener('pointerup', stop);
    el.addEventListener('pointercancel', stop);
    el.addEventListener('lostpointercapture', stop);
    el.addEventListener('input', function () {
      var v = +el.dataset.value;
      if (dragging) set(p.id, v); else oneShot(p.id, v);
    });
    el.addEventListener('dblclick', function (e) {
      var val = $('.val', el), r = val.getBoundingClientRect();
      // Default: only a double-click on the value types; the dial resets. With "double-click types"
      // the whole knob types (Delete or Backspace still reset it).
      if (!prefs.dblType && (e.clientY < r.top - 2 || e.clientY > r.bottom + 2)) return;
      e.stopPropagation();
      editValue(el, val, p);
    }, true);
    // Optional mouse wheel: one notch = 1 % (a step on stepped parameters), Shift = 0.2 %. The
    // gesture closes after a quiet moment, so a burst of notches is one undo step.
    /** @type {number|undefined} */
    var wheelTimer;
    el.addEventListener('wheel', function (e) {
      if (!prefs.wheel || !e.deltaY) return;
      e.preventDefault();
      var stepSize = p.steps ? 1 / p.steps : (e.shiftKey ? 0.002 : 0.01);
      begin(p.id);
      set(p.id, Math.max(0, Math.min(1, p.v + (e.deltaY < 0 ? stepSize : -stepSize))));
      render(p.id);
      clearTimeout(wheelTimer);
      wheelTimer = setTimeout(function () { end(p.id); }, 250);
    }, { passive: false });
    el.addEventListener('keydown', function (e) {
      if (e.key === 'Enter' && !e.target.closest('.val-edit')) { e.preventDefault(); editValue(el, $('.val', el), p); }
      if (e.key === 'Delete' || e.key === 'Backspace') { e.preventDefault(); oneShot(p.id, p.def); render(p.id); }
    });
  }

  function editValue(el, val, p) {
    if ($('.val-edit', el)) return;
    var inp = document.createElement('input');
    inp.className = 'val-edit';
    inp.value = p.text;
    inp.setAttribute('aria-label', p.name + ' value');
    val.hidden = true;
    val.after(inp);
    inp.focus(); inp.select();
    var closed = false;
    var done = function (commit) {
      if (closed) return;
      closed = true;
      if (commit && inp.value.trim() !== '') send({ t: 'text', id: p.id, text: inp.value.trim() });
      inp.remove(); val.hidden = false; el.focus();
    };
    inp.addEventListener('keydown', function (e) {
      e.stopPropagation();
      if (e.key === 'Enter') done(true);
      if (e.key === 'Escape') done(false);
    });
    inp.addEventListener('blur', function () { done(true); });
    inp.addEventListener('pointerdown', function (e) { e.stopPropagation(); });
  }

  // ---- toggles --------------------------------------------------------------------------------
  function bindToggle(el, p) {
    el.title = p.info || p.name;
    el.addEventListener('click', function () { oneShot(p.id, p.v >= 0.5 ? 0 : 1); render(p.id); });
  }

  // ---- native dropdown selects (Engine selector, Sub shape, Noise color) ----------------------
  function bindSelect(el, p) {
    var labels = p.labels || [];
    el.title = p.info || p.name;
    el.innerHTML = '';
    labels.forEach(function (l, i) {
      var opt = document.createElement('option');
      opt.value = String(i);
      opt.textContent = l;
      el.appendChild(opt);
    });
    el.selectedIndex = Math.round(p.v * p.steps);
    el.addEventListener('change', function () {
      var idx = Math.max(0, Math.min(p.steps, el.selectedIndex));
      oneShot(p.id, p.steps ? idx / p.steps : 0);
      render(p.id);
    });
  }

  // ---- segmented choices ----------------------------------------------------------------------
  function bindSeg(el, p) {
    var labels = p.labels || [];
    el.setAttribute('role', 'radiogroup');
    if (!el.getAttribute('aria-label')) el.setAttribute('aria-label', p.name);
    el.title = p.info || p.name;
    el.innerHTML = '';
    labels.forEach(function (l, i) {
      var b = document.createElement('button');
      b.textContent = l;
      b.setAttribute('aria-pressed', String(Math.round(p.v * p.steps) === i));
      el.appendChild(b);
    });
    Schachtel.segmented(el);
    el.addEventListener('change', function (e) {
      if (!e.detail) return;
      oneShot(p.id, e.detail.index / p.steps);
    });
  }

  function placeThumb(el) {
    var on = $('button[aria-pressed="true"]', el), th = $('.seg-thumb', el);
    if (on && th) { th.style.width = on.offsetWidth + 'px'; th.style.transform = 'translateX(' + on.offsetLeft + 'px)'; }
  }

  // ---- samples & zones ------------------------------------------------------------------------
  var dropSlot = null;
  /** Convolve rack (0 main, 1/2 bus) under the pointer during a file drag, or null. @type {number|null} */
  var dropIr = null;
  /** @type {Array<{name: string, info: any, zones: any[]} | null>} */
  var sampleSlots = [null, null, null, null];
  var zonesSlot = null;
  var SVG_NS = 'http://www.w3.org/2000/svg';

  function fmtNum(n) {
    if (!n) return '0';
    return (Math.round(n * 10) / 10).toString();
  }

  function highlightZone(i) {
    $$('#zone-map .zm-rect').forEach(function (r) { r.classList.toggle('is-hi', +r.dataset.idx === i); });
    $$('#zones-tbody tr').forEach(function (tr) { tr.classList.toggle('is-hi', +tr.dataset.idx === i); });
  }

  function renderZones() {
    var box = $('#zones-box');
    if (zonesSlot === null) { box.hidden = true; return; }
    var s = sampleSlots[zonesSlot];
    if (!s || !s.zones || !s.zones.length) { closeZones(); return; }
    var zones = s.zones;
    box.style.setProperty('--sg-accent', 'var(--osc-' + (zonesSlot + 1) + ')');
    $('#zones-title').textContent = 'Osc ' + (zonesSlot + 1) + ' · ' + (zones.length === 1 ? '1 Zone' : zones.length + ' Zones');

    var svg = $('#zone-map');
    svg.innerHTML = '';
    for (var oct = 0; oct <= 10; oct++) {
      var note = oct * 12;
      if (note > 127) break;
      var gx = (note / 128) * 640;
      var line = document.createElementNS(SVG_NS, 'line');
      line.setAttribute('x1', gx.toFixed(1)); line.setAttribute('y1', '0');
      line.setAttribute('x2', gx.toFixed(1)); line.setAttribute('y2', '84');
      line.setAttribute('class', note === 60 ? 'zm-c3' : 'zm-grid');
      svg.appendChild(line);
      if (note === 36 || note === 60 || note === 84 || note === 108) {
        var lbl = document.createElementNS(SVG_NS, 'text');
        lbl.setAttribute('x', (gx + 3).toFixed(1)); lbl.setAttribute('y', '10');
        lbl.setAttribute('class', 'zm-lbl');
        lbl.textContent = 'C' + (oct - 2);
        svg.appendChild(lbl);
      }
    }
    zones.forEach(function (z, i) {
      var klo = z.keys[0], khi = z.keys[1], vlo = z.vels[0], vhi = z.vels[1];
      var x = (klo / 128) * 640, w = Math.max(3, ((khi - klo + 1) / 128) * 640);
      var y = ((127 - vhi) / 128) * 84, h = Math.max(4, ((vhi - vlo + 1) / 128) * 84);
      var rect = document.createElementNS(SVG_NS, 'rect');
      rect.setAttribute('x', x.toFixed(1)); rect.setAttribute('y', y.toFixed(1));
      rect.setAttribute('width', w.toFixed(1)); rect.setAttribute('height', h.toFixed(1));
      rect.setAttribute('class', 'zm-rect');
      /** @type {SVGElement} */ (rect).dataset.idx = String(i);
      var title = document.createElementNS(SVG_NS, 'title');
      title.textContent = z.name + ' · root ' + z.root_text + ' · keys ' + z.keys_text[0] + '–' + z.keys_text[1] + ' · vel ' + vlo + '–' + vhi;
      rect.appendChild(title);
      rect.addEventListener('pointerenter', function () { highlightZone(i); });
      rect.addEventListener('pointerleave', function () { highlightZone(-1); });
      rect.addEventListener('click', function () {
        highlightZone(i);
        var row = $('#zones-tbody tr[data-idx="' + i + '"]');
        if (row) { row.scrollIntoView({ block: 'nearest' }); var inp = $('input', row); if (inp) inp.focus(); }
      });
      svg.appendChild(rect);
      var rx = ((z.root + 0.5) / 128) * 640, ry = y + h * 0.5;
      var dot = document.createElementNS(SVG_NS, 'circle');
      dot.setAttribute('cx', rx.toFixed(1)); dot.setAttribute('cy', ry.toFixed(1)); dot.setAttribute('r', '2.5');
      dot.setAttribute('class', 'zm-root');
      svg.appendChild(dot);
    });

    var tbody = $('#zones-tbody');
    tbody.innerHTML = '';
    var slot = zonesSlot;
    function cellInput(i, field, value, cls, aria) {
      var td = document.createElement('td');
      var inp = document.createElement('input');
      if (cls) inp.className = cls;
      inp.value = value;
      inp.setAttribute('aria-label', aria);
      inp.dataset.field = field;
      var orig = value, sent = false;
      var commit = function () {
        if (sent) return;
        var v = inp.value.trim();
        if (v === '' || v === orig) { inp.value = orig; return; }
        sent = true;
        var msg = { t: 'zone', slot: slot, index: i };
        msg[field] = v;
        send(msg);
      };
      inp.addEventListener('keydown', function (e) {
        e.stopPropagation();
        if (e.key === 'Enter') { commit(); inp.blur(); }
        if (e.key === 'Escape') { sent = true; inp.value = orig; inp.blur(); }
      });
      inp.addEventListener('blur', commit);
      inp.addEventListener('focus', function () { highlightZone(i); inp.select(); });
      td.appendChild(inp);
      return td;
    }
    zones.forEach(function (z, i) {
      var tr = document.createElement('tr');
      tr.dataset.idx = String(i);
      tr.addEventListener('pointerenter', function () { highlightZone(i); });
      tr.addEventListener('pointerleave', function () { highlightZone(-1); });
      var nameTd = document.createElement('td');
      nameTd.className = 'z-name';
      nameTd.title = z.name + (z.missing ? ' (missing)' : '');
      nameTd.textContent = z.name;
      if (z.missing) {
        var miss = document.createElement('span');
        miss.className = 'z-miss';
        miss.textContent = 'missing';
        nameTd.appendChild(miss);
      }
      tr.appendChild(nameTd);
      tr.appendChild(cellInput(i, 'root', z.root_text, '', z.name + ' root note'));
      tr.appendChild(cellInput(i, 'key_lo', z.keys_text[0], '', z.name + ' low key'));
      tr.appendChild(cellInput(i, 'key_hi', z.keys_text[1], '', z.name + ' high key'));
      tr.appendChild(cellInput(i, 'vel_lo', String(z.vels[0]), 'z-vel', z.name + ' low velocity'));
      tr.appendChild(cellInput(i, 'vel_hi', String(z.vels[1]), 'z-vel', z.name + ' high velocity'));
      tr.appendChild(cellInput(i, 'tune', fmtNum(z.tune), 'z-num', z.name + ' tune cents'));
      tr.appendChild(cellInput(i, 'gain_db', fmtNum(z.gain_db), 'z-num', z.name + ' gain dB'));
      var delTd = document.createElement('td');
      var del = document.createElement('button');
      del.className = 'z-del';
      del.textContent = '×';
      del.title = 'Remove zone';
      del.setAttribute('aria-label', 'Remove ' + z.name);
      del.addEventListener('click', function () { send({ t: 'zone', slot: slot, index: i, remove: true }); });
      delTd.appendChild(del);
      tr.appendChild(delTd);
      tbody.appendChild(tr);
    });
    box.hidden = false;
  }

  // A dialog takes focus when it opens and gives it back to its opener when it closes. Buttons only:
  // a focused text field would keep the host's computer keyboard (see handBack).
  var openers = new WeakMap();
  function dialogFocus(box, first) {
    openers.set(box, document.activeElement);
    if (first) first.focus();
  }
  function dialogReturn(box) {
    var o = openers.get(box);
    if (o && o.isConnected && box.contains(document.activeElement)) o.focus();
  }

  function openZones(slot) {
    if (!sampleSlots[slot] || !sampleSlots[slot].zones || !sampleSlots[slot].zones.length) return;
    zonesSlot = slot;
    $$('.sample-zones').forEach(function (b) { b.setAttribute('aria-expanded', String(+b.closest('.sample').dataset.slot === slot)); });
    renderZones();
    dialogFocus($('#zones-box'), $('#zones-close'));
  }

  function closeZones() {
    zonesSlot = null;
    dialogReturn($('#zones-box'));
    $('#zones-box').hidden = true;
    $$('.sample-zones').forEach(function (b) { b.setAttribute('aria-expanded', 'false'); });
  }

  /** FX rack (0 main, 1/2 bus) a Convolve IR box sits in. @param {Element} box */
  function irRack(box) {
    var r = box.closest('[data-rack]');
    return r ? +(/** @type {HTMLElement} */ (r).dataset.rack || 0) : 0;
  }

  /** @param {Array<{name: string, info: string, size: number, min_phase: boolean}|null>} irs */
  function irBoxes(irs) {
    $$('.ir-box').forEach(function (box) {
      var ir = irs[irRack(box)] || null;
      $('.ir-name', box).textContent = ir ? ir.name : 'Drop impulse response';
      if (ir) box.title = ir.info;
      box.classList.toggle('has', !!ir);
      var sel = /** @type {HTMLSelectElement} */ ($('.ir-size', box));
      sel.hidden = !ir;
      if (ir) sel.value = String(ir.size);
      var min = /** @type {HTMLButtonElement} */ ($('.ir-min', box));
      min.hidden = !ir;
      var mp = !!(ir && ir.min_phase);
      min.classList.toggle('on', mp);
      min.setAttribute('aria-pressed', String(mp));
      $('.ir-clear', box).hidden = !ir;
    });
  }

  /** Show the loaded Scala tuning (name, scale description) or the empty drop hint. */
  function tuningBox(t) {
    var box = $('#tuning-box');
    if (!box) return;
    $('#tuning-name').textContent = t ? t.name : 'Drop .scl / .kbm';
    box.title = t ? (t.info || t.name) + (t.map ? ' (with keyboard map)' : '') : box.title;
    box.classList.toggle('has', !!t);
    $('#tuning-clear').hidden = !t;
  }

  function initIrBoxes() {
    var tc = $('#tuning-clear');
    if (tc) tc.addEventListener('click', function () { send({ t: 'tuning', clear: true }); });
    $$('.ir-box').forEach(function (box) {
      var rack = irRack(box);
      $('.ir-clear', box).addEventListener('click', function () { send({ t: 'ir', rack: rack, clear: true }); });
      $('.ir-size', box).addEventListener('change', function (e) {
        send({ t: 'ir', rack: rack, size: +/** @type {HTMLSelectElement} */ (e.target).value });
      });
      var min = /** @type {HTMLButtonElement} */ ($('.ir-min', box));
      min.addEventListener('click', function () {
        send({ t: 'ir', rack: rack, min_phase: !min.classList.contains('on') });
      });
    });
  }

  function samples(list) {
    sampleSlots = [list[0] || null, list[1] || null, list[2] || null, list[3] || null];
    $$('.sample').forEach(function (box) {
      var s = sampleSlots[+box.dataset.slot];
      var noise = box.dataset.slot === '3';
      $('.sample-name', box).textContent = s ? s.name : noise ? 'Drop audio' : 'Drop audio files or folder';
      box.title = s ? s.info : 'Drag WAV files or a folder from your computer onto this display.';
      box.classList.toggle('has', !!s);
      box.classList.toggle('err', false);
      $$('.sample-zones, .sample-to-wt, .sample-clear', box).forEach(function (b) { b.hidden = !s; });
    });
    fillGrXy();
    for (var s = 0; s < 3; s++) drawOscViz(s);
    drawNoise();
    if (zonesSlot !== null) renderZones();
  }

  // ---- granular X/Y pad -----------------------------------------------------------------------
  // Dragging the granular display sets Pos (X) and, if chosen, one more granular parameter (Y,
  // top = maximum). The Y choice lives in the patch (plugin message `gr-xy`).
  /** @type {(string|null)[]} */
  var grXy = [null, null, null];

  /** Fill each osc's Y-axis select with that osc's continuous granular parameters. */
  function fillGrXy() {
    $$('.gr-xy-sel').forEach(function (sel) {
      var slot = +sel.dataset.grXy, pre = 'osc' + (slot + 1) + '_gr_';
      if (!sel.options.length) {
        var opts = '<option value="">Pad Y: off</option>';
        Object.keys(params).forEach(function (id) {
          var p = params[id];
          if (id.indexOf(pre) === 0 && id !== pre + 'pos' && p.steps === null) {
            opts += '<option value="' + id + '">Pad Y: ' + p.name.replace(/^Osc \d+ (Grain )?/, '') + '</option>';
          }
        });
        sel.innerHTML = opts;
      }
      sel.value = grXy[slot] || '';
    });
  }

  function bindGrainPad() {
    $$('.gr-xy-sel').forEach(function (sel) {
      sel.addEventListener('change', function () {
        var slot = +sel.dataset.grXy;
        grXy[slot] = sel.value || null;
        send({ t: 'gr-xy', slot: slot, y: grXy[slot] });
        drawOscViz(slot);
      });
    });
    $$('.osc-viz').forEach(function (svg) {
      var slot = +svg.dataset.slot, n = slot + 1;
      /** @type {{y: (string|null)}|null} */
      var drag = null;
      /** @param {PointerEvent} e */
      var move = function (e) {
        if (!drag) return;
        var r = svg.getBoundingClientRect();
        var hasBar = !$('.sample[data-sample-vis="' + slot + '"]').hidden;
        var hh = r.height * (hasBar ? 88 / 112 : 1);
        var x = Math.max(0, Math.min(1, (e.clientX - r.left) / Math.max(1, r.width)));
        var y = Math.max(0, Math.min(1, 1 - (e.clientY - r.top) / Math.max(1, hh)));
        set('osc' + n + '_gr_pos', x);
        if (drag.y && params[drag.y]) {
          params[drag.y].v = y;
          send({ t: 'set', id: drag.y, v: y });
        }
        drawOscViz(slot);
      };
      svg.addEventListener('pointerdown', function (e) {
        if (e.button !== 0 || paramIdx('osc' + n + '_type') !== 2) return;
        drag = { y: grXy[slot] };
        begin('osc' + n + '_gr_pos');
        if (drag.y && params[drag.y]) send({ t: 'begin', id: drag.y });
        svg.setPointerCapture(e.pointerId);
        e.preventDefault();
        move(e);
      });
      svg.addEventListener('pointermove', move);
      var stop = function () {
        if (!drag) return;
        end('osc' + n + '_gr_pos');
        if (drag.y && params[drag.y]) send({ t: 'end', id: drag.y });
        drag = null;
      };
      svg.addEventListener('pointerup', stop);
      svg.addEventListener('pointercancel', stop);
    });
  }

  /**
   * Show a failed drop on the target osc's sample box (until the next drag or sample update) and
   * in the status line.
   * @param {string} text
   * @param {number|null} slot
   */
  function sampleError(text, slot) {
    $('#status').textContent = text;
    $$('.sample').forEach(function (b) { b.classList.toggle('drag', false); });
    dropSlot = null;
    if (slot === null) return;
    var box = $('.sample[data-slot="' + slot + '"]');
    if (!box) return;
    box.classList.add('err');
    box.title = text;
    $('.sample-name', box).textContent = text;
  }

  // Drop zones over a wavetable osc: where the files are released decides how they are imported.
  var WT_DROP_MODES = [
    ['auto', 'Auto', 'Frame size from the file, else one cycle per pitch period'],
    ['pitch_average', 'Pitch avg', 'One period for the whole file (steady pitch)'],
    ['pitch_follow', 'Pitch follow', 'Track the pitch through the file (vibrato, bends)'],
    ['zero_snap', 'Zero snap', 'Track the pitch, start each cycle at a zero crossing (simple sounds)'],
    ['cycles', 'Single cycles', 'Each file is one frame'],
    ['fft512', 'FFT 512', 'Spectral import, coarse (drums, speech, noise)'],
    ['fft2048', 'FFT 2048', 'Spectral import, fine'],
    ['as:1', 'Sampler', 'Load as a sample and switch to the Sampler engine'],
    ['as:2', 'Granular', 'Load as a sample and switch to the Granular engine'],
    ['as:3', 'Spectral', 'Load as a sample and switch to the Spectral engine'],
  ];
  var dropMode = null;

  /** @param {Element} viz */
  function wtDropZones(viz) {
    var box = $('.wt-drop', viz);
    if (box) return box;
    box = document.createElement('div');
    box.className = 'wt-drop';
    box.hidden = true;
    WT_DROP_MODES.forEach(function (m) {
      var z = document.createElement('div');
      z.className = 'wt-drop-zone';
      z.dataset.wtMode = m[0];
      z.textContent = m[1];
      z.title = m[2];
      box.appendChild(z);
    });
    viz.appendChild(box);
    return box;
  }

  function hideDropZones() {
    $$('.wt-drop').forEach(function (b) { b.hidden = true; });
    $$('.wt-drop-zone.on').forEach(function (z) { z.classList.remove('on'); });
  }

  function initSamples() {
    initIrBoxes();
    var over = function (e) {
      var box = e.target.closest && e.target.closest('.sample');
      var viz = e.target.closest && e.target.closest('[data-drop-slot]');
      var slot = box ? +box.dataset.slot : (viz ? +viz.dataset.dropSlot : null);
      var irBox = e.target.closest && e.target.closest('.ir-box');
      dropIr = irBox ? irRack(irBox) : null;
      $$('.ir-box').forEach(function (b) { b.classList.toggle('drag', irBox === b); });
      // A wavetable osc offers import zones; the sample box and other engines take a sample.
      var wt = !!viz && !box && slot !== null && paramIdx('osc' + (slot + 1) + '_type') === 0;
      $$('.wt-drop').forEach(function (b) { if (!wt || !viz.contains(b)) b.hidden = true; });
      dropMode = null;
      if (wt) {
        var zones = wtDropZones(viz);
        zones.hidden = false;
        var zone = e.target.closest('[data-wt-mode]');
        $$('.wt-drop-zone', zones).forEach(function (z) { z.classList.toggle('on', z === zone); });
        dropMode = zone ? zone.dataset.wtMode : 'auto';
      }
      $$('.sample').forEach(function (b) { b.classList.toggle('drag', !wt && slot !== null && +b.dataset.slot === slot); });
      if (dropSlot !== slot && $('.sample.err')) samples(sampleSlots);
      dropSlot = slot;
      e.preventDefault();
    };
    document.addEventListener('dragover', over);
    document.addEventListener('dragenter', over);
    document.addEventListener('dragleave', function (e) {
      if (!e.relatedTarget) { $$('.sample, .ir-box').forEach(function (b) { b.classList.remove('drag'); }); dropIr = null; hideDropZones(); }
    });
    document.addEventListener('drop', function (e) { e.preventDefault(); $$('.sample').forEach(function (b) { b.classList.remove('drag'); }); hideDropZones(); });
    $$('.sample-zones').forEach(function (b) {
      b.addEventListener('click', function () {
        var slot = +b.closest('.sample').dataset.slot;
        if (zonesSlot === slot) closeZones(); else openZones(slot);
      });
    });
    // Switch to Wavetable: the host cuts the slot's sample into frames (Auto) and replies with
    // `wt-switch` once the table is built; only then does the osc change engine.
    $$('.sample-to-wt').forEach(function (b) {
      b.addEventListener('click', function () {
        send({ t: 'wavetable-file', slot: +b.closest('.sample').dataset.slot, mode: 'auto', from_sample: true });
      });
    });
    $$('.sample-clear').forEach(function (b) {
      b.addEventListener('click', function () { send({ t: 'sample', slot: +b.closest('.sample').dataset.slot, clear: true }); });
    });
    $('#zones-close').addEventListener('click', closeZones);
    document.addEventListener('pointerdown', function (e) {
      var box = $('#zones-box');
      if (!box.hidden && !box.contains(e.target) && !/** @type {Element} */ (e.target).closest('.sample-zones')) closeZones();
    });
    window.addEventListener('keydown', function (e) {
      if (e.key === 'Escape' && zonesSlot !== null && !/** @type {Element} */ (e.target).closest('#zones-tbody input')) closeZones();
    });
  }

  // ---- live studio displays -------------------------------------------------------------------
  var grainSlots = [
    { active: 0, cap: 96, pts: [] },
    { active: 0, cap: 96, pts: [] },
    { active: 0, cap: 96, pts: [] },
  ];
  var spectrumSlots = [
    { active: false, bands: [] },
    { active: false, bands: [] },
    { active: false, bands: [] },
  ];

  function paramIdx(id) {
    var p = params[id];
    return p && p.steps ? Math.round(p.v * p.steps) : 0;
  }
  function paramVal(id, fallback) {
    return params[id] ? params[id].v : fallback;
  }

  function updateSampleVis(slot) {
    var n = slot + 1;
    var ty = paramIdx('osc' + n + '_type');
    var show = ty === 1
      || (ty === 2 && paramIdx('osc' + n + '_gr_src') === 0)
      || (ty === 3 && paramIdx('osc' + n + '_sp_src') === 0)
      || (ty === 4 && paramIdx('osc' + n + '_st_src') === 0);
    var box = $('.sample[data-sample-vis="' + slot + '"]');
    if (box) box.hidden = !show;
  }

  function gridSvg(w, h, cols, rows) {
    var out = '';
    for (var r = 1; r < rows; r++) {
      var y = (r / rows * h).toFixed(1);
      out += '<line class="vg" x1="0" y1="' + y + '" x2="' + w + '" y2="' + y + '"/>';
    }
    for (var c = 1; c < cols; c++) {
      var x = (c / cols * w).toFixed(1);
      out += '<line class="vg" x1="' + x + '" y1="0" x2="' + x + '" y2="' + h + '"/>';
    }
    return out;
  }

  // Sub waveform menu: [label, sub_shape, sub_shape_x]; octave menu: +4 … -4.
  var SUB_WAVES = [['Sine', 0, 0], ['Triangle', 1, 0], ['Square', 2, 0], ['Saw', 3, 0], ['Rounded Rect', 0, 1], ['Pulse', 0, 2]];
  var SUB_OCTS = [4, 3, 2, 1, 0, -1, -2, -3, -4];
  function setIdx(id, i) { var p = params[id]; if (p) oneShot(id, p.steps ? i / p.steps : 0); }
  function subWave() { var x = paramIdx('sub_shape_x'); return x ? 3 + x : paramIdx('sub_shape'); }
  function subOct() {
    var p = params.sub_oct_shift;
    var shift = p ? Math.round(p.v * p.steps) - 3 : 0;
    return Math.max(-4, Math.min(4, (paramIdx('sub_oct') ? -2 : -1) + shift));
  }
  function bindSubCombos() {
    var w = $('#sub-wave'), o = $('#sub-octave');
    if (!w || !o) return;
    w.innerHTML = SUB_WAVES.map(function (e, i) { return '<option value="' + i + '">' + e[0] + '</option>'; }).join('');
    o.innerHTML = SUB_OCTS.map(function (n) { return '<option value="' + n + '">' + (n > 0 ? '+' : '') + n + ' oct</option>'; }).join('');
    w.addEventListener('change', function () {
      var e = SUB_WAVES[w.selectedIndex];
      if (!e[2]) setIdx('sub_shape', e[1]);
      setIdx('sub_shape_x', e[2]);
      drawSub();
    });
    o.addEventListener('change', function () {
      setIdx('sub_oct', 0);
      setIdx('sub_oct_shift', SUB_OCTS[o.selectedIndex] + 1 + 3);
      drawSub();
    });
  }

  function drawSub() {
    var svg = $('#sub-viz');
    if (!svg) return;
    var shape = subWave();
    var oct = subOct();
    var w = $('#sub-wave'), o = $('#sub-octave');
    if (w && w.selectedIndex !== shape) w.selectedIndex = shape;
    if (o && o.selectedIndex !== 4 - oct) o.selectedIndex = 4 - oct;
    var names = ['Sine', 'Tri', 'Sqr', 'Saw', 'Round', 'Pulse'];
    $('#sub-lbl-shape').textContent = names[shape] || 'Sine';
    $('#sub-lbl-oct').textContent = (oct > 0 ? '+' : '') + oct + ' oct';
    var d = '';
    for (var i = 0; i <= 64; i++) {
      var t = i / 64;
      var yv = 0;
      if (shape === 0) yv = Math.sin(t * Math.PI * 2);
      else if (shape === 1) yv = t < 0.25 ? t * 4 : (t < 0.75 ? 2 - t * 4 : t * 4 - 4);
      else if (shape === 2) yv = t < 0.5 ? 0.85 : -0.85;
      else if (shape === 4) yv = Math.tanh(4 * Math.sin(t * Math.PI * 2)) / Math.tanh(4) * 0.85;
      else if (shape === 5) yv = t < 0.25 ? 0.85 : -0.28;
      else yv = (1 - 2 * t) * 0.85;
      var x = (t * 116).toFixed(1);
      var y = (56 - yv * 34).toFixed(1);
      d += (i ? ' L' : 'M') + x + ' ' + y;
    }
    svg.innerHTML = gridSvg(116, 112, 4, 4) + '<path class="v-main" d="' + d + '"/>';
  }

  function drawNoise() {
    var svg = $('#noise-viz');
    if (!svg) return;
    var color = paramIdx('noise_color');
    var tone = paramVal('noise_tone', 0.5);
    var st = paramVal('noise_stereo', 1) >= 0.5;
    var names = ['White', 'Pink', 'Brown'];
    var smp = paramVal('noise_smp', 0) >= 0.5;
    var smpName = sampleSlots[3] ? sampleSlots[3].name : '';
    $$('.noise-smp, .noise-smp-only, .sample[data-slot="3"]').forEach(function (el) { el.hidden = !smp; });
    $$('.noise-color-only').forEach(function (el) { el.hidden = smp; });
    $('#noise-lbl-st').hidden = smp;
    var colSel = $('select[data-param="noise_color"]');
    if (colSel) colSel.disabled = smp && !!smpName;
    $('#noise-lbl-color').textContent = smp ? (smpName || 'No sample: ' + (names[color] || 'White')) : (names[color] || 'White');
    $('#noise-lbl-st').textContent = smp ? 'Sample' : st ? 'Stereo' : 'Mono';
    var slope = (tone - 0.5) * 28 - color * 12;
    var d = '';
    for (var i = 0; i <= 58; i++) {
      var t = i / 58;
      var n = Math.sin(i * 12.9898 + color * 7.3) * 43758.5453;
      var r = (n - Math.floor(n)) * 2 - 1;
      var env = 28 * Math.exp(-color * 0.55 * t) * (0.55 + 0.45 * (1 - Math.abs(tone - 0.5)));
      var x = (t * 116).toFixed(1);
      var y = Math.max(16, Math.min(96, 56 + r * env)).toFixed(1);
      d += (i ? ' L' : 'M') + x + ' ' + y;
    }
    var yL = Math.max(20, Math.min(92, 56 + slope * 0.5)).toFixed(1);
    var yR = Math.max(20, Math.min(92, 56 - slope * 0.5)).toFixed(1);
    svg.innerHTML = gridSvg(116, 112, 4, 4) +
      '<line class="v-tilt" x1="0" y1="' + yL + '" x2="116" y2="' + yR + '"/>' +
      '<path class="v-main" d="' + d + '"/>';
  }

  // Analytic Basic-Shapes morph (Sine -> Triangle -> Saw -> Square) for stacked wavetable preview.
  function wtSample(pos, phase) {
    var p = Math.max(0, Math.min(1, pos)) * 3;
    var s = Math.sin(phase * Math.PI * 2);
    var tri = phase < 0.25 ? phase * 4 : (phase < 0.75 ? 2 - phase * 4 : phase * 4 - 4);
    var saw = 1 - 2 * phase;
    var sqr = phase < 0.5 ? 0.9 : -0.9;
    if (p < 1) return s + (tri - s) * p;
    if (p < 2) return tri + (saw - tri) * (p - 1);
    return saw + (sqr - saw) * (p - 2);
  }

  function cutNormToX(norm, w) {
    var hz = 20 + 19980 * Math.pow(Math.max(0, Math.min(1, norm)), 4);
    var u = Math.log(hz / 20) / Math.log(1000);
    return Math.max(0, Math.min(w, u * w));
  }

  /** @type {Array<{svg: Element, vtl: Element|null, vtr: Element|null, vbl: HTMLElement|null, vbr: HTMLElement|null, tag: Element|null, wrap: Element|null, sampleBar: HTMLElement|null}|null>} */
  var oscVizEls = [null, null, null];

  function drawOscViz(slot) {
    var els = oscVizEls[slot];
    if (!els) {
      var svg0 = $('.osc-viz[data-slot="' + slot + '"]');
      if (!svg0) return;
      els = oscVizEls[slot] = {
        svg: svg0,
        vtl: $('[data-vtl="' + slot + '"]'),
        vtr: $('[data-vtr="' + slot + '"]'),
        vbl: /** @type {HTMLElement|null} */ ($('[data-vbl="' + slot + '"]')),
        vbr: /** @type {HTMLElement|null} */ ($('[data-vbr="' + slot + '"]')),
        tag: $('[data-deck-tag="' + slot + '"]'),
        wrap: svg0.parentElement,
        sampleBar: /** @type {HTMLElement|null} */ ($('.sample[data-sample-vis="' + slot + '"]')),
      };
    }
    var svg = els.svg;
    var n = slot + 1;
    var ty = paramIdx('osc' + n + '_type');
    var vtl = els.vtl;
    var vtr = els.vtr;
    var vbl = els.vbl;
    var vbr = els.vbr;
    var tag = els.tag;
    var wrap = els.wrap;
    var W = 200, H = 112;
    var out = gridSvg(W, H, 4, 4);
    var hasSampleBar = !!(els.sampleBar && !els.sampleBar.hidden);
    var bottomPad = hasSampleBar ? 24 : 0;
    // Playheads stop short of the caption rows so they never cross the text.
    var capY0 = 22, capY1 = H - bottomPad - 22;

    if (wrap) wrap.classList.remove('is-frozen');
    if (vbl && vbl.parentElement) vbl.parentElement.style.bottom = hasSampleBar ? '25px' : '5px';
    if (vbr) vbr.style.bottom = hasSampleBar ? '25px' : '5px';

    if (ty === 0) {
      // WAVETABLE: stacked perspective frames + active bold frame + crimson playhead.
      var pos = paramVal('osc' + n + '_pos', 0);
      var uni = params['osc' + n + '_unison'] ? params['osc' + n + '_unison'].text : '1';
      if (tag) tag.textContent = 'Wavetable';
      if (vtl) vtl.textContent = 'Pos ' + Math.round(pos * 100) + ' %';
      if (vtr) vtr.textContent = (Math.round(pos * 255) + 1) + '/256';
      if (vbl) vbl.textContent = (wtNames[slot] || 'Basic Shapes');
      if (vbr) vbr.textContent = 'Uni ' + uni;
      for (var layer = 5; layer >= 0; layer--) {
        var lp = layer / 5;
        var oy = -layer * 4.5;
        var d = '';
        for (var i = 0; i <= 56; i++) {
          var t = i / 56;
          var x = (t * W).toFixed(1);
          var y = (64 + oy - wtSample(lp, t) * 24).toFixed(1);
          d += (i ? ' L' : 'M') + x + ' ' + y;
        }
        out += '<path class="v-ghost" d="' + d + '"/>';
      }
      var aoy = -pos * 22.5, ad = '';
      for (var ai = 0; ai <= 64; ai++) {
        var at = ai / 64;
        var ax = (at * W).toFixed(1);
        var ay = (64 + aoy - wtSample(pos, at) * 24).toFixed(1);
        ad += (ai ? ' L' : 'M') + ax + ' ' + ay;
      }
      var phx = (1 + pos * (W - 2)).toFixed(1);
      out += '<line class="v-playhead" x1="' + phx + '" y1="' + capY0 + '" x2="' + phx + '" y2="' + capY1 + '"/>';
      out += '<path class="v-main" d="' + ad + '"/>';
    } else if (ty === 1) {
      // SAMPLER: waveform silhouette + loop region + start cursor.
      var st = paramVal('osc' + n + '_start', 0);
      var l0 = paramVal('osc' + n + '_loop_start', 0);
      var l1 = paramVal('osc' + n + '_loop_end', 1);
      var lpMode = paramIdx('osc' + n + '_loop');
      // Ext Reverse (1) and Tailed (2, the second half looped) override the legacy menu.
      var lpExt = paramIdx('osc' + n + '_loop_ext');
      if (lpExt === 1) lpMode = 3;
      if (lpExt === 2) { lpMode = 1; l0 = 0.5; l1 = paramVal('osc' + n + '_end', 1); }
      var sm = sampleSlots[slot];
      if (tag) tag.textContent = 'Sampler';
      if (vtl) vtl.textContent = sm ? sm.name : 'No sample';
      if (vtr) vtr.textContent = ['Off', 'Fwd', 'P-P', 'Rev'][lpMode] || 'Off';
      if (vbl) vbl.textContent = 'Start ' + Math.round(st * 100) + '%';
      if (vbr) vbr.textContent = params['osc' + n + '_root'] ? 'Root ' + params['osc' + n + '_root'].text : '';
      var cy = (H - bottomPad) * 0.5;
      if (lpMode > 0 && l1 > l0) {
        out += '<rect class="v-spray" x="' + (l0 * W).toFixed(1) + '" y="0" width="' + ((l1 - l0) * W).toFixed(1) + '" height="' + (H - bottomPad) + '"/>';
      }
      var wd = 'M0 ' + cy.toFixed(1);
      for (var wi = 0; wi <= 80; wi++) {
        var wt = wi / 80;
        var amp = (sm ? 26 : 12) * Math.sin(wt * Math.PI) * (0.45 + 0.55 * Math.abs(Math.sin(wt * 23 + slot)));
        wd += ' L' + (wt * W).toFixed(1) + ' ' + (cy - amp).toFixed(1);
      }
      for (var wj = 80; wj >= 0; wj--) {
        var wt2 = wj / 80;
        var amp2 = (sm ? 26 : 12) * Math.sin(wt2 * Math.PI) * (0.45 + 0.55 * Math.abs(Math.sin(wt2 * 23 + slot)));
        wd += ' L' + (wt2 * W).toFixed(1) + ' ' + (cy + amp2).toFixed(1);
      }
      out += '<path class="v-area" d="' + wd + ' Z"/>';
      out += '<line class="v-playhead-solid" x1="' + (st * W).toFixed(1) + '" y1="' + capY0 + '" x2="' + (st * W).toFixed(1) + '" y2="' + capY1 + '"/>';
    } else if (ty === 2) {
      // GRANULAR: waveform + spray band + crimson playhead + animated grain envelopes & live dots.
      var g = grainSlots[slot] || { active: 0, cap: 96, pts: [] };
      var gpos = paramVal('osc' + n + '_gr_pos', 0.25);
      var gspr = paramVal('osc' + n + '_gr_spray', 0.05);
      var gwin = paramIdx('osc' + n + '_gr_win');
      if (tag) tag.textContent = 'Granular';
      if (vtl) vtl.textContent = 'Grain ' + (params['osc' + n + '_gr_size'] ? params['osc' + n + '_gr_size'].text : '80 ms');
      if (vtr) vtr.textContent = params['osc' + n + '_gr_density'] ? params['osc' + n + '_gr_density'].text : '20 /s';
      if (vbl) vbl.textContent = 'SPRAY ±' + Math.round(gspr * 100) + '%';
      if (vbr) vbr.textContent = g.active + ' / ' + g.cap;
      var hh = H - bottomPad;
      var mid = hh * 0.46;
      var x0 = Math.max(0, gpos - gspr * 0.5) * W;
      var x1 = Math.min(1, gpos + gspr * 0.5) * W;
      if (x1 > x0 + 1) {
        out += '<rect class="v-spray" x="' + x0.toFixed(1) + '" y="0" width="' + (x1 - x0).toFixed(1) + '" height="' + hh + '"/>';
      }
      // Synthetic waveform silhouette
      for (var xi = 0; xi < 72; xi++) {
        var u = xi / 71;
        var env = 22 * Math.sin(u * Math.PI) * (0.3 + 0.7 * Math.abs(Math.sin(u * 29 + slot * 2.1)));
        var bx = (u * W).toFixed(1);
        out += '<line class="v-ghost" style="stroke-opacity:.5" x1="' + bx + '" y1="' + (mid - env).toFixed(1) + '" x2="' + bx + '" y2="' + (mid + env).toFixed(1) + '"/>';
      }
      // Grain window arches at bottom + live active grain dots
      var pts = g.pts || [];
      var baseY = hh - 6;
      for (var gi = 0; gi < Math.min(pts.length, 16); gi++) {
        var pt = pts[gi];
        var cx = Math.max(4, Math.min(W - 4, pt[0] * W));
        var cy2 = Math.max(12, Math.min(hh - 14, (0.46 - pt[1] * 0.28) * hh));
        var a = Math.max(0, Math.min(1, pt[2]));
        var gw = 10 + a * 12;
        var gh = 6 + a * 12;
        var gd = gwin === 1
          ? ('M' + (cx - gw).toFixed(1) + ' ' + baseY + ' L' + (cx - gw * 0.45).toFixed(1) + ' ' + (baseY - gh).toFixed(1) + ' L' + (cx + gw * 0.45).toFixed(1) + ' ' + (baseY - gh).toFixed(1) + ' L' + (cx + gw).toFixed(1) + ' ' + baseY)
          : ('M' + (cx - gw).toFixed(1) + ' ' + baseY + ' Q' + cx.toFixed(1) + ' ' + (baseY - gh * 1.9).toFixed(1) + ' ' + (cx + gw).toFixed(1) + ' ' + baseY);
        out += '<path class="v-grain" d="' + gd + '" stroke-opacity="' + (0.3 + a * 0.7).toFixed(2) + '"/>';
        out += '<circle class="v-dot" cx="' + cx.toFixed(1) + '" cy="' + cy2.toFixed(1) + '" r="' + (1.6 + a * 2).toFixed(1) + '" fill-opacity="' + (0.35 + a * 0.65).toFixed(2) + '"/>';
      }
      out += '<line class="v-playhead-solid" x1="' + (gpos * W).toFixed(1) + '" y1="' + capY0 + '" x2="' + (gpos * W).toFixed(1) + '" y2="' + capY1 + '"/>';
      var yId = grXy[slot];
      if (yId && params[yId]) {
        var py = ((1 - params[yId].v) * hh).toFixed(1);
        out += '<circle class="v-dot gr-pad-dot" cx="' + (gpos * W).toFixed(1) + '" cy="' + py + '" r="4"/>';
      }
    } else if (ty === 3) {
      // SPECTRAL: crisp 64-band vertical bar spectrum (matching OSC 3 in IMG_4253.jpeg) + Lo/Hi Cut & Tilt.
      var sp = spectrumSlots[slot] || { active: false, bands: [] };
      var loV = paramVal('osc' + n + '_sp_lo_cut', 0);
      var hiV = paramVal('osc' + n + '_sp_hi_cut', 1);
      var tiltV = paramVal('osc' + n + '_sp_tilt', 0.5);
      var frozen = paramVal('osc' + n + '_sp_freeze', 0) >= 0.5;
      if (wrap) wrap.classList.toggle('is-frozen', frozen);
      if (tag) tag.textContent = frozen ? 'Spectral · Frz' : 'Spectral';
      if (vtl) vtl.textContent = frozen ? 'Frozen' : 'Spectrum';
      if (vtr) vtr.textContent = 'Tilt ' + (params['osc' + n + '_sp_tilt'] ? params['osc' + n + '_sp_tilt'].text : '0 dB');
      if (vbl) vbl.textContent = '20 Hz';
      if (vbr) vbr.textContent = '20 kHz';
      var sh = H - bottomPad;
      var loX = cutNormToX(loV, W);
      var hiX = cutNormToX(hiV, W);
      if (loV > 0.005 && loX > 1) out += '<rect class="v-cut-shade" x="0" y="0" width="' + loX.toFixed(1) + '" height="' + sh + '"/>';
      if (hiV < 0.995 && hiX < W - 1) out += '<rect class="v-cut-shade" x="' + hiX.toFixed(1) + '" y="0" width="' + (W - hiX).toFixed(1) + '" height="' + sh + '"/>';
      if (Math.abs(tiltV - 0.5) > 0.02) {
        var sl = (tiltV - 0.5) * 38;
        out += '<line class="v-tilt" x1="0" y1="' + Math.max(12, Math.min(sh - 12, sh * 0.5 + sl)).toFixed(1) + '" x2="' + W + '" y2="' + Math.max(12, Math.min(sh - 12, sh * 0.5 - sl)).toFixed(1) + '"/>';
      }
      var bands = sp.bands || [];
      if (sp.active && bands.length > 0) {
        var nb = bands.length;
        var bw = Math.max(1.5, W / nb - 0.8);
        for (var bi = 0; bi < nb; bi++) {
          var bh = (Math.max(0, Math.min(255, bands[bi])) / 255) * (sh - 26);
          if (bh < 0.8) continue;
          var bx2 = (bi / nb) * W + 0.4;
          out += '<rect class="v-bar" x="' + bx2.toFixed(1) + '" y="' + (sh - 16 - bh).toFixed(1) + '" width="' + bw.toFixed(1) + '" height="' + bh.toFixed(1) + '"/>';
        }
      }
      if (loV > 0.005 && loX > 1) out += '<line class="v-cut" x1="' + loX.toFixed(1) + '" y1="0" x2="' + loX.toFixed(1) + '" y2="' + sh + '"/>';
      if (hiV < 0.995 && hiX < W - 1) out += '<line class="v-cut" x1="' + hiX.toFixed(1) + '" y1="0" x2="' + hiX.toFixed(1) + '" y2="' + sh + '"/>';
    } else {
      // PAULSTRETCH: layered overlapping Paul-window envelopes + diffuse pad halo + Lo/Hi Cut & playhead.
      var stPos = paramVal('osc' + n + '_st_pos', 0.25);
      var stSpread = paramVal('osc' + n + '_st_spread', 0.0);
      var stHarm = paramVal('osc' + n + '_st_harm', 0.0);
      var stFrozen = paramVal('osc' + n + '_st_freeze', 0) >= 0.5;
      var stLo = paramVal('osc' + n + '_st_lo_cut', 0);
      var stHi = paramVal('osc' + n + '_st_hi_cut', 1);
      var stFactorTxt = params['osc' + n + '_st_stretch'] ? params['osc' + n + '_st_stretch'].text : '8.0x';
      var stWinTxt = params['osc' + n + '_st_win'] ? params['osc' + n + '_st_win'].text : '65536';
      if (wrap) wrap.classList.toggle('is-frozen', stFrozen);
      if (tag) tag.textContent = stFrozen ? 'Stretch · Frz' : 'Stretch';
      if (vtl) vtl.textContent = stFrozen ? 'Frozen' : ('Stretch ' + stFactorTxt);
      if (vtr) vtr.textContent = 'W ' + stWinTxt;
      if (vbl) vbl.textContent = 'Pos ' + Math.round(stPos * 100) + '%';
      if (vbr) vbr.textContent = 'Spr ' + Math.round(stSpread * 100) + '%';
      var sth = H - bottomPad;
      var sLoX = cutNormToX(stLo, W);
      var sHiX = cutNormToX(stHi, W);
      if (stLo > 0.005 && sLoX > 1) out += '<rect class="v-cut-shade" x="0" y="0" width="' + sLoX.toFixed(1) + '" height="' + sth + '"/>';
      if (stHi < 0.995 && sHiX < W - 1) out += '<rect class="v-cut-shade" x="' + sHiX.toFixed(1) + '" y="0" width="' + (W - sHiX).toFixed(1) + '" height="' + sth + '"/>';
      // 3 overlapping Paul-window envelopes showing 50% OLA diffusion.
      var cyS = sth * 0.54;
      for (var layer = 0; layer < 3; layer++) {
        var ptsTop = [];
        var ptsBot = [];
        var phaseOff = layer * 1.15 + stPos * 4.0;
        var ampLayer = (0.28 - layer * 0.05) * (sth - 22) * (1.0 + stSpread * 0.25);
        for (var xi = 0; xi <= 48; xi++) {
          var u = xi / 48;
          var px = u * W;
          var paul = Math.pow(Math.max(0, 1 - Math.pow(2 * u - 1, 2)), 1.25);
          var ripple = 0.65 + 0.35 * Math.sin(u * (8 + stHarm * 16) + phaseOff);
          var dy = paul * ripple * ampLayer;
          ptsTop.push(px.toFixed(1) + ',' + (cyS - dy).toFixed(1));
          ptsBot.unshift(px.toFixed(1) + ',' + (cyS + dy).toFixed(1));
        }
        out += '<polygon class="v-fill" points="' + ptsTop.join(' ') + ' ' + ptsBot.join(' ') + '" fill-opacity="' + (0.14 - layer * 0.03).toFixed(2) + '"/>';
        out += '<polyline class="' + (layer === 0 ? 'v-line' : 'v-ghost') + '" points="' + ptsTop.join(' ') + '"/>';
      }
      out += '<line class="v-playhead" x1="' + (stPos * W).toFixed(1) + '" y1="' + capY0 + '" x2="' + (stPos * W).toFixed(1) + '" y2="' + capY1 + '"/>';
    }
    svg.innerHTML = out;
  }

  /** Low-pass magnitude at r = f / cutoff: a resonant 2-pole section times 1-pole sections for
   * the remaining order (1 pole = plain 1-pole, resonance shown as a bump at the cutoff).
   * @param {number} r @param {number} q @param {number} poles */
  function lpMag(r, q, poles) {
    var two = 1 / Math.max(0.08, Math.sqrt(Math.pow(1 - r * r, 2) + Math.pow(r / q, 2)));
    var one = 1 / Math.sqrt(1 + r * r);
    if (poles <= 1) { // 1-pole, with a resonance bump around the cutoff for the ladder tap
      var oct = Math.log(Math.max(1e-6, r)) / Math.LN2;
      return one * (1 + Math.max(0, q - 0.707) * 0.35 * Math.exp(-oct * oct * 4));
    }
    if (poles === 2) return two;
    if (poles === 3) return two * one;
    return two / Math.sqrt(1 + Math.pow(r, 4));
  }

  // |H| of one Dual stage at r = f / fc: L low, H high, B band, P peak (lp - hp), N notch.
  // Stage 1's band/peak is normalized to unity at the centre, as in the DSP.
  function svfTapMag(tap, r, q, norm) {
    var d = Math.sqrt(Math.pow(1 - r * r, 2) + Math.pow(r / q, 2));
    if (tap === 'L') return 1 / d;
    if (tap === 'H') return r * r / d;
    if (tap === 'B') return (norm ? r / q : r) / d;
    if (tap === 'P') return (norm ? 0.5 / q : 1) * (1 + r * r) / d;
    return Math.abs(1 - r * r) / d;
  }

  function drawFilter(idx) {
    var svg = $('.flt-viz[data-flt="' + idx + '"]');
    if (!svg) return;
    var n = idx + 1;
    var ty = paramIdx('flt' + n + '_type');
    var cutNorm = paramVal('flt' + n + '_cutoff', 0.5);
    var res = paramVal('flt' + n + '_res', 0.25);
    var hz = 20 + 19980 * Math.pow(Math.max(0, Math.min(1, cutNorm)), 4);
    var cutP = params['flt' + n + '_cutoff'];
    var resP = params['flt' + n + '_res'];
    var ext = paramIdx('flt' + n + '_ext_type');
    var extP = params['flt' + n + '_ext_type'];
    var ftl = $('[data-ftl="' + idx + '"]');
    var ftr = $('[data-ftr="' + idx + '"]');
    if (ftl && cutP) ftl.textContent = cutP.text;
    if (ftr && resP) {
      var extTag = ext > 0 && extP && extP.labels && extP.labels[ext] ? extP.labels[ext] + ' · ' : '';
      ftr.textContent = extTag + 'Res ' + resP.text;
    }
    var rLbl = $('#flt2-route-lbl');
    if (rLbl) rLbl.textContent = paramIdx('flt_split') === 1 ? 'L: F1 · R: F2' : (paramIdx('flt_routing') === 1 ? 'F1 + F2' : 'F1 → F2');

    var W = 180, H = 112;
    var out = gridSvg(W, H, 3, 4);
    var cx = cutNormToX(cutNorm, W);
    out += '<line class="vp-cut" x1="' + cx.toFixed(1) + '" y1="0" x2="' + cx.toFixed(1) + '" y2="' + H + '"/>';

    // Moog, Acid and the EQ types: FAT and the slope have no effect, so dim them.
    var moog = ty === 12 || ty === 13;
    var eq = ty >= 14 && ty <= 16;
    var fatK = $('[data-param=flt' + n + '_fat]');
    var slopeL = $('[data-param=flt' + n + '_slope]');
    var gainK = $('[data-param=flt' + n + '_gain]');
    // FAT, Gain and Offset share one grid slot (EQ types show Gain, Dual shows Offset, the rest
    // FAT); Dual's Pair menu takes the Slope menu's place.
    var dual = ty === 17;
    var offK = $('[data-param=flt' + n + '_offset]');
    var pairS = $('[data-param=flt' + n + '_pair]');
    if (fatK) { fatK.classList.toggle('is-inert', moog); fatK.hidden = eq || dual; }
    if (slopeL && slopeL.parentElement) {
      slopeL.parentElement.classList.toggle('is-inert', moog || eq);
      slopeL.parentElement.hidden = dual;
    }
    if (gainK) gainK.hidden = !eq;
    if (offK) offK.hidden = !dual;
    // Per-stage saturation exists for the ladder types only (type 0, any slope).
    var stageK = $('[data-param=flt' + n + '_stage_sat]');
    if (stageK) stageK.hidden = ty !== 0;
    if (pairS && pairS.parentElement) pairS.parentElement.hidden = !dual;
    var gainDb = -24 + 48 * paramVal('flt' + n + '_gain', 0.5);
    if (moog) ty = 0; // both drawn like the 24 dB ladder

    var q = 0.707 + res * 7.5;
    // Slope (Native / 6 / 12 / 18 / 24 dB) as in the DSP's FilterType::with_slope: LP/HP families
    // take a pole count, band/notch/peak only have a steeper 24 dB form.
    var slope = paramIdx('flt' + n + '_slope');
    var nativePoles = ty === 1 || ty === 3 ? 2 : 4;
    var poles = ty <= 4 && slope >= 1 && !moog ? slope : nativePoles;
    var steep = ty >= 5 && ty <= 7 && slope === 4;
    // The 6 dB SVF forms have no resonance (the ladder keeps its pole-4 feedback).
    if (poles === 1 && ty !== 0) q = 0.5;
    var d = '';
    var steps = 90;
    for (var i = 0; i <= steps; i++) {
      var u = i / steps;
      var f = 20 * Math.pow(1000, u);
      var r = f / Math.max(20, hz);
      var mag = 1.0;
      if (ty <= 4) { // Ladder LP, SVF LP 12/24, SVF HP 12/24: order from type or slope
        var rr = ty >= 3 ? 1 / Math.max(1e-6, r) : r;
        mag = lpMag(rr, q, poles);
      } else if (ty === 5) { // SVF BP 12 (24: two stages)
        mag = (r / q) / Math.max(0.08, Math.sqrt(Math.pow(1 - r * r, 2) + Math.pow(r / q, 2)));
        if (steep) mag *= (r / 0.7) / Math.sqrt(Math.pow(1 - r * r, 2) + Math.pow(r / 0.7, 2));
      } else if (ty === 6) { // SVF Notch (24: two stages)
        mag = Math.abs(1 - r * r) / Math.max(0.08, Math.sqrt(Math.pow(1 - r * r, 2) + Math.pow(r / q, 2)));
        if (steep) mag *= Math.abs(1 - r * r) / Math.sqrt(Math.pow(1 - r * r, 2) + Math.pow(r / 0.7, 2));
      } else if (ty === 7) { // SVF Peak (24: two stages)
        mag = (1 + res * 2.5 / (1 + Math.pow((r - 1 / r) * q * 0.7, 2)));
        if (steep) mag *= (1 + res * 2.5 / (1 + Math.pow((r - 1 / r) * q * 0.7, 2)));
      } else if (ty === 8 || ty === 9) { // Comb + / -
        var phase = (f / Math.max(20, hz)) * Math.PI * 2;
        var sgn = ty === 8 ? 1 : -1;
        var fb = res * 0.85;
        mag = 1 / Math.sqrt(1 + fb * fb - 2 * sgn * fb * Math.cos(phase));
      } else if (ty === 10) { // Formant A-E-I-O-U
        var m = u * 0 + (Math.log(Math.max(20, hz) / 20) / Math.log(1000)) * 4;
        var vf = [[730, 1090, 2440], [530, 1840, 2480], [270, 2290, 3010], [570, 840, 2410], [300, 870, 2240]];
        var vi = Math.min(3, Math.floor(m)), frac = m - vi;
        mag = 0.08;
        for (var b = 0; b < 3; b++) {
          var bf = vf[vi][b] + (vf[vi + 1][b] - vf[vi][b]) * frac;
          var br = f / bf;
          mag += (1.1 - b * 0.28) / Math.sqrt(1 + Math.pow((br - 1 / br) * (4 + res * 10), 2));
        }
      } else if (ty === 17) { // Dual: two serial SVF stages, stage 2 offset in semitones
        var dq = 1 / Math.max(0.1, 2 * (1 - res));
        var dOff = -48 + 96 * paramVal('flt' + n + '_offset', 0.375);
        var dPair = ['LH', 'LB', 'LP', 'LN', 'HB', 'HP', 'HN', 'BP', 'BN', 'PP', 'PN', 'NN'][paramIdx('flt' + n + '_pair')] || 'LH';
        mag = svfTapMag(dPair[0], r, Math.min(dq, 2), true) * svfTapMag(dPair[1], r / Math.pow(2, dOff / 12), dq, false);
      } else if (eq) { // Low Shelf / High Shelf / Bell (2-pole TPT SVF, Q from Res)
        var eqQ = 0.707 * Math.pow(2, 3 * res);
        var r2 = r * r;
        var edb = ty === 16 ? gainDb / (1 + Math.pow((r - 1 / r) * eqQ, 2))
          : ty === 14 ? gainDb / (1 + r2 * r2) : gainDb * r2 * r2 / (1 + r2 * r2);
        mag = Math.pow(10, edb / 20);
      } else { // Phaser 6-stage allpass notches
        var lp = Math.atan(r) * 6;
        mag = Math.abs(Math.cos(lp)) * (0.7 + res * 0.5) + 0.12;
      }
      var db = 20 * Math.log10(Math.max(0.015, Math.min(8, mag)));
      var y = Math.max(8, Math.min(H - 12, 54 - db * 2.1));
      var x = u * W;
      d += (i ? ' L' : 'M') + x.toFixed(1) + ' ' + y.toFixed(1);
    }
    out += '<path class="v-area" style="fill:var(--sg-accent, var(--flt-1));fill-opacity:.14" d="' + d + ' L' + W + ' ' + H + ' L0 ' + H + ' Z"/>';
    out += '<path class="vp-curve" d="' + d + '"/>';
    svg.innerHTML = out;
  }

  var activeEnv = 0;
  var activeLfo = 0;
  // Custom MSEG curves and 2D paths for LFO 1..10.
  var lfoCurves = [[], [], [], [], [], [], [], [], [], []];
  var lfoPaths = [[], [], [], [], [], [], [], [], [], []];
  var velNoteCurves = { vel: [], note: [] };
  var matrixLocked = false;
  var PATH_PRESETS = {
    circle: [[0, 1], [0.71, 0.71], [1, 0], [0.71, -0.71], [0, -1], [-0.71, -0.71], [-1, 0], [-0.71, 0.71], [0, 1]],
    fig8: [[0, 0], [0.7, 0.8], [1, 0], [0.7, -0.8], [0, 0], [-0.7, 0.8], [-1, 0], [-0.7, -0.8], [0, 0]],
    diamond: [[0, 1], [1, 0], [0, -1], [-1, 0], [0, 1]],
    spiral: [[0, 0], [0.3, 0.3], [0, 0.6], [-0.6, 0], [0, -0.85], [0.9, 0], [0, 1], [0, 0]]
  };
  var DEFAULT_PATH = PATH_PRESETS.circle;
  function pathPoints() {
    var p = lfoPaths[activeLfo];
    return p && p.length >= 2 ? p : DEFAULT_PATH;
  }
  function sendPath(pts) {
    lfoPaths[activeLfo] = pts;
    send({ t: 'lfo-path', slot: activeLfo, points: pts });
    drawLfo();
  }
  var DEFAULT_MSEG = [{ x: 0, y: 0, curve: 0 }, { x: 0.5, y: 1, curve: 0 }, { x: 1, y: 0, curve: 0 }];
  var MSEG_PRESETS = {
    pluck: [{ x: 0, y: 1, curve: 0.55 }, { x: 0.35, y: 0.08, curve: 0 }, { x: 1, y: 0, curve: 0 }],
    pump: [{ x: 0, y: 0, curve: -0.5 }, { x: 0.45, y: 1, curve: 0 }, { x: 1, y: 1, curve: 0 }],
    wobble: [{ x: 0, y: 0.5, curve: -0.35 }, { x: 0.25, y: 1, curve: 0.35 }, { x: 0.5, y: 0.5, curve: -0.35 }, { x: 0.75, y: 0, curve: 0.35 }, { x: 1, y: 0.5, curve: 0 }],
    stairs: [{ x: 0, y: 0, curve: 0 }, { x: 0.249, y: 0, curve: 0 }, { x: 0.25, y: 0.33, curve: 0 }, { x: 0.499, y: 0.33, curve: 0 }, { x: 0.5, y: 0.66, curve: 0 }, { x: 0.749, y: 0.66, curve: 0 }, { x: 0.75, y: 1, curve: 0 }, { x: 1, y: 1, curve: 0 }]
  };
  function msegPoints() {
    var c = lfoCurves[activeLfo];
    return c && c.length >= 2 ? c : DEFAULT_MSEG;
  }
  // Same segment shaping as `LfoCurveLut::from_breakpoints` (t^(2^(curve*4))).
  function msegEval(pts, x) {
    if (x <= pts[0].x) return pts[0].y;
    for (var k = 0; k < pts.length - 1; k++) {
      var a = pts[k], b = pts[k + 1];
      if (x <= b.x) {
        var span = b.x - a.x, t = span > 1e-6 ? (x - a.x) / span : 1;
        var c = a.curve || 0;
        var sh = Math.abs(c) <= 1e-4 ? t : Math.pow(t, Math.pow(2, c * 4));
        return a.y + (b.y - a.y) * sh;
      }
    }
    return pts[pts.length - 1].y;
  }
  // ---- arp / sequence clips (Wave 6) ------------------------------------------------------
  /** Stored state of clips 2..12 as the host reports it. @type {boolean[]} */
  var clipUsed = [];
  /** Clip (1..12) remembered by Copy, or 0. */
  var clipSource = 0;
  /** The active clip, 1..12. */
  function activeClip() {
    var p = params.clip_active;
    return p && p.steps ? Math.round(p.v * p.steps) + 1 : 1;
  }
  function renderClips() {
    var info = $('#clip-info');
    if (!info) return;
    var c = activeClip();
    var stored = [];
    clipUsed.forEach(function (u, i) { if (u) stored.push(i + 2); });
    var editable = c >= 2;
    /** @type {HTMLButtonElement} */ ($('#clip-paste')).disabled = !editable || !clipSource || clipSource === c;
    /** @type {HTMLButtonElement} */ ($('#clip-clear')).disabled = !editable || !clipUsed[c - 2];
    drawNoteGrid();
    var withNotes = [];
    noteClips.forEach(function (n, i) { if (n.notes.length) withNotes.push(i + 1); });
    info.textContent = 'Clip ' + c + (c === 1 ? ': the Arp & Seq settings' : clipUsed[c - 2] ? ': stored' : ': empty') +
      ' · stored: ' + (stored.length ? stored.join(', ') : 'none') + (withNotes.length ? ' · notes: ' + withNotes.join(', ') : '') + (clipSource ? ' · copied: ' + clipSource : '');
  }
  /** Note clips of slots 1..12 as the host reports them. @type {Array<{len: number, notes: number[][], chord?: boolean, strums?: number[][]}>} */
  var noteClips = [];
  var NC_STEP = 0.25;
  /** @returns {{len: number, notes: number[][], chord?: boolean, strums?: number[][]}} */
  function activeNoteClip() {
    return noteClips[activeClip() - 1] || { len: 4, notes: [], chord: false, strums: [] };
  }
  /**
   * @param {number} len
   * @param {number[][]} notes
   * @param {{chord?: boolean, strums?: number[][]}} [extra] sent as is; left out, the host keeps the clip's own
   */
  function sendNoteClip(len, notes, extra) {
    var m = { t: 'note-clip', slot: activeClip(), len: len, notes: notes };
    if (extra) Object.assign(m, extra);
    send(m);
  }
  /** Strum direction at a step of the active note clip: 0 none, 1 up, 2 down. @param {number} start */
  function strumAt(start) {
    var hit = (activeNoteClip().strums || []).find(function (a) { return start >= a[0] - 1e-6 && start < a[0] + a[1] - 1e-6; });
    return hit ? hit[2] : 0;
  }
  function drawStrumLane() {
    var svg = $('#nc-strum');
    if (!svg) return;
    var nc = activeNoteClip();
    var cols = Math.round(nc.len / NC_STEP), cw = 320 / cols, out = '';
    for (var c = 0; c < cols; c++) {
      var d = strumAt(c * NC_STEP);
      out += '<rect x="' + (c * cw + 0.5).toFixed(1) + '" y="0.5" width="' + (cw - 1).toFixed(1) + '" height="15" fill="' + (d ? 'var(--mod)' : 'var(--line)') +
        '" opacity="' + (d ? 1 : 0.5) + '" data-c="' + c + '"/>';
      if (d) out += '<text x="' + ((c + 0.5) * cw).toFixed(1) + '" y="12" font-size="10" text-anchor="middle" fill="var(--bg)" pointer-events="none">' + (d === 1 ? '\u25B2' : '\u25BC') + '</text>';
    }
    svg.innerHTML = out;
    var chord = $('#nc-chord');
    if (chord) {
      chord.setAttribute('aria-pressed', nc.chord ? 'true' : 'false');
      chord.classList.toggle('on', !!nc.chord);
    }
  }
  function drawNoteGrid() {
    var svg = $('#nc-grid');
    if (!svg) return;
    var nc = activeNoteClip();
    var cols = Math.round(nc.len / NC_STEP);
    var maxKey = 7;
    nc.notes.forEach(function (n) { maxKey = Math.max(maxKey, n[2]); });
    var rows = Math.min(16, maxKey + 1);
    var W = 320, cw = W / cols, rh = 96 / rows;
    var out = '';
    for (var r = 0; r < rows; r++) {
      for (var c = 0; c < cols; c++) {
        out += '<rect x="' + (c * cw + 0.5).toFixed(1) + '" y="' + ((rows - 1 - r) * rh + 0.5).toFixed(1) + '" width="' + (cw - 1).toFixed(1) +
          '" height="' + (rh - 1).toFixed(1) + '" fill="var(--line)" opacity="' + (c % 4 === 0 ? 0.9 : 0.5) + '" data-c="' + c + '" data-r="' + r + '"/>';
      }
    }
    nc.notes.forEach(function (n) {
      if (n[2] >= rows) return;
      out += '<rect x="' + (n[0] / NC_STEP * cw + 0.5).toFixed(1) + '" y="' + ((rows - 1 - n[2]) * rh + 0.5).toFixed(1) + '" width="' +
        Math.max(2, n[1] / NC_STEP * cw - 1).toFixed(1) + '" height="' + (rh - 1).toFixed(1) + '" fill="var(--mod)" pointer-events="none"/>';
    });
    svg.innerHTML = out;
    var sel = /** @type {HTMLSelectElement} */ ($('#nc-len'));
    if (sel) sel.value = String(nc.len);
    drawStrumLane();
  }
  function bindNoteGrid() {
    var svg = $('#nc-grid'), sel = $('#nc-len'), clr = $('#nc-clear');
    if (!svg || !sel || !clr) return;
    svg.addEventListener('click', function (e) {
      var t = /** @type {Element} */ (e.target);
      if (!t.hasAttribute || !t.hasAttribute('data-c')) return;
      var start = +(t.getAttribute('data-c') || 0) * NC_STEP, key = +(t.getAttribute('data-r') || 0);
      var nc = activeNoteClip();
      var hit = nc.notes.findIndex(function (n) { return n[2] === key && start >= n[0] - 1e-6 && start < n[0] + n[1] - 1e-6; });
      var notes = nc.notes.map(function (n) { return n.slice(); });
      if (hit >= 0) notes.splice(hit, 1);
      else notes.push([start, NC_STEP, key, 100, 0]);
      sendNoteClip(nc.len, notes);
    });
    sel.addEventListener('change', function () {
      var nc = activeNoteClip(), len = +/** @type {HTMLSelectElement} */ (sel).value;
      sendNoteClip(len, nc.notes.filter(function (n) { return n[0] < len; }));
    });
    clr.addEventListener('click', function () { sendNoteClip(activeNoteClip().len, []); });
    var chordBtn = $('#nc-chord'), strum = $('#nc-strum');
    if (chordBtn) {
      chordBtn.addEventListener('click', function () {
        var nc = activeNoteClip();
        sendNoteClip(nc.len, nc.notes, { chord: !nc.chord });
      });
    }
    if (strum) {
      strum.addEventListener('click', function (e) {
        var t = /** @type {Element} */ (e.target);
        if (!t.hasAttribute || !t.hasAttribute('data-c')) return;
        var start = +(t.getAttribute('data-c') || 0) * NC_STEP;
        var nc = activeNoteClip();
        // Each step is its own area of one step; a click cycles none -> up -> down -> none.
        var next = (strumAt(start) + 1) % 3;
        var areas = (nc.strums || []).filter(function (a) { return !(start >= a[0] - 1e-6 && start < a[0] + a[1] - 1e-6); });
        if (next) areas.push([start, NC_STEP, next]);
        sendNoteClip(nc.len, nc.notes, { strums: areas.slice(0, 16) });
      });
    }
    drawNoteGrid();
  }
  function bindClips() {
    var copy = $('#clip-copy'), paste = $('#clip-paste'), clr = $('#clip-clear');
    if (!copy || !paste || !clr) return;
    copy.addEventListener('click', function () { clipSource = activeClip(); renderClips(); });
    paste.addEventListener('click', function () {
      if (clipSource && activeClip() >= 2) send({ t: 'clip', op: 'copy', from: clipSource, to: activeClip() });
    });
    clr.addEventListener('click', function () {
      if (activeClip() >= 2) send({ t: 'clip', op: 'clear', to: activeClip() });
    });
    renderClips();
    bindNoteGrid();
  }
  bindClips();
  function sendCurve(pts) {
    lfoCurves[activeLfo] = pts;
    send({ t: 'lfo-curve', slot: activeLfo, points: pts });
    drawLfo();
  }
  var modRoutes = [];
  /** @type {{sources: Array<{i: number, label: string}>, targets: Array<{i: number, label: string, param: string, grp: string, p?: any}>, curves: any[]}} */
  var modMeta = { sources: [], targets: [], curves: [] };

  function envPrefix(idx) { return idx === 0 ? 'amp_' : ('env' + (idx + 1) + '_'); }

  function drawEnv() {
    var pre = envPrefix(activeEnv);
    var ePre = 'env' + (activeEnv + 1) + '_';
    var v = function (id) { return params[id] ? params[id].v : 0; };
    var dly = v(ePre + 'delay') * 24, a = 12 + v(pre + 'attack') * 54, hld = 10 + v(ePre + 'hold') * 24; // +10 keeps the hold handle apart from the attack handle
    var d = 14 + v(pre + 'decay') * 60, r = 14 + v(pre + 'release') * 60;
    var s = v(pre + 'sustain');
    var ac = -1 + 2 * (params[ePre + 'atk_curve'] ? params[ePre + 'atk_curve'].v : 0.5);
    var dc = -1 + 2 * (params[ePre + 'dec_curve'] ? params[ePre + 'dec_curve'].v : 0.5);
    var rc = -1 + 2 * (params[ePre + 'rel_curve'] ? params[ePre + 'rel_curve'].v : 0.5);
    var segCurve = function (t, c) { return Math.abs(c) <= 0.02 ? t : Math.pow(t, Math.pow(2, c * 2.5)); };
    var susW = 30; // fixed, so each time handle stays under the pointer while dragged
    var y = function (l) { return 110 - l * 80; }; // peak stays below the title
    var x0 = 4 + dly, x1 = x0 + a, x2 = x1 + hld, x3 = x2 + d, x4 = x3 + susW, x5 = x4 + r;
    var ys = y(s);
    var line = 'M4 110 L' + x0.toFixed(1) + ' 110';
    for (var i = 1; i <= 12; i++) {
      var t = i / 12;
      line += ' L' + (x0 + (x1 - x0) * t).toFixed(1) + ' ' + y(segCurve(t, ac)).toFixed(1);
    }
    line += ' L' + x2.toFixed(1) + ' ' + y(1);
    for (var j = 1; j <= 12; j++) {
      var td = j / 12;
      line += ' L' + (x2 + (x3 - x2) * td).toFixed(1) + ' ' + y(1 - (1 - s) * segCurve(td, dc)).toFixed(1);
    }
    line += ' L' + x4.toFixed(1) + ' ' + ys.toFixed(1);
    for (var k = 1; k <= 12; k++) {
      var tr = k / 12;
      line += ' L' + (x4 + (x5 - x4) * tr).toFixed(1) + ' ' + y(s * (1 - segCurve(tr, rc))).toFixed(1);
    }
    $('#env-path').setAttribute('d', line);
    $('#env-fill').setAttribute('d', line + ' L4 110 Z');
    var nodes = $('#env-nodes');
    if (nodes) {
      // Handle: x, y, parameter moved sideways, its width in graph units, parameter moved up/down.
      var out = '';
      var handle = function (x, hy, idX, span, idY, curve) {
        var at = ' x="' + (x - 5).toFixed(1) + '" y="' + (hy - 8).toFixed(1) + '" width="10" height="16"';
        out += '<g class="env-handle" data-x="' + idX + '" data-span="' + span + '" data-y="' + idY + '" data-curve="' + curve + '"' +
          ' style="cursor:' + (idX && idY ? 'move' : (idX ? 'ew-resize' : 'ns-resize')) + '">' +
          '<rect class="env-hit"' + at + '/><rect class="env-node' + (curve ? ' env-bend' : '') + '" x="' + (x - 3).toFixed(1) +
          '" y="' + (hy - 3).toFixed(1) + '" width="6" height="6"/></g>';
      };
      handle((x0 + x1) / 2, y(segCurve(0.5, ac)), '', 0, '', ePre + 'atk_curve');
      handle((x2 + x3) / 2, y(1 - (1 - s) * segCurve(0.5, dc)), '', 0, '', ePre + 'dec_curve');
      handle((x4 + x5) / 2, y(s * (1 - segCurve(0.5, rc))), '', 0, '', ePre + 'rel_curve');
      handle(x0, 110, ePre + 'delay', 24, '', '');
      handle(x1, y(1), pre + 'attack', 54, '', '');
      handle(x2, y(1), ePre + 'hold', 24, '', '');
      handle(x3, ys, pre + 'decay', 60, pre + 'sustain', '');
      handle(x4, ys, '', 0, pre + 'sustain', '');
      handle(x5, 110, pre + 'release', 60, '', '');
      nodes.innerHTML = out;
    }
    var titleEl = $('#env-title');
    if (titleEl) titleEl.textContent = activeEnv === 0 ? 'Env 1 · Amp' : ('Env ' + (activeEnv + 1) + ' · Mod');
    var tot = $('#env-total');
    var pa = params[pre + 'attack'], pr = params[pre + 'release'];
    if (tot && pa && pr) tot.textContent = pa.text + ' · ' + pr.text;
  }

  // Drag the handles in the envelope graph; Shift = fine, double-click = default.
  function initEnvDrag() {
    var svg = $('#env-svg');
    if (!svg) return;
    /** @type {{h: DOMStringMap, x: number, y: number, v: Object<string, number>, open: Object<string, boolean>}|null} */
    var drag = null;
    var move = function (id, val) {
      val = Math.max(0, Math.min(1, val));
      if (!drag || !params[id] || val === params[id].v) return;
      if (!drag.open[id]) { drag.open[id] = true; send({ t: 'begin', id: id }); }
      set(id, val);
      render(id);
    };
    var stop = function () {
      if (!drag) return;
      Object.keys(drag.open).forEach(function (id) { send({ t: 'end', id: id }); });
      drag = null;
    };
    var handleAt = function (e) { var el = e.target instanceof Element ? e.target.closest('.env-handle') : null; return el instanceof SVGElement ? el.dataset : null; };
    svg.addEventListener('pointerdown', function (e) {
      var h = handleAt(e);
      if (!h || e.button !== 0) return;
      e.preventDefault();
      stop();
      var d = { h: h, x: e.clientX, y: e.clientY, v: {}, open: {} };
      drag = d;
      [h.x, h.y, h.curve].forEach(function (id) { if (id && params[id]) d.v[id] = params[id].v; });
      svg.setPointerCapture(e.pointerId);
    });
    svg.addEventListener('pointermove', function (e) {
      if (!drag) return;
      var h = drag.h, box = svg.getBoundingClientRect(), fine = e.shiftKey ? 0.2 : 1;
      var dx = (e.clientX - drag.x) * fine, dy = (e.clientY - drag.y) * fine;
      if (h.x) move(h.x, drag.v[h.x] + dx * svg.viewBox.baseVal.width / box.width / +(h.span || 1));
      if (h.y) move(h.y, drag.v[h.y] - dy * 120 / box.height / 80);
      if (h.curve) move(h.curve, drag.v[h.curve] + dy / 120);
    });
    svg.addEventListener('pointerup', stop);
    svg.addEventListener('pointercancel', stop);
    svg.addEventListener('lostpointercapture', stop);
    svg.addEventListener('dblclick', function (e) {
      // Pointer capture retargets the event to the svg, so look the handle up by position.
      var el = document.elementFromPoint(e.clientX, e.clientY);
      var g = el && el.closest('.env-handle');
      if (!(g instanceof SVGElement)) return;
      var h = g.dataset;
      [h.x, h.y, h.curve].forEach(function (id) { if (params[id]) { oneShot(id, params[id].def); render(id); } });
    });
  }

  function drawLfo() {
    var path = $('#lfo-path');
    if (!path) return;
    var n = activeLfo + 1;
    var shape = paramIdx('lfo' + n + '_shape');
    var extShape = paramIdx('lfo' + n + '_ext_shape');
    var dir = paramIdx('lfo' + n + '_dir');
    var mode = paramIdx('lfo' + n + '_mode');
    var sync = paramVal('lfo' + n + '_sync', 0) >= 0.5;
    var phs = paramVal('lfo' + n + '_phase', 0);
    var rise = paramVal('lfo' + n + '_rise', 0);
    var shapeNames = ['Sine', 'Tri', 'Saw', 'Square', 'S&H', 'Rnd', 'Chaos', 'Custom'];
    var modeNames = ['Free', 'Retrig', 'Env'];
    var tEl = $('#lfo-title'), sEl = $('#lfo-shape-lbl'), rEl = $('#lfo-rate-lbl'), mEl = $('#lfo-mode-lbl');
    if (tEl) tEl.textContent = 'LFO ' + n;
    if (sEl) sEl.textContent = extShape === 1 ? 'Rössler' : (extShape === 2 ? 'Path XY' : (shapeNames[shape] || 'Sine'));
    if (mEl) mEl.textContent = modeNames[mode] || 'Retrig';
    if (rEl) {
      var rp = params['lfo' + n + '_rate'];
      var dp = params['lfo' + n + '_div'];
      rEl.textContent = sync && dp ? (dp.text + ' SYNC') : (rp ? rp.text : '1.00 Hz');
    }
    var W = 220, H = 120, steps = 88, cycles = mode === 2 ? 1 : prefs.lfoCycles, d = '';
    var svg = $('#lfo-svg'), nodesEl = $('#lfo-nodes'), bar = $('#mseg-bar'), pathBar = $('#path-bar');
    var custom = extShape === 0 && shape === 7;
    var isPath = extShape === 2;
    if (svg) svg.classList.toggle('is-mseg', custom || isPath);
    if (bar) bar.hidden = !custom;
    if (pathBar) pathBar.hidden = !isPath;
    if (nodesEl) nodesEl.innerHTML = '';
    if (isPath) {
      var ppts = pathPoints(), pd = '';
      for (var pi = 0; pi < ppts.length; pi++) {
        var ppx = W * 0.5 + ppts[pi][0] * (W * 0.42);
        var ppy = H * 0.5 - ppts[pi][1] * (H * 0.42);
        pd += (pi ? ' L' : 'M') + ppx.toFixed(1) + ' ' + ppy.toFixed(1);
      }
      path.setAttribute('d', pd);
      if (nodesEl) {
        var pnOut = '';
        for (var pq = 0; pq < ppts.length; pq++) {
          var qx = W * 0.5 + ppts[pq][0] * (W * 0.42), qy = H * 0.5 - ppts[pq][1] * (H * 0.42);
          pnOut += '<rect class="mseg-node" data-pnode="' + pq + '" x="' + (qx - 3.5).toFixed(1) + '" y="' + (qy - 3.5).toFixed(1) + '" width="7" height="7"/>';
        }
        nodesEl.innerHTML = pnOut;
      }
      return;
    }
    if (extShape === 1) {
      // Parametric Rössler attractor orbit preview.
      var rx = 0.2, ry = 0.0, rz = 0.0, rd = '', dtR = 0.04;
      for (var ri = 0; ri <= 240; ri++) {
        var dx = -ry - rz, dy = rx + 0.2 * ry, dz = 0.2 + rz * (rx - 5.7);
        rx += dx * dtR; ry += dy * dtR; rz += dz * dtR;
        var sx = Math.max(-1, Math.min(1, rx / 11)), sy = Math.max(-1, Math.min(1, ry / 11));
        var pxR = W * 0.5 + sx * (W * 0.44), pyR = H * 0.5 - sy * (H * 0.42);
        rd += (ri ? ' L' : 'M') + pxR.toFixed(1) + ' ' + pyR.toFixed(1);
      }
      path.setAttribute('d', rd);
      return;
    }
    if (custom) {
      // One cycle across the display so every node is editable.
      var pts = msegPoints(), dd = '';
      for (var j = 0; j <= 176; j++) {
        var ux = j / 176;
        dd += (j ? ' L' : 'M') + (ux * W).toFixed(1) + ' ' + (H - 8 - msegEval(pts, ux) * (H - 16)).toFixed(1);
      }
      path.setAttribute('d', dd);
      if (nodesEl) {
        var out = '';
        for (var q = 0; q < pts.length; q++) {
          var nx = pts[q].x * W, ny = H - 8 - pts[q].y * (H - 16);
          if (q < pts.length - 1) {
            var mx = (pts[q].x + pts[q + 1].x) / 2;
            out += '<circle class="mseg-handle" data-seg="' + q + '" cx="' + (mx * W).toFixed(1) + '" cy="' + (H - 8 - msegEval(pts, mx) * (H - 16)).toFixed(1) + '" r="3"/>';
          }
          out += '<rect class="mseg-node" data-node="' + q + '" x="' + (nx - 3.5).toFixed(1) + '" y="' + (ny - 3.5).toFixed(1) + '" width="7" height="7"/>';
        }
        nodesEl.innerHTML = out;
      }
      return;
    }
    var shVals = [0.65, -0.45, 0.85, -0.2, 0.3, -0.8, 0.5, -0.1, 0.7];
    for (var i = 0; i <= steps; i++) {
      var u = i / steps;
      var phi = (u * cycles + phs) % 1;
      if (dir === 1) phi = 1 - phi;
      else if (dir === 2) phi = phi < 0.5 ? phi * 2 : (1 - phi) * 2;
      var yv = 0;
      if (shape === 0) yv = Math.sin(phi * Math.PI * 2);
      else if (shape === 1) { var t = (phi + 0.25) % 1; yv = 4 * Math.abs(t - 0.5) - 1; }
      else if (shape === 2) yv = 2 * phi - 1;
      else if (shape === 3) yv = phi < 0.5 ? 1 : -1;
      else if (shape === 4) yv = shVals[Math.floor(u * 8) % shVals.length];
      else if (shape === 5) {
        var idx = u * 6, i0 = Math.floor(idx), f = idx - i0;
        var v0 = shVals[i0 % shVals.length], v1 = shVals[(i0 + 1) % shVals.length];
        var sf = f * f * (3 - 2 * f);
        yv = v0 + (v1 - v0) * sf;
      } else {
        yv = Math.sin(u * 13.7 + phs * 6.28) * 0.65 + Math.cos(u * 29.3) * 0.35;
      }
      var envG = rise > 0.01 ? Math.min(1, u / (rise * 0.85 + 0.05)) : 1;
      var py = H * 0.5 - yv * envG * 46;
      d += (i ? ' L' : 'M') + (u * W).toFixed(1) + ' ' + py.toFixed(1);
    }
    path.setAttribute('d', d);
  }

  function groupVar(grp) {
    if (grp === 'osc1') return 'var(--osc-1)';
    if (grp === 'osc2') return 'var(--osc-2)';
    if (grp === 'osc3') return 'var(--osc-3)';
    if (grp === 'sub') return 'var(--sub)';
    if (grp === 'flt') return 'var(--flt-1)';
    return 'var(--mod)';
  }

  // Mod-source family colour, from the source's label (ENV n, LFO n, Mn, SEQ n, the rest =
  // performance: velocity, note, random, wheel, CC, bend, MPE). `Off` gets no colour.
  function srcVar(srcIndex) {
    var o = (modMeta.sources || []).filter(function (s) { return s.i === srcIndex; })[0];
    var l = o ? o.label : 'Off';
    if (l === 'Off') return '';
    if (/^ENV/.test(l)) return 'var(--src-env)';
    if (/^LFO/.test(l)) return 'var(--src-lfo)';
    if (/^M\d/.test(l)) return 'var(--src-macro)';
    if (/^SEQ/.test(l)) return 'var(--src-seq)';
    return 'var(--src-perf)';
  }
  // A source select carries its family as a bar on its left edge.
  function markSource(sel) {
    var c = srcVar(+sel.value);
    sel.style.boxShadow = c ? 'inset 3px 0 0 ' + c : '';
    sel.classList.add('mx-src');
  }

  // Bipolar route amount: drag sideways (Shift = fine), double-click resets. `out` shows the value.
  // The host echoes the route list on every change; rebuilding the rows mid-drag would drop the
  // pointer capture, so an amount drag holds the rebuild until release.
  var routeDrag = false, routesPending = false;
  // Keyboard side of a route bar: arrows (Shift = coarse, as on knobs), Home/End, Delete resets.
  function barSlider(bar, key, label, min, reset, get, put) {
    bar.dataset.bar = key;
    bar.tabIndex = 0;
    bar.setAttribute('role', 'slider');
    bar.setAttribute('aria-label', label);
    bar.setAttribute('aria-valuemin', String(min * 100));
    bar.setAttribute('aria-valuemax', '100');
    if (matrixLocked) bar.setAttribute('aria-disabled', 'true');
    bar.addEventListener('keydown', function (e) {
      var s = e.shiftKey ? 0.05 : 0.01;
      var v = { ArrowUp: get() + s, ArrowRight: get() + s, ArrowDown: get() - s, ArrowLeft: get() - s,
        PageUp: get() + 0.1, PageDown: get() - 0.1, Home: min, End: 1, Delete: reset, Backspace: reset }[e.key];
      if (v === undefined) return;
      e.preventDefault();
      if (!matrixLocked) put(Math.round(Math.max(min, Math.min(1, v)) * 1000) / 1000);
    });
  }
  function barValue(bar, v) {
    bar.setAttribute('aria-valuenow', String(Math.round(v * 100)));
    bar.setAttribute('aria-valuetext', Math.round(v * 100) + ' %');
  }

  function amountBar(r, idx, out) {
    var bar = document.createElement('span');
    bar.className = 'mx-bar';
    bar.title = Math.round(r.amt * 100) + ' % (drag or double-click)';
    var fill = document.createElement('b');
    var setBar = function (a) {
      var pct = Math.abs(a) * 50;
      fill.style.width = pct.toFixed(1) + '%';
      fill.style.left = (a >= 0 ? 50 : 50 - pct).toFixed(1) + '%';
      bar.title = Math.round(a * 100) + ' %';
      if (out) out.textContent = Math.round(a * 100) + ' %';
      barValue(bar, a);
    };
    var put = function (a) {
      r.amt = a;
      setBar(a);
      send({ t: 'route', op: 'set', index: idx, amt: a });
      var tp = ((modMeta.targets || [])[r.dst] || {}).param;
      if (tp && controls[tp]) renderKnobMods(tp);
    };
    barSlider(bar, 'amt' + idx, 'Route ' + (idx + 1) + ' amount', -1, 0, function () { return r.amt; }, put);
    setBar(r.amt);
    bar.appendChild(fill);
    var drag = false, x0 = 0, a0 = r.amt;
    bar.addEventListener('pointerdown', function (e) {
      if (matrixLocked) return;
      bar.setPointerCapture(e.pointerId);
      drag = true; routeDrag = true; x0 = e.clientX; a0 = r.amt;
    });
    bar.addEventListener('pointermove', function (e) {
      if (!drag) return;
      var na = Math.max(-1, Math.min(1, a0 + (e.clientX - x0) / (e.shiftKey ? 240 : 60)));
      put(+na.toFixed(3));
    });
    var stopBar = function () {
      if (!drag) return;
      drag = false; routeDrag = false;
      if (routesPending) { routesPending = false; renderRoutes(); }
    };
    bar.addEventListener('pointerup', stopBar);
    bar.addEventListener('pointercancel', stopBar);
    bar.addEventListener('lostpointercapture', stopBar);
    bar.addEventListener('dblclick', function () { if (!matrixLocked) put(0); });
    return bar;
  }

  // The host echoes every edit and the rows are rebuilt: keep the keyboard on the same bar.
  function renderRoutes() {
    var had = /** @type {HTMLElement} */ (document.activeElement);
    var key = had && had.dataset.bar;
    renderBay(); renderMatrixPage(); renderSourceCounts(); renderKnobMods();
    if (!key) return;
    var next = $$('[data-bar="' + key + '"]').filter(function (b) { return b.offsetParent; })[0];
    if (next) next.focus();
  }

  // Mod rings: each knob shows the summed amount of the live routes into its parameter.
  // ponytail: amount is drawn as a share of the knob's travel, not converted to the target's units.
  /** @param {string} id @returns {number[]} indices of the live routes into this parameter */
  function knobRoutes(id) {
    var out = [];
    modRoutes.forEach(function (r, i) {
      var t = (modMeta.targets || [])[r.dst];
      if (t && t.param === id && r.src && !r.muted) out.push(i);
    });
    return out;
  }
  /** @param {string} [only] redraw just this parameter's knobs */
  function renderKnobMods(only) {
    (only ? [only] : Object.keys(controls)).forEach(function (id) {
      var sum = knobRoutes(id).reduce(function (s, i) { return s + modRoutes[i].amt; }, 0);
      controls[id].forEach(function (el) {
        if (!el.hasAttribute('data-knob')) return;
        if (sum) el.dataset.mod = String(sum); else el.removeAttribute('data-mod');
        Schachtel.knob(el);
      });
    });
  }

  // How many routes each env / LFO / macro / CC feeds: a small number on its tab or knob.
  function renderSourceCounts() {
    var byIndex = {};
    (modMeta.sources || []).forEach(function (o) { byIndex[o.i] = o.label; });
    var counts = {};
    modRoutes.forEach(function (r) {
      var l = byIndex[r.src];
      if (l) counts[l] = (counts[l] || 0) + 1;
    });
    var mark = function (el, label) {
      if (!el) return;
      var n = counts[label] || 0;
      if (n) {
        el.dataset.rc = n;
        el.style.setProperty('--rc', '"' + n + '"');
        el.title = label + ' · ' + n + (n === 1 ? ' route' : ' routes');
      } else {
        el.removeAttribute('data-rc');
        el.style.removeProperty('--rc');
        el.removeAttribute('title');
      }
    };
    $$('[data-env-tab]').forEach(function (b) { mark(b, 'ENV ' + (+b.dataset.envTab + 1)); });
    $$('[data-lfo-tab]').forEach(function (b) { mark(b, 'LFO ' + (+b.dataset.lfoTab + 1)); });
    for (var i = 1; i <= 8; i++) mark($('.bay-macros [data-param=macro_' + i + ']'), 'M' + i);
    ['A', 'B', 'C', 'D'].forEach(function (c, i) {
      mark($('.bay-macros [data-param=cc' + (i + 1) + '_num]'), 'CC ' + c);
    });
  }

  function renderBay() {
    var box = $('#mx-rows');
    var cnt = $('#mx-count');
    if (cnt) cnt.textContent = modRoutes.length + '/64';
    if (!box) return;
    box.innerHTML = '';
    if (!modRoutes.length) {
      var emp = document.createElement('div');
      emp.className = 'mx-empty';
      emp.textContent = 'No routes · click + to add';
      box.appendChild(emp);
      return;
    }
    modRoutes.forEach(function (r, idx) {
      var row = document.createElement('div');
      row.className = 'mx-row';

      var selSrc = document.createElement('select');
      selSrc.className = 'mx-sel';
      selSrc.setAttribute('aria-label', 'Route ' + (idx + 1) + ' source');
      (modMeta.sources || []).forEach(function (o) {
        var opt = document.createElement('option');
        opt.value = String(o.i); opt.textContent = o.label;
        if (o.i === r.src) opt.selected = true;
        selSrc.appendChild(opt);
      });
      markSource(selSrc);
      selSrc.disabled = matrixLocked;
      selSrc.addEventListener('change', function () {
        if (!matrixLocked) send({ t: 'route', op: 'set', index: idx, src: +selSrc.value });
      });

      var destWrap = document.createElement('span');
      destWrap.className = 'mx-dest-wrap';
      var dot = document.createElement('i');
      dot.className = 'sq';
      var tgtObj = (modMeta.targets || [])[r.dst] || { grp: 'mod' };
      dot.style.background = groupVar(tgtObj.grp);
      var selDst = document.createElement('select');
      selDst.className = 'mx-sel';
      selDst.setAttribute('aria-label', 'Route ' + (idx + 1) + ' target');
      (modMeta.targets || []).forEach(function (o) {
        var opt = document.createElement('option');
        opt.value = String(o.i); opt.textContent = o.label;
        if (o.i === r.dst) opt.selected = true;
        selDst.appendChild(opt);
      });
      selDst.disabled = matrixLocked;
      selDst.addEventListener('change', function () {
        if (!matrixLocked) send({ t: 'route', op: 'set', index: idx, dst: +selDst.value });
      });
      destWrap.appendChild(dot);
      destWrap.appendChild(selDst);

      var bar = amountBar(r, idx);

      var del = document.createElement('button');
      del.className = 'mx-del';
      del.textContent = '×';
      del.title = 'Remove route';
      del.disabled = matrixLocked;
      del.addEventListener('click', function () {
        if (!matrixLocked) send({ t: 'route', op: 'del', index: idx });
      });

      row.appendChild(selSrc);
      row.appendChild(destWrap);
      row.appendChild(bar);
      row.appendChild(del);
      box.appendChild(row);
    });
  }

  function initModBay() {
    initEnvDrag();
    $$('[data-env-tab]').forEach(function (btn) {
      btn.addEventListener('click', function () {
        activeEnv = +btn.dataset.envTab;
        $$('[data-env-tab]').forEach(function (b) {
          var on = +b.dataset.envTab === activeEnv;
          b.classList.toggle('is-active', on);
          b.setAttribute('aria-pressed', String(on));
        });
        $$('[data-env-pane]').forEach(function (p) { p.hidden = +p.dataset.envPane !== activeEnv; });
        drawEnv();
      });
    });
    (function initMseg() {
      var svg = $('#lfo-svg');
      if (!svg) return;
      var drag = null;
      var toUnit = function (e) {
        var r = svg.getBoundingClientRect();
        var ux = (e.clientX - r.left) / Math.max(1, r.width), uy = (e.clientY - r.top) / Math.max(1, r.height);
        return { x: Math.max(0, Math.min(1, ux)), y: Math.max(0, Math.min(1, (112 - uy * 120) / 104)) };
      };
      var isCustom = function () { return paramIdx('lfo' + (activeLfo + 1) + '_ext_shape') === 0 && paramIdx('lfo' + (activeLfo + 1) + '_shape') === 7; };
      var isPathMode = function () { return paramIdx('lfo' + (activeLfo + 1) + '_ext_shape') === 2; };
      svg.addEventListener('pointerdown', function (e) {
        var t = e.target;
        if (isPathMode() && t.dataset && t.dataset.pnode != null) {
          var ppts = pathPoints().map(function (p) { return [p[0], p[1]]; });
          drag = { kind: 'pnode', i: +t.dataset.pnode, pts: ppts };
          svg.setPointerCapture(e.pointerId);
          e.preventDefault();
          return;
        }
        if (!isCustom()) return;
        var pts = msegPoints().map(function (p) { return { x: p.x, y: p.y, curve: p.curve || 0 }; });
        if (t.dataset && t.dataset.node != null) drag = { kind: 'node', i: +t.dataset.node, pts: pts };
        else if (t.dataset && t.dataset.seg != null) drag = { kind: 'seg', i: +t.dataset.seg, pts: pts, y0: e.clientY, c0: pts[+t.dataset.seg].curve };
        else return;
        svg.setPointerCapture(e.pointerId);
        e.preventDefault();
      });
      svg.addEventListener('pointermove', function (e) {
        if (!drag) return;
        if (drag.kind === 'pnode') {
          var r = svg.getBoundingClientRect();
          var nx = ((e.clientX - r.left) / Math.max(1, r.width) - 0.5) / 0.42;
          var ny = (0.5 - (e.clientY - r.top) / Math.max(1, r.height)) / 0.42;
          drag.pts[drag.i] = [Math.max(-1, Math.min(1, nx)), Math.max(-1, Math.min(1, ny))];
          lfoPaths[activeLfo] = drag.pts;
          drawLfo();
          return;
        }
        var pts = drag.pts, u = toUnit(e);
        if (drag.kind === 'node') {
          var i = drag.i, last = pts.length - 1;
          var lo = i === 0 ? 0 : pts[i - 1].x + 0.001, hi = i === last ? 1 : pts[i + 1].x - 0.001;
          pts[i].x = i === 0 ? 0 : (i === last ? 1 : Math.max(lo, Math.min(hi, u.x)));
          pts[i].y = u.y;
        } else {
          var a = pts[drag.i], b = pts[drag.i + 1], dir = b.y >= a.y ? 1 : -1;
          a.curve = Math.max(-1, Math.min(1, drag.c0 + dir * (e.clientY - drag.y0) / 60));
        }
        lfoCurves[activeLfo] = pts;
        drawLfo();
      });
      var end = function () { if (drag) { if (drag.kind === 'pnode') sendPath(drag.pts); else sendCurve(drag.pts); drag = null; } };
      svg.addEventListener('pointerup', end);
      svg.addEventListener('pointercancel', end);
      svg.addEventListener('dblclick', function (e) {
        if (!isCustom()) return;
        var pts = msegPoints().map(function (p) { return { x: p.x, y: p.y, curve: p.curve || 0 }; });
        var t = e.target;
        if (t.dataset && t.dataset.node != null) {
          var i = +t.dataset.node;
          if (i > 0 && i < pts.length - 1 && pts.length > 2) pts.splice(i, 1);
        } else if (pts.length < 32) {
          var u = toUnit(e), k = 1;
          while (k < pts.length && pts[k].x < u.x) k++;
          if (u.x > 0 && u.x < 1) pts.splice(k, 0, { x: u.x, y: u.y, curve: 0 });
        }
        sendCurve(pts);
      });
      $$('[data-mseg]').forEach(function (b) {
        b.addEventListener('click', function () {
          var pr = MSEG_PRESETS[b.dataset.mseg];
          if (pr) sendCurve(pr.map(function (p) { return { x: p.x, y: p.y, curve: p.curve }; }));
        });
      });
      $$('[data-path-preset]').forEach(function (b) {
        b.addEventListener('click', function () {
          var pr = PATH_PRESETS[b.dataset.pathPreset];
          if (pr) sendPath(pr.map(function (p) { return [p[0], p[1]]; }));
        });
      });
    })();
    $$('[data-lfo-tab]').forEach(function (btn) {
      btn.addEventListener('click', function () {
        activeLfo = +btn.dataset.lfoTab;
        $$('[data-lfo-tab]').forEach(function (b) {
          var on = +b.dataset.lfoTab === activeLfo;
          b.classList.toggle('is-active', on);
          b.setAttribute('aria-pressed', String(on));
        });
        $$('[data-lfo-pane]').forEach(function (p) {
          var show = +p.dataset.lfoPane === activeLfo;
          p.hidden = !show;
          if (show) $$('[data-seg]', p).forEach(placeThumb);
        });
        $$('[data-lfo-knobs]').forEach(function (k) { k.hidden = +k.dataset.lfoKnobs !== activeLfo; });
        drawLfo();
      });
    });
    var addBtn = $('#mx-add');
    if (addBtn) {
      addBtn.addEventListener('click', function () {
        if (!matrixLocked) send({ t: 'route', op: 'add', src: 4, dst: 24, amt: 0.4 });
      });
    }
  }

  /** @type {Element|null} */
  var scopePathEl = null;
  function drawScope(pts) {
    var n = pts.length, d = '';
    for (var i = 0; i < n; i++) {
      var x = (i / (n - 1)) * 120, y = 16 - Math.max(-1, Math.min(1, pts[i])) * 13;
      d += (i ? ' L' : 'M') + x.toFixed(1) + ' ' + y.toFixed(1);
    }
    var el = scopePathEl || (scopePathEl = $('#scope-path'));
    if (el) el.setAttribute('d', d);
  }

  var hostSr = 48000;
  /** @type {Element|null} */
  var footSrEl = null;
  /** @type {Array<{cell: HTMLElement, lvlId: string, onId: string|undefined, valEl: Element|null, fillEl: HTMLElement|null}>|null} */
  var mixCellEls = null;
  function updateFooter() {
    var qLabels = ['Eco', 'Normal', 'High'];
    var q = qLabels[paramIdx('quality')] || 'Normal';
    var srEl = footSrEl || (footSrEl = $('#foot-sr'));
    if (srEl) srEl.textContent = (hostSr / 1000).toFixed(1) + ' kHz · ' + q;
    var cells = mixCellEls || (mixCellEls = $$('.mix-cell').map(function (cell) {
      var c = /** @type {HTMLElement} */ (cell);
      var lvlId = c.dataset.mixLevel || '';
      return {
        cell: c,
        lvlId: lvlId,
        onId: c.dataset.mixOn,
        valEl: $('[data-mix-val="' + lvlId + '"]', c),
        fillEl: /** @type {HTMLElement|null} */ ($('[data-mix-fill="' + lvlId + '"]', c)),
      };
    }));
    cells.forEach(function (m) {
      var lp = params[m.lvlId];
      var isOn = !m.onId || !params[m.onId] || params[m.onId].v >= 0.5;
      m.cell.classList.toggle('is-off', !isOn);
      if (m.valEl && lp) m.valEl.textContent = isOn ? lp.text.replace(' dB', '') : 'Off';
      if (m.fillEl && lp) m.fillEl.style.width = (Math.max(0, Math.min(1, lp.v)) * 100).toFixed(1) + '%';
    });
  }

  function initMixerFooter() {
    $$('.mix-cell').forEach(function (cell) {
      var id = cell.dataset.mixLevel;
      var dragging = false, x0 = 0, v0 = 0;
      cell.addEventListener('pointerdown', function (e) {
        var p = params[id];
        if (!p) return;
        cell.setPointerCapture(e.pointerId);
        dragging = true; x0 = e.clientX; v0 = p.v;
        begin(id);
      });
      cell.addEventListener('pointermove', function (e) {
        if (!dragging) return;
        var nv = Math.max(0, Math.min(1, v0 + (e.clientX - x0) / (e.shiftKey ? 500 : 120)));
        set(id, nv);
        render(id);
      });
      var stop = function () { if (dragging) { dragging = false; end(id); } };
      cell.addEventListener('pointerup', stop);
      cell.addEventListener('pointercancel', stop);
      cell.addEventListener('dblclick', function () {
        var p = params[id];
        if (p) { oneShot(id, p.def); render(id); }
      });
    });
  }

  // ---- host → page render ---------------------------------------------------------------------
  var auxView = 'sub';

  // Panels tied to a parameter are fixed after init: look each up once, not on every host update.
  var linked = {};
  function linkedEls(attr, id) {
    var k = attr + id;
    return linked[k] || (linked[k] = $$('[' + attr + '="' + id + '"]'));
  }

  // Coalesce display redraws across a batched host update (preset switch / all_dirty) so each
  // SVG/footer redraws at most once per frame instead of once per parameter.
  var paintBatching = false;
  var dirty = {
    split: false,
    osc: [false, false, false],
    oscSample: [false, false, false],
    sub: false,
    noise: false,
    flt: [false, false],
    env: false,
    lfo: false,
    footer: false,
  };
  function flushPaint() {
    if (dirty.split) { dirty.split = false; updateSplitRouting(); }
    for (var oi = 0; oi < 3; oi++) {
      if (dirty.oscSample[oi]) { dirty.oscSample[oi] = false; updateSampleVis(oi); }
      if (dirty.osc[oi]) { dirty.osc[oi] = false; drawOscViz(oi); }
    }
    if (dirty.sub) { dirty.sub = false; drawSub(); }
    if (dirty.noise) { dirty.noise = false; drawNoise(); }
    for (var fi = 0; fi < 2; fi++) {
      if (dirty.flt[fi]) { dirty.flt[fi] = false; drawFilter(fi); }
    }
    if (dirty.env) { dirty.env = false; drawEnv(); }
    if (dirty.lfo) { dirty.lfo = false; drawLfo(); }
    if (dirty.footer) { dirty.footer = false; updateFooter(); }
  }

  function render(id) {
    var p = params[id];
    if (!p) return;
    (controls[id] || []).forEach(function (el) {
      if (el.hasAttribute('data-knob')) {
        if (active !== id) el.dataset.value = p.v;
        el.dataset.display = display(p, el);
        Schachtel.knob(el);
      } else if (el.classList.contains('tog')) {
        var on = p.v >= 0.5;
        el.setAttribute('aria-pressed', String(on));
        el.textContent = on ? (el.dataset.onText || 'On') : (el.dataset.offText || 'Off');
      } else if (el.hasAttribute('data-select')) {
        var si = Math.round(p.v * p.steps);
        if (el.selectedIndex !== si) el.selectedIndex = si;
      } else if (el.hasAttribute('data-vfader')) {
        paintFader(el, p);
      } else if (el.hasAttribute('data-seg')) {
        var i = Math.round(p.v * p.steps);
        var btns = $$('button', el);
        if (btns[i] && btns[i].getAttribute('aria-pressed') !== 'true') {
          btns.forEach(function (b, j) { b.setAttribute('aria-pressed', String(j === i)); });
          placeThumb(el);
        }
      }
    });
    linkedEls('data-on', id).forEach(function (panel) { panel.classList.toggle('off', p.v < 0.5); });
    if (id === 'sub_on' || id === 'noise_on') {
      var aux = $('#mod-aux');
      if (aux) {
        var key = auxView === 'sub' ? 'sub_on' : 'noise_on';
        aux.classList.toggle('off', params[key] ? params[key].v < 0.5 : false);
      }
    }
    linkedEls('data-engine', id).forEach(function (block) {
      var show = Math.round(p.v * p.steps) === +block.dataset.when;
      if (block.hidden === !show) return;
      block.hidden = !show;
      if (show) $$('[data-seg]', block).forEach(placeThumb);
    });
    if (id === 'flt_split' || /_flt$/.test(id)) dirty.split = true;
    var splM = /^(fx|bus[12])_split_mode$/.exec(id);
    if (splM) {
      // Freq 2, Lane C and its bypass only exist in the Low/Mid/High mode (lane C runs on B elsewhere).
      var three = Math.round(p.v * p.steps) === 3;
      var splPfx = splM[1];
      ['split_freq2', 'split_c', 'split_byp_c'].forEach(function (s) {
        linkedEls('data-param', splPfx + '_' + s).forEach(function (el) { el.hidden = !three; });
      });
    }
    var oscM = /^osc([123])_/.exec(id);
    if (oscM) {
      var slot = +oscM[1] - 1;
      dirty.oscSample[slot] = true;
      dirty.osc[slot] = true;
    }
    if (/^sub_/.test(id)) dirty.sub = true;
    if (/^noise_/.test(id)) dirty.noise = true;
    var fltM = /^flt([12])_/.exec(id);
    if (fltM) dirty.flt[+fltM[1] - 1] = true;
    if (id === 'flt_routing') { dirty.flt[0] = true; dirty.flt[1] = true; }
    if (/^(amp|env[1-6])_(delay|attack|hold|decay|sustain|release|atk_curve|dec_curve|rel_curve)$/.test(id)) dirty.env = true;
    if (/^lfo\d+_/.test(id)) dirty.lfo = true;
    if (id === 'quality' || id === 'gain' || /_(level|on)$/.test(id)) dirty.footer = true;
    if (!paintBatching) flushPaint();
    markPreset();
  }

  /**
   * Drag an envelope or LFO tab, or a source chip (macros, CC, velocity, note, mod wheel, ...), onto a knob to add a route (source → that knob's mod target).
   * Pointer events, not HTML drag and drop, so it behaves the same in every host webview.
   * While dragging, knobs that can be modulated are marked; a short drag stays a tab click.
   */
  function initModDrag() {
    var drag = null;
    var swallowUntil = 0;
    function srcIndex(label) {
      var o = (modMeta.sources || []).filter(function (x) { return x.label === label; })[0];
      return o ? o.i : -1;
    }
    function dstIndex(param) {
      var o = (modMeta.targets || []).filter(function (x) { return x.p === param; })[0];
      return o ? o.i : -1;
    }
    function knobAt(x, y) {
      var el = document.elementFromPoint(x, y);
      var k = el && /** @type {HTMLElement} */ (el).closest('[data-knob][data-param]');
      return k && dstIndex(/** @type {HTMLElement} */ (k).dataset.param) >= 0 ? /** @type {HTMLElement} */ (k) : null;
    }
    function setHover(k) {
      if (drag.hover === k) return;
      if (drag.hover) drag.hover.classList.remove('is-mod-hover');
      drag.hover = k;
      if (k) k.classList.add('is-mod-hover');
    }
    function end(e, drop) {
      if (!drag) return;
      var d = drag;
      if (d.active) {
        document.documentElement.classList.remove('is-mod-dragging');
        $$('.is-mod-target').forEach(function (k) { k.classList.remove('is-mod-target'); });
        d.ghost.remove();
        if (d.hover) d.hover.classList.remove('is-mod-hover');
        var k = drop ? knobAt(e.clientX, e.clientY) : null;
        if (k) {
          var src = srcIndex(d.label), dst = dstIndex(k.dataset.param);
          var dup = modRoutes.some(function (r) { return r.src === src && r.dst === dst; });
          if (src >= 0 && !dup) send({ t: 'route', op: 'add', src: src, dst: dst, amt: 0.5 });
          k.classList.add(dup ? 'is-mod-dup' : 'is-mod-added');
          var kn = k;
          setTimeout(function () { kn.classList.remove('is-mod-added', 'is-mod-dup'); }, 700);
        }
        // The pointerup ends the drag; swallow the click it would also fire on the tab.
        swallowUntil = Date.now() + 80;
      }
      drag = null;
    }
    // Env and LFO tabs name their source by index; other chips carry the source label itself.
    var srcLabel = function (tab) {
      if (tab.dataset.modSource) return tab.dataset.modSource;
      return tab.dataset.envTab !== undefined ? 'ENV ' + (+tab.dataset.envTab + 1) : 'LFO ' + (+tab.dataset.lfoTab + 1);
    };
    $$('[data-env-tab], [data-lfo-tab], [data-mod-source]').forEach(function (tab) {
      tab.title = 'Drag onto a knob to modulate it';
      tab.addEventListener('click', function (ev) {
        if (Date.now() < swallowUntil) { ev.stopImmediatePropagation(); ev.preventDefault(); }
      }, true);
      tab.addEventListener('pointerdown', function (e) {
        if (e.button !== 0) return;
        var label = srcLabel(tab);
        drag = { tab: tab, label: label, x: e.clientX, y: e.clientY, active: false, ghost: null, hover: null };
        tab.setPointerCapture(e.pointerId);
      });
      tab.addEventListener('pointermove', function (e) {
        if (!drag || drag.tab !== tab) return;
        if (!drag.active) {
          if (Math.abs(e.clientX - drag.x) + Math.abs(e.clientY - drag.y) < 6) return;
          drag.active = true;
          var g = document.createElement('div');
          g.className = 'mod-ghost';
          g.textContent = tab.dataset.modSource || (tab.dataset.envTab !== undefined ? 'Env ' + (+tab.dataset.envTab + 1) : 'LFO ' + (+tab.dataset.lfoTab + 1));
          g.style.setProperty('--ghost-c', srcVar(srcIndex(drag.label)) || 'var(--mod)');
          document.body.appendChild(g);
          drag.ghost = g;
          document.documentElement.classList.add('is-mod-dragging');
          $$('[data-knob][data-param]').forEach(function (k) {
            if (dstIndex(k.dataset.param) >= 0) k.classList.add('is-mod-target');
          });
        }
        drag.ghost.style.transform = 'translate(' + (e.clientX + 12) + 'px,' + (e.clientY + 10) + 'px)';
        setHover(knobAt(e.clientX, e.clientY));
      });
      tab.addEventListener('pointerup', function (e) { end(e, true); });
      tab.addEventListener('pointercancel', function (e) { end(e, false); });
      tab.addEventListener('keydown', function (e) { if (e.key === 'Escape' && drag) end(e, false); });
    });
  }

  function setTheme(name, tell) {
    // Older projects stored Bone as "monolith"; empty or unknown = Slate, the default.
    if (name === 'monolith') name = 'bone';
    name = ['bone', 'obsidian', 'dark', 'vellum', 'canopy'].indexOf(name) >= 0 ? name : 'slate';
    document.documentElement.dataset.theme = name;
    var seg = $('#theme-seg');
    $$('button', seg).forEach(function (b) { b.setAttribute('aria-pressed', String(b.dataset.themeName === name)); });
    requestAnimationFrame(function () { $$('[data-seg]').forEach(placeThumb); });
    if (tell) send({ t: 'theme', name: name });
  }

  /** Editor sizes the host accepts (editor_state::ZOOMS). */
  var ZOOMS = [0.75, 0.9, 1, 1.25, 1.5];
  var curZoom = 1;

  function nearestZoom(z) {
    return ZOOMS.reduce(function (a, b) { return Math.abs(b - z) < Math.abs(a - z) ? b : a; });
  }

  /**
   * Corner grip: dragging scales the editor from its current size and steps through ZOOMS; the
   * host is asked once, on release. Arrow keys step one size.
   */
  /** Grid lines of a graph: `n` divisions each way (0 = none); the LFO keeps its zero line. */
  function setGrid(svg, w, h, n, zeroLine) {
    $$('line.vg', svg).forEach(function (l) { if (l.parentNode) l.parentNode.removeChild(l); });
    var ns = 'http://www.w3.org/2000/svg', lines = [];
    var add = function (x1, y1, x2, y2) {
      var l = document.createElementNS(ns, 'line');
      l.setAttribute('class', 'vg');
      l.setAttribute('x1', String(x1)); l.setAttribute('y1', String(y1));
      l.setAttribute('x2', String(x2)); l.setAttribute('y2', String(y2));
      lines.push(l);
    };
    if (zeroLine) add(0, h / 2, w, h / 2);
    for (var i = 1; i < n; i++) {
      add(+(w * i / n).toFixed(2), 0, +(w * i / n).toFixed(2), h);
      if (!zeroLine) add(0, +(h * i / n).toFixed(2), w, +(h * i / n).toFixed(2));
    }
    lines.reverse().forEach(function (l) { svg.insertBefore(l, svg.firstChild); });
  }

  /** Apply the view preferences to the Env and LFO graphs. */
  function applyView() {
    var env = $('#env-svg'), lfo = $('#lfo-svg');
    if (env) {
      var w = 320 / prefs.envZoom;
      env.setAttribute('viewBox', '0 0 ' + w + ' 120');
      setGrid(env, w, 120, prefs.grid, false);
    }
    if (lfo) setGrid(lfo, 220, 120, prefs.grid, true);
    drawLfo();
  }

  /** Tooltips back on: titles parked in data-tip return. (Off: initPrefs parks them on hover, so
   *  no native tooltip shows.) */
  function applyTips() {
    if (prefs.tips) $$('[data-tip]').forEach(function (el) { el.title = el.dataset.tip || ''; delete el.dataset.tip; });
  }

  function initPrefs() {
    document.addEventListener('pointerover', function (e) {
      if (prefs.tips || !(e.target instanceof Element)) return;
      var el = e.target.closest('[title]');
      if (el instanceof HTMLElement && el.title) { el.dataset.tip = el.title; el.removeAttribute('title'); }
    }, true);
    var reflect = function () {
      $$('[data-pref-seg]').forEach(function (seg) {
        var key = seg.dataset.prefSeg || '';
        $$('button', seg).forEach(function (b) { b.setAttribute('aria-pressed', String(+(b.dataset.val || 0) === prefs[key])); });
        placeThumb(seg);
      });
      $$('input[data-pref-check]').forEach(function (c) { c.checked = !!prefs[c.dataset.prefCheck || '']; });
    };
    $$('[data-pref-seg]').forEach(function (seg) {
      seg.addEventListener('change', function (e) {
        prefs[seg.dataset.prefSeg || ''] = +e.detail.button.dataset.val;
        savePrefs();
        applyView();
      });
    });
    $$('input[data-pref-check]').forEach(function (c) {
      c.addEventListener('change', function () {
        prefs[c.dataset.prefCheck || ''] = c.checked;
        savePrefs();
        applyTips();
      });
    });
    reflect();
    applyView();
    var btn = $('#settings-btn');
    if (btn) btn.addEventListener('click', function () { requestAnimationFrame(reflect); });
  }

  function initResizeGrip() {
    var grip = $('#resize-grip');
    if (!grip) return;
    var start = null, target = 1;
    grip.addEventListener('pointerdown', function (e) {
      start = { x: e.clientX, y: e.clientY, w: window.innerWidth, h: window.innerHeight, z: curZoom };
      target = curZoom;
      grip.setPointerCapture(e.pointerId);
      grip.classList.add('drag');
      grip.dataset.preview = Math.round(target * 100) + ' %';
      e.preventDefault();
    });
    grip.addEventListener('pointermove', function (e) {
      if (!start) return;
      var f = Math.max((start.w + e.clientX - start.x) / start.w, (start.h + e.clientY - start.y) / start.h);
      target = nearestZoom(start.z * f);
      grip.dataset.preview = Math.round(target * 100) + ' %';
    });
    var end = function () {
      if (!start) return;
      start = null;
      grip.classList.toggle('drag', false);
      if (target !== curZoom) send({ t: 'zoom', value: target });
    };
    grip.addEventListener('pointerup', end);
    grip.addEventListener('pointercancel', end);
    grip.addEventListener('keydown', function (e) {
      var step = { ArrowUp: 1, ArrowRight: 1, ArrowDown: -1, ArrowLeft: -1 }[e.key];
      if (!step) return;
      var i = ZOOMS.indexOf(nearestZoom(curZoom)) + step;
      if (i >= 0 && i < ZOOMS.length) send({ t: 'zoom', value: ZOOMS[i] });
      e.preventDefault();
    });
  }

  function setZoom(z) {
    curZoom = z;
    var grip = $('#resize-grip');
    if (grip) {
      grip.setAttribute('aria-valuenow', String(Math.round(z * 100)));
      grip.setAttribute('aria-valuetext', Math.round(z * 100) + ' %');
    }
    $$('#zoom-seg button').forEach(function (b) { b.setAttribute('aria-pressed', String(Math.abs(+b.dataset.zoom - z) < 1e-3)); });
    placeThumb($('#zoom-seg'));
  }

  // ---- presets --------------------------------------------------------------------------------
  /** @type {{key: string, name: string, list: Array<{key: string, name: string, group: string, category?: string, author?: string, comment?: string, tags?: string[], fav?: boolean}>, values: Object<string, any>, comment?: string}} */
  var preset = { key: 'init', name: 'Init', list: [], values: {} };
  function presetModified() {
    for (var id in preset.values) {
      var p = params[id];
      if (p && Math.abs(p.v - preset.values[id]) > 1e-4) return true;
    }
    return false;
  }
  var markQueued = false;
  function markPreset() {
    if (markQueued) return;
    markQueued = true;
    requestAnimationFrame(function () {
      markQueued = false;
      var mod = presetModified();
      $('#preset-name').textContent = preset.name + (mod ? ' *' : '');
      $('#preset-name').setAttribute('aria-label', 'Preset ' + preset.name + (mod ? ', modified' : ''));
    });
  }
  function loadPreset(key) { closeMenu(); send({ t: 'preset', key: key }); }
  function stepPreset(d) {
    var n = preset.list.length;
    if (!n) return;
    var i = preset.list.findIndex(function (e) { return e.key === preset.key; });
    loadPreset(preset.list[((i < 0 ? 0 : i) + d + n) % n].key);
  }
  function buildMenu() {
    var menu = $('#preset-menu'), group = null;
    menu.innerHTML = '';
    preset.list.forEach(function (e) {
      if (e.group !== group) {
        group = e.group;
        var h = document.createElement('div');
        h.className = 'group';
        h.setAttribute('role', 'presentation');
        h.textContent = group === 'user' ? 'User' : 'Factory';
        menu.appendChild(h);
      }
      var b = document.createElement('button');
      b.setAttribute('role', 'option');
      b.setAttribute('aria-selected', String(e.key === preset.key));
      b.textContent = e.name;
      b.addEventListener('click', function () { loadPreset(e.key); });
      menu.appendChild(b);
    });
    if (!preset.list.some(function (e) { return e.group === 'user'; })) {
      var none = document.createElement('div');
      none.className = 'group';
      none.textContent = 'User · none saved yet';
      menu.appendChild(none);
    }
  }

  var saveOverwrite = false;
  function openSave() {
    closeMenu();
    var box = $('#save-box'), inp = $('#save-name');
    saveOverwrite = false;
    $('#save-ok').textContent = 'Save';
    setSaveMsg('', false);
    inp.value = preset.key === 'init' ? '' : preset.name;
    // Category, author and notes start from the loaded preset; a factory author is not the user's.
    var cur = currentEntry();
    var lastAuthor = '';
    try { lastAuthor = localStorage.getItem('schachtel.author') || ''; } catch (e) { /* no storage */ }
    $('#save-cat').value = cur.category || '';
    $('#save-tags').value = (cur.tags || []).join(', ');
    $('#save-author').value = cur.group === 'user' && cur.author && cur.author !== 'user' ? cur.author : lastAuthor;
    $('#save-notes').value = cur.comment || (preset.key === 'init' ? '' : preset.comment) || '';
    var dl = $('#save-cats'), seen = {};
    dl.innerHTML = '';
    preset.list.forEach(function (e) {
      if (!e.category || seen[e.category]) return;
      seen[e.category] = true;
      var o = document.createElement('option');
      o.value = e.category;
      dl.appendChild(o);
    });
    box.hidden = false;
    $('#preset-save').setAttribute('aria-expanded', 'true');
    dialogFocus(box, inp);
    inp.select();
  }
  function closeSave() {
    dialogReturn($('#save-box'));
    $('#save-box').hidden = true;
    $('#preset-save').setAttribute('aria-expanded', 'false');
  }
  function setSaveMsg(t, err) { var m = $('#save-msg'); m.textContent = t; m.classList.toggle('is-error', !!err); }
  function doSave() {
    var name = $('#save-name').value.trim();
    if (!name) { setSaveMsg('Name the preset.', true); return; }
    var author = $('#save-author').value.trim();
    try { if (author) localStorage.setItem('schachtel.author', author); } catch (e) { /* no storage */ }
    send({
      t: 'save', name: name, overwrite: saveOverwrite,
      category: $('#save-cat').value.trim(), tags: $('#save-tags').value.trim(), author: author, comment: $('#save-notes').value.trim(),
    });
  }
  /** @returns {{key?: string, name: string, group?: string, category?: string, author?: string, comment?: string, tags?: string[], fav?: boolean}} */
  function currentEntry() {
    return preset.list.filter(function (e) { return e.key === preset.key; })[0] || { name: preset.name };
  }
  function openMenu() {
    buildMenu();
    $('#preset-menu').hidden = false;
    $('#preset-name').setAttribute('aria-expanded', 'true');
    var sel = $('#preset-menu [aria-selected="true"]') || $('#preset-menu button');
    if (sel) sel.focus();
  }
  function closeMenu() {
    $('#preset-menu').hidden = true;
    $('#preset-name').setAttribute('aria-expanded', 'false');
  }

  // ---- A/B compare ----------------------------------------------------------------------------
  var ab = { active: 'A', slots: { A: null, B: null } };
  function snapshot() {
    var o = {};
    Object.keys(params).forEach(function (id) { o[id] = params[id].v; });
    return o;
  }
  function renderAB() {
    $$('#ab button').forEach(function (b) { b.setAttribute('aria-pressed', String(b.dataset.slot === ab.active)); });
  }
  function switchAB(slot) {
    if (slot === ab.active || !built) return;
    if (active) end(active);
    ab.slots[ab.active] = snapshot();
    var target = ab.slots[slot] || ab.slots[ab.active];
    ab.slots[slot] = target;
    ab.active = slot;
    send({ t: 'apply', values: target });
    send({ t: 'ab', state: ab });
    renderAB();
    $('#status').textContent = 'Compare ' + slot;
  }

  var built = false;
  /**
   * While filter split is on, every filtered source feeds both filters (F1 left, F2 right), so a
   * source's F1 / F2 / F1+F2 choice makes no difference; only Direct does. Show that on the menus.
   */
  function updateSplitRouting() {
    var split = paramIdx('flt_split') === 1;
    $$('select[data-param$="_flt"]').forEach(function (el) {
      var inactive = split && el.selectedIndex !== 3;
      if (el.dataset.title === undefined) el.dataset.title = el.title;
      el.classList.toggle('split-inactive', inactive);
      el.title = inactive
        ? 'Filter split is on: this source goes through both filters (F1 left, F2 right). Only Direct changes anything.'
        : el.dataset.title;
    });
  }

  function build(list) {
    list.forEach(function (p) { params[p.id] = p; });
    if (built) { list.forEach(function (p) { render(p.id); }); return; }
    built = true;
    $$('[data-param]').forEach(function (el) {
      var p = params[el.dataset.param];
      if (!p) { el.hidden = true; return; }
      (controls[p.id] = controls[p.id] || []).push(el);
      if (el.hasAttribute('data-knob')) { el.dataset.value = p.v; el.dataset.display = display(p, el); Schachtel.knob(el); bindKnob(el, p); }
      else if (el.classList.contains('tog')) bindToggle(el, p);
      else if (el.hasAttribute('data-select')) bindSelect(el, p);
      else if (el.hasAttribute('data-seg')) bindSeg(el, p);
      else if (el.hasAttribute('data-vfader')) bindFader(el, p);
    });
    bindSubCombos();
    fillGrXy();
    Object.keys(params).forEach(render);
    drawSub();
    drawNoise();
    drawFilter(0);
    drawFilter(1);
    drawEnv();
    drawLfo();
    initModBay();
    renderKnobMods();
    for (var s = 0; s < 3; s++) { updateSampleVis(s); drawOscViz(s); }
    updateFooter();
  }

  function showImportReport(m) {
    var box = $('#import-box');
    if (!box) return;
    $('#import-title').textContent = (m.name || 'Imported') + ' · Import Report';
    $('#import-fmt').textContent = m.format || '';
    $('#import-summary').textContent =
      'Mapped ' + (m.mapped || 0) + ' · Approx ' + (m.approximated || 0) + ' · Dropped ' + (m.dropped || 0);
    var warns = $('#import-warns');
    if (m.warnings && m.warnings.length) {
      warns.textContent = m.warnings.join(' · ');
      warns.hidden = false;
    } else {
      warns.textContent = '';
      warns.hidden = true;
    }
    var tbody = $('#import-tbody');
    tbody.innerHTML = '';
    (m.items || []).forEach(function (it) {
      var tr = document.createElement('tr');
      var tdSrc = document.createElement('td'); tdSrc.textContent = it.source || '';
      var tdDst = document.createElement('td'); tdDst.textContent = it.target || '—';
      var tdSt = document.createElement('td');
      var sp = document.createElement('span');
      sp.className = 'imp-st ' + (it.status || 'mapped');
      sp.textContent = it.status || 'mapped';
      tdSt.appendChild(sp);
      var tdNote = document.createElement('td'); tdNote.textContent = it.note || '';
      tr.appendChild(tdSrc); tr.appendChild(tdDst); tr.appendChild(tdSt); tr.appendChild(tdNote);
      tbody.appendChild(tr);
    });
    box.hidden = false;
    dialogFocus(box, $('#import-close'));
    var st = $('#status');
    if (st) st.textContent = 'Imported ' + (m.name || 'preset') + ' (' + (m.format || '') + ')';
  }

  var wtNames = [];

  function updateWavetables(m) {
    var builtin = m.builtin || [];
    var slots = m.slots || [];
    wtNames = slots.slice();
    $$('[data-wt-slot]').forEach(function (sel) {
      var slot = +sel.dataset.wtSlot;
      if (sel.options.length !== builtin.length) {
        sel.innerHTML = '';
        builtin.forEach(function (name) {
          var opt = document.createElement('option');
          opt.value = name;
          opt.textContent = name;
          sel.appendChild(opt);
        });
        if (!sel.dataset.wtBound) {
          sel.dataset.wtBound = '1';
          sel.addEventListener('change', function () {
            send({ t: 'wavetable', slot: slot, name: sel.value });
          });
        }
      }
      var cur = slots[slot] || 'Basic Shapes';
      if (builtin.indexOf(cur) >= 0) sel.value = cur;
      sel.title = 'Osc ' + (slot + 1) + ' wavetable: ' + cur;
      var lbl = $('[data-vbl="' + slot + '"]');
      if (lbl) lbl.textContent = cur;
    });
  }

  // ---- wavetable editor -------------------------------------------------------------------------
  // Frames of 2048 samples. The page asks the host for an osc's frames (`wt-get` -> `wt-frames`),
  // edits them locally (draw, grid snap, harmonics/phase, ops, formula, sort, morph) and sends
  // them back (`wt-set`) to embed in the preset, or exports (`wt-export`) as a WAV with a `clm `
  // chunk. Base64 of little-endian f32 both ways.
  var WT_N = 2048, WT_MAX = 256, WT_HARM = 128;
  /** @type {{slot: number, frames: Float32Array[], cur: number, selA: number, selB: number, clip: Float32Array[], undo: Float32Array[][], drag: any, harmDrag: any, phaseDrag: any, applying: string|null, live: boolean, liveTimer: any, view3d: boolean, dragThumb: number|null, dropFrame: number|null}} */
  var wte = { slot: -1, frames: [], cur: 0, selA: 0, selB: 0, clip: [], undo: [], drag: null, harmDrag: null, phaseDrag: null, applying: null, live: false, liveTimer: null, view3d: false, dragThumb: null, dropFrame: null };

  /** @param {string} s */
  function b64ToF32(s) {
    var bin = atob(s), u = new Uint8Array(bin.length & ~3);
    for (var i = 0; i < u.length; i++) u[i] = bin.charCodeAt(i);
    return new Float32Array(u.buffer);
  }
  /** @param {Float32Array} f */
  function f32ToB64(f) {
    var u = new Uint8Array(f.buffer, f.byteOffset, f.byteLength), s = '';
    for (var i = 0; i < u.length; i += 0x8000) s += String.fromCharCode.apply(null, /** @type {any} */ (u.subarray(i, i + 0x8000)));
    return btoa(s);
  }

  /** In-place radix-2 complex FFT (`inv` = inverse, unscaled). @param {Float64Array} re @param {Float64Array} im @param {boolean} inv */
  function fft(re, im, inv) {
    var n = re.length, i, j = 0, k, len, t;
    for (i = 1; i < n; i++) {
      var bit = n >> 1;
      for (; j & bit; bit >>= 1) j ^= bit;
      j ^= bit;
      if (i < j) { t = re[i]; re[i] = re[j]; re[j] = t; t = im[i]; im[i] = im[j]; im[j] = t; }
    }
    for (len = 2; len <= n; len <<= 1) {
      var ang = (inv ? 2 : -2) * Math.PI / len, wr = Math.cos(ang), wi = Math.sin(ang);
      for (i = 0; i < n; i += len) {
        var cr = 1, ci = 0;
        for (k = 0; k < len / 2; k++) {
          var a = i + k, b = a + len / 2;
          var xr = re[b] * cr - im[b] * ci, xi = re[b] * ci + im[b] * cr;
          re[b] = re[a] - xr; im[b] = im[a] - xi; re[a] += xr; im[a] += xi;
          var ncr = cr * wr - ci * wi; ci = cr * wi + ci * wr; cr = ncr;
        }
      }
    }
  }
  /** Spectrum of a frame: `{re, im}` (unnormalized). @param {Float32Array} f */
  function wtSpectrum(f) {
    var re = new Float64Array(WT_N), im = new Float64Array(WT_N);
    for (var i = 0; i < WT_N; i++) re[i] = f[i];
    fft(re, im, false);
    return { re: re, im: im };
  }
  /** Frame from bins `1..N/2-1` of `sp` (Hermitian mirror, DC and Nyquist dropped). @param {{re: Float64Array, im: Float64Array}} sp */
  function wtFromSpectrum(sp) {
    var re = new Float64Array(WT_N), im = new Float64Array(WT_N);
    for (var k = 1; k < WT_N / 2; k++) { re[k] = sp.re[k]; im[k] = sp.im[k]; re[WT_N - k] = sp.re[k]; im[WT_N - k] = -sp.im[k]; }
    fft(re, im, true);
    var out = new Float32Array(WT_N);
    for (var i = 0; i < WT_N; i++) out[i] = re[i] / WT_N;
    return out;
  }

  /** Ordered inclusive selection range `[lo, hi]`. */
  function wteRange() {
    var max = Math.max(0, wte.frames.length - 1);
    var a = Math.max(0, Math.min(max, wte.selA));
    var b = Math.max(0, Math.min(max, wte.selB));
    return a <= b ? [a, b] : [b, a];
  }
  /** Frame indices targeted by Ops / Formula / Harmonics based on `#wte-scope`. */
  function wteTargetIndices() {
    var n = wte.frames.length;
    if (!n) return [];
    var scope = /** @type {HTMLSelectElement} */ ($('#wte-scope')).value;
    var out = [];
    if (scope === 'all') {
      for (var i = 0; i < n; i++) out.push(i);
    } else if (scope === 'single') {
      out.push(wte.cur);
    } else {
      var r = wteRange();
      for (var j = r[0]; j <= r[1]; j++) out.push(j);
    }
    return out;
  }
  /** Current X/Y grid divisions (`0` = off). */
  function wteGrid() {
    return {
      x: +(/** @type {HTMLSelectElement} */ ($('#wte-gridx')).value) || 0,
      y: +(/** @type {HTMLSelectElement} */ ($('#wte-gridy')).value) || 0,
    };
  }
  /** Whether harmonic `k` passes the active draw filter (`all`, `odd`, `even`). @param {number} k */
  function wteHarmAllowed(k) {
    var f = /** @type {HTMLSelectElement} */ ($('#wte-harm-filter')).value;
    return f === 'all' || (f === 'odd' ? (k & 1) === 1 : (k & 1) === 0);
  }

  function wtePush() {
    wte.undo.push(wte.frames.map(function (f) { return f.slice(); }));
    // At most ~8 M samples (32 MB) of history, and 30 steps.
    var total = 0;
    wte.undo.forEach(function (snap) { total += snap.length * WT_N; });
    while (wte.undo.length > 1 && (wte.undo.length > 30 || total > 8 * 1024 * 1024)) {
      total -= /** @type {Float32Array[]} */ (wte.undo.shift()).length * WT_N;
    }
  }
  /** @param {string} text */
  function wteStatus(text) { $('#wte-status').textContent = text; }
  /** @param {HTMLCanvasElement} c @param {string} name @param {string} fb */
  function cssVar(c, name, fb) { return getComputedStyle(c).getPropertyValue(name).trim() || fb; }

  /** @param {HTMLCanvasElement} c @param {Float32Array} f @param {number} lw @param {boolean=} showGrid */
  function wteDrawWave(c, f, lw, showGrid) {
    var g = c.getContext('2d');
    if (!g) return;
    var w = c.width, h = c.height;
    g.clearRect(0, 0, w, h);
    g.strokeStyle = cssVar(c, '--track', '#444');
    g.lineWidth = 1;
    if (showGrid) {
      var gr = wteGrid();
      g.save();
      g.globalAlpha = 0.55;
      if (gr.x > 0) {
        g.beginPath();
        for (var gx = 1; gx < gr.x; gx++) { var px = gx * w / gr.x; g.moveTo(px, 0); g.lineTo(px, h); }
        g.stroke();
      }
      if (gr.y > 0) {
        g.beginPath();
        for (var gy = 1; gy < gr.y; gy++) {
          var v = 1 - 2 * gy / gr.y, py = (0.5 - 0.46 * v) * h;
          g.moveTo(0, py); g.lineTo(w, py);
        }
        g.stroke();
      }
      g.restore();
    }
    g.beginPath(); g.moveTo(0, h / 2); g.lineTo(w, h / 2); g.stroke();
    g.strokeStyle = cssVar(c, '--osc-1', '#e8a33d');
    g.lineWidth = lw;
    g.beginPath();
    for (var x = 0; x < w; x++) {
      var v2 = f[Math.floor(x / w * WT_N)];
      var y = (0.5 - 0.46 * v2) * h;
      if (x === 0) g.moveTo(x, y); else g.lineTo(x, y);
    }
    g.stroke();
  }
  /** Harmonic levels in dB (0 = loudest of the frame's first 128) and phases in `-π..π`. @param {Float32Array} f */
  function wteHarmDb(f) {
    var sp = wtSpectrum(f), mags = [], phases = [], peak = 1e-9;
    for (var k = 1; k <= WT_HARM; k++) {
      var m = Math.hypot(sp.re[k], sp.im[k]);
      mags.push(m);
      phases.push(m > 1e-9 ? Math.atan2(sp.im[k], sp.re[k]) : 0);
      if (m > peak) peak = m;
    }
    return { sp: sp, peak: peak, mags: mags, phases: phases, db: mags.map(function (m) { return 20 * Math.log10(Math.max(m / peak, 1e-5)); }) };
  }
  function wteDrawHarm() {
    var c = /** @type {HTMLCanvasElement} */ ($('#wte-harm'));
    var pc = /** @type {HTMLCanvasElement} */ ($('#wte-phase'));
    var g = c.getContext('2d'), pg = pc ? pc.getContext('2d') : null;
    if (!g || !wte.frames.length) return;
    var w = c.width, h = c.height, hd = wteHarmDb(wte.frames[wte.cur]), bw = w / WT_HARM;
    if (wte.harmDrag) {
      // While dragging, keep the scale the drag started with so the bar follows the pointer.
      var pk = wte.harmDrag.peak;
      hd.db = hd.db.map(function (/** @type {number} */ d) { return d + 20 * Math.log10(Math.max(hd.peak / pk, 1e-9)); });
    }
    g.clearRect(0, 0, w, h);
    var accent = cssVar(c, '--osc-1', '#e8a33d');
    var track = cssVar(c, '--track', '#444');
    g.fillStyle = accent;
    for (var k = 0; k < WT_HARM; k++) {
      var bh = Math.max(0, (hd.db[k] + 60) / 60) * h;
      g.fillRect(k * bw + 0.5, h - bh, Math.max(1, bw - 1), bh);
    }
    if (pg && pc) {
      var pw = pc.width, ph = pc.height, mid = ph / 2;
      pg.clearRect(0, 0, pw, ph);
      pg.strokeStyle = track;
      pg.lineWidth = 1;
      pg.beginPath(); pg.moveTo(0, mid); pg.lineTo(pw, mid); pg.stroke();
      pg.fillStyle = cssVar(pc, '--osc-2', accent);
      for (var j = 0; j < WT_HARM; j++) {
        if (hd.db[j] <= -59) continue;
        var norm = hd.phases[j] / Math.PI; // -1..1
        var barH = norm * (mid - 2);
        pg.fillRect(j * bw + 0.5, barH >= 0 ? mid - barH : mid, Math.max(1, bw - 1), Math.abs(barH));
      }
    }
  }
  /** Draw a 3D isometric stacked view of the table's frames into canvas `c`. @param {HTMLCanvasElement} c */
  function wteDraw3D(c) {
    var g = c.getContext('2d');
    if (!g || !wte.frames.length) return;
    var w = c.width, h = c.height, n = wte.frames.length;
    g.clearRect(0, 0, w, h);
    var accent = cssVar(c, '--osc-1', '#e8a33d');
    var ink = cssVar(c, '--ink', '#ddd');
    var well = cssVar(c, '--studio-well', '#1a1a1a');
    var r = wteRange();
    // Draw at most 40 evenly spaced ribbons back-to-front, always including `wte.cur`.
    var maxRibbons = 40, indices = [];
    if (n <= maxRibbons) {
      for (var i = 0; i < n; i++) indices.push(i);
    } else {
      for (var j = 0; j < maxRibbons; j++) indices.push(Math.round(j * (n - 1) / (maxRibbons - 1)));
      if (indices.indexOf(wte.cur) < 0) { indices.push(wte.cur); indices.sort(function (a, b) { return a - b; }); }
    }
    var padX = 28, padTop = 26, padBot = 24, depthX = 48, depthY = h - padTop - padBot - 44;
    var waveW = w - padX * 2 - depthX, amp = 22;
    var pts = 160;
    for (var ri = indices.length - 1; ri >= 0; ri--) {
      var fi = indices[ri];
      var t = n > 1 ? fi / (n - 1) : 0; // 0 = front, 1 = back
      var ox = padX + t * depthX;
      var oy = h - padBot - 22 - t * depthY;
      var f = wte.frames[fi];
      g.beginPath();
      g.moveTo(ox, oy + amp);
      for (var px = 0; px <= pts; px++) {
        var s = f[Math.min(WT_N - 1, Math.floor(px / pts * WT_N))];
        g.lineTo(ox + px / pts * waveW, oy - s * amp);
      }
      g.lineTo(ox + waveW, oy + amp);
      g.closePath();
      g.fillStyle = well;
      g.globalAlpha = 0.78;
      g.fill();
      g.beginPath();
      for (var px2 = 0; px2 <= pts; px2++) {
        var s2 = f[Math.min(WT_N - 1, Math.floor(px2 / pts * WT_N))];
        var gx = ox + px2 / pts * waveW, gy = oy - s2 * amp;
        if (px2 === 0) g.moveTo(gx, gy); else g.lineTo(gx, gy);
      }
      var isCur = fi === wte.cur, inRange = r[1] > r[0] && fi >= r[0] && fi <= r[1];
      g.globalAlpha = isCur ? 1 : inRange ? 0.85 : 0.38;
      g.strokeStyle = isCur ? accent : inRange ? accent : ink;
      g.lineWidth = isCur ? 2.2 : 1.1;
      g.stroke();
    }
    g.globalAlpha = 1;
  }
  function wteScheduleLive() {
    if (!wte.live || wte.slot < 0 || !wte.frames.length) return;
    clearTimeout(wte.liveTimer);
    wte.liveTimer = setTimeout(function () { wteApply(true); }, 150);
  }
  function wteRenderFrames() {
    var strip = $('#wte-frames');
    var r = wteRange();
    while (strip.children.length > wte.frames.length) strip.removeChild(/** @type {Node} */ (strip.lastChild));
    while (strip.children.length < wte.frames.length) {
      var c = document.createElement('canvas');
      c.width = 112; c.height = 72;
      c.draggable = true;
      c.setAttribute('role', 'option');
      c.addEventListener('click', function (e) {
        var idx = Array.prototype.indexOf.call(strip.children, e.currentTarget);
        if (e.shiftKey) {
          wte.selB = idx;
          wte.cur = idx;
        } else {
          wte.cur = idx;
          wte.selA = idx;
          wte.selB = idx;
        }
        wteRender();
      });
      c.addEventListener('dragstart', function (e) {
        wte.dragThumb = Array.prototype.indexOf.call(strip.children, e.currentTarget);
        if (e.dataTransfer) { e.dataTransfer.effectAllowed = 'move'; e.dataTransfer.setData('text/plain', String(wte.dragThumb)); }
      });
      c.addEventListener('dragover', function (e) {
        e.preventDefault();
        var idx = Array.prototype.indexOf.call(strip.children, e.currentTarget);
        if (wte.dragThumb === null) {
          wte.dropFrame = idx;
          Array.prototype.forEach.call(strip.children, function (el, k) { el.classList.toggle('is-drop', k === idx); });
        }
      });
      c.addEventListener('dragleave', function (e) {
        /** @type {HTMLElement} */ (e.currentTarget).classList.remove('is-drop');
      });
      c.addEventListener('drop', function (e) {
        e.preventDefault();
        var to = Array.prototype.indexOf.call(strip.children, e.currentTarget);
        Array.prototype.forEach.call(strip.children, function (el) { el.classList.remove('is-drop'); });
        if (wte.dragThumb !== null) {
          var from = wte.dragThumb;
          wte.dragThumb = null;
          if (from !== to && from >= 0 && to >= 0 && from < wte.frames.length && to < wte.frames.length) {
            wtePush();
            var moved = wte.frames.splice(from, 1)[0];
            wte.frames.splice(to, 0, moved);
            wte.cur = to; wte.selA = to; wte.selB = to;
            wteRender();
            wteScheduleLive();
          }
        }
      });
      c.addEventListener('dragend', function () {
        wte.dragThumb = null;
        Array.prototype.forEach.call(strip.children, function (el) { el.classList.remove('is-drop'); });
      });
      strip.appendChild(c);
    }
    Array.prototype.forEach.call(strip.children, function (/** @type {HTMLCanvasElement} */ c, /** @type {number} */ i) {
      wteDrawWave(c, wte.frames[i], 2, false);
      var inRange = i >= r[0] && i <= r[1];
      c.classList.toggle('is-sel', i === wte.cur);
      c.classList.toggle('is-in-range', inRange && r[1] > r[0]);
      c.setAttribute('aria-selected', String(inRange));
      c.setAttribute('aria-label', 'Frame ' + (i + 1));
    });
  }
  function wteRender() {
    if (!wte.frames.length) return;
    var max = wte.frames.length - 1;
    wte.cur = Math.max(0, Math.min(max, wte.cur));
    wte.selA = Math.max(0, Math.min(max, wte.selA));
    wte.selB = Math.max(0, Math.min(max, wte.selB));
    wteRenderFrames();
    var wc = /** @type {HTMLCanvasElement} */ ($('#wte-wave'));
    if (wte.view3d) wteDraw3D(wc); else wteDrawWave(wc, wte.frames[wte.cur], 2, true);
    wteDrawHarm();
    var r = wteRange();
    $('#wte-frame-lbl').textContent = r[1] > r[0]
      ? 'Frames ' + (r[0] + 1) + '–' + (r[1] + 1) + ' / ' + wte.frames.length
      : 'Frame ' + (wte.cur + 1) + ' / ' + wte.frames.length;
  }
  /** Only the selected frame changed (cheap redraw while drawing). */
  function wteRenderCur() {
    var wc = /** @type {HTMLCanvasElement} */ ($('#wte-wave'));
    if (wte.view3d) wteDraw3D(wc); else wteDrawWave(wc, wte.frames[wte.cur], 2, true);
    var th = /** @type {HTMLCanvasElement} */ ($('#wte-frames').children[wte.cur]);
    if (th) wteDrawWave(th, wte.frames[wte.cur], 2, false);
  }

  /** @param {number} slot */
  function wteOpen(slot) {
    wte.slot = slot;
    wte.frames = [];
    wte.undo = [];
    wte.cur = 0; wte.selA = 0; wte.selB = 0;
    wte.dropFrame = null; wte.dragThumb = null;
    clearTimeout(wte.liveTimer);
    $('#wte-title').textContent = 'Osc ' + (slot + 1) + ' · Wavetable';
    $('#wte-frames').innerHTML = '';
    ['#wte-wave', '#wte-harm', '#wte-phase'].forEach(function (id) {
      var c = /** @type {HTMLCanvasElement} */ ($(id)), g = c && c.getContext('2d');
      if (g) g.clearRect(0, 0, c.width, c.height);
    });
    wte.applying = null;
    $('#wte-box').hidden = false;
    dialogFocus($('#wte-box'), $('#wte-close'));
    wteStatus('Loading the table…');
    send({ t: 'wt-get', slot: slot });
  }
  function wteClose() { clearTimeout(wte.liveTimer); dialogReturn($('#wte-box')); $('#wte-box').hidden = true; wte.slot = -1; wte.applying = null; wte.dropFrame = null; }
  /** The host's table list arrived: confirms a pending APPLY. @param {any} m */
  function wteTables(m) {
    if (wte.applying === null || wte.slot < 0 || !m.slots || m.slots[wte.slot] !== wte.applying) return;
    wte.applying = null;
    wteStatus('Applied to Osc ' + (wte.slot + 1) + ' (saved in the preset)');
  }
  /** Export result from the host. @param {any} m */
  function wteExported(m) {
    if (wte.slot < 0 || m.slot !== wte.slot) return;
    wteStatus(m.ok ? ('Exported: ' + m.path) : ('Export failed: ' + (m.text || 'unknown error')));
  }
  /** A single frame was replaced by dropping an audio file onto its thumbnail. @param {any} m */
  function wteFrameReplaced(m) {
    if (m.slot !== wte.slot || typeof m.data !== 'string' || typeof m.frame !== 'number') return;
    var f = b64ToF32(m.data);
    if (f.length < WT_N || m.frame < 0 || m.frame >= wte.frames.length) return;
    wtePush();
    wte.frames[m.frame] = f.slice(0, WT_N);
    wte.cur = m.frame; wte.selA = m.frame; wte.selB = m.frame;
    wteRender();
    wteScheduleLive();
    wteStatus('Replaced frame ' + (m.frame + 1) + (m.name ? ' from ' + m.name : ''));
  }
  /** A host error for `slot`: shown in the editor when it is open on that slot. @param {string} text @param {number|null} slot */
  function wteError(text, slot) {
    if (wte.slot < 0 || slot !== wte.slot) return false;
    wte.applying = null;
    wteStatus(text);
    return true;
  }
  /** @param {any} m */
  function wteFrames(m) {
    if (m.slot !== wte.slot || typeof m.data !== 'string') return;
    var all = b64ToF32(m.data), n = Math.min(WT_MAX, Math.floor(all.length / WT_N));
    wte.frames = [];
    for (var i = 0; i < n; i++) wte.frames.push(all.slice(i * WT_N, (i + 1) * WT_N));
    wte.cur = 0; wte.selA = 0; wte.selB = 0;
    /** @type {HTMLInputElement} */ ($('#wte-name')).value = m.name || 'Edited';
    wteStatus(n + ' frame' + (n === 1 ? '' : 's') + ' · Shift+Click range · drag thumbnails to reorder');
    wteRender();
  }
  /** @param {boolean=} quiet */
  function wteApply(quiet) {
    if (wte.slot < 0 || !wte.frames.length) return;
    var all = new Float32Array(wte.frames.length * WT_N);
    wte.frames.forEach(function (f, i) { all.set(f, i * WT_N); });
    var name = /** @type {HTMLInputElement} */ ($('#wte-name')).value.trim() || 'Edited';
    wte.applying = name;
    send({ t: 'wt-set', slot: wte.slot, name: name, frames: wte.frames.length, data: f32ToB64(all) });
    if (!quiet) wteStatus('Applying…');
  }
  /** @param {string} mode */
  function wteExport(mode) {
    if (wte.slot < 0 || !wte.frames.length) return;
    var parts = mode.split('-'), which = parts[0], bits = +parts[1] === 16 ? 16 : 32;
    var r = wteRange();
    var list = which === 'sel' ? wte.frames.slice(r[0], r[1] + 1) : wte.frames;
    var all = new Float32Array(list.length * WT_N);
    list.forEach(function (f, i) { all.set(f, i * WT_N); });
    var name = /** @type {HTMLInputElement} */ ($('#wte-name')).value.trim() || 'Edited';
    send({ t: 'wt-export', slot: wte.slot, name: name, frames: list.length, bits: bits, data: f32ToB64(all) });
    wteStatus('Exporting ' + list.length + ' frame' + (list.length === 1 ? '' : 's') + ' (' + bits + '-bit WAV)…');
  }

  /** Canvas point in frame units: `{i: sample index, v: -1..1}`, snapped when grid is active. @param {HTMLCanvasElement} c @param {PointerEvent} e */
  function wtePoint(c, e) {
    var r = c.getBoundingClientRect();
    var x = Math.max(0, Math.min(1, (e.clientX - r.left) / r.width));
    var y = Math.max(0, Math.min(1, (e.clientY - r.top) / r.height));
    var v = Math.max(-1, Math.min(1, (0.5 - y) / 0.46));
    var gr = wteGrid();
    var idx = Math.min(WT_N - 1, Math.floor(x * WT_N));
    if (gr.x > 0) {
      var step = WT_N / gr.x;
      idx = Math.min(WT_N - 1, Math.round(x * gr.x) * step);
    }
    if (gr.y > 0) {
      v = Math.max(-1, Math.min(1, Math.round(((v + 1) * 0.5) * gr.y) / gr.y * 2 - 1));
    }
    return { i: Math.round(idx), v: v, rawX: x };
  }
  /** Straight segment from (i0, v0) to (i1, v1) into frame `f`. @param {Float32Array} f */
  function wteSegment(f, i0, v0, i1, v1) {
    if (i1 < i0) { var t = i0; i0 = i1; i1 = t; t = v0; v0 = v1; v1 = t; }
    for (var i = i0; i <= i1; i++) f[i] = i1 === i0 ? v1 : v0 + (v1 - v0) * (i - i0) / (i1 - i0);
  }
  /** Shape stroke from drag start to pointer across `[i0, i1]`. @param {Float32Array} f @param {string} tool */
  function wteShapeStroke(f, tool, i0, v0, i1, v1) {
    var lo = Math.min(i0, i1), hi = Math.max(i0, i1), span = Math.max(1, hi - lo);
    var amp = Math.max(0.05, Math.abs(v1));
    var sgn = v1 >= 0 ? 1 : -1;
    for (var i = lo; i <= hi; i++) {
      var t = (i - lo) / span;
      if (tool === 'line') f[i] = hi === lo ? v1 : (i0 <= i1 ? v0 + (v1 - v0) * t : v1 + (v0 - v1) * t);
      else if (tool === 'sine') f[i] = sgn * amp * Math.sin(2 * Math.PI * t);
      else if (tool === 'half_sine') f[i] = sgn * amp * Math.sin(Math.PI * t);
      else if (tool === 'quarter_sine') f[i] = sgn * amp * Math.sin(0.5 * Math.PI * t);
      else if (tool === 'ramp_up') f[i] = -amp + 2 * amp * t;
      else if (tool === 'ramp_down') f[i] = amp - 2 * amp * t;
    }
  }

  /** Apply a single-frame op in place (or return replacement frame). @param {Float32Array} f @param {string} op @returns {Float32Array} */
  function wteApplySingleOp(f, op) {
    var i, peak = 0;
    switch (op) {
      case 'normalize':
        for (i = 0; i < WT_N; i++) peak = Math.max(peak, Math.abs(f[i]));
        if (peak > 1e-9) for (i = 0; i < WT_N; i++) f[i] /= peak;
        return f;
      case 'remove_dc': {
        var sum = 0;
        for (i = 0; i < WT_N; i++) sum += f[i];
        var mean = sum / WT_N;
        for (i = 0; i < WT_N; i++) f[i] = Math.max(-1, Math.min(1, f[i] - mean));
        return f;
      }
      case 'invert': for (i = 0; i < WT_N; i++) f[i] = -f[i]; return f;
      case 'reverse': f.reverse(); return f;
      case 'fade_edges': {
        var edge = 64;
        for (i = 0; i < edge; i++) {
          var w = 0.5 - 0.5 * Math.cos(Math.PI * i / edge);
          f[i] *= w;
          f[WT_N - 1 - i] *= w;
        }
        return f;
      }
      case 'xfade_edges': {
        var xf = 128, copy = f.slice();
        for (i = 0; i < xf; i++) {
          var t = i / xf;
          f[i] = copy[i] * t + copy[WT_N - xf + i] * (1 - t);
        }
        return f;
      }
      case 'sine': for (i = 0; i < WT_N; i++) f[i] = Math.sin(2 * Math.PI * i / WT_N); return f;
      case 'saw': for (i = 0; i < WT_N; i++) f[i] = 1 - 2 * i / WT_N; return f;
      case 'square': for (i = 0; i < WT_N; i++) f[i] = i < WT_N / 2 ? 1 : -1; return f;
      case 'triangle': for (i = 0; i < WT_N; i++) { var p = i / WT_N; f[i] = p < 0.25 ? 4 * p : p < 0.75 ? 2 - 4 * p : 4 * p - 4; } return f;
      case 'redux': {
        var step = 16;
        for (i = 0; i < WT_N; i += step) {
          var hold = Math.round(f[i] * 16) / 16;
          for (var j = 0; j < step && i + j < WT_N; j++) f[i + j] = hold;
        }
        return f;
      }
      case 'smooth': {
        var sp = wtSpectrum(f);
        for (var k = 1; k < WT_N / 2; k++) { var g = 1 / (1 + (k / 24) * (k / 24)); sp.re[k] *= g; sp.im[k] *= g; }
        return wtFromSpectrum(sp);
      }
      case 'fft_lp': {
        var sl = wtSpectrum(f);
        for (var kl = 33; kl < WT_N / 2; kl++) { sl.re[kl] = 0; sl.im[kl] = 0; }
        return wtFromSpectrum(sl);
      }
      case 'remove_fund': {
        var sf = wtSpectrum(f);
        sf.re[1] = 0; sf.im[1] = 0;
        return wtFromSpectrum(sf);
      }
      case 'zero_phase': {
        var sq = wtSpectrum(f);
        for (var h = 1; h < WT_N / 2; h++) { var mg = Math.hypot(sq.re[h], sq.im[h]); sq.re[h] = 0; sq.im[h] = -mg; }
        return wtFromSpectrum(sq);
      }
    }
    return f;
  }

  /** @param {string} op */
  function wteFrameOp(op) {
    if (!wte.frames.length) return;
    wtePush();
    if (op === 'pwm_table') {
      var n = wte.frames.length > 1 ? wte.frames.length : 16;
      var out = [];
      for (var fi = 0; fi < n; fi++) {
        var duty = 0.05 + 0.9 * (fi / Math.max(1, n - 1));
        var cut = Math.round(duty * WT_N);
        var nf = new Float32Array(WT_N);
        for (var si = 0; si < WT_N; si++) nf[si] = si < cut ? 1 : -1;
        out.push(nf);
      }
      wte.frames = out; wte.cur = 0; wte.selA = 0; wte.selB = 0;
      wteRender();
      wteStatus('Generated ' + n + '-frame PWM table');
      return;
    }
    if (op === 'reduce_2' || op === 'reduce_4') {
      var stride = op === 'reduce_2' ? 2 : 4;
      if (wte.frames.length <= 1) return;
      var kept = [];
      for (var ri = 0; ri < wte.frames.length; ri += stride) kept.push(wte.frames[ri]);
      wte.frames = kept; wte.cur = 0; wte.selA = 0; wte.selB = 0;
      wteRender();
      wteStatus('Reduced to ' + kept.length + ' frame' + (kept.length === 1 ? '' : 's'));
      return;
    }
    if (op === 'double_2') {
      var doubled = [];
      for (var di = 0; di < wte.frames.length && doubled.length < WT_MAX; di++) {
        doubled.push(wte.frames[di]);
        if (doubled.length < WT_MAX) doubled.push(wte.frames[di].slice());
      }
      wte.frames = doubled;
      wteRender();
      wteStatus('Doubled to ' + doubled.length + ' frames');
      return;
    }
    var targets = wteTargetIndices();
    targets.forEach(function (idx) {
      wte.frames[idx] = wteApplySingleOp(wte.frames[idx], op);
    });
    wteRender();
    wteStatus('Applied ' + op.replace('_', ' ') + ' to ' + targets.length + ' frame' + (targets.length === 1 ? '' : 's'));
  }

  /** Apply a harmonics-domain operation to targeted frames. @param {string} op */
  function wteHarmOp(op) {
    var targets = wteTargetIndices();
    if (!targets.length) return;
    wtePush();
    targets.forEach(function (idx) {
      var sp = wtSpectrum(wte.frames[idx]), k, m;
      switch (op) {
        case 'clear_hf16': for (k = 17; k < WT_N / 2; k++) { sp.re[k] = 0; sp.im[k] = 0; } break;
        case 'clear_hf32': for (k = 33; k < WT_N / 2; k++) { sp.re[k] = 0; sp.im[k] = 0; } break;
        case 'clear_lf4': for (k = 1; k < 4; k++) { sp.re[k] = 0; sp.im[k] = 0; } break;
        case 'remove_fund': sp.re[1] = 0; sp.im[1] = 0; break;
        case 'gen_saw':
          for (k = 1; k < WT_N / 2; k++) { sp.re[k] = 0; sp.im[k] = k <= WT_HARM ? -(WT_N * 0.32 / k) : 0; }
          break;
        case 'gen_square':
          for (k = 1; k < WT_N / 2; k++) { sp.re[k] = 0; sp.im[k] = (k <= WT_HARM && (k & 1) === 1) ? -(WT_N * 0.4 / k) : 0; }
          break;
        case 'rand_low':
          for (k = 1; k <= 16; k++) {
            if (!wteHarmAllowed(k)) continue;
            var a1 = Math.random() * 2 * Math.PI, g1 = Math.random() * (WT_N * 0.25 / Math.sqrt(k));
            sp.re[k] = g1 * Math.cos(a1); sp.im[k] = g1 * Math.sin(a1);
          }
          break;
        case 'rand_all':
          for (k = 1; k <= WT_HARM; k++) {
            if (!wteHarmAllowed(k)) continue;
            var a2 = Math.random() * 2 * Math.PI, g2 = Math.random() * (WT_N * 0.2 / Math.sqrt(k));
            sp.re[k] = g2 * Math.cos(a2); sp.im[k] = g2 * Math.sin(a2);
          }
          break;
        case 'rand_phase':
          for (k = 1; k < WT_N / 2; k++) {
            m = Math.hypot(sp.re[k], sp.im[k]);
            var rp = Math.random() * 2 * Math.PI;
            sp.re[k] = m * Math.cos(rp); sp.im[k] = m * Math.sin(rp);
          }
          break;
        case 'zero_phase':
          for (k = 1; k < WT_N / 2; k++) { m = Math.hypot(sp.re[k], sp.im[k]); sp.re[k] = 0; sp.im[k] = -m; }
          break;
        case 'prog_fade':
          for (k = 1; k < WT_N / 2; k++) { var sc = Math.max(0, 1 - (k - 1) / WT_HARM); sp.re[k] *= sc; sp.im[k] *= sc; }
          break;
        case 'oct_up': {
          var nre = new Float64Array(WT_N), nim = new Float64Array(WT_N);
          for (k = 1; k * 2 < WT_N / 2; k++) { nre[k * 2] = sp.re[k]; nim[k * 2] = sp.im[k]; }
          sp.re = nre; sp.im = nim;
          break;
        }
        case 'oct_down': {
          var dre = new Float64Array(WT_N), dim = new Float64Array(WT_N);
          for (k = 2; k < WT_N / 2; k += 2) { dre[k >> 1] = sp.re[k]; dim[k >> 1] = sp.im[k]; }
          sp.re = dre; sp.im = dim;
          break;
        }
      }
      wte.frames[idx] = wteApplySingleOp(wtFromSpectrum(sp), 'normalize');
    });
    wteRender();
    wteStatus('Applied harmonic op to ' + targets.length + ' frame' + (targets.length === 1 ? '' : 's'));
  }

  /** Sort frames (selected range if >1 frames selected, else entire table). @param {string} mode */
  function wteSort(mode) {
    if (wte.frames.length < 2) return;
    var r = wteRange();
    var lo = r[1] > r[0] ? r[0] : 0, hi = r[1] > r[0] ? r[1] : wte.frames.length - 1;
    if (hi <= lo) return;
    wtePush();
    var slice = wte.frames.slice(lo, hi + 1);
    if (mode === 'reverse') {
      slice.reverse();
    } else if (mode === 'shuffle') {
      for (var i = slice.length - 1; i > 0; i--) {
        var j = Math.floor(Math.random() * (i + 1)), tmp = slice[i]; slice[i] = slice[j]; slice[j] = tmp;
      }
    } else {
      var scored = slice.map(function (f) {
        var sp = wtSpectrum(f), sum = 0, wsum = 0, peakM = 0, peakK = 1, eSum = 0;
        for (var k = 1; k < WT_N / 2; k++) {
          var m = Math.hypot(sp.re[k], sp.im[k]);
          sum += m; wsum += k * m;
          if (m > peakM) { peakM = m; peakK = k; }
        }
        for (var s = 0; s < WT_N; s++) eSum += f[s] * f[s];
        var key = 0;
        if (mode === 'centroid') key = sum > 1e-9 ? wsum / sum : 0;
        else if (mode === 'peak') key = peakK;
        else if (mode === 'fund') key = sum > 1e-9 ? Math.hypot(sp.re[1], sp.im[1]) / sum : 0;
        else if (mode === 'rms') key = Math.sqrt(eSum / WT_N);
        return { f: f, key: key };
      });
      scored.sort(function (a, b) { return a.key - b.key; });
      slice = scored.map(function (x) { return x.f; });
    }
    for (var u = 0; u < slice.length; u++) wte.frames[lo + u] = slice[u];
    wteRender();
    wteStatus('Sorted ' + slice.length + ' frames (' + mode + ')');
  }

  /** Re-cut the table (or selected range) to `n` frames morphing from first to last. @param {string} mode @param {number} n */
  function wteMorph(mode, n) {
    if (wte.frames.length < 1) return;
    var r = wteRange();
    var hasRange = r[1] > r[0];
    var maxN = hasRange ? Math.min(WT_MAX - (wte.frames.length - (r[1] - r[0] + 1)), WT_MAX) : WT_MAX;
    n = Math.max(2, Math.min(maxN, Math.round(n) || 2));
    wtePush();
    var a = hasRange ? wte.frames[r[0]] : wte.frames[0];
    var b = hasRange ? wte.frames[r[1]] : wte.frames[wte.frames.length - 1];
    var isSpec = mode === 'spectral' || mode === 'spectral_zero';
    var zeroP = mode === 'spectral_zero';
    var sa = isSpec ? wtSpectrum(a) : null, sb = isSpec ? wtSpectrum(b) : null;
    var out = [];
    for (var j = 0; j < n; j++) {
      var t = j / (n - 1);
      if (sa && sb) {
        var sp = { re: new Float64Array(WT_N), im: new Float64Array(WT_N) };
        for (var k = 1; k < WT_N / 2; k++) {
          var ma = Math.hypot(sa.re[k], sa.im[k]), mb = Math.hypot(sb.re[k], sb.im[k]);
          var m = ma + (mb - ma) * t;
          if (zeroP) {
            sp.re[k] = 0; sp.im[k] = -m;
          } else {
            var pa = Math.atan2(sa.im[k], sa.re[k]), pb = Math.atan2(sb.im[k], sb.re[k]);
            var d = pb - pa;
            d -= 2 * Math.PI * Math.round(d / (2 * Math.PI));
            var p = pa + d * t;
            sp.re[k] = m * Math.cos(p); sp.im[k] = m * Math.sin(p);
          }
        }
        out.push(wtFromSpectrum(sp));
      } else {
        var f = new Float32Array(WT_N);
        for (var i = 0; i < WT_N; i++) f[i] = a[i] + (b[i] - a[i]) * t;
        out.push(f);
      }
    }
    if (hasRange) {
      Array.prototype.splice.apply(wte.frames, [r[0], r[1] - r[0] + 1].concat(/** @type {any[]} */ (out)));
      wte.cur = r[0]; wte.selA = r[0]; wte.selB = r[0] + out.length - 1;
    } else {
      wte.frames = out;
      wte.cur = 0; wte.selA = 0; wte.selB = 0;
    }
    wteRender();
    wteStatus('Morphed to ' + out.length + ' frames (' + mode.replace('_', ' ') + ')');
  }

  // ---- safe recursive-descent wavetable formula parser (no eval / Function) ----------------------
  /** @param {string} src */
  function wteCompileFormula(src) {
    /** @type {{t: string, v: string}[]} */
    var toks = [], i = 0, n = src.length;
    while (i < n) {
      var ch = src[i];
      if (ch <= ' ') { i++; continue; }
      if ((ch >= '0' && ch <= '9') || (ch === '.' && i + 1 < n && src[i + 1] >= '0' && src[i + 1] <= '9')) {
        var s0 = i;
        while (i < n && ((src[i] >= '0' && src[i] <= '9') || src[i] === '.')) i++;
        if (i < n && (src[i] === 'e' || src[i] === 'E')) {
          i++;
          if (i < n && (src[i] === '+' || src[i] === '-')) i++;
          while (i < n && src[i] >= '0' && src[i] <= '9') i++;
        }
        toks.push({ t: 'num', v: src.slice(s0, i) });
      } else if ((ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z') || ch === '_') {
        var s1 = i;
        while (i < n && ((src[i] >= 'a' && src[i] <= 'z') || (src[i] >= 'A' && src[i] <= 'Z') || (src[i] >= '0' && src[i] <= '9') || src[i] === '_')) i++;
        toks.push({ t: 'id', v: src.slice(s1, i) });
      } else {
        var two = src.slice(i, i + 2);
        if (two === '<=' || two === '>=' || two === '==' || two === '!=') {
          toks.push({ t: 'op', v: two }); i += 2;
        } else if ('+-*/%^()?:,<>=!'.indexOf(ch) >= 0) {
          toks.push({ t: 'op', v: ch }); i++;
        } else {
          throw new Error('Unexpected character "' + ch + '"');
        }
      }
    }
    var pos = 0;
    function peek() { return toks[pos] || null; }
    function next() { return toks[pos++] || null; }
    /** @param {string} v */
    function expect(v) { var t = next(); if (!t || t.v !== v) throw new Error('Expected "' + v + '"'); }

    /** @returns {any} */
    function parseTernary() {
      var cond = parseCmp();
      if (peek() && peek().v === '?') {
        next();
        var a = parseTernary();
        expect(':');
        var b = parseTernary();
        return { k: '?:', c: cond, a: a, b: b };
      }
      return cond;
    }
    /** @returns {any} */
    function parseCmp() {
      var left = parseAdd();
      while (peek() && (peek().v === '<' || peek().v === '>' || peek().v === '<=' || peek().v === '>=' || peek().v === '==' || peek().v === '!=')) {
        var op = next().v;
        left = { k: 'bin', op: op, a: left, b: parseAdd() };
      }
      return left;
    }
    /** @returns {any} */
    function parseAdd() {
      var left = parseMul();
      while (peek() && (peek().v === '+' || peek().v === '-')) {
        var op = next().v;
        left = { k: 'bin', op: op, a: left, b: parseMul() };
      }
      return left;
    }
    /** @returns {any} */
    function parseMul() {
      var left = parseUnary();
      while (peek() && (peek().v === '*' || peek().v === '/' || peek().v === '%')) {
        var op = next().v;
        left = { k: 'bin', op: op, a: left, b: parseUnary() };
      }
      return left;
    }
    /** @returns {any} */
    function parseUnary() {
      if (peek() && (peek().v === '+' || peek().v === '-' || peek().v === '!')) {
        var op = next().v;
        return { k: 'un', op: op, a: parseUnary() };
      }
      return parsePow();
    }
    /** @returns {any} */
    function parsePow() {
      var base = parsePrimary();
      if (peek() && peek().v === '^') {
        next();
        return { k: 'bin', op: '^', a: base, b: parseUnary() };
      }
      return base;
    }
    /** @returns {any} */
    function parsePrimary() {
      var t = next();
      if (!t) throw new Error('Unexpected end of formula');
      if (t.t === 'num') return { k: 'num', v: parseFloat(t.v) };
      if (t.t === 'id') {
        if (peek() && peek().v === '(') {
          next();
          var args = [];
          if (!peek() || peek().v !== ')') {
            args.push(parseTernary());
            while (peek() && peek().v === ',') { next(); args.push(parseTernary()); }
          }
          expect(')');
          return { k: 'call', fn: t.v.toLowerCase(), args: args };
        }
        return { k: 'var', name: t.v };
      }
      if (t.v === '(') {
        var e = parseTernary();
        expect(')');
        return e;
      }
      throw new Error('Unexpected token "' + t.v + '"');
    }

    var ast = parseTernary();
    if (pos < toks.length) throw new Error('Unexpected token "' + toks[pos].v + '"');

    /** @param {any} node @param {{x:number,p:number,w:number,z:number,y:number,q:number,N:number}} env @returns {number} */
    function evalNode(node, env) {
      switch (node.k) {
        case 'num': return node.v;
        case 'var': {
          switch (node.name) {
            case 'x': return env.x;
            case 'p': return env.p;
            case 'w': return env.w;
            case 'z': return env.z;
            case 'y': case 'in': return env.y;
            case 'q': return env.q;
            case 'N': return env.N;
            case 'pi': case 'PI': return Math.PI;
            case 'tau': case 'TAU': return 2 * Math.PI;
            case 'e': case 'E': return Math.E;
            default: throw new Error('Unknown variable "' + node.name + '"');
          }
        }
        case 'un': {
          var v = evalNode(node.a, env);
          return node.op === '-' ? -v : node.op === '!' ? (v === 0 ? 1 : 0) : v;
        }
        case '?:': return evalNode(node.c, env) !== 0 ? evalNode(node.a, env) : evalNode(node.b, env);
        case 'bin': {
          var a = evalNode(node.a, env), b = evalNode(node.b, env);
          switch (node.op) {
            case '+': return a + b;
            case '-': return a - b;
            case '*': return a * b;
            case '/': return b === 0 ? 0 : a / b;
            case '%': return b === 0 ? 0 : a % b;
            case '^': return Math.pow(a, b);
            case '<': return a < b ? 1 : 0;
            case '>': return a > b ? 1 : 0;
            case '<=': return a <= b ? 1 : 0;
            case '>=': return a >= b ? 1 : 0;
            case '==': return a === b ? 1 : 0;
            case '!=': return a !== b ? 1 : 0;
          }
          return 0;
        }
        case 'call': {
          var ar = node.args, a0 = ar.length > 0 ? evalNode(ar[0], env) : 0;
          var a1 = ar.length > 1 ? evalNode(ar[1], env) : 0;
          var a2 = ar.length > 2 ? evalNode(ar[2], env) : 0;
          switch (node.fn) {
            case 'sin': return Math.sin(a0);
            case 'cos': return Math.cos(a0);
            case 'tan': return Math.tan(a0);
            case 'asin': return Math.asin(Math.max(-1, Math.min(1, a0)));
            case 'acos': return Math.acos(Math.max(-1, Math.min(1, a0)));
            case 'atan': return Math.atan(a0);
            case 'atan2': return Math.atan2(a0, a1);
            case 'sinh': return Math.sinh(a0);
            case 'cosh': return Math.cosh(a0);
            case 'tanh': return Math.tanh(a0);
            case 'abs': return Math.abs(a0);
            case 'sign': return Math.sign(a0);
            case 'sqrt': return a0 <= 0 ? 0 : Math.sqrt(a0);
            case 'pow': return Math.pow(a0, a1);
            case 'exp': return Math.exp(a0);
            case 'log': case 'ln': return a0 <= 0 ? 0 : Math.log(a0);
            case 'floor': return Math.floor(a0);
            case 'ceil': return Math.ceil(a0);
            case 'round': case 'rint': return Math.round(a0);
            case 'min': return Math.min(a0, a1);
            case 'max': return Math.max(a0, a1);
            case 'clamp': return Math.max(a1, Math.min(a2, a0));
            case 'mod': return a1 === 0 ? 0 : ((a0 % a1) + a1) % a1;
            case 'rand': return Math.random() * 2 - 1;
            case 'saw': return 1 - 2 * (((a0 * 0.5 + 0.5) % 1 + 1) % 1);
            default: throw new Error('Unknown function "' + node.fn + '"');
          }
        }
      }
      return 0;
    }
    return function (/** @type {{x:number,p:number,w:number,z:number,y:number,q:number,N:number}} */ env) {
      var r = evalNode(ast, env);
      return Number.isFinite(r) ? Math.max(-1, Math.min(1, r)) : 0;
    };
  }

  function wteRunFormula() {
    var src = (/** @type {HTMLInputElement} */ ($('#wte-formula'))).value.trim();
    if (!src || !wte.frames.length) return;
    var fn;
    try {
      fn = wteCompileFormula(src);
      // Probe once so unknown variables/functions fail before touching frames.
      fn({ x: 0, p: 0, w: 0, z: 0, y: 0, q: 0, N: wte.frames.length });
    } catch (err) {
      wteStatus('Formula error: ' + (err && err.message ? err.message : String(err)));
      return;
    }
    var targets = wteTargetIndices();
    wtePush();
    var total = wte.frames.length;
    var env = { x: 0, p: 0, w: 0, z: 0, y: 0, q: 0, N: total };
    for (var ti = 0; ti < targets.length; ti++) {
      var fi = targets[ti];
      var srcF = wte.frames[fi], dstF = new Float32Array(WT_N);
      env.q = fi;
      env.z = total > 1 ? fi / (total - 1) : 0;
      for (var si = 0; si < WT_N; si++) {
        var p = si / WT_N;
        env.p = p;
        env.x = 2 * p - 1;
        env.w = 2 * Math.PI * p;
        env.y = srcF[si];
        dstF[si] = fn(env);
      }
      wte.frames[fi] = dstF;
    }
    wteRender();
    wteScheduleLive();
    wteStatus('Formula applied to ' + targets.length + ' frame' + (targets.length === 1 ? '' : 's'));
  }

  /** Test hook: a copy of frame `i` of the open editor. @param {number} i */
  window.schachtelWte = function (i) { return wte.frames[i] ? Array.from(wte.frames[i]) : null; };

  (function wteBind() {
    var box = $('#wte-box');
    if (!box) return;
    $$('[data-wte]').forEach(function (b) {
      b.addEventListener('click', function () { wteOpen(+((/** @type {HTMLElement} */ (b)).dataset.wte || 0)); });
    });
    $('#wte-close').addEventListener('click', wteClose);
    $('#wte-apply').addEventListener('click', function () { wteApply(false); });
    var liveBtn = $('#wte-live');
    if (liveBtn) {
      liveBtn.addEventListener('click', function () {
        wte.live = !wte.live;
        liveBtn.classList.toggle('is-on', wte.live);
        liveBtn.setAttribute('aria-pressed', String(wte.live));
        if (wte.live) wteScheduleLive();
      });
    }
    var viewBtn = $('#wte-view');
    if (viewBtn) {
      viewBtn.addEventListener('click', function () {
        wte.view3d = !wte.view3d;
        viewBtn.classList.toggle('is-on', wte.view3d);
        viewBtn.setAttribute('aria-pressed', String(wte.view3d));
        wteRender();
      });
    }
    $('#wte-undo').addEventListener('click', function () {
      var prev = wte.undo.pop();
      if (prev) { wte.frames = prev; wteRender(); wteScheduleLive(); }
    });
    var copySel = function () {
      if (!wte.frames.length) return;
      var r = wteRange();
      wte.clip = wte.frames.slice(r[0], r[1] + 1).map(function (f) { return f.slice(); });
      wteStatus('Copied ' + wte.clip.length + ' frame' + (wte.clip.length === 1 ? '' : 's'));
    };
    var pasteSel = function () {
      if (!wte.clip.length || !wte.frames.length) return;
      var room = WT_MAX - wte.frames.length;
      if (room <= 0) { wteStatus('Table already has ' + WT_MAX + ' frames'); return; }
      wtePush();
      var r = wteRange();
      var ins = wte.clip.slice(0, room).map(function (f) { return f.slice(); });
      Array.prototype.splice.apply(wte.frames, [r[1] + 1, 0].concat(/** @type {any[]} */ (ins)));
      wte.selA = r[1] + 1;
      wte.selB = r[1] + ins.length;
      wte.cur = wte.selA;
      wteRender();
      wteScheduleLive();
      wteStatus('Pasted ' + ins.length + ' frame' + (ins.length === 1 ? '' : 's'));
    };
    $('#wte-copy').addEventListener('click', copySel);
    $('#wte-paste').addEventListener('click', pasteSel);

    box.addEventListener('keydown', function (e) {
      var tag = e.target && /** @type {HTMLElement} */ (e.target).tagName;
      var inText = tag === 'INPUT' || tag === 'TEXTAREA';
      if ((e.ctrlKey || e.metaKey) && e.key === 'z' && !inText) { e.preventDefault(); $('#wte-undo').click(); }
      if ((e.ctrlKey || e.metaKey) && e.key === 'c' && !inText) { e.preventDefault(); copySel(); }
      if ((e.ctrlKey || e.metaKey) && e.key === 'v' && !inText) { e.preventDefault(); pasteSel(); }
    });
    // On the window: a click on a canvas leaves the focus on the page body.
    window.addEventListener('keydown', function (e) { if (e.key === 'Escape' && !box.hidden) wteClose(); });
    $('#wte-add').addEventListener('click', function () {
      if (!wte.frames.length || wte.frames.length >= WT_MAX) return;
      wtePush();
      wte.frames.splice(wte.cur + 1, 0, wte.frames[wte.cur].slice());
      wte.cur++; wte.selA = wte.cur; wte.selB = wte.cur;
      wteRender();
      wteScheduleLive();
    });
    $('#wte-del').addEventListener('click', function () {
      if (wte.frames.length <= 1) return;
      wtePush();
      var r = wteRange(), count = r[1] - r[0] + 1;
      if (count >= wte.frames.length) count = wte.frames.length - 1;
      wte.frames.splice(r[0], count);
      wte.cur = Math.min(r[0], wte.frames.length - 1);
      wte.selA = wte.cur; wte.selB = wte.cur;
      wteRender();
      wteScheduleLive();
    });
    [['#wte-left', -1], ['#wte-right', 1]].forEach(function (d) {
      $(/** @type {string} */ (d[0])).addEventListener('click', function () {
        var j = wte.cur + /** @type {number} */ (d[1]);
        if (j < 0 || j >= wte.frames.length) return;
        wtePush();
        var t = wte.frames[j]; wte.frames[j] = wte.frames[wte.cur]; wte.frames[wte.cur] = t;
        wte.cur = j; wte.selA = j; wte.selB = j;
        wteRender();
        wteScheduleLive();
      });
    });

    var opSel = /** @type {HTMLSelectElement} */ ($('#wte-op'));
    opSel.addEventListener('change', function () { if (opSel.value) { wteFrameOp(opSel.value); wteScheduleLive(); } opSel.value = ''; });
    var harmOpSel = /** @type {HTMLSelectElement} */ ($('#wte-harm-op'));
    harmOpSel.addEventListener('change', function () { if (harmOpSel.value) { wteHarmOp(harmOpSel.value); wteScheduleLive(); } harmOpSel.value = ''; });
    var sortSel = /** @type {HTMLSelectElement} */ ($('#wte-sort'));
    sortSel.addEventListener('change', function () { if (sortSel.value) { wteSort(sortSel.value); wteScheduleLive(); } sortSel.value = ''; });
    var morphSel = /** @type {HTMLSelectElement} */ ($('#wte-morph'));
    morphSel.addEventListener('change', function () {
      if (morphSel.value) { wteMorph(morphSel.value, +(/** @type {HTMLInputElement} */ ($('#wte-morph-n')).value)); wteScheduleLive(); }
      morphSel.value = '';
    });
    var expSel = /** @type {HTMLSelectElement} */ ($('#wte-export'));
    expSel.addEventListener('change', function () { if (expSel.value) wteExport(expSel.value); expSel.value = ''; });

    ['#wte-gridx', '#wte-gridy'].forEach(function (id) {
      $(id).addEventListener('change', function () { if (wte.frames.length) wteRenderCur(); });
    });

    var formInp = /** @type {HTMLInputElement} */ ($('#wte-formula'));
    var formPre = /** @type {HTMLSelectElement} */ ($('#wte-formula-pre'));
    formPre.addEventListener('change', function () {
      if (!formPre.value) return;
      formInp.value = formPre.value;
      formPre.value = '';
      wteRunFormula();
    });
    $('#wte-formula-run').addEventListener('click', wteRunFormula);
    formInp.addEventListener('keydown', function (e) { if (e.key === 'Enter') { e.preventDefault(); wteRunFormula(); } });

    var wave = /** @type {HTMLCanvasElement} */ ($('#wte-wave'));
    /** Apply brush tools (`smooth_draw`, `noise`, `nudge`) around sample index `center`. @param {Float32Array} f */
    var applyBrush = function (f, tool, center, dv) {
      var rad = 48, lo = Math.max(0, center - rad), hi = Math.min(WT_N - 1, center + rad);
      if (tool === 'smooth_draw') {
        var cp = f.slice();
        for (var si = lo; si <= hi; si++) {
          var prev = cp[(si + WT_N - 1) % WT_N], next = cp[(si + 1) % WT_N];
          f[si] = 0.25 * prev + 0.5 * cp[si] + 0.25 * next;
        }
      } else if (tool === 'noise') {
        for (var ni = lo; ni <= hi; ni++) {
          var env = 1 - Math.abs(ni - center) / (rad + 1);
          f[ni] = Math.max(-1, Math.min(1, f[ni] + (Math.random() * 2 - 1) * 0.25 * env));
        }
      } else if (tool === 'nudge') {
        for (var ui = lo; ui <= hi; ui++) {
          var w = 0.5 + 0.5 * Math.cos(Math.PI * (ui - center) / (rad + 1));
          f[ui] = Math.max(-1, Math.min(1, f[ui] + dv * w));
        }
      }
    };
    /** Scrub frame index from vertical pointer position when in 3D view. @param {PointerEvent} e */
    var scrub3d = function (e) {
      var r = wave.getBoundingClientRect();
      var y = Math.max(0, Math.min(1, (e.clientY - r.top) / r.height));
      var idx = Math.round((1 - y) * Math.max(0, wte.frames.length - 1));
      if (idx !== wte.cur) { wte.cur = idx; wte.selA = idx; wte.selB = idx; wteRender(); }
    };
    wave.addEventListener('pointerdown', function (e) {
      var f = wte.frames[wte.cur];
      if (!f || e.button !== 0) return;
      if (wte.view3d) {
        wave.setPointerCapture(e.pointerId);
        wte.drag = { tool: 'scrub3d' };
        scrub3d(e);
        return;
      }
      wtePush();
      wave.setPointerCapture(e.pointerId);
      var p = wtePoint(wave, e);
      var tool = /** @type {HTMLSelectElement} */ ($('#wte-tool')).value;
      wte.drag = { tool: tool, start: p, last: p, base: f.slice() };
      if (tool === 'pencil') {
        var gr = wteGrid();
        if (gr.x > 0) {
          var step = Math.round(WT_N / gr.x), c0 = Math.floor(p.rawX * gr.x) * step;
          wteSegment(f, c0, p.v, Math.min(WT_N - 1, c0 + step - 1), p.v);
        } else {
          f[p.i] = p.v;
        }
      } else if (tool === 'smooth_draw' || tool === 'noise') {
        applyBrush(f, tool, p.i, 0);
      }
      wteRenderCur();
    });
    wave.addEventListener('pointermove', function (e) {
      if (!wte.drag) return;
      if (wte.drag.tool === 'scrub3d') { scrub3d(e); return; }
      var f = wte.frames[wte.cur], p = wtePoint(wave, e), tool = wte.drag.tool;
      if (tool === 'pencil') {
        var gr = wteGrid();
        if (gr.x > 0) {
          var step = Math.round(WT_N / gr.x), c0 = Math.floor(p.rawX * gr.x) * step;
          wteSegment(f, c0, p.v, Math.min(WT_N - 1, c0 + step - 1), p.v);
        } else {
          wteSegment(f, wte.drag.last.i, wte.drag.last.v, p.i, p.v);
        }
      } else if (tool === 'smooth_draw' || tool === 'noise' || tool === 'nudge') {
        applyBrush(f, tool, p.i, p.v - wte.drag.last.v);
      } else {
        f.set(wte.drag.base);
        wteShapeStroke(f, tool, wte.drag.start.i, wte.drag.start.v, p.i, p.v);
      }
      wte.drag.last = p;
      wteRenderCur();
    });
    var endWave = function () {
      if (wte.drag) {
        var wasDraw = wte.drag.tool !== 'scrub3d';
        wte.drag = null;
        if (wasDraw) { wteDrawHarm(); wteScheduleLive(); }
      }
    };
    wave.addEventListener('pointerup', endWave);
    wave.addEventListener('pointercancel', endWave);

    // Harmonics: drag sets each harmonic's level (dB, top = loudest), keeping its phase.
    var harm = /** @type {HTMLCanvasElement} */ ($('#wte-harm'));
    /** @param {PointerEvent} e */
    var harmAt = function (e) {
      var r = harm.getBoundingClientRect();
      var k = Math.max(1, Math.min(WT_HARM, Math.floor((e.clientX - r.left) / r.width * WT_HARM) + 1));
      var db = Math.max(-60, Math.min(0, -60 * (e.clientY - r.top) / r.height));
      return { k: k, db: db };
    };
    /** @param {number} k @param {number} db */
    var setHarm = function (k, db) {
      if (!wteHarmAllowed(k)) return;
      var d = wte.harmDrag, re = d.sp.re[k], im = d.sp.im[k], m = Math.hypot(re, im);
      var target = db <= -59.5 ? 0 : d.peak * Math.pow(10, db / 20);
      if (m > 1e-12) { d.sp.re[k] = re / m * target; d.sp.im[k] = im / m * target; } else { d.sp.re[k] = 0; d.sp.im[k] = -target; }
    };
    harm.addEventListener('pointerdown', function (e) {
      var f = wte.frames[wte.cur];
      if (!f || e.button !== 0) return;
      wtePush();
      harm.setPointerCapture(e.pointerId);
      var hd = wteHarmDb(f), p = harmAt(e);
      wte.harmDrag = { sp: hd.sp, peak: hd.peak, last: p };
      setHarm(p.k, p.db);
      wte.frames[wte.cur] = wtFromSpectrum(hd.sp);
      wteRenderCur(); wteDrawHarm();
    });
    harm.addEventListener('pointermove', function (e) {
      var d = wte.harmDrag;
      if (!d) return;
      var p = harmAt(e), k0 = Math.min(d.last.k, p.k), k1 = Math.max(d.last.k, p.k);
      for (var k = k0; k <= k1; k++) {
        var t = k1 === k0 ? 1 : (k - d.last.k) / (p.k - d.last.k);
        setHarm(k, d.last.db + (p.db - d.last.db) * t);
      }
      d.last = p;
      wte.frames[wte.cur] = wtFromSpectrum(d.sp);
      wteRenderCur(); wteDrawHarm();
    });
    var endHarm = function () { if (wte.harmDrag) { wte.harmDrag = null; wteDrawHarm(); wteScheduleLive(); } };
    harm.addEventListener('pointerup', endHarm);
    harm.addEventListener('pointercancel', endHarm);

    // Phases: drag sets each harmonic's phase (-π..π, top = +π, bottom = -π), keeping its level.
    var phaseC = /** @type {HTMLCanvasElement} */ ($('#wte-phase'));
    if (phaseC) {
      /** @param {PointerEvent} e */
      var phaseAt = function (e) {
        var r = phaseC.getBoundingClientRect();
        var k = Math.max(1, Math.min(WT_HARM, Math.floor((e.clientX - r.left) / r.width * WT_HARM) + 1));
        var ph = Math.max(-Math.PI, Math.min(Math.PI, (0.5 - (e.clientY - r.top) / r.height) * 2 * Math.PI));
        return { k: k, ph: ph };
      };
      /** @param {number} k @param {number} ph */
      var setPhase = function (k, ph) {
        if (!wteHarmAllowed(k)) return;
        var d = wte.phaseDrag, m = Math.hypot(d.sp.re[k], d.sp.im[k]);
        if (m > 1e-12) { d.sp.re[k] = m * Math.cos(ph); d.sp.im[k] = m * Math.sin(ph); }
      };
      phaseC.addEventListener('pointerdown', function (e) {
        var f = wte.frames[wte.cur];
        if (!f || e.button !== 0) return;
        wtePush();
        phaseC.setPointerCapture(e.pointerId);
        var sp = wtSpectrum(f), p = phaseAt(e);
        wte.phaseDrag = { sp: sp, last: p };
        setPhase(p.k, p.ph);
        wte.frames[wte.cur] = wtFromSpectrum(sp);
        wteRenderCur(); wteDrawHarm();
      });
      phaseC.addEventListener('pointermove', function (e) {
        var d = wte.phaseDrag;
        if (!d) return;
        var p = phaseAt(e), k0 = Math.min(d.last.k, p.k), k1 = Math.max(d.last.k, p.k);
        for (var k = k0; k <= k1; k++) {
          var t = k1 === k0 ? 1 : (k - d.last.k) / (p.k - d.last.k);
          setPhase(k, d.last.ph + (p.ph - d.last.ph) * t);
        }
        d.last = p;
        wte.frames[wte.cur] = wtFromSpectrum(d.sp);
        wteRenderCur(); wteDrawHarm();
      });
      var endPhase = function () { if (wte.phaseDrag) { wte.phaseDrag = null; wteDrawHarm(); wteScheduleLive(); } };
      phaseC.addEventListener('pointerup', endPhase);
      phaseC.addEventListener('pointercancel', endPhase);
    }
  })();

  /** @type {Element|null} */
  var meterVoicesEl = null;
  /** @type {Element|null} */
  var meterCpuEl = null;
  /** @type {Element|null} */
  var meterCpuValEl = null;

  window.schachtel = {
    receive: function (m) {
      switch (m.t) {
        case 'params': if (m.theme) setTheme(m.theme, false); if (m.zoom) setZoom(m.zoom); build(m.list); renderClips(); break;
        case 'clips':
          clipUsed = m.used || [];
          renderClips();
          break;
        case 'note-clips':
          noteClips = m.clips || [];
          renderClips();
          break;
        case 'lfo-curves':
          if (m.curves) { for (var ci = 0; ci < 10; ci++) lfoCurves[ci] = m.curves[ci] || []; drawLfo(); }
          break;
        case 'lfo-paths':
          if (m.paths) { for (var pi = 0; pi < 10; pi++) lfoPaths[pi] = m.paths[pi] || []; drawLfo(); }
          break;
        case 'vel-note-curves':
          velNoteCurves = { vel: m.vel || [], note: m.note || [] };
          if (curveMode === 'vel' || curveMode === 'note') renderCurveEditor();
          break;
        case 'fx-order': fxSetOrder(m.rack || 0, m.order); break;
        case 'routes':
          if (m.meta) modMeta = m.meta;
          modRoutes = m.list || [];
          if (routeDrag) routesPending = true; else renderRoutes();
          break;
        case 'zoom':
          setZoom(m.value);
          $('#zoom-msg').textContent = m.ok === false ? 'The host did not allow resizing the window.' : '';
          break;
        case 'param': {
          var p = params[m.id];
          if (!p) return;
          if (active !== m.id) p.v = m.v;
          p.text = m.text;
          render(m.id);
          if (m.id === 'clip_active') renderClips();
          break;
        }
        case 'saved':
          if (m.ok) { closeSave(); $('#status').textContent = 'Preset saved'; }
          else if (m.error === 'exists') { saveOverwrite = true; $('#save-ok').textContent = 'Replace'; setSaveMsg(m.text, true); }
          else setSaveMsg(m.text, true);
          break;
        case 'preset':
          preset = { key: m.key, name: m.name, list: m.list || [], values: m.values || {}, comment: m.comment || '' };
          $('#preset-name').title = preset.comment || 'Presets';
          markPreset();
          renderBrowse();
          break;
        case 'presets':
          preset.list = m.list || [];
          if (m.key) { preset.key = m.key; preset.name = m.name; }
          markPreset();
          renderBrowse();
          break;
        case 'preset-op':
          if (m.ok) setBrMsg(m.op === 'preset-delete' ? 'Preset file deleted.' : 'Preset renamed.', false);
          else setBrMsg(m.text || 'Could not ' + (m.op === 'preset-delete' ? 'delete' : 'rename') + ' the preset.', true);
          break;
        case 'ab':
          if (m.state && m.state.slots) { ab = m.state; renderAB(); }
          break;
        case 'samples': if (m.gr_xy) grXy = [m.gr_xy[0] || null, m.gr_xy[1] || null, m.gr_xy[2] || null]; samples(m.list || []); if (m.irs) irBoxes(m.irs); if (m.tuning !== undefined) tuningBox(m.tuning); break;
        case 'dropped-tuning':
          hideDropZones();
          send({ t: 'tuning' });
          break;
        case 'tuning-error':
          $('#status').textContent = m.text;
          break;
        case 'dropped':
          $$('.sample').forEach(function (b) { b.classList.remove('drag'); });
          $$('#wte-frames canvas.is-drop').forEach(function (el) { el.classList.remove('is-drop'); });
          hideDropZones();
          if (wte.slot >= 0 && wte.dropFrame !== null) {
            send({ t: 'wt-drop-frame', slot: wte.slot, frame: wte.dropFrame });
            wteStatus('Loading dropped audio into frame ' + (wte.dropFrame + 1) + '…');
            wte.dropFrame = null;
          } else if (dropIr !== null) {
            send({ t: 'ir', rack: dropIr });
          } else if (dropSlot !== null && dropMode && dropMode.indexOf('as:') === 0) {
            // Load as a sample and switch the osc to that engine (Sampler, Granular, Spectral);
            // granular and spectral are set to read the sample, not the wavetable.
            var dn = dropSlot + 1, eng = +dropMode.slice(3), tp = params['osc' + dn + '_type'];
            if (tp && tp.steps) oneShot(tp.id, eng / tp.steps);
            var srcId = eng === 2 ? 'osc' + dn + '_gr_src' : eng === 3 ? 'osc' + dn + '_sp_src' : null;
            if (srcId && params[srcId]) oneShot(srcId, 0);
            send({ t: 'sample', slot: dropSlot });
            if (m.skipped) $('#status').textContent = m.skipped;
          } else if (dropSlot !== null && dropMode) {
            send({ t: 'wavetable-file', slot: dropSlot, mode: dropMode });
            if (m.skipped) $('#status').textContent = m.skipped;
          } else if (dropSlot !== null) {
            send({ t: 'sample', slot: dropSlot });
            // Mixed drops (kick.wav + pad.flac): say which files were left out.
            if (m.skipped) $('#status').textContent = m.skipped;
          } else $('#status').textContent = 'Drop the file on an oscillator\'s display';
          dropSlot = null;
          dropMode = null;
          dropIr = null;
          $$('.ir-box').forEach(function (b) { b.classList.remove('drag'); });
          break;
        case 'dropped-preset':
          $$('.sample').forEach(function (b) { b.classList.remove('drag'); });
          dropSlot = null;
          send({ t: 'import-preset' });
          break;
        case 'import-report':
          showImportReport(m);
          break;
        case 'wavetables':
          updateWavetables(m);
          wteTables(m);
          break;
        case 'wt-frames': wteFrames(m); break;
        case 'wt-frame-replaced': wteFrameReplaced(m); break;
        case 'wt-exported': wteExported(m); break;
        case 'wt-switch':
          if (typeof m.slot === 'number') {
            var wtp = params['osc' + (m.slot + 1) + '_type'];
            if (wtp) oneShot(wtp.id, 0);
          }
          break;
        case 'sample-error':
          if (!wteError(m.text, typeof m.slot === 'number' ? m.slot : null)) sampleError(m.text, typeof m.slot === 'number' ? m.slot : dropSlot);
          break;
        case 'viz': drawScope(m.pts); break;
        case 'grains':
          if (m.slots) {
            for (var gi = 0; gi < 3; gi++) {
              if (m.slots[gi]) {
                grainSlots[gi] = m.slots[gi];
                if (paramIdx('osc' + (gi + 1) + '_type') === 2) dirty.osc[gi] = true;
              }
            }
            if (!paintBatching) flushPaint();
          }
          break;
        case 'spectrum':
          if (m.slots) {
            for (var si = 0; si < 3; si++) {
              if (m.slots[si]) {
                spectrumSlots[si] = m.slots[si];
                if (paramIdx('osc' + (si + 1) + '_type') === 3) dirty.osc[si] = true;
              }
            }
            if (!paintBatching) flushPaint();
          }
          break;
        case 'levels': if (mixShown) showLevels(m.db || []); break;
        case 'meters': {
          if (m.sr && m.sr !== hostSr) { hostSr = m.sr; dirty.footer = true; if (!paintBatching) flushPaint(); }
          var vEl = meterVoicesEl || (meterVoicesEl = $('#m-voices b'));
          if (vEl) vEl.textContent = m.voices;
          var cpu = meterCpuEl || (meterCpuEl = $('#m-cpu'));
          if (cpu) {
            var cEl = meterCpuValEl || (meterCpuValEl = $('b', cpu));
            if (cEl) cEl.textContent = m.cpu.toFixed(1);
            cpu.classList.toggle('warn', m.cpu >= 70);
          }
          break;
        }
      }
    },
    receiveBatch: function (list) {
      if (!Array.isArray(list) || !list.length) return;
      paintBatching = true;
      try {
        for (var i = 0; i < list.length; i++) window.schachtel.receive(list[i]);
      } finally {
        paintBatching = false;
        flushPaint();
      }
    },
    param: function (id) { return params[id]; },
  };

  // ---- Mix page: vertical faders --------------------------------------------------------------
  function paintFader(el, p) {
    var v = Math.max(0, Math.min(1, p.v)), pct = (v * 100).toFixed(1) + '%';
    $('.vf-fill', el).style.height = pct;
    $('.vf-cap', el).style.bottom = pct;
    el.setAttribute('aria-valuemin', '0');
    el.setAttribute('aria-valuemax', '1');
    el.setAttribute('aria-valuenow', v.toFixed(3));
    el.setAttribute('aria-valuetext', p.text);
    var val = el.nextElementSibling;
    if (val && val.classList.contains('vf-val')) val.textContent = p.text;
  }

  function bindFader(el, p) {
    el.title = p.info || p.name;
    var val = document.createElement('span');
    val.className = 'vf-val';
    el.parentNode.insertBefore(val, el.nextSibling);
    var track = $('.vf-track', el), dragging = false;
    var at = function (e) {
      var r = track.getBoundingClientRect();
      return Math.max(0, Math.min(1, 1 - (e.clientY - r.top) / r.height));
    };
    el.addEventListener('pointerdown', function (e) {
      el.setPointerCapture(e.pointerId);
      el.focus();
      dragging = true;
      begin(p.id);
      set(p.id, at(e));
      render(p.id);
      e.preventDefault();
    });
    el.addEventListener('pointermove', function (e) { if (dragging) { set(p.id, at(e)); render(p.id); } });
    var stop = function () { if (dragging) { dragging = false; end(p.id); } };
    el.addEventListener('pointerup', stop);
    el.addEventListener('pointercancel', stop);
    el.addEventListener('lostpointercapture', stop);
    el.addEventListener('dblclick', function () { oneShot(p.id, p.def); render(p.id); });
    el.addEventListener('keydown', function (e) {
      var fine = e.shiftKey ? 0.001 : 0.01;
      var d = { ArrowUp: fine, ArrowRight: fine, ArrowDown: -fine, ArrowLeft: -fine, PageUp: 0.1, PageDown: -0.1 }[e.key];
      var v = null;
      if (d !== undefined) v = p.v + d;
      else if (e.key === 'Home') v = 0;
      else if (e.key === 'End') v = 1;
      else if (e.key === 'Delete' || e.key === 'Backspace') v = p.def;
      if (v === null) return;
      e.preventDefault();
      oneShot(p.id, Math.max(0, Math.min(1, v)));
      render(p.id);
    });
  }

  // ---- Matrix page: every route with all of its fields ----------------------------------------
  function routeSelect(list, cur, label, onChange) {
    var sel = document.createElement('select');
    sel.className = 'mx-sel';
    sel.setAttribute('aria-label', label);
    (list || []).forEach(function (o) {
      var opt = document.createElement('option');
      opt.value = o.i;
      opt.textContent = o.label;
      if (o.i === cur) opt.selected = true;
      sel.appendChild(opt);
    });
    sel.addEventListener('change', function () { onChange(+sel.value); });
    return sel;
  }

  function routeToggle(cls, text, pressed, title, onClick) {
    var b = document.createElement('button');
    b.className = 'mxp-tog ' + cls;
    b.textContent = text;
    b.title = title;
    b.setAttribute('aria-pressed', String(pressed));
    b.addEventListener('click', onClick);
    return b;
  }

  // Unipolar 0..100 % bar for a route's output level (drag sideways, double-click = 100 %).
  function outputBar(r, idx, out) {
    var bar = document.createElement('span');
    bar.className = 'mx-bar';
    var fill = document.createElement('b');
    var level = function () { return r.out === undefined ? 1 : r.out; };
    var setBar = function (o) {
      fill.style.left = '0';
      fill.style.width = (o * 100).toFixed(1) + '%';
      bar.title = 'Output ' + Math.round(o * 100) + ' %';
      if (out) out.textContent = Math.round(o * 100) + ' %';
      barValue(bar, o);
    };
    var put = function (o) {
      r.out = o;
      setBar(o);
      send({ t: 'route', op: 'set', index: idx, out: o });
    };
    barSlider(bar, 'out' + idx, 'Route ' + (idx + 1) + ' output', 0, 1, level, put);
    setBar(level());
    bar.appendChild(fill);
    var drag = false, x0 = 0, o0 = 1;
    bar.addEventListener('pointerdown', function (e) {
      if (matrixLocked) return;
      bar.setPointerCapture(e.pointerId);
      drag = true; routeDrag = true; x0 = e.clientX; o0 = level();
    });
    bar.addEventListener('pointermove', function (e) {
      if (!drag) return;
      var no = Math.max(0, Math.min(1, o0 + (e.clientX - x0) / (e.shiftKey ? 400 : 100)));
      put(+no.toFixed(3));
    });
    var stop = function () {
      if (!drag) return;
      drag = false; routeDrag = false;
      if (routesPending) { routesPending = false; renderRoutes(); }
    };
    bar.addEventListener('pointerup', stop);
    bar.addEventListener('pointercancel', stop);
    bar.addEventListener('lostpointercapture', stop);
    bar.addEventListener('dblclick', function () {
      if (!matrixLocked) put(1);
    });
    return bar;
  }

  // ---- Drawn route curves (curve DRAW): x = source value, y = output, both 0..1 -------------
  var CURVE_DRAW = 5;
  var editRoute = -1;
  /** @type {'route'|'vel'|'note'} */
  var curveMode = 'route';
  var RC_PRESETS = {
    linear: [[0, 0, 0], [1, 1, 0]],
    inverse: [[0, 1, 0], [1, 0, 0]],
    'ease-in': [[0, 0, 0.5], [1, 1, 0]],
    'ease-out': [[0, 0, -0.5], [1, 1, 0]],
    steps: [[0, 0, 0], [0.249, 0, 0], [0.25, 0.333, 0], [0.499, 0.333, 0], [0.5, 0.667, 0], [0.749, 0.667, 0], [0.75, 1, 0], [1, 1, 0]]
  };
  function routePts(r) {
    var p = (r && r.pts) || [];
    return (p.length >= 2 ? p : RC_PRESETS.linear).map(function (q) { return { x: q[0], y: q[1], curve: q[2] || 0 }; });
  }
  function globalCurvePts(which) {
    var p = velNoteCurves[which] || [];
    return (p.length >= 2 ? p : RC_PRESETS.linear).map(function (q) { return { x: q[0], y: q[1], curve: q[2] || 0 }; });
  }
  function activeEditorPts() {
    if (curveMode === 'vel' || curveMode === 'note') return globalCurvePts(curveMode);
    return routePts(modRoutes[editRoute]);
  }
  function sendActiveEditorPts(pts) {
    var list = pts.map(function (q) { return [+q.x.toFixed(4), +q.y.toFixed(4), +(q.curve || 0).toFixed(4)]; });
    if (curveMode === 'vel' || curveMode === 'note') {
      velNoteCurves[curveMode] = list;
      send({ t: 'vel-note-curve', which: curveMode, points: list });
      return;
    }
    sendRoutePts(editRoute, pts);
  }
  function sendRoutePts(idx, pts) {
    var list = pts.map(function (q) { return [+q.x.toFixed(4), +q.y.toFixed(4), +(q.curve || 0).toFixed(4)]; });
    if (modRoutes[idx]) modRoutes[idx].pts = list;
    send({ t: 'route', op: 'set', index: idx, pts: list });
  }
  var RC = { W: 480, H: 140, pad: 8 };
  function rcX(x) { return RC.pad + x * (RC.W - 2 * RC.pad); }
  function rcY(y) { return RC.H - RC.pad - y * (RC.H - 2 * RC.pad); }
  function drawRouteCurve(pts) {
    var svg = $('#mxp-ced-svg');
    if (!svg) return;
    // Draw in real pixels so points and handles keep their shape at any width.
    RC.W = Math.max(120, svg.clientWidth || 480);
    svg.setAttribute('viewBox', '0 0 ' + RC.W + ' ' + RC.H);
    var out = '';
    var px = function (v) { return Math.round(v) + 0.5; };
    for (var g = 1; g < 4; g++) {
      out += '<line class="rc-grid" x1="' + px(rcX(g / 4)) + '" y1="' + RC.pad + '" x2="' + px(rcX(g / 4)) + '" y2="' + (RC.H - RC.pad) + '"/>';
      out += '<line class="rc-grid" x1="' + RC.pad + '" y1="' + px(rcY(g / 4)) + '" x2="' + (RC.W - RC.pad) + '" y2="' + px(rcY(g / 4)) + '"/>';
    }
    out += '<line class="rc-diag" x1="' + rcX(0) + '" y1="' + rcY(0) + '" x2="' + rcX(1) + '" y2="' + rcY(1) + '"/>';
    var d = '';
    for (var j = 0; j <= 120; j++) {
      var ux = j / 120;
      d += (j ? ' L' : 'M') + rcX(ux).toFixed(1) + ' ' + rcY(msegEval(pts, ux)).toFixed(1);
    }
    out += '<path class="rc-path" d="' + d + '"/>';
    for (var q = 0; q < pts.length; q++) {
      if (q < pts.length - 1 && pts[q + 1].x - pts[q].x > 0.04) {
        var mx = (pts[q].x + pts[q + 1].x) / 2;
        out += '<circle class="mseg-handle" data-seg="' + q + '" cx="' + rcX(mx).toFixed(1) + '" cy="' + rcY(msegEval(pts, mx)).toFixed(1) + '" r="4"/>';
      }
      out += '<rect class="mseg-node" data-node="' + q + '" x="' + (rcX(pts[q].x) - 4).toFixed(1) + '" y="' + (rcY(pts[q].y) - 4).toFixed(1) + '" width="8" height="8"/>';
    }
    svg.innerHTML = out;
  }
  function renderCurveEditor() {
    var ced = $('#mxp-ced');
    if (!ced) return;
    if (curveMode === 'vel' || curveMode === 'note') {
      ced.hidden = false;
      $('#mxp-ced-title').textContent = curveMode === 'vel' ? 'Global Velocity curve (input → scaled velocity)' : 'Global Note / Keytrack curve';
      drawRouteCurve(globalCurvePts(curveMode));
      return;
    }
    var r = modRoutes[editRoute];
    var show = !!r && r.curve === CURVE_DRAW;
    ced.hidden = !show;
    if (!show) { editRoute = -1; return; }
    var lab = function (list, i) { var o = (list || []).filter(function (e) { return e.i === i; })[0]; return o ? o.label : '?'; };
    var n = editRoute + 1;
    $('#mxp-ced-title').textContent = 'Route ' + (n < 10 ? '0' + n : n) + ' curve · ' + lab(modMeta.sources, r.src) + ' → ' + lab(modMeta.targets, r.dst);
    drawRouteCurve(routePts(r));
  }
  function initCurveEditor() {
    var svg = $('#mxp-ced-svg');
    if (!svg) return;
    var drag = null;
    var toUnit = function (e) {
      var b = svg.getBoundingClientRect();
      var px = (e.clientX - b.left) / Math.max(1, b.width) * RC.W, py = (e.clientY - b.top) / Math.max(1, b.height) * RC.H;
      return {
        x: Math.max(0, Math.min(1, (px - RC.pad) / (RC.W - 2 * RC.pad))),
        y: Math.max(0, Math.min(1, (RC.H - RC.pad - py) / (RC.H - 2 * RC.pad)))
      };
    };
    svg.addEventListener('pointerdown', function (e) {
      if (curveMode === 'route' && !modRoutes[editRoute]) return;
      var t = e.target, pts = activeEditorPts();
      if (t.dataset && t.dataset.node != null) drag = { kind: 'node', i: +t.dataset.node, pts: pts };
      else if (t.dataset && t.dataset.seg != null) drag = { kind: 'seg', i: +t.dataset.seg, pts: pts, y0: e.clientY, c0: pts[+t.dataset.seg].curve };
      else return;
      routeDrag = true;
      svg.setPointerCapture(e.pointerId);
      e.preventDefault();
    });
    svg.addEventListener('pointermove', function (e) {
      if (!drag) return;
      var pts = drag.pts, u = toUnit(e);
      if (drag.kind === 'node') {
        var i = drag.i, last = pts.length - 1;
        var lo = i === 0 ? 0 : pts[i - 1].x + 0.001, hi = i === last ? 1 : pts[i + 1].x - 0.001;
        pts[i].x = i === 0 ? 0 : (i === last ? 1 : Math.max(lo, Math.min(hi, u.x)));
        pts[i].y = u.y;
      } else {
        var a = pts[drag.i], b = pts[drag.i + 1], dir = b.y >= a.y ? 1 : -1;
        a.curve = Math.max(-1, Math.min(1, drag.c0 + dir * (e.clientY - drag.y0) / 60));
      }
      drawRouteCurve(pts);
    });
    var end = function () {
      if (!drag) return;
      var d = drag;
      drag = null;
      routeDrag = false;
      sendActiveEditorPts(d.pts);
      if (routesPending) { routesPending = false; renderRoutes(); }
    };
    svg.addEventListener('pointerup', end);
    svg.addEventListener('pointercancel', end);
    svg.addEventListener('dblclick', function (e) {
      if (curveMode === 'route' && !modRoutes[editRoute]) return;
      var pts = activeEditorPts(), t = e.target;
      if (t.dataset && t.dataset.node != null) {
        var i = +t.dataset.node;
        if (i > 0 && i < pts.length - 1) pts.splice(i, 1);
      } else if (pts.length < 16) {
        var u = toUnit(e), k = 1;
        while (k < pts.length && pts[k].x < u.x) k++;
        if (u.x > 0 && u.x < 1) pts.splice(k, 0, { x: u.x, y: u.y, curve: 0 });
      }
      sendActiveEditorPts(pts);
      drawRouteCurve(pts);
    });
    $$('[data-rcurve]').forEach(function (b) {
      b.addEventListener('click', function () {
        var pr = RC_PRESETS[b.dataset.rcurve];
        if (!pr) return;
        if (curveMode === 'route' && !modRoutes[editRoute]) return;
        var pts = pr.map(function (q) { return { x: q[0], y: q[1], curve: q[2] }; });
        sendActiveEditorPts(pts);
        drawRouteCurve(pts);
      });
    });
    $('#mxp-ced-close').addEventListener('click', function () { curveMode = 'route'; editRoute = -1; renderMatrixPage(); });
    window.addEventListener('resize', function () { if (curveMode !== 'route' || editRoute >= 0) renderCurveEditor(); });
  }

  function renderMatrixPage() {
    var box = $('#mxp-rows');
    if (!box) return;
    var panel = box.closest('.mxp');
    if (panel) panel.classList.toggle('is-locked', matrixLocked);
    $('#mxp-count').textContent = modRoutes.length + '/64';
    $('#mxp-add').disabled = matrixLocked || modRoutes.length >= 64;
    if ($('#mx-add')) $('#mx-add').disabled = matrixLocked || modRoutes.length >= 64;
    box.innerHTML = '';
    if (!modRoutes.length) {
      var emp = document.createElement('div');
      emp.className = 'mx-empty';
      emp.textContent = 'No routes yet · + Route adds one';
      box.appendChild(emp);
      renderCurveEditor();
      return;
    }
    modRoutes.forEach(function (r, idx) {
      var n = idx + 1;
      var setR = function (patch) { if (matrixLocked) return; var m = { t: 'route', op: 'set', index: idx }; for (var k in patch) m[k] = patch[k]; send(m); };
      var row = document.createElement('div');
      row.className = 'mxp-row' + (r.muted ? ' is-muted' : '');
      row.setAttribute('role', 'listitem');

      var num = document.createElement('span');
      num.className = 'mxp-num';
      num.textContent = n < 10 ? '0' + n : String(n);

      var amt = document.createElement('span');
      amt.className = 'mxp-amt';
      var amtVal = document.createElement('span');
      amtVal.className = 'mxp-amt-val';
      amt.appendChild(amountBar(r, idx, amtVal));
      amt.appendChild(amtVal);

      var dest = document.createElement('span');
      dest.className = 'mx-dest-wrap';
      var dot = document.createElement('i');
      dot.className = 'sq';
      dot.style.background = groupVar(((modMeta.targets || [])[r.dst] || { grp: 'mod' }).grp);
      dest.appendChild(dot);
      var dstSel = routeSelect(modMeta.targets, r.dst, 'Route ' + n + ' destination', function (v) { setR({ dst: v }); });
      dstSel.disabled = matrixLocked;
      dest.appendChild(dstSel);

      var del = document.createElement('button');
      del.className = 'mx-del';
      del.textContent = '×';
      del.title = 'Remove route ' + n;
      del.disabled = matrixLocked;
      del.addEventListener('click', function () { if (!matrixLocked) send({ t: 'route', op: 'del', index: idx }); });

      row.appendChild(num);
      var src = routeSelect(modMeta.sources, r.src, 'Route ' + n + ' source', function (v) { setR({ src: v }); });
      src.disabled = matrixLocked;
      markSource(src);
      row.appendChild(src);
      var curve = document.createElement('span');
      curve.className = 'mxp-curve';
      var crvSel = routeSelect(modMeta.curves, r.curve, 'Route ' + n + ' curve', function (v) {
        if (v === CURVE_DRAW) { curveMode = 'route'; editRoute = idx; }
        setR({ curve: v });
      });
      crvSel.disabled = matrixLocked;
      curve.appendChild(crvSel);
      if (r.curve === CURVE_DRAW) {
        var draw = document.createElement('button');
        draw.className = 'mxp-draw';
        draw.textContent = '✎';
        draw.title = 'Edit the drawn curve of route ' + n;
        draw.setAttribute('aria-label', 'Edit the drawn curve of route ' + n);
        draw.setAttribute('aria-pressed', String(curveMode === 'route' && editRoute === idx));
        draw.addEventListener('click', function () { curveMode = 'route'; editRoute = editRoute === idx ? -1 : idx; renderMatrixPage(); });
        curve.appendChild(draw);
      }
      row.appendChild(curve);
      row.appendChild(amt);
      var polB = routeToggle('mxp-pol', r.bipolar ? 'Bi' : 'Uni', r.bipolar, 'Bipolar: the source swings both ways around the target', function () { setR({ bipolar: !r.bipolar }); });
      polB.disabled = matrixLocked;
      row.appendChild(polB);
      row.appendChild(dest);
      var aux = routeSelect(modMeta.sources, r.aux, 'Route ' + n + ' aux source', function (v) { setR({ aux: v }); });
      aux.disabled = matrixLocked;
      markSource(aux);
      row.appendChild(aux);
      var auxCrv = routeSelect(modMeta.curves, r.aux_curve || 0, 'Route ' + n + ' aux curve', function (v) { setR({ aux_curve: v }); });
      auxCrv.disabled = matrixLocked || !r.aux;
      row.appendChild(auxCrv);
      var inv = routeToggle('mxp-inv', 'Inv', !!r.aux_inv, 'Invert the aux source: more aux turns route ' + n + ' down', function () { setR({ aux_inv: !r.aux_inv }); });
      inv.disabled = matrixLocked || !r.aux;
      row.appendChild(inv);
      var slew = document.createElement('span');
      slew.className = 'mxp-slew';
      var mkSlew = function (field, label) {
        var inp = document.createElement('input');
        inp.type = 'number';
        inp.min = '0';
        inp.max = '2000';
        inp.step = '1';
        inp.className = 'mxp-slew-in';
        inp.value = String(Math.round(r[field] || 0));
        inp.title = 'Route ' + n + ' ' + label + ' slew (ms)';
        inp.setAttribute('aria-label', 'Route ' + n + ' ' + label + ' slew ms');
        inp.disabled = matrixLocked;
        inp.addEventListener('change', function () {
          var v = Math.max(0, Math.min(2000, +inp.value || 0));
          var p = {};
          p[field] = v;
          setR(p);
        });
        return inp;
      };
      if (/^LFO \d+ POINT$/.test(((modMeta.targets || [])[r.dst] || {}).label || '')) {
        // A breakpoint route moves one point of the LFO's drawn curve; slew does not apply.
        var pt = mkSlew('point', 'Point');
        pt.min = '1';
        pt.max = '64';
        pt.value = String((r.point || 0) + 1);
        pt.title = 'Route ' + n + ': number of the LFO curve point it moves (1 = first)';
        pt.setAttribute('aria-label', 'Route ' + n + ' curve point');
        pt.onchange = function () { setR({ point: Math.max(0, Math.min(63, Math.round(+pt.value || 1) - 1)) }); };
        slew.appendChild(pt);
      } else {
        slew.appendChild(mkSlew('rise', 'Rise'));
        slew.appendChild(mkSlew('fall', 'Fall'));
      }
      row.appendChild(slew);
      var outCell = document.createElement('span');
      outCell.className = 'mxp-amt mxp-out';
      var outVal = document.createElement('span');
      outVal.className = 'mxp-amt-val';
      outCell.appendChild(outputBar(r, idx, outVal));
      outCell.appendChild(outVal);
      row.appendChild(outCell);
      var muteB = routeToggle('mxp-mute', 'M', r.muted, 'Mute route ' + n, function () { setR({ muted: !r.muted }); });
      muteB.disabled = matrixLocked;
      row.appendChild(muteB);
      row.appendChild(del);
      box.appendChild(row);
    });
    renderCurveEditor();
  }

  // ---- Browse page: preset browser ------------------------------------------------------------
  /** @type {{q: string, bank: string, cat: string | null, tags: string[], sort: string, dir: number}} */
  var br = { q: '', bank: 'all', cat: null, tags: [], sort: 'name', dir: 1 };
  var BANKS = [['all', 'All'], ['fav', 'Favorites'], ['factory', 'Factory'], ['user', 'User']];

  /** Case-insensitive tag test. */
  function brHasTag(e, t) {
    return (e.tags || []).some(function (x) { return x.toLowerCase() === t.toLowerCase(); });
  }

  function brMatches(e, ignoreCat) {
    if (br.bank === 'fav' ? !e.fav : br.bank !== 'all' && e.group !== br.bank) return false;
    if (!br.tags.every(function (t) { return brHasTag(e, t); })) return false;
    if (!ignoreCat && br.cat !== null && (e.category || '') !== br.cat) return false;
    if (!br.q) return true;
    var q = br.q.toLowerCase();
    return [e.name, e.category, e.author, e.comment].some(function (t) { return (t || '').toLowerCase().indexOf(q) >= 0; });
  }

  /** Load a preset from the browser; with "Play on select" a test note follows once it has loaded. */
  function browseLoad(key) {
    loadPreset(key);
    var auto = $('#br-aud-auto');
    if (auto && auto.checked) setTimeout(function () { send({ t: 'audition' }); }, 150);
  }

  function brItem(text, count, pressed, onClick) {
    var li = document.createElement('li');
    var b = document.createElement('button');
    b.setAttribute('aria-pressed', String(pressed));
    b.addEventListener('click', onClick);
    var t = document.createElement('span');
    t.textContent = text;
    var c = document.createElement('span');
    c.className = 'br-n';
    c.textContent = count;
    b.appendChild(t);
    b.appendChild(c);
    li.appendChild(b);
    return li;
  }

  function brVisible() {
    var rows = preset.list.filter(function (e) { return brMatches(e, false); });
    rows.sort(function (a, b) {
      var x = String(a[br.sort] || ''), y = String(b[br.sort] || '');
      return (x.localeCompare(y, undefined, { sensitivity: 'base' }) || a.name.localeCompare(b.name)) * br.dir;
    });
    return rows;
  }

  function renderBrowse() {
    var box = $('#br-rows');
    if (!box) return;
    var list = preset.list;

    var banks = $('#br-banks');
    banks.innerHTML = '';
    BANKS.forEach(function (bk) {
      var n = list.filter(function (e) { return bk[0] === 'all' || (bk[0] === 'fav' ? e.fav : e.group === bk[0]); }).length;
      banks.appendChild(brItem(bk[1], n, br.bank === bk[0], function () { br.bank = bk[0]; br.cat = null; renderBrowse(); }));
    });

    // Tags: any number can be on; a preset must carry all of them. Counts follow the other filters.
    var tagBox = $('#br-tags'), tagCounts = {};
    if (tagBox) {
      tagBox.innerHTML = '';
      list.forEach(function (e) {
        if (!brMatches(e, false)) return;
        (e.tags || []).forEach(function (t) { var k = t.toLowerCase(); tagCounts[k] = tagCounts[k] || { name: t, n: 0 }; tagCounts[k].n++; });
      });
      br.tags.forEach(function (t) { if (!tagCounts[t.toLowerCase()]) tagCounts[t.toLowerCase()] = { name: t, n: 0 }; });
      var tagKeys = Object.keys(tagCounts).sort();
      tagBox.hidden = !tagKeys.length;
      $('#br-tags-h').hidden = !tagKeys.length;
      tagKeys.forEach(function (k) {
        var on = br.tags.some(function (t) { return t.toLowerCase() === k; });
        tagBox.appendChild(brItem(tagCounts[k].name, tagCounts[k].n, on, function () {
          br.tags = on ? br.tags.filter(function (t) { return t.toLowerCase() !== k; }) : br.tags.concat([tagCounts[k].name]);
          renderBrowse();
        }));
      });
    }

    var cats = $('#br-cats'), counts = {};
    cats.innerHTML = '';
    list.forEach(function (e) { if (brMatches(e, true)) counts[e.category || ''] = (counts[e.category || ''] || 0) + 1; });
    var total = Object.keys(counts).reduce(function (a, k) { return a + counts[k]; }, 0);
    cats.appendChild(brItem('All categories', total, br.cat === null, function () { br.cat = null; renderBrowse(); }));
    Object.keys(counts).sort(function (a, b) { return Number(a === '') - Number(b === '') || a.localeCompare(b); }).forEach(function (c) {
      cats.appendChild(brItem(c || 'Uncategorised', counts[c], br.cat === c, function () { br.cat = c; renderBrowse(); }));
    });

    $$('#br-head button').forEach(function (b) {
      b.setAttribute('aria-sort', b.dataset.sort === br.sort ? (br.dir > 0 ? 'ascending' : 'descending') : 'none');
    });

    var rows = brVisible();
    box.innerHTML = '';
    /** @type {HTMLElement | null} */
    var current = null;
    rows.forEach(function (e) {
      var row = document.createElement('div');
      row.className = 'br-row';
      row.setAttribute('role', 'option');
      row.setAttribute('aria-selected', String(e.key === preset.key));
      row.dataset.key = e.key;
      [e.name, e.category || '—', e.author || '—', e.group === 'user' ? 'User' : 'Factory'].forEach(function (t) {
        var c = document.createElement('span');
        c.textContent = t;
        row.appendChild(c);
      });
      row.addEventListener('click', function () { browseLoad(e.key); });
      var star = document.createElement('button');
      star.className = 'br-star';
      star.tabIndex = -1;
      star.textContent = e.fav ? '★' : '☆';
      star.setAttribute('aria-pressed', String(!!e.fav));
      star.setAttribute('aria-label', (e.fav ? 'Remove ' : 'Add ') + e.name + (e.fav ? ' from favorites' : ' to favorites'));
      star.title = e.fav ? 'Remove from favorites' : 'Add to favorites';
      star.addEventListener('click', function (ev) { ev.stopPropagation(); send({ t: 'preset-fav', key: e.key, on: !e.fav }); });
      row.appendChild(star);
      if (e.key === preset.key) current = row;
      box.appendChild(row);
    });
    if (!rows.length) {
      var emp = document.createElement('div');
      emp.className = 'mx-empty';
      emp.textContent = br.q ? 'No preset matches “' + br.q + '”' : 'No presets here yet';
      box.appendChild(emp);
    }
    var curRow = /** @type {HTMLElement | null} */ (current);
    if (curRow && !box.closest('[hidden]')) curRow.scrollIntoView({ block: 'nearest' });
    $('#br-foot').textContent = rows.length + ' of ' + list.length + ' presets';

    var cur = currentEntry();
    if (!$('#br-i-name .br-rename-in')) $('#br-i-name').textContent = cur.name || '—';
    var isUser = cur.group === 'user';
    $('#br-rename').hidden = !isUser;
    $('#br-delete').hidden = !isUser;
    if (brDelArmed !== preset.key) disarmDelete();
    $('#br-i-cat').textContent = cur.category || '—';
    $('#br-i-tags').textContent = (cur.tags || []).join(', ') || '—';
    $('#br-i-author').textContent = cur.author || '—';
    $('#br-i-bank').textContent = cur.group === 'user' ? 'User' : 'Factory';
    $('#br-i-comment').textContent = cur.comment || preset.comment || '—';
  }

  // ‹ › step a dropdown to the previous / next entry (wraps), as if picked in its list. Wavetables
  // step from the arrows around the table name in the osc display (the deck bar has no room);
  // filter types from the arrows beside the type on the Mix page.
  function stepSelect(sel, dir) {
    var n = sel ? sel.options.length : 0;
    if (!n) return;
    sel.selectedIndex = (sel.selectedIndex + dir + n) % n;
    sel.dispatchEvent(new Event('change'));
  }

  function initSteppers() {
    // The table picker sits between the ‹ › arrows in the osc display, where a table name has room;
    // the hidden label keeps its text for screen readers and tests.
    $$('.wt-sel[data-wt-slot]').forEach(function (sel) {
      var lbl = $('[data-vbl="' + sel.dataset.wtSlot + '"]');
      if (!lbl || !lbl.parentNode) return;
      lbl.parentNode.insertBefore(sel, lbl);
      lbl.classList.add('sr-only');
    });
    $$('[data-wt-step]').forEach(function (b) {
      b.title = b.getAttribute('aria-label');
      b.addEventListener('click', function () {
        stepSelect($('.wt-sel[data-wt-slot="' + b.dataset.slot + '"]'), +b.dataset.wtStep);
      });
    });
    $$('.mix-body .mix-route').forEach(function (sel) {
      if (!/_type$/.test(sel.dataset.param || '')) return;
      var wrap = document.createElement('span');
      wrap.className = 'stepper';
      sel.parentNode.insertBefore(wrap, sel);
      var label = sel.getAttribute('aria-label') || 'entry';
      /** @type {Array<[number, string]>} */ ([[-1, '‹'], [1, '›']]).forEach(function (d, i) {
        var b = document.createElement('button');
        b.className = 'step-btn';
        b.textContent = d[1];
        b.setAttribute('aria-label', (d[0] < 0 ? 'Previous ' : 'Next ') + label);
        b.title = b.getAttribute('aria-label') || '';
        b.addEventListener('click', function () { stepSelect(sel, d[0]); });
        if (i === 0) wrap.appendChild(b);
        else { wrap.appendChild(sel); wrap.appendChild(b); }
      });
    });
  }

  // ---- Mix-page level meters: the host sends peak dBFS per channel (Osc 1–3, Sub, Noise, Flt 1,
  // Flt 2, Out) at ≤ 30 Hz while the page is shown; bars fall back at 24 dB/s.
  var METER_FLOOR = -60, METER_TOP = 6;
  var meterDb = [], meterT = 0, meterEls = [], mixShown = false;
  function initMeters() {
    meterEls = $$('.page-mix .vfader').map(function (f) {
      var m = document.createElement('span');
      m.className = 'vf-meter';
      m.setAttribute('aria-hidden', 'true');
      var b = document.createElement('b');
      m.appendChild(b);
      f.appendChild(m);
      return b;
    });
    meterDb = meterEls.map(function () { return METER_FLOOR; });
  }
  function showLevels(db) {
    var now = performance.now(), dt = meterT ? Math.min(0.2, (now - meterT) / 1000) : 0;
    meterT = now;
    meterEls.forEach(function (b, i) {
      var d = Math.max(METER_FLOOR, Math.max(db[i] === undefined ? METER_FLOOR : db[i], meterDb[i] - 24 * dt));
      meterDb[i] = d;
      b.style.height = ((d - METER_FLOOR) / (METER_TOP - METER_FLOOR) * 100).toFixed(1) + '%';
      b.classList.toggle('hot', d > -3);
      b.classList.toggle('clip', d >= 0);
    });
  }
  function mixMeters(on) {
    send({ t: 'mix-meters', on: on });
    if (!on) { meterT = 0; showLevels([]); meterDb = meterDb.map(function () { return METER_FLOOR; }); showLevels([]); }
  }

  function initPages() {
    initMeters();
    var add = $('#mxp-add');
    if (add) add.addEventListener('click', function () { if (!matrixLocked) send({ t: 'route', op: 'add' }); });
    var lockBtn = $('#mxp-lock');
    if (lockBtn) {
      lockBtn.addEventListener('click', function () {
        matrixLocked = !matrixLocked;
        lockBtn.setAttribute('aria-pressed', String(matrixLocked));
        renderRoutes();
      });
    }
    var velBtn = $('#mxp-vel-curve');
    if (velBtn) velBtn.addEventListener('click', function () { curveMode = curveMode === 'vel' ? 'route' : 'vel'; renderCurveEditor(); });
    var noteBtn = $('#mxp-note-curve');
    if (noteBtn) noteBtn.addEventListener('click', function () { curveMode = curveMode === 'note' ? 'route' : 'note'; renderCurveEditor(); });
    initCurveEditor();

    var search = $('#br-search');
    if (!search) return;
    search.addEventListener('input', function () { br.q = search.value.trim(); renderBrowse(); });
    $$('#br-head button').forEach(function (b) {
      b.addEventListener('click', function () {
        if (br.sort === b.dataset.sort) br.dir = -br.dir; else { br.sort = b.dataset.sort; br.dir = 1; }
        renderBrowse();
      });
    });
    $('#br-rows').addEventListener('keydown', function (e) {
      var rows = brVisible();
      if (!rows.length) return;
      var i = rows.findIndex(function (r) { return r.key === preset.key; });
      var d = { ArrowDown: 1, ArrowUp: -1 }[e.key];
      if (d) { e.preventDefault(); browseLoad(rows[Math.max(0, Math.min(rows.length - 1, i + d))].key); }
      else if (e.key === 'Home' || e.key === 'End') { e.preventDefault(); browseLoad(rows[e.key === 'Home' ? 0 : rows.length - 1].key); }
      else if (e.key === 'f' || e.key === 'F') { var cu = rows[i]; if (cu) { e.preventDefault(); send({ t: 'preset-fav', key: cu.key, on: !cu.fav }); } }
    });
    var audAuto = $('#br-aud-auto');
    try { audAuto.checked = localStorage.getItem('schachtel.audition') === '1'; } catch (e) { /* no storage */ }
    audAuto.addEventListener('change', function () {
      try { localStorage.setItem('schachtel.audition', audAuto.checked ? '1' : '0'); } catch (e) { /* no storage */ }
    });
    $('#br-audition').addEventListener('click', function () { send({ t: 'audition' }); });
    $('#br-save').addEventListener('click', function () { openSave(); });
    $('#br-rename').addEventListener('click', startRename);
    $('#br-delete').addEventListener('click', function () {
      if (brDelArmed !== preset.key) {
        // First click arms, second click deletes: the file is gone for good.
        brDelArmed = preset.key;
        var b = $('#br-delete');
        b.textContent = 'Delete file?';
        b.classList.add('is-confirm');
        clearTimeout(brDelTimer);
        brDelTimer = setTimeout(disarmDelete, 4000);
        return;
      }
      var key = brDelArmed;
      disarmDelete();
      send({ t: 'preset-delete', key: key });
    });
  }

  var brDelArmed = null, brDelTimer = 0;
  function disarmDelete() {
    brDelArmed = null;
    clearTimeout(brDelTimer);
    var b = $('#br-delete');
    if (!b) return;
    b.textContent = 'Delete';
    b.classList.remove('is-confirm');
  }
  function setBrMsg(t, err) { var m = $('#br-msg'); m.textContent = t; m.classList.toggle('is-error', !!err); }
  function startRename() {
    var dd = $('#br-i-name'), key = preset.key;
    if ($('.br-rename-in', dd)) return;
    var inp = document.createElement('input');
    inp.className = 'br-rename-in';
    inp.maxLength = 64;
    inp.spellcheck = false;
    inp.setAttribute('aria-label', 'New preset name');
    inp.value = currentEntry().name || '';
    dd.textContent = '';
    dd.appendChild(inp);
    inp.focus(); inp.select();
    var done = false;
    var finish = function (commit) {
      if (done) return;
      done = true;
      var name = inp.value.trim();
      dd.textContent = currentEntry().name || '—';
      if (commit && name && name !== currentEntry().name) send({ t: 'preset-rename', key: key, name: name });
    };
    inp.addEventListener('keydown', function (e) {
      if (e.key === 'Enter') { e.preventDefault(); finish(true); }
      else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); finish(false); }
    });
    inp.addEventListener('blur', function () { finish(true); });
  }

  // ---- page chrome & studio controls ----------------------------------------------------------
  function initChrome() {
    Schachtel.init(document.querySelector('.top'));
    Schachtel.init(document.querySelector('#settings'));
    var synthShown = true;
    $('#tabs').addEventListener('change', function (e) {
      var page = e.detail.button.dataset.page;
      $$('.page').forEach(function (s) {
        s.hidden = s.dataset.page !== page;
        if (!s.hidden) $$('[data-seg]', s).forEach(placeThumb);
      });
      if (page === 'browse') renderBrowse();
      if ((page === 'osc') !== synthShown) { synthShown = page === 'osc'; send({ t: 'synth-viz', on: synthShown }); }
      if ((page === 'mix') !== mixShown) { mixShown = page === 'mix'; mixMeters(mixShown); }
    });

    // Col 1 Sub / Noise switcher.
    function setAuxView(view) {
      auxView = view;
      var isSub = view === 'sub';
      $('#aux-btn-sub').classList.toggle('is-active', isSub);
      $('#aux-btn-sub').setAttribute('aria-pressed', String(isSub));
      $('#aux-btn-noise').classList.toggle('is-active', !isSub);
      $('#aux-btn-noise').setAttribute('aria-pressed', String(!isSub));
      $('#aux-pane-sub').hidden = !isSub;
      $('#aux-pane-noise').hidden = isSub;
      $('#aux-on-sub').hidden = !isSub;
      $('#aux-on-noise').hidden = isSub;
      var aux = $('#mod-aux');
      aux.style.setProperty('--sg-accent', isSub ? 'var(--sub)' : 'var(--ink-2)');
      var onKey = isSub ? 'sub_on' : 'noise_on';
      aux.classList.toggle('off', params[onKey] ? params[onKey].v < 0.5 : false);
      if (isSub) { $$('[data-seg]', $('#aux-pane-sub')).forEach(placeThumb); drawSub(); }
      else drawNoise();
    }
    $('#aux-btn-sub').addEventListener('click', function () { setAuxView('sub'); });
    $('#aux-btn-noise').addEventListener('click', function () { setAuxView('noise'); });

    // Per-Osc knob deck: MAIN, MORE (secondary parameters) or FM (what modulates this osc).
    // The pressed button shows the open view; pressing it again goes back to MAIN. Labels stay
    // fixed so the deck bar never changes width.
    function setDeck(slot, view) {
      var views = { main: $('[data-deck-main="' + slot + '"]'), more: $('[data-deck-more="' + slot + '"]'), fm: $('[data-deck-fm="' + slot + '"]') };
      Object.keys(views).forEach(function (k) { views[k].hidden = k !== view; });
      ['more', 'fm'].forEach(function (k) {
        $('[data-' + k + '="' + slot + '"]').setAttribute('aria-pressed', String(view === k));
      });
      if (view !== 'main') $$('[data-seg]', views[view]).forEach(placeThumb);
    }
    ['more', 'fm'].forEach(function (kind) {
      $$('[data-' + kind + ']').forEach(function (btn) {
        btn.addEventListener('click', function () {
          setDeck(btn.dataset[kind], btn.getAttribute('aria-pressed') === 'true' ? 'main' : kind);
        });
      });
    });

    var btn = $('#settings-btn'), box = $('#settings');
    var closeSettings = function () {
      dialogReturn(box);
      box.hidden = true;
      btn.setAttribute('aria-expanded', 'false');
    };
    btn.addEventListener('click', function () {
      if (!box.hidden) { closeSettings(); return; }
      box.hidden = false;
      btn.setAttribute('aria-expanded', 'true');
      Schachtel.init(box);
      dialogFocus(box, $('#theme-seg button[aria-pressed="true"]'));
    });
    window.addEventListener('keydown', function (e) { if (e.key === 'Escape' && !box.hidden) closeSettings(); });
    document.addEventListener('pointerdown', function (e) {
      if (!box.hidden && !box.contains(e.target) && !btn.contains(e.target)) closeSettings();
    });
    $('#preset-save').addEventListener('click', function () { if ($('#save-box').hidden) openSave(); else closeSave(); });
    $('#save-ok').addEventListener('click', doSave);
    $('#save-cancel').addEventListener('click', closeSave);
    $('#save-name').addEventListener('input', function () { saveOverwrite = false; $('#save-ok').textContent = 'Save'; setSaveMsg('', false); });
    $('#save-name').addEventListener('keydown', function (e) {
      e.stopPropagation();
      if (e.key === 'Enter') doSave();
      if (e.key === 'Escape') closeSave();
    });
    $('#save-box').addEventListener('keydown', function (e) { if (e.key === 'Escape') closeSave(); });
    window.addEventListener('keydown', function (e) {
      if ((e.ctrlKey || e.metaKey) && e.key === 's') { e.preventDefault(); openSave(); }
    });
    document.addEventListener('pointerdown', function (e) {
      var box = $('#save-box');
      if (!box.hidden && !box.contains(e.target) && !$('#preset-save').contains(e.target)) closeSave();
    });
    $$('#ab button').forEach(function (b) { b.addEventListener('click', function () { switchAB(b.dataset.slot); }); });
    $('#preset-prev').addEventListener('click', function () { stepPreset(-1); });
    $('#preset-next').addEventListener('click', function () { stepPreset(1); });
    $('#preset-name').addEventListener('click', function () { if ($('#preset-menu').hidden) openMenu(); else closeMenu(); });
    $('#preset-menu').addEventListener('keydown', function (e) {
      var items = $$('#preset-menu button'), i = items.indexOf(document.activeElement);
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        var j = (i + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length;
        items[j].focus();
      } else if (e.key === 'Escape') { closeMenu(); $('#preset-name').focus(); }
    });
    document.addEventListener('pointerdown', function (e) {
      var menu = $('#preset-menu');
      if (!menu.hidden && !menu.contains(e.target) && !$('#preset-name').contains(e.target)) closeMenu();
    });
    $('#zoom-seg').addEventListener('change', function (e) { send({ t: 'zoom', value: +e.detail.button.dataset.zoom }); });
    initResizeGrip();
    initPrefs();
    $('#theme-seg').addEventListener('change', function (e) { setTheme(e.detail.button.dataset.themeName, true); });
    initModDrag();
    // FX modules: settings (lane, mode and type pickers) in a labelled column on the left,
    // continuous controls in a knob grid on the right, one row per group.
    $$('.fx-panel').forEach(function (panel) {
      var name = panel.getAttribute('aria-label') || '';
      var side = document.createElement('div'); side.className = 'fx-side';
      var knobs = document.createElement('div'); knobs.className = 'fx-knobs';
      var lane = $('.fx-lane', panel);
      if (lane) side.appendChild(lane);
      $$('.inline > select, .inline > .sg-seg', panel).forEach(function (c) {
        var t = (c.getAttribute('aria-label') || '').replace(name, '').trim();
        var f = document.createElement('div'); f.className = 'ctl-field';
        var l = document.createElement('span'); l.className = 'ctl-field-lbl';
        l.textContent = t.charAt(0).toUpperCase() + t.slice(1);
        f.appendChild(l); f.appendChild(c); side.appendChild(f);
      });
      $$(':scope > .inline', panel).forEach(function (row) { if (row.children.length) knobs.appendChild(row); else row.remove(); });
      if (side.children.length) panel.appendChild(side); else panel.classList.add('no-side');
      panel.appendChild(knobs);
    });
    // Filters 1 and 2 share the rack's filter column: the tab bar shows one at a time.
    $$('.flt-tab').forEach(function (t) {
      t.addEventListener('click', function () {
        var i = +t.dataset.fltTab;
        $$('.flt-tab').forEach(function (b) { var on = b === t; b.classList.toggle('is-active', on); b.setAttribute('aria-selected', String(on)); });
        $$('.mod-flt').forEach(function (m) { m.hidden = +m.dataset.fltMod !== i; });
      });
    });
    var impClose = $('#import-close');
    var closeImport = function () { dialogReturn($('#import-box')); $('#import-box').hidden = true; };
    if (impClose) impClose.addEventListener('click', closeImport);
    window.addEventListener('keydown', function (e) {
      if (e.key === 'Escape' && $('#import-box') && !$('#import-box').hidden) closeImport();
      if (e.key === ' ' && e.target === document.body) e.preventDefault();
    });
  }

  // ---- FX racks: the main rack plus two FX buses, 10 slots each, top → bottom (M5d, M5f) ----------
  // Each rack keeps one list of all 32 modules: the first 10 are the rack (sent to the host as
  // `fx-order` with its `rack` number), the rest are spare (not processed). Moving a module across
  // the line swaps it in. A bus rack mirrors the main rack's markup with `busN_` parameters.
  var FX_MODULES = [
    ['distortion', 'Distortion', 'dist_on'], ['multiband', 'Multiband', 'mb_on'], ['eq', '4-Band EQ', 'eq_on'],
    ['chorus', 'Chorus', 'chr_on'], ['flanger', 'Flanger', 'flg_on'], ['phaser', 'Phaser', 'phs_on'],
    ['delay', 'Delay', 'dly_on'], ['reverb', 'Reverb', 'rev_on'], ['convolve', 'Convolve', 'conv_on'],
    ['utility', 'Utility', 'util_on'], ['freq_shift', 'Freq Shifter', 'fsh_on'], ['splitter', 'Splitter', 'split_on'],
    ['hyper_dim', 'Hyper / Dim', 'hyp_on'], ['comp', 'Compressor', 'comp_on'],
    ['filter', 'Filter', 'flt_on'],
    // Second instances (#71): their panels are clones of the first instance's (fxClonePanels).
    ['distortion2', 'Distortion 2', 'dist2_on'], ['multiband2', 'Multiband 2', 'mb2_on'], ['eq2', '4-Band EQ 2', 'eq2_on'],
    ['chorus2', 'Chorus 2', 'chr2_on'], ['flanger2', 'Flanger 2', 'flg2_on'], ['phaser2', 'Phaser 2', 'phs2_on'],
    ['delay2', 'Delay 2', 'dly2_on'], ['reverb2', 'Reverb 2', 'rev2_on'], ['utility2', 'Utility 2', 'util2_on'],
    ['freq_shift2', 'Freq Shifter 2', 'fsh2_on'], ['filter2', 'Filter 2', 'flt2_on'],
    // Signature FX modules
    ['disperser', 'Disperser', 'disp_on'], ['resonator', 'Resonator', 'res_on'],
    ['transient_shaper', 'Transient', 'trans_on'], ['shaper_table', 'Shaper Table', 'shaper_on'],
    ['tape_stop', 'Tape Stop', 'tape_on'], ['filter_table', 'Filter Table', 'flttbl_on']
  ];
  var FX_SLOTS = 10;
  var FX_IDS = FX_MODULES.map(function (m) { return m[0]; });
  var FX_HINTS = [
    'The main rack processes the whole synth · buses add parallel FX, fed by sends',
    'Bus 1 adds its rack in parallel: turn up the sends above, then the return',
    'Bus 2 adds its rack in parallel: turn up the sends above, then the return'
  ];
  // One state per rack: list = all 32 ids (first 10 = rack, matching the core's DEFAULT_FX_ORDER).
  var fxRacks = [0, 1, 2].map(function (r) {
    return {
      r: r, root: $('.fx-rack[data-rack="' + r + '"]'), list: FX_IDS.slice(), rows: {}, sel: 'distortion',
      param: function (suffix) { return (r ? 'bus' + r + '_' : 'fx_') + suffix; },
      label: function (name) { return (r ? 'Bus ' + r + ' ' : '') + name; }
    };
  });

  function fxName(id) { return FX_MODULES[FX_IDS.indexOf(id)][1]; }
  function fxPaint(k) {
    var rack = $('.fx-list:not(.is-spare)', k.root), spare = $('.fx-list.is-spare', k.root);
    k.list.forEach(function (id, i) {
      var row = k.rows[id], inRack = i < FX_SLOTS, name = $('.fx-name', row);
      (inRack ? rack : spare).appendChild(row);
      $('.fx-num', row).textContent = inRack ? String(i + 1) : '';
      $('.fx-up', row).disabled = i === 0;
      $('.fx-down', row).disabled = i === k.list.length - 1;
      name.setAttribute('aria-label', k.label(fxName(id)) + (inRack ? ', slot ' + (i + 1) : ', not in rack'));
      name.setAttribute('aria-pressed', String(id === k.sel));
      row.classList.toggle('is-selected', id === k.sel);
    });
    $$('.fx-detail .fx-panel', k.root).forEach(function (panel) { panel.hidden = panel.dataset.fx !== k.sel; });
    var note = $('.fx-slot-note', k.root), idx = k.list.indexOf(k.sel);
    note.classList.toggle('is-warn', idx >= FX_SLOTS);
    note.textContent = idx < FX_SLOTS
      ? 'Slot ' + (idx + 1) + ' of ' + FX_SLOTS + ' · the signal runs from slot 1 down to slot ' + FX_SLOTS + '.'
      : 'Not in the rack, so not heard. Move it above the line to use it.';
  }
  function fxSend(k) { send({ t: 'fx-order', rack: k.r, order: k.list.slice(0, FX_SLOTS) }); }
  function fxMove(k, id, to) {
    var from = k.list.indexOf(id);
    to = Math.max(0, Math.min(k.list.length - 1, to));
    if (from < 0 || from === to) return false;
    k.list.splice(from, 1);
    k.list.splice(to, 0, id);
    fxPaint(k);
    return true;
  }
  function fxSetOrder(r, order) {
    var k = fxRacks[r];
    if (!k) return;
    var rack = (order || []).filter(function (id, i) { return FX_IDS.indexOf(id) >= 0 && order.indexOf(id) === i; });
    if (rack.length !== FX_SLOTS) rack = FX_IDS.slice(0, FX_SLOTS);
    k.list = rack.concat(FX_IDS.filter(function (id) { return rack.indexOf(id) < 0; }));
    fxPaint(k);
  }
  function fxShow(r) {
    $$('.page-fx [data-rack]').forEach(function (el) { el.hidden = Number(el.dataset.rack) !== r; });
    $$('.fx-tabs [data-fx-rack]').forEach(function (b) { b.setAttribute('aria-pressed', String(Number(b.dataset.fxRack) === r)); });
    $('#fx-tabs-hint').textContent = FX_HINTS[r];
  }
  function initFxRack(k) {
    var note = document.createElement('p');
    note.className = 'fx-slot-note';
    if (!k.r) note.id = 'fx-slot-note';
    $('.fx-detail', k.root).prepend(note);
    FX_MODULES.forEach(function (m) {
      var row = document.createElement('li'), on = k.param(m[2]), label = k.label(m[1]);
      row.className = 'fx-row';
      row.dataset.fx = m[0];
      row.dataset.on = on;
      row.innerHTML = '<span class="fx-num"></span><span class="fx-grip" title="Drag to move"></span>' +
        '<button class="fx-name" type="button"></button><span class="fx-warn" title="On but not in the rack: not heard">▲</span>' +
        '<span><button class="fx-mv fx-up" type="button" aria-label="Move ' + label + ' up">▲</button>' +
        '<button class="fx-mv fx-down" type="button" aria-label="Move ' + label + ' down">▼</button></span>';
      var tog = document.createElement('button');
      tog.className = 'tog';
      tog.dataset.param = on;
      tog.setAttribute('aria-label', label + ' on');
      tog.textContent = 'On';
      row.appendChild(tog);
      var name = $('.fx-name', row);
      name.textContent = m[1];
      name.addEventListener('click', function () { k.sel = m[0]; fxPaint(k); });
      name.addEventListener('keydown', function (e) {
        if (!e.altKey || (e.key !== 'ArrowUp' && e.key !== 'ArrowDown')) return;
        e.preventDefault();
        if (fxMove(k, m[0], k.list.indexOf(m[0]) + (e.key === 'ArrowUp' ? -1 : 1))) { fxSend(k); name.focus(); }
      });
      $('.fx-up', row).addEventListener('click', function () { if (fxMove(k, m[0], k.list.indexOf(m[0]) - 1)) fxSend(k); });
      $('.fx-down', row).addEventListener('click', function () { if (fxMove(k, m[0], k.list.indexOf(m[0]) + 1)) fxSend(k); });
      // Drag by the grip: the row follows the pointer across both lists; one message on release.
      // Tracked on the document: moving the row in the DOM would drop a pointer capture.
      var grip = $('.fx-grip', row), moved = false;
      var move = function (e) {
        var rows = $$('.fx-row', $('.fx-chain', k.root)).filter(function (r) { return r !== row; });
        var to = rows.length;
        for (var i = 0; i < rows.length; i++) {
          var rc = rows[i].getBoundingClientRect();
          if (e.clientY < rc.top + rc.height / 2) { to = i; break; }
        }
        if (fxMove(k, m[0], to)) moved = true;
      };
      var stop = function () {
        document.removeEventListener('pointermove', move);
        document.removeEventListener('pointerup', stop);
        document.removeEventListener('pointercancel', stop);
        row.classList.remove('is-dragging');
        if (moved) fxSend(k);
      };
      grip.addEventListener('pointerdown', function (e) {
        e.preventDefault();
        moved = false;
        row.classList.add('is-dragging');
        k.sel = m[0];
        fxPaint(k);
        document.addEventListener('pointermove', move);
        document.addEventListener('pointerup', stop);
        document.addEventListener('pointercancel', stop);
      });
      k.rows[m[0]] = row;
    });
    fxPaint(k);
  }
  // Build each second instance's panel from its first instance's markup: same controls, with
  // `<rack>_<tag>_*` parameters renamed to `<rack>_<tag>2_*` (the core mirrors every one).
  function fxClonePanels(k) {
    FX_MODULES.forEach(function (m) {
      if (m[0].slice(-1) !== '2') return;
      var first = $('.fx-panel[data-fx="' + m[0].slice(0, -1) + '"]', k.root);
      if (!first) return;
      var tag2 = m[2].slice(0, -3), pre2 = k.param(tag2 + '_'), pre = k.param(tag2.slice(0, -1) + '_');
      var name = first.getAttribute('aria-label'), panel = first.cloneNode(true);
      panel.dataset.fx = m[0];
      panel.dataset.on = k.param(m[2]);
      panel.setAttribute('aria-label', name + ' 2');
      $$('[data-param]', panel).forEach(function (el) {
        if (el.dataset.param.indexOf(pre) === 0) el.dataset.param = pre2 + el.dataset.param.slice(pre.length);
      });
      $$('[aria-label]', panel).forEach(function (el) {
        el.setAttribute('aria-label', el.getAttribute('aria-label').replace(name, name + ' 2'));
      });
      var h3 = $('h3', panel);
      if (h3 && h3.firstChild && h3.firstChild.nodeType === 3) h3.firstChild.textContent += ' 2';
      first.parentNode.appendChild(panel);
    });
  }
  function initFx() {
    fxRacks.forEach(fxClonePanels);
    fxRacks.forEach(initFxRack);
    $$('.fx-tabs [data-fx-rack]').forEach(function (b) {
      b.addEventListener('click', function () { fxShow(Number(b.dataset.fxRack)); });
    });
    // Mix page "FX ›" on a bus return: open that bus on the FX page.
    $$('[data-fx-goto]').forEach(function (b) {
      b.addEventListener('click', function () {
        fxShow(Number(b.dataset.fxGoto));
        $('#tabs button[data-page="fx"]').click();
      });
    });
    fxShow(0);
  }

  initChrome();
  initSamples();
  bindGrainPad();
  initFx();
  initPages();
  initSteppers();
  initMixerFooter();
  setTheme('slate', false);
  send({ t: 'hello' });
})();
