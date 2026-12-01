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

  // ---- samples --------------------------------------------------------------------------------
  // A WAV file dropped on the window: the plugin keeps its path and tells us its name; the page
  // says which osc it was dropped on (the slot under the pointer during the drag).
  var dropSlot = null;
  function samples(list) {
    $$('.sample').forEach(function (box) {
      var s = list[+box.dataset.slot];
      $('.sample-name', box).textContent = s ? s.name : 'Drop a WAV file here';
      box.title = s ? s.info : 'Drag a WAV file from your computer onto this box.';
      box.classList.toggle('has', !!s);
      $('.sample-clear', box).hidden = !s;
    });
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
    $$('.sample-clear').forEach(function (b) {
      b.addEventListener('click', function () { send({ t: 'sample', slot: +b.closest('.sample').dataset.slot, clear: true }); });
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
    if (/^amp_(attack|decay|sustain|release)$/.test(id)) drawEnv();
    markPreset();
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
