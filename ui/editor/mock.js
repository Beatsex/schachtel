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
  var samples = [null, null, null];
  var recv = function (m) { setTimeout(function () { window.schachtel.receive(m); }, 0); };
  function text(p) {
    if (p.labels) return p.labels[Math.round(p.v * p.steps)];
    return Math.round(p.v * 100) + ' %';
  }
  window.ipc = {
    postMessage: function (s) {
      var m = JSON.parse(s);
      log.push(m);
      var p = byId[m.id];
      switch (m.t) {
        case 'hello':
          recv({ t: 'params', list: JSON.parse(JSON.stringify(list)), theme: window.SCHACHTEL_MOCK_THEME || 'dark' });
          if (window.SCHACHTEL_MOCK_PRESETS) recv(window.SCHACHTEL_MOCK_PRESETS[0]);
          recv({ t: 'samples', list: samples.slice() });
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
          recv(pm);
          break;
        }
        case 'save': {
          var all = window.SCHACHTEL_MOCK_PRESETS;
          var key = 'user/' + m.name + '.schachtel';
          var exists = all.some(function (x) { return x.key === key; });
          if (exists && !m.overwrite) { recv({ t: 'saved', ok: false, error: 'exists', text: 'A preset with this name exists.' }); break; }
          var values = {};
          list.forEach(function (q) { values[q.id] = q.v; });
          var entry = { t: 'preset', key: key, name: m.name, comment: '', values: values };
          if (!exists) all.push(entry); else all[all.findIndex(function (x) { return x.key === key; })] = entry;
          var l = all.map(function (x) { return { key: x.key, name: x.name, group: x.key.indexOf('user/') === 0 ? 'user' : 'factory' }; });
          all.forEach(function (x) { x.list = l; });
          recv({ t: 'saved', ok: true, key: key });
          recv(entry);
          break;
        }
        case 'zoom': recv({ t: 'zoom', value: m.value, ok: true }); break;
        case 'sample':
          // Like the plugin: the file dropped last (SCHACHTEL_MOCK_DROP) goes to the named slot.
          samples[m.slot] = m.clear ? null : { name: window.SCHACHTEL_MOCK_DROP || 'sample.wav', info: '1.00 s · mono · 48.0 kHz' };
          recv({ t: 'samples', list: samples.slice() });
          break;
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
  // Fake output and meters so the header moves.
  var ph = 0;
  setInterval(function () {
    if (!window.schachtel) return;
    var pts = [];
    for (var i = 0; i < 128; i++) pts.push(0.6 * Math.sin(ph + i / 6) * Math.sin(i / 40));
    ph += 0.3;
    window.schachtel.receive({ t: 'viz', pts: pts });
    window.schachtel.receive({ t: 'meters', voices: 3, cpu: 4.2 });
  }, 100);
})();
