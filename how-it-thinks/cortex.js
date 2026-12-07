/* Cortex light bar — the engine behind the 6 × 46 cell bar on this page.

   A wordless, event-driven visualiser. It reacts to a token stream in real
   wall-clock time; it does not schedule or scrub. Feed it events:
     panel.prefill(nTokens)
     panel.decode({ nLayer, kind, norms, experts, prob, entropy })
     panel.idle()

   Visual language
     - X (46 columns) is network depth: early layers left, late layers right.
     - A pulse sweeping left to right is one token being computed.
     - Prefill is a wide cool flood (many prompt tokens in parallel); decode is
       one crisp warm pulse per token (the autoregressive loop).
     - Dense rows form an equalizer: a taller, brighter column is a layer
       working harder. MoE rows are six expert lanes: only the routed lanes
       light up.
     - Confidence reads through the pulse itself: bright and tight when the
       model is sure, wider, cooler and greyer when it is not.

   Exposes window.CortexLive = { Panel, Driver, ramp, RAMPS, COLS, ROWS, CELL, GAP }. */
(function () {
  'use strict';

  const COLS = 46, ROWS = 6, CELL = 10, GAP = 1;
  const clamp01 = (x) => (x < 0 ? 0 : x > 1 ? 1 : x);
  const lerp = (a, b, t) => a + (b - a) * t;
  function h1(n) { const s = Math.sin(n * 127.1) * 43758.5453; return s - Math.floor(s); }

  // Colour ramps: light-emitting tiles on a dark backing.
  const RAMPS = {
    cool: [ // intake, prefill, idle
      [0.00, [12, 12, 40]], [0.30, [34, 42, 150]], [0.58, [40, 130, 214]],
      [0.80, [60, 224, 214]], [1.00, [228, 252, 255]],
    ],
    warm: [ // decode, active compute (the Fono ember)
      [0.00, [26, 12, 34]], [0.28, [120, 40, 96]], [0.55, [217, 52, 47]],
      [0.80, [255, 139, 94]], [1.00, [255, 247, 236]],
    ],
  };
  function ramp(stops, t) {
    t = clamp01(t);
    for (let i = 1; i < stops.length; i++) {
      if (t <= stops[i][0]) {
        const [t0, c0] = stops[i - 1], [t1, c1] = stops[i];
        const f = (t - t0) / (t1 - t0 || 1);
        return [lerp(c0[0], c1[0], f), lerp(c0[1], c1[1], f), lerp(c0[2], c1[2], f)];
      }
    }
    return stops[stops.length - 1][1];
  }

  const colToLayer = (c, N) => Math.round((c / (COLS - 1)) * (N - 1));

  /* ------------------------------------------------------------------ Panel */
  class Panel {
    constructor(canvas, opts = {}) {
      this.canvas = canvas;
      this.ctx = canvas.getContext('2d');
      this.bright = false;
      // Brightness field, per-column mood (0 cool .. 1 warm) and entropy.
      this.field = []; for (let r = 0; r < ROWS; r++) this.field.push(new Float32Array(COLS));
      this.mood = new Float32Array(COLS);
      this.ent = new Float32Array(COLS);
      this.pulses = [];
      this.phase = 'idle';
      this.tps = 0;              // measured tokens per second, for callers
      this._lastTok = 0;
      // Running normalisation of layer norms; the first frame is left out of
      // the range so a single outlier cannot flatten the rest.
      this.held = null; this.heldExp = null; this.nLayer = 0; this.kind = 'dense';
      this.logMin = Infinity; this.logMax = -Infinity; this._sawFirst = false;
      this.onphase = opts.onphase || null;
      this.showTag = opts.showTag !== false;
      this.fixedScale = opts.scale || null;
      this.tagText = ''; this.tagUntil = 0;
      this.visible = true;       // skip drawing while scrolled out of view
      this.last = performance.now();
      this.clock = 0;
      this._raf = 0;
      this.resize();
      if (opts.animate !== false) this.play();
    }

    // The animation loop. Paused panels keep their last drawn frame.
    play() {
      if (this._raf) return;
      this.last = performance.now();
      this._raf = requestAnimationFrame(() => this.loop());
    }
    pause() { if (this._raf) cancelAnimationFrame(this._raf); this._raf = 0; }
    get playing() { return this._raf !== 0; }

    reset() {
      for (let r = 0; r < ROWS; r++) this.field[r].fill(0);
      this.mood.fill(0); this.ent.fill(0);
      this.pulses = [];
      this.held = null; this.heldExp = null;
      this.logMin = Infinity; this.logMax = -Infinity; this._sawFirst = false;
      this._lastTok = 0; this.tps = 0;
      this.setPhase('idle');
    }

    setPhase(p) {
      if (p === this.phase) return;
      this.phase = p;
      if (p === 'prefill') this.flashTag('PREFILL');
      else if (p === 'decode') this.flashTag('DECODE');
      if (this.onphase) this.onphase(p);
    }
    flashTag(txt) { if (!this.showTag) return; this.tagText = txt; this.tagUntil = this.clock + 1.1; }

    /* ---- event API ---- */
    prefill(nTokens) {
      this.setPhase('prefill');
      const amp = clamp01(Math.log((nTokens || 1) + 1) / Math.log(400));
      // A wide flood: fills every column and row, with a fast head.
      const profile = new Float32Array(COLS);
      for (let c = 0; c < COLS; c++) profile[c] = 0.72 + 0.28 * h1(c * 3.7);
      this.pulses.push({
        kind: 'prefill', born: this.clock, dur: 0.62, lastHead: -1,
        profile, moe: null, prob: 0.9, entropy: 0.25, amp: 0.7 + 0.3 * amp, moodBias: 0.35,
      });
    }

    decode(fr) {
      this.setPhase('decode');
      const N = fr.nLayer || this.nLayer || 24;
      this.nLayer = N; this.kind = fr.kind || this.kind;
      // Measure the token rate.
      const now = this.clock;
      if (this._lastTok) { const dt = now - this._lastTok; if (dt > 0) this.tps = lerp(this.tps, 1 / dt, 0.4); }
      this._lastTok = now;

      // Assemble the held state across strided frames: each frame only
      // samples some layers, so keep the last value seen for every layer.
      if (!this.held || this.held.length !== N) { this.held = new Float32Array(N); this.heldExp = new Array(N).fill(null); }
      if (fr.norms) for (let l = 0; l < N; l++) if (fr.norms[l] > 0) {
        this.held[l] = fr.norms[l];
        if (this._sawFirst) { const lv = Math.log(fr.norms[l] + 1); if (lv < this.logMin) this.logMin = lv; if (lv > this.logMax) this.logMax = lv; }
      }
      if (fr.experts) for (const ex of fr.experts) if (ex.layer >= 0 && ex.layer < N) this.heldExp[ex.layer] = ex;
      this._sawFirst = true;

      const prob = fr.prob == null ? 0.7 : clamp01(fr.prob);
      const entropy = clamp01((fr.entropy == null ? 2 : fr.entropy) / 6);

      // Per-column payload.
      const profile = new Float32Array(COLS);
      let moe = null;
      if (this.kind === 'moe') {
        moe = [];
        for (let c = 0; c < COLS; c++) {
          const ex = this.heldExp[colToLayer(c, N)];
          const lanes = [];
          if (ex && ex.ids) {
            const ids = ex.ids, ws = ex.weights || [];
            // The top three routed experts, best first, become the sparks.
            const k = Math.min(3, ids.length);
            for (let i = 0; i < k; i++) {
              const w = ws[i] != null ? ws[i] : Math.exp(-i * 0.6);
              lanes.push({ lane: ((ids[i] % ROWS) + ROWS) % ROWS, b: 0.45 + 0.55 * clamp01(w) });
            }
          }
          moe.push(lanes);
          profile[c] = lanes.length ? 1 : 0;
        }
      } else {
        for (let c = 0; c < COLS; c++) {
          const l = colToLayer(c, N);
          profile[c] = this.magnitude(this.held[l], l, N);
        }
      }
      // Faster tokens get a shorter pulse, so cadence reads as speed.
      const gap = this.tps > 0 ? 1 / this.tps : 0.3;
      const dur = clamp01((gap * 0.7 - 0.12) / 0.5) * 0.34 + 0.16; // 0.16 to 0.5 s
      this.pulses.push({
        kind: 'decode', born: this.clock, dur, lastHead: -1,
        profile, moe, prob, entropy, amp: 0.5 + 0.5 * prob, moodBias: 1,
      });
    }

    idle() { this.setPhase('idle'); }

    // A dim, breathing floor from the held state, drawn between sweeps.
    restingFloor() {
      const N = this.nLayer || 24;
      const breath = 0.8 + 0.2 * Math.sin(this.clock * 2.0);
      const AMP = 0.17;
      for (let c = 0; c < COLS; c++) {
        const l = colToLayer(c, N);
        if (this.kind === 'moe') {
          const ex = this.heldExp ? this.heldExp[l] : null;
          if (!ex || !ex.ids) continue;
          const lit = new Array(ROWS).fill(0);
          const k = Math.min(3, ex.ids.length);
          for (let i = 0; i < k; i++) lit[((ex.ids[i] % ROWS) + ROWS) % ROWS] = 1;
          for (let r = 0; r < ROWS; r++) {
            const v = (lit[r] ? AMP : 0.03) * breath;
            if (v > this.field[r][c]) this.field[r][c] = v;
          }
        } else {
          const m = this.magnitude(this.held[l], l, N);
          if (m <= 0) continue;
          for (let r = 0; r < ROWS; r++) {
            const dist = Math.abs(r - 2.5) / 2.5;
            if (m < dist * 0.72) continue;
            const v = clamp01(m * (1 - dist * 0.45)) * AMP * breath;
            if (v > this.field[r][c]) this.field[r][c] = v;
          }
        }
      }
    }

    // Layer norm to a 0..1 magnitude: log scale, running-normalised, with a
    // mild rise with depth.
    magnitude(v, l, N) {
      if (!v || v <= 0) return 0;
      const lv = Math.log(v + 1);
      let t = 0.5;
      if (isFinite(this.logMin) && this.logMax > this.logMin) t = (lv - this.logMin) / (this.logMax - this.logMin);
      const depth = N > 1 ? l / (N - 1) : 0.5;
      return Math.pow(clamp01(0.15 + 0.85 * (0.72 * clamp01(t) + 0.28 * depth)), 0.9);
    }

    /* ---- per-frame update ---- */
    loop() {
      const now = performance.now();
      let dt = (now - this.last) / 1000; this.last = now;
      if (dt > 0.1) dt = 0.1;
      this.clock += dt;
      this.update(dt);
      if (this.visible) this.draw();
      this._raf = requestAnimationFrame(() => this.loop());
    }

    update(dt) {
      // Fast decay keeps pulses crisp and the cadence legible.
      const decay = Math.exp(-dt / 0.30);
      for (let r = 0; r < ROWS; r++) for (let c = 0; c < COLS; c++) this.field[r][c] *= decay;

      const active = [];
      for (const p of this.pulses) {
        const prog = (this.clock - p.born) / p.dur;
        // The head runs slightly past the right edge so the last column ignites.
        const head = prog * (COLS - 1 + 3) - 1.5;
        const from = Math.max(0, Math.floor(p.lastHead) + 1);
        const to = Math.min(COLS - 1, Math.floor(head));
        for (let c = from; c <= to; c++) this.depositColumn(p, c);
        p.lastHead = head;
        if (prog < 1.25) active.push(p);
      }
      this.pulses = active;

      if (this.phase === 'idle' && this.pulses.length === 0) {
        // Idle breathing, so the bar is never dead.
        const b = 0.05 + 0.045 * Math.sin(this.clock * 1.4);
        for (let c = 0; c < COLS; c++) {
          const e = b * (0.5 + 0.5 * Math.sin(this.clock * 0.9 + c * 0.5));
          for (let r = 0; r < ROWS; r++) {
            const rr = 1 - Math.abs(r - 2.5) / 2.5;
            const v = e * (0.4 + 0.6 * rr) * (0.6 + 0.4 * h1(c * 2.1 + r * 5.3));
            if (v > this.field[r][c]) this.field[r][c] = v;
          }
          this.mood[c] *= 0.96;
        }
      } else if ((this.phase === 'decode' || this.phase === 'prefill') && this.held) {
        // Real traces sample only a few frames across a reply, leaving long
        // true gaps. Between sweeps, hold the last-known layer activation as a
        // dim floor instead of going black; sweeps ride over it.
        this.restingFloor();
      }
    }

    depositColumn(p, c) {
      this.mood[c] = p.moodBias >= 1 ? 1 : (p.kind === 'prefill' ? 0.45 : 1);
      this.ent[c] = p.entropy;
      const amp = p.amp;
      if (p.kind === 'prefill') {
        const m = p.profile[c] * amp;
        for (let r = 0; r < ROWS; r++) {
          const rr = 1 - Math.abs(r - 2.5) / 2.5;
          const v = m * (0.55 + 0.45 * rr);
          if (v > this.field[r][c]) this.field[r][c] = v;
        }
        return;
      }
      if (p.moe) {
        // Sparse expert lanes, with a faint ghost on the unused lanes.
        const lanes = p.moe[c];
        if (lanes && lanes.length) {
          const lit = new Array(ROWS).fill(0);
          for (const L of lanes) { const v = L.b * amp; if (v > lit[L.lane]) lit[L.lane] = v; }
          for (let r = 0; r < ROWS; r++) {
            const v = lit[r] > 0 ? lit[r] : 0.035 * amp;
            if (v > this.field[r][c]) this.field[r][c] = v;
          }
        }
        return;
      }
      // Dense equalizer: fill from the centre rows outward by magnitude.
      const m = p.profile[c];
      if (m <= 0) return;
      for (let r = 0; r < ROWS; r++) {
        const dist = Math.abs(r - 2.5) / 2.5;         // 0 at the centre, 1 at the edge
        if (m < dist * 0.72) continue;                 // low magnitude lights only the core rows
        const v = clamp01(m * (1 - dist * 0.45)) * amp;
        if (v > this.field[r][c]) this.field[r][c] = v;
      }
    }

    /* ---- rendering ---- */
    resize() {
      const dpr = Math.min(2, window.devicePixelRatio || 1);
      const gridW = COLS * CELL + (COLS + 1) * GAP;   // 507
      const gridH = ROWS * CELL + (ROWS + 1) * GAP;   // 67
      const host = this.canvas.closest('[data-panel-fit]') || this.canvas.parentElement;
      const cw = host && host.clientWidth ? host.clientWidth : gridW;
      // Fill the host, shrinking below 1:1 on narrow screens.
      const scale = this.fixedScale || Math.max(0.4, Math.min(3.4, cw / gridW));
      this.scale = scale; this.gridW = gridW; this.gridH = gridH;
      const cssW = gridW * scale, cssH = gridH * scale;
      this.canvas.style.width = cssW + 'px'; this.canvas.style.height = cssH + 'px';
      this.canvas.width = Math.round(cssW * dpr); this.canvas.height = Math.round(cssH * dpr);
      this.ctx.setTransform(dpr * scale, 0, 0, dpr * scale, 0, 0);
      // Resizing clears the canvas; a paused panel has no loop to repaint it.
      if (!this._raf) this.draw();
    }

    setBright(b) { this.bright = b; if (!this._raf) this.draw(); }

    draw() {
      const ctx = this.ctx, gw = this.gridW, gh = this.gridH;
      ctx.clearRect(0, 0, gw, gh);
      ctx.fillStyle = this.bright ? 'rgb(8,7,14)' : 'rgb(10,10,18)';
      roundRect(ctx, 0, 0, gw, gh, 7); ctx.fill();

      for (let c = 0; c < COLS; c++) {
        const rmp = this.mood[c] > 0.5 ? RAMPS.warm : RAMPS.cool;
        const e = this.ent[c];
        const x = GAP + c * (CELL + GAP);
        for (let r = 0; r < ROWS; r++) {
          const v = this.field[r][c];
          if (v < 0.02) continue;
          let col = ramp(rmp, v);
          if (e > 0.55) { // an unsure token greys out
            const g = (col[0] + col[1] + col[2]) / 3, k = (e - 0.55) * 0.55;
            col = [lerp(col[0], g, k), lerp(col[1], g, k), lerp(col[2], g, k)];
          }
          ctx.fillStyle = `rgb(${col[0] | 0},${col[1] | 0},${col[2] | 0})`;
          ctx.fillRect(x, GAP + r * (CELL + GAP), CELL, CELL);
        }
      }

      // Sweep head, in crisp cells with no blur. The head column is the layer
      // being computed right now; two trailing columns step down in fixed
      // tiers to show direction.
      const TIERS = [[0, 1.0], [-1, 0.66], [-2, 0.42]];
      for (const p of this.pulses) {
        const hc = Math.round(p.lastHead);
        const rmp = p.kind === 'prefill' ? RAMPS.cool : RAMPS.warm;
        for (const [off, b] of TIERS) {
          const c = hc + off;
          if (c < 0 || c >= COLS) continue;
          const x = GAP + c * (CELL + GAP);
          for (let r = 0; r < ROWS; r++) {
            const rr = 1 - Math.abs(r - 2.5) / 2.5;
            const v = b * (0.55 + 0.45 * rr) * p.amp;
            if (v < 0.04) continue;
            const col = ramp(rmp, v);
            ctx.fillStyle = `rgb(${col[0] | 0},${col[1] | 0},${col[2] | 0})`;
            ctx.fillRect(x, GAP + r * (CELL + GAP), CELL, CELL);
          }
        }
      }

      // Optional phase word, set vertically at the right edge; fades fast.
      if (this.showTag && this.clock < this.tagUntil && this.tagText) {
        const a = clamp01((this.tagUntil - this.clock) / 0.5);
        ctx.save();
        ctx.globalAlpha = a * 0.95;
        ctx.fillStyle = this.tagText === 'PREFILL' ? 'rgb(150,220,255)' : 'rgb(255,190,140)';
        ctx.font = '600 8px "Fono Mono", ui-monospace, monospace';
        ctx.textAlign = 'center'; ctx.textBaseline = 'middle';
        ctx.translate(gw - 8, gh / 2);
        ctx.rotate(-Math.PI / 2);
        // Letter by letter on a fixed pitch: the mono face's contextual
        // spacing otherwise opens uneven gaps at this size.
        const pitch = 5.6, x0 = -((this.tagText.length - 1) * pitch) / 2;
        for (let i = 0; i < this.tagText.length; i++) ctx.fillText(this.tagText[i], x0 + i * pitch, 0);
        ctx.restore();
      }
    }

    // Paint one representative moment of a reply and stop: the held state of
    // the whole trace with a decode sweep two-thirds of the way across. Used
    // when the reader prefers reduced motion.
    still(src) {
      this.pause();
      this.reset();
      const { nLayer, kind } = src.meta;
      const frames = src.frames;
      if (!frames.length) { this.draw(); return; }
      const asEvent = (f) => ({ nLayer, kind, norms: f.norms, experts: f.experts, prob: f.prob, entropy: f.entropy });
      // Prime the held state and normalisation with every frame.
      for (const f of frames) this.decode(asEvent(f));
      // Earlier tokens have already swept the whole bar, so the floor ahead
      // of the head is warm, as it is mid-reply.
      this.pulses = [];
      this.mood.fill(1);
      const mid = frames[Math.floor(frames.length / 2)];
      this.ent.fill(clamp01(mid.entropy / 6));
      this.decode(asEvent(mid));
      const p = this.pulses[this.pulses.length - 1];
      const step = 1 / 60;
      while (this.clock - p.born < p.dur * 0.68) { this.clock += step; this.update(step); }
      this.draw();
    }
  }

  function roundRect(ctx, x, y, w, h, r) {
    ctx.beginPath();
    ctx.moveTo(x + r, y); ctx.arcTo(x + w, y, x + w, y + h, r);
    ctx.arcTo(x + w, y + h, x, y + h, r); ctx.arcTo(x, y + h, x, y, r);
    ctx.arcTo(x, y, x + w, y, r); ctx.closePath();
  }

  /* ---------------------------------------------------------------- Driver */
  // Feeds a Panel a prefill, decode, pause cycle. Data comes from a parsed
  // trace's frames (real values) or a synthetic generator; timing comes from
  // `tps` (tokens per second), so the page can demo speeds a real run would
  // not choose.
  class Driver {
    constructor(panel) { this.panel = panel; this.running = false; this._timer = null; }

    parse(json) {
      const meta = { nLayer: json.n_layer || 24, kind: json.kind || 'dense', model: json.model || 'model',
                     totalTokens: 0, genMs: 0 };
      let prefill = 24; const frames = [];
      for (const e of json.events || []) {
        if (e.type === 'reply_begin' && e.n_layer) meta.nLayer = e.n_layer;
        else if (e.type === 'prefill') prefill = e.n_tokens || prefill;
        else if (e.type === 'frame') frames.push({
          token: e.token_index == null ? frames.length : e.token_index,
          norms: e.layer_norms || [], experts: e.experts || [],
          prob: e.token_prob == null ? 0.7 : e.token_prob,
          entropy: e.entropy_bits == null ? 2 : e.entropy_bits,
        });
        else if (e.type === 'reply_end') { meta.totalTokens = e.total_tokens || 0; meta.genMs = e.gen_ms || 0; }
      }
      frames.sort((a, b) => a.token - b.token);
      return { meta, prefill, frames };
    }

    // A parsed-trace-shaped synthetic reply, for stills before a trace loads.
    synth(mode, n) {
      const kind = mode === 'moe' ? 'moe' : 'dense', nLayer = kind === 'moe' ? 40 : 24;
      const frames = [];
      for (let i = 0; i < (n || 8); i++) {
        const f = this._synthFrame(i, nLayer, kind, {});
        frames.push({ token: i, norms: f.norms, experts: f.experts, prob: f.prob, entropy: f.entropy });
      }
      return { meta: { nLayer, kind, model: 'synthetic', totalTokens: 0, genMs: 0 }, prefill: 48, frames };
    }

    // opts: { source (parsed trace), mode, tps, tokens, overrideProb, overrideEnt, loop, grounded }
    start(opts) {
      this.stop();
      this.opts = opts;
      this.running = true;
      this._cycle();
    }
    stop() { this.running = false; if (this._timer) { clearTimeout(this._timer); this._timer = null; } }

    _cycle() {
      if (!this.running) return;
      const o = this.opts;
      const src = o.source;
      // Grounded replay plays a real trace's frames once, in order, spaced by
      // their real token_index gaps. With grounded off, frames repeat on the
      // synthetic cadence instead.
      if (src && src.frames && src.frames.length && o.grounded !== false) return this._cycleGrounded();

      const nLayer = src ? src.meta.nLayer : (o.mode === 'moe' ? 40 : 24);
      const kind = src ? src.meta.kind : (o.mode === 'moe' ? 'moe' : 'dense');
      const frames = src ? src.frames : null;
      const nTok = o.tokens || (frames ? Math.max(18, Math.min(48, frames.length * 3)) : 28);
      const prefillN = src ? src.prefill : 40 + Math.floor(h1(this.panel.clock) * 60);

      this.panel.prefill(prefillN);
      let i = 0;
      const step = () => {
        if (!this.running) return;
        if (i >= nTok) {
          this.panel.idle();
          if (o.loop) this._timer = setTimeout(() => this._cycle(), 1400);
          else this.running = false;
          return;
        }
        this.panel.decode(this._frameAt(frames, i, nLayer, kind, o));
        i++;
        const jitter = 0.82 + 0.36 * h1(i * 3.3 + this.panel.clock);
        this._timer = setTimeout(step, (1000 / (o.tps || 8)) * jitter);
      };
      this._timer = setTimeout(step, 640);
    }

    _cycleGrounded() {
      const o = this.opts, src = o.source;
      const nLayer = src.meta.nLayer, kind = src.meta.kind, frames = src.frames;
      // Seconds per token come from the speed control; the real token_index
      // gaps set the relative rhythm, clamped so clusters stay legible and big
      // jumps do not leave the bar dead.
      const secPerTok = 1 / (o.tps || 8);
      const MIN_GAP = 0.30, MAX_GAP = 1.7;

      this.panel.prefill(src.prefill);
      let i = 0;
      const step = () => {
        if (!this.running) return;
        if (i >= frames.length) {           // the reply is over; frames never loop
          this.panel.idle();
          if (o.loop) this._timer = setTimeout(() => this._cycle(), 1500);
          else this.running = false;
          return;
        }
        const f = frames[i];
        this.panel.decode({
          nLayer, kind, norms: f.norms, experts: f.experts,
          prob: o.overrideProb != null ? o.overrideProb : f.prob,
          entropy: o.overrideEnt != null ? o.overrideEnt * 6 : f.entropy,
        });
        let delay = 0.55;
        if (i + 1 < frames.length) {
          const dTok = Math.max(1, frames[i + 1].token - f.token);
          delay = Math.min(MAX_GAP, Math.max(MIN_GAP, dTok * secPerTok));
        }
        i++;
        this._timer = setTimeout(step, delay * 1000);
      };
      this._timer = setTimeout(step, 640);
    }

    _frameAt(frames, i, nLayer, kind, o) {
      if (frames && frames.length) {
        const f = frames[i % frames.length];
        return {
          nLayer, kind, norms: f.norms, experts: f.experts,
          prob: o.overrideProb != null ? o.overrideProb : f.prob,
          entropy: o.overrideEnt != null ? o.overrideEnt * 6 : f.entropy,
        };
      }
      return this._synthFrame(i, nLayer, kind, o);
    }

    _synthFrame(i, nLayer, kind, o) {
      const stride = 4, phase = i % stride;
      const norms = new Array(nLayer).fill(0);
      for (let l = phase; l < nLayer; l += stride) {
        const depth = l / (nLayer - 1);
        norms[l] = (Math.pow(depth, 1.3) * 10 + 0.8) * (0.8 + 0.4 * h1(i * 2.1 + l));
      }
      const experts = [];
      if (kind === 'moe') for (let l = phase; l < nLayer; l += stride) {
        const ids = []; for (let k = 0; k < 8; k++) ids.push(Math.floor(h1(l * 9.1 + i * 3.7 + k * 13.3) * 128));
        experts.push({ layer: l, ids, weights: [] });
      }
      const baseEnt = o.overrideEnt != null ? o.overrideEnt * 6 : (0.6 + 1.8 * h1(i * 1.7));
      const baseProb = o.overrideProb != null ? o.overrideProb : clamp01(0.95 - baseEnt / 6 * 0.7);
      return { nLayer, kind, norms, experts, prob: baseProb, entropy: baseEnt };
    }
  }

  window.CortexLive = { Panel, Driver, ramp, RAMPS, COLS, ROWS, CELL, GAP };
})();
