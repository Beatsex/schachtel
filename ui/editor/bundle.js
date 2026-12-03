/* schachtel — liquid glass runtime. window.Schachtel: init, liquify, liquifyAll, knob, knobs, arc, lensSupported. No dependencies. */
(function () {
  'use strict';
  var NS = 'http://www.w3.org/2000/svg';
  var defs = null, uid = 0;
  // ponytail: UA check — only Chromium renders an SVG url() inside backdrop-filter (WebView2, CEF/jweb, Chrome).
  // WebKit and Firefox keep the CSS blur fallback. Swap for a feature test if one ever exists.
  var LENS_OK = /Chrome\//.test(navigator.userAgent);

  function getDefs() {
    if (defs && defs.isConnected) return defs;
    var svg = document.createElementNS(NS, 'svg');
    svg.setAttribute('aria-hidden', 'true');
    svg.style.cssText = 'position:absolute;width:0;height:0;overflow:hidden';
    defs = document.createElementNS(NS, 'defs');
    svg.appendChild(defs);
    document.body.appendChild(svg);
    return defs;
  }

  // Displacement map for a rounded rect: a circular bevel `bezel` px wide at the rim pulls the backdrop inward.
  // R = x shift, G = y shift, 128 = none.
  function lensMap(w, h, r, bezel) {
    var c = document.createElement('canvas');
    c.width = w; c.height = h;
    var ctx = c.getContext('2d'), img = ctx.createImageData(w, h), d = img.data;
    var hx = w / 2 - r, hy = h / 2 - r;
    for (var j = 0; j < h; j++) {
      for (var i = 0; i < w; i++) {
        var px = i + 0.5 - w / 2, py = j + 0.5 - h / 2;
        var qx = Math.abs(px) - hx, qy = Math.abs(py) - hy;
        var ox = Math.max(qx, 0), oy = Math.max(qy, 0);
        var inside = r - Math.hypot(ox, oy) - Math.min(Math.max(qx, qy), 0); // distance to the rim
        var k = (j * w + i) * 4, dx = 0, dy = 0;
        if (inside > 0 && inside < bezel) {
          var nx, ny;
          if (qx > 0 && qy > 0) { var l = Math.hypot(ox, oy) || 1; nx = ox / l; ny = oy / l; }
          else if (qx > qy) { nx = 1; ny = 0; } else { nx = 0; ny = 1; }
          var t = 1 - inside / bezel, m = 1 - Math.sqrt(1 - t * t);
          dx = -nx * (px < 0 ? -1 : 1) * m;
          dy = -ny * (py < 0 ? -1 : 1) * m;
        }
        d[k] = 128 + dx * 127; d[k + 1] = 128 + dy * 127; d[k + 2] = 128; d[k + 3] = 255;
      }
    }
    ctx.putImageData(img, 0, 0);
    return c.toDataURL();
  }

  function liquify(el) {
    if (!LENS_OK) return false;
    var b = el.getBoundingClientRect(), w = Math.round(b.width), h = Math.round(b.height);
    if (w < 8 || h < 8) return false;
    var cs = getComputedStyle(el);
    var r = Math.min(parseFloat(cs.borderTopLeftRadius) || 0, w / 2, h / 2);
    var bezel = Math.max(3, Math.min(parseFloat(cs.getPropertyValue('--lens-bezel')) || 14, w / 2, h / 2));
    var depth = parseFloat(cs.getPropertyValue(el.dataset.lens === 'strong' ? '--lens-depth-strong' : '--lens-depth')) || 28;
    var id = el._sgLens || (el._sgLens = 'sg-lens-' + (++uid));
    var f = document.getElementById(id);
    if (!f) { f = document.createElementNS(NS, 'filter'); f.id = id; getDefs().appendChild(f); }
    f.setAttribute('x', '0'); f.setAttribute('y', '0');
    f.setAttribute('width', w); f.setAttribute('height', h);
    f.setAttribute('filterUnits', 'userSpaceOnUse');
    f.setAttribute('color-interpolation-filters', 'sRGB');
    f.innerHTML = '<feImage href="' + lensMap(w, h, r, bezel) + '" x="0" y="0" width="' + w + '" height="' + h +
      '" preserveAspectRatio="none" result="map"></feImage><feDisplacementMap in="SourceGraphic" in2="map" scale="' + depth +
      '" xChannelSelector="R" yChannelSelector="G"></feDisplacementMap>';
    el.style.backdropFilter = 'url(#' + id + ') blur(var(--sg-blur)) saturate(var(--lens-saturate))';
    return true;
  }

  var ro = LENS_OK && typeof ResizeObserver !== 'undefined' &&
    new ResizeObserver(function (entries) { entries.forEach(function (e) { liquify(e.target); }); });

  function liquifyAll(root) {
    (root || document).querySelectorAll('[data-lens]').forEach(function (el) {
      if (ro) ro.observe(el); else liquify(el); // the observer fires once on observe, then on every resize
    });
  }

  // Knob arcs: 270 degrees, 7:30 to 4:30, on a 48px dial.
  function pt(r, a) { a = a * Math.PI / 180; return [24 + r * Math.cos(a), 24 + r * Math.sin(a)]; }
  function f1(n) { return Math.round(n * 10) / 10; }
  function clamp(v) { return Math.max(0, Math.min(1, v)); }
  function arc(r, v0, v1) {
    if (v1 < v0) { var s = v0; v0 = v1; v1 = s; }
    v0 = clamp(v0); v1 = clamp(v1);
    if (v1 - v0 < 0.004) return '';
    var a0 = 135 + 270 * v0, a1 = 135 + 270 * v1, p0 = pt(r, a0), p1 = pt(r, a1);
    return 'M' + f1(p0[0]) + ' ' + f1(p0[1]) + ' A' + r + ' ' + r + ' 0 ' + (a1 - a0 > 180 ? 1 : 0) + ' 1 ' + f1(p1[0]) + ' ' + f1(p1[1]);
  }

  function setValue(el, v) {
    el.dataset.value = clamp(v);
    delete el.dataset.display;
    knob(el);
    el.dispatchEvent(new CustomEvent('input', { bubbles: true }));
  }

  function wire(el) {
    // Vertical drag, 160 px = full range, Shift = 5x finer (as before). Each move adds its own step,
    // so pressing or releasing Shift mid-drag never jumps, and turning back after hitting an end
    // responds at once (no dead zone from overshoot).
    var py = null;
    var stop = function () { py = null; };
    el.setAttribute('role', 'slider');
    el.addEventListener('pointerdown', function (e) {
      if (e.button !== 0) return;
      el.setPointerCapture(e.pointerId); py = e.clientY; el.focus();
    });
    el.addEventListener('pointermove', function (e) {
      if (py === null) return;
      var d = py - e.clientY;
      py = e.clientY;
      if (d) setValue(el, (+el.dataset.value || 0) + d / (e.shiftKey ? 800 : 160));
    });
    el.addEventListener('pointerup', stop);
    el.addEventListener('pointercancel', stop);
    el.addEventListener('lostpointercapture', stop);
    // Mouse wheel / trackpad: 1 % per notch, 0.2 % with Shift, while the pointer is on the knob.
    // Off when the root carries data-wheel="off" (Settings, as Serum 2's "Mouse wheel param control").
    el.addEventListener('wheel', function (e) {
      if (document.documentElement.dataset.wheel === 'off') return;
      var d = -(e.deltaY || e.deltaX);
      if (!d) return;
      e.preventDefault();
      var notch = e.deltaMode === 1 ? Math.sign(d) : Math.max(-3, Math.min(3, d / 100));
      setValue(el, (+el.dataset.value || 0) + notch * (e.shiftKey ? 0.002 : 0.01));
    }, { passive: false });
    el.addEventListener('dblclick', function () { setValue(el, +(el.dataset.default || 0)); });
    el.addEventListener('keydown', function (e) {
      var s = e.shiftKey ? 0.05 : 0.01; // UX spec §6: Shift = coarse on the keyboard
      var k = { ArrowUp: s, ArrowRight: s, ArrowDown: -s, ArrowLeft: -s, PageUp: 0.1, PageDown: -0.1 }[e.key];
      if (k === undefined) return;
      e.preventDefault();
      setValue(el, (+el.dataset.value || 0) + k);
    });
  }

  function knob(el) {
    if (!el._sgKnob) {
      el._sgKnob = true;
      el.classList.add('sg-knob');
      // The cap is solid: glass is kept for controls that move across something (thumbs, tabs), not for every knob.
      el.innerHTML = '<span class="dial"><svg viewBox="0 0 48 48" aria-hidden="true"><path class="k-track"></path><path class="k-fill"></path><path class="k-mod"></path></svg>' +
        '<span class="cap"></span>' +
        '<svg viewBox="0 0 48 48" aria-hidden="true"><path class="k-ptr"></path></svg></span><span class="lbl"></span><span class="val"></span>';
      if (el.hasAttribute('tabindex')) wire(el);
    }
    var v = clamp(+el.dataset.value || 0), m = +el.dataset.mod || 0;
    var q = function (s) { return el.querySelector(s); };
    var a = 135 + 270 * v, p0 = pt(4, a), p1 = pt(12, a);
    var label = el.dataset.label || '', shown = el.dataset.display || Math.round(v * 100) + ' %';
    q('.k-track').setAttribute('d', arc(19, 0, 1));
    q('.k-fill').setAttribute('d', arc(19, 0, v));
    // Bipolar routes swing both ways around the value, unipolar ones only towards +m.
    q('.k-mod').setAttribute('d', !m ? '' : 'modBi' in el.dataset ? arc(23, v - Math.abs(m), v + Math.abs(m)) : arc(23, v, v + m));
    q('.k-ptr').setAttribute('d', 'M' + f1(p0[0]) + ' ' + f1(p0[1]) + ' L' + f1(p1[0]) + ' ' + f1(p1[1]));
    q('.lbl').textContent = label;
    q('.val').textContent = shown;
    if (el.hasAttribute('tabindex')) {
      el.setAttribute('aria-label', label);
      el.setAttribute('aria-valuemin', '0');
      el.setAttribute('aria-valuemax', '100');
      el.setAttribute('aria-valuenow', String(Math.round(v * 100)));
      el.setAttribute('aria-valuetext', shown + (m ? ', modulated' : ''));
    }
  }

  function knobs(root) { (root || document).querySelectorAll('[data-knob]').forEach(knob); }

  // Slider: a native range input (keyboard, screen readers, host focus) drawn over by track, fill, mod bar and a glass thumb.
  function slider(el) {
    if (!el._sgSlider) {
      el._sgSlider = true;
      el.classList.add('sg-slider');
      var glass = !el.closest('.sg-glass'); // one glass layer: the thumb goes solid inside a glass panel
      el.innerHTML = '<span class="row"><span class="lbl"></span><span class="val"></span></span>' +
        '<span class="rail"><span class="s-track"></span><span class="s-fill"></span><span class="s-mod"></span>' +
        '<input type="range" min="0" max="1000" step="1">' +
        '<span class="thumb' + (glass ? ' sg-glass is-clear" data-lens="' : '') + '"></span></span>';
      var inp = el.querySelector('input');
      inp.addEventListener('input', function () { el.dataset.value = inp.value / 1000; delete el.dataset.display; slider(el); });
      inp.addEventListener('dblclick', function () {
        inp.value = Math.round(clamp(+(el.dataset.default || 0)) * 1000);
        inp.dispatchEvent(new Event('input', { bubbles: true }));
      });
    }
    var v = clamp(+el.dataset.value || 0), m = +el.dataset.mod || 0;
    var label = el.dataset.label || '', shown = el.dataset.display || Math.round(v * 100) + ' %';
    var inp2 = el.querySelector('input');
    inp2.value = Math.round(v * 1000);
    inp2.setAttribute('aria-label', label);
    inp2.setAttribute('aria-valuetext', shown + (m ? ', modulated' : ''));
    el.style.setProperty('--v', v);
    el.style.setProperty('--m0', clamp(Math.min(v, v + m)));
    el.style.setProperty('--m1', clamp(Math.max(v, v + m)));
    el.querySelector('.s-mod').style.display = m ? '' : 'none';
    el.querySelector('.lbl').textContent = label;
    el.querySelector('.val').textContent = shown;
  }

  function sliders(root) { (root || document).querySelectorAll('[data-slider]').forEach(slider); }

  // Segmented with a sliding thumb: tap a choice and the thumb glides there; drag the thumb and it snaps to the nearest one.
  // On the ground the thumb is a lensing glass drop over the labels; inside a glass panel it is a solid accent pill under them.
  function segmented(el) {
    if (el._sgSeg) return;
    el._sgSeg = true;
    var glass = !(el.parentElement && el.parentElement.closest('.sg-glass'));
    var btns = [].slice.call(el.querySelectorAll('button'));
    var thumb = document.createElement('span');
    thumb.className = 'seg-thumb' + (glass ? ' sg-glass is-clear' : '');
    if (glass) thumb.setAttribute('data-lens', '');
    thumb.setAttribute('aria-hidden', 'true');
    el.appendChild(thumb);
    el.classList.add('has-thumb');
    if (glass) el.classList.add('has-glass-thumb');

    function current() { return btns.filter(function (b) { return b.getAttribute('aria-pressed') === 'true'; })[0] || btns[0]; }
    function place(b, animate) {
      thumb.classList.toggle('no-anim', !animate);
      thumb.style.width = b.offsetWidth + 'px';
      thumb.style.transform = 'translateX(' + b.offsetLeft + 'px)';
    }
    function select(b) {
      btns.forEach(function (o) { o.setAttribute('aria-pressed', String(o === b)); });
      place(b, true);
      el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { button: b, index: btns.indexOf(b) } }));
    }
    function nearest() {
      var r = thumb.getBoundingClientRect(), mid = r.left + r.width / 2;
      return btns.reduce(function (a, b) {
        var ra = a.getBoundingClientRect(), rb = b.getBoundingClientRect();
        return Math.abs(rb.left + rb.width / 2 - mid) < Math.abs(ra.left + ra.width / 2 - mid) ? b : a;
      });
    }

    var x0 = null, left0 = 0, moved = false, down = null;
    el.addEventListener('pointerdown', function (e) {
      down = e.target.closest('button'); x0 = e.clientX; moved = false; left0 = current().offsetLeft;
      el.setPointerCapture(e.pointerId);
    });
    el.addEventListener('pointermove', function (e) {
      if (x0 === null) return;
      var dx = e.clientX - x0;
      if (!moved && Math.abs(dx) < 4) return;
      moved = true;
      el.classList.add('is-dragging');
      thumb.classList.add('no-anim');
      var min = btns[0].offsetLeft, max = btns[btns.length - 1].offsetLeft + btns[btns.length - 1].offsetWidth - thumb.offsetWidth;
      thumb.style.transform = 'translateX(' + Math.max(min, Math.min(max, left0 + dx)) + 'px)';
    });
    el.addEventListener('pointerup', function () {
      if (x0 === null) return;
      x0 = null; el.classList.remove('is-dragging');
      if (moved) select(nearest()); else if (down) select(down);
    });
    el.addEventListener('pointercancel', function () { x0 = null; el.classList.remove('is-dragging'); place(current(), true); });
    // Keyboard (Enter/Space on a focused segment) arrives as a click with detail 0; pointer taps are handled above.
    el.addEventListener('click', function (e) { var b = e.target.closest('button'); if (b && e.detail === 0) select(b); });

    // Re-place when fonts load or the layout changes size.
    if (typeof ResizeObserver !== 'undefined') new ResizeObserver(function () { if (x0 === null) place(current(), false); }).observe(el);
    else place(current(), false);
  }

  function segments(root) { (root || document).querySelectorAll('[data-seg]').forEach(segmented); }

  function init(root) { knobs(root); sliders(root); segments(root); liquifyAll(root); }

  window.Schachtel = { init: init, liquify: liquify, liquifyAll: liquifyAll, knob: knob, knobs: knobs, slider: slider, sliders: sliders, segmented: segmented, segments: segments, arc: arc, lensSupported: LENS_OK };
})();
