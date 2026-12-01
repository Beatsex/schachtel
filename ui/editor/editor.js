// schachtel editor: binds the design system's controls (bundle.js) to host parameters.
// The page talks to its host only through two calls (the bridge):
//   page → host  window.ipc.postMessage(JSON): {t:"hello"} · {t:"begin"|"set"|"end", id, v} (normalized,
//                gestures so hosts record automation and undo) · {t:"text", id, text} (typed value) ·
//                {t:"theme", name} · {t:"preset", key} (load Init / factory / user preset) ·
//                {t:"save", name, overwrite} (save the current sound as a user preset) ·
//                {t:"apply", values:{id:v}} (A/B: set these values) · {t:"ab", state} (keep the slots) ·
//                {t:"zoom", value} (Settings → Size: 0.75 … 1.5)
//   host → page  window.schachtel.receive(msg): {t:"params", list, theme, zoom} · {t:"zoom", value, ok} · {t:"param", id, v, text} ·
//                {t:"preset", key, name, list:[{key,name,group}], comment, values} (loaded preset and its
//                normalized values) · {t:"saved", ok, key | error, text} · {t:"ab", state} ·
//                {t:"viz", pts} · {t:"meters", voices, cpu}
// The plugin (editor.rs) and the browser mock (mock.js) implement the host side.
(function () {
  'use strict';
  var params = {};      // id → {id, name, short, info, v, def, steps, text, labels}
  var controls = {};    // id → [element]
  var active = null;    // id under an open gesture
  var send = function (m) { if (window.ipc) window.ipc.postMessage(JSON.stringify(m)); };
  var $ = function (s, r) { return (r || document).querySelector(s); };
  var $$ = function (s, r) { return [].slice.call((r || document).querySelectorAll(s)); };

  function step(p, v) {
    if (!p.steps) return v;
    return Math.round(v * p.steps) / p.steps;
  }
  function display(p) { return p.text; }

  // ---- gestures -------------------------------------------------------------------------------
  function begin(id) { if (active !== id) { if (active) end(active); active = id; send({ t: 'begin', id: id }); } }
  function end(id) { if (active === id) { send({ t: 'end', id: id }); active = null; } }
  function set(id, v) { var p = params[id]; if (!p) return; p.v = v; send({ t: 'set', id: id, v: v }); markPreset(); }
  function oneShot(id, v) { begin(id); set(id, v); end(id); }

  // ---- knobs ----------------------------------------------------------------------------------
  function bindKnob(el, p) {
    el.dataset.default = p.def;
    el.title = p.info || p.name;
    var dragging = false;
    el.addEventListener('pointerdown', function (e) { if (e.target.closest('.val-edit')) return; dragging = true; begin(p.id); });
    var stop = function () { if (dragging) { dragging = false; end(p.id); } };
    el.addEventListener('pointerup', stop);
    el.addEventListener('pointercancel', stop);
    el.addEventListener('lostpointercapture', stop);
    el.addEventListener('input', function () {
      var v = +el.dataset.value;
      if (dragging) set(p.id, v); else oneShot(p.id, v);
    });
    // Double-click the value to type one; double-click elsewhere resets (bundle.js).
    // bundle.js captures the pointer on the knob, so the click is retargeted to the knob itself:
    // find the value by position instead of by target.
    el.addEventListener('dblclick', function (e) {
      var val = $('.val', el), r = val.getBoundingClientRect();
      if (e.clientY < r.top - 2 || e.clientY > r.bottom + 2) return;
      e.stopPropagation();
      editValue(el, val, p);
    }, true);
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
      // remove() fires blur synchronously, which would close it a second time.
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
  // WAV files (or a folder) dropped on the window: the plugin keeps the paths and tells us the
  // summary and zone list (basenames only); the page names the slot and edits zones by index.
  var dropSlot = null;
  var sampleSlots = [null, null, null];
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

    // Mini key (0..127) × velocity (0..127) map.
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
      rect.dataset.idx = i;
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

    // Editable table rows.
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
      tr.dataset.idx = i;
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

  function openZones(slot) {
    if (!sampleSlots[slot] || !sampleSlots[slot].zones || !sampleSlots[slot].zones.length) return;
    zonesSlot = slot;
    $$('.sample-zones').forEach(function (b) { b.setAttribute('aria-expanded', String(+b.closest('.sample').dataset.slot === slot)); });
    renderZones();
  }

  function closeZones() {
    zonesSlot = null;
    $('#zones-box').hidden = true;
    $$('.sample-zones').forEach(function (b) { b.setAttribute('aria-expanded', 'false'); });
  }

  function samples(list) {
    sampleSlots = [list[0] || null, list[1] || null, list[2] || null];
    $$('.sample').forEach(function (box) {
      var s = sampleSlots[+box.dataset.slot];
      $('.sample-name', box).textContent = s ? s.name : 'Drop WAVs or a folder here';
      box.title = s ? s.info : 'Drag WAV files or a folder from your computer onto this box.';
      box.classList.toggle('has', !!s);
      $('.sample-zones', box).hidden = !s;
      $('.sample-clear', box).hidden = !s;
    });
    if (zonesSlot !== null) renderZones();
  }
  function initSamples() {
    var over = function (e) {
      var box = e.target.closest && e.target.closest('.sample');
      $$('.sample').forEach(function (b) { b.classList.toggle('drag', b === box); });
      dropSlot = box ? +box.dataset.slot : null;
      e.preventDefault();
    };
    document.addEventListener('dragover', over);
    document.addEventListener('dragenter', over);
    document.addEventListener('dragleave', function (e) { if (!e.relatedTarget) $$('.sample').forEach(function (b) { b.classList.remove('drag'); }); });
    document.addEventListener('drop', function (e) { e.preventDefault(); $$('.sample').forEach(function (b) { b.classList.remove('drag'); }); });
    $$('.sample-zones').forEach(function (b) {
      b.addEventListener('click', function () {
        var slot = +b.closest('.sample').dataset.slot;
        if (zonesSlot === slot) closeZones(); else openZones(slot);
      });
    });
    $$('.sample-clear').forEach(function (b) {
      b.addEventListener('click', function () { send({ t: 'sample', slot: +b.closest('.sample').dataset.slot, clear: true }); });
    });
    $('#zones-close').addEventListener('click', closeZones);
    document.addEventListener('pointerdown', function (e) {
      var box = $('#zones-box');
      if (!box.hidden && !box.contains(e.target) && !e.target.closest('.sample-zones')) closeZones();
    });
    window.addEventListener('keydown', function (e) {
      if (e.key === 'Escape' && zonesSlot !== null && !e.target.closest('#zones-tbody input')) closeZones();
    });
  }

  // ---- host → page ----------------------------------------------------------------------------
  function render(id) {
    var p = params[id];
    (controls[id] || []).forEach(function (el) {
      if (el.hasAttribute('data-knob')) {
        if (active !== id) el.dataset.value = p.v;
        el.dataset.display = display(p);
        Schachtel.knob(el);
      } else if (el.classList.contains('tog')) {
        var on = p.v >= 0.5;
        el.setAttribute('aria-pressed', String(on));
        el.textContent = on ? (el.dataset.onText || 'On') : (el.dataset.offText || 'Off');
      } else if (el.hasAttribute('data-seg')) {
        var i = Math.round(p.v * p.steps);
        var btns = $$('button', el);
        if (btns[i] && btns[i].getAttribute('aria-pressed') !== 'true') {
          btns.forEach(function (b, j) { b.setAttribute('aria-pressed', String(j === i)); });
          var th = $('.seg-thumb', el);
          if (th) { th.style.width = btns[i].offsetWidth + 'px'; th.style.transform = 'translateX(' + btns[i].offsetLeft + 'px)'; }
        }
      }
    });
    $$('[data-on="' + id + '"]').forEach(function (panel) { panel.classList.toggle('off', p.v < 0.5); });
    // Engine-specific controls: only the selected engine's block shows.
    $$('[data-engine="' + id + '"]').forEach(function (block) {
      var show = Math.round(p.v * p.steps) === +block.dataset.when;
      if (block.hidden === !show) return;
      block.hidden = !show;
      // Segmented thumbs measured while hidden have no width: place them again.
      if (show) $$('[data-seg]', block).forEach(placeThumb);
    });
    // Granular & Spectral sample box: visible only when Source = Sample (0).
    $$('[data-gr-source="' + id + '"], [data-sp-source="' + id + '"]').forEach(function (box) {
      box.hidden = Math.round(p.v * p.steps) !== 0;
    });
    var grMatch = /^osc([123])_gr_(pos|spray)$/.exec(id);
    if (grMatch) drawCloud(+grMatch[1] - 1);
    var spMatch = /^osc([123])_sp_(lo_cut|hi_cut|tilt|freeze)$/.exec(id);
    if (spMatch) drawSpectrum(+spMatch[1] - 1);
    if (/^amp_(attack|decay|sustain|release)$/.test(id)) drawEnv();
    markPreset();
  }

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

  function drawCloud(slot) {
    var svg = $('.gr-cloud[data-slot="' + slot + '"]');
    if (!svg) return;
    var g = grainSlots[slot] || { active: 0, cap: 96, pts: [] };
    var n = slot + 1;
    var pos = params['osc' + n + '_gr_pos'] ? params['osc' + n + '_gr_pos'].v : 0.25;
    var spray = params['osc' + n + '_gr_spray'] ? params['osc' + n + '_gr_spray'].v : 0.05;
    var x0 = Math.max(0, pos - spray * 0.5) * 280;
    var x1 = Math.min(1, pos + spray * 0.5) * 280;
    var px = pos * 280;
    var out = '<line class="gc-mid" x1="0" y1="14" x2="280" y2="14"/>';
    if (x1 > x0 + 0.5) {
      out += '<rect class="gc-spray" x="' + x0.toFixed(1) + '" y="0" width="' + (x1 - x0).toFixed(1) + '" height="28"/>';
    }
    out += '<line class="gc-pos" x1="' + px.toFixed(1) + '" y1="0" x2="' + px.toFixed(1) + '" y2="28"/>';
    var pts = g.pts || [];
    for (var i = 0; i < pts.length; i++) {
      var pt = pts[i];
      var cx = Math.max(2, Math.min(278, pt[0] * 280));
      var cy = Math.max(3, Math.min(25, (0.5 - pt[1] * 0.42) * 28));
      var a = Math.max(0, Math.min(1, pt[2]));
      var r = 1.5 + a * 2.2;
      var op = 0.25 + a * 0.75;
      out += '<circle class="gc-dot" cx="' + cx.toFixed(1) + '" cy="' + cy.toFixed(1) + '" r="' + r.toFixed(2) + '" fill-opacity="' + op.toFixed(2) + '"/>';
    }
    svg.innerHTML = out;
    var cnt = $('.gr-count[data-slot="' + slot + '"]');
    if (cnt) {
      cnt.textContent = g.active + ' / ' + g.cap;
      cnt.classList.toggle('is-cap', g.cap > 0 && g.active >= g.cap);
    }
  }

  // Maps a FreqHz parameter's normalized value (20..20000 Hz, skew 0.25 -> norm^4) onto the
  // 20 Hz..20 kHz log axis of the 64-band live spectrum display (0..280 px).
  function cutNormToX(norm) {
    var hz = 20 + 19980 * Math.pow(Math.max(0, Math.min(1, norm)), 4);
    var u = Math.log(hz / 20) / Math.log(1000);
    return Math.max(0, Math.min(280, u * 280));
  }

  function drawSpectrum(slot) {
    var svg = $('.sp-viz[data-slot="' + slot + '"]');
    if (!svg) return;
    var n = slot + 1;
    var s = spectrumSlots[slot] || { active: false, bands: [] };
    var loV = params['osc' + n + '_sp_lo_cut'] ? params['osc' + n + '_sp_lo_cut'].v : 0;
    var hiV = params['osc' + n + '_sp_hi_cut'] ? params['osc' + n + '_sp_hi_cut'].v : 1;
    var tiltV = params['osc' + n + '_sp_tilt'] ? params['osc' + n + '_sp_tilt'].v : 0.5;
    var frozen = !!(params['osc' + n + '_sp_freeze'] && params['osc' + n + '_sp_freeze'].v >= 0.5);
    var wrap = svg.parentElement;
    if (wrap) wrap.classList.toggle('is-frozen', frozen);

    // Subtle log frequency grid at 100 Hz, 1 kHz, 10 kHz.
    var out = '<line class="sp-grid" x1="65.2" y1="0" x2="65.2" y2="22"/>' +
              '<line class="sp-grid" x1="158.6" y1="0" x2="158.6" y2="22"/>' +
              '<line class="sp-grid" x1="251.9" y1="0" x2="251.9" y2="22"/>';

    var loX = cutNormToX(loV);
    var hiX = cutNormToX(hiV);
    if (loV > 0.005 && loX > 1) {
      out += '<rect class="sp-shade" x="0" y="0" width="' + loX.toFixed(1) + '" height="22"/>';
    }
    if (hiV < 0.995 && hiX < 279) {
      out += '<rect class="sp-shade" x="' + hiX.toFixed(1) + '" y="0" width="' + (280 - hiX).toFixed(1) + '" height="22"/>';
    }
    if (Math.abs(tiltV - 0.5) > 0.02) {
      var slope = (tiltV - 0.5) * 14;
      var yL = Math.max(2, Math.min(20, 11 + slope));
      var yR = Math.max(2, Math.min(20, 11 - slope));
      out += '<line class="sp-tilt" x1="0" y1="' + yL.toFixed(1) + '" x2="280" y2="' + yR.toFixed(1) + '"/>';
    }

    var bands = s.bands || [];
    if (s.active && bands.length > 1) {
      var nb = bands.length;
      var line = '';
      for (var i = 0; i < nb; i++) {
        var x = (i / (nb - 1)) * 280;
        var y = 21 - (Math.max(0, Math.min(255, bands[i])) / 255) * 19;
        line += (i ? ' L' : 'M') + x.toFixed(1) + ' ' + y.toFixed(1);
      }
      out += '<path class="sp-area" d="' + line + ' L280 22 L0 22 Z"/>';
      out += '<path class="sp-line" d="' + line + '"/>';
    }
    if (loV > 0.005 && loX > 1) {
      out += '<line class="sp-cut" x1="' + loX.toFixed(1) + '" y1="0" x2="' + loX.toFixed(1) + '" y2="22"/>';
    }
    if (hiV < 0.995 && hiX < 279) {
      out += '<line class="sp-cut" x1="' + hiX.toFixed(1) + '" y1="0" x2="' + hiX.toFixed(1) + '" y2="22"/>';
    }
    svg.innerHTML = out;
  }

  function drawEnv() {
    var v = function (id) { return params[id] ? params[id].v : 0; };
    // Normalized times are already skewed (perceptual), so they map straight to widths.
    var a = 8 + v('amp_attack') * 72, d = 8 + v('amp_decay') * 72, r = 8 + v('amp_release') * 72;
    var s = v('amp_sustain'), hold = 320 - a - d - r, y = function (l) { return (70 - l * 64).toFixed(1); };
    var x1 = a, x2 = x1 + d, x3 = x2 + Math.max(hold, 20), x4 = Math.min(320, x3 + r);
    $('#env-path').setAttribute('d', 'M0 70 L' + x1.toFixed(1) + ' 6 L' + x2.toFixed(1) + ' ' + y(s) + ' L' + x3.toFixed(1) + ' ' + y(s) + ' L' + x4.toFixed(1) + ' 70');
  }

  function drawScope(pts) {
    var n = pts.length, d = '';
    for (var i = 0; i < n; i++) {
      var x = (i / (n - 1)) * 120, y = 16 - Math.max(-1, Math.min(1, pts[i])) * 14;
      d += (i ? ' L' : 'M') + x.toFixed(1) + ' ' + y.toFixed(1);
    }
    $('#scope-path').setAttribute('d', d);
  }

  function setTheme(name, tell) {
    // Bone is the default (older projects' "monolith" too); the other themes are kept.
    name = ['obsidian', 'dark', 'vellum'].indexOf(name) >= 0 ? name : 'bone';
    document.documentElement.dataset.theme = name;
    var seg = $('#theme-seg');
    $$('button', seg).forEach(function (b) { b.setAttribute('aria-pressed', String(b.dataset.themeName === name)); });
    if (tell) send({ t: 'theme', name: name });
  }

  // Settings → Size: the host resizes the window and zooms the page; the layout stays 1100 × 700.
  function setZoom(z) {
    $$('#zoom-seg button').forEach(function (b) { b.setAttribute('aria-pressed', String(Math.abs(+b.dataset.zoom - z) < 1e-3)); });
    var seg = $('#zoom-seg'), on = $('#zoom-seg button[aria-pressed="true"]'), th = $('.seg-thumb', seg);
    if (on && th) { th.style.width = on.offsetWidth + 'px'; th.style.transform = 'translateX(' + on.offsetLeft + 'px)'; }
  }

  // ---- presets -------------------------------------------------------------------------------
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

  // Save: a small box with the name; the host writes Documents/schachtel/Presets/<name>.schachtel.
  var saveOverwrite = false;
  function openSave() {
    closeMenu();
    var box = $('#save-box'), inp = $('#save-name');
    saveOverwrite = false;
    $('#save-ok').textContent = 'Save';
    setSaveMsg('', false);
    inp.value = preset.key === 'init' ? '' : preset.name;
    box.hidden = false;
    $('#preset-save').setAttribute('aria-expanded', 'true');
    inp.focus(); inp.select();
  }
  function closeSave() {
    $('#save-box').hidden = true;
    $('#preset-save').setAttribute('aria-expanded', 'false');
  }
  function setSaveMsg(t, err) { var m = $('#save-msg'); m.textContent = t; m.classList.toggle('is-error', !!err); }
  function doSave() {
    var name = $('#save-name').value.trim();
    if (!name) { setSaveMsg('Name the preset.', true); return; }
    send({ t: 'save', name: name, overwrite: saveOverwrite });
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

  // ---- A/B compare ---------------------------------------------------------------------------
  // Two full sets of values; switching stores the current one in its slot and applies the other
  // (the first switch copies A to B). The host keeps the slots while the plugin instance lives.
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
  function build(list) {
    list.forEach(function (p) { params[p.id] = p; });
    if (built) { list.forEach(function (p) { render(p.id); }); return; }
    built = true;
    $$('[data-param]').forEach(function (el) {
      var p = params[el.dataset.param];
      if (!p) { el.hidden = true; return; }
      (controls[p.id] = controls[p.id] || []).push(el);
      if (el.hasAttribute('data-knob')) { el.dataset.value = p.v; el.dataset.display = p.text; Schachtel.knob(el); bindKnob(el, p); }
      else if (el.classList.contains('tog')) bindToggle(el, p);
      else if (el.hasAttribute('data-seg')) bindSeg(el, p);
    });
    Object.keys(params).forEach(render);
    drawEnv();
    for (var s = 0; s < 3; s++) { drawCloud(s); drawSpectrum(s); }
  }

  window.schachtel = {
    receive: function (m) {
      switch (m.t) {
        case 'params': if (m.theme) setTheme(m.theme, false); if (m.zoom) setZoom(m.zoom); build(m.list); break;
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
          break;
        case 'ab':
          if (m.state && m.state.slots) { ab = m.state; renderAB(); }
          break;
        case 'samples': samples(m.list || []); break;
        case 'dropped':
          // Files arrived; assign the first to the osc under the pointer, if any.
          $$('.sample').forEach(function (b) { b.classList.remove('drag'); });
          if (dropSlot !== null) send({ t: 'sample', slot: dropSlot });
          else $('#status').textContent = 'Drop the file on an oscillator\'s sample box';
          dropSlot = null;
          break;
        case 'sample-error': $('#status').textContent = m.text; break;
        case 'viz': drawScope(m.pts); break;
        case 'grains':
          if (m.slots) {
            for (var gi = 0; gi < 3; gi++) {
              if (m.slots[gi]) { grainSlots[gi] = m.slots[gi]; drawCloud(gi); }
            }
          }
          break;
        case 'spectrum':
          if (m.slots) {
            for (var si = 0; si < 3; si++) {
              if (m.slots[si]) { spectrumSlots[si] = m.slots[si]; drawSpectrum(si); }
            }
          }
          break;
        case 'meters': {
          $('#m-voices b').textContent = m.voices;
          var cpu = $('#m-cpu');
          $('b', cpu).textContent = m.cpu.toFixed(1);
          cpu.classList.toggle('warn', m.cpu >= 70);
          break;
        }
      }
    },
    // For tests and the mock: current state of one parameter.
    param: function (id) { return params[id]; },
  };

  // ---- page chrome ----------------------------------------------------------------------------
  function initChrome() {
    Schachtel.init(document.querySelector('.top'));
    Schachtel.init(document.querySelector('#settings'));
    $('#tabs').addEventListener('change', function (e) {
      var page = e.detail.button.dataset.page;
      $$('.page').forEach(function (s) { s.hidden = s.dataset.page !== page; });
    });
    var btn = $('#settings-btn'), box = $('#settings');
    btn.addEventListener('click', function () {
      box.hidden = !box.hidden;
      btn.setAttribute('aria-expanded', String(!box.hidden));
      if (!box.hidden) Schachtel.init(box);
    });
    document.addEventListener('pointerdown', function (e) {
      if (!box.hidden && !box.contains(e.target) && !btn.contains(e.target)) { box.hidden = true; btn.setAttribute('aria-expanded', 'false'); }
    });
    $('#preset-save').addEventListener('click', function () { if ($('#save-box').hidden) openSave(); else closeSave(); });
    $('#save-ok').addEventListener('click', doSave);
    $('#save-cancel').addEventListener('click', closeSave);
    $('#save-name').addEventListener('input', function () { saveOverwrite = false; $('#save-ok').textContent = 'Save'; setSaveMsg('', false); });
    $('#save-name').addEventListener('keydown', function (e) {
      e.stopPropagation();
      if (e.key === 'Enter') doSave();
      if (e.key === 'Escape') { closeSave(); $('#preset-save').focus(); }
    });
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
    $('#theme-seg').addEventListener('change', function (e) { setTheme(e.detail.button.dataset.themeName, true); });
    // Hosts swallow some keys; keep Space/arrows inside the editor from scrolling anything.
    window.addEventListener('keydown', function (e) { if (e.key === ' ' && e.target === document.body) e.preventDefault(); });
  }

  initChrome();
  initSamples();
  setTheme('bone', false);
  send({ t: 'hello' });
})();
