// @ts-check
// Browser mock of the plugin side of the editor bridge (see editor.js). Parameter metadata comes
// from mock-params.json, which a Rust test regenerates from the real parameter list
// (SCHACHTEL_BLESS=1 cargo test -p schachtel-plugin), so the mock never drifts from the plugin.
// Values the plugin would format (dB, ms, …) show as percentages here unless the param is stepped.
(function () {
  'use strict';
  var list = window.SCHACHTEL_MOCK_PARAMS || [];
  var byId = {};
  list.forEach(function (p) { byId[p.id] = p; });
  var log = (window.SCHACHTEL_MOCK_LOG = []);
  /** @type {Array<any>} */
  var samples = [null, null, null];
  var grXy = [null, null, null];
  /** @type {Array<{name: string, info: string, size: number} | null>} */
  var irs = [null, null, null];
  var tuning = null;
  var recv = function (m) { setTimeout(function () { window.schachtel.receive(m); }, 0); };
  function text(p) {
    if (p.labels) return p.labels[Math.round(p.v * p.steps)];
    // Mirrors ParamSpec::format for the units the registry marks in the mock list.
    if (p.unit) {
      var v = p.range[0] + Math.pow(p.v, 1 / p.range[2]) * (p.range[1] - p.range[0]);
      if (p.unit === 'Bipolar') return (v >= 0 ? '+' : '') + v.toFixed(2);
      if (p.unit === 'LfoSmooth') v = v <= 1e-4 ? 0 : 0.001 + v * v * 0.12;
      return v < 1 ? (v * 1000).toFixed(1) + ' ms' : v.toFixed(2) + ' s';
    }
    return Math.round(p.v * 100) + ' %';
  }
  var NOTE_NAMES = ['C', 'C#', 'D', 'D#', 'E', 'F', 'F#', 'G', 'G#', 'A', 'A#', 'B'];
  function noteName(n) { n = Math.max(0, Math.min(127, n | 0)); return NOTE_NAMES[n % 12] + (Math.floor(n / 12) - 2); }
  function parseNote(v) {
    if (typeof v === 'number' && v >= 0 && v <= 127) return Math.round(v);
    if (typeof v !== 'string') return null;
    var s = v.trim();
    if (/^\d+$/.test(s)) { var n = +s; return n <= 127 ? n : null; }
    var m = /^([A-Ga-g])([#sSbB]?)(-?\d+)$/.exec(s);
    if (!m) return null;
    var semi = { C: 0, D: 2, E: 4, F: 5, G: 7, A: 9, B: 11 }[m[1].toUpperCase()];
    if (m[2] === '#' || m[2] === 's' || m[2] === 'S') semi += 1;
    else if (m[2] === 'b' || m[2] === 'B') semi -= 1;
    var note = (+m[3] + 2) * 12 + semi;
    return note >= 0 && note <= 127 ? note : null;
  }
  function makeZone(z) {
    var r = z.root != null ? z.root : 60, kl = z.keys ? z.keys[0] : 0, kh = z.keys ? z.keys[1] : 127;
    var vl = z.vels ? z.vels[0] : 0, vh = z.vels ? z.vels[1] : 127;
    return {
      name: z.name || 'sample.wav',
      root: r, root_text: noteName(r),
      keys: [kl, kh], keys_text: [noteName(kl), noteName(kh)],
      vels: [vl, vh],
      tune: z.tune || 0, gain_db: z.gain_db || 0, missing: !!z.missing,
    };
  }
  function makeSampleEntry(zones) {
    if (!zones || !zones.length) return null;
    var zs = zones.map(makeZone);
    return {
      name: zs.length === 1 ? zs[0].name : zs.length + ' zones',
      info: zs.map(function (z) { return z.name + '  root ' + z.root_text + '  keys ' + z.keys_text[0] + '–' + z.keys_text[1] + '  vel ' + z.vels[0] + '–' + z.vels[1]; }).join('\n'),
      zones: zs,
    };
  }
  var mockFxOrder = [[], [], []];   // per rack (main, bus 1, bus 2); empty = default, like PatchBlobs
  // A subset of the built-in table names (schachtel_dsp::wavetable::BUILTIN_NAMES).
  var mockTables = { builtin: ["Basic Shapes","Analog Mini","PWM Sweep","Sub BD Sine","Juno Saw","Warm Square","Acid Reese","Formant Vowel","Choir Pad","Digital FM","Glass Bell","Crystal Shimmer"], slots: ['Basic Shapes', 'Basic Shapes', 'Basic Shapes'] };
  var mockRoutes = [
    { src: 4, dst: 1, amt: 0.45, aux: 0, curve: 0, bipolar: true, muted: false },
    { src: 2, dst: 12, amt: -0.30, aux: 0, curve: 0, bipolar: true, muted: false },
    { src: 5, dst: 24, amt: 0.35, aux: 0, curve: 0, bipolar: true, muted: false },
    { src: 16, dst: 36, amt: 0.30, aux: 0, curve: 0, bipolar: true, muted: false },
  ];
  window.SCHACHTEL_MOCK_ROUTES = function () { return mockRoutes; };
  // Like the plugin's preset list: keep each entry's metadata, `meta` overrides by key.
  var mockCurrent = 'init';
  var mockMeterTimer = 0, mockMeterOn = false;
  window.SCHACHTEL_MOCK_METERS_ON = function () { return mockMeterOn; };
  function mockRelist(meta) {
    var all = window.SCHACHTEL_MOCK_PRESETS || [];
    var prev = {};
    (all[0].list || []).forEach(function (e) { prev[e.key] = e; });
    var l = all.map(function (x) {
      return meta[x.key] || prev[x.key] || { key: x.key, name: x.name, group: x.key.indexOf('user/') === 0 ? 'user' : 'factory', author: '', category: '', comment: x.comment || '', tags: [], fav: false };
    });
    all.forEach(function (x) { x.list = l; });
  }
  /** Which of clips 2..12 hold something (the mock does not keep the content). @type {boolean[]} */
  var mockClips = [false, false, false, false, false, false, false, false, false, false, false];
  /** @type {Array<{len: number, notes: number[][], chord?: boolean, strums?: number[][]}>} */
  var mockNoteClips = [];
  for (var mi = 0; mi < 12; mi++) mockNoteClips.push({ len: 4, notes: [] });
  window.ipc = {
    postMessage: function (s) {
      var m = JSON.parse(s);
      log.push(m);
      var p = byId[m.id];
      switch (m.t) {
        case 'hello':
          recv({ t: 'params', list: JSON.parse(JSON.stringify(list)), theme: window.SCHACHTEL_MOCK_THEME || '' });
          if (window.SCHACHTEL_MOCK_PRESETS) recv(window.SCHACHTEL_MOCK_PRESETS[0]);
          recv({ t: 'samples', list: samples.slice(), gr_xy: grXy.slice() });
          recv({ t: 'routes', list: JSON.parse(JSON.stringify(mockRoutes)), meta: window.SCHACHTEL_MOCK_MOD_META || {} });
          mockFxOrder.forEach(function (o, r) { recv({ t: 'fx-order', rack: r, order: o.slice() }); });
          recv({ t: 'clips', used: mockClips.slice() });
          recv({ t: 'note-clips', clips: JSON.parse(JSON.stringify(mockNoteClips)) });
          recv({ t: 'wavetables', builtin: mockTables.builtin, slots: mockTables.slots.slice() });
          break;
        case 'clip':
          if (m.to >= 2 && m.to <= 12) mockClips[m.to - 2] = m.op === 'copy';
          recv({ t: 'clips', used: mockClips.slice() });
          break;
        case 'note-clip':
          var prev = mockNoteClips[m.slot - 1] || {};
          mockNoteClips[m.slot - 1] = {
            len: m.len,
            notes: m.notes,
            chord: m.chord !== undefined ? m.chord : !!prev.chord,
            strums: m.strums !== undefined ? m.strums : prev.strums || [],
          };
          recv({ t: 'note-clips', clips: mockNoteClips.map(function (c) { return JSON.parse(JSON.stringify(c)); }) });
          break;
        case 'set':
          p.v = p.steps ? Math.round(m.v * p.steps) / p.steps : m.v;
          recv({ t: 'param', id: p.id, v: p.v, text: text(p) });
          break;
        case 'preset': {
          var pm = (window.SCHACHTEL_MOCK_PRESETS || []).filter(function (x) { return x.key === m.key; })[0];
          if (!pm) break;
          Object.keys(pm.values).forEach(function (id) {
            var q = byId[id];
            if (q && Math.abs(q.v - pm.values[id]) > 1e-6) { q.v = pm.values[id]; recv({ t: 'param', id: id, v: q.v, text: text(q) }); }
          });
          mockCurrent = pm.key;
          recv(pm);
          break;
        }
        case 'save': {
          var all = window.SCHACHTEL_MOCK_PRESETS || [];
          var key = 'user/' + m.name + '.schachtel';
          var exists = all.some(function (x) { return x.key === key; });
          if (exists && !m.overwrite) { recv({ t: 'saved', ok: false, error: 'exists', text: 'A preset with this name exists.' }); break; }
          var values = {};
          list.forEach(function (q) { values[q.id] = q.v; });
          var entry = { t: 'preset', key: key, name: m.name, comment: m.comment || '', values: values };
          if (!exists) all.push(entry); else all[all.findIndex(function (x) { return x.key === key; })] = entry;
          var meta = {};
          meta[key] = { key: key, name: m.name, group: 'user', author: m.author || 'user', category: m.category || '', comment: m.comment || '', tags: String(m.tags || '').split(/[,;]/).map(function (t) { return t.trim(); }).filter(function (t, i, all) { return t && all.findIndex(function (u) { return u.toLowerCase() === t.toLowerCase(); }) === i; }), fav: false };
          mockRelist(meta);
          mockCurrent = key;
          recv({ t: 'saved', ok: true, key: key });
          recv(entry);
          break;
        }
        case 'preset-fav': {
          var pl = (window.SCHACHTEL_MOCK_PRESETS || [])[0].list.map(function (e) { return e.key === m.key ? Object.assign({}, e, { fav: !!m.on }) : e; });
          var favMeta = {};
          pl.forEach(function (e) { favMeta[e.key] = e; });
          mockRelist(favMeta);
          recv({ t: 'presets', list: (window.SCHACHTEL_MOCK_PRESETS || [])[0].list });
          break;
        }
        case 'audition': break;
        case 'preset-rename':
        case 'preset-delete': {
          var ps = window.SCHACHTEL_MOCK_PRESETS || [];
          var at = ps.findIndex(function (x) { return x.key === m.key; });
          if (at < 0 || m.key.indexOf('user/') !== 0) { recv({ t: 'preset-op', ok: false, op: m.t, error: 'name', text: 'Use letters or digits in the name.' }); break; }
          var reply = { t: 'presets' }, upd = {};
          if (m.t === 'preset-delete') {
            ps.splice(at, 1);
          } else {
            var nk = 'user/' + m.name + '.schachtel';
            if (nk !== m.key && ps.some(function (x) { return x.key === nk; })) { recv({ t: 'preset-op', ok: false, op: m.t, error: 'exists', text: 'A preset with this name exists.' }); break; }
            var old = (ps[0].list || []).filter(function (e) { return e.key === m.key; })[0] || {};
            upd[nk] = Object.assign({}, old, { key: nk, name: m.name });
            ps[at].key = nk; ps[at].name = m.name;
            if (mockCurrent === m.key) { mockCurrent = nk; reply.key = nk; reply.name = m.name; }
          }
          mockRelist(upd);
          reply.list = ps[0].list;
          recv({ t: 'preset-op', ok: true, op: m.t, key: m.t === 'preset-rename' ? ps[at].key : null });
          recv(reply);
          break;
        }
        case 'zoom': recv({ t: 'zoom', value: m.value, ok: true }); break;
        case 'mix-meters':
          // Like the plugin: levels at ~30 Hz only while the Mix page is shown. Channels that are
          // switched on wobble around −12 dBFS, the rest are silent.
          clearInterval(mockMeterTimer);
          mockMeterOn = !!m.on;
          if (m.on) {
            mockMeterTimer = setInterval(function () {
              var ons = ['osc1_on', 'osc2_on', 'osc3_on', 'sub_on', 'noise_on', 'flt1_on', 'flt2_on'];
              var db = ons.map(function (id) { return byId[id] && byId[id].v >= 0.5 ? -14 + Math.random() * 6 : -70; });
              // Bus returns: heard when any send to that bus is up.
              [1, 2].forEach(function (b) {
                var up = ['osc1', 'osc2', 'osc3', 'sub', 'noise'].some(function (s) { var q = byId['bus' + b + '_send_' + s]; return q && q.v > 0; });
                db.push(up ? -18 + Math.random() * 6 : -70);
              });
              db.push(-10 + Math.random() * 4);
              recv({ t: 'levels', db: db });
            }, 33);
          }
          break;
        case 'sample':
          // Like the plugin: the file(s) dropped last (SCHACHTEL_MOCK_DROP) go to the named slot.
          // SCHACHTEL_MOCK_DROP_ERROR emulates a file the loader refuses (e.g. an AIFF named .wav).
          if (!m.clear && window.SCHACHTEL_MOCK_DROP_ERROR) {
            recv({ t: 'sample-error', text: window.SCHACHTEL_MOCK_DROP_ERROR, slot: m.slot });
            break;
          }
          if (m.clear) samples[m.slot] = null;
          else if (Array.isArray(window.SCHACHTEL_MOCK_DROP)) samples[m.slot] = makeSampleEntry(window.SCHACHTEL_MOCK_DROP);
          else samples[m.slot] = makeSampleEntry([{ name: window.SCHACHTEL_MOCK_DROP || 'sample.wav' }]);
          recv({ t: 'samples', list: samples.slice(), gr_xy: grXy.slice() });
          break;
        case 'gr-xy':
          // Like the plugin: remember the pad's Y parameter per osc (null = X only).
          if (m.slot >= 0 && m.slot < 3) grXy[m.slot] = m.y || null;
          recv({ t: 'samples', list: samples.slice(), gr_xy: grXy.slice() });
          break;
        case 'tuning': {
          // Like the plugin: the file(s) dropped last (SCHACHTEL_MOCK_DROP) become the tuning; a
          // non-Scala name is refused.
          if (m.clear) tuning = null;
          else {
            var tn = Array.isArray(window.SCHACHTEL_MOCK_DROP) ? window.SCHACHTEL_MOCK_DROP[0].name : (window.SCHACHTEL_MOCK_DROP || 'tuning.scl');
            if (!/\.scl$/i.test(tn)) { recv({ t: 'tuning-error', text: 'Drop a .scl file (and a .kbm).' }); break; }
            tuning = { name: tn, info: 'Mock scale', map: false };
          }
          recv({ t: 'samples', list: samples.slice(), irs: irs.slice(), tuning: tuning });
          break;
        }
        case 'ir': {
          // Like the plugin: the file dropped last (SCHACHTEL_MOCK_DROP) becomes rack `m.rack`'s IR.
          var curIr = irs[m.rack] || null;
          if (m.clear) irs[m.rack] = null;
          else if (m.size) { if (curIr) irs[m.rack] = Object.assign({}, curIr, { size: m.size }); }
          else {
            var nm = Array.isArray(window.SCHACHTEL_MOCK_DROP) ? window.SCHACHTEL_MOCK_DROP[0].name : (window.SCHACHTEL_MOCK_DROP || 'ir.wav');
            irs[m.rack] = { name: nm, info: '/mock/' + nm, size: curIr ? curIr.size : 100 };
          }
          recv({ t: 'samples', list: samples.slice(), irs: irs.slice(), gr_xy: grXy.slice() });
          break;
        }
        case 'zone': {
          var cur = samples[m.slot];
          if (cur && cur.zones && cur.zones[m.index]) {
            var zs = cur.zones.slice();
            if (m.remove) {
              zs.splice(m.index, 1);
            } else {
              var z = Object.assign({}, zs[m.index], { keys: zs[m.index].keys.slice(), vels: zs[m.index].vels.slice() });
              var rn = parseNote(m.root); if (rn !== null) z.root = rn;
              var kl = parseNote(m.key_lo); if (kl !== null) { z.keys[0] = kl; if (z.keys[0] > z.keys[1]) z.keys[1] = z.keys[0]; }
              var kh = parseNote(m.key_hi); if (kh !== null) { z.keys[1] = kh; if (z.keys[1] < z.keys[0]) z.keys[0] = z.keys[1]; }
              if (m.vel_lo !== undefined && !isNaN(parseInt(m.vel_lo, 10))) { z.vels[0] = Math.max(0, Math.min(127, parseInt(m.vel_lo, 10))); if (z.vels[0] > z.vels[1]) z.vels[1] = z.vels[0]; }
              if (m.vel_hi !== undefined && !isNaN(parseInt(m.vel_hi, 10))) { z.vels[1] = Math.max(0, Math.min(127, parseInt(m.vel_hi, 10))); if (z.vels[1] < z.vels[0]) z.vels[0] = z.vels[1]; }
              if (m.tune !== undefined && !isNaN(parseFloat(m.tune))) z.tune = Math.max(-1200, Math.min(1200, Math.round(parseFloat(m.tune) * 10) / 10));
              if (m.gain_db !== undefined && !isNaN(parseFloat(m.gain_db))) z.gain_db = Math.max(-96, Math.min(24, Math.round(parseFloat(m.gain_db) * 10) / 10));
              zs[m.index] = z;
            }
            samples[m.slot] = makeSampleEntry(zs);
          }
          recv({ t: 'samples', list: samples.slice(), gr_xy: grXy.slice() });
          break;
        }
        case 'wavetable':
          mockTables.slots[m.slot] = m.name;
          recv({ t: 'wavetables', builtin: mockTables.builtin, slots: mockTables.slots.slice() });
          break;
        case 'wt-get': {
          // Like the host: the slot's frames as base64 f32 (here 4 frames, sine -> saw).
          var wf = new Float32Array(4 * 2048);
          for (var fi = 0; fi < 4; fi++) {
            for (var si = 0; si < 2048; si++) {
              var ph = si / 2048;
              wf[fi * 2048 + si] = (1 - fi / 3) * Math.sin(2 * Math.PI * ph) + (fi / 3) * (1 - 2 * ph);
            }
          }
          var wu = new Uint8Array(wf.buffer), ws = '';
          for (var bi = 0; bi < wu.length; bi += 0x8000) ws += String.fromCharCode.apply(null, /** @type {any} */ (wu.subarray(bi, bi + 0x8000)));
          setTimeout(function () { recv({ t: 'wt-frames', slot: m.slot, name: mockTables.slots[m.slot], frames: 4, data: btoa(ws) }); }, 10);
          break;
        }
        case 'wt-set':
          mockTables.slots[m.slot] = m.name;
          recv({ t: 'wavetables', builtin: mockTables.builtin, slots: mockTables.slots.slice() });
          break;
        case 'wt-export':
          recv({ t: 'wt-exported', slot: m.slot, ok: true, path: 'Documents/schachtel/Wavetables/' + (m.name || 'Edited') + '.wav' });
          break;
        case 'wt-drop-frame': {
          var df = new Float32Array(2048);
          for (var di = 0; di < 2048; di++) df[di] = di < 1024 ? 0.75 : -0.75;
          var du = new Uint8Array(df.buffer), ds = '';
          for (var dbi = 0; dbi < du.length; dbi += 0x8000) ds += String.fromCharCode.apply(null, /** @type {any} */ (du.subarray(dbi, dbi + 0x8000)));
          setTimeout(function () { recv({ t: 'wt-frame-replaced', slot: m.slot, frame: m.frame, name: 'dropped_cycle', data: btoa(ds) }); }, 10);
          break;
        }
        case 'fx-order':
          var rk = m.rack || 0;
          if (rk >= 0 && rk < 3) mockFxOrder[rk] = (m.order || []).slice(0, 10);
          mockFxOrder.forEach(function (o, r) { recv({ t: 'fx-order', rack: r, order: o.slice() }); });
          break;
        case 'route': {
          if (m.op === 'add' && mockRoutes.length < 64) {
            mockRoutes.push({ src: m.src || 4, dst: m.dst || 24, amt: m.amt !== undefined ? m.amt : 0.4, aux: 0, curve: 0, bipolar: true, muted: false, aux_inv: false, out: 1, pts: [] });
          } else if (m.op === 'set' && mockRoutes[m.index]) {
            var rt = mockRoutes[m.index];
            if (m.src !== undefined) rt.src = m.src;
            if (m.dst !== undefined) rt.dst = m.dst;
            if (m.amt !== undefined) rt.amt = Math.max(-1, Math.min(1, m.amt));
            if (m.aux !== undefined) rt.aux = m.aux;
            if (m.curve !== undefined) rt.curve = m.curve;
            if (m.bipolar !== undefined) rt.bipolar = m.bipolar;
            if (m.muted !== undefined) rt.muted = m.muted;
            if (m.aux_inv !== undefined) rt.aux_inv = m.aux_inv;
            if (m.point !== undefined) rt.point = Math.max(0, Math.min(63, m.point | 0));
            if (m.out !== undefined) rt.out = Math.max(0, Math.min(1, m.out));
            if (m.pts !== undefined) rt.pts = m.pts.slice(0, 16).map(function (p) { return p.slice(); }).sort(function (a, b) { return a[0] - b[0]; });
          } else if (m.op === 'del' && m.index >= 0 && m.index < mockRoutes.length) {
            mockRoutes.splice(m.index, 1);
          }
          recv({ t: 'routes', list: JSON.parse(JSON.stringify(mockRoutes)), meta: window.SCHACHTEL_MOCK_MOD_META || {} });
          break;
        }
        case 'apply':
          Object.keys(m.values).forEach(function (id) {
            var q = byId[id];
            if (q && Math.abs(q.v - m.values[id]) > 1e-6) { q.v = m.values[id]; recv({ t: 'param', id: id, v: q.v, text: text(q) }); }
          });
          break;
        case 'text': {
          var n = parseFloat(m.text);
          if (!isNaN(n)) { p.v = Math.max(0, Math.min(1, n / 100)); recv({ t: 'param', id: p.id, v: p.v, text: text(p) }); }
          break;
        }
      }
    },
  };
  // Fake output, meters and grain clouds so the editor moves in dev.html.
  var ph = 0;
  setInterval(function () {
    if (!window.schachtel) return;
    var pts = [];
    for (var i = 0; i < 128; i++) pts.push(0.6 * Math.sin(ph + i / 6) * Math.sin(i / 40));
    ph += 0.3;
    window.schachtel.receive({ t: 'viz', pts: pts });
    window.schachtel.receive({ t: 'meters', voices: 3, cpu: 4.2 });
    var q = byId.quality ? Math.round(byId.quality.v * byId.quality.steps) : 1;
    var cap = q === 0 ? 32 : q === 2 ? 128 : 96;
    var gslots = [1, 2, 3].map(function (n) {
      var ty = byId['osc' + n + '_type'];
      if (!ty || Math.round(ty.v * ty.steps) !== 2) return { active: 0, cap: cap, pts: [] };
      var pos = byId['osc' + n + '_gr_pos'] ? byId['osc' + n + '_gr_pos'].v : 0.25;
      var spray = byId['osc' + n + '_gr_spray'] ? byId['osc' + n + '_gr_spray'].v : 0.1;
      var panS = byId['osc' + n + '_gr_pan_spread'] ? byId['osc' + n + '_gr_pan_spread'].v : 0.3;
      var count = 12;
      var gpts = [];
      for (var k = 0; k < count; k++) {
        var t = (ph * 0.4 + k * 0.73 + n) % 1;
        var gp = Math.max(0, Math.min(1, pos + Math.sin(ph * 0.7 + k * 2.1) * Math.max(0.03, spray * 0.5)));
        var gpan = Math.cos(ph * 0.5 + k * 1.7) * panS;
        var gamp = Math.sin(t * Math.PI);
        gpts.push([gp, gpan, gamp]);
      }
      return { active: count, cap: cap, pts: gpts };
    });
    window.schachtel.receive({ t: 'grains', slots: gslots });
    var sslots = [1, 2, 3].map(function (n) {
      var ty = byId['osc' + n + '_type'];
      if (!ty || Math.round(ty.v * ty.steps) !== 3) return { active: false, bands: [] };
      var tilt = byId['osc' + n + '_sp_tilt'] ? (byId['osc' + n + '_sp_tilt'].v - 0.5) * 2 : 0;
      var lo = byId['osc' + n + '_sp_lo_cut'] ? byId['osc' + n + '_sp_lo_cut'].v : 0;
      var hi = byId['osc' + n + '_sp_hi_cut'] ? byId['osc' + n + '_sp_hi_cut'].v : 1;
      var frz = byId['osc' + n + '_sp_freeze'] && byId['osc' + n + '_sp_freeze'].v >= 0.5;
      var t = frz ? 1.2 : ph;
      var loF = 20 + 19980 * Math.pow(lo, 4);
      var hiF = 20 + 19980 * Math.pow(hi, 4);
      var bands = [];
      for (var b = 0; b < 64; b++) {
        var u = b / 63;
        var f = 20 * Math.pow(1000, u);
        var env = 0.72 * Math.exp(-Math.pow((u - 0.32) / 0.24, 2))
                + 0.45 * Math.exp(-Math.pow((u - 0.62) / 0.16, 2))
                + 0.18 * (0.5 + 0.5 * Math.sin(t * 1.1 + b * 0.45 + n));
        env *= Math.pow(2, tilt * (u - 0.56) * 1.5);
        if (f < loF) env *= Math.pow(f / loF, 2);
        if (f > hiF) env *= Math.pow(hiF / f, 2);
        bands.push(Math.max(0, Math.min(255, Math.round(env * 220))));
      }
      return { active: true, bands: bands };
    });
    window.schachtel.receive({ t: 'spectrum', slots: sslots });
  }, 100);
})();
