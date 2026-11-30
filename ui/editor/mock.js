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
        case 'hello': recv({ t: 'params', list: JSON.parse(JSON.stringify(list)), theme: window.SCHACHTEL_MOCK_THEME || 'dark' }); break;
        case 'set':
          p.v = p.steps ? Math.round(m.v * p.steps) / p.steps : m.v;
          recv({ t: 'param', id: p.id, v: p.v, text: text(p) });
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
