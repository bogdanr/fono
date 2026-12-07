/*
 * Fono overlay for the browser: a port of the Fono desktop app's recording
 * overlay, so the site can show each overlay style the way the app draws it.
 * It follows crates/fono-overlay/src/renderer.rs (panel, status label,
 * walking-letter highlight, bars, oscilloscope, FFT, heatmap, Terrain 3D,
 * System/360, transcript and reply text, VU bar), r3d.rs (camera and
 * projection for Terrain 3D), cortex.rs (the Glass Cortex LED grid and its
 * listening / thinking / answering phases) and lib.rs (the overlay states),
 * plus the capture taps and synthetic "thinking" frames in
 * crates/fono/src/session.rs. Like the Rust renderer it paints into a
 * software framebuffer at physical resolution, at the app's 50 ms data
 * cadence, and copies the panel to the canvas with putImageData.
 */
(function () {
  'use strict';

  if (typeof window === 'undefined') return;

  // ---------------------------------------------------------------------------
  //  Constants (renderer.rs, session.rs)
  // ---------------------------------------------------------------------------

  var WIN_WIDTH = 640;
  var WIN_MIN_HEIGHT = 80;
  var WIN_MAX_HEIGHT = 240;
  var WIN_WAVEFORM_HEIGHT = 100;
  var PADDING_X = 16;
  var PADDING_TOP = 8;
  var PADDING_BOT = 8;
  var ACCENT_WIDTH = 4;
  var CORNER_RADIUS = 12;
  var STATUS_FONT_PX = 13;
  var TEXT_FONT_PX = 20;
  var STATUS_TO_TEXT = 8;
  var LINE_GAP = 6;

  var COLOR_BG = 0xCC17171B;
  var COLOR_TEXT = 0xFFECECF1;
  var COLOR_TEXT_DIM = 0xCCAAAAB2;
  var COLOR_PONDER_HIGHLIGHT = 0xCCE6B073;

  var LEVELS_CAP = 60;
  var OSC_SAMPLES_CAP = 5000;
  var FFT_FRAMES_CAP = 120;

  var SAMPLE_RATE = 16000;
  var TICK_MS = 50;
  var TICK_SAMPLES = 800;
  var AMPLITUDE_CEILING = 0.22;
  var FFT_SIZE = 4096;
  var FFT_BINS = 300;
  var FFT_MAX_HZ_FFT = 1500;
  var FFT_MAX_HZ_HEATMAP = 6000;
  var FFT_DB_FLOOR = -20;
  var FFT_DB_CEILING = 30;

  var FONT_STACK = '"Fono Sans", system-ui, sans-serif';
  var FONT_WEIGHT = 600;

  var STYLES = [
    { id: 'bars', label: 'Bars',
      blurb: 'Scrolling amplitude bars, one for every 50 ms of audio; bars glow brighter at higher amplitude.' },
    { id: 'oscilloscope', label: 'Oscilloscope',
      blurb: 'A connected-line waveform drawn from the raw microphone samples.' },
    { id: 'fft', label: 'FFT',
      blurb: 'Vertical spectrum bars from a real-input FFT of the current audio frame.' },
    { id: 'heatmap', label: 'Heatmap',
      blurb: 'A rolling spectrogram: frequency on the vertical axis, time on the horizontal, magnitude as colour.' },
    { id: 'transcript', label: 'Transcript',
      blurb: 'A live transcription preview that shows the words while the speech-to-text backend produces them.' },
    { id: 'terrain3d', label: 'Terrain 3D',
      blurb: 'The FFT history as a wireframe surface: frequency along the long axis, time receding into the distance, magnitude as height.' },
    { id: 'system360', label: 'System/360',
      blurb: 'A grid of round lamps like a mainframe operator console; each frequency column lights dots from the bottom up.' },
    { id: 'cortex', label: 'Glass Cortex',
      blurb: 'A 6 × 46 LED grid of the local language model’s layers: the mic spectrum while listening, a prefill sweep while thinking, per-token layer activity while answering.' }
  ];

  // group: where the panel's data comes from. 'audio' = live capture,
  // 'synth' = the app's synthetic thinking frames, 'text' = text panel,
  // 'none' = label only. vu = the state meters the mic (state_has_vu_bar).
  var STATE_LIST = [
    { id: 'recording', label: 'RECORDING', accent: 0xFFE05454, group: 'audio', vu: true, walk: null, cortex: 'listening' },
    { id: 'pondering', label: 'PONDERING', accent: 0xFFE05454, group: 'audio', vu: true, walk: 'ponder', cortex: 'listening' },
    { id: 'polishing', label: 'POLISHING', accent: 0xFFE0A040, group: 'synth', vu: false, walk: 'polish', cortex: 'thinking' },
    { id: 'assistant', label: 'ASSISTANT', accent: 0xFF22C55E, group: 'audio', vu: true, walk: null, cortex: 'listening' },
    { id: 'assistant-pondering', label: 'PONDERING', accent: 0xFF22C55E, group: 'audio', vu: true, walk: 'ponder', cortex: 'listening' },
    { id: 'thinking', label: 'THINKING', accent: 0xFFF59E0B, group: 'synth', vu: false, walk: null, cortex: 'thinking' },
    { id: 'synthesising', label: 'SYNTHESISING', accent: 0xFFF59E0B, group: 'synth', vu: false, walk: null, cortex: 'thinking' },
    { id: 'speaking', label: 'SPEAKING', accent: 0xFF38BDF8, group: 'synth', vu: false, walk: null, cortex: 'speaking' },
    { id: 'reply', label: 'REPLY', accent: 0xFF2DD4BF, group: 'text', vu: false, walk: null, cortex: 'idle' },
    { id: 'live', label: 'LIVE', accent: 0xFF637AFF, group: 'text', vu: true, walk: null, cortex: 'listening' },
    { id: 'ignored', label: 'IGNORED', accent: 0xFF6B7280, group: 'none', vu: false, walk: null, cortex: 'listening' }
  ];

  var STYLE_BY_ID = {};
  STYLES.forEach(function (s) { STYLE_BY_ID[s.id] = s; });
  var STATE_BY_ID = {};
  STATE_LIST.forEach(function (s) { STATE_BY_ID[s.id] = s; });

  // ---------------------------------------------------------------------------
  //  Small helpers
  // ---------------------------------------------------------------------------

  function clamp(v, lo, hi) { return v < lo ? lo : (v > hi ? hi : v); }
  // f32::round rounds half away from zero; Math.round rounds half up.
  function roundAway(x) { return x < 0 ? -Math.round(-x) : Math.round(x); }

  function mulberry32(seed) {
    var s = seed >>> 0;
    return function () {
      s = (s + 0x6D2B79F5) >>> 0;
      var t = s;
      t = Math.imul(t ^ (t >>> 15), t | 1);
      t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }

  function chA(c) { return (c >>> 24) & 255; }
  function chR(c) { return (c >>> 16) & 255; }
  function chG(c) { return (c >>> 8) & 255; }
  function chB(c) { return c & 255; }
  function withAlpha(c, a) { return (((a & 255) << 24) | (c & 0xFFFFFF)) >>> 0; }

  // Pack RGBA into the platform's Uint32 pixel order without assuming
  // endianness.
  var PK8 = new Uint8ClampedArray(4);
  var PK32 = new Uint32Array(PK8.buffer);
  function pack(r, g, b, a) { PK8[0] = r; PK8[1] = g; PK8[2] = b; PK8[3] = a; return PK32[0]; }

  // ---------------------------------------------------------------------------
  //  Framebuffer and pixel primitives
  //
  //  The buffer holds straight (non-premultiplied) RGBA, which is what
  //  ImageData expects. `blend` is the source-over composite that the Rust
  //  `blend` performs in premultiplied space; the visible result is the same.
  // ---------------------------------------------------------------------------

  function Framebuffer(ctx, w, h) {
    this.w = w;
    this.h = h;
    this.img = ctx.createImageData(w, h);
    this.d = this.img.data;
    this.u = new Uint32Array(this.d.buffer);
  }

  function blend(d, i, r, g, b, a) {
    if (!(a > 0)) return;
    var da = d[i + 3];
    if (a >= 255 || da === 0) {
      d[i] = r; d[i + 1] = g; d[i + 2] = b; d[i + 3] = a;
      return;
    }
    var k = da * (255 - a) / 255;
    var oa = a + k;
    var inv = 1 / oa;
    d[i] = (r * a + d[i] * k) * inv;
    d[i + 1] = (g * a + d[i + 1] * k) * inv;
    d[i + 2] = (b * a + d[i + 2] * k) * inv;
    d[i + 3] = oa;
  }

  function rrPixel(d, w, xi, yi, x0, y0, x1, y1, r, ro2, cr, cg, cb, ca) {
    var xf = xi + 0.5;
    var yf = yi + 0.5;
    var dx = xf < x0 + r ? x0 + r - xf : (xf > x1 - r ? xf - (x1 - r) : 0);
    var dy = yf < y0 + r ? y0 + r - yf : (yf > y1 - r ? yf - (y1 - r) : 0);
    var cov = 255;
    if (dx !== 0 || dy !== 0) {
      var d2 = dx * dx + dy * dy;
      if (d2 >= ro2) return;
      cov = Math.trunc(clamp(r + 0.5 - Math.sqrt(d2), 0, 1) * 255);
    }
    blend(d, (yi * w + xi) * 4, cr, cg, cb, ca * cov / 255);
  }

  // Rounded rectangle with anti-aliased corners. As in the Rust version the
  // interior span replaces pixels with the colour (it does not blend), and
  // only the anti-aliased rim blends.
  function fillRoundRect(fb, x0, y0, x1, y1, radius, c) {
    var r = Math.min(radius, (x1 - x0) / 2, (y1 - y0) / 2);
    var yi0 = Math.trunc(Math.max(y0, 0));
    var yi1 = Math.max(Math.trunc(Math.min(y1, fb.h)), yi0);
    var xi0 = Math.trunc(Math.max(x0, 0));
    var xi1 = Math.max(Math.trunc(Math.min(x1, fb.w)), xi0);
    if (yi1 <= yi0 || xi1 <= xi0) return;
    var ix0 = Math.max(Math.ceil(x0 + r), xi0);
    var ix1 = Math.min(Math.floor(x1 - r), xi1);
    var iy0 = Math.max(Math.ceil(y0 + r), yi0);
    var iy1 = Math.min(Math.floor(y1 - r), yi1);
    var ro2 = (r + 0.5) * (r + 0.5);
    var cr = chR(c), cg = chG(c), cb = chB(c), ca = chA(c);
    var packed = pack(cr, cg, cb, ca);
    var d = fb.d, u = fb.u, w = fb.w, xi;
    for (var yi = yi0; yi < yi1; yi++) {
      if (yi >= iy0 && yi < iy1 && ix1 > ix0) {
        for (xi = xi0; xi < ix0; xi++) rrPixel(d, w, xi, yi, x0, y0, x1, y1, r, ro2, cr, cg, cb, ca);
        u.fill(packed, yi * w + ix0, yi * w + ix1);
        for (xi = ix1; xi < xi1; xi++) rrPixel(d, w, xi, yi, x0, y0, x1, y1, r, ro2, cr, cg, cb, ca);
      } else {
        for (xi = xi0; xi < xi1; xi++) rrPixel(d, w, xi, yi, x0, y0, x1, y1, r, ro2, cr, cg, cb, ca);
      }
    }
  }

  // One-pixel horizontal rule in COLOR_TEXT_DIM (the floor line under bars
  // and the FFT, and the oscilloscope's centre guide).
  function hRule(fb, x0, x1, y, coverage) {
    var yi = roundAway(y);
    if (yi < 0 || yi >= fb.h) return;
    var a = chA(COLOR_TEXT_DIM) * coverage / 255;
    var xa = Math.max(roundAway(Math.max(x0, 0)), 0);
    var xb = roundAway(Math.min(x1, fb.w));
    var d = fb.d, row = yi * fb.w;
    for (var x = xa; x < xb; x++) blend(d, (row + x) * 4, 0xAA, 0xAA, 0xB2, a);
  }

  // Liang-Barsky clip of a segment to the rectangle [lo, hi]; writes the
  // clipped endpoints to CLIP and returns false when nothing is left.
  var CLIP = new Float64Array(4);
  function clipSegment(x0, y0, x1, y1, xmin, ymin, xmax, ymax) {
    var t0 = 0, t1 = 1, dx = x1 - x0, dy = y1 - y0;
    var p = [-dx, dx, -dy, dy];
    var q = [x0 - xmin, xmax - x0, y0 - ymin, ymax - y0];
    for (var i = 0; i < 4; i++) {
      if (p[i] === 0) {
        if (q[i] < 0) return false;
      } else {
        var t = q[i] / p[i];
        if (p[i] < 0) { if (t > t1) return false; if (t > t0) t0 = t; }
        else { if (t < t0) return false; if (t < t1) t1 = t; }
      }
    }
    CLIP[0] = x0 + t0 * dx; CLIP[1] = y0 + t0 * dy;
    CLIP[2] = x0 + t1 * dx; CLIP[3] = y0 + t1 * dy;
    return true;
  }

  // Bresenham line (renderer.rs `draw_line_segment`). Segments reaching far
  // outside the buffer are clipped first so a stray projected point cannot
  // walk millions of off-screen pixels.
  function drawLine(fb, x0, y0, x1, y1, r, g, b, a) {
    var w = fb.w, h = fb.h;
    if (!(x0 >= -2 && x0 <= w + 1 && y0 >= -2 && y0 <= h + 1 && x1 >= -2 && x1 <= w + 1 && y1 >= -2 && y1 <= h + 1)) {
      if (!(x0 === x0 && y0 === y0 && x1 === x1 && y1 === y1)) return;
      if (!clipSegment(x0, y0, x1, y1, -2, -2, w + 1, h + 1)) return;
      x0 = CLIP[0]; y0 = CLIP[1]; x1 = CLIP[2]; y1 = CLIP[3];
    }
    var xa = roundAway(x0), ya = roundAway(y0), xb = roundAway(x1), yb = roundAway(y1);
    var dx = Math.abs(xb - xa), dy = -Math.abs(yb - ya);
    var sx = xa < xb ? 1 : -1, sy = ya < yb ? 1 : -1;
    var err = dx + dy, d = fb.d;
    for (;;) {
      if (xa >= 0 && ya >= 0 && xa < w && ya < h) blend(d, (ya * w + xa) * 4, r, g, b, a);
      if (xa === xb && ya === yb) break;
      var e2 = 2 * err;
      if (e2 >= dy) { err += dy; xa += sx; }
      if (e2 <= dx) { err += dx; ya += sy; }
    }
  }

  // Anti-aliased disc (System/360 lamps).
  function fillDisc(fb, cx, cy, radius, r, g, b, alpha) {
    if (radius <= 0 || alpha <= 0) return;
    var xMin = Math.floor(cx - radius - 1), xMax = Math.ceil(cx + radius + 1);
    var yMin = Math.floor(cy - radius - 1), yMax = Math.ceil(cy + radius + 1);
    var outer = (radius + 0.5) * (radius + 0.5);
    var innerR = Math.max(radius - 0.5, 0), inner = innerR * innerR;
    var d = fb.d, w = fb.w, h = fb.h;
    for (var yi = yMin; yi <= yMax; yi++) {
      if (yi < 0 || yi >= h) continue;
      var dy = yi + 0.5 - cy;
      for (var xi = xMin; xi <= xMax; xi++) {
        if (xi < 0 || xi >= w) continue;
        var dx = xi + 0.5 - cx;
        var d2 = dx * dx + dy * dy;
        if (d2 >= outer) continue;
        var cov = d2 <= inner ? 1 : clamp(radius + 0.5 - Math.sqrt(d2), 0, 1);
        var a = Math.trunc(alpha * cov);
        if (a === 0) continue;
        blend(d, (yi * w + xi) * 4, r, g, b, a);
      }
    }
  }

  // Alpha-blended filled rectangle (cortex.rs `blend_rect`), alpha in 0..1.
  function blendRect(fb, x, y, w, h, r, g, b, alpha) {
    var a = clamp(alpha, 0, 1) * 255;
    var xa = Math.max(x, 0), ya = Math.max(y, 0);
    var xb = Math.min(x + w, fb.w), yb = Math.min(y + h, fb.h);
    var d = fb.d, fw = fb.w;
    for (var yy = ya; yy < yb; yy++) {
      for (var xx = xa; xx < xb; xx++) blend(d, (yy * fw + xx) * 4, r, g, b, a);
    }
  }

  // ---------------------------------------------------------------------------
  //  Text: glyph coverage masks rendered once with the canvas text engine,
  //  then blended into the framebuffer the way ab_glyph coverage is.
  //  Characters advance by their own width with no kerning, as in the Rust
  //  `draw_line`.
  // ---------------------------------------------------------------------------

  var fontEpoch = 0;
  var maskCache = new Map();
  var scratch = null;
  var sctx = null;
  var advanceCache = new Map();

  function fontSpec(px) { return FONT_WEIGHT + ' ' + px + 'px ' + FONT_STACK; }

  function scratchCtx(w, h) {
    if (!scratch) {
      scratch = document.createElement('canvas');
      scratch.width = 64;
      scratch.height = 64;
      sctx = scratch.getContext('2d', { willReadFrequently: true });
    }
    if (scratch.width < w || scratch.height < h) {
      scratch.width = Math.max(scratch.width, w);
      scratch.height = Math.max(scratch.height, h);
    }
    sctx.clearRect(0, 0, Math.max(w, 1), Math.max(h, 1));
    return sctx;
  }

  function cachePut(key, value) {
    if (maskCache.size > 160) maskCache.clear();
    maskCache.set(key, value);
  }

  // Width of one character at a logical font size, used for word wrapping.
  function charAdvance(ch, px) {
    var key = fontEpoch + '|' + px + '|' + ch;
    var v = advanceCache.get(key);
    if (v === undefined) {
      var ctx = scratchCtx(1, 1);
      ctx.font = fontSpec(px);
      v = ctx.measureText(ch).width;
      if (advanceCache.size > 4000) advanceCache.clear();
      advanceCache.set(key, v);
    }
    return v;
  }

  function textAdvance(str, px) {
    var total = 0;
    var chars = Array.from(str);
    for (var i = 0; i < chars.length; i++) total += charAdvance(chars[i], px);
    return total;
  }

  // Rasterise `chars` (an array of characters) at `px` with the pen starting
  // at sub-pixel offset `xFrac`. Pen advances are the logical-size advances
  // scaled linearly, like ab_glyph's, so a line wrapped at the logical size
  // keeps the same width at every scale. Returns a trimmed coverage mask
  // positioned relative to the pen origin on the baseline.
  function rasterChars(chars, px, xFrac, logicalPx) {
    var k = px / logicalPx, adv = [], total = 0, i;
    for (i = 0; i < chars.length; i++) {
      var a = charAdvance(chars[i], logicalPx) * k;
      adv.push(a);
      total += a;
    }
    var ctx;
    var pad = Math.ceil(px * 0.45) + 2;
    var w = Math.ceil(total + xFrac) + pad * 2;
    var h = Math.ceil(px * 1.8) + 2;
    var base = Math.ceil(px * 1.3);
    ctx = scratchCtx(w, h);
    ctx.font = fontSpec(px);
    ctx.fillStyle = '#fff';
    ctx.textBaseline = 'alphabetic';
    ctx.textAlign = 'left';
    var x = pad + xFrac;
    for (i = 0; i < chars.length; i++) {
      ctx.fillText(chars[i], x, base);
      x += adv[i];
    }
    var data = ctx.getImageData(0, 0, w, h).data;
    var minX = w, minY = h, maxX = -1, maxY = -1, y, xx;
    for (y = 0; y < h; y++) {
      for (xx = 0; xx < w; xx++) {
        if (data[(y * w + xx) * 4 + 3] !== 0) {
          if (xx < minX) minX = xx;
          if (xx > maxX) maxX = xx;
          if (y < minY) minY = y;
          if (y > maxY) maxY = y;
        }
      }
    }
    if (maxX < 0) return { dx: 0, dy: 0, w: 0, h: 0, a: null, advance: total };
    var tw = maxX - minX + 1, th = maxY - minY + 1;
    var m = new Uint8Array(tw * th);
    for (y = 0; y < th; y++) {
      for (xx = 0; xx < tw; xx++) m[y * tw + xx] = data[((y + minY) * w + xx + minX) * 4 + 3];
    }
    return { dx: minX - pad, dy: minY - base, w: tw, h: th, a: m, advance: total };
  }

  // One mask per character, so the walking-letter highlight can colour a
  // single glyph.
  function labelGlyphs(label, px) {
    var key = 'L' + fontEpoch + '|' + px.toFixed(3) + '|' + label;
    var g = maskCache.get(key);
    if (g) return g;
    var chars = Array.from(label);
    var k = px / STATUS_FONT_PX, xs = [], x = 0, i;
    for (i = 0; i < chars.length; i++) {
      xs.push(x);
      x += charAdvance(chars[i], STATUS_FONT_PX) * k;
    }
    g = [];
    for (i = 0; i < chars.length; i++) {
      var fl = Math.floor(xs[i]);
      var m = rasterChars([chars[i]], px, xs[i] - fl, STATUS_FONT_PX);
      m.dx += fl;
      g.push(m);
    }
    cachePut(key, g);
    return g;
  }

  function lineMask(line, px) {
    var key = 'T' + fontEpoch + '|' + px.toFixed(3) + '|' + line;
    var m = maskCache.get(key);
    if (!m) {
      m = rasterChars(Array.from(line), px, 0, TEXT_FONT_PX);
      cachePut(key, m);
    }
    return m;
  }

  function drawMask(fb, m, xOrigin, baseline, c, alphaOverride, yMin, yMax) {
    if (!m.a) return;
    var X = roundAway(xOrigin) + m.dx;
    var Y = roundAway(baseline) + m.dy;
    var r = chR(c), g = chG(c), b = chB(c);
    var ca = alphaOverride >= 0 ? alphaOverride : chA(c);
    var d = fb.d, w = fb.w, h = fb.h, a = m.a, mw = m.w;
    var y0 = Math.max(Y, 0, yMin), y1 = Math.min(Y + m.h, h, yMax);
    for (var py = y0; py < y1; py++) {
      var mrow = (py - Y) * mw;
      for (var mx = 0; mx < mw; mx++) {
        var cov = a[mrow + mx];
        if (cov === 0) continue;
        var px = X + mx;
        if (px < 0 || px >= w) continue;
        blend(d, (py * w + px) * 4, r, g, b, ca * cov / 255);
      }
    }
  }

  // renderer.rs `wrap_text`: greedy word wrap, then an ellipsis on any
  // single word that is still too wide.
  function wrapText(text, px, maxWidth) {
    var words = text.split(/\s+/).filter(function (s) { return s.length > 0; });
    var lines = [];
    var current = '';
    var space = charAdvance(' ', px);
    for (var i = 0; i < words.length; i++) {
      var word = words[i];
      if (!current) { current = word; continue; }
      if (textAdvance(current, px) + space + textAdvance(word, px) <= maxWidth) current += ' ' + word;
      else { lines.push(current); current = word; }
    }
    if (current) lines.push(current);
    var ell = charAdvance('…', px);
    for (i = 0; i < lines.length; i++) {
      if (textAdvance(lines[i], px) > maxWidth) {
        var chars = Array.from(lines[i]);
        while (chars.length && textAdvance(chars.join(''), px) + ell > maxWidth) chars.pop();
        lines[i] = chars.join('') + '…';
      }
    }
    return lines;
  }

  // ---------------------------------------------------------------------------
  //  Real FFT: an N/2-point complex radix-2 FFT plus the standard split step.
  // ---------------------------------------------------------------------------

  function RealFFT(n) {
    var m = n >> 1;
    var bits = Math.round(Math.log2(m));
    this.m = m;
    this.re = new Float64Array(m);
    this.im = new Float64Array(m);
    this.rev = new Uint32Array(m);
    for (var i = 0; i < m; i++) {
      var r = 0, x = i;
      for (var b = 0; b < bits; b++) { r = (r << 1) | (x & 1); x >>= 1; }
      this.rev[i] = r;
    }
    this.cm = new Float64Array(m >> 1);
    this.sm = new Float64Array(m >> 1);
    for (i = 0; i < (m >> 1); i++) {
      this.cm[i] = Math.cos(2 * Math.PI * i / m);
      this.sm[i] = Math.sin(2 * Math.PI * i / m);
    }
    this.cn = new Float64Array(m);
    this.sn = new Float64Array(m);
    for (i = 0; i < m; i++) {
      this.cn[i] = Math.cos(2 * Math.PI * i / n);
      this.sn[i] = Math.sin(2 * Math.PI * i / n);
    }
  }

  // |X[k]| for k in 0..kMax of the real input x (length n), unnormalised
  // like realfft.
  RealFFT.prototype.magnitudes = function (x, out, kMax) {
    var m = this.m, re = this.re, im = this.im, rev = this.rev, cm = this.cm, sm = this.sm;
    var i, k;
    for (i = 0; i < m; i++) {
      var j = rev[i];
      re[j] = x[2 * i];
      im[j] = x[2 * i + 1];
    }
    for (var size = 2; size <= m; size <<= 1) {
      var half = size >> 1, step = m / size;
      for (var s = 0; s < m; s += size) {
        for (k = 0; k < half; k++) {
          var wr = cm[k * step], wi = -sm[k * step];
          var a = s + k, b = a + half;
          var tr = wr * re[b] - wi * im[b];
          var ti = wr * im[b] + wi * re[b];
          re[b] = re[a] - tr; im[b] = im[a] - ti;
          re[a] += tr; im[a] += ti;
        }
      }
    }
    var cn = this.cn, sn = this.sn;
    for (k = 0; k < kMax; k++) {
      var k2 = k === 0 ? 0 : m - k;
      var er = (re[k] + re[k2]) * 0.5, ei = (im[k] - im[k2]) * 0.5;
      var or = (im[k] + im[k2]) * 0.5, oi = -(re[k] - re[k2]) * 0.5;
      var c = cn[k], sv = sn[k];
      var xr = er + c * or + sv * oi;
      var xi = ei + c * oi - sv * or;
      out[k] = Math.sqrt(xr * xr + xi * xi);
    }
  };

  var FFT = null;
  var HANN = null;
  function fftSetup() {
    if (FFT) return;
    FFT = new RealFFT(FFT_SIZE);
    HANN = new Float32Array(FFT_SIZE);
    for (var i = 0; i < FFT_SIZE; i++) HANN[i] = 0.5 - 0.5 * Math.cos(2 * Math.PI * i / (FFT_SIZE - 1));
  }

  // ---------------------------------------------------------------------------
  //  Synthetic thinking frames (session.rs `spawn_thinking_animation_task`).
  //  `t` is milliseconds since the animation task started.
  // ---------------------------------------------------------------------------

  function synthFft(t, out) {
    var n = 100;
    var focus = (Math.sin(t * 0.0015) + 1) * 0.5 * n;
    var denom = 2 * 8 * 8;
    for (var i = 0; i < n; i++) {
      var dist = i - focus;
      var scanner = Math.exp(-(dist * dist) / denom);
      var breathing = (Math.sin(t * 0.003 + i * 0.2) + 1) * 0.5;
      out[i] = clamp(scanner + (1 - scanner) * breathing * 0.3, 0, 1);
    }
    return n;
  }

  function synthHeatmap(t, out) {
    var n = 300, mid = n / 2;
    var s1 = mid + Math.sin(t * 0.001) * n * 0.30 + Math.sin(t * 0.003) * n * 0.10;
    var s2 = mid + Math.cos(t * 0.0015) * n * 0.35;
    var sa = (n * 0.06) * (n * 0.06), sb = (n * 0.075) * (n * 0.075);
    for (var i = 0; i < n; i++) {
      var d1 = i - s1, d2 = i - s2;
      out[i] = Math.min(Math.exp(-(d1 * d1) / sa) + Math.exp(-(d2 * d2) / sb), 1);
    }
    return n;
  }

  function synthOsc(t, out) {
    var n = OSC_SAMPLES_CAP, panelW = 588;
    var f1 = 0.015 * panelW / (n - 1), f2 = 0.010 * panelW / (n - 1);
    var beat = Math.sin(t * 0.001), tBg = t * 0.002, tFg = t * 0.003;
    for (var i = 0; i < n; i++) {
      var bg1 = Math.sin(i * f1 + tBg) * 20 * 0.6;
      var bg2 = Math.sin(i * f2 - tBg * 1.5) * 15 * 0.6 * beat;
      var fg1 = Math.sin(i * f1 + tFg) * 20;
      var fg2 = Math.sin(i * f2 - tFg * 1.5) * 15 * beat;
      var y = fg1 + fg2 + 0.4 * (bg1 + bg2);
      var edge = Math.sin(i / (n - 1) * Math.PI);
      out[i] = clamp(y * edge / 44, -1, 1);
    }
    return n;
  }

  function synthBars(t, out) {
    var n = 60, center = n / 2;
    for (var i = 0; i < n; i++) {
      var dist = Math.abs(i - center + 0.5);
      var intensity = (Math.sin(dist * 0.5 - t * 0.003) + 1) * 0.5;
      var edge = Math.max(1 - dist / center, 0);
      out[i] = clamp(0.05 + intensity * edge, 0, 1);
    }
    return n;
  }

  var TURB = [
    [2.3, 6.4, 0.0, 0.16, 2.856, 0.0],
    [3.7, 4.1, 1.7, 0.13, 2.027, 1.3],
    [5.1, 9.8, 0.9, 0.10, 1.461, 2.5],
    [6.7, 2.7, 2.4, 0.09, 2.327, 0.4],
    [8.3, 7.9, 1.2, 0.07, 1.065, 3.0],
    [11.0, 5.3, 3.1, 0.05, 0.938, 1.8]
  ];
  var TURB_GATES = new Float64Array(6);
  function synthTurbulence(t, out) {
    var n = 100, ts = t / 1000, c, i;
    for (c = 0; c < 6; c++) TURB_GATES[c] = (1 + Math.tanh(3 * Math.sin(TURB[c][4] * ts + TURB[c][5]))) * 0.5;
    for (i = 0; i < n; i++) {
      var u = i / n, h = 0.45;
      for (c = 0; c < 6; c++) {
        var p = TURB[c];
        h += TURB_GATES[c] * p[3] * Math.sin(2 * Math.PI * p[0] * u + p[1] * ts + p[2]);
      }
      out[i] = clamp(h, 0, 1);
    }
    return n;
  }

  var S360 = [[2.3, 6.4, 0.0, 0.20], [3.7, 4.1, 1.7, 0.16], [5.1, 9.8, 0.9, 0.12], [8.3, 7.9, 1.2, 0.10]];
  function synthSystem360(t, out) {
    var n = 100, ts = t / 1000;
    for (var i = 0; i < n; i++) {
      var u = i / n, h = 0.35;
      for (var c = 0; c < 4; c++) {
        var p = S360[c];
        h += p[3] * Math.sin(2 * Math.PI * p[0] * u + p[1] * ts + p[2]);
      }
      out[i] = clamp(h, 0, 1);
    }
    return n;
  }

  // ---------------------------------------------------------------------------
  //  Style renderers (renderer.rs)
  // ---------------------------------------------------------------------------

  // Bars from `n` values of `arr`, oldest first, starting at `start` in a
  // ring of length `cap` (a plain profile passes start 0, cap arr.length).
  function drawBars(fb, arr, start, cap, n, x0, x1, yTop, yBot, accent, S) {
    if (n === 0) return;
    var areaW = Math.max(x1 - x0, 0);
    var slotW = areaW / n;
    var barW = Math.max(slotW - S, 1);
    var areaH = Math.max(yBot - yTop, 0);
    for (var i = 0; i < n; i++) {
      var v = clamp(arr[(start + i) % cap], 0, 1);
      var barH = Math.max(v * areaH, S);
      var bx0 = x0 + i * slotW;
      var alpha = 0x33 + Math.trunc(0xCC * v);
      fillRoundRect(fb, bx0, yBot - barH, bx0 + barW, yBot, 2 * S, withAlpha(accent, alpha));
    }
    hRule(fb, x0, x1, yBot, 0x33);
  }

  function drawOscilloscope(fb, ring, head, count, x0, x1, yTop, yBot, accent, S, headroom) {
    var cols = Math.max(Math.trunc(Math.max(x1 - x0, 1)), 1);
    var yMid = (yTop + yBot) * 0.5;
    var halfH = (yBot - yTop) * 0.5 * headroom;
    hRule(fb, x0, x1, yMid, 0x22);
    if (count === 0) return;
    var cap = ring.length, start = (head - count + cap) % cap;
    var r = chR(accent), g = chG(accent), b = chB(accent);
    var off = Math.max(S, 1);
    var px0 = 0, py0 = 0;
    for (var px = 0; px < cols; px++) {
      var frac = cols <= 1 ? 0 : px / (cols - 1);
      var xf = x0 + frac * (x1 - x0);
      var idx = Math.min(Math.trunc(frac * Math.max(count - 1, 0)), count - 1);
      var amp = clamp(ring[(start + idx) % cap], -1, 1);
      var yf = clamp(yMid - amp * halfH, yTop, yBot);
      if (px > 0) {
        drawLine(fb, px0, py0, xf, yf, r, g, b, 255);
        drawLine(fb, px0, py0 + off, xf, yf + off, r, g, b, 0x80);
      }
      px0 = xf; py0 = yf;
    }
  }

  // Continuous spectrum silhouette (recording).
  function drawFft(fb, bins, n, x0, x1, yTop, yBot, accent, S) {
    if (n === 0) return;
    var areaW = Math.max(x1 - x0, 0), areaH = Math.max(yBot - yTop, 0);
    var last = n - 1;
    var xl = Math.floor(x0), xr = Math.ceil(x1), yiBot = roundAway(yBot);
    var minH = S, fadeW = 14 * S;
    var r = chR(accent), g = chG(accent), b = chB(accent);
    var d = fb.d, w = fb.w, h = fb.h;
    for (var xi = xl; xi < xr; xi++) {
      if (xi < 0 || xi >= w) continue;
      var cc = xi + 0.5;
      var pos = clamp((cc - x0) / areaW * n - 0.5, 0, last);
      var lo = Math.floor(pos), hi = Math.min(lo + 1, n - 1), t = pos - lo;
      var v = clamp(bins[lo] + (bins[hi] - bins[lo]) * t, 0, 1);
      var barH = Math.max(v * areaH, minH);
      var y0f = yBot - barH, yi0 = Math.floor(y0f);
      if (yiBot <= yi0) continue;
      var e = clamp(Math.min((cc - x0) / fadeW, (x1 - cc) / fadeW), 0, 1);
      var edge = e * e * (3 - 2 * e);
      var alpha = 0x33 + Math.trunc(0xCC * v);
      var topF = 1 - (y0f - Math.floor(y0f));
      for (var yi = yi0; yi < yiBot; yi++) {
        if (yi < 0 || yi >= h) continue;
        var cov = Math.trunc(alpha * (yi === yi0 ? topF : 1) * edge);
        blend(d, (yi * w + xi) * 4, r, g, b, alpha * cov / 255);
      }
    }
    hRule(fb, x0, x1, yBot, 0x33);
  }

  // Separated spectrum bars (thinking).
  function drawFftGapped(fb, bins, n, x0, x1, yTop, yBot, accent, S) {
    if (n === 0) return;
    var areaW = Math.max(x1 - x0, 0), areaH = Math.max(yBot - yTop, 0);
    var gap = Math.max(roundAway(2 * S), 1);
    var r = chR(accent), g = chG(accent), b = chB(accent);
    var d = fb.d, w = fb.w, h = fb.h;
    for (var i = 0; i < n; i++) {
      var v = clamp(bins[i], 0, 1);
      var barH = Math.max(v * areaH, S);
      var sx0 = roundAway(x0 + (i / n) * areaW);
      var sx1 = roundAway(x0 + ((i + 1) / n) * areaW);
      var xi1 = Math.max(sx1 - gap, sx0 + 1);
      var yi0 = roundAway(yBot - barH), yi1 = roundAway(yBot);
      if (xi1 <= sx0 || yi1 <= yi0) continue;
      var alpha = 0x33 + Math.trunc(0xCC * v);
      var a = alpha * alpha / 255;
      for (var yi = Math.max(yi0, 0); yi < Math.min(yi1, h); yi++) {
        for (var xi = Math.max(sx0, 0); xi < Math.min(xi1, w); xi++) blend(d, (yi * w + xi) * 4, r, g, b, a);
      }
    }
    hRule(fb, x0, x1, yBot, 0x33);
  }

  // renderer.rs `heatmap_color` as straight RGBA into out[o..o+4].
  function heatmapColor(v, accent, out, o) {
    v = clamp(v, 0, 1);
    var ar = chR(accent), ag = chG(accent), ab = chB(accent);
    if (v < 0.5) {
      out[o] = ar; out[o + 1] = ag; out[o + 2] = ab; out[o + 3] = Math.trunc(v * 2 * 255);
    } else {
      var t = (v - 0.5) * 2;
      out[o] = Math.round(ar + (255 - ar) * t);
      out[o + 1] = Math.round(ag + (255 - ag) * t);
      out[o + 2] = Math.round(ab + (255 - ab) * t);
      out[o + 3] = 255;
    }
  }

  // ---------------------------------------------------------------------------
  //  3D helpers (r3d.rs) and the terrain constants
  // ---------------------------------------------------------------------------

  function v3sub(a, b) { return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]; }
  function v3dot(a, b) { return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]; }
  function v3cross(a, b) { return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]; }
  function v3norm(a) {
    var l = Math.sqrt(v3dot(a, a));
    return l < 1e-6 ? [0, 0, 0] : [a[0] / l, a[1] / l, a[2] / l];
  }
  function lookAt(eye, target, up) {
    var f = v3norm(v3sub(target, eye));
    var s = v3norm(v3cross(f, up));
    var u = v3cross(s, f);
    var m = new Float64Array(16);
    m[0] = s[0]; m[4] = s[1]; m[8] = s[2];
    m[1] = u[0]; m[5] = u[1]; m[9] = u[2];
    m[2] = -f[0]; m[6] = -f[1]; m[10] = -f[2];
    m[12] = -v3dot(s, eye); m[13] = -v3dot(u, eye); m[14] = v3dot(f, eye); m[15] = 1;
    return m;
  }
  function perspective(fovy, aspect, near, far) {
    var f = 1 / Math.tan(fovy * 0.5), nf = 1 / (near - far);
    var m = new Float64Array(16);
    m[0] = f / aspect; m[5] = f; m[10] = (far + near) * nf; m[11] = -1; m[14] = 2 * far * near * nf;
    return m;
  }
  function mat4mul(a, b) {
    var out = new Float64Array(16);
    for (var c = 0; c < 4; c++) {
      for (var r = 0; r < 4; r++) {
        var sum = 0;
        for (var k = 0; k < 4; k++) sum += a[k * 4 + r] * b[c * 4 + k];
        out[c * 4 + r] = sum;
      }
    }
    return out;
  }

  var TERRAIN_FREQ_BINS = 64;
  var TERRAIN_TIME_SLICES = 128;
  var TERRAIN_HEIGHT = 1.10;
  var TERRAIN_NOISE_FLOOR = 0.20;
  var TERRAIN_LOG_K = 18.0;
  var TERRAIN_EMA = 0.22;
  var TERRAIN_X_HALF = 11.0;
  var TERRAIN_INPUT_GAIN = 0.30;
  var TERRAIN_Y_BASE = -1.60;
  var TERRAIN_Z_BACK = -6.5;
  var TERRAIN_Z_FRONT = 0.55;
  var TERRAIN_RECENT_FRAMES = 50;
  var TERRAIN_DIM_FLOOR = 0.8;
  var TERRAIN_LIFT_THRESHOLD = 0.03;
  var TERRAIN_N = TERRAIN_FREQ_BINS * TERRAIN_TIME_SLICES;
  var TERRAIN_VX = new Float64Array(TERRAIN_FREQ_BINS);
  var TERRAIN_VZ = new Float64Array(TERRAIN_TIME_SLICES);
  (function () {
    for (var f = 0; f < TERRAIN_FREQ_BINS; f++) TERRAIN_VX[f] = (f / (TERRAIN_FREQ_BINS - 1) - 0.5) * TERRAIN_X_HALF * 2;
    for (var t = 0; t < TERRAIN_TIME_SLICES; t++) {
      TERRAIN_VZ[t] = TERRAIN_Z_BACK + (t / (TERRAIN_TIME_SLICES - 1)) * (TERRAIN_Z_FRONT - TERRAIN_Z_BACK);
    }
  })();
  var TERRAIN_ROW_ALPHA = new Uint8Array(TERRAIN_TIME_SLICES);
  for (var ti = 0; ti < TERRAIN_TIME_SLICES; ti++) {
    TERRAIN_ROW_ALPHA[ti] = Math.trunc(clamp(48 + ti / (TERRAIN_TIME_SLICES - 1) * 207, 48, 255));
  }

  // ---------------------------------------------------------------------------
  //  Glass Cortex (cortex.rs)
  // ---------------------------------------------------------------------------

  var C_COLS = 46;
  var C_ROWS = 6;
  var FIELD_TAU = 0.30;
  var MAX_TICK_DT = 0.1;
  var REST_AMP = 0.17;
  var BEAT = 0.34;
  var SIM_GRACE = 0.7;
  var PLAY_MAX_TPS = 12.0;
  var PLAY_MIN_TAIL = 0.5;
  var DECODE_DUR = 0.46;
  var PREFILL_DUR = 0.62;
  var DRAW_FLOOR = 0.02;
  var SPEC_NOISE_FLOOR = 0.16;
  var SPEC_EMA = 0.5;
  var RAMP_COOL = [
    [0.00, 12, 12, 40], [0.30, 34, 42, 150], [0.58, 40, 130, 214], [0.80, 60, 224, 214], [1.00, 228, 252, 255]
  ];
  var RAMP_WARM = [
    [0.00, 26, 12, 34], [0.28, 120, 40, 96], [0.55, 217, 52, 47], [0.80, 255, 139, 94], [1.00, 255, 247, 236]
  ];
  var HEAD_TIERS = [[0, 1.0], [-1, 0.66], [-2, 0.42]];
  var CCOL = new Float64Array(3);

  function rampInto(stops, t) {
    t = clamp(t, 0, 1);
    for (var i = 1; i < stops.length; i++) {
      if (t <= stops[i][0]) {
        var a = stops[i - 1], b = stops[i];
        var f = (t - a[0]) / Math.max(b[0] - a[0], 1e-6);
        CCOL[0] = a[1] + (b[1] - a[1]) * f;
        CCOL[1] = a[2] + (b[2] - a[2]) * f;
        CCOL[2] = a[3] + (b[3] - a[3]) * f;
        return;
      }
    }
    var l = stops[stops.length - 1];
    CCOL[0] = l[1]; CCOL[1] = l[2]; CCOL[2] = l[3];
  }

  function cellColor(v, warm, entropy) {
    rampInto(warm ? RAMP_WARM : RAMP_COOL, v);
    if (entropy > 0.55) {
      var g = (CCOL[0] + CCOL[1] + CCOL[2]) / 3, k = (entropy - 0.55) * 0.55;
      CCOL[0] += (g - CCOL[0]) * k;
      CCOL[1] += (g - CCOL[1]) * k;
      CCOL[2] += (g - CCOL[2]) * k;
    }
  }

  function cellAlpha(v) {
    v = clamp(v, 0, 1);
    return clamp(v * (1.7 - 0.7 * v), 0, 1);
  }

  function h1(n) {
    var s = Math.sin(n * 127.1) * 43758.547;
    return s - Math.floor(s);
  }

  function colToLayer(c, n) {
    if (n <= 1) return 0;
    return roundAway((c / (C_COLS - 1)) * (n - 1));
  }

  function Cortex() { this.clear(); }

  Cortex.prototype.clear = function () {
    this.phase = 'idle';
    this.clock = 0;
    this.field = new Float32Array(C_ROWS * C_COLS);
    this.mood = new Float32Array(C_COLS);
    this.ent = new Float32Array(C_COLS);
    this.pulses = [];
    this.held = [];
    this.heldExp = [];
    this.nLayer = 24;
    this.kind = 'dense';
    this.nExpTotal = null;
    this.nExpActive = null;
    this.logMin = Infinity;
    this.logMax = -Infinity;
    this.sawFirst = false;
    this.replyActive = false;
    this.queue = [];
    this.nextFireAt = 0;
    this.trace = [];
    this.fired = 0;
    this.replayFired = 0;
    this.lastProb = 0.7;
    this.lastEntropy = 0.3;
    this.audioSecs = 0;
    this.playbackDone = false;
    this.totalTokens = 0;
    this.speakStart = 0;
    this.playPos = 0;
    this.spec = new Float32Array(C_COLS);
    this.busySince = null;
    this.simTok = 0;
  };

  Cortex.prototype.clearReply = function () {
    this.held = [];
    this.heldExp = [];
    this.logMin = Infinity;
    this.logMax = -Infinity;
    this.sawFirst = false;
    this.queue = [];
    this.nextFireAt = this.clock;
    this.trace = [];
    this.replayFired = 0;
    this.audioSecs = 0;
    this.playbackDone = false;
    this.totalTokens = 0;
    this.playPos = 0;
    this.simTok = 0;
  };

  Cortex.prototype.onState = function (phase) {
    if (phase === 'speaking' && this.phase !== 'speaking') {
      this.speakStart = this.clock;
      this.beginPlaybackReplay();
    }
    var wasBusy = this.phase === 'thinking' || this.phase === 'speaking';
    var nowBusy = phase === 'thinking' || phase === 'speaking';
    if (nowBusy && !wasBusy) { this.busySince = this.clock; this.simTok = 0; }
    else if (!nowBusy) this.busySince = null;
    this.phase = phase;
  };

  Cortex.prototype.beginPlaybackReplay = function () {
    this.queue = [];
    this.replayFired = 0;
    this.playPos = 0;
    this.nextFireAt = this.clock;
  };

  Cortex.prototype.apply = function (cmd) {
    switch (cmd.type) {
      case 'replyBegin':
        this.clearReply();
        this.replyActive = true;
        if (cmd.nLayer > 0) this.nLayer = cmd.nLayer;
        this.kind = cmd.kind;
        this.nExpTotal = cmd.nExpertsTotal == null ? null : cmd.nExpertsTotal;
        this.nExpActive = cmd.nExpertsActive == null ? null : cmd.nExpertsActive;
        break;
      case 'prefill':
        this.replyActive = true;
        this.firePrefill(cmd.nTokens);
        break;
      case 'frame': {
        this.replyActive = true;
        if (this.held.length < cmd.norms.length) this.nLayer = Math.max(this.nLayer, cmd.norms.length);
        var q = {
          token: cmd.token,
          norms: cmd.norms,
          experts: cmd.experts || [],
          prob: clamp(cmd.prob == null ? 0.7 : cmd.prob, 0, 1),
          entropyBits: Math.max(cmd.entropy == null ? 2 : cmd.entropy, 0)
        };
        this.queue.push(q);
        if (this.trace.length < 512) this.trace.push(q);
        break;
      }
      case 'replyEnd':
        this.totalTokens = cmd.totalTokens;
        break;
      case 'audioTotal':
        if (isFinite(cmd.secs)) this.audioSecs = Math.max(this.audioSecs, Math.max(cmd.secs, 0));
        break;
      case 'playbackDone':
        this.playbackDone = true;
        break;
    }
  };

  Cortex.prototype.tickDt = function (dt) {
    dt = clamp(dt, 0, MAX_TICK_DT);
    this.clock += dt;
    var decay = Math.exp(-dt / FIELD_TAU), f = this.field, i;
    for (i = 0; i < f.length; i++) f[i] *= decay;
    var busy = this.phase === 'thinking' || this.phase === 'speaking';
    if (busy && this.clock >= this.nextFireAt) {
      if (this.replyActive) this.beat();
      else if (this.simulating()) this.beatSim();
    }
    i = 0;
    while (i < this.pulses.length) {
      var p = this.pulses[i];
      var prog = (this.clock - p.born) / Math.max(p.dur, 1e-3);
      var head = prog * (C_COLS - 1 + 3) - 1.5;
      var from = Math.max(Math.floor(p.lastHead) + 1, 0);
      var to = Math.min(Math.floor(head), C_COLS - 1);
      if (to >= 0) for (var c = from; c <= to; c++) this.depositColumn(p, c);
      p.lastHead = head;
      if (prog < 1.25) i++;
      else { this.pulses[i] = this.pulses[this.pulses.length - 1]; this.pulses.pop(); }
    }
    if (this.phase === 'idle') {
      if (!this.pulses.length) this.idleBreath();
    } else if (this.phase === 'listening') {
      this.listeningField();
    } else if (this.replyActive && this.held.length) {
      this.restingFloor();
    } else if (!this.pulses.length) {
      this.idleBreath();
    }
  };

  Cortex.prototype.firePrefill = function (nTokens) {
    var amp = clamp(Math.log(1 + Math.max(nTokens, 1)) / Math.log(400), 0, 1);
    var profile = new Float32Array(C_COLS);
    for (var c = 0; c < C_COLS; c++) profile[c] = 0.72 + 0.28 * h1(c * 3.7);
    this.pulses.push({ kind: 'prefill', born: this.clock, dur: PREFILL_DUR, lastHead: -1, profile: profile,
      moe: null, entropy: 0.25, amp: 0.7 + 0.3 * amp });
  };

  Cortex.prototype.simulating = function () {
    return !this.replyActive && (this.phase === 'thinking' || this.phase === 'speaking') &&
      this.busySince !== null && this.clock - this.busySince > SIM_GRACE;
  };

  Cortex.prototype.beatSim = function () {
    this.nextFireAt = this.clock + BEAT;
    this.simTok += 1;
    var t = this.simTok;
    var profile = new Float32Array(C_COLS), cols = [];
    for (var c = 0; c < C_COLS; c++) {
      var ph = c * 0.37 + t * 0.55, lanes = [];
      if (h1(ph * 5 + 1) >= 0.17) {
        var primary = Math.trunc(h1(ph) * C_ROWS) % C_ROWS;
        lanes.push([primary, 0.62 + 0.38 * h1(ph * 1.7)]);
        if (h1(ph * 2.3 + 4) > 0.6) {
          var off = 1 + Math.trunc(h1(ph * 3.1) * (C_ROWS - 2));
          lanes.push([(primary + off) % C_ROWS, 0.4 + 0.3 * h1(ph * 0.9)]);
        }
      }
      profile[c] = lanes.length ? 1 : 0;
      cols.push(lanes);
    }
    this.pulses.push({ kind: 'decode', born: this.clock, dur: DECODE_DUR, lastHead: -1, profile: profile,
      moe: cols, entropy: 0.2, amp: 0.85 });
  };

  Cortex.prototype.beat = function () {
    if (this.phase === 'speaking') this.beatSpeaking();
    else this.beatThinking();
  };

  Cortex.prototype.beatThinking = function () {
    if (this.queue.length) {
      this.fireDecode(this.queue.shift());
      this.nextFireAt = this.clock + BEAT;
      return;
    }
    if (!this.held.length) {
      this.fireWaitScan();
      this.nextFireAt = this.clock + 2 * BEAT;
    } else {
      this.launchDecodePulse(this.lastProb, this.lastEntropy, 0.88, this.clock * 3);
      this.nextFireAt = this.clock + BEAT;
    }
  };

  Cortex.prototype.beatSpeaking = function () {
    this.nextFireAt = this.clock + BEAT;
    if (!this.trace.length) {
      if (!this.held.length) this.fireWaitScan();
      else this.launchDecodePulse(this.lastProb, this.lastEntropy, 0.9, this.speakStart + this.clock * 0.5);
      return;
    }
    var lastTok = this.trace[this.trace.length - 1].token;
    var total = Math.max(this.totalTokens, lastTok + 1, 1);
    if (this.playbackDone) {
      if (this.replayFired < this.trace.length) {
        var f = this.trace[this.replayFired];
        this.playPos = f.token;
        this.mergeAnchor(f);
        this.replayFired++;
      } else {
        this.playPos = total;
      }
    } else {
      var elapsed = Math.max(this.clock - this.speakStart, 0);
      var remainingTokens = Math.max(total - this.playPos, 0);
      var remainingAudio = Math.max(this.audioSecs - elapsed, PLAY_MIN_TAIL);
      var vel = Math.min(remainingTokens / remainingAudio, PLAY_MAX_TPS);
      this.playPos = Math.min(this.playPos + vel * BEAT, total);
      while (this.replayFired < this.trace.length && this.trace[this.replayFired].token <= this.playPos) {
        this.mergeAnchor(this.trace[this.replayFired]);
        this.replayFired++;
      }
    }
    if (!this.held.length) { this.fireWaitScan(); return; }
    var norms = this.morphNormsAt(this.playPos);
    this.launchDecodePulseWithNorms(norms, this.lastProb, this.lastEntropy, 1.0, this.speakStart + this.clock);
  };

  Cortex.prototype.fireDecode = function (f) {
    this.mergeAnchor(f);
    this.launchDecodePulse(this.lastProb, this.lastEntropy, 1.0, f.token);
  };

  Cortex.prototype.mergeAnchor = function (f) {
    var n = Math.max(this.nLayer, f.norms.length, 1);
    this.nLayer = n;
    while (this.held.length < n) { this.held.push(0); this.heldExp.push(null); }
    if (this.held.length > n) { this.held.length = n; this.heldExp.length = n; }
    for (var l = 0; l < f.norms.length; l++) {
      var v = f.norms[l];
      if (v > 0) {
        this.held[l] = v;
        if (this.sawFirst) {
          var lv = Math.log(1 + v);
          this.logMin = Math.min(this.logMin, lv);
          this.logMax = Math.max(this.logMax, lv);
        }
      }
    }
    for (var e = 0; e < f.experts.length; e++) {
      var ex = f.experts[e];
      if (ex.layer < this.heldExp.length) this.heldExp[ex.layer] = { ids: ex.ids, ws: ex.weights || [] };
    }
    this.sawFirst = true;
    this.fired++;
    this.lastProb = f.prob;
    this.lastEntropy = clamp(f.entropyBits / 6, 0, 1);
  };

  Cortex.prototype.morphNormsAt = function (pos) {
    var n = Math.max(this.nLayer, 1), v = new Array(n);
    for (var l = 0; l < n; l++) {
      var pt = 0, pv = 0, hasPrev = false, nt = 0, nv = 0, hasNext = false;
      for (var i = 0; i < this.trace.length; i++) {
        var f = this.trace[i];
        var val = l < f.norms.length ? f.norms[l] : 0;
        if (val <= 0) continue;
        if (f.token <= pos) { pt = f.token; pv = val; hasPrev = true; }
        else { nt = f.token; nv = val; hasNext = true; break; }
      }
      if (hasPrev && hasNext) v[l] = pv + (nv - pv) * clamp((pos - pt) / Math.max(nt - pt, 1e-3), 0, 1);
      else if (hasPrev) v[l] = pv;
      else if (hasNext) v[l] = nv;
      else v[l] = 0;
    }
    spatialFill(v);
    return v;
  };

  Cortex.prototype.filledHeld = function () {
    var n = Math.max(this.nLayer, 1), v = new Array(n);
    for (var i = 0; i < n; i++) v[i] = i < this.held.length ? this.held[i] : 0;
    spatialFill(v);
    return v;
  };

  function spatialFill(v) {
    var obs = [], i;
    for (i = 0; i < v.length; i++) if (v[i] > 0) obs.push(i);
    if (!obs.length) return;
    var first = obs[0], last = obs[obs.length - 1], fv = v[first], lv = v[last];
    for (i = 0; i < first; i++) v[i] = fv;
    for (i = last + 1; i < v.length; i++) v[i] = lv;
    for (var k = 0; k + 1 < obs.length; k++) {
      var a = obs[k], b = obs[k + 1];
      if (b > a + 1) {
        for (i = a + 1; i < b; i++) v[i] = v[a] + (v[b] - v[a]) * ((i - a) / (b - a));
      }
    }
  }

  Cortex.prototype.launchDecodePulse = function (prob, entropy, gain, seed) {
    this.launchDecodePulseWithNorms(this.filledHeld(), prob, entropy, gain, seed);
  };

  Cortex.prototype.launchDecodePulseWithNorms = function (norms, prob, entropy, gain, seed) {
    var n = Math.max(this.nLayer, 1);
    var profile = new Float32Array(C_COLS), moe = null, c, l;
    if (this.kind === 'moe') {
      moe = [];
      for (c = 0; c < C_COLS; c++) {
        l = colToLayer(c, n);
        var ex = this.heldExp[l];
        var lanes = ex ? this.lanesFor(ex) : [];
        profile[c] = lanes.length ? 1 : 0;
        moe.push(lanes);
      }
    } else {
      for (c = 0; c < C_COLS; c++) {
        l = colToLayer(c, n);
        var mag = this.magnitude(l < norms.length ? norms[l] : 0, l, n);
        var flow = seed * 1.6;
        var churn = 0.80 + 0.14 * h1(c * 0.7 - flow) + 0.06 * h1(c * 1.9 + flow * 0.5);
        profile[c] = mag * churn;
      }
    }
    this.pulses.push({ kind: 'decode', born: this.clock, dur: DECODE_DUR, lastHead: -1, profile: profile,
      moe: moe, entropy: entropy, amp: (0.5 + 0.5 * prob) * gain });
  };

  Cortex.prototype.fireWaitScan = function () {
    var profile = new Float32Array(C_COLS);
    for (var c = 0; c < C_COLS; c++) profile[c] = 0.5 + 0.3 * h1(c * 2.9 + this.clock);
    this.pulses.push({ kind: 'prefill', born: this.clock, dur: PREFILL_DUR * 1.4, lastHead: -1, profile: profile,
      moe: null, entropy: 0.25, amp: 0.42 });
  };

  Cortex.prototype.lanesFor = function (ex) {
    var ids = ex.ids, ws = ex.ws;
    if (!ids.length) return [];
    var budget = 3;
    if (this.nExpTotal > 0 && this.nExpActive !== null) {
      var ratio = this.nExpActive / this.nExpTotal;
      budget = ratio < 0.08 ? 1 : (ratio < 0.20 ? 2 : 3);
    }
    var k = Math.min(budget, ids.length);
    var topW = Math.max(ws.length ? ws[0] : 1, 1e-6);
    var lanes = [], used = [false, false, false, false, false, false];
    for (var i = 0; i < k; i++) {
      var real = i < ws.length ? ws[i] : null;
      if (i > 0 && real !== null && real < 0.6 * topW) break;
      var w = real !== null ? real : Math.exp(-0.6 * i);
      var lane = ((ids[i] % C_ROWS) + C_ROWS) % C_ROWS;
      if (used[lane]) {
        for (var dd = 0; dd < C_ROWS; dd++) {
          if (!used[(lane + dd) % C_ROWS]) { lane = (lane + dd) % C_ROWS; break; }
        }
      }
      used[lane] = true;
      lanes.push([lane, 0.45 + 0.55 * clamp(w, 0, 1)]);
    }
    return lanes;
  };

  Cortex.prototype.magnitude = function (v, l, n) {
    if (v <= 0) return 0;
    var lv = Math.log(1 + v);
    var t = (isFinite(this.logMin) && this.logMax > this.logMin)
      ? clamp((lv - this.logMin) / (this.logMax - this.logMin), 0, 1) : 0.5;
    var depth = n > 1 ? l / (n - 1) : 0.5;
    return Math.pow(clamp(0.15 + 0.85 * (0.72 * t + 0.28 * depth), 0, 1), 0.9);
  };

  Cortex.prototype.depositColumn = function (p, c) {
    var f = this.field, r, idx, v;
    this.mood[c] = p.kind === 'prefill' ? 0.45 : 1.0;
    this.ent[c] = p.entropy;
    var m = p.profile[c];
    if (p.kind === 'prefill') {
      m *= p.amp;
      for (r = 0; r < C_ROWS; r++) {
        var rr = 1 - Math.abs(r - 2.5) / 2.5;
        v = m * (0.55 + 0.45 * rr);
        idx = r * C_COLS + c;
        if (v > f[idx]) f[idx] = v;
      }
    } else if (p.moe) {
      var lanes = p.moe[c];
      if (!lanes.length) return;
      var lit = [0, 0, 0, 0, 0, 0];
      for (var i = 0; i < lanes.length; i++) {
        var lv = lanes[i][1] * p.amp;
        if (lv > lit[lanes[i][0]]) lit[lanes[i][0]] = lv;
      }
      for (r = 0; r < C_ROWS; r++) {
        v = lit[r] > 0 ? lit[r] : 0.035 * p.amp;
        idx = r * C_COLS + c;
        if (v > f[idx]) f[idx] = v;
      }
    } else {
      if (m <= 0) return;
      for (r = 0; r < C_ROWS; r++) {
        var dist = Math.abs(r - 2.5) / 2.5;
        if (m < dist * 0.72) continue;
        v = clamp(m * (1 - dist * 0.45), 0, 1) * p.amp;
        idx = r * C_COLS + c;
        if (v > f[idx]) f[idx] = v;
      }
    }
  };

  Cortex.prototype.restingFloor = function () {
    var n = Math.max(this.nLayer, 1);
    var breath = 0.8 + 0.2 * Math.sin(this.clock * 2);
    var filled = this.filledHeld(), f = this.field, c, r, v, idx;
    for (c = 0; c < C_COLS; c++) {
      var l = colToLayer(c, n);
      if (this.kind === 'moe') {
        var ex = this.heldExp[l];
        if (!ex) continue;
        var lanes = this.lanesFor(ex);
        if (!lanes.length) continue;
        var lit = [false, false, false, false, false, false];
        for (var i = 0; i < lanes.length; i++) lit[lanes[i][0]] = true;
        for (r = 0; r < C_ROWS; r++) {
          v = (lit[r] ? REST_AMP : 0.03) * breath;
          idx = r * C_COLS + c;
          if (v > f[idx]) f[idx] = v;
        }
      } else {
        var m = this.magnitude(l < filled.length ? filled[l] : 0, l, n);
        if (m <= 0) continue;
        for (r = 0; r < C_ROWS; r++) {
          var dist = Math.abs(r - 2.5) / 2.5;
          if (m < dist * 0.72) continue;
          v = clamp(m * (1 - dist * 0.45), 0, 1) * REST_AMP * breath;
          idx = r * C_COLS + c;
          if (v > f[idx]) f[idx] = v;
        }
      }
    }
  };

  Cortex.prototype.idleBreath = function () {
    var b = 0.05 + 0.045 * Math.sin(this.clock * 1.4), f = this.field;
    for (var c = 0; c < C_COLS; c++) {
      var e = b * (0.5 + 0.5 * Math.sin(this.clock * 0.9 + c * 0.5));
      for (var r = 0; r < C_ROWS; r++) {
        var rr = 1 - Math.abs(r - 2.5) / 2.5;
        var v = e * (0.4 + 0.6 * rr) * (0.6 + 0.4 * h1(c * 2.1 + r * 5.3));
        var idx = r * C_COLS + c;
        if (v > f[idx]) f[idx] = v;
      }
      this.mood[c] *= 0.96;
    }
  };

  Cortex.prototype.ingestSpectrum = function (bins, n) {
    if (n < 2) return;
    for (var c = 0; c < C_COLS; c++) {
      var pos = c / (C_COLS - 1) * (n - 1);
      var i0 = Math.floor(pos), i1 = Math.min(i0 + 1, n - 1), fr = pos - i0;
      var raw = bins[i0] * (1 - fr) + bins[i1] * fr;
      var target = Math.max((clamp(raw, 0, 1) - SPEC_NOISE_FLOOR) / (1 - SPEC_NOISE_FLOOR), 0);
      this.spec[c] += (target - this.spec[c]) * SPEC_EMA;
    }
  };

  Cortex.prototype.listeningField = function () {
    this.idleBreath();
    var f = this.field;
    for (var c = 0; c < C_COLS; c++) {
      var m = clamp(this.spec[c], 0, 1) * 1.25;
      if (m <= 0) continue;
      for (var r = 0; r < C_ROWS; r++) {
        var dist = Math.abs(r - 2.5) / 2.5;
        if (m < dist * 0.72) continue;
        var v = clamp(m * (1 - dist * 0.45), 0, 1);
        var idx = r * C_COLS + c;
        if (v > f[idx]) f[idx] = v;
      }
      this.mood[c] = 0;
      this.ent[c] = 0;
    }
  };

  function drawCortex(fb, cx, x0, x1, yTop, yBot, S) {
    var pw = Math.max(x1 - x0, 1), ph = Math.max(yBot - yTop, 1);
    if (pw < 8 || ph < 8) return;
    var gap = Math.max(roundAway(S), 1);
    var byW = Math.trunc((Math.trunc(pw) - (C_COLS + 1) * gap) / C_COLS);
    var byH = Math.trunc((Math.trunc(ph) - (C_ROWS + 1) * gap) / C_ROWS);
    var cell = Math.max(Math.min(byW, byH), 2);
    var tw = C_COLS * cell + (C_COLS + 1) * gap, th = C_ROWS * cell + (C_ROWS + 1) * gap;
    var ox = roundAway(x0 + (pw - tw) * 0.5) + gap;
    var oy = roundAway(yTop + (ph - th) * 0.5) + gap;
    var step = cell + gap, c, r, v;
    for (c = 0; c < C_COLS; c++) {
      var warm = cx.mood[c] > 0.5, e = cx.ent[c];
      for (r = 0; r < C_ROWS; r++) {
        v = cx.field[r * C_COLS + c];
        if (v < DRAW_FLOOR) continue;
        cellColor(v, warm, e);
        blendRect(fb, ox + c * step, oy + r * step, cell, cell, Math.trunc(clamp(CCOL[0], 0, 255)),
          Math.trunc(clamp(CCOL[1], 0, 255)), Math.trunc(clamp(CCOL[2], 0, 255)), cellAlpha(v));
      }
    }
    for (var i = 0; i < cx.pulses.length; i++) {
      var p = cx.pulses[i], hc = roundAway(p.lastHead), pwarm = p.kind === 'decode';
      for (var tI = 0; tI < HEAD_TIERS.length; tI++) {
        c = hc + HEAD_TIERS[tI][0];
        if (c < 0 || c >= C_COLS) continue;
        for (r = 0; r < C_ROWS; r++) {
          var rr = 1 - Math.abs(r - 2.5) / 2.5;
          v = HEAD_TIERS[tI][1] * (0.55 + 0.45 * rr) * p.amp;
          if (v < 0.04) continue;
          cellColor(v, pwarm, p.entropy);
          blendRect(fb, ox + c * step, oy + r * step, cell, cell, Math.trunc(clamp(CCOL[0], 0, 255)),
            Math.trunc(clamp(CCOL[1], 0, 255)), Math.trunc(clamp(CCOL[2], 0, 255)), cellAlpha(v));
        }
      }
    }
  }

  // Plausible stand-in for the keyframes a local model's brain tap emits:
  // a dense (or MoE) reply with layer norms that grow with depth, sampled on
  // every fourth layer with a rotating offset, plus token confidence.
  function makeReply(rng, nLayer, kind) {
    var nFrames = 10 + Math.floor(rng() * 6), tok = 0, frames = [];
    for (var f = 0; f < nFrames; f++) {
      tok += f === 0 ? Math.floor(rng() * 4) : 2 + Math.floor(rng() * 14);
      var norms = new Array(nLayer).fill(0), off = f % 4, jitter = 0.9 + 0.2 * rng(), l;
      for (l = off; l < nLayer; l += 4) {
        var u = l / (nLayer - 1);
        norms[l] = (1.15 + 9.6 * Math.pow(u, 2.4)) * jitter * (0.9 + 0.2 * rng());
      }
      var sure = rng() < 0.62;
      var experts = [];
      if (kind === 'moe') {
        for (l = 0; l < nLayer; l++) {
          var ids = [];
          for (var k = 0; k < 8; k++) ids.push(Math.floor(rng() * 128));
          experts.push({ layer: l, ids: ids, weights: [] });
        }
      }
      frames.push({ type: 'frame', token: tok, norms: norms, experts: experts,
        prob: sure ? 0.82 + 0.18 * rng() : 0.22 + 0.45 * rng(),
        entropy: sure ? 1.6 * rng() : 1.8 + 3.8 * rng() });
    }
    return { nLayer: nLayer, kind: kind, frames: frames, total: tok + 6 + Math.floor(rng() * 20),
      prefill: 48 + Math.floor(rng() * 40) };
  }

  // Feeds the cortex the commands the app's orchestrator would send for a
  // local model: prefill + keyframes while thinking, audio length and
  // playback end while speaking. Loops so a held state keeps animating.
  function CortexDriver(owner) {
    this.o = owner;
    this.events = [];
    this.mode = 'none';
    this.cycleAt = Infinity;
  }

  CortexDriver.prototype.reset = function () {
    this.events = [];
    this.mode = 'none';
    this.cycleAt = Infinity;
  };

  CortexDriver.prototype.onPhase = function (phase, prev) {
    var busyBefore = prev === 'thinking' || prev === 'speaking';
    if (phase === 'thinking') {
      if (!busyBefore || this.mode !== 'thinking') this.startThinking();
    } else if (phase === 'speaking') {
      if (prev !== 'speaking') this.startSpeaking();
    } else {
      this.reset();
    }
  };

  CortexDriver.prototype.startThinking = function () {
    var cx = this.o.cortex, rng = this.o.rng, t = cx.clock;
    var reply = makeReply(rng, 24, this.o.cortexKind);
    this.events = [];
    this.events.push({ at: t, cmd: { type: 'prefill', nTokens: reply.prefill } });
    this.events.push({ at: t, cmd: { type: 'replyBegin', nLayer: reply.nLayer, kind: reply.kind } });
    var at = t + 0.9;
    for (var i = 0; i < reply.frames.length; i++) {
      this.events.push({ at: at, cmd: reply.frames[i] });
      at += 0.15 + 0.3 * rng();
    }
    this.events.push({ at: at, cmd: { type: 'replyEnd', totalTokens: reply.total } });
    this.mode = 'thinking';
    this.cycleAt = at + 3.2;
  };

  CortexDriver.prototype.injectReply = function () {
    var cx = this.o.cortex;
    var reply = makeReply(this.o.rng, 24, this.o.cortexKind);
    cx.apply({ type: 'replyBegin', nLayer: reply.nLayer, kind: reply.kind });
    for (var i = 0; i < reply.frames.length; i++) cx.apply(reply.frames[i]);
    cx.apply({ type: 'replyEnd', totalTokens: reply.total });
  };

  CortexDriver.prototype.startSpeaking = function () {
    var cx = this.o.cortex;
    // The generation burst finishes before playback: deliver anything the
    // thinking pass had not delivered yet.
    for (var i = 0; i < this.events.length; i++) {
      if (this.events[i].cmd.type !== 'prefill') cx.apply(this.events[i].cmd);
    }
    this.events = [];
    if (!cx.trace.length) this.injectReply();
    cx.speakStart = cx.clock;
    cx.beginPlaybackReplay();
    var secs = 6 + 2 * this.o.rng(), t = cx.clock;
    this.events.push({ at: t, cmd: { type: 'audioTotal', secs: secs * 0.55 } });
    this.events.push({ at: t + 1.4, cmd: { type: 'audioTotal', secs: secs } });
    this.events.push({ at: t + secs, cmd: { type: 'playbackDone' } });
    this.mode = 'speaking';
    this.cycleAt = t + secs + 1.2;
  };

  CortexDriver.prototype.update = function () {
    var cx = this.o.cortex;
    while (this.events.length && this.events[0].at <= cx.clock) cx.apply(this.events.shift().cmd);
    if (cx.clock >= this.cycleAt) {
      if (this.mode === 'thinking') this.startThinking();
      else if (this.mode === 'speaking') {
        this.events = [];
        this.injectReply();
        this.startSpeaking();
      }
    }
  };

  // ---------------------------------------------------------------------------
  //  The overlay
  // ---------------------------------------------------------------------------

  var live = new Set();
  var reducedQuery = window.matchMedia ? window.matchMedia('(prefers-reduced-motion: reduce)') : null;

  function targetHeight(nLines) {
    var n = Math.max(nLines, 1);
    var linesH = TEXT_FONT_PX * n + LINE_GAP * Math.max(n - 1, 0);
    return clamp(PADDING_TOP + STATUS_FONT_PX + STATUS_TO_TEXT + linesH + PADDING_BOT, WIN_MIN_HEIGHT, WIN_MAX_HEIGHT);
  }

  function isTextPanel(style, state) {
    return style === 'transcript' || state === 'reply' || state === 'live';
  }

  function panelHeight(style, state, textLines) {
    return isTextPanel(style, state) ? targetHeight(textLines || 2) : WIN_WAVEFORM_HEIGHT;
  }

  function walkIdx(p, n) {
    if (p <= 0) return -1;
    return Math.min(Math.trunc(((p - 1) * n) / 10000), n - 1);
  }

  // Virtual milliseconds to run before the first frame so ring buffers are
  // as full as they would be a few seconds into a real session.
  var WARM_MS = { bars: 3100, oscilloscope: 400, fft: 300, heatmap: 6100, transcript: 100,
    terrain3d: 2600, system360: 300, cortex: 2000 };

  function Overlay(canvas, opts) {
    var self = this;
    this.canvas = canvas;
    this.ctx = canvas.getContext('2d');
    this.style = STYLE_BY_ID[opts.style] ? opts.style : 'fft';
    this.state = STATE_BY_ID[opts.state] ? opts.state : 'recording';
    this.st = STATE_BY_ID[this.state];
    this.source = opts.source || null;
    this.textLines = clamp(Math.round(opts.textLines || 2), 1, 9);
    this.anchor = opts.anchor === 'bottom' ? 'bottom' : 'center';
    this.cortexKind = opts.cortexModel === 'moe' ? 'moe' : 'dense';
    this.rng = mulberry32(opts.seed == null ? 0x0F0E : opts.seed);
    this.listeners = { frame: [] };

    this.text = '';
    this.wrapped = [];

    this.levels = new Float32Array(LEVELS_CAP);
    this.levelsHead = 0;
    this.levelsCount = 0;
    this.lastLevel = 0;
    this.osc = new Float32Array(OSC_SAMPLES_CAP);
    this.oscHead = 0;
    this.oscCount = 0;
    this.frames = [];
    for (var i = 0; i < FFT_FRAMES_CAP; i++) {
      this.frames.push({ bins: new Float32Array(FFT_BINS), n: 0, hm: null, hmRows: -1, hmAccent: -1 });
    }
    this.framesHead = 0;
    this.framesCount = 0;
    this.rec = new Float32Array(FFT_SIZE);
    this.recHead = 0;
    this.recCount = 0;
    this.fftIn = new Float32Array(FFT_SIZE);
    this.fftMag = new Float32Array(FFT_SIZE / 2);
    this.binsTmp = new Float32Array(FFT_BINS);
    this.oscTmp = new Float32Array(OSC_SAMPLES_CAP);
    this.terrain = null;

    this.clockMs = 0;
    this.dataAcc = 0;
    this.stateStart = 0;
    this.synthStart = 0;
    this.walkProgress = 0;
    this.polishPhase = 'transcribing';
    this.readScroll = 0;

    this.cortex = new Cortex();
    this.driver = new CortexDriver(this);
    this.cortex.onState(this.st.cortex);
    this.driver.onPhase(this.st.cortex, 'idle');

    this.fb = null;
    this.template = null;
    this.templateFb = null;
    this.templateAccent = -1;
    this.geomKey = '';
    this.dirty = true;
    this.warmed = false;
    this.running = opts.autoplay !== false;
    this.visible = typeof IntersectionObserver === 'undefined';
    this.reduced = !!(reducedQuery && reducedQuery.matches);
    this.raf = 0;
    this.last = 0;
    this.destroyed = false;
    this.stillDone = false;

    this.loop = function (now) { self.frame(now); };
    this.onVisibility = function () { self.updateRunning(); };
    this.onReduced = function () {
      self.reduced = !!(reducedQuery && reducedQuery.matches);
      self.stillDone = false;
      self.updateRunning();
    };
    this.onResize = function () { self.measure(); self.refresh(); };
    document.addEventListener('visibilitychange', this.onVisibility);
    window.addEventListener('resize', this.onResize);
    if (reducedQuery) {
      if (reducedQuery.addEventListener) reducedQuery.addEventListener('change', this.onReduced);
      else if (reducedQuery.addListener) reducedQuery.addListener(this.onReduced);
    }
    if (typeof ResizeObserver !== 'undefined') {
      this.ro = new ResizeObserver(this.onResize);
      this.ro.observe(canvas);
    }
    if (typeof IntersectionObserver !== 'undefined') {
      this.io = new IntersectionObserver(function (entries) {
        for (var k = 0; k < entries.length; k++) self.visible = entries[k].isIntersecting;
        self.updateRunning();
      }, { rootMargin: '64px' });
      this.io.observe(canvas);
    }

    canvas.setAttribute('role', 'img');
    this.aria();
    if (typeof opts.text === 'string') this.text = opts.text;
    this.rewrap();
    this.measure();
    live.add(this);
    this.updateRunning();
  }

  Overlay.prototype.aria = function () {
    var s = STYLE_BY_ID[this.style].label;
    this.canvas.setAttribute('aria-label', 'Fono overlay, ' + s + ' style, ' + this.state.replace('-', ' '));
  };

  Overlay.prototype.waveformActive = function () {
    var g = this.st.group;
    return this.style !== 'transcript' && (g === 'audio' || g === 'synth');
  };

  Overlay.prototype.vuOn = function () {
    // The tray turns the VU bar on only together with the Transcript style.
    return this.style === 'transcript' && this.st.vu;
  };

  Overlay.prototype.rewrap = function () {
    if (!this.text) { this.wrapped = []; return; }
    var maxW = WIN_WIDTH - PADDING_X * 2 - ACCENT_WIDTH;
    if (this.vuOn()) maxW -= ACCENT_WIDTH;
    this.wrapped = wrapText(this.text, TEXT_FONT_PX, maxW);
  };

  Overlay.prototype.logicalHeight = function () {
    return panelHeight(this.style, this.state, this.textLines);
  };

  Overlay.prototype.measure = function () {
    var c = this.canvas;
    var cssW = c.clientWidth, cssH = c.clientHeight;
    if (!cssW || !cssH) return false;
    var dpr = Math.min(window.devicePixelRatio || 1, 2);
    var W = Math.max(1, Math.round(cssW * dpr)), H = Math.max(1, Math.round(cssH * dpr));
    if (c.width !== W) c.width = W;
    if (c.height !== H) c.height = H;
    var lh = this.logicalHeight();
    var s = Math.min(W / WIN_WIDTH, H / lh);
    var pw = Math.max(1, Math.round(WIN_WIDTH * s)), ph = Math.max(1, Math.round(lh * s));
    var ox = Math.floor((W - pw) / 2);
    var oy = this.anchor === 'bottom' ? H - ph : Math.floor((H - ph) / 2);
    var key = W + 'x' + H + ':' + pw + 'x' + ph + '@' + ox + ',' + oy;
    if (key !== this.geomKey) {
      this.geomKey = key;
      this.S = s;
      this.pw = pw;
      this.ph = ph;
      this.ox = ox;
      this.oy = oy;
      this.lh = lh;
      if (!this.fb || this.fb.w !== pw || this.fb.h !== ph) this.fb = new Framebuffer(this.ctx, pw, ph);
      this.templateFb = null;
      this.terrainVP = null;
      for (var i = 0; i < this.frames.length; i++) this.frames[i].hmRows = -1;
      this.ctx.clearRect(0, 0, W, H);
      this.dirty = true;
    }
    return true;
  };

  // ------------------------------------------------------------ data pumps

  Overlay.prototype.pushLevel = function (v) {
    this.levels[this.levelsHead] = clamp(v, 0, 1);
    this.levelsHead = (this.levelsHead + 1) % LEVELS_CAP;
    if (this.levelsCount < LEVELS_CAP) this.levelsCount++;
    this.lastLevel = v;
  };

  Overlay.prototype.pushSamples = function (src, n, gain) {
    for (var i = 0; i < n; i++) {
      this.osc[this.oscHead] = src[i] * gain;
      this.oscHead = (this.oscHead + 1) % OSC_SAMPLES_CAP;
    }
    this.oscCount = Math.min(this.oscCount + n, OSC_SAMPLES_CAP);
  };

  Overlay.prototype.pushFrame = function (src, n) {
    var idx;
    if (this.framesCount < FFT_FRAMES_CAP) {
      idx = (this.framesHead + this.framesCount) % FFT_FRAMES_CAP;
      this.framesCount++;
    } else {
      idx = this.framesHead;
      this.framesHead = (this.framesHead + 1) % FFT_FRAMES_CAP;
    }
    var slot = this.frames[idx];
    for (var i = 0; i < n; i++) slot.bins[i] = src[i];
    slot.n = n;
    slot.hmRows = -1;
  };

  Overlay.prototype.frameAt = function (i) {
    return this.frames[(this.framesHead + i) % FFT_FRAMES_CAP];
  };

  Overlay.prototype.computeBins = function (maxHz) {
    fftSetup();
    var take = Math.min(this.recCount, FFT_SIZE);
    if (take === 0) return false;
    var head = FFT_SIZE - take, inp = this.fftIn, i;
    for (i = 0; i < head; i++) inp[i] = 0;
    var start = (this.recHead - take + FFT_SIZE) % FFT_SIZE;
    for (i = 0; i < take; i++) inp[head + i] = this.rec[(start + i) % FFT_SIZE] * HANN[head + i];
    var maxSrc = Math.trunc(maxHz * FFT_SIZE / SAMPLE_RATE);
    FFT.magnitudes(inp, this.fftMag, maxSrc);
    var span = FFT_DB_CEILING - FFT_DB_FLOOR, out = this.binsTmp, mag = this.fftMag;
    for (var d = 0; d < FFT_BINS; d++) {
      var s = Math.trunc((d * maxSrc) / FFT_BINS);
      var e = Math.min(Math.max(Math.trunc(((d + 1) * maxSrc) / FFT_BINS), s + 1), maxSrc);
      var sum = 0;
      for (var k = s; k < e; k++) sum += mag[k];
      var db = 20 * Math.log10(Math.max(sum / (e - s), 1e-6));
      out[d] = clamp((db - FFT_DB_FLOOR) / span, 0, 1);
    }
    return true;
  };

  Overlay.prototype.dataTick = function () {
    var chunk = this.source && this.source.read ? this.source.read(TICK_SAMPLES) : null;
    var i, sum = 0, n = TICK_SAMPLES;
    var tmp = this.oscTmp;
    for (i = 0; i < n; i++) {
      var v = chunk ? (+chunk[i] || 0) : 0;
      tmp[i] = v;
      sum += v * v;
      this.rec[this.recHead] = v;
      this.recHead = (this.recHead + 1) % FFT_SIZE;
    }
    this.recCount = Math.min(this.recCount + n, FFT_SIZE);
    var level = clamp(Math.sqrt(sum / n) / AMPLITUDE_CEILING, 0, 1);
    var st = this.st, style = this.style;
    if (st.group === 'audio' && style !== 'transcript') {
      if (style === 'oscilloscope') {
        this.pushLevel(level);
        this.pushSamples(tmp, n, 1 / AMPLITUDE_CEILING);
      } else if (style === 'fft' || style === 'system360' || style === 'cortex' ||
                 style === 'heatmap' || style === 'terrain3d') {
        var maxHz = (style === 'heatmap' || style === 'terrain3d') ? FFT_MAX_HZ_HEATMAP : FFT_MAX_HZ_FFT;
        if (this.computeBins(maxHz)) {
          this.pushLevel(level);
          this.pushFrame(this.binsTmp, FFT_BINS);
          if (style === 'cortex' && this.cortex.phase === 'listening') this.cortex.ingestSpectrum(this.binsTmp, FFT_BINS);
        }
      } else {
        this.pushLevel(level);
      }
    } else if (st.vu) {
      // Transcript panels and live text only feed the VU bar.
      this.pushLevel(level);
    } else if (st.group === 'synth' && style !== 'transcript') {
      var t = this.clockMs - this.synthStart, out = this.binsTmp;
      switch (style) {
        case 'fft': this.pushFrame(out, synthFft(t, out)); break;
        case 'heatmap': this.pushFrame(out, synthHeatmap(t, out)); break;
        case 'bars': this.pushFrame(out, synthBars(t, out)); break;
        case 'terrain3d':
        case 'cortex': this.pushFrame(out, synthTurbulence(t, out)); break;
        case 'system360': this.pushFrame(out, synthSystem360(t, out)); break;
        case 'oscilloscope': this.pushSamples(this.oscTmp, synthOsc(t, this.oscTmp), 1); break;
      }
    }
    this.updateWalk();
    this.dirty = true;
  };

  // Walking-letter progress (0..10000) as the app's silence watch and
  // polishing task drive it, looped so a held state keeps walking.
  Overlay.prototype.updateWalk = function () {
    var walk = this.st.walk, e = this.clockMs - this.stateStart;
    if (walk === 'ponder') {
      e %= 4200;
      this.walkProgress = e < 1000 ? 0 : (e < 3600 ? Math.min(1 + Math.trunc((e - 1000) / 2600 * 10000), 10000) : 10000);
    } else if (walk === 'polish') {
      e %= 5600;
      if (e < 2200) {
        this.polishPhase = 'transcribing';
        this.walkProgress = Math.min(Math.trunc(e / 2000 * 10000), 10000);
      } else {
        this.polishPhase = 'cleanup';
        this.walkProgress = Math.min(Math.trunc((e - 2200) / 2000 * 10000), 10000);
      }
    }
  };

  Overlay.prototype.readingTarget = function () {
    if (this.state !== 'reply') return 0;
    var total = this.wrapped.length;
    var avail = Math.max(this.logicalHeight() - (PADDING_TOP + STATUS_FONT_PX + STATUS_TO_TEXT) - PADDING_BOT, 0);
    var maxVisible = Math.trunc((avail + LINE_GAP) / (TEXT_FONT_PX + LINE_GAP));
    return Math.max(total - Math.max(maxVisible, 1), 0);
  };

  Overlay.prototype.advance = function (dt) {
    this.clockMs += dt;
    this.dataAcc += dt;
    if (this.dataAcc > 8 * TICK_MS) this.dataAcc = TICK_MS;
    while (this.dataAcc >= TICK_MS) {
      this.dataAcc -= TICK_MS;
      this.dataTick();
    }
    if (this.style === 'cortex') {
      this.driver.update();
      this.cortex.tickDt(dt / 1000);
      if (this.waveformActive()) this.dirty = true;
    }
    if (this.state === 'reply') {
      var target = this.readingTarget();
      if (Math.abs(target - this.readScroll) > 0) {
        var k = 1 - Math.exp(-12 * Math.min(dt / 1000, 0.1));
        this.readScroll += (target - this.readScroll) * k;
        if (Math.abs(target - this.readScroll) < 0.01) this.readScroll = target;
        this.dirty = true;
      }
    }
  };

  Overlay.prototype.resetData = function () {
    this.levelsHead = this.levelsCount = 0;
    this.oscHead = this.oscCount = 0;
    this.framesHead = this.framesCount = 0;
    this.recHead = this.recCount = 0;
    this.lastLevel = 0;
    this.dataAcc = 0;
    this.cortex.clear();
    this.cortex.onState(this.st.cortex);
    this.driver.reset();
    this.driver.onPhase(this.st.cortex, 'idle');
  };

  Overlay.prototype.warmUp = function (still) {
    var ms = WARM_MS[this.style] || 300;
    if (this.style === 'cortex' && this.st.cortex === 'speaking') ms = 2300;
    var steps = Math.ceil(ms / TICK_MS), i;
    for (i = 0; i < steps; i++) this.advance(TICK_MS);
    if (still && this.st.group === 'audio' && this.st.walk !== 'ponder') {
      // Stop on a voiced moment so the still shows speech, not a pause.
      for (i = 0; i < 60 && this.lastLevel < 0.3; i++) this.advance(TICK_MS);
    }
    if (this.state === 'reply') this.readScroll = this.readingTarget();
    this.warmed = true;
  };

  // ------------------------------------------------------------ drawing

  Overlay.prototype.buildTemplate = function () {
    var fb = this.fb, S = this.S, accent = this.st.accent;
    fb.u.fill(0);
    fillRoundRect(fb, 0, 0, fb.w, fb.h, CORNER_RADIUS * S, COLOR_BG);
    if (chA(accent) !== 0) {
      fillRoundRect(fb, 0, CORNER_RADIUS * S * 0.4, ACCENT_WIDTH * S, fb.h - CORNER_RADIUS * S * 0.4,
        ACCENT_WIDTH * S * 0.5, accent);
    }
    this.template = fb.u.slice();
    this.templateFb = fb;
    this.templateAccent = accent;
  };

  Overlay.prototype.drawLabel = function (backing) {
    var st = this.st, S = this.S, fb = this.fb;
    var size = STATUS_FONT_PX * S;
    var memo = this.labelMemo;
    if (!memo || memo.label !== st.label || memo.size !== size || memo.epoch !== fontEpoch) {
      memo = this.labelMemo = { label: st.label, size: size, epoch: fontEpoch, glyphs: labelGlyphs(st.label, size) };
    }
    var glyphs = memo.glyphs;
    var padX = (PADDING_X + ACCENT_WIDTH) * S;
    var base = PADDING_TOP * S + size * 0.85;
    var i;
    if (backing) {
      for (i = 0; i < glyphs.length; i++) drawMask(fb, glyphs[i], padX + S, base + S, 0xCC000000, -1, -Infinity, Infinity);
    }
    var baseColor = backing ? COLOR_TEXT : COLOR_TEXT_DIM, hi = -1, hiColor = 0, hiAlpha = 255;
    if (st.walk === 'ponder') {
      baseColor = COLOR_TEXT_DIM;
      hi = walkIdx(this.walkProgress, 9);
      hiColor = COLOR_PONDER_HIGHLIGHT;
    } else if (st.walk === 'polish') {
      baseColor = COLOR_TEXT_DIM;
      var idx = walkIdx(this.walkProgress, 9);
      if (idx >= 0) hi = this.polishPhase === 'cleanup' ? 8 - idx : idx;
      hiColor = st.accent;
      if (this.walkProgress >= 10000) {
        var tw = (Math.sin(this.clockMs / 1000 * 2 * Math.PI) + 1) * 0.5;
        hiAlpha = Math.round(0x66 + tw * (0xFF - 0x66));
      }
    }
    for (i = 0; i < glyphs.length; i++) {
      if (i === hi) drawMask(fb, glyphs[i], padX, base, hiColor, hiAlpha, -Infinity, Infinity);
      else drawMask(fb, glyphs[i], padX, base, baseColor, -1, -Infinity, Infinity);
    }
  };

  Overlay.prototype.drawText = function () {
    var S = this.S, fb = this.fb, h = fb.h, lines = this.wrapped;
    var lineH = (TEXT_FONT_PX + LINE_GAP) * S, ascent = TEXT_FONT_PX * S * 0.85;
    var textTop = (PADDING_TOP + STATUS_FONT_PX + STATUS_TO_TEXT) * S;
    var textBottom = h - PADDING_BOT * S;
    var padX = (PADDING_X + ACCENT_WIDTH) * S, size = TEXT_FONT_PX * S;
    // Same visible-line count as renderer.rs (no allowance for the final
    // line's missing gap), so live text shows exactly what the app shows.
    var maxVisible = Math.trunc((textBottom - textTop) / lineH);
    var total = lines.length, overflow = Math.max(total - Math.max(maxVisible, 1), 0), baseline, i;
    if (this.state === 'reply') {
      var scroll = clamp(this.readScroll, 0, overflow), px = scroll * lineH;
      var skip = Math.max(Math.floor(px / lineH), 0), frac = px - skip * lineH;
      var yMin = Math.floor(textTop), yMax = Math.ceil(textBottom);
      baseline = textTop + ascent - frac;
      for (i = skip; i < total; i++) {
        drawMask(fb, lineMask(lines[i], size), padX, baseline, COLOR_TEXT, -1, yMin, yMax);
        baseline += lineH;
        if (baseline - ascent > textBottom) break;
      }
    } else {
      baseline = textTop + ascent;
      for (i = overflow; i < total; i++) {
        drawMask(fb, lineMask(lines[i], size), padX, baseline, COLOR_TEXT, -1, -Infinity, Infinity);
        baseline += lineH;
        if (baseline > textBottom) break;
      }
    }
  };

  // renderer.rs `draw_heatmap`: the whole frame ring stretched across the
  // panel, newest on the right, blended over the panel and the label. This is
  // the path the app's backends end up drawing; its column cache is only used
  // when its bounds match the visualisation area, and the backends pass the
  // text area's bounds instead.
  Overlay.prototype.drawHeatmap = function (x0, x1, yTop, yBot, accent, S) {
    var count = this.framesCount;
    if (count === 0) return;
    var fb = this.fb, d = fb.d, w = fb.w, h = fb.h;
    var cols = Math.max(Math.trunc(Math.max(x1 - x0, 1)), 1);
    var rows = Math.max(Math.trunc(Math.max(yBot - yTop, 1)), 1);
    var xi0 = roundAway(x0), yi0 = roundAway(yTop);
    var fadeW = 14 * S;
    var rspan = Math.max(rows - 1, 1);
    for (var cx = 0; cx < cols; cx++) {
      var px = xi0 + cx;
      if (px < 0 || px >= w) continue;
      var frac = cx / Math.max(cols - 1, 1);
      var slot = this.frameAt(Math.min(roundAway(frac * (count - 1)), count - 1));
      var n = slot.n;
      if (n === 0) continue;
      if (slot.hmRows !== rows || slot.hmAccent !== accent) {
        // Per-row colours of this frame, cached until the panel or the
        // accent changes. Alpha is applied twice, as in the Rust blend.
        if (!slot.hm || slot.hm.length < rows * 4) slot.hm = new Uint8ClampedArray(rows * 4);
        var fs = n - 1;
        for (var ry = 0; ry < rows; ry++) {
          var hiP = clamp((1 - ry / rspan) * fs, 0, fs), loP = clamp((1 - (ry + 1) / rspan) * fs, 0, fs);
          var lo = Math.floor(loP), hi = Math.min(Math.ceil(hiP), n - 1), sum = 0;
          for (var k = lo; k <= hi; k++) sum += slot.bins[k];
          heatmapColor(sum / (hi - lo + 1), accent, slot.hm, ry * 4);
          slot.hm[ry * 4 + 3] = slot.hm[ry * 4 + 3] * slot.hm[ry * 4 + 3] / 255;
        }
        slot.hmRows = rows;
        slot.hmAccent = accent;
      }
      var cc = px + 0.5;
      var e = clamp(Math.min((cc - x0) / fadeW, (x1 - cc) / fadeW), 0, 1);
      var edge = e * e * (3 - 2 * e), hm = slot.hm;
      for (var y = 0; y < rows; y++) {
        var py = yi0 + y;
        if (py < 0 || py >= h) continue;
        var a = hm[y * 4 + 3];
        if (a === 0) continue;
        blend(d, (py * w + px) * 4, hm[y * 4], hm[y * 4 + 1], hm[y * 4 + 2], a * edge);
      }
    }
  };

  Overlay.prototype.drawTerrain = function (x0, x1, yTop, yBot, accent) {
    var T = this.terrain;
    if (!T) {
      T = this.terrain = {
        raw: new Float32Array(TERRAIN_N), sm: new Float32Array(TERRAIN_N), tmp: new Float32Array(TERRAIN_N),
        vy: new Float32Array(TERRAIN_N), px: new Float32Array(TERRAIN_N), py: new Float32Array(TERRAIN_N),
        ok: new Uint8Array(TERRAIN_N)
      };
    }
    var fb = this.fb;
    var pw = Math.max(x1 - x0, 1), ph = Math.max(yBot - yTop, 1);
    if (!this.terrainVP) {
      var view = lookAt([0, 1.35, 1.35], [0, -0.90, -0.8], [0, 1, 0]);
      var proj = perspective(62 * Math.PI / 180, pw / ph, 0.1, 100);
      this.terrainVP = mat4mul(proj, view);
    }
    var m = this.terrainVP;
    var FB = TERRAIN_FREQ_BINS, TS = TERRAIN_TIME_SLICES;
    var count = this.framesCount, win = Math.min(count, TERRAIN_RECENT_FRAMES), ws = count - win;
    var raw = T.raw, sm = T.sm, tmp = T.tmp, t, f, row;
    var elapsed = this.clockMs / 1000;
    for (t = 0; t < TS; t++) {
      var slot = null;
      if (win > 0) slot = this.frameAt(Math.min(ws + roundAway(t / (TS - 1) * (win - 1)), count - 1));
      row = t * FB;
      for (f = 0; f < FB; f++) {
        var mag;
        if (!slot) {
          var phase = elapsed * 0.8 + (f / FB) * 4 + (t / TS) * 2;
          mag = (Math.sin(phase) * 0.5 + 0.5) * 0.10;
        } else if (slot.n === 0) {
          mag = 0;
        } else {
          mag = slot.bins[Math.min(roundAway(f / (FB - 1) * (slot.n - 1)), slot.n - 1)];
        }
        raw[row + f] = mag;
      }
    }
    sm.set(raw);
    for (var pass = 0; pass < 2; pass++) {
      tmp.set(sm);
      for (t = 0; t < TS; t++) {
        row = t * FB;
        for (f = 0; f < FB; f++) {
          var lf = f === 0 ? 0 : f - 1, rf = f + 1 >= FB ? f : f + 1;
          sm[row + f] = (tmp[row + lf] + tmp[row + f] * 2 + tmp[row + rf]) * 0.25;
        }
      }
    }
    for (t = 1; t < TS; t++) {
      row = t * FB;
      var prev = row - FB;
      for (f = 0; f < FB; f++) sm[row + f] = sm[row + f] * (1 - TERRAIN_EMA) + sm[prev + f] * TERRAIN_EMA;
    }
    var logDenom = Math.log(1 + TERRAIN_LOG_K), vy = T.vy, PX = T.px, PY = T.py, OK = T.ok;
    for (t = 0; t < TS; t++) {
      var z = TERRAIN_VZ[t];
      row = t * FB;
      for (f = 0; f < FB; f++) {
        var mm = clamp(sm[row + f], 0, 1);
        var den = Math.max((mm - TERRAIN_NOISE_FLOOR) / (1 - TERRAIN_NOISE_FLOOR), 0);
        var sc = Math.min(den * TERRAIN_INPUT_GAIN, 1);
        var y = TERRAIN_Y_BASE + Math.log(1 + TERRAIN_LOG_K * sc) / logDenom * TERRAIN_HEIGHT;
        var x = TERRAIN_VX[f], i = row + f;
        vy[i] = y;
        var cxp = m[0] * x + m[4] * y + m[8] * z + m[12];
        var cyp = m[1] * x + m[5] * y + m[9] * z + m[13];
        var cw = m[3] * x + m[7] * y + m[11] * z + m[15];
        if (cw <= 1e-4) { OK[i] = 0; continue; }
        OK[i] = 1;
        PX[i] = x0 + (cxp / cw * 0.5 + 0.5) * pw;
        PY[i] = yTop + (1 - (cyp / cw * 0.5 + 0.5)) * ph;
      }
    }
    var ar = chR(accent), ag = chG(accent), ab = chB(accent);
    var dr = Math.trunc(ar * TERRAIN_DIM_FLOOR), dg = Math.trunc(ag * TERRAIN_DIM_FLOOR), db = Math.trunc(ab * TERRAIN_DIM_FLOOR);
    var lift = TERRAIN_Y_BASE + TERRAIN_LIFT_THRESHOLD * TERRAIN_HEIGHT;
    var a, b, alpha, up;
    for (var ri = 0; ri < 32; ri++) {
      t = Math.trunc((ri * (TS - 1)) / 31);
      alpha = TERRAIN_ROW_ALPHA[t];
      row = t * FB;
      for (f = 0; f + 1 < FB; f++) {
        a = row + f; b = a + 1;
        if (!OK[a] || !OK[b]) continue;
        up = (vy[a] + vy[b]) * 0.5 > lift;
        drawLine(fb, PX[a], PY[a], PX[b], PY[b], up ? ar : dr, up ? ag : dg, up ? ab : db, alpha);
      }
    }
    for (f = 0; f < FB; f++) {
      for (t = 0; t + 1 < TS; t++) {
        a = t * FB + f; b = a + FB;
        if (!OK[a] || !OK[b]) continue;
        alpha = (TERRAIN_ROW_ALPHA[t] + TERRAIN_ROW_ALPHA[t + 1]) >> 1;
        up = (vy[a] + vy[b]) * 0.5 > lift;
        drawLine(fb, PX[a], PY[a], PX[b], PY[b], up ? ar : dr, up ? ag : dg, up ? ab : db, alpha);
      }
    }
  };

  Overlay.prototype.drawSystem360 = function (x0, x1, yTop, yBot, accent) {
    var pw = Math.max(x1 - x0, 1), ph = Math.max(yBot - yTop, 1);
    if (pw < 8 || ph < 8) return;
    var dotRows = 7;
    var rowPitch = clamp(ph / (dotRows + 0.5), 2, 12);
    var dia = clamp(rowPitch * 0.75, 1.5, 8);
    var nCols = 50, colPitch = pw / nCols, radius = dia * 0.5;
    var baseline = yBot - rowPitch * 0.5;
    var ar = chR(accent), ag = chG(accent), ab = chB(accent);
    var latest = this.framesCount ? this.frameAt(this.framesCount - 1) : null;
    var n = latest ? latest.n : 0;
    for (var i = 0; i < nCols; i++) {
      var mag = 0;
      if (n === 1) mag = clamp(latest.bins[0], 0, 1);
      else if (n > 1) mag = clamp(latest.bins[Math.min(Math.trunc(i / (nCols - 1) * (n - 1)), n - 1)], 0, 1);
      var lit = clamp(mag * (dotRows + 0.001), 0, dotRows);
      var litFloor = Math.floor(lit), partial = lit - litFloor;
      var cx = x0 + (i + 0.5) * colPitch;
      for (var r = 0; r < dotRows; r++) {
        var cy = baseline - r * rowPitch;
        var intensity = r < litFloor ? 1 : (r === litFloor ? partial : 0);
        var alpha = intensity > 0 ? clamp(0x18 + Math.trunc((0xFF - 0x18) * intensity), 0, 255) : 0x18;
        var mix = intensity * 0.45;
        fillDisc(this.fb, cx, cy, radius, Math.trunc(ar + (255 - ar) * mix), Math.trunc(ag + (255 - ag) * mix),
          Math.trunc(ab + (255 - ab) * mix), alpha);
      }
    }
  };

  Overlay.prototype.render = function () {
    if (!this.fb && !this.measure()) return;
    if (!this.fb) return;
    var fb = this.fb, S = this.S, st = this.st, accent = st.accent, style = this.style;
    if (this.templateFb !== fb || this.templateAccent !== accent) this.buildTemplate();
    fb.u.set(this.template);
    var active = this.waveformActive();
    var labelLast = active && style === 'cortex';
    if (!labelLast) this.drawLabel(false);
    if (active) {
      var x0 = (PADDING_X + ACCENT_WIDTH) * S, x1 = fb.w - PADDING_X * S;
      var yTop = PADDING_TOP * S, yBot = fb.h - PADDING_BOT * S;
      var thinking = st.group === 'synth';
      var latest = this.framesCount ? this.frameAt(this.framesCount - 1) : null;
      switch (style) {
        case 'bars':
          if (thinking) {
            if (latest) drawBars(fb, latest.bins, 0, latest.bins.length, latest.n, x0, x1, yTop, yBot, accent, S);
          } else {
            drawBars(fb, this.levels, (this.levelsHead - this.levelsCount + LEVELS_CAP) % LEVELS_CAP, LEVELS_CAP,
              this.levelsCount, x0, x1, yTop, yBot, accent, S);
          }
          break;
        case 'oscilloscope':
          drawOscilloscope(fb, this.osc, this.oscHead, this.oscCount, x0, x1, yTop, yBot, accent, S, thinking ? 1.0 : 0.88);
          break;
        case 'fft':
          if (latest) {
            if (thinking) drawFftGapped(fb, latest.bins, latest.n, x0, x1, yTop, yBot, accent, S);
            else drawFft(fb, latest.bins, latest.n, x0, x1, yTop, yBot, accent, S);
          }
          break;
        case 'heatmap':
          this.drawHeatmap(x0, x1, yTop, yBot, accent, S);
          break;
        case 'terrain3d':
          this.drawTerrain(x0, x1, yTop, yBot, accent);
          break;
        case 'system360':
          this.drawSystem360(x0, x1, yTop, yBot, accent);
          break;
        case 'cortex':
          drawCortex(fb, this.cortex, x0, x1, yTop, yBot, S);
          break;
      }
      if (labelLast) this.drawLabel(true);
    } else if (this.wrapped.length) {
      this.drawText();
    }
    if (this.vuOn() && this.levelsCount > 0) {
      var bw = ACCENT_WIDTH * S, rr = bw * 0.5, xr = fb.w, vx0 = xr - bw;
      var vt = CORNER_RADIUS * S * 0.4, vb = fb.h - CORNER_RADIUS * S * 0.4;
      if (vx0 < xr && vt < vb) {
        fillRoundRect(fb, vx0, vt, xr, vb, rr, withAlpha(accent, 0x22));
        var fh = clamp(this.lastLevel, 0, 1) * (vb - vt);
        if (fh > 0) fillRoundRect(fb, vx0, vb - fh, xr, vb, rr, withAlpha(accent, 0xFF));
      }
    }
    this.ctx.putImageData(fb.img, this.ox, this.oy);
    this.dirty = false;
    var ls = this.listeners.frame;
    for (var i = 0; i < ls.length; i++) {
      try { ls[i]({ style: style, state: this.state, timeMs: this.clockMs }); } catch (err) { /* listener errors stay local */ }
    }
  };

  // ------------------------------------------------------------ loop

  Overlay.prototype.frame = function (now) {
    this.raf = 0;
    if (!this.wantsLoop()) return;
    var dt = this.last ? Math.min(now - this.last, 100) : 1000 / 60;
    this.last = now;
    if (dt > 0) this.advance(dt);
    if (this.dirty) this.render();
    this.raf = requestAnimationFrame(this.loop);
  };

  Overlay.prototype.wantsLoop = function () {
    return this.running && this.visible && !document.hidden && !this.reduced && !this.destroyed;
  };

  Overlay.prototype.updateRunning = function () {
    if (this.destroyed) return;
    if (this.wantsLoop()) {
      if (!this.raf) {
        if (!this.warmed) {
          this.measure();
          this.warmUp(false);
          this.render();
        }
        this.last = 0;
        this.raf = requestAnimationFrame(this.loop);
      }
    } else {
      if (this.raf) { cancelAnimationFrame(this.raf); this.raf = 0; }
      if (this.reduced && this.visible && !this.stillDone) this.renderStill();
    }
  };

  // Redraw after a change made while the loop is not running.
  Overlay.prototype.refresh = function () {
    this.dirty = true;
    if (this.raf || this.destroyed) return;
    if (this.reduced) { if (this.visible) this.renderStill(); return; }
    if (this.warmed) this.render();
  };

  Overlay.prototype.renderStill = function () {
    if (this.destroyed) return;
    this.measure();
    this.resetData();
    this.clockMs = 0;
    this.stateStart = 0;
    this.synthStart = 0;
    this.readScroll = 0;
    this.warmUp(true);
    if (this.st.walk === 'ponder') this.walkProgress = 4500;
    else if (this.st.walk === 'polish') { this.walkProgress = 5500; this.polishPhase = 'transcribing'; }
    this.render();
    this.stillDone = true;
  };

  // ------------------------------------------------------------ public setters

  Overlay.prototype.setStyle = function (id) {
    if (!STYLE_BY_ID[id] || id === this.style) return;
    var oldH = this.logicalHeight();
    this.style = id;
    // A style swap drops the previous style's buffers, as in the app.
    this.resetData();
    this.terrain = null;
    this.rewrap();
    this.aria();
    if (this.logicalHeight() !== oldH) this.measure();
    this.warmed = false;
    if (this.reduced) this.refresh();
    else { this.warmUp(false); this.render(); }
  };

  Overlay.prototype.setState = function (id) {
    var st = STATE_BY_ID[id];
    if (!st) return;
    var prev = this.st;
    if (id !== this.state) {
      var oldH = this.logicalHeight();
      this.state = id;
      this.st = st;
      this.stateStart = this.clockMs;
      if (st.group === 'synth' && prev.group !== 'synth') this.synthStart = this.clockMs;
      this.readScroll = 0;
      this.walkProgress = 0;
      this.polishPhase = 'transcribing';
      this.rewrap();
      this.aria();
      if (this.logicalHeight() !== oldH) this.measure();
    }
    var prevPhase = this.cortex.phase;
    this.cortex.onState(st.cortex);
    if (prevPhase !== st.cortex) this.driver.onPhase(st.cortex, prevPhase);
    this.updateWalk();
    this.refresh();
  };

  Overlay.prototype.setSource = function (src) {
    this.source = src || null;
  };

  Overlay.prototype.setText = function (str) {
    var t = str == null ? '' : String(str);
    if (t === this.text) return;
    this.text = t;
    this.rewrap();
    this.refresh();
  };

  Overlay.prototype.start = function () {
    this.running = true;
    this.updateRunning();
  };

  Overlay.prototype.stop = function () {
    this.running = false;
    this.updateRunning();
  };

  Overlay.prototype.destroy = function () {
    if (this.destroyed) return;
    this.running = false;
    if (this.raf) cancelAnimationFrame(this.raf);
    this.raf = 0;
    this.destroyed = true;
    document.removeEventListener('visibilitychange', this.onVisibility);
    window.removeEventListener('resize', this.onResize);
    if (reducedQuery) {
      if (reducedQuery.removeEventListener) reducedQuery.removeEventListener('change', this.onReduced);
      else if (reducedQuery.removeListener) reducedQuery.removeListener(this.onReduced);
    }
    if (this.ro) this.ro.disconnect();
    if (this.io) this.io.disconnect();
    live.delete(this);
    this.listeners.frame = [];
  };

  Overlay.prototype.on = function (name, fn) {
    var list = this.listeners[name];
    if (!list || typeof fn !== 'function') return function () {};
    list.push(fn);
    return function () {
      var i = list.indexOf(fn);
      if (i >= 0) list.splice(i, 1);
    };
  };

  // Re-rasterise text once Fono Sans finishes loading.
  if (document.fonts && document.fonts.addEventListener) {
    var onFonts = function () {
      fontEpoch++;
      maskCache.clear();
      advanceCache.clear();
      live.forEach(function (o) { o.rewrap(); o.refresh(); });
    };
    document.fonts.addEventListener('loadingdone', onFonts);
    if (document.fonts.load) {
      document.fonts.load(fontSpec(TEXT_FONT_PX)).then(function (faces) { if (faces && faces.length) onFonts(); }, function () {});
    }
  }

  function create(canvas, opts) {
    if (!canvas || !canvas.getContext) throw new Error('FonoOverlay.create needs a canvas element');
    var o = new Overlay(canvas, opts || {});
    return {
      setStyle: function (id) { o.setStyle(id); },
      setState: function (id) { o.setState(id); },
      setSource: function (src) { o.setSource(src); },
      setText: function (str) { o.setText(str); },
      start: function () { o.start(); },
      stop: function () { o.stop(); },
      destroy: function () { o.destroy(); },
      renderStill: function () { o.renderStill(); },
      on: function (name, fn) { return o.on(name, fn); },
      panelHeight: function () { return o.logicalHeight(); },
      get style() { return o.style; },
      get state() { return o.state; },
      get canvas() { return o.canvas; }
    };
  }

  // ---------------------------------------------------------------------------
  //  Sources
  // ---------------------------------------------------------------------------

  // Vowel formants (F1, F2, F3 in Hz) for an adult voice.
  var VOWELS = [
    [270, 2290, 3010], [390, 1990, 2550], [530, 1840, 2480], [660, 1720, 2410], [730, 1090, 2440],
    [570, 840, 2410], [440, 1020, 2240], [300, 870, 2240], [640, 1190, 2390], [500, 1500, 2500]
  ];

  // Speech-like PCM from a small source-filter model: a Rosenberg glottal
  // pulse through three formant resonators, with noise bursts and
  // fricatives for consonants, organised into syllables, words and phrases
  // with falling pitch and pauses. Deterministic for a given seed.
  function SyntheticVoice(opts) {
    opts = opts || {};
    var seed = opts.seed == null ? 1 : (opts.seed >>> 0);
    var pitch = opts.pitch > 0 ? +opts.pitch : 1;
    var rate = opts.rate > 0 ? +opts.rate : 1;
    var rng = mulberry32((seed ^ 0x9E3779B9) >>> 0);
    var ns = (Math.imul(seed + 1, 2654435761) >>> 0) || 0x2545F491;
    var FS = SAMPLE_RATE;
    var F0_BASE = 118 * pitch;
    var FSC = clamp(1 + 0.16 * (pitch - 1), 0.85, 1.25);
    var kV = 1 - Math.exp(-1 / (0.007 * FS));
    var kN = 1 - Math.exp(-1 / (0.004 * FS));
    var kF = 1 - Math.exp(-1 / (0.02 * FS));
    var kP = 1 - Math.exp(-1 / (0.035 * FS));
    var kGa = 1 - Math.exp(-1 / (0.01 * FS));
    var kGr = 1 - Math.exp(-1 / (0.045 * FS));
    var VOICE_GAIN = 0.17, FRIC_GAIN = 0.16, ROOM = 0.0035;

    var talking = opts.talking !== false, stopAt = -1, clock = 0;
    var queue = [], seg = null, segLen = 1, segPos = 0;
    var f0 = F0_BASE, f0T = F0_BASE, vA = 0, nA = 0, gate = talking ? 1 : 0;
    var F1 = 500, F2 = 1500, F3 = 2500, T1 = 500, T2 = 1500, T3 = 2500, nC = 3000, nBw = 2000;
    var phase = 0, gPrev = 0, jit = 0, room = 0, coefTick = 0;
    var a1 = 0, b1 = 0, c1 = 0, a2 = 0, b2 = 0, c2 = 0, a3 = 0, b3 = 0, c3 = 0, a4 = 0, b4 = 0, c4 = 0;
    var y11 = 0, y12 = 0, y21 = 0, y22 = 0, y31 = 0, y32 = 0, y41 = 0, y42 = 0;
    var na = 0, nb = 0, nc = 0, ny1 = 0, ny2 = 0;
    var buf = new Float32Array(TICK_SAMPLES);
    var SIL = { len: 800, v: 0, n: 0, F: null, f0: 0, nc: 0, nbw: 0, shape: false };

    function white() {
      ns ^= ns << 13; ns ^= ns >>> 17; ns ^= ns << 5;
      return (ns >>> 0) / 2147483648 - 1;
    }

    function seg_(ms, v, n, F, f0t, ncen, nbw, shape) {
      return { len: Math.max(1, Math.round(ms * FS / 1000)), v: v, n: n, F: F, f0: f0t || 0,
        nc: ncen || 0, nbw: nbw || 0, shape: !!shape };
    }

    function scaled(F) { return [F[0] * FSC, F[1] * FSC, F[2] * FSC]; }

    function onset(f0t) {
      var r = rng();
      if (r < 0.22) {
        var place = rng(), bc = place < 0.33 ? 1200 : (place < 0.66 ? 3900 : 2400);
        queue.push(seg_((45 + 25 * rng()) / rate, 0, 0, null, 0));
        queue.push(seg_(14 + 8 * rng(), 0, 0.9, null, 0, bc, 2600));
        queue.push(seg_(18, 0.25, 0.3, null, f0t, 1600, 2200));
      } else if (r < 0.48) {
        var q = rng(), c, bw, amp;
        if (q < 0.42) { c = 5600; bw = 1700; amp = 0.55; }
        else if (q < 0.62) { c = 3000; bw = 1400; amp = 0.5; }
        else if (q < 0.86) { c = 3600; bw = 4000; amp = 0.2; }
        else { c = 1500; bw = 2400; amp = 0.22; }
        var voiced = rng() < 0.25 ? 0.3 : 0;
        queue.push(seg_((70 + 50 * rng()) / rate, voiced, amp, null, voiced ? f0t : 0, c, bw));
      } else if (r < 0.64) {
        queue.push(seg_((50 + 30 * rng()) / rate, 0.42, 0, scaled([260, 1150, 2350]), f0t));
      } else if (r < 0.80) {
        queue.push(seg_((45 + 20 * rng()) / rate, 0.65, 0, scaled(rng() < 0.5 ? [360, 1050, 2650] : [420, 1250, 1650]), f0t));
      }
    }

    function coda(f0t) {
      var r = rng();
      if (r < 0.4) queue.push(seg_((55 + 25 * rng()) / rate, 0.4, 0, scaled([260, 1150, 2350]), f0t));
      else if (r < 0.75) queue.push(seg_((75 + 40 * rng()) / rate, 0, 0.5, null, 0, 5600, 1700));
      else {
        queue.push(seg_((40 + 20 * rng()) / rate, 0, 0, null, 0));
        queue.push(seg_(15, 0, 0.7, null, 0, 3900, 2600));
      }
    }

    function planPhrase() {
      var words = 3 + Math.floor(rng() * 6), plan = [], total = 0, w;
      for (w = 0; w < words; w++) {
        var n = 1 + (rng() < 0.45 ? 1 : 0) + (rng() < 0.15 ? 1 : 0);
        plan.push([n, Math.floor(rng() * n)]);
        total += n;
      }
      var fStart = F0_BASE * (1.1 + 0.1 * rng()), fEnd = F0_BASE * (0.8 + 0.06 * rng()), idx = 0;
      if (rng() < 0.5) queue.push(seg_(110 + 60 * rng(), 0, 0.05, null, 0, 1600, 2400));
      for (w = 0; w < words; w++) {
        for (var s = 0; s < plan[w][0]; s++) {
          var u = idx / Math.max(total - 1, 1), stressed = s === plan[w][1], last = idx === total - 1;
          var f = (fStart + (fEnd - fStart) * u) * (stressed ? 1.12 : 1) * (last ? 0.9 : 1);
          if (rng() < 0.78) onset(f);
          var V = VOWELS[Math.floor(rng() * VOWELS.length)];
          var dur = (stressed ? 150 + 90 * rng() : 85 + 60 * rng()) * (last ? 1.3 : 1) / rate;
          var amp = stressed ? 1 : 0.7 * (0.85 + 0.3 * rng());
          queue.push(seg_(dur, last ? amp * 0.85 : amp, 0, scaled(V), f, 0, 0, true));
          if (rng() < 0.28) coda(f);
          idx++;
        }
        if (w < words - 1 && rng() < 0.35) queue.push(seg_((35 + 55 * rng()) / rate, 0, 0, null, 0));
      }
      queue.push(seg_((260 + 420 * rng()) / Math.sqrt(rate), 0, 0, null, 0));
    }

    function nextSeg() {
      if (!queue.length && talking) planPhrase();
      seg = queue.length ? queue.shift() : SIL;
      segLen = seg.len;
      segPos = 0;
      if (seg.F) { T1 = seg.F[0]; T2 = seg.F[1]; T3 = seg.F[2]; }
      if (seg.f0) f0T = seg.f0;
      if (seg.nc) { nC = seg.nc; nBw = seg.nbw; }
    }

    function updateCoefs() {
      var r, th;
      r = Math.exp(-Math.PI * 80 / FS); th = 2 * Math.PI * F1 / FS;
      b1 = 2 * r * Math.cos(th); c1 = -r * r; a1 = 1 - b1 - c1;
      r = Math.exp(-Math.PI * 100 / FS); th = 2 * Math.PI * F2 / FS;
      b2 = 2 * r * Math.cos(th); c2 = -r * r; a2 = 1 - b2 - c2;
      r = Math.exp(-Math.PI * 150 / FS); th = 2 * Math.PI * F3 / FS;
      b3 = 2 * r * Math.cos(th); c3 = -r * r; a3 = 1 - b3 - c3;
      r = Math.exp(-Math.PI * 250 / FS); th = 2 * Math.PI * 3300 * FSC / FS;
      b4 = 2 * r * Math.cos(th); c4 = -r * r; a4 = 1 - b4 - c4;
      r = Math.exp(-Math.PI * nBw / FS); th = 2 * Math.PI * Math.min(nC, FS * 0.47) / FS;
      nb = 2 * r * Math.cos(th); nc = -r * r; na = (1 - r) * 2 * Math.sin(th);
    }

    function setTalking(on) {
      on = !!on;
      if (on === talking) return;
      talking = on;
      queue.length = 0;
      if (!on) {
        // Let the current sound ring out briefly; the gate fades the rest.
        if (seg && segLen - segPos > 1300) segLen = segPos + 1300;
      } else if (seg && seg.v === 0 && seg.n === 0) {
        segLen = Math.min(segLen, segPos + 480);
      }
    }

    function sample() {
      if (stopAt >= 0 && clock >= stopAt) { stopAt = -1; setTalking(false); }
      clock++;
      if (segPos >= segLen) nextSeg();
      segPos++;
      var u = segPos / segLen;
      var vT = seg.v;
      if (seg.shape) vT *= u < 0.2 ? 0.6 + 2 * u : (u > 0.7 ? 1 - (u - 0.7) * 1.3 : 1);
      vA += (vT - vA) * kV;
      nA += (seg.n - nA) * kN;
      f0 += (f0T - f0) * kP;
      F1 += (T1 - F1) * kF; F2 += (T2 - F2) * kF; F3 += (T3 - F3) * kF;
      var gT = talking ? 1 : 0;
      gate += (gT - gate) * (gT > gate ? kGa : kGr);
      if ((coefTick++ & 31) === 0) updateCoefs();
      var fr = f0 * (1 + 0.008 * jit);
      phase += fr / FS;
      if (phase >= 1) { phase -= 1; jit = jit * 0.6 + white() * 0.4; }
      var g = phase < 0.4 ? 0.5 * (1 - Math.cos(Math.PI * phase / 0.4))
        : (phase < 0.56 ? Math.cos(Math.PI * 0.5 * (phase - 0.4) / 0.16) : 0);
      var src = (g - gPrev) * (FS / fr) * 0.1;
      gPrev = g;
      var x = src * vA + white() * 0.015 * vA, y;
      y = a1 * x + b1 * y11 + c1 * y12; y12 = y11; y11 = y; x = y;
      y = a2 * x + b2 * y21 + c2 * y22; y22 = y21; y21 = y; x = y;
      y = a3 * x + b3 * y31 + c3 * y32; y32 = y31; y31 = y; x = y;
      y = a4 * x + b4 * y41 + c4 * y42; y42 = y41; y41 = y; x = y;
      var nz = na * white() + nb * ny1 + nc * ny2;
      ny2 = ny1; ny1 = nz;
      room = room * 0.7 + white() * 0.3;
      var out = (x * VOICE_GAIN + nz * nA * FRIC_GAIN) * gate + room * ROOM;
      return out > 1 ? 1 : (out < -1 ? -1 : out);
    }

    nextSeg();
    updateCoefs();

    return {
      sampleRate: FS,
      read: function (n) {
        if (buf.length < n) buf = new Float32Array(n);
        for (var i = 0; i < n; i++) buf[i] = sample();
        return buf.length === n ? buf : buf.subarray(0, n);
      },
      setTalking: function (on) { stopAt = -1; setTalking(on); },
      speak: function (durationMs) {
        setTalking(true);
        stopAt = clock + Math.max(0, Math.round((+durationMs || 0) * FS / 1000));
      },
      isTalking: function () { return talking; },
      close: function () {}
    };
  }

  // Microphone input as a 16 kHz mono Source. Call it from a user gesture;
  // `close()` releases the device.
  function Microphone() {
    var md = navigator.mediaDevices;
    if (!md || !md.getUserMedia) return Promise.reject(new Error('Microphone access is not available in this browser.'));
    var AC = window.AudioContext || window.webkitAudioContext;
    if (!AC) return Promise.reject(new Error('Web Audio is not available in this browser.'));
    // Create and resume the context while the user gesture is still active;
    // some browsers refuse to start audio after the permission prompt.
    var ac = new AC();
    if (ac.resume) ac.resume().catch(function () {});
    return md.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true } })
      .catch(function (err) {
        if (ac.close) ac.close().catch(function () {});
        throw err;
      })
      .then(function (stream) {
        var RING = 1 << 15, MASK = RING - 1, ring = new Float32Array(RING), w = 0, r = 0, primed = false;
        var step = ac.sampleRate / SAMPLE_RATE, ph = 1, prev = 0, closed = false;
        var out = new Float32Array(TICK_SAMPLES);
        function push(block) {
          for (var i = 0; i < block.length; i++) {
            var cur = block[i];
            while (ph <= 1) { ring[w & MASK] = prev + (cur - prev) * ph; w++; ph += step; }
            ph -= 1;
            prev = cur;
          }
        }
        var input = ac.createMediaStreamSource(stream), last = input, nodes = [input];
        if (ac.sampleRate > SAMPLE_RATE) {
          // Fourth-order Butterworth low-pass ahead of the decimation.
          [0.5412, 1.3066].forEach(function (q) {
            var lp = ac.createBiquadFilter();
            lp.type = 'lowpass';
            lp.frequency.value = 7000;
            lp.Q.value = q;
            last.connect(lp);
            last = lp;
            nodes.push(lp);
          });
        }
        var workletCode =
          'class FonoCapture extends AudioWorkletProcessor{constructor(){super();this.b=new Float32Array(1024);this.n=0}' +
          'process(inputs){var c=inputs[0]&&inputs[0][0];if(c){for(var i=0;i<c.length;i++){this.b[this.n++]=c[i];' +
          'if(this.n===this.b.length){this.port.postMessage(this.b.slice(0));this.n=0}}}return true}}' +
          'registerProcessor("fono-capture",FonoCapture);';
        var capture;
        if (ac.audioWorklet && typeof AudioWorkletNode !== 'undefined') {
          var url = URL.createObjectURL(new Blob([workletCode], { type: 'application/javascript' }));
          capture = ac.audioWorklet.addModule(url).then(function () {
            URL.revokeObjectURL(url);
            var node = new AudioWorkletNode(ac, 'fono-capture', { numberOfInputs: 1, numberOfOutputs: 1, outputChannelCount: [1] });
            node.port.onmessage = function (e) { if (!closed) push(e.data); };
            return node;
          });
        } else {
          capture = Promise.reject(new Error('no AudioWorklet'));
        }
        return capture.catch(function () {
          var sp = ac.createScriptProcessor(2048, 1, 1);
          sp.onaudioprocess = function (e) { if (!closed) push(e.inputBuffer.getChannelData(0)); };
          return sp;
        }).then(function (node) {
          last.connect(node);
          var mute = ac.createGain();
          mute.gain.value = 0;
          node.connect(mute);
          mute.connect(ac.destination);
          nodes.push(node, mute);
          var source = {
            sampleRate: SAMPLE_RATE,
            stream: stream,
            read: function (n) {
              if (out.length < n) out = new Float32Array(n);
              var avail = w - r, i = 0;
              if (!primed) {
                if (avail >= 1600) primed = true;
              }
              if (primed) {
                if (avail > 4800) { r = w - 1600; avail = 1600; }
                var k = Math.min(avail, n);
                for (; i < k; i++) out[i] = ring[(r + i) & MASK];
                r += k;
              }
              for (; i < n; i++) out[i] = 0;
              return out.length === n ? out : out.subarray(0, n);
            },
            close: function () {
              if (closed) return;
              closed = true;
              stream.getTracks().forEach(function (t) { t.stop(); });
              nodes.forEach(function (nd) { try { nd.disconnect(); } catch (e) { /* already disconnected */ } });
              if (ac.close) ac.close().catch(function () {});
            }
          };
          return ac.resume().then(function () { return source; }, function () { return source; });
        });
      });
  }

  // Lets several overlays draw the same stream: each tap is its own Source
  // and sees the same samples. A tap that falls more than two reads behind
  // (for example while another overlay warms up) skips to the newest audio,
  // so every tap follows setTalking() on the shared voice within one tick.
  function split(source) {
    var CAP = 1 << 16, MASK = CAP - 1, ring = new Float32Array(CAP), produced = 0;
    function fill(upTo) {
      while (produced < upTo) {
        var n = Math.min(upTo - produced, 2048);
        var chunk = source && source.read ? source.read(n) : null;
        for (var i = 0; i < n; i++) ring[(produced + i) & MASK] = chunk ? (+chunk[i] || 0) : 0;
        produced += n;
      }
    }
    return {
      source: source,
      tap: function () {
        var pos = -1, out = new Float32Array(TICK_SAMPLES);
        return {
          sampleRate: SAMPLE_RATE,
          read: function (n) {
            if (out.length < n) out = new Float32Array(n);
            if (pos < 0) pos = produced;
            else if (produced - pos > 2 * n) pos = Math.max(produced - n, 0);
            fill(pos + n);
            for (var i = 0; i < n; i++) out[i] = ring[(pos + i) & MASK];
            pos += n;
            return out.length === n ? out : out.subarray(0, n);
          },
          close: function () {}
        };
      },
      close: function () { if (source && source.close) source.close(); }
    };
  }

  window.FonoOverlay = {
    create: create,
    styles: STYLES.map(function (s) { return { id: s.id, label: s.label, blurb: s.blurb }; }),
    states: STATE_LIST.map(function (s) { return s.id; }),
    SyntheticVoice: SyntheticVoice,
    Microphone: Microphone,
    split: split,
    panelHeight: function (style, state, textLines) { return panelHeight(style, state, textLines); },
    PANEL_WIDTH: WIN_WIDTH
  };
})();
