/* Model benchmarks page: filters, the decision views and every chart.
   Reads RAW_CELLS, HOST_META, FINDINGS and THRESH from the data block at the
   end of index.html. Chart colours come from CSS custom properties; they are
   read again and every chart is redrawn when shared/site.js reports a theme
   change. */
'use strict';

// ─── Theme colours ───────────────────────────────────────────────────────────
const C = {};
const REDUCED_MOTION = matchMedia('(prefers-reduced-motion: reduce)').matches;

function readTheme() {
  const cs = getComputedStyle(document.documentElement);
  const get = (n) => cs.getPropertyValue(n).trim();
  Object.assign(C, {
    ink: get('--ink'), ink2: get('--ink-2'), ink3: get('--ink-3'),
    line: get('--line'), lineStrong: get('--line-strong'),
    bg: get('--bg'), raised: get('--bg-raised'), raised2: get('--bg-raised-2'),
    ok: get('--ok'), warn: get('--warn'), accent: get('--accent-ink'),
    blue: get('--c-blue'), teal: get('--c-teal'), amber: get('--c-amber'),
    violet: get('--c-violet'), pink: get('--c-pink'), green: get('--c-green'), slate: get('--c-slate'),
  });
}

// '#rrggbb' → 'rgba(r,g,b,a)'. Anything else is returned unchanged.
function alpha(hex, a) {
  const m = /^#([0-9a-f]{6})$/i.exec(hex || '');
  if (!m) return hex;
  const n = parseInt(m[1], 16);
  return `rgba(${n >> 16},${(n >> 8) & 255},${n & 255},${a})`;
}

function applyChartDefaults() {
  const d = Chart.defaults;
  d.font.family = getComputedStyle(document.body).fontFamily;
  d.font.size = 12;
  d.color = C.ink2;
  d.borderColor = C.line;
  d.animation.duration = REDUCED_MOTION ? 0 : 300;
  d.scale.grid.color = C.line;
  if (d.scale.border) d.scale.border.color = C.lineStrong;
  d.scale.ticks.color = C.ink3;
  const lg = d.plugins.legend.labels;
  lg.color = C.ink2; lg.usePointStyle = true; lg.boxWidth = 8; lg.boxHeight = 8; lg.padding = 14;
  const t = d.plugins.tooltip;
  t.backgroundColor = C.raised2; t.titleColor = C.ink; t.bodyColor = C.ink2;
  t.borderColor = C.lineStrong; t.borderWidth = 1; t.padding = 10; t.cornerRadius = 8;
  t.boxPadding = 4; t.usePointStyle = true;
  t.titleFont = { weight: '600' };
}

function axisTitle(text) {
  return { display: true, text, color: C.ink2, font: { size: 12, weight: '500' }, padding: { top: 6, bottom: 6 } };
}
function lineLabel(content, position) {
  return {
    display: true, content, position, color: C.ink2, backgroundColor: alpha(C.bg, 0.85),
    font: { size: 11, weight: '500' }, padding: { x: 6, y: 3 }, borderRadius: 6,
  };
}
// Horizontal dashed line for a speed limit, optionally labelled.
function gateLine(y, text, position = 'end') {
  const a = { type: 'line', yMin: y, yMax: y, borderColor: C.ok, borderWidth: 1.25, borderDash: [4, 4] };
  if (text) a.label = lineLabel(text, position);
  return a;
}

// ─── Names shown to people ───────────────────────────────────────────────────
const FAMILY_ORDER = ['tiny', 'base', 'small', 'turbo'];
const FAMILY_LABELS = { tiny: 'Tiny', base: 'Base', small: 'Small', turbo: 'Turbo' };
const MODEL_NAMES = {
  'tiny': 'Tiny', 'tiny.en': 'Tiny English', 'base': 'Base', 'base.en': 'Base English',
  'small': 'Small', 'small.en': 'Small English', 'large-v3-turbo': 'Large v3 Turbo',
};
const QUANT_NAMES = { fp16: 'Full precision', q8_0: '8-bit', q5_1: '5-bit', q5_0: '5-bit' };
const BUILD_NAMES = { cpu: 'CPU', vulkan: 'GPU' };
const KERNEL_LABEL = { 'vnni': 'VNNI', 'avx2-fallback': 'AVX2' };
const NUMBER_WORDS = ['no', 'one', 'two', 'three', 'four', 'five', 'six', 'seven', 'eight', 'nine'];
const modelName = (c) => MODEL_NAMES[c.model_base] || c.model_base;
const variantLabel = (fam, lang) => FAMILY_LABELS[fam] + (lang === 'en' ? ' EN' : '');

// GPU class per host, mirroring fono_core::HostGpu as first written in ADR 0028.
// Sourced from HOST_META[h].gpu (the `lspci` line the bench harness records):
//   * legacy     → integrated, no shaderFloat16 (pre-Xe Intel / pre-GCN3 AMD)
//   * integrated → integrated with shaderFloat16 (Xe / Xe2 / Apple Silicon / RDNA iGPU)
//   * discrete   → DISCRETE_GPU (any vendor)
// The bench data does not carry the Vulkan feature bits, so the mapping and the
// form factor are written out here.
const HOST_GPU = {
  'i7-7500u':    { label: 'Intel HD 620',      cls: 'legacy',     kind: 'Laptop' },
  'i7-8550u':    { label: 'Intel UHD 620',     cls: 'legacy',     kind: 'Laptop' },
  'i7-1255u':    { label: 'Intel Iris Xe',     cls: 'integrated', kind: 'Laptop' },
  'ultra7-258v': { label: 'Intel Arc 140V (Xe2)', cls: 'integrated', kind: 'Laptop' },
  'ryzen-5950x': { label: 'NVIDIA RTX 4090',   cls: 'discrete',   kind: 'Desktop' },
};
const HOST_GPU_LABEL = { legacy: 'Older integrated', integrated: 'Integrated', discrete: 'Discrete card' };

// "12th Gen Intel(R) Core(TM) i7-1255U" → "Intel Core i7-1255U"
function hostName(h) {
  const m = (HOST_META[h] || {}).cpu_model;
  if (!m) return h;
  return m.replace(/\((R|TM)\)/g, '').replace(/\d+th Gen /, '').replace(/ CPU @.*$/, '')
    .replace(/ \d+-Core Processor$/, '').replace(/\s+/g, ' ').trim();
}
const hostYear = (h) => String((HOST_META[h] || {}).released || '').slice(0, 4) || '?';

const HOSTS_BY_YEAR = [...new Set(RAW_CELLS.map((c) => c.host))].sort((a, b) => {
  const ya = (HOST_META[a] || {}).released || '9999';
  const yb = (HOST_META[b] || {}).released || '9999';
  return String(ya).localeCompare(String(yb));
});

const fmt1 = (v) => (v == null ? '—' : Number(v).toFixed(1));
const fmt2 = (v) => (v == null ? '—' : Number(v).toFixed(2));
const fmt3 = (v) => (v == null ? '—' : Number(v).toFixed(3));
const fmtSign = (v) => (v == null ? '—' : (v >= 0 ? '+' : '') + Number(v).toFixed(3));
// Speeds: two decimals near the 2× limit, fewer once the margin is large.
const fmtSpeed = (v) => (v == null ? '—' : v < 10 ? v.toFixed(2) : v < 100 ? v.toFixed(1) : v.toFixed(0));
const fmtPct = (f) => (f == null ? '?' : +(f * 100).toFixed(1) + '%');

// ─── Wizard rules ────────────────────────────────────────────────────────────
// A cell passes iff batch RTF ≥ 2.0, peak RSS ≤ 1024 MiB and the model's
// published English WER is not in AccuracyBucket::Inaccurate (> 15%).
// The bench harness's own three-bucket `cell.verdict` is only shown in the
// full table, as a record of the raw run.
//
// Accuracy comes from REGISTRY_WER (Open ASR Leaderboard means, mirroring
// wer_by_lang["en"] in crates/fono-stt/src/registry.rs) rather than from the
// worst fixture in the bench, because about a dozen clips is too few for
// worst-fixture gating: one bad clip flips a whole row. The wizard in
// crates/fono/src/wizard.rs uses the same published means.
//
// Values are fractions (0.09 = 9% WER), like RAW_CELLS.accuracy_en_max.
// Keep in sync with crates/fono-stt/src/registry.rs whenever wer_by_lang changes.
const REGISTRY_WER = {
  'tiny':           0.16,
  'tiny.en':        0.13,
  'small':          0.10,
  'small.en':       0.09,
  'large-v3-turbo': 0.08,
  // base is benchmarked but not shipped, so it has no registry entry. The
  // decision views exclude it; the other charts still show its cells.
};
// AccuracyBucket thresholds as fractions: Excellent ≤ 0.06, Good ≤ 0.10,
// Acceptable ≤ 0.15, Inaccurate > 0.15.
const ACC_INACCURATE = 0.15;
const registryWerFor = (c) => REGISTRY_WER[c.model_base];
const WIZARD_THRESH = { batch: 2.0, mem: 1024 };

function wizardVerdict(c) {
  if (c.batch_rtf_median == null || c.batch_rtf_median < WIZARD_THRESH.batch) return 'unsuitable';
  if (c.peak_rss_mib_median != null && c.peak_rss_mib_median > WIZARD_THRESH.mem) return 'unsuitable';
  // Only Inaccurate is dropped. The wizard keeps Acceptable as a fallback if
  // every candidate is Inaccurate; a single niche cannot show that fallback.
  const wer = registryWerFor(c);
  if (wer != null && wer > ACC_INACCURATE) return 'unsuitable';
  return 'comfortable';
}
// The limits a cell misses, in plain words, in the same order wizardVerdict checks them.
function gateMisses(c) {
  const out = [];
  if (c.batch_rtf_median == null || c.batch_rtf_median < WIZARD_THRESH.batch) out.push('Too slow');
  if (c.peak_rss_mib_median != null && c.peak_rss_mib_median > WIZARD_THRESH.mem) out.push('Over 1 GiB');
  const wer = registryWerFor(c);
  if (wer != null && wer > ACC_INACCURATE) out.push('Too inaccurate');
  return out;
}

// Deterministic best-cell selector. When a filter matches more than one cell,
// the one with the most kept iterations wins.
function selectBest(cells, predicate) {
  const matches = cells.filter(predicate);
  if (matches.length <= 1) return matches[0] || null;
  matches.sort((a, b) => (b.iterations_kept || 0) - (a.iterations_kept || 0));
  return matches[0];
}

// ─── Filter state (kept in the URL hash) ─────────────────────────────────────
const FILTER_DEFAULTS = { hosts: [], build: '', family: '', language: '', quant: '', hideLowWer: true, hideLowRtf: false, piecewiseRtf: false };
const FILTER_STATE = { ...FILTER_DEFAULTS, hosts: [] };
const HIDE_WER_THRESHOLD = 0.20;
const HIDE_RTF_THRESHOLD = 1.0;

function readHash() {
  try {
    const h = new URLSearchParams((location.hash || '').slice(1));
    if (h.has('hosts')) FILTER_STATE.hosts = h.get('hosts').split(',').filter(Boolean);
    if (h.has('build')) FILTER_STATE.build = h.get('build');
    if (h.has('family')) FILTER_STATE.family = h.get('family');
    if (h.has('lang')) FILTER_STATE.language = h.get('lang');
    if (h.has('quant')) FILTER_STATE.quant = h.get('quant');
    if (h.has('hidewer')) FILTER_STATE.hideLowWer = h.get('hidewer') === '1';
    if (h.has('hidertf')) FILTER_STATE.hideLowRtf = h.get('hidertf') === '1';
    if (h.has('piecewise')) FILTER_STATE.piecewiseRtf = h.get('piecewise') === '1';
  } catch (e) { /* a malformed hash leaves the defaults */ }
}
function writeHash() {
  const p = new URLSearchParams();
  if (FILTER_STATE.hosts.length) p.set('hosts', FILTER_STATE.hosts.join(','));
  if (FILTER_STATE.build) p.set('build', FILTER_STATE.build);
  if (FILTER_STATE.family) p.set('family', FILTER_STATE.family);
  if (FILTER_STATE.language) p.set('lang', FILTER_STATE.language);
  if (FILTER_STATE.quant) p.set('quant', FILTER_STATE.quant);
  if (!FILTER_STATE.hideLowWer) p.set('hidewer', '0');
  if (FILTER_STATE.hideLowRtf) p.set('hidertf', '1');
  if (FILTER_STATE.piecewiseRtf) p.set('piecewise', '1');
  const s = p.toString();
  history.replaceState(null, '', s ? '#' + s : location.pathname);
}

// Families the wizard's shortlist iterates (WHISPER_MODELS in
// crates/fono-stt/src/registry.rs). 'base' is benchmarked for comparison but
// never offered, so the decision views and the estimate charts leave it out.
const SHIPPED_FAMILIES = new Set(['tiny', 'small', 'turbo']);

// Point shapes for compression in the estimate charts. Colour is the family.
const QUANT_SHAPE_MAP = { q8_0: 'circle', q5_1: 'triangle', q5_0: 'triangle', fp16: 'rectRot' };
const quantShape = (q) => QUANT_SHAPE_MAP[q] || 'crossRot';

function passesFilters(c) {
  return (FILTER_STATE.hosts.length === 0 || FILTER_STATE.hosts.includes(c.host)) &&
    (FILTER_STATE.build === '' || c.build === FILTER_STATE.build) &&
    (FILTER_STATE.family === '' || c.model_family === FILTER_STATE.family) &&
    (FILTER_STATE.language === '' || c.language === FILTER_STATE.language) &&
    (FILTER_STATE.quant === '' || c.quantization === FILTER_STATE.quant) &&
    // English WER ceiling and real-time floor, when switched on.
    (!FILTER_STATE.hideLowWer || c.accuracy_en_mean == null || c.accuracy_en_mean <= HIDE_WER_THRESHOLD) &&
    (!FILTER_STATE.hideLowRtf || c.batch_rtf_median == null || c.batch_rtf_median >= HIDE_RTF_THRESHOLD);
}
const filteredCells = () => RAW_CELLS.filter(passesFilters);

// ─── Filter toolbar ──────────────────────────────────────────────────────────
const setPressed = (el, on) => { if (el) el.setAttribute('aria-pressed', on ? 'true' : 'false'); };
const $ = (id) => document.getElementById(id);

function initHostMultiSelect() {
  const wrap = $('f-host-wrap');
  const btn = $('f-host-btn');
  const panel = $('f-host-panel');
  panel.innerHTML = HOSTS_BY_YEAR.map((h) =>
    `<label><input type="checkbox" value="${h}"> ${hostName(h)}<span class="ms-meta">${hostYear(h)}</span></label>`).join('')
    + '<div class="ms-quick"><span>Select</span><button type="button" data-preset="vnni">With VNNI</button>'
    + '<button type="button" data-preset="prevnni">Without VNNI</button><button type="button" data-preset="all">All</button></div>';
  panel.addEventListener('click', (e) => {
    const b = e.target.closest('button[data-preset]');
    if (!b) return;
    if (b.dataset.preset === 'all') { FILTER_STATE.hosts = []; refilter(); } else applyPreset(b.dataset.preset);
  });
  const close = () => { panel.hidden = true; btn.setAttribute('aria-expanded', 'false'); };
  btn.addEventListener('click', (e) => {
    e.stopPropagation();
    const willOpen = panel.hidden;
    panel.hidden = !willOpen;
    btn.setAttribute('aria-expanded', String(willOpen));
  });
  document.addEventListener('click', (e) => { if (!wrap.contains(e.target) && !panel.hidden) close(); });
  wrap.addEventListener('keydown', (e) => { if (e.key === 'Escape' && !panel.hidden) { close(); btn.focus(); } });
  panel.addEventListener('change', (e) => {
    if (!e.target.matches('input[type=checkbox]')) return;
    FILTER_STATE.hosts = [...panel.querySelectorAll('input:checked')].map((i) => i.value);
    syncHostBtnLabel();
    writeHash();
    renderAll();
  });
}
function syncHostBtnLabel() {
  const n = FILTER_STATE.hosts.length;
  $('f-host-btn').textContent = n === 0 ? 'All machines' : n === 1 ? hostName(FILTER_STATE.hosts[0]) : `${n} machines`;
}
// State → controls.
function syncToolbar() {
  $('f-host-panel').querySelectorAll('input[type=checkbox]').forEach((cb) => { cb.checked = FILTER_STATE.hosts.includes(cb.value); });
  syncHostBtnLabel();
  $('f-build').value = FILTER_STATE.build;
  $('f-family').value = FILTER_STATE.family;
  $('f-lang').value = FILTER_STATE.language;
  $('f-quant').value = FILTER_STATE.quant;
  setPressed($('f-hide-low-wer'), FILTER_STATE.hideLowWer);
  setPressed($('f-hide-low-rtf'), FILTER_STATE.hideLowRtf);
  setPressed($('f-piecewise-rtf'), FILTER_STATE.piecewiseRtf);
}
function refilter() { syncToolbar(); writeHash(); renderAll(); }

function initFilterBar() {
  initHostMultiSelect();
  const fromControls = () => {
    FILTER_STATE.build = $('f-build').value;
    FILTER_STATE.family = $('f-family').value;
    FILTER_STATE.language = $('f-lang').value;
    FILTER_STATE.quant = $('f-quant').value;
    writeHash();
    renderAll();
  };
  ['f-build', 'f-family', 'f-lang', 'f-quant'].forEach((id) => $(id).addEventListener('change', fromControls));
  const toggle = (id, key) => $(id).addEventListener('click', () => { FILTER_STATE[key] = !FILTER_STATE[key]; refilter(); });
  toggle('f-hide-low-wer', 'hideLowWer');
  toggle('f-hide-low-rtf', 'hideLowRtf');
  toggle('f-piecewise-rtf', 'piecewiseRtf');
  $('f-reset').addEventListener('click', presetReset);
  syncToolbar();

  // Keep anchored headings clear of the sticky toolbar.
  const bar = $('filter-bar');
  if (window.ResizeObserver) {
    new ResizeObserver(() => {
      const sticky = getComputedStyle(bar).position === 'sticky';
      document.documentElement.style.setProperty('--toolbar-h', sticky ? bar.offsetHeight + 'px' : '0px');
    }).observe(bar);
  }
}

function presetReset() { Object.assign(FILTER_STATE, FILTER_DEFAULTS, { hosts: [] }); refilter(); }
function presetVNNI() { FILTER_STATE.hosts = HOSTS_BY_YEAR.filter((h) => (HOST_META[h] || {}).quant_kernel === 'vnni'); refilter(); }
function presetPreVNNI() { FILTER_STATE.hosts = HOSTS_BY_YEAR.filter((h) => (HOST_META[h] || {}).quant_kernel !== 'vnni'); refilter(); }
function applyPreset(name) {
  switch (name) {
    case 'reset': presetReset(); break;
    case 'vnni': presetVNNI(); break;
    case 'prevnni': presetPreVNNI(); break;
  }
}

// ─── Piecewise speed axis ────────────────────────────────────────────────────
// Linear 0–10× takes the lower 75% of the axis, where the decisions happen;
// 10× up to the data's ceiling is log-compressed into the rest. Identity when
// the toggle is off.
const RTF_BREAK = 10;
let RTF_TOP = 200;          // top of the compressed segment, set per chart
const RTF_LIN_FRAC = 0.75;
function rtfFwd(v) {
  if (v == null || !isFinite(v)) return v;
  if (!FILTER_STATE.piecewiseRtf) return v;
  if (v <= 0) return 0;
  if (v <= RTF_BREAK) return v / RTF_BREAK * RTF_LIN_FRAC;
  const t = Math.min(1, Math.log10(v / RTF_BREAK) / Math.log10(RTF_TOP / RTF_BREAK));
  return RTF_LIN_FRAC + t * (1 - RTF_LIN_FRAC);
}
function rtfYAxisConfig(titleText) {
  // With "Hide below 1×" on, crop the axis at 1× so bars do not keep a
  // sliver of the hidden range under them.
  const lo = FILTER_STATE.hideLowRtf ? 1 : null;
  if (!FILTER_STATE.piecewiseRtf) {
    const cfg = { type: 'logarithmic', title: axisTitle(titleText), grid: logGrid(), ticks: { callback: (v) => tickRtf(v) } };
    if (lo != null) cfg.min = lo;
    return cfg;
  }
  const candidates = [0.5, 1, 2, 3, 5, 10, 20, 50, 100, 200];
  const tickVals = candidates.filter((v) => (lo == null || v >= lo) && v <= RTF_TOP);
  if (!tickVals.length || tickVals[tickVals.length - 1] < RTF_TOP) tickVals.push(RTF_TOP);
  return {
    type: 'linear', min: lo == null ? 0 : rtfFwd(1), max: 1.0,
    title: axisTitle(`${titleText}, 0–10× linear`),
    ticks: { callback: (value, index, ticks) => (ticks && ticks[index] && ticks[index].label) || '', autoSkip: false },
    afterBuildTicks: (scale) => {
      scale.ticks = tickVals.map((v) => ({ value: rtfFwd(v), label: v < 1 ? v.toFixed(1) + '×' : v + '×' }));
    },
  };
}
// Log axes: label and grid only the round values, so the axis stays readable.
const LOG_KEEP = [0.1, 0.2, 0.5, 1, 2, 5, 10, 20, 50, 100, 200, 500];
const isRoundTick = (v) => LOG_KEEP.some((k) => Math.abs(k - v) < k * 1e-6);
const tickRtf = (v) => (isRoundTick(v) ? v + '×' : '');
const logGrid = () => ({ color: (ctx) => (ctx.tick && isRoundTick(ctx.tick.value) ? C.line : 'transparent') });
// Sets RTF_TOP to a round ceiling above the data. Call before rtfFwd() or
// rtfYAxisConfig() so the piecewise scale fits the chart's own data.
function updateRtfTop(rawRtfValues) {
  if (!FILTER_STATE.piecewiseRtf) { RTF_TOP = 200; return; }
  const vals = rawRtfValues.filter((v) => v != null && isFinite(v) && v > 0);
  if (!vals.length) { RTF_TOP = 200; return; }
  const need = Math.max(...vals) * 1.1;
  const nice = [15, 20, 30, 50, 75, 100, 150, 200];
  RTF_TOP = nice.find((n) => n >= need) ?? Math.ceil(need / 10) * 10;
}

// ─── Summary: key facts and the pick per machine ─────────────────────────────
const wizardPickOverall = (h) => paretoWizardPick(h, RAW_CELLS.filter((c) => c.host === h));

function setFact(name, value) {
  document.querySelectorAll(`[data-fact="${name}"]`).forEach((el) => { el.textContent = value; });
}
function buildFacts() {
  const runs = RAW_CELLS.reduce((a, c) => a + (c.iterations_kept || 0), 0);
  setFact('runs', runs.toLocaleString('en-US'));
  setFact('cells', RAW_CELLS.length.toLocaleString('en-US'));
  setFact('hosts', HOSTS_BY_YEAR.length);
  setFact('gate', WIZARD_THRESH.batch);
  setFact('gate-seconds', +(10 / WIZARD_THRESH.batch).toFixed(1));

  // Oldest machine and the one with the most cores.
  const oldest = HOSTS_BY_YEAR[0];
  const biggest = [...HOSTS_BY_YEAR].sort((a, b) => ((HOST_META[b] || {}).cores || 0) - ((HOST_META[a] || {}).cores || 0))[0];
  const om = HOST_META[oldest] || {}, bm = HOST_META[biggest] || {};
  const og = HOST_GPU[oldest] || {}, bg = HOST_GPU[biggest] || {};
  if (om.cores && bm.cores && oldest !== biggest) {
    const gpu = bg.cls === 'discrete' ? ` with an ${bg.label.replace(/^NVIDIA /, '')} graphics card` : '';
    $('fact-hosts').textContent = `Linux machines, from a ${hostYear(oldest)} ${(og.kind || 'machine').toLowerCase()} with ` +
      `${om.cores} cores to a ${bm.cores}-core ${(bg.kind || 'machine').toLowerCase()}${gpu}.`;
  }

  const picks = HOSTS_BY_YEAR.map((h) => wizardPickOverall(h));
  const top = picks.filter((p) => p && p.model_base === 'large-v3-turbo');
  const onGpu = top.filter((p) => p.build === 'vulkan').length;
  const rest = picks.filter((p) => p && p.model_base !== 'large-v3-turbo');
  const none = picks.filter((p) => !p).length;
  $('fact-picks-num').textContent = `${top.length} of ${picks.length}`;
  let s = 'machines get the most accurate model, Large v3 Turbo';
  if (top.length && onGpu === top.length) s += top.length === 1 ? ', on the graphics chip.' : `, all ${NUMBER_WORDS[top.length] || top.length} on their graphics chip.`;
  else s += '.';
  if (rest.length) {
    const names = [...new Set(rest.map(modelName))];
    s += ` The other ${NUMBER_WORDS[rest.length] || rest.length} get ${names.join(' or ')}.`;
  }
  if (none) s += ` ${none === 1 ? 'One machine has' : `${NUMBER_WORDS[none] || none} machines have`} no model that passes.`;
  $('fact-picks').textContent = s;

  $('registry-wer').textContent = Object.entries(REGISTRY_WER)
    .map(([m, w]) => `${MODEL_NAMES[m] || m} ${fmtPct(w)}`).join(', ');
}

function buildPicksSummary() {
  $('picks-body').innerHTML = HOSTS_BY_YEAR.map((h) => {
    const meta = HOST_META[h] || {};
    const gpu = HOST_GPU[h] || {};
    const p = wizardPickOverall(h);
    const machine = `<th scope="row">${hostName(h)}<span class="sub-line">${gpu.kind || 'Machine'} · ${hostYear(h)} · ${meta.cores || '?'} cores</span></th>`;
    const graphics = `<td class="graphics">${gpu.label || '—'}<span class="sub-line">${HOST_GPU_LABEL[gpu.cls] || ''}</span></td>`;
    if (!p) return `<tr>${machine}${graphics}<td class="pick-cell" colspan="4">No model passes all three limits</td></tr>`;
    return `<tr>${machine}${graphics}`
      + `<td class="pick-cell"><span class="model">${modelName(p)}</span><span class="sub-line">${QUANT_NAMES[p.quantization] || p.quantization} · <span class="mono">${p.model}</span></span></td>`
      + `<td class="runs">${BUILD_NAMES[p.build] || p.build}</td>`
      + `<td class="num speed">${fmtSpeed(p.batch_rtf_median)}×</td>`
      + `<td class="num mem">${Math.round(p.peak_rss_mib_median || 0)} MiB</td></tr>`;
  }).join('');
}

// ─── Key findings: compression speed-up per processor type ───────────────────
function buildFindings() {
  const rows = [
    ['vnni', 'cpu', 'CPU with VNNI'],
    ['avx2-fallback', 'cpu', 'CPU without VNNI'],
    ['vnni', 'vulkan', 'GPU, machines with VNNI'],
    ['avx2-fallback', 'vulkan', 'GPU, other machines'],
  ];
  const quants = ['q8_0', 'q5_1', 'q5_0'];
  const all = FINDINGS.speedup_summary || [];
  const find = (k, b, q) => all.find((s) => s.kernel === k && s.build === b && s.quant === q);
  $('findings-body').innerHTML = rows.map(([k, b, label]) => {
    const cells = quants.map((q) => {
      const s = find(k, b, q);
      if (!s) return '<td class="empty">—</td>';
      return `<td class="tnum"><strong>${fmt2(s.median)}×</strong><span class="range">${fmt2(s.min)}–${fmt2(s.max)}×<span class="sep"> · </span><span class="n">n ${s.n}</span></span></td>`;
    }).join('');
    return `<tr><th scope="row">${label}</th>${cells}</tr>`;
  }).join('');

  const v8 = find('vnni', 'cpu', 'q8_0'), a8 = find('avx2-fallback', 'cpu', 'q8_0');
  const v5 = find('vnni', 'cpu', 'q5_1'), a5 = find('avx2-fallback', 'cpu', 'q5_1');
  if (v8 && a8 && v5 && a5) {
    $('findings-lead').textContent =
      `On the CPU, 8-bit models ran a median ${fmt2(v8.median)}× as fast as full precision on processors with VNNI, ` +
      `and ${fmt2(a8.median)}× on those without. 5-bit models gained little or lost speed ` +
      `(${fmt2(v5.median)}× and ${fmt2(a5.median)}×); their benefit is a smaller download.`;
  }
  const gaps = FINDINGS.n_gaps || 0;
  $('findings-note').textContent = 'Each cell: median speed against full precision, then the range and the number of model and machine pairs. ' +
    (gaps === 0 ? 'Every combination in the grid has been measured.' : `${gaps} combinations in the grid have not been measured.`);
}

// ─── The wizard's choice for each model (heatmap) ────────────────────────────
function buildVerdictHeatmap() {
  const tbl = $('verdict-heatmap');
  const cells = filteredCells();
  const hosts = HOSTS_BY_YEAR.filter((h) => cells.some((c) => c.host === h));
  // Only the shipped families (WHISPER_MODELS in crates/fono-stt/src/registry.rs).
  const families = FAMILY_ORDER.filter((f) => SHIPPED_FAMILIES.has(f) && cells.some((c) => c.model_family === f));
  const cols = [];
  families.forEach((f) => {
    if (f === 'turbo') cols.push({ fam: f, lang: 'multi' });
    else { cols.push({ fam: f, lang: 'multi' }); cols.push({ fam: f, lang: 'en' }); }
  });
  if (!hosts.length || !cols.length) {
    tbl.innerHTML = '<tbody><tr><td class="na">No measurements match the filters.</td></tr></tbody>';
    return;
  }
  const colName = (col) => col.fam === 'turbo' ? 'Large v3 Turbo' : `${FAMILY_LABELS[col.fam]} · ${col.lang === 'en' ? 'English' : 'multilingual'}`;
  let h = '<thead><tr><th scope="col">Machine</th>' + cols.map((col) => `<th scope="col">${colName(col)}</th>`).join('') + '</tr></thead><tbody>';

  hosts.forEach((host) => {
    const meta = HOST_META[host] || {};
    const gpu = HOST_GPU[host] || { label: '?', cls: 'legacy' };
    h += `<tr><th scope="row" class="host"><div class="host-name">${hostName(host)}</div>`
      + `<div class="host-meta">${hostYear(host)} · ${meta.cores || '?'} cores · ${KERNEL_LABEL[meta.quant_kernel] || meta.quant_kernel || '?'}</div>`
      + `<div class="host-meta">${gpu.label} · ${(HOST_GPU_LABEL[gpu.cls] || '').toLowerCase()}</div></th>`;
    cols.forEach((col) => {
      const pick = wizardPickFor(cells, host, col.fam, col.lang);
      if (!pick) { h += '<td class="na">Not measured</td>'; return; }
      const misses = gateMisses(pick);
      const pass = misses.length === 0;
      const isVk = pick.build === 'vulkan';
      // Compare with the CPU sibling so the badge says how much the GPU won by.
      const cpuSibling = cells.find((c) => c.host === host && c.build === 'cpu'
        && c.model_family === col.fam && c.language === col.lang
        && paretoQuantBucket(c) === paretoQuantBucket(pick));
      const ratio = (cpuSibling && cpuSibling.batch_rtf_median) ? pick.batch_rtf_median / cpuSibling.batch_rtf_median : null;
      h += `<td class="${pass ? 'pass' : 'fail'}">`
        + `<div class="pick"><i class="dot ${pass ? 'ok' : 'fail'}" aria-hidden="true"></i>${pick.quantization} · ${BUILD_NAMES[pick.build]}</div>`
        + `<div class="metrics">${fmtSpeed(pick.batch_rtf_median)}× · ${fmtPct(registryWerFor(pick))} WER · ${Math.round(pick.peak_rss_mib_median || 0)} MiB</div>`
        + (pass ? '<span class="sr-only">Passes</span>' : `<div class="why">${misses.join(' · ')}</div>`)
        + (isVk && ratio ? `<span class="badge" title="GPU speed against the CPU for the same model">${fmt2(ratio)}× CPU</span>` : '')
        + '</td>';
    });
    h += '</tr>';
  });
  tbl.innerHTML = h + '</tbody>';
}

// Pick simulator for one (host, family, language) niche:
//   1. Keep cells that pass the gates.
//   2. Group by compression (q8 / q5 / fp16); in each group take the GPU over
//      the CPU only if the GPU also passes and is at least 1.2× faster.
//   3. Prefer q8, then q5, then fp16 (the registry default order).
//   4. If nothing passes, return the fastest cell so the view can show which
//      limit the niche misses.
function wizardPickFor(cells, host, family, language) {
  const niche = cells.filter((c) => c.host === host && c.model_family === family && c.language === language);
  if (!niche.length) return null;
  const groups = {};
  niche.forEach((c) => { const q = paretoQuantBucket(c); (groups[q] = groups[q] || []).push(c); });
  const candidates = [];
  Object.values(groups).forEach((grp) => {
    const cpu = grp.find((c) => c.build === 'cpu');
    const vk = grp.find((c) => c.build === 'vulkan');
    const cpuOK = cpu && wizardVerdict(cpu) === 'comfortable';
    const vkOK = vk && wizardVerdict(vk) === 'comfortable';
    if (vkOK && cpuOK && vk.batch_rtf_median >= PARETO_THRESH.vulkan_speedup * cpu.batch_rtf_median) candidates.push(vk);
    else if (cpuOK) candidates.push(cpu);
    else if (vkOK) candidates.push(vk);
  });
  if (candidates.length) {
    candidates.sort((a, b) =>
      PARETO_QUANT_RANK[paretoQuantBucket(a)] - PARETO_QUANT_RANK[paretoQuantBucket(b)] ||
      (b.batch_rtf_median || 0) - (a.batch_rtf_median || 0));
    return candidates[0];
  }
  niche.sort((a, b) => (b.batch_rtf_median || 0) - (a.batch_rtf_median || 0));
  return niche[0];
}

// ─── Speed of every model (one chart per machine) ────────────────────────────
const speedCharts = [];
function buildSpeedSweep() {
  const container = $('speed-sweep');
  speedCharts.forEach((c) => c.destroy());
  speedCharts.length = 0;
  container.innerHTML = '';

  const cells = filteredCells();
  const hosts = HOSTS_BY_YEAR.filter((h) => cells.some((c) => c.host === h));
  const builds = FILTER_STATE.build ? [FILTER_STATE.build] : ['cpu', 'vulkan'];
  const QUANTS_FOR_FAM = { tiny: ['fp16', 'q8_0', 'q5_1'], base: ['fp16', 'q8_0', 'q5_1'], small: ['fp16', 'q8_0', 'q5_1'], turbo: ['fp16', 'q8_0', 'q5_0'] };
  // One "q5" series covers q5_0 (Turbo) and q5_1 (the rest): each family
  // ships only one of them, so the series has no holes.
  const QUANT_BUCKETS = [
    { key: 'fp16', match: ['fp16'], colour: C.blue },
    { key: 'q8', match: ['q8_0'], colour: C.teal },
    { key: 'q5', match: ['q5_1', 'q5_0'], colour: C.amber },
  ];

  hosts.forEach((host) => {
    const hostCells = cells.filter((c) => c.host === host && builds.includes(c.build));
    if (!hostCells.length) return;
    const variants = [];
    FAMILY_ORDER.forEach((fam) => {
      (fam === 'turbo' ? ['multi'] : ['multi', 'en']).forEach((lang) => {
        if (hostCells.some((c) => c.model_family === fam && c.language === lang)) variants.push({ fam, lang, label: variantLabel(fam, lang) });
      });
    });
    if (!variants.length) return;

    // One series per (processor, compression). CPU bars are solid; GPU bars
    // use the same hue as a light fill with an outline.
    const datasets = [];
    builds.forEach((b) => {
      QUANT_BUCKETS.forEach((bucket) => {
        const data = variants.map((v) => {
          const q = bucket.match.find((qq) => QUANTS_FOR_FAM[v.fam].includes(qq));
          if (!q) return null;
          const c = selectBest(hostCells, (x) => x.build === b && x.model_family === v.fam && x.language === v.lang && x.quantization === q);
          return c ? c.batch_rtf_median : null;
        });
        if (!data.some((v) => v != null)) return;
        const isCpu = b === 'cpu';
        datasets.push({
          label: `${BUILD_NAMES[b]} · ${bucket.key}`,
          data, _rawData: data,
          backgroundColor: isCpu ? bucket.colour : alpha(bucket.colour, 0.28),
          borderColor: bucket.colour,
          borderWidth: isCpu ? 0 : 1.25,
          borderRadius: 2,
          categoryPercentage: 0.8, barPercentage: 0.9,
        });
      });
    });
    if (!datasets.length) return;
    updateRtfTop(datasets.flatMap((ds) => ds._rawData));
    datasets.forEach((ds) => { ds.data = ds._rawData.map(rtfFwd); });

    const meta = HOST_META[host] || {};
    const box = document.createElement('div');
    box.innerHTML = `<p class="facet-title">${hostName(host)}</p>`
      + `<p class="facet-meta">${hostYear(host)} · ${meta.cores || '?'} cores · ${KERNEL_LABEL[meta.quant_kernel] || '?'} · ${(HOST_GPU[host] || {}).label || ''}</p>`
      + '<div class="chart h-280"><canvas role="img"></canvas></div>';
    box.querySelector('canvas').setAttribute('aria-label', `Speed of each model on ${hostName(host)}`);
    container.appendChild(box);
    speedCharts.push(new Chart(box.querySelector('canvas'), {
      type: 'bar',
      data: { labels: variants.map((v) => v.label), datasets },
      options: {
        responsive: true, maintainAspectRatio: false,
        plugins: {
          legend: { position: 'bottom' },
          tooltip: { callbacks: { label: (i) => {
            const raw = (i.dataset._rawData && i.dataset._rawData[i.dataIndex]) ?? i.raw;
            return `${i.dataset.label}: ${fmt2(raw)}× real time`;
          } } },
          annotation: { annotations: { comfort: gateLine(rtfFwd(THRESH.batch_comfort)) } },
        },
        scales: {
          x: { grid: { display: false } },
          y: rtfYAxisConfig('Speed (× real time)'),
        },
      },
    }));
  });

  if (!container.children.length) container.innerHTML = '<p class="desc">No measurements match the filters.</p>';
}

// ─── Compression speed-up on the CPU ─────────────────────────────────────────
let quantSpeedupChart = null;
const KERNELS_ORDER = ['vnni', 'avx2-fallback'];
const KERNEL_NAMES = { 'vnni': 'With VNNI', 'avx2-fallback': 'Without VNNI (AVX2)' };
const QUANTS_FOR_SPEEDUP = ['q8_0', 'q5_1', 'q5_0'];

// Draws the min–max whisker and the sample count over each bar.
const whiskerPlugin = {
  id: 'whiskers',
  afterDatasetsDraw(chart) {
    const { ctx } = chart;
    chart.data.datasets.forEach((ds, di) => {
      const meta = chart.getDatasetMeta(di);
      if (meta.hidden) return;
      meta.data.forEach((bar, bi) => {
        const stats = ds._stats && ds._stats[bi];
        if (!stats || stats.n == null) return;
        const x = bar.x;
        const yMin = chart.scales.y.getPixelForValue(stats.min);
        const yMax = chart.scales.y.getPixelForValue(stats.max);
        ctx.save();
        ctx.strokeStyle = C.ink2;
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(x, yMin); ctx.lineTo(x, yMax);
        ctx.moveTo(x - 5, yMin); ctx.lineTo(x + 5, yMin);
        ctx.moveTo(x - 5, yMax); ctx.lineTo(x + 5, yMax);
        ctx.stroke();
        ctx.fillStyle = C.ink2;
        ctx.font = `11px ${Chart.defaults.font.family}`;
        ctx.textAlign = 'center';
        ctx.fillText(`n ${stats.n}`, x, yMax - 7);
        ctx.restore();
      });
    });
  },
};

function buildQuantSpeedup() {
  // CPU only: the GPU kernels have nothing to do with AVX-VNNI.
  const cells = filteredCells().filter((c) => c.build === 'cpu' && c.batch_rtf_median);
  const fp16By = {};
  cells.forEach((c) => { if (c.quantization === 'fp16') fp16By[`${c.host}||${c.model_base}`] = c.batch_rtf_median; });
  const buckets = {};
  cells.forEach((c) => {
    if (!QUANTS_FOR_SPEEDUP.includes(c.quantization)) return;
    const base = fp16By[`${c.host}||${c.model_base}`];
    const kernel = (HOST_META[c.host] || {}).quant_kernel;
    if (!base || !kernel) return;
    const k = `${kernel}||${c.quantization}`;
    (buckets[k] = buckets[k] || []).push(c.batch_rtf_median / base);
  });
  const median = (arr) => {
    const s = [...arr].sort((a, b) => a - b);
    const n = s.length;
    return n % 2 ? s[(n - 1) / 2] : (s[n / 2 - 1] + s[n / 2]) / 2;
  };
  const colour = { 'vnni': C.blue, 'avx2-fallback': C.amber };
  const datasets = KERNELS_ORDER.map((kernel) => {
    const data = [], stats = [];
    QUANTS_FOR_SPEEDUP.forEach((q) => {
      const arr = buckets[`${kernel}||${q}`] || [];
      if (!arr.length) { data.push(null); stats.push(null); return; }
      data.push(+median(arr).toFixed(2));
      stats.push({ n: arr.length, min: +Math.min(...arr).toFixed(2), max: +Math.max(...arr).toFixed(2) });
    });
    return {
      label: KERNEL_NAMES[kernel], data, _stats: stats,
      backgroundColor: alpha(colour[kernel], 0.85), borderWidth: 0, borderRadius: 3,
      categoryPercentage: 0.6, barPercentage: 0.85,
    };
  });
  let dataMax = 1;
  datasets.forEach((ds) => ds._stats.forEach((s) => { if (s && s.max > dataMax) dataMax = s.max; }));
  const yMax = Math.min(5, Math.ceil(dataMax + 0.5));

  if (quantSpeedupChart) quantSpeedupChart.destroy();
  quantSpeedupChart = new Chart($('quant-speedup'), {
    type: 'bar',
    data: { labels: QUANTS_FOR_SPEEDUP.map((q) => `${q} (${QUANT_NAMES[q].toLowerCase()})`), datasets },
    plugins: [whiskerPlugin],
    options: {
      responsive: true, maintainAspectRatio: false,
      plugins: {
        legend: { position: 'bottom' },
        tooltip: { callbacks: { label: (i) => {
          const s = i.dataset._stats && i.dataset._stats[i.dataIndex];
          if (!s) return `${i.dataset.label}: no data`;
          return `${i.dataset.label}: median ${fmt2(i.raw)}× (${fmt2(s.min)}–${fmt2(s.max)}×, n ${s.n})`;
        } } },
        annotation: { annotations: {
          unity: { type: 'line', yMin: 1, yMax: 1, borderColor: C.ink3, borderWidth: 1, borderDash: [4, 4], label: lineLabel('1× no change', 'start') },
          doubled: { type: 'line', yMin: 2, yMax: 2, borderColor: C.ok, borderWidth: 1, borderDash: [2, 4], label: lineLabel('2× twice as fast', 'start') },
        } },
      },
      scales: {
        x: { grid: { display: false } },
        y: { type: 'linear', min: 0, max: yMax, title: axisTitle('Speed against fp16'), ticks: { callback: (v) => v + '×' } },
      },
    },
  });
}

// ─── CPU or graphics chip ────────────────────────────────────────────────────
let cpuVkChart = null;
function buildCpuVulkan() {
  const groups = {};
  filteredCells().forEach((c) => {
    if (!c.batch_rtf_median) return;
    const k = `${c.host}||${c.model_base}||${c.quantization}||${c.language}`;
    groups[k] = groups[k] || { host: c.host, base: c.model_base, quant: c.quantization, lang: c.language };
    groups[k][c.build] = c.batch_rtf_median;
  });
  const both = Object.values(groups).filter((g) => g.cpu != null && g.vulkan != null);
  both.sort((a, b) => {
    const ya = (HOST_META[a.host] || {}).released || '9999';
    const yb = (HOST_META[b.host] || {}).released || '9999';
    if (ya !== yb) return String(ya).localeCompare(String(yb));
    return a.base.localeCompare(b.base);
  });
  const labels = both.map((g) => `${g.base} ${g.quant}`);
  const cpuRaw = both.map((g) => g.cpu);
  const vkRaw = both.map((g) => g.vulkan);
  updateRtfTop([...cpuRaw, ...vkRaw]);
  const speedup = both.map((g) => +(g.vulkan / g.cpu).toFixed(2));

  // One shaded band per machine, named at the top of the plot. The log axis
  // gets headroom above the tallest bar so the names stay clear of it.
  const bands = {};
  let start = 0;
  both.forEach((g, i) => {
    const last = i === both.length - 1 || both[i + 1].host !== g.host;
    if (!last) return;
    const n = Object.keys(bands).length;
    bands['band' + n] = {
      type: 'box', xMin: start - 0.5, xMax: i + 0.5, drawTime: 'beforeDatasetsDraw', borderWidth: 0,
      backgroundColor: n % 2 ? 'transparent' : alpha(C.ink, 0.035),
      label: { display: true, content: hostName(g.host).replace(/^(Intel|AMD) /, ''), position: { x: 'center', y: 'start' },
        color: C.ink2, font: { size: 11, weight: '560' }, padding: { top: 6 } },
    };
    start = i + 1;
  });
  const yAxis = rtfYAxisConfig('Speed (× real time)');
  if (!FILTER_STATE.piecewiseRtf && both.length) yAxis.max = Math.max(...vkRaw, ...cpuRaw) * 6;

  if (cpuVkChart) cpuVkChart.destroy();
  cpuVkChart = new Chart($('cpu-vulkan'), {
    type: 'bar',
    data: {
      labels,
      datasets: [
        { label: 'CPU', data: cpuRaw.map(rtfFwd), _rawData: cpuRaw, backgroundColor: C.slate, borderWidth: 0, borderRadius: 2 },
        { label: 'GPU (Vulkan)', data: vkRaw.map(rtfFwd), _rawData: vkRaw, backgroundColor: C.blue, borderWidth: 0, borderRadius: 2 },
      ],
    },
    options: {
      responsive: true, maintainAspectRatio: false,
      plugins: {
        legend: { position: 'bottom' },
        tooltip: { callbacks: {
          title: (items) => { const g = both[items[0].dataIndex]; return `${hostName(g.host)} · ${g.base} · ${g.quant}`; },
          label: (i) => `${i.dataset.label}: ${fmt2((i.dataset._rawData && i.dataset._rawData[i.dataIndex]) ?? i.raw)}× real time`,
          afterBody: (items) => {
            const s = speedup[items[0].dataIndex];
            return s != null ? `GPU ÷ CPU = ${s}× (${s >= 1 ? 'GPU faster' : 'CPU faster'})` : '';
          },
        } },
        annotation: { annotations: { ...bands, comfort: gateLine(rtfFwd(THRESH.batch_comfort)) } },
      },
      scales: {
        x: { grid: { display: false }, ticks: { maxRotation: 90, minRotation: 90, autoSkip: false, font: { size: 10 } } },
        y: yAxis,
      },
    },
  });
}

// ─── Speed against accuracy ──────────────────────────────────────────────────
const FAMILY_SIZE = { tiny: 4, base: 5.5, small: 7, turbo: 9 };
let speedAccChart = null;
const hostPalette = () => [C.blue, C.teal, C.amber, C.violet, C.pink, C.green, C.slate];

function buildSpeedAccuracy() {
  const cells = filteredCells().filter((c) => c.batch_rtf_median != null && c.accuracy_en_mean != null);
  const hosts = HOSTS_BY_YEAR.filter((h) => cells.some((c) => c.host === h));
  const pal = hostPalette();
  const hostColor = {};
  HOSTS_BY_YEAR.forEach((h, i) => { hostColor[h] = pal[i % pal.length]; });
  updateRtfTop(cells.map((c) => c.batch_rtf_median));

  // One series per (machine, processor) so the legend can hide either.
  const datasets = [];
  hosts.forEach((host) => {
    ['cpu', 'vulkan'].forEach((build) => {
      const pts = cells.filter((c) => c.host === host && c.build === build);
      if (!pts.length) return;
      datasets.push({
        label: `${hostName(host).replace(/^(Intel|AMD) /, '')} · ${BUILD_NAMES[build]}`,
        data: pts.map((c) => ({ x: c.accuracy_en_mean, y: rtfFwd(c.batch_rtf_median), _cell: c })),
        backgroundColor: build === 'cpu' ? alpha(hostColor[host], 0.75) : alpha(hostColor[host], 0.2),
        borderColor: hostColor[host],
        borderWidth: build === 'vulkan' ? 1.5 : 1,
        pointStyle: build === 'cpu' ? 'circle' : 'triangle',
        pointRadius: (ctx) => FAMILY_SIZE[((ctx.raw && ctx.raw._cell) || {}).model_family] || 5,
        pointHoverRadius: (ctx) => (FAMILY_SIZE[((ctx.raw && ctx.raw._cell) || {}).model_family] || 5) + 2,
      });
    });
  });

  if (speedAccChart) { speedAccChart.destroy(); speedAccChart = null; }
  const host = $('speed-accuracy').parentElement;
  host.querySelectorAll('.chart-msg').forEach((m) => m.remove());
  if (!datasets.length) {
    host.insertAdjacentHTML('beforeend', '<div class="chart-msg">No measurements match the filters.</div>');
    return;
  }
  speedAccChart = new Chart($('speed-accuracy'), {
    type: 'scatter',
    data: { datasets },
    options: {
      responsive: true, maintainAspectRatio: false,
      plugins: {
        legend: { position: 'bottom' },
        tooltip: { callbacks: {
          title: (items) => { const c = items[0].raw._cell; return `${hostName(c.host)} · ${BUILD_NAMES[c.build]} · ${c.model}`; },
          label: (i) => {
            const c = i.raw._cell;
            const delta = c.delta_en_mean != null ? fmtSign(c.delta_en_mean) : '—';
            return [
              `English WER ${fmt3(c.accuracy_en_mean)} · change against fp16 ${delta}`,
              `Batch ${fmt2(c.batch_rtf_median)}× · stream ${fmt2(c.stream_rtf_median)}×`,
              `Memory ${Math.round(c.peak_rss_mib_median || 0)} MiB · benchmark verdict ${c.verdict}`,
            ];
          },
        } },
        annotation: { annotations: { batchComfort: gateLine(rtfFwd(THRESH.batch_comfort), '2× minimum') } },
      },
      scales: {
        x: { type: 'linear', min: 0, title: axisTitle('English word error rate (lower is better)'), ticks: { callback: (v) => (+v).toFixed(2) } },
        y: rtfYAxisConfig('Speed (× real time)'),
      },
    },
  });
}

// ─── Best trade-offs on each machine (Pareto) ────────────────────────────────
// Runs the same wizardPickFor() simulator as the heatmap on every shipped
// (family, language) niche and ranks the survivors in the wizard's shortlist
// order (crates/fono/src/wizard.rs): accuracy bucket first, then the largest
// download. Gates: batch ≥ 2.0×, registry WER ≤ 15%, peak RSS ≤ 1024 MiB.
// The GPU wins only at ≥ 1.2× the CPU; q8 → q5 → fp16 inside a niche.
// The gates are the heatmap's, so the cross and the heatmap cannot disagree.
const PARETO_THRESH = { batch: 2.0, acc: ACC_INACCURATE, mem: 1024, display_wer_cap: 0.30, vulkan_speedup: 1.2 };
const PARETO_QUANT_RANK = { q8: 0, q5: 1, fp16: 2 }; // q8 default per the ADR 0027 amendment
const PARETO_SHIPPED_FAMS = ['tiny', 'small', 'turbo'];
const paretoCharts = [];

function paretoQuantBucket(c) {
  const q = c.quantization;
  if (q === 'q8_0') return 'q8';
  if (q === 'q5_0' || q === 'q5_1') return 'q5';
  return 'fp16';
}
// Every toolbar control applies here too, display toggles included.
const paretoBaseCells = filteredCells;

// AccuracyBucket → integer for sorting, using the wizard's thresholds.
function paretoAccBucket(c) {
  const w = registryWerFor(c);
  if (w == null) return 3;              // unknown: kept, ranked after Acceptable
  if (w <= 0.06) return 0;              // Excellent
  if (w <= 0.10) return 1;              // Good
  if (w <= PARETO_THRESH.acc) return 2; // Acceptable
  return 4;                             // Inaccurate, never selected
}

function paretoWizardPick(host, hostCells) {
  const picks = [];
  PARETO_SHIPPED_FAMS.forEach((fam) => {
    (fam === 'turbo' ? ['multi'] : ['multi', 'en']).forEach((lang) => {
      const p = wizardPickFor(hostCells, host, fam, lang);
      if (p && wizardVerdict(p) === 'comfortable') picks.push(p);
    });
  });
  if (!picks.length) return null;
  picks.sort((a, b) => paretoAccBucket(a) - paretoAccBucket(b) || (b.approx_size_mib || 0) - (a.approx_size_mib || 0));
  return picks[0];
}

function buildPareto() {
  const grid = $('pareto-grid');
  paretoCharts.forEach((c) => c.destroy());
  paretoCharts.length = 0;
  grid.innerHTML = '';
  const cap = PARETO_THRESH.display_wer_cap;
  const baseCells = paretoBaseCells();
  const hostList = HOSTS_BY_YEAR.filter((h) => FILTER_STATE.hosts.length === 0 || FILTER_STATE.hosts.includes(h));

  hostList.forEach((host) => {
    const hostCells = baseCells.filter((c) => c.host === host);
    if (!hostCells.length) return;
    const allPts = hostCells.filter((c) => c.accuracy_en_mean != null && c.batch_rtf_median != null);
    const pts = allPts.filter((c) => c.accuracy_en_mean <= cap);
    const hidden = allPts.length - pts.length;
    // Frontier on the measured-WER axis: a visual aid only. The cross is the
    // recommendation.
    const frontier = pts.filter((p) => !pts.some((q) =>
      q !== p && q.accuracy_en_mean <= p.accuracy_en_mean && q.batch_rtf_median >= p.batch_rtf_median
      && (q.accuracy_en_mean < p.accuracy_en_mean || q.batch_rtf_median > p.batch_rtf_median)));
    // The pick uses every cell, not just the plotted ones, so a pick whose
    // measured WER is off the chart still shows in the header.
    const rec = paretoWizardPick(host, hostCells);
    const recOnPlot = !!(rec && rec.accuracy_en_mean != null && rec.accuracy_en_mean <= cap);
    const recPt = recOnPlot ? [{ x: rec.accuracy_en_mean, y: rec.batch_rtf_median, _cell: rec }] : [];

    const pickText = rec
      ? `<span>Picks <strong>${rec.model}</strong> on the ${BUILD_NAMES[rec.build]}${recOnPlot ? '' : ' (off the chart)'}</span>`
      : '<span>No model passes all limits</span>';
    const hiddenNote = hidden ? `<span>${hidden} not shown: WER above ${fmt2(cap)}</span>` : '';
    const box = document.createElement('div');
    box.innerHTML = `<p class="facet-title">${hostName(host)}</p><p class="facet-meta">${pickText}${hiddenNote}</p>`
      + '<div class="chart h-260"><canvas role="img"></canvas></div>';
    box.querySelector('canvas').setAttribute('aria-label', `Speed against accuracy on ${hostName(host)}`);
    grid.appendChild(box);
    if (!pts.length) {
      box.querySelector('.chart').innerHTML = '<div class="chart-msg">Every measurement is above the WER cap.</div>';
      return;
    }
    updateRtfTop(allPts.map((c) => c.batch_rtf_median));
    paretoCharts.push(new Chart(box.querySelector('canvas'), {
      type: 'scatter',
      data: { datasets: paretoDatasets(pts, frontier, recPt) },
      options: paretoOptions(),
    }));
  });
  if (!grid.children.length) grid.innerHTML = '<p class="desc">No measurements with both accuracy and speed match the filters.</p>';
}

function paretoDatasets(pts, frontier, recPt) {
  const xy = (c) => ({ x: c.accuracy_en_mean, y: rtfFwd(c.batch_rtf_median), _cell: c });
  return [
    { label: 'Wizard pick', data: recPt.map((p) => ({ ...p, y: rtfFwd(p.y) })),
      backgroundColor: C.accent, borderColor: C.accent, borderWidth: 2.5, pointRadius: 9, pointHoverRadius: 10, pointStyle: 'crossRot' },
    { label: 'Best trade-off', data: frontier.map(xy),
      backgroundColor: C.ok, borderColor: C.ok, borderWidth: 1, pointRadius: 5, pointHoverRadius: 6, pointStyle: 'rectRot' },
    { label: 'Other measurements', data: pts.map(xy),
      backgroundColor: alpha(C.slate, 0.45), borderColor: alpha(C.slate, 0.8), borderWidth: 1, pointRadius: 3.5 },
  ];
}

function paretoOptions() {
  const y = FILTER_STATE.piecewiseRtf
    ? rtfYAxisConfig('Speed (× real time)')
    : { type: 'linear', min: 0, title: axisTitle('Speed (× real time)'), ticks: { callback: (v) => v + '×' } };
  return {
    responsive: true, maintainAspectRatio: false,
    plugins: {
      legend: { position: 'bottom', labels: { font: { size: 11 }, padding: 10 } },
      tooltip: { callbacks: { label: (i) => {
        const c = i.raw._cell;
        return [
          `${c.model} · ${BUILD_NAMES[c.build]}`,
          `Measured WER ${fmt3(c.accuracy_en_mean)} (worst clip ${fmt3(c.accuracy_en_max)}) · published ${fmtPct(registryWerFor(c))}`,
          `Batch ${fmt2(c.batch_rtf_median)}×`,
        ];
      } } },
      annotation: { annotations: {
        batchThr: gateLine(rtfFwd(PARETO_THRESH.batch), `${PARETO_THRESH.batch}×`, 'end'),
        // The accuracy gate uses published WER, a per-model constant, not the
        // measured mean on X. The two usually agree within a few points, so a
        // line at the Inaccurate cutoff is a useful reference, not the gate.
        accThr: { type: 'line', xMin: PARETO_THRESH.acc, xMax: PARETO_THRESH.acc, borderColor: C.warn, borderWidth: 1.25, borderDash: [4, 4] },
      } },
    },
    scales: {
      x: { min: 0, max: PARETO_THRESH.display_wer_cap, title: axisTitle('Measured English WER'), ticks: { callback: (v) => (+v).toFixed(2) } },
      y,
    },
  };
}

// ─── Checking the wizard's estimates ─────────────────────────────────────────
// Three hardware traits, each against measured speed (or a ratio), with the
// wizard's estimate as a dashed line. Where dots and line part, the estimate
// is wrong.
// Mirrors:
//   - GPU multipliers from ADR 0028 as first written (1× legacy / 2× integrated / 4× discrete)
//   - realtime_factor_cpu_avx2 anchors in crates/fono-stt/src/registry.rs (8-core VNNI reference)
//   - core_scale in crates/fono-core/src/hwcheck.rs
const REGISTRY_RF = {
  // Reference batch RTF: ultra7-258v, CPU, q8_0.
  'tiny':           40.0,
  'tiny.en':        52.0,
  'small':           8.7,
  'small.en':        3.3,
  'large-v3-turbo':  2.3,
  // base is not in the registry; its reference is the measured ultra7-258v
  // CPU q8_0 speed, so base points still line up on the cores chart.
  'base':           27.3,
  'base.en':        24.6,
};
function coreScale(cores) {
  // Linear up to 8 cores (at least 0.25), square root above (at most 1.6).
  // Every host here has AVX2, so the ISA factor is 1.
  const REF = 8.0;
  if (cores <= REF) return Math.max(0.25, cores / REF);
  return Math.min(1.6, Math.sqrt(cores / REF));
}
const GPU_X = { legacy: 0, integrated: 1, discrete: 2 };
const GPU_PREDICTED_MUL = { legacy: 1, integrated: 2, discrete: 4 };
const FAM_JITTER = { tiny: -0.18, base: -0.06, small: 0.06, turbo: 0.18 };
const famColor = (f) => ({ tiny: C.violet, base: C.blue, small: C.teal, turbo: C.pink }[f] || C.slate);
const FAMILY_SHAPE = { tiny: 'circle', base: 'triangle', small: 'rectRot', turbo: 'crossRot' };

const capCharts = [];
function buildCapabilityLadder() {
  capCharts.forEach((c) => c.destroy());
  capCharts.length = 0;
  const cells = filteredCells().filter((c) => SHIPPED_FAMILIES.has(c.model_family));
  buildCapGpu(cells);
  buildCapVnni(cells);
  buildCapCores(cells);
}
function famDatasets(byFam) {
  return FAMILY_ORDER.filter((f) => byFam[f] && byFam[f].length).map((f) => ({
    label: FAMILY_LABELS[f],
    data: byFam[f],
    backgroundColor: alpha(famColor(f), 0.8),
    borderColor: famColor(f),
    pointStyle: byFam[f].map((d) => quantShape(d.q)),
    pointRadius: 5, pointHoverRadius: 7,
  }));
}
function estimateLine(label, data, extra) {
  return { label, data, type: 'line', showLine: true, borderColor: C.ink3, backgroundColor: C.ink3,
    borderDash: [5, 5], borderWidth: 1.5, pointRadius: 0, fill: false, ...extra };
}
const capLogY = (title) => ({ type: 'logarithmic', ...(FILTER_STATE.hideLowRtf ? { min: 1 } : {}), title: axisTitle(title), grid: logGrid(), ticks: { callback: (v) => tickRtf(v) } });

// GPU ÷ CPU speed against GPU class: checks the ADR 0028 multipliers.
function buildCapGpu(cells) {
  const pairs = {};
  cells.forEach((c) => { const k = c.host + '|' + c.model; (pairs[k] = pairs[k] || {})[c.build] = c; });
  const byFam = {};
  Object.values(pairs).forEach((p) => {
    if (!p.cpu || !p.vulkan || !p.cpu.batch_rtf_median || !p.vulkan.batch_rtf_median) return;
    const gpu = HOST_GPU[p.cpu.host];
    if (!gpu) return;
    (byFam[p.cpu.model_family] = byFam[p.cpu.model_family] || []).push({
      x: GPU_X[gpu.cls] + (FAM_JITTER[p.cpu.model_family] || 0),
      y: p.vulkan.batch_rtf_median / p.cpu.batch_rtf_median,
      label: `${p.cpu.host} · ${p.cpu.model}`, q: p.cpu.quantization,
    });
  });
  const datasets = famDatasets(byFam);
  datasets.push(estimateLine('Wizard estimate',
    ['legacy', 'integrated', 'discrete'].map((c, i) => ({ x: i, y: GPU_PREDICTED_MUL[c] })),
    { pointStyle: 'crossRot', pointRadius: 6 }));
  capCharts.push(new Chart($('cap-gpu'), {
    type: 'scatter',
    data: { datasets },
    options: {
      responsive: true, maintainAspectRatio: false,
      plugins: {
        legend: { position: 'bottom' },
        tooltip: { callbacks: { label: (i) => `${i.raw.label || 'Estimate'}: ${fmt2(i.raw.y)}×` } },
      },
      scales: {
        x: { min: -0.5, max: 2.5, ticks: { stepSize: 1, callback: (v) => ['Older integrated', 'Integrated', 'Discrete'][Math.round(v)] || '' }, grid: { display: false } },
        y: capLogY('GPU speed ÷ CPU speed'),
      },
    },
  }));
}

// CPU q8_0 speed ÷ the wizard's estimate, with and without VNNI. The wizard
// applies no VNNI factor, so the estimate is a flat line at 1: dots above it
// on the VNNI side are speed the wizard does not credit.
function buildCapVnni(cells) {
  const KERNEL_X = { 'avx2-fallback': 0, 'vnni': 1 };
  const byFam = {};
  cells.filter((c) => c.build === 'cpu' && c.quantization === 'q8_0' && c.batch_rtf_median != null).forEach((c) => {
    const meta = HOST_META[c.host] || {};
    const anchor = REGISTRY_RF[c.model_base];
    if (!meta.cores || !anchor) return;
    const predicted = anchor * coreScale(meta.cores);
    (byFam[c.model_family] = byFam[c.model_family] || []).push({
      x: KERNEL_X[meta.quant_kernel || 'avx2-fallback'] + (FAM_JITTER[c.model_family] || 0),
      y: c.batch_rtf_median / predicted,
      label: `${c.host} · ${c.model}`, q: c.quantization,
    });
  });
  const datasets = famDatasets(byFam);
  datasets.push(estimateLine('Wizard estimate', [{ x: -0.4, y: 1 }, { x: 1.4, y: 1 }]));
  capCharts.push(new Chart($('cap-vnni'), {
    type: 'scatter',
    data: { datasets },
    options: {
      responsive: true, maintainAspectRatio: false,
      plugins: {
        legend: { position: 'bottom' },
        tooltip: { callbacks: { label: (i) => `${i.raw.label || 'Estimate'}: ${fmt2(i.raw.y)}× the estimate` } },
      },
      scales: {
        x: { min: -0.5, max: 1.5, ticks: { stepSize: 1, callback: (v) => ['Without VNNI', 'With VNNI'][Math.round(v)] || '' }, grid: { display: false } },
        y: capLogY('Measured ÷ estimated'),
      },
    },
  }));
}

// CPU speed ÷ the model's reference speed, against physical cores. The dashed
// curve is core_scale(x); distance from it is the estimate's error.
function buildCapCores(cells) {
  const byFam = {};
  cells.filter((c) => c.build === 'cpu' && c.batch_rtf_median != null).forEach((c) => {
    const cores = (HOST_META[c.host] || {}).cores;
    const anchor = REGISTRY_RF[c.model_base];
    if (!cores || !anchor) return;
    (byFam[c.model_family] = byFam[c.model_family] || []).push({
      x: cores, y: c.batch_rtf_median / anchor, label: `${c.host} · ${c.model}`, q: c.quantization,
    });
  });
  const datasets = famDatasets(byFam);
  const curve = [];
  for (let x = 1; x <= 20; x += 0.5) curve.push({ x, y: coreScale(x) });
  datasets.push(estimateLine('Wizard estimate', curve));
  capCharts.push(new Chart($('cap-cores'), {
    type: 'scatter',
    data: { datasets },
    options: {
      responsive: true, maintainAspectRatio: false,
      plugins: {
        legend: { position: 'bottom' },
        tooltip: { callbacks: { label: (i) => `${i.raw.label || 'Estimate'}: ${fmt2(i.raw.x)} cores, ${fmt2(i.raw.y)}×` } },
      },
      scales: {
        x: { min: 0, max: 20, ticks: { stepSize: 2 }, title: axisTitle('Physical cores') },
        y: capLogY('Measured ÷ reference speed'),
      },
    },
  }));
}

// ─── Try your own limits (decision quadrants) ────────────────────────────────
const QUAD_DEFAULTS = { maxWer: 0.10, minRtf: 2.0, bestPerHost: false, lang: 'en' };
const QUADRANT_STATE = { ...QUAD_DEFAULTS, quants: { fp16: true, q8_0: true, q5_1: true, q5_0: true } };
let quadrantChart = null;

const LANG_NAMES = {
  en: 'English', ro: 'Romanian', fr: 'French', es: 'Spanish', de: 'German',
  it: 'Italian', zh: 'Chinese', ja: 'Japanese', pt: 'Portuguese', ru: 'Russian',
};
const langName = (l) => LANG_NAMES[l] || l.toUpperCase();

// Accuracy in the selected language. English falls back to accuracy_en_mean
// for entries without the per-language map.
function cellWer(c) {
  const lang = QUADRANT_STATE.lang;
  const m = c.accuracy_per_lang || {};
  if (m[lang] != null) return m[lang];
  if (lang === 'en' && c.accuracy_en_mean != null) return c.accuracy_en_mean;
  return null;
}

// "Best per machine": the larger model wins, then the lower WER.
const FAMILY_RANK = { tiny: 1, base: 2, small: 3, turbo: 4 };
function pickBestPerHost(cells) {
  const byHost = {};
  cells.forEach((c) => {
    const cur = byHost[c.host];
    if (!cur) { byHost[c.host] = c; return; }
    const ra = FAMILY_RANK[c.model_family] || 0, re = FAMILY_RANK[cur.model_family] || 0;
    if (ra > re || (ra === re && (cellWer(c) ?? 1) < (cellWer(cur) ?? 1))) byHost[c.host] = c;
  });
  return Object.values(byHost);
}

// Point space is (WER, batch RTF): top left is best, bottom right worst.
const QUAD_DEFS = [
  { key: 'ship', label: 'Within both limits', dot: 'ok', cond: (c, s) => cellWer(c) <= s.maxWer && c.batch_rtf_median >= s.minRtf },
  { key: 'fast', label: 'Fast but inaccurate', dot: 'warn', cond: (c, s) => cellWer(c) > s.maxWer && c.batch_rtf_median >= s.minRtf },
  { key: 'slow', label: 'Accurate but slow', dot: 'mid', cond: (c, s) => cellWer(c) <= s.maxWer && c.batch_rtf_median < s.minRtf },
  { key: 'bad', label: 'Misses both', dot: 'fail', cond: (c, s) => cellWer(c) > s.maxWer && c.batch_rtf_median < s.minRtf },
];

function buildDecisionQuadrants() {
  const s = QUADRANT_STATE;
  const cells = filteredCells().filter((c) => c.batch_rtf_median != null && cellWer(c) != null && s.quants[c.quantization] !== false);
  $('quad-wer-val').textContent = s.maxWer.toFixed(2);
  $('quad-rtf-val').textContent = s.minRtf.toFixed(1) + '×';

  const buckets = { ship: [], fast: [], slow: [], bad: [] };
  cells.forEach((c) => { const q = QUAD_DEFS.find((d) => d.cond(c, s)); if (q) buckets[q.key].push(c); });
  if (s.bestPerHost) Object.keys(buckets).forEach((k) => { buckets[k] = pickBestPerHost(buckets[k]); });
  buildQuadrantDrill(buckets);
  if (typeof Chart === 'undefined' || !fontsReady) return;

  // X range: fit the data, between 0.2 and 1.0.
  const xs = cells.map(cellWer);
  const xMax = Math.max(0.2, Math.min(1.0, Math.ceil(((xs.length ? Math.max(...xs) : 0.2) + 0.05) * 10) / 10));
  const byFamily = {};
  [].concat(buckets.ship, buckets.fast, buckets.slow, buckets.bad).forEach((c) => {
    (byFamily[c.model_family || 'unknown'] = byFamily[c.model_family || 'unknown'] || []).push(c);
  });
  updateRtfTop(cells.map((c) => c.batch_rtf_median));
  const datasets = FAMILY_ORDER.filter((f) => (byFamily[f] || []).length).map((f) => ({
    label: `${FAMILY_LABELS[f]} (${byFamily[f].length})`,
    data: byFamily[f].map((c) => ({ x: cellWer(c), y: rtfFwd(c.batch_rtf_median), _cell: c })),
    backgroundColor: alpha(famColor(f), 0.75),
    borderColor: famColor(f),
    borderWidth: 1.5,
    pointStyle: FAMILY_SHAPE[f],
    pointRadius: 6,
    pointHoverRadius: 10,
    // Chart.js reads `pointHitRadius`; `hitRadius` is silently ignored, which
    // would make the tooltip fire only exactly on the dot.
    pointHitRadius: 8,
  }));
  const top = rtfFwd(RTF_TOP * 10);
  const box = (x0, x1, y0, y1, colour) => ({ type: 'box', xMin: x0, xMax: x1, yMin: y0, yMax: y1, backgroundColor: colour, borderWidth: 0, drawTime: 'beforeDatasetsDraw' });
  const ann = {
    qShip: box(0, s.maxWer, rtfFwd(s.minRtf), top, alpha(C.ok, 0.10)),
    qFast: box(s.maxWer, 1, rtfFwd(s.minRtf), top, alpha(C.warn, 0.05)),
    qSlow: box(0, s.maxWer, 0, rtfFwd(s.minRtf), alpha(C.blue, 0.05)),
    qBad: box(s.maxWer, 1, 0, rtfFwd(s.minRtf), alpha(C.accent, 0.06)),
    werLine: { type: 'line', xMin: s.maxWer, xMax: s.maxWer, borderColor: C.ink3, borderWidth: 1, borderDash: [4, 4], label: lineLabel(`WER ≤ ${s.maxWer.toFixed(2)}`, 'start') },
    rtfLine: { type: 'line', yMin: rtfFwd(s.minRtf), yMax: rtfFwd(s.minRtf), borderColor: C.ink3, borderWidth: 1, borderDash: [4, 4], label: lineLabel(`≥ ${s.minRtf.toFixed(1)}×`, 'end') },
  };
  if (quadrantChart) quadrantChart.destroy();
  quadrantChart = new Chart($('quadrant-chart'), {
    type: 'scatter',
    data: { datasets },
    options: {
      responsive: true, maintainAspectRatio: false,
      // 'point' hit-testing uses each dot's drawn area. 'nearest' would
      // measure distance in log space on the Y axis and pick a neighbour.
      interaction: { mode: 'point', intersect: true },
      hover: { mode: 'point', intersect: true },
      plugins: {
        legend: { position: 'bottom' },
        tooltip: {
          position: 'nearest',
          callbacks: {
            // The title counts overlapping cells; each label names one.
            title: (items) => (items.length > 1 ? `${items.length} measurements here` : ''),
            label: (i) => {
              const c = i.raw._cell;
              return [
                `${hostName(c.host)} · ${BUILD_NAMES[c.build]} · ${c.model}`,
                `WER ${fmt3(cellWer(c))} (${langName(QUADRANT_STATE.lang)}) · ${fmt2(c.batch_rtf_median)}×`,
              ];
            },
          },
        },
        annotation: { annotations: ann },
      },
      scales: {
        x: { type: 'linear', min: 0, max: xMax, title: axisTitle(`${langName(QUADRANT_STATE.lang)} word error rate (lower is better)`), ticks: { callback: (v) => (+v).toFixed(2) } },
        y: rtfYAxisConfig('Speed (× real time)'),
      },
    },
  });
}

function buildQuadrantDrill(buckets) {
  const MAX = 25;
  $('quad-drill').innerHTML = QUAD_DEFS.map((q) => {
    const items = buckets[q.key] || [];
    items.sort((a, b) => (cellWer(a) || 1) - (cellWer(b) || 1) || (b.batch_rtf_median || 0) - (a.batch_rtf_median || 0));
    const rows = items.slice(0, MAX).map((c) =>
      `<li><span class="name" title="${hostName(c.host)} · ${BUILD_NAMES[c.build]} · ${c.model}">${c.host} · ${BUILD_NAMES[c.build]} · ${c.model}</span>`
      + `<span>${fmt3(cellWer(c))}</span><span>${fmt2(c.batch_rtf_median)}×</span></li>`).join('');
    const more = items.length > MAX ? `<li class="empty">${items.length - MAX} more. Narrow the filters to see them.</li>` : '';
    const body = items.length ? `<ul>${rows}${more}</ul>` : '<p class="empty">Nothing at these limits.</p>';
    return `<div><h4><i class="dot ${q.dot}" aria-hidden="true"></i>${q.label}<span class="count">${items.length}</span></h4>${body}</div>`;
  }).join('');
}

function initQuadrantControls() {
  const werEl = $('quad-wer'), rtfEl = $('quad-rtf'), bestEl = $('quad-best-toggle'), langEl = $('quad-lang');
  QUADRANT_STATE.maxWer = parseFloat(werEl.value);
  QUADRANT_STATE.minRtf = parseFloat(rtfEl.value);
  werEl.addEventListener('input', () => { QUADRANT_STATE.maxWer = parseFloat(werEl.value); buildDecisionQuadrants(); });
  rtfEl.addEventListener('input', () => { QUADRANT_STATE.minRtf = parseFloat(rtfEl.value); buildDecisionQuadrants(); });
  bestEl.addEventListener('click', () => {
    QUADRANT_STATE.bestPerHost = !QUADRANT_STATE.bestPerHost;
    setPressed(bestEl, QUADRANT_STATE.bestPerHost);
    buildDecisionQuadrants();
  });
  langEl.addEventListener('change', () => { QUADRANT_STATE.lang = langEl.value; buildDecisionQuadrants(); });
  document.querySelectorAll('#limits button[data-quant]').forEach((b) => b.addEventListener('click', () => {
    const q = b.dataset.quant;
    QUADRANT_STATE.quants[q] = !QUADRANT_STATE.quants[q];
    setPressed(b, QUADRANT_STATE.quants[q]);
    buildDecisionQuadrants();
  }));
  $('quad-reset').addEventListener('click', () => {
    Object.assign(QUADRANT_STATE, QUAD_DEFAULTS);
    Object.keys(QUADRANT_STATE.quants).forEach((q) => { QUADRANT_STATE.quants[q] = true; });
    werEl.value = String(QUAD_DEFAULTS.maxWer);
    rtfEl.value = String(QUAD_DEFAULTS.minRtf);
    langEl.value = QUAD_DEFAULTS.lang;
    setPressed(bestEl, false);
    document.querySelectorAll('#limits button[data-quant]').forEach((b) => setPressed(b, true));
    buildDecisionQuadrants();
  });

  // Languages present in the data, English first, the rest by frequency.
  const counts = {};
  RAW_CELLS.forEach((c) => {
    const m = c.accuracy_per_lang || {};
    Object.keys(m).forEach((k) => { if (m[k] != null) counts[k] = (counts[k] || 0) + 1; });
    if (!('en' in m) && c.accuracy_en_mean != null) counts.en = (counts.en || 0) + 1;
  });
  const langs = Object.keys(counts).sort((a, b) => (a === 'en' ? -1 : b === 'en' ? 1 : counts[b] - counts[a]));
  if (!langs.length) langs.push('en');
  langEl.innerHTML = langs.map((l) => `<option value="${l}">WER in ${langName(l)}</option>`).join('');
  langEl.value = QUADRANT_STATE.lang in counts ? QUADRANT_STATE.lang : langs[0];
  QUADRANT_STATE.lang = langEl.value;
}

// ─── What was measured (coverage) ────────────────────────────────────────────
function buildCoverage() {
  const FAMS = ['tiny', 'base', 'small', 'turbo'];
  const groups = [];   // (build, family, language) column groups
  ['cpu', 'vulkan'].forEach((build) => FAMS.forEach((fam) => {
    (fam === 'turbo' ? ['multi'] : ['multi', 'en']).forEach((lang) => {
      groups.push({ build, fam, lang, quants: fam === 'turbo' ? ['fp16', 'q8_0', 'q5_0'] : ['fp16', 'q8_0', 'q5_1'] });
    });
  }));
  const cols = [];
  groups.forEach((g, gi) => g.quants.forEach((q, qi) => cols.push({ ...g, quant: q, gs: qi === 0, bs: qi === 0 && (gi === 0 || groups[gi - 1].build !== g.build) })));

  const builds = ['cpu', 'vulkan'];
  let h = '<thead><tr class="r-build"><th></th>'
    + builds.map((b) => `<th colspan="${cols.filter((c) => c.build === b).length}" class="bs">${b === 'cpu' ? 'CPU' : 'GPU (Vulkan)'}</th>`).join('') + '</tr>'
    + '<tr class="r-model"><th></th>'
    + groups.map((g, gi) => `<th colspan="${g.quants.length}" class="gs${gi === 0 || groups[gi - 1].build !== g.build ? ' bs' : ''}">${variantLabel(g.fam, g.lang)}</th>`).join('') + '</tr>'
    + '<tr class="r-quant"><th scope="col">Machine</th>'
    + cols.map((c) => `<th scope="col" class="${c.bs ? 'bs' : c.gs ? 'gs' : ''}">${c.quant.replace('_0', '').replace('_1', '')}</th>`).join('') + '</tr></thead><tbody>';

  HOSTS_BY_YEAR.forEach((host) => {
    h += `<tr><th scope="row">${hostName(host).replace(/^(Intel|AMD) /, '')}</th>`;
    cols.forEach((col) => {
      const sep = col.bs ? ' bs' : col.gs ? ' gs' : '';
      const m = RAW_CELLS.find((c) => c.host === host && c.build === col.build && c.model_family === col.fam && c.language === col.lang && c.quantization === col.quant);
      const where = `${hostName(host)}, ${BUILD_NAMES[col.build]}, ${variantLabel(col.fam, col.lang)}, ${col.quant}`;
      if (!m) { h += `<td class="c-0${sep}" title="${where}: not measured">·</td>`; return; }
      const iters = m.iterations_kept || 0;
      const errs = (m.errors || []).length > 0;
      const cls = errs ? 'c-err' : iters >= 2 ? 'c-2' : iters === 1 ? 'c-1' : 'c-0';
      h += `<td class="${cls}${sep}" title="${where}: ${iters} run${iters === 1 ? '' : 's'}${errs ? ', with errors' : ''}">${errs ? '!' : iters}</td>`;
    });
    h += '</tr>';
  });
  $('coverage').innerHTML = h + '</tbody>';
}

// ─── All measurements ────────────────────────────────────────────────────────
let sortCol = 'host', sortDir = 1;
function buildTable() {
  const rows = filteredCells().sort((a, b) => {
    const av = a[sortCol], bv = b[sortCol];
    if (av == null && bv == null) return 0;
    if (av == null) return 1;
    if (bv == null) return -1;
    if (typeof av === 'string') return av.localeCompare(bv) * sortDir;
    return (av - bv) * sortDir;
  });
  const dot = { comfortable: 'ok', borderline: 'warn', unsuitable: 'fail' };
  $('table-body').innerHTML = rows.map((c) => {
    const v = c.verdict || 'unsuitable';
    return `<tr>
      <td class="host">${c.host}</td><td>${BUILD_NAMES[c.build] || c.build}</td>
      <td>${c.model_family}</td><td>${c.language}</td>
      <td>${c.model}</td><td>${c.quantization || 'fp16'}</td>
      <td class="num">${fmt2(c.batch_rtf_median)}</td><td class="num">${fmt2(c.stream_rtf_median)}</td>
      <td class="num">${fmt1(c.ttff_s_median)}</td>
      <td class="num">${c.peak_rss_mib_median ? Math.round(c.peak_rss_mib_median) : '—'}</td>
      <td class="num">${fmt3(c.accuracy_en_mean)}</td>
      <td class="num">${c.delta_en_mean != null ? fmtSign(c.delta_en_mean) : '—'}</td>
      <td class="num">${c.approx_size_mib || '—'}</td>
      <td class="num">${c.iterations_kept || 0}/${c.iterations_total || 0}</td>
      <td><span class="verdict"><i class="dot ${dot[v] || 'fail'}" aria-hidden="true"></i>${v}</span></td>
    </tr>`;
  }).join('') || '<tr><td colspan="15">No measurements match the filters.</td></tr>';
  document.querySelectorAll('#data-table th[data-col]').forEach((th) => {
    if (th.dataset.col === sortCol) th.setAttribute('aria-sort', sortDir > 0 ? 'ascending' : 'descending');
    else th.removeAttribute('aria-sort');
  });
}
function initTableSort() {
  document.querySelectorAll('#data-table th[data-col] button').forEach((btn) => {
    btn.addEventListener('click', () => {
      const col = btn.parentElement.dataset.col;
      sortDir = col === sortCol ? -sortDir : 1;
      sortCol = col;
      buildTable();
    });
  });
}

// ─── Rendering ───────────────────────────────────────────────────────────────
let fontsReady = false;
function renderCharts() {
  if (typeof Chart === 'undefined') {
    document.querySelectorAll('.chart').forEach((el) => {
      if (!el.querySelector('.chart-msg')) el.insertAdjacentHTML('beforeend', '<div class="chart-msg">The chart library did not load. Tables on this page still work.</div>');
    });
    buildDecisionQuadrants();
    return;
  }
  if (!fontsReady) return; // the first draw waits for Fono Sans; see init()
  applyChartDefaults();
  buildSpeedSweep();
  buildQuantSpeedup();
  buildCpuVulkan();
  buildSpeedAccuracy();
  buildPareto();
  buildCapabilityLadder();
  buildDecisionQuadrants();
}
// Called on every filter change.
function renderAll() {
  buildVerdictHeatmap();
  buildTable();
  renderCharts();
}

(function init() {
  readTheme();
  readHash();
  initFilterBar();
  initQuadrantControls();
  initTableSort();
  buildFacts();
  buildPicksSummary();
  buildFindings();
  buildCoverage();
  buildVerdictHeatmap();
  buildTable();
  buildDecisionQuadrants();
  // Canvas text keeps whatever font was loaded when it was drawn, so the
  // first chart draw waits for the page font.
  const fontLoad = document.fonts && document.fonts.load ? document.fonts.load('500 12px "Fono Sans"') : Promise.resolve();
  fontLoad.catch(() => {}).then(() => { fontsReady = true; renderCharts(); });
  document.addEventListener('fono-theme', () => { readTheme(); renderCharts(); });
  console.assert(RAW_CELLS.every((c) => c.host && c.build && c.model), 'cell missing required key');
})();
