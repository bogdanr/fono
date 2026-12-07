/* How it thinks — the teaching figures. Each canvas registers a draw(ctx, t)
   function; figures animate only while on screen and paint a single
   representative frame when the reader prefers reduced motion. */
(function () {
  'use strict';
  const MONO = '"Fono Mono", ui-monospace, monospace';
  const SANS = '"Fono Sans", system-ui, sans-serif';
  const LABEL = 'rgba(150,150,162,.95)';

  /* ---------------------------------------------------------- shared bits */
  // These mirror the real bar's grid and warm ramp.
  const ROWS = 6, CELL = 10, GAP = 1;
  const WARM = [[26, 12, 34], [120, 40, 96], [217, 52, 47], [255, 139, 94], [255, 247, 236]];
  function warm(t) {
    t = t < 0 ? 0 : t > 1 ? 1 : t;
    const f = t * (WARM.length - 1), i = Math.floor(f), g = f - i;
    const x = WARM[i], y = WARM[Math.min(i + 1, WARM.length - 1)];
    return 'rgb(' + ((x[0] + (y[0] - x[0]) * g) | 0) + ',' + ((x[1] + (y[1] - x[1]) * g) | 0) + ',' + ((x[2] + (y[2] - x[2]) * g) | 0) + ')';
  }
  function frand(n) { const s = Math.sin(n * 127.1) * 43758.5453; return s - Math.floor(s); }
  function smooth(a, b, x) { x = (x - a) / (b - a); x = x < 0 ? 0 : x > 1 ? 1 : x; return x * x * (3 - 2 * x); }
  // Trapezoid envelope: rises a..b, holds b..c, falls c..d.
  function env(x, a, b, c, d) { if (x <= a || x >= d) return 0; if (x < b) return smooth(a, b, x); if (x > c) return 1 - smooth(c, d, x); return 1; }
  function clamp01(x) { return x < 0 ? 0 : x > 1 ? 1 : x; }
  function rr(ctx, x, y, w, h, r) { ctx.beginPath(); ctx.moveTo(x + r, y); ctx.arcTo(x + w, y, x + w, y + h, r); ctx.arcTo(x + w, y + h, x, y + h, r); ctx.arcTo(x, y + h, x, y, r); ctx.arcTo(x, y, x + w, y, r); ctx.closePath(); }

  /* ------------------------------------------ one layer, two acts, one clock */
  // The cursor advances one token per cycle. Act one (attention): arcs re-fan
  // from the new cursor position and pulses of signal travel along them into
  // the cursor. Act two (feed-forward): the gathered signal expands into a
  // wide hidden layer where only some units fire, then projects back down.
  const AW = 320, AH = 128, CYCA = 3.6;
  const ATOKS = ['the', 'cat', 'sat', 'on', 'the', 'mat'];
  // Seven slots: six written tokens plus the cursor, the one being written.
  const ABW = 40, AGAP = 4, AX0 = 8, ABY = 96, ABH = 24;
  const acx = (i) => AX0 + i * (ABW + AGAP) + ABW / 2;
  function aphase(t) { const e = Math.floor(t / CYCA); return { epoch: e, lt: t / CYCA - e, cur: 2 + (e % 5) }; }
  function aw(j, cur) { const w = frand(j * 7.7 + cur * 3.1); return 0.15 + 0.85 * w * w; } // attention weight, token j to the cursor
  function qbez(x0, y0, cx1, cy1, x1, y1, u) { const v = 1 - u; return [v * v * x0 + 2 * v * u * cx1 + u * u * x1, v * v * y0 + 2 * v * u * cy1 + u * u * y1]; }

  function drawAttn(ctx, t) {
    t += CYCA * 4.30; // the first painted frame lands mid-fan on the full sentence
    ctx.clearRect(0, 0, AW, AH);
    const ph = aphase(t), cur = ph.cur, lt = ph.lt;
    const aG = 0.30 + 0.70 * env(lt, 0.02, 0.12, 0.40, 0.56); // a floor keeps the fan visible between pulses
    const curG = env(lt, 0.30, 0.44, 0.60, 0.80);             // the cursor charges up as signal arrives
    const ty = ABY - 3, apex = 16;
    for (let j = 0; j < cur; j++) {
      const w = aw(j, cur), mx = (acx(j) + acx(cur)) / 2;
      ctx.strokeStyle = 'rgba(255,139,94,' + (0.08 + 0.6 * w * aG) + ')';
      ctx.lineWidth = 0.8 + 2.0 * w;
      ctx.beginPath(); ctx.moveTo(acx(cur), ty); ctx.quadraticCurveTo(mx, apex, acx(j), ty); ctx.stroke();
      // Signal travels from the earlier token into the cursor.
      const d = 0.05 * (cur - 1 - j), u = smooth(0.10 + d, 0.36 + d, lt);
      if (u > 0 && u < 1 && w > 0.3) {
        const pp = qbez(acx(j), ty, mx, apex, acx(cur), ty, u);
        ctx.fillStyle = 'rgba(255,210,170,' + (0.85 * aG) + ')';
        ctx.beginPath(); ctx.arc(pp[0], pp[1], 1.6 + 2.2 * w, 0, 6.2832); ctx.fill();
      }
    }
    ctx.font = '500 12px ' + MONO; ctx.textAlign = 'center'; ctx.textBaseline = 'middle';
    for (let k = 0; k <= cur; k++) {
      const x = AX0 + k * (ABW + AGAP), isCur = k === cur, w2 = isCur ? 0 : aw(k, cur);
      if (isCur) {
        ctx.fillStyle = 'rgba(217,52,47,' + (0.12 + 0.22 * curG) + ')'; ctx.fillRect(x, ABY, ABW, ABH);
        ctx.strokeStyle = 'rgba(217,52,47,.9)'; ctx.lineWidth = 1; ctx.strokeRect(x + 0.5, ABY + 0.5, ABW - 1, ABH - 1);
        ctx.fillStyle = 'rgba(255,139,94,' + (0.6 + 0.4 * curG) + ')'; ctx.fillRect(x + 6, ABY + ABH - 8, ABW - 12, 3);
      } else {
        ctx.fillStyle = 'rgba(255,255,255,.045)'; ctx.fillRect(x, ABY, ABW, ABH);
        ctx.strokeStyle = 'rgba(170,160,200,' + (0.18 + 0.6 * w2 * aG) + ')'; ctx.lineWidth = 1; ctx.strokeRect(x + 0.5, ABY + 0.5, ABW - 1, ABH - 1);
        ctx.fillStyle = 'rgba(190,183,212,' + (0.55 + 0.4 * w2 * aG) + ')'; ctx.fillText(ATOKS[k], x + ABW / 2, ABY + ABH / 2 + 1);
      }
    }
  }

  const FW = 320, FH = 128, FCX = [44, 160, 276];
  function fys(n, top, bot) { const a = []; for (let k = 0; k < n; k++) a.push(top + (bot - top) * (n === 1 ? 0.5 : k / (n - 1))); return a; }
  const FIY = fys(4, 24, 88), FHY = fys(12, 8, 94), FOY = fys(4, 24, 88);
  const hidOn = (epoch, i) => frand(i * 5.3 + epoch * 11.7) < 0.34; // roughly a third of the wide layer fires
  function fdot(ctx, x, y, r, v, dead) { ctx.fillStyle = dead ? 'rgba(70,64,100,.5)' : warm(0.25 + 0.65 * v); ctx.beginPath(); ctx.arc(x, y, r, 0, 6.2832); ctx.fill(); }

  function drawFFN(ctx, t) {
    t += CYCA * 4.30; // same offset as drawAttn so the two acts stay in sequence
    ctx.clearRect(0, 0, FW, FH);
    const ph = aphase(t), lt = ph.lt, epoch = ph.epoch;
    const inG = env(lt, 0.50, 0.58, 0.66, 0.76);   // act two begins after attention hands off
    const hidG = env(lt, 0.60, 0.70, 0.80, 0.90);
    const outG = env(lt, 0.76, 0.85, 0.94, 1.0);
    for (let i = 0; i < 4; i++) for (let j = 0; j < 12; j++) {
      const on = hidOn(epoch, j);
      ctx.strokeStyle = 'rgba(160,150,190,' + (0.07 + (on ? 0.30 * hidG : 0.02)) + ')'; ctx.lineWidth = on ? 0.9 : 0.5;
      ctx.beginPath(); ctx.moveTo(FCX[0], FIY[i]); ctx.lineTo(FCX[1], FHY[j]); ctx.stroke();
    }
    for (let j = 0; j < 12; j++) for (let i = 0; i < 4; i++) {
      const on = hidOn(epoch, j);
      ctx.strokeStyle = 'rgba(160,150,190,' + (0.07 + (on ? 0.30 * outG : 0.02)) + ')'; ctx.lineWidth = on ? 0.9 : 0.5;
      ctx.beginPath(); ctx.moveTo(FCX[1], FHY[j]); ctx.lineTo(FCX[2], FOY[i]); ctx.stroke();
    }
    for (let i = 0; i < 4; i++) fdot(ctx, FCX[0], FIY[i], 4.5, 0.35 + 0.65 * inG, false);
    for (let j = 0; j < 12; j++) { const on = hidOn(epoch, j); fdot(ctx, FCX[1], FHY[j], 3.2, on ? 0.30 + 0.70 * hidG : 0, !on); }
    for (let i = 0; i < 4; i++) fdot(ctx, FCX[2], FOY[i], 4.5, 0.28 + 0.72 * outG, false);
    // The middle label takes two lines so the three never touch.
    ctx.font = '500 12px ' + SANS; ctx.textAlign = 'center'; ctx.textBaseline = 'alphabetic'; ctx.fillStyle = LABEL;
    ctx.fillText('in', FCX[0], FH - 17); ctx.fillText('back down', FCX[2], FH - 17);
    ctx.fillText('much wider ·', FCX[1], FH - 17); ctx.fillText('only some fire', FCX[1], FH - 2);
  }

  /* ------------------------ one trip up the stack is one sweep across the bar */
  // Two layouts: side by side on wide screens, stacked on narrow ones so the
  // labels stay readable.
  const NL = 8, SCHH = 10, SCHG = 3, STW = 140, BCOLS = 16, CYCS = 3.4;
  const BAR_W = BCOLS * (CELL + GAP) - GAP;
  const STACK_WIDE = {
    w: 600, h: 172, STX: 88, STBOT: 148, BX: 404, BYT: 76,
    stackTitle: [18, 12, 'left'], barTitle: [404, 62, 'left'],
    link: { x0: 252, y0: 109, x1: 386, y1: 109, lx: 319, ly: 99, la: 'center' },
  };
  const STACK_TALL = {
    w: 360, h: 330, STX: 180, STBOT: 150, BX: Math.round(180 - BAR_W / 2), BYT: 250,
    stackTitle: [180, 12, 'center'], barTitle: [180, 236, 'center'],
    link: { x0: 180, y0: 180, x1: 180, y1: 218, lx: 190, ly: 199, la: 'left' },
  };
  function drawStack(ctx, t, L) {
    t += CYCS * 0.45; // the first painted frame lands mid-climb
    const STX = L.STX, STBOT = L.STBOT, BX = L.BX, BYT = L.BYT;
    const chipY = (k) => STBOT - k * (SCHH + SCHG);
    ctx.clearRect(0, 0, L.w, L.h);
    const e = Math.floor(t / CYCS), lt = t / CYCS - e;
    const q = smooth(0.06, 0.80, lt);                // the climb
    const kf = q * NL;
    const doneG = env(lt, 0.80, 0.86, 0.96, 1.0);    // the next-word odds pop out the top
    ctx.textBaseline = 'middle';
    ctx.font = '500 12px ' + SANS; ctx.fillStyle = LABEL;
    ctx.textAlign = L.stackTitle[2]; ctx.fillText('The stack: the same block, dozens deep', L.stackTitle[0], L.stackTitle[1]);
    ctx.textAlign = L.barTitle[2]; ctx.fillText('The bar: one column per layer', L.barTitle[0], L.barTitle[1]);
    // The residual stream: the running state the layers keep correcting.
    const dtop = chipY(NL - 1) - 8, dbot = STBOT + SCHH + 8;
    const dy = dbot - q * (dbot - dtop);
    ctx.strokeStyle = 'rgba(255,139,94,.30)'; ctx.lineWidth = 2;
    ctx.beginPath(); ctx.moveTo(STX, dbot); ctx.lineTo(STX, dy); ctx.stroke();
    for (let k = 0; k < NL; k++) {
      const y = chipY(k), f = kf - k;
      const flash = f > 0 && f < 1.6 ? Math.exp(-(f - 0.5) * (f - 0.5) / 0.16) : 0;
      const g = Math.max(flash, k + 1 < kf ? 0.26 : 0);
      const mix = k / (NL - 1);                      // cool early layers, warm deep ones
      const cr = (40 + 215 * mix) | 0, cg = (130 + 9 * mix) | 0, cb = (214 - 120 * mix) | 0;
      ctx.fillStyle = 'rgba(' + cr + ',' + cg + ',' + cb + ',' + (0.05 + 0.5 * g) + ')';
      ctx.strokeStyle = 'rgba(' + cr + ',' + cg + ',' + cb + ',' + (0.25 + 0.65 * g) + ')'; ctx.lineWidth = 1;
      rr(ctx, STX - STW / 2, y, STW, SCHH, 3); ctx.fill(); ctx.stroke();
      // Name the layer being computed beside its chip, too small to hold it.
      if (flash > 0.3) {
        ctx.fillStyle = 'rgba(255,200,160,' + Math.min(1, flash) + ')'; ctx.font = '500 11px ' + SANS; ctx.textAlign = 'left';
        ctx.fillText('attn · ffn', STX + STW / 2 + 8, y + SCHH / 2 + 0.5);
      }
    }
    // The token, climbing the stack.
    if (q > 0.01 && q < 0.99) { ctx.fillStyle = 'rgba(255,210,170,.95)'; ctx.beginPath(); ctx.arc(STX, dy, 3.4, 0, 6.2832); ctx.fill(); }
    // The next-word odds out of the top.
    if (doneG > 0.02) {
      const bws = [0.25, 0.9, 0.4, 0.15, 0.55], bx0 = STX - 30;
      for (let b = 0; b < 5; b++) {
        const bh = 4 + 16 * bws[b] * doneG;
        ctx.fillStyle = b === 1 ? 'rgba(255,139,94,' + (0.9 * doneG) + ')' : 'rgba(120,110,160,' + (0.55 * doneG) + ')';
        ctx.fillRect(bx0 + b * 13, dtop - 2 - bh, 9, bh);
      }
      ctx.font = '500 12px ' + SANS; ctx.textAlign = 'left';
      ctx.fillStyle = 'rgba(150,150,162,' + doneG + ')'; ctx.fillText('next-word odds', STX + 44, dtop - 12);
    }
    // The link: the same trip, drawn the way the bar draws it.
    const k = L.link, ang = Math.atan2(k.y1 - k.y0, k.x1 - k.x0);
    ctx.strokeStyle = 'rgba(255,139,94,' + (0.25 + 0.5 * q) + ')'; ctx.lineWidth = 1.2;
    ctx.beginPath(); ctx.moveTo(k.x0, k.y0); ctx.lineTo(k.x1, k.y1); ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(k.x1 - 7 * Math.cos(ang - 0.6), k.y1 - 7 * Math.sin(ang - 0.6));
    ctx.lineTo(k.x1, k.y1);
    ctx.lineTo(k.x1 - 7 * Math.cos(ang + 0.6), k.y1 - 7 * Math.sin(ang + 0.6));
    ctx.stroke();
    ctx.font = '500 12px ' + SANS; ctx.fillStyle = LABEL; ctx.textAlign = k.la; ctx.fillText('same trip', k.lx, k.ly);
    // The bar: the sweep head is the layer being computed right now.
    const headC = kf / NL * BCOLS;
    for (let c = 0; c < BCOLS; c++) {
      const x = BX + c * (CELL + GAP);
      const prof = 0.35 + 0.65 * frand(c * 3.7 + e * 1.13);
      const dd = headC - c;
      for (let r = 0; r < ROWS; r++) {
        const y = BYT + r * (CELL + GAP);
        if (dd < 0) { ctx.fillStyle = '#0f0e1c'; ctx.fillRect(x, y, CELL, CELL); continue; }
        const front = dd < 2.5 ? 1 - dd / 2.5 : 0;
        const glow = Math.max(front, 0.5 * Math.exp(-dd / 6)); // bright head, warm afterglow
        const rw = 1 - Math.abs(r - 2.5) / 2.5;
        ctx.fillStyle = warm(clamp01(prof * (0.30 + 0.70 * rw) * glow + 0.08));
        ctx.fillRect(x, y, CELL, CELL);
      }
    }
  }

  /* ---------------------------------------- dense and MoE feed-forward stage */
  // A dense layer is one feed-forward network: every row works, so the six
  // rows read as a centre-weighted equalizer of per-layer effort. An MoE layer
  // adds a router that lights only a few of the six expert lanes per token;
  // the rest stay dark. A compute front sweeps left to right.
  const COLS = 20, PW = 360, PH = 90, MIDY = 45, TOP = 12;
  const TOKX = 18, ROUTX = 60, GX = 96, OUTX = 337, CYCLE = 1.6;
  const CHIP_W = 28, CHIP_H = 18, ROUT_W = 40, ROUT_H = 34;
  const rowY = (r) => TOP + r * (CELL + GAP);
  // At most three of six lanes, distinct, deterministic per token.
  function pickLanes(epoch) { const l = [0, 1, 2, 3, 4, 5], o = []; for (let k = 0; k < 3; k++) { const idx = Math.floor(frand(epoch * 7.3 + k * 2.1) * l.length) % l.length; o.push(l.splice(idx, 1)[0]); } return o; }
  function chip(ctx, cx, label, glow, rgb) {
    const g = clamp01(glow);
    ctx.fillStyle = 'rgba(' + rgb[0] + ',' + rgb[1] + ',' + rgb[2] + ',' + (0.22 + 0.72 * g) + ')'; rr(ctx, cx - CHIP_W / 2, MIDY - CHIP_H / 2, CHIP_W, CHIP_H, 3); ctx.fill();
    ctx.fillStyle = 'rgba(11,10,18,.95)'; ctx.font = '600 11px ' + MONO; ctx.textAlign = 'center'; ctx.textBaseline = 'middle'; ctx.fillText(label, cx, MIDY + 0.5);
  }

  function drawLayer(ctx, t, moe) {
    ctx.clearRect(0, 0, PW, PH);
    const epoch = Math.floor(t / CYCLE), lt = (t / CYCLE) - epoch;
    const picks = moe ? pickLanes(epoch) : null;
    const tokG = env(lt, 0.0, 0.12, 0.24, 0.46);
    const routeG = moe ? env(lt, 0.10, 0.22, 0.42, 0.62) : 0;
    const outG = env(lt, 0.74, 0.90, 1.0, 1.0);
    const head = lt * (COLS + 4) - 2;
    chip(ctx, TOKX, 'tok', 0.3 + 0.6 * tokG, [90, 200, 220]);
    if (moe) {
      ctx.lineWidth = 1; ctx.strokeStyle = 'rgba(53,224,208,' + (0.5 + 0.4 * routeG) + ')'; rr(ctx, ROUTX - ROUT_W / 2, MIDY - ROUT_H / 2, ROUT_W, ROUT_H, 5); ctx.stroke();
      ctx.fillStyle = 'rgba(53,224,208,.95)'; ctx.font = '600 11px ' + SANS; ctx.textAlign = 'center'; ctx.textBaseline = 'middle'; ctx.fillText('router', ROUTX, MIDY + 0.5);
      for (let i = 0; i < picks.length; i++) {
        const ly = rowY(picks[i]) + CELL / 2;
        ctx.strokeStyle = 'rgba(255,139,94,' + (0.25 + 0.6 * routeG) + ')'; ctx.lineWidth = 1.3;
        ctx.beginPath(); ctx.moveTo(ROUTX + ROUT_W / 2, MIDY); ctx.lineTo(GX - 3, ly); ctx.stroke();
      }
    } else {
      for (let r = 0; r < ROWS; r++) {
        const ly = rowY(r) + CELL / 2;
        ctx.strokeStyle = 'rgba(255,139,94,' + (0.10 + 0.4 * tokG) + ')'; ctx.lineWidth = 1;
        ctx.beginPath(); ctx.moveTo(TOKX + CHIP_W / 2, MIDY); ctx.lineTo(GX - 3, ly); ctx.stroke();
      }
    }
    for (let c = 0; c < COLS; c++) {
      const x = GX + c * (CELL + GAP);
      const prof = 0.35 + 0.65 * frand(c * 3.7 + epoch * 1.13); // per-layer effort varies column to column
      const dd = Math.abs(c - head), front = dd < 3.2 ? 1 - dd / 3.2 : 0;
      for (let r = 0; r < ROWS; r++) {
        const y = rowY(r);
        if (moe && picks.indexOf(r) < 0) { ctx.fillStyle = '#0f0e1c'; ctx.fillRect(x, y, CELL, CELL); continue; }
        const tex = 0.55 + 0.45 * Math.abs(Math.sin(t * 2.4 + c * 2.1 + r * 5.3)); // per-cell shimmer, never uniform
        let v;
        if (moe) v = prof * (0.5 + 0.5 * front) * tex;  // a lane spark, brighter at the front
        else { const rw = 1 - Math.abs(r - 2.5) / 2.5; v = prof * (0.28 + 0.72 * rw) * (0.55 + 0.45 * front) * tex; }
        ctx.fillStyle = warm(0.10 + 0.9 * clamp01(v));    // a small floor keeps an active lane alive
        ctx.fillRect(x, y, CELL, CELL);
      }
    }
    chip(ctx, OUTX, 'out', 0.28 + 0.6 * outG, [255, 150, 110]);
  }

  /* ----------------------------------------------------------- the registry */
  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  const dprOf = () => Math.min(2, window.devicePixelRatio || 1);
  const panels = [];
  // layout(cssWidth) returns the logical size (and anything else draw needs).
  function reg(id, layout, draw, seedT) {
    const cv = document.getElementById(id); if (!cv) return;
    const p = { cv, ctx: cv.getContext('2d'), layout, draw, fig: cv.closest('figure'), on: false, t: seedT || 0, L: null, cssW: 0 };
    size(p);
    panels.push(p);
  }
  // Size the backing store to the displayed width so every figure is crisp.
  function size(p) {
    const cssW = p.cv.clientWidth || p.layout(0).w;
    p.cssW = cssW;
    p.L = p.layout(cssW);
    const dpr = dprOf(), k = cssW / p.L.w;
    p.cv.width = Math.round(cssW * dpr); p.cv.height = Math.round(p.L.h * k * dpr);
    p.ctx.setTransform(dpr * k, 0, 0, dpr * k, 0, 0);
    paint(p, p.t);
  }
  function paint(p, t) { p.t = t; p.draw(p.ctx, t, p.L); }

  const fixed = (w, h) => () => ({ w, h });
  reg('afAttn', fixed(AW, AH), drawAttn, 0);
  reg('afFFN', fixed(FW, FH), drawFFN, 0);
  reg('stackBar', (w) => (w && w < 520 ? STACK_TALL : STACK_WIDE), drawStack, 0);
  reg('dmDense', fixed(PW, PH), (c, t) => drawLayer(c, t, false), CYCLE * 0.5);
  reg('dmMoe', fixed(PW, PH), (c, t) => drawLayer(c, t, true), CYCLE * 0.5);

  if ('ResizeObserver' in window) {
    // Resize on the next frame, outside the observer callback, so the height
    // change that follows does not re-trigger it within the same frame.
    const ro = new ResizeObserver((es) => {
      es.forEach((en) => {
        const p = panels.find((x) => x.cv === en.target);
        if (p && !p.queued && Math.round(en.contentRect.width) !== Math.round(p.cssW)) {
          p.queued = requestAnimationFrame(() => { p.queued = 0; size(p); });
        }
      });
    });
    panels.forEach((p) => ro.observe(p.cv));
  }
  if (document.fonts && document.fonts.ready) document.fonts.ready.then(() => panels.forEach((p) => paint(p, p.t)));

  // Animate a figure only while it is on screen, and never when the reader
  // prefers reduced motion.
  let raf = 0;
  const t0 = performance.now();
  function tick(now) {
    raf = 0;
    const t = (now - t0) / 1000;
    let any = false;
    for (const p of panels) if (p.on) { paint(p, p.seed + t); any = true; }
    if (any) raf = requestAnimationFrame(tick);
  }
  panels.forEach((p) => { p.seed = p.t; });
  if (!reduceMotion.matches && 'IntersectionObserver' in window) {
    const io = new IntersectionObserver((es) => {
      es.forEach((en) => { panels.forEach((p) => { if (p.fig === en.target) p.on = en.isIntersecting; }); });
      if (!raf && panels.some((p) => p.on)) raf = requestAnimationFrame(tick);
    }, { threshold: 0.12 });
    new Set(panels.map((p) => p.fig)).forEach((f) => f && io.observe(f));
  }
})();
