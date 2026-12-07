/* How it thinks — wires the light bar to its controls, loads the captured
   traces and draws the small legend cues. Needs cortex.js first. */
(function () {
  'use strict';
  const $ = (s) => document.querySelector(s);
  const CL = window.CortexLive;
  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');

  /* ---------------------------------------------------------- legend cues */
  // Each cue is a miniature of the bar, drawn with the bar's own ramps:
  // ten columns, six rows, crisp cells.
  const CUE_COLS = 10, CUE_ROWS = 6, CC = 5, CG = 1;
  const CUE_W = CUE_COLS * (CC + CG) + CG, CUE_H = CUE_ROWS * (CC + CG) + CG;
  const centre = (r) => 1 - Math.abs(r - 2.5) / 2.5;
  const frand = (n) => { const s = Math.sin(n * 127.1) * 43758.5453; return s - Math.floor(s); };
  const grey = (c, k) => { const g = (c[0] + c[1] + c[2]) / 3; return [c[0] + (g - c[0]) * k, c[1] + (g - c[1]) * k, c[2] + (g - c[2]) * k]; };
  const CUES = {
    // Depth: signal enters at the left and builds toward the right.
    depth: (c, r) => ['cool', (0.18 + 0.8 * c / (CUE_COLS - 1)) * (0.7 + 0.3 * centre(r))],
    // One token: a bright sweep head with two trailing tiers.
    pulse: (c, r) => {
      const d = 6 - c, b = d === 0 ? 1 : d === 1 ? 0.66 : d === 2 ? 0.42 : d > 2 ? 0.12 * Math.exp(-(d - 3) / 2) : 0;
      return ['warm', b * (0.55 + 0.45 * centre(r))];
    },
    // Prefill: every column and row lit at once.
    flood: (c, r) => ['cool', (0.72 + 0.28 * frand(c * 3.7)) * 0.92 * (0.55 + 0.45 * centre(r))],
    // Dense equalizer: column height and brightness follow layer effort.
    effort: (c, r) => {
      const m = [0.35, 0.6, 0.45, 0.85, 0.55, 1, 0.7, 0.5, 0.8, 0.62][c], dist = Math.abs(r - 2.5) / 2.5;
      return ['warm', m < dist * 0.72 ? 0 : m * (1 - dist * 0.45)];
    },
    // MoE: only a few routed lanes per column, the rest dark.
    experts: (c, r) => {
      const lanes = [0, 1, 2].map((k) => Math.floor(frand(c * 7.3 + k * 2.1) * CUE_ROWS));
      return ['warm', lanes.indexOf(r) >= 0 ? 0.5 + 0.4 * frand(c + r * 3.1) : 0.035];
    },
    // Confident (left): tight, bright, warm. Reaching (right): wide, cool, grey, frayed.
    confidence: (c, r) => {
      if (c <= 3) { const b = c === 3 ? 1 : c === 2 ? 0.66 : c === 1 ? 0.42 : 0; return ['warm', b * (0.6 + 0.4 * centre(r))]; }
      if (c >= 5) { const v = (0.32 + 0.3 * frand(c * 5.1 + r * 2.3)) * (0.5 + 0.5 * centre(r)); return ['cool', frand(c * 1.7 + r * 4.9) < 0.22 ? 0 : v, 0.45]; }
      return ['cool', 0];
    },
  };
  function drawCue(cv) {
    const fn = CUES[cv.dataset.cue]; if (!fn) return;
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    cv.width = CUE_W * dpr; cv.height = CUE_H * dpr;
    const ctx = cv.getContext('2d'); ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = 'rgb(10,10,18)'; ctx.fillRect(0, 0, CUE_W, CUE_H);
    for (let c = 0; c < CUE_COLS; c++) for (let r = 0; r < CUE_ROWS; r++) {
      const [rampName, v, fray] = fn(c, r);
      if (v < 0.02) continue;
      let col = CL.ramp(CL.RAMPS[rampName], v);
      if (fray) col = grey(col, fray);
      ctx.fillStyle = `rgb(${col[0] | 0},${col[1] | 0},${col[2] | 0})`;
      ctx.fillRect(CG + c * (CC + CG), CG + r * (CC + CG), CC, CC);
    }
  }
  document.querySelectorAll('canvas[data-cue]').forEach(drawCue);

  /* ------------------------------------------------------------- the bar */
  const device = $('#device');
  const big = new CL.Panel($('#panelBig'), { onphase: onPhase, showTag: true, animate: false });
  const driver = new CL.Driver(big);
  const state = { mode: 'dense', source: null, tps: 8, manual: false, prob: 0.8, ent: 0.3, running: false, grounded: true };

  const CAPTIONS = {
    idle: 'Idle. Waiting for a prompt.',
    prefill: 'Prefill. Reading the entire prompt in one parallel pass.',
    decode: 'Decode. Generating the reply one token at a time.',
  };
  const PHASE_NAMES = { idle: 'Idle', prefill: 'Prefill', decode: 'Decode' };
  let freezeTimer = 0;
  function onPhase(p) {
    $('#roPhase').textContent = PHASE_NAMES[p] || p;
    if (CAPTIONS[p]) $('#caption').textContent = CAPTIONS[p];
    // With reduced motion, a single reply plays when asked for and then
    // settles back on a still frame instead of breathing forever.
    clearTimeout(freezeTimer);
    if (p === 'idle' && reduceMotion.matches && big.playing) {
      freezeTimer = setTimeout(() => { if (!driver.running) showStill(); }, 1600);
    }
  }
  setInterval(() => { $('#roTps').textContent = big.tps > 0.2 ? big.tps.toFixed(1) : '0'; }, 250);

  function showStill() {
    driver.stop();
    big.still(state.source || driver.synth(state.mode));
    $('#caption').textContent = CAPTIONS.decode;
  }

  // Draw only while the bar is on screen; the simulation keeps its clock.
  if ('IntersectionObserver' in window) {
    new IntersectionObserver((es) => { big.visible = es[0].isIntersecting; }).observe(device);
  }
  if ('ResizeObserver' in window) {
    // Resize on the next frame: resizing inside the callback changes the
    // observed element again and trips the observer's loop guard.
    let lastW = 0, queued = 0;
    new ResizeObserver((es) => {
      const w = Math.round(es[0].contentRect.width);
      if (w === lastW || queued) return;
      queued = requestAnimationFrame(() => { queued = 0; lastW = Math.round($('#panelFit').clientWidth); big.resize(); });
    }).observe($('#panelFit'));
  } else {
    window.addEventListener('resize', () => big.resize());
  }

  /* ------------------------------------------------------------ controls */
  const runBtn = $('#runBtn');
  function setRunning(on) {
    state.running = on;
    runBtn.dataset.state = on ? 'running' : 'stopped';
    runBtn.querySelector('.label').textContent = on ? 'Stop' : 'Run continuously';
  }
  function opts() {
    return { source: state.source, mode: state.mode, tps: state.tps, loop: state.running, grounded: state.grounded,
      overrideProb: state.manual ? state.prob : null, overrideEnt: state.manual ? state.ent : null };
  }
  function play(o) { clearTimeout(freezeTimer); big.play(); driver.start(o); }
  function restartIfRunning() { if (state.running) play(opts()); }

  runBtn.addEventListener('click', () => {
    setRunning(!state.running);
    if (state.running) play(opts());
    else { driver.stop(); big.idle(); }
  });
  $('#onceBtn').addEventListener('click', () => {
    setRunning(false);
    play({ ...opts(), loop: false });
  });

  function pressOnly(group, btn) {
    group.querySelectorAll('button').forEach((b) => b.setAttribute('aria-pressed', String(b === btn)));
  }
  function seg(el, attr, fn) {
    el.addEventListener('click', (e) => {
      const b = e.target.closest('button'); if (!b) return;
      pressOnly(el, b); fn(b.getAttribute(attr));
    });
  }

  const SYNTH_NOTES = {
    dense: 'Synthetic dense stream. Load a real trace to drive it from captured layer norms.',
    moe: 'Synthetic MoE stream: 8 experts per layer, top-3 spark per column. Load a real trace for captured routing.',
  };
  seg($('#mode'), 'data-mode', (m) => {
    state.mode = m; state.source = null; pending = null;
    pressOnly($('#traceBtns'), null);
    $('#srcNote').textContent = SYNTH_NOTES[m];
    if (state.running) play(opts());
    else if (!big.playing) showStill();
  });
  seg($('#bg'), 'data-bg', (b) => {
    const on = b === 'bright';
    big.setBright(on); device.classList.toggle('bright', on);
  });

  $('#tps').addEventListener('input', (e) => { state.tps = +e.target.value; $('#vTps').textContent = e.target.value + ' tok/s'; restartIfRunning(); });
  $('#manual').addEventListener('change', (e) => {
    state.manual = e.target.checked;
    $('#prob').disabled = !state.manual; $('#ent').disabled = !state.manual;
    $('#vProb').textContent = state.manual ? Math.round(state.prob * 100) + '%' : 'Auto';
    $('#vEnt').textContent = state.manual ? Math.round(state.ent * 100) + '%' : 'Auto';
    restartIfRunning();
  });
  $('#prob').addEventListener('input', (e) => { state.prob = +e.target.value / 100; $('#vProb').textContent = e.target.value + '%'; restartIfRunning(); });
  $('#ent').addEventListener('input', (e) => { state.ent = +e.target.value / 100; $('#vEnt').textContent = e.target.value + '%'; restartIfRunning(); });
  $('#tag').addEventListener('change', (e) => { big.showTag = e.target.checked; });
  $('#grounded').addEventListener('change', (e) => { state.grounded = e.target.checked; restartIfRunning(); });

  /* -------------------------------------------------------------- traces */
  const TRACES = {
    qwen: { url: '/how-it-thinks/traces/qwen3.5-0.8b.json', note: 'Real dense qwen, 24 layers. Sparse frames; norms grow with depth.' },
    gemma: { url: '/how-it-thinks/traces/gemma-4-e2b.json', note: 'Real dense gemma, 35 layers, norms 20 to 146. Depth reads strongly left to right.' },
    'qwen-moe': { url: '/how-it-thinks/traces/qwen36-35b-a3b.json', note: 'Real MoE qwen, 40 layers, 8 experts per layer. Top-3 spark; watch routing shuffle each token.' },
    'gemma-moe': { url: '/how-it-thinks/traces/gemma-4-26b-a4b.json', note: 'Real MoE gemma, 30 layers. Sparse expert lanes reconfigure per token.' },
  };
  const loaded = {};
  function loadTrace(key) {
    if (!loaded[key]) {
      loaded[key] = fetch(TRACES[key].url)
        .then((r) => { if (!r.ok) throw new Error(r.status); return r.json(); })
        .catch((err) => { delete loaded[key]; throw err; });
    }
    return loaded[key];
  }

  // Only the most recent request may take over the bar.
  let pending = null;
  async function selectTrace(key) {
    const btn = document.querySelector('#traceBtns button[data-trace="' + key + '"]');
    pending = key;
    pressOnly($('#traceBtns'), btn);
    if (!loaded[key]) $('#srcNote').textContent = 'Loading the trace…';
    let json = null;
    try { json = await loadTrace(key); } catch (_) { /* reported below */ }
    if (pending !== key) return;
    if (json) { applyTrace(json); $('#srcNote').textContent = TRACES[key].note; }
    else { $('#srcNote').textContent = 'Trace unavailable.'; pressOnly($('#traceBtns'), null); }
  }
  $('#traceBtns').addEventListener('click', (e) => {
    const b = e.target.closest('button'); if (b) selectTrace(b.getAttribute('data-trace'));
  });

  $('#fileBtn').addEventListener('click', () => $('#fileIn').click());
  $('#fileIn').addEventListener('change', (e) => {
    const f = e.target.files[0]; if (!f) return;
    const rd = new FileReader();
    rd.onload = () => {
      pending = null;
      try {
        applyTrace(JSON.parse(rd.result));
        pressOnly($('#traceBtns'), null);
        $('#srcNote').textContent = 'Loaded ' + f.name + '.';
      } catch (_) { $('#srcNote').textContent = 'Not valid trace JSON.'; }
    };
    rd.readAsText(f);
    e.target.value = '';
  });

  function applyTrace(json) {
    state.source = driver.parse(json);
    state.mode = state.source.meta.kind === 'moe' ? 'moe' : 'dense';
    pressOnly($('#mode'), $('#mode button[data-mode="' + state.mode + '"]'));
    refresh();
  }

  // Show the current source: animated by default, a still frame when the
  // reader prefers reduced motion and has not pressed Run.
  function refresh() {
    if (reduceMotion.matches && !state.running) { showStill(); return; }
    setRunning(true);
    play(opts());
  }

  /* ---------------------------------------------------------------- boot */
  // Never blank: start on a synthetic stream (or its still frame), then hand
  // over to the captured gemma trace as soon as it arrives.
  $('#srcNote').textContent = SYNTH_NOTES.dense;
  refresh();
  selectTrace('gemma');

  // Canvas text needs the web fonts; repaint stills once they are in.
  if (document.fonts && document.fonts.ready) document.fonts.ready.then(() => { if (!big.playing) big.draw(); });
})();
