# Larger-than-RAM LLM Inference for Fono — Unified Research Plan (v4)

**This plan supersedes and merges** `2026-07-21-fono-larger-than-ram-llm-research-v3.md`
(the original campaign, Phases 0–6) and
`2026-07-21-fono-larger-than-ram-llm-research-next-v1.md` (the follow-on campaign,
Phases 7–12). It carries forward every completed result from v3, folds in the
forward-looking phases from next-v1, and **re-prioritises the whole effort around
the DwarfStar (`github.com/antirez/ds4`) evidence** of what actually delivers major
wins. Read this file; the two sources are retained only for history.

## Objective

Unlock the capability for Fono to run models **larger than available RAM** at
**acceptable interactive speeds**, keeping the resident floor (attention, router,
embeddings, shared experts) in fast memory and streaming the cold routed-expert
mass from SSD. Evaluate every technique that makes sense — stock `llama.cpp`
knobs, OS tricks, source-level fork modifications, quantization, the iGPU path,
and speculation — in the isolated workbench at `../llm-testing`
(`/mnt/nvme0n1p5/Work/llm-testing`).

Deliverables: (1) a reproducible **machine-independent** harness; (2) a ranked
table of techniques by tokens/sec-per-byte-of-RAM **and quality**; (3) a concrete
Fono integration proposal respecting the binary-size budget and Fono's per-role
(polish vs assistant) model-selection design.

## Status snapshot (what is already settled)

**Proven — the core mechanism works.** With a `GGML_CPU_REPACK=OFF` build,
`mmap` gives a graceful larger-than-RAM streaming band on two MoEs
(gemma-4-26B-A4B, Qwen3.6-35B-A3B): usable interactive decode down to ~40 %
resident, no OOM. The **stock default build cannot do this** — it repacks Q4_0
into non-evictable anonymous RAM and force-disables mmap, OOMing in seconds under
any cap below model size. **Shippable finding #1: build without repack + mmap on.**

**Three "read/compute cleverer" levers tested NEGATIVE** (all in `notes/phase4*.md`):
1. **Async expert prefetch** (`MADV_WILLNEED`, Task 4.1): ~3–6 % *slower*. MoE
   decode is compute-light, kernel readahead already fetches each contiguous
   ~3 MB expert block, and tight caps are reclaim-bound — no I/O to hide.
2. **Managed hot-expert cache vs OS LRU** (Task 4.2): a statically/calibration-
   derived pinned cache is **2.5× worse than plain OS-LRU** on the CPU+mmap path,
   because expert selection is strongly input-dependent (only 20–40 % hot-set
   overlap across inputs) and the OS page cache already adapts online, within
   ~25 % of an oracle.
3. **E-core straggler / thread affinity**: `-t 8` (all 4P+4LPE cores) beats
   P-core-only pinning; llama.cpp's atomic work-stealing already neutralises the
   barrier skew.

**Residual axiom (drives everything below):** throughput is **bandwidth-bound and
already near the achievable serial rate** on the CPU+mmap path. The only levers
left are: **(A) read fewer cold bytes per token** (quantization — untested, and
per DS4 the single biggest win), **(B) raise effective memory-bandwidth
utilisation** (batch-1 decode uses only ~45–50 % of practical LPDDR5X — the iGPU's
latency hiding is the classic fix), and **(C) produce more tokens per weight pass**
(speculation — DS4 reports marginal). Latency-hiding on the CPU path is dead.

## DwarfStar (DS4) reconciliation — why our negatives and DS4's wins agree

DS4 is a live, high-quality reference for exactly this problem (DeepSeek V4
Flash / GLM 5.2 streaming on Mac/CUDA/ROCm). It is essential to understand **why
its shipped tricks do not contradict our negatives**, so we chase the right wins:

- **DS4's managed expert cache + static hotlist lives in GPU-visible memory
  (Metal/CUDA/ROCm), where there is NO OS demand-paging.** On that path a managed
  cache is the *only* paging mechanism — it is not competing with an OS page
  cache, so it cannot "lose to LRU" the way it does on our CPU+mmap path. DS4's
  80 %-of-working-set sizing and "reserve two full routed layers" headroom are
  **OOM-safety** accounting for unified memory, not a claim of beating LRU. → Our
  Task 4.2 negative stands **for the CPU path**; the managed cache is re-scoped in
  this plan to the **iGPU path** (Phase 8), where it becomes necessary again.
- **DS4's actual major win is asymmetric imatrix routed-expert quantization**, not
  the cache: routed experts at `IQ2_XXS` (up/gate) + `Q2_K` (down) — i.e. ~2-bit —
  while shared experts, attention, router, and embeddings stay `Q8/F32`. Routed
  experts are the majority of model bytes (our profiling: **87–89 %** of the
  streamed mass), so 2-bit routed quant roughly **halves cold_bytes/token** at
  *verified* quality (DS4 gates every quant on a 100-case fixture). **This is the
  untested lever most likely to be a major win, and it applies to BOTH the CPU and
  iGPU paths.** It becomes Phase 6, the top priority.
- **DS4 proves 2-bit routed quant is safe only with a quality gate.** DeepSeek/GLM
  "tolerate aggressive routed quantization"; our models (gemma-4-26B, Qwen3.6-35B)
  may not tolerate it equally. Hence a **quality harness is a prerequisite**
  (Phase 5) — byte savings are never scored in isolation.
- **DS4's speculation (DSpark/MTP) is honestly reported as marginal.** We treat it
  the same: measure net-of-residency, keep behind a flag (Phase 9).
- **DS4's distributed / tensor-parallel / multi-GPU serving modes are out of scope**
  for Fono's single-desktop single-binary ethos. Useful only as a reference
  ceiling (Phase 10).

## The major-wins thesis (ranked by expected value)

1. **Asymmetric 2-bit routed-expert imatrix quant (Phase 6).** Biggest, universal
   (CPU + iGPU), directly halves the dominant cold-byte term. Gated on quality.
2. **iGPU decode for utilisation (Phase 8).** Batch-1 decode is latency-bound at
   ~50 % BW util on CPU; a GPU hides latency and can push toward the ~70 GB/s
   ceiling (≈2× decode) on the *same* shared memory — directly answers the user's
   "faster on an iGPU laptop?" question. Valuable **independently of streaming**:
   a faster fits-in-RAM point enables the smaller-model-faster trade per role.
   The managed expert cache (reconciled from Task 4.2) belongs here.
3. **Quant × cache/util interaction (Phases 6–8).** Smaller experts ⇒ more fit
   resident ⇒ fewer misses; the levers multiply.
4. **Speculation (Phase 9).** Honest, likely marginal; measure before betting.

## Governing model

```
time/token ≈ (cold_bytes_from_ssd / SSD_BW_eff)
           + (hot_bytes_from_ram  / (RAM_BW * util))
tokens_out/sec ≈ accept_factor / (time/token)
```

Attack surfaces map to phases: shrink `cold_bytes_from_ssd` (Phase 6 quant; Phase 7
OS tricks), raise `util` toward 1.0 (Phase 8 iGPU), raise `accept_factor` above 1.0
(Phase 9 speculation). Every task is judged first by **cold_bytes/token** (the
portable, ±2 % metric) and — new since v3 — by a **quality score**, since tok/s on
the reference laptop is power/thermal-bound (±40 %) and unsuitable for fine deltas.

## Scope guards

- **Not tuned to one machine or model.** The rig is a reference only; RAM is
  *emulated* via cgroups; the headline metric is cold_bytes/token, from which tok/s
  on any SSD/RAM combo is predicted. Rig constants: practical RAM BW ~75 GB/s,
  SSD ~14 GB/s (≥1 MB reads).
- **License is out of scope for the concept phase** (models chosen on technical
  merit, encumbered weights allowed). The license/productization check is deferred
  to Phase 11.
- **Binary size is the top project priority.** Prefer C/C++-side fork changes over
  new Rust deps; any binary-affecting change gates on `./tests/check.sh
  --size-budget`. iGPU (Vulkan/SYCL) is an **optional feature/build**, measured
  against the budget before any ship decision.
- **Dense larger-than-RAM is out of scope.** Dense decode touches every weight
  every token, so streaming gives `tok/s ≈ SSD_BW / non_resident_bytes` — ~0.5–1.4
  s/token even at mild over-RAM ratios, with no hot set to cache and no iGPU help
  for the SSD term. Only MoE can stream experts. Dense models remain the
  fits-in-RAM tier (small dense on iGPU), covered as a control in Phases 1/8.
- **Cold/warm is a spectrum bracketed by two endpoints.** Every config is reported
  at both: cache-drop-before-run (worst realistic case — desktop use evicted the
  warm set) and repeat-without-drop (best case — warm steady state). Degradation
  between them is monotonic on the mmap path (Phase 2 band), so intermediate
  warmth interpolates; no synthetic co-tenancy loads are simulated.

## Fono model-selection design this must respect

Fono selects local LLMs **per role** (polish/F7, assistant/F8). The registry
`shared_model()` (`crates/fono-core/src/llama_backend.rs:76-97`) already implements
the intended rule: **same file for both roles → one shared `Arc<LlamaModel>`**
(single mmap/resident set); **different files → two independent loads**. The
`LlamaBackend::init()` singleton (`:42-52`) is a separate hard constraint (second
init panics) and stays single always.

**Caveat this project touches:** the cache key is the canonical path and reuses the
**first-loaded `LlamaModelParams`** (`:67-72`). Harmless today (both roles load
`default()`), but once per-role offload/quant/iGPU knobs exist, "same file with
different params" would silently share the first variant — the key must then
include the offload-relevant params (Phase 11).

## Implementation Plan

### Phase 0 — Workbench & machine-independent harness — DONE

- [x] Task 0.1. Scaffold `../llm-testing/` (`models/ runtimes/ harness/ results/
  notes/`) + README with the fixed methodology.
- [x] Task 0.2. Baseline `llama.cpp` CPU build in `runtimes/` (commit `76f46ad`).
- [x] Task 0.3. **RAM emulation** via cgroup v2 (`harness/ram-run.sh`: `memory.max`
  + swap off, reports disk bytes via `io.stat`, peak RSS, OOM, wall). Validated
  (300 MiB read → 315 MB reported).
- [x] Task 0.4. **Metrics collector** (`harness/run-bench.sh`): decode/prefill
  tok/s, RSS, faults, disk read bytes, derived **cold_bytes_per_token**; rig
  RAM_BW/SSD_BW probes in `harness/hw-probe/`. `COOLDOWN=<s>` between repeats
  (thermal isolation).
- [x] Task 0.5. Fixed workloads (polish/assistant/longctx), fixed seed + token
  count, cache drop between runs, median + spread.

### Phase 1 — Model & workload matrix (technical merit) — PARTIAL

- [ ] Task 1.1. Span the space: total/RAM ratio (1.2×/2×/4×), active-param ratio
  (dense control vs sparse MoE), expert count/size.
- [x] Task 1.2. Motivating targets acquired + streamed: **gemma-4-26B-A4B**
  (gemma4, QAT Q4_0, 14.4 GB), **Qwen3.6-35B-A3B** (qwen35moe, IQ4_XS, 17.7 GB).
  Ornith-1.0-35B sized (MIT, qwen3_5_moe→qwen35moe, ~21 GB Q4) but not downloaded;
  397B-class deferred.
- [ ] Task 1.3. Multiple quantizations per model (Q4_K_M, IQ3, IQ2, Q2_K) + KV
  quant — now largely subsumed by Phase 6 (the quant campaign).
- [x] Task 1.4. Static profiles recorded: gemma-4-26B = 89.1 % expert-FFN / 10.9 %
  resident, per-expert 1.06–2.18 MB (fast read regime); Qwen3.6-35B = 87.2 % /
  12.8 %, per-expert sub-tensors 544 KB (just below 1 MB — flag for read-size).
- [ ] Task 1.5. Two role-deployment **scenarios** tested throughout: (A) **shared**
  — both roles same over-RAM model (one resident copy); (B) **distinct** — two
  models concurrently (split RAM budget + I/O contention).
- [ ] Task 1.6. **Acceptance thresholds** (proposed: polish ≥ ~10 tok/s, assistant
  ≥ ~5–8 tok/s), evaluated under both scenarios. *User confirmation still open.*

### Phase 2 — Stock llama.cpp knobs — DONE

- [x] Task 2.1. mmap baseline sweep — **KEY FINDING**: default `GGML_CPU_REPACK=ON`
  repacks Q4_0 to anon RAM + disables mmap → OOM under any cap < model size. Build
  `-DGGML_CPU_REPACK=OFF` → file-backed mmap → graceful band (gemma 19.5→1.5 t/s
  fits→3 G; ~7 t/s at 40 % resident).
- [x] Task 2.2. `--n-cpu-moe`/`-ot`: **CPU↔GPU no-ops on a CPU build**; the
  RAM/SSD split comes from mmap + OS page cache.
- [ ] Task 2.3. Anti-pattern controls (`--mlock` over-RAM; `n_gpu_layers` w/ GPU) —
  fold the GPU part into Phase 8.
- [x] Task 2.4. Quant + KV-quant + batch/threads: flash-attn + KV-quant within
  noise (KV already tiny via SWA+GQA); `-dio` OOMs (non-mmap path). No stock free
  lunch for this model class.
- [x] Task 2.5. Ranked stock configs (scenario A): tok/s power/thermal-bound
  (±40 %); cold_bytes/token stable (±2 %). Ship-today = no-repack + mmap. Scenario
  B still TODO (moves to Task 1.5 coverage).

### Phase 3 — llama.cpp source mods (fork) — clever-IO levers CLOSED

- [x] Task 3.1 (was 4.1). Async expert prefetch — **NEGATIVE** (see snapshot).
  Fork branch `phase4-expert-prefetch`, commit `035ec7b08`.
- [x] Task 3.2 (was 4.2). Managed CPU-path expert cache vs OS LRU — **NEGATIVE, do
  not build on CPU** (see snapshot + reconciliation). Instrumentation
  `GGML_EXPERT_LOG` committed (`4dd3348be`) — reused in Phases 5/6/8.
- [~] Task 3.3 (was 4.3). Speculative expert loading from router logits —
  **deprioritised** (fails for the same compute-light reason as 3.1). Revisit only
  if Phase 8 changes the compute/IO balance.
- [→] Task 3.4. Expert-friendly on-disk layout (≥1 MB aligned blobs) — **merged
  into Phase 6** (layout is produced by the quant/repack tooling there). Relevant
  for Qwen3.6's 544 KB sub-tensors.

### Phase 4 — OS / filesystem tricks — OPEN (lower priority)

- [ ] Task 4.1. Readahead tuning (`read_ahead_kb`, `blockdev --setra`).
- [ ] Task 4.2. madvise policy probe (`MADV_RANDOM`/`WILLNEED`/THP via shim).
- [ ] Task 4.3. **Compressed RAM tier (zram/zswap)** — a middle tier between RAM
  (~75 GB/s) and SSD (~14 GB/s); most relevant to scenario B. Trades CPU for
  effective RAM, needs no model changes.
- [ ] Task 4.4. O_DIRECT loader vs page-cache mmap; confirm model on fastest device.
- [ ] Task 4.5. Re-rank OS tricks on the Phase 2 Pareto front.

### Phase 5 — Build `fono-benchmark`: the unified scorecard harness (prerequisite for Phase 6)

**What it is.** One tool, one command: point it at a model (+ a config + a technique
being tested) and get back a **single scorecard row** covering every axis of the
decision — *can it do the job* (capability), *what does it cost to run* (performance
& resources), and *what were we testing* (experiment annotation). This is the
measurement instrument for the whole rest of the project: every later phase (quant,
scenario B, iGPU, speculation) produces its evidence by running models through
`fono-benchmark` and comparing scorecards. Lives in `../llm-testing` for now; may
later graduate into a user-facing "which model fits my machine?" helper — but that is
a Phase-11 productization decision, kept out of the shipped binary until then.

**Framing correction (supersedes the earlier drift/KL design).** We do NOT gate on
fidelity-to-the-full-precision-model. The full-precision model is unshippable on the
target machine, so "how far did the quant drift from it" answers the wrong question.
The gate is **absolute task success**: given the model that actually fits and runs,
*can it still do the work?* (A cheap KL/perplexity check MAY be kept as an optional
early tripwire, but it is not the decision metric.)

**Design invariant that makes it affordable — measure quality once, join to the perf
sweep.** A model's *outputs* depend only on `(model, quant)`; RAM cap, thread count,
build (repack vs no-repack, a lossless layout change), and SSD streaming change only
*speed*, never the tokens produced. So the expensive capability suite runs **once per
`(model, quant)`** and is **joined** to the cheap per-config performance sweep on that
key. No re-running Opus for every RAM cap.

- [x] Task 5.1. **Performance & resource meter.** *(DONE — `harness/steady-cold.sh` (two-length steady-state) + RAPL energy in `ram-run.sh`.)*
  New `steady-cold.sh` runs the same config at two decode lengths (N1<N2) and takes
  `Δrbytes/(N2−N1)`, **cancelling the one-time load+prefill** the Phase-0 single-length
  metric conflated. **Major correction:** the old single-length `cold_bytes/tok` was
  inflated ~8–11×. gemma-4-26B @6G steady-state: **v1 = 66 MB/tok (was 539), v1.5 =
  39 MB/tok (was 439)** — *ranking and every Phase-6 verdict preserved* (v1.5 still
  −41% vs v1). Physical finding: at 6G (≈55–60% resident) SSD is ~2–2.5% utilised —
  decode is **fault/eviction-latency-bound, not bandwidth-bound** at moderate over-RAM
  ratios (explains why prefetch 4.1 found nothing to overlap). RAPL package energy
  (`/sys/class/powercap/intel-rapl:0`, wraparound-handled) surfaced as
  `ss_energy_j_per_tok`. Remaining (deferred): warm+cold pair endpoints, TTFT, and
  wiring the steady meter into the main `fono-bench` sweep.
- [x] Task 5.2. **Portable RAM emulator (mlock fallback).** DONE —
  `harness/mlock-run.sh` + `harness/hw-probe/ballast.c`. Chunked `mmap`+`mlock`
  physically removes pages, so it constrains the iGPU path that escapes memcg.
  Was promoted to a blocking prerequisite for Tasks 8.3/8.4 because Task 8.5 found
  DRM/`xe` buffer objects are **not charged to cgroup-v2 accounting** — an 11 GiB
  model ran at full speed under a 1 GiB `ram-run.sh` cap.
  **Validated:** dense 9B at `-ngl 99`, target 18G, gave `emulated_total` exactly
  18432 MiB and tg16 14.81 t/s against a 14.67 t/s unconstrained baseline, so the
  emulator does not distort the measurement; an infeasible 6G target is refused.
  **This cost a live desktop session to get right** (the global OOM killer took 8
  Firefox processes, pipewire, wireplumber, dbus-daemon, the xdg portals,
  `systemd --user` and the user's own `fono`). Two errors caused it: sizing the
  ballast from `MemAvailable` instead of `MemTotal`, and — much worse — giving the
  ballast `oom_score_adj=-1000`, which does not reduce pressure but redirects the
  killer at the user's session. The tool now orders victims workload `+1000` →
  ballast `+500` → desktop last, runs a `MemAvailable` watchdog, refuses targets
  without 3 GiB of slack, and fails the run if the constraint broke. Also
  corrected: **the rig has 30.8 GiB of RAM**; the 23.12 GiB figure is the Vulkan
  heap budget. See `../llm-testing/notes/phase8.md`.
  **Still owed by the original spec:** the non-root / non-Linux path, which is
  what de-risks macOS and Windows. The current script needs root for `mlock` and
  `drop_caches`.
- [x] Task 5.4. **Instrument the benchmark runner so a bad measurement announces
  itself.** DONE — four guards in `harness/run-bench.sh` plus the interleaving
  driver `harness/compare.sh`. Each guard exists because an earlier result in
  this plan was false:
  1. **Emulator selection.** The runner sent *every* run through `ram-run.sh`,
     whose cgroup cap Task 8.5 proved does not bound DRM buffers — so it would
     have reproduced the 1 GiB-cap false positive automatically, for any caller.
     A capped run with `-ngl N>0` now switches to `mlock-run.sh`, and rows carry
     a `runner` column because the two take different units (a run cap vs an
     emulated whole-machine size).
  2. **Bandwidth bracketing** — kept, but **demoted**. `membw` READ before and
     after each repeat, recorded with the spread, tolerance calibrated to 5 %.
     The stable-only median it originally fed is **removed**: the probe is itself
     clamped by the power limit below (81 GB/s idle, 28–58 GB/s straight after a
     saturating run), so on a flat power-steady series it flagged 4 of 5 rows and
     would have replaced an n=5 median with an n=2 one. The flag now means only
     "this row's absolute GB/s is not a ceiling measurement".
  3. **Power-regime separation** — the guard that actually fixed the rig. Warm-up
     repeats run and are discarded so the measured ones sit in one regime;
     `avg_pkg_w` and `pl1_w` are recorded per row; the summary names the regime
     and warns when power drifts across repeats. `COOLDOWN` now defaults to **0**,
     down from 30 s, because a gap longer than the averaging window defeats the
     warm-up by restoring each repeat's burst allowance.
  4. **Declining-trend detection**, unit-tested against six series. Needed
     because guard 2 is blind to the dominant effect.
  Also fixed two live harness bugs: a typo'd `-m` path ran the full repeat loop
  and appended a junk row per repeat instead of failing (no model-existence
  check), and a refused emulator crashed on a missing stats file instead of
  reporting that the run never started. `results/bench.csv` widened 17 → 25
  columns with all historical rows padded.
  **A third bug appeared while validating the driver, and it is the interesting
  one:** `compare.sh` appended 25-field rows under the 24-field header
  `run-bench.sh` had written, silently misaligning 22 rows — the two writers each
  carried their own copy of the schema and one was updated. The schema now lives
  in `harness/bench-schema.sh` and both source it, because a table definition
  with two owners has none.
  **The cause of the drift is found, and my first diagnosis was backwards.** It
  is the **enforced 14 W sustained package limit over a 28 s window**, with
  bursts to 37 W — read from `intel-rapl-mmio:0`, not `intel-rapl:0`, whose 37 W
  is not the limit the firmware applies. So "14 W of a ~37 W budget, therefore
  not power-capped" was exactly wrong: 14 W *is* the cap. Decode runs ~17.5 tok/s
  at 20–22 W in burst and ~12.8 tok/s at 14.2 W clamped, and the worst readings
  of the session were transition runs straddling the two. Thermal throttling
  stays ruled out (1950 MHz flat, 54 °C). The limit itself moves — 14.0 W idle,
  17.0 W under load on the same boot — so it is re-read per row.
  **Validated:** a configuration that read 7.4, 6.0 and 10.4 tok/s across the
  session now reproduces to **1 %**, and the `-ngl` ladder that came out
  non-monotonic is monotonic when interleaved. See
  `../llm-testing/notes/phase8-method.md`.
- [x] Task 5.3. **Capability suite — absolute task success (the quality axis).** *(DONE — `capability.py` + `judge.py`; validated on gemma-4-26B: coding 8/8, polish 0.98.)*
  Graded two ways, objective wherever possible:
  - [x] **5.3a — Objective, machine-graded coding tasks (the backbone).** *(DONE — 8 tasks trivial→hard, run-the-code grading in an isolated `-I` subprocess.)* Give the
    model a small programming task; **execute its output against hidden unit tests**
    in a sandboxed subprocess (timeout, no network); score pass/fail (pass@1, greedy).
    No judge, no bias, deterministic, no API key. Span a **difficulty range** (trivial
    → moderate) so the scorecard reveals *where each shrink level falls off the cliff*,
    not just a blunt pass rate. Tasks slightly novel/mutated to test reasoning, not
    memorisation.
  - [x] **5.3b — Subjective tasks graded by a frontier judge (Claude Opus).** *(DONE — `judge.py`; polish scored deterministically via difflib, assistant via absolute rubric, API-key-gated on `ANTHROPIC_API_KEY`.)* For
    open-ended assistant answers, dictation-polish, and non-coding work, send task +
    model answer to a big hosted judge with an **absolute rubric** (correct? helpful?
    user-acceptable yes/no) — judged **on its own merits, not vs the full model**.
    API-key-gated; used only where machine-grading can't apply, to keep cost/noise
    down. Where polish has a clean target, prefer deterministic edit-distance scoring
    over the judge.
  - [ ] **5.3c — Coverage & scale.** *(PARTIAL — pipeline proven with a seed set: 8 coding + 2 polish (en/ro) + 2 assistant; still need to scale to ~100 cases.)* ≥~100 cases spanning coding (objective),
    general/instruction-following (judge), polish (deterministic where possible), and
    the supported spoken languages. Greedy/temp-0, fixed seeds/prompts for
    reproducibility.
- [x] Task 5.4. **Experiment-annotation layer (the ledger).** *(DONE — `results/runs.csv` + `--technique/--comment/--verdict/--build` on `fono-bench`; verdict is a fixed enum, comment is a CSV column.)* Every scorecard row
  carries: a free-text **comment** (the technique/hypothesis, e.g. "no-repack + mmap
  streaming"), a short **technique tag** (to group all runs of one experiment), full
  **build provenance** (llama.cpp commit + branch + the flags that matter, esp.
  repack on/off), **active env toggles + full command line**, date/host, and a
  fixed-vocabulary **verdict** (`win` / `neutral` / `negative`) + a pointer to the
  notes file. This makes the benchmark self-documenting and captures **negative
  results in the same place as the data that proves them** (prefetch, thread-affinity,
  static expert cache — and every future dead end). Comment/verdict are proper
  columns (spreadsheet/plot-safe), verdict is an enum.
- [x] Task 5.5. **Scorecard aggregator & deliverable.** *(DONE — `aggregate.py` joins on model filename, emits `cap_per_gib_ram` + `usable`, labels PORTABLE/MACHINE/DERIVED; validated on gemma scorecard.)* Join capability (per
  `model,quant`) to the perf sweep (per `model,quant,config`) plus the annotation
  layer → one unified scorecard (CSV+JSON). Emit the **derived decision numbers**:
  capability-per-GB-resident, capability-per-cold-byte, tok/s-per-GB, and a plain
  **usable-on-this-machine** verdict (fits AND fast-enough AND good-enough).
  **Resident-floor accounting:** the `cap_per_gib_ram` denominator is the true
  resident cost — floor (attention/embeddings/shared experts/router) + KV at the
  workload's context + minimum viable expert cache — NOT model size on disk;
  streaming makes routed experts cheap in RAM but the floor is incompressible and
  scales with the model. Label
  every field **portable** (capability, cold_bytes/token) vs **machine-specific**
  (tok/s, energy) so speed numbers are never quoted as universal. Keep axes explicit;
  no single collapsed "Fono score" (it hides the tradeoff) — the **Pareto front**
  (capability × cold_bytes/token × RAM) is the output.
- [x] Task 5.6. **Router/expert-activation tracer** — DONE.
  `GGML_EXPERT_LOG_COMPACT=1` (fork `build-prefetch`) emits a compact numeric line per
  layer `<layer> <expert_ids…>` (gate/gate_up only — skips the redundant up/down that
  select identical experts; works for gemma's fused `gate_up` and qwen's separate
  `gate`). Token boundaries implicit (col-1 resets to 0). Validated: 6-token trace →
  30 layers, 1508 unique (layer,expert) pairs = 39.3% of 3840 slots; approaches full
  coverage over a real corpus. Feeds imatrix-calibration coverage + future
  speculative-loading validation.

### Phase 6 — Reduce cold bytes/token via quantization (THE major win, quality-gated)

- [x] Task 6.1. **Asymmetric imatrix expert quant (DS4 recipe).** DONE (gemma-4-26B).
  Source = non-QAT Q8_0 (26.9 GB); imatrix from bartowski calibration_datav3 (100×512,
  disjoint from tasks). gemma-4 fuses gate+up → `ffn_gate_up_exps` + `ffn_down_exps`.
  **Result: thesis CONFIRMED.** v1 (gate_up IQ2_XXS / down Q4_0, 10.8 GB) holds quality
  (coding 9/10, polish 0.972) at **−33% cold_bytes/token @6G** → 7.4 vs 6.8 t/s.
  v2 (down→Q2_0, 8.66 GB) hits **−53% cold bytes, 11.9 t/s (1.75×)** but coding
  **collapses to 3/10** — the quality cliff. See notes/phase6.md, scorecard-phase6-asym.csv.
- [ ] Task 6.1-orig (original spec, kept for reference). Quantize only
  routed experts (up/gate `IQ2_XXS`, down `Q2_K`) while keeping
  attention/router/shared-experts/embeddings at `Q8/F32`; build the imatrix from a
  build the imatrix from a
  calibration corpus (reuse the Phase-5.6 traces + a DS4-style dataset). Measure
  cold_bytes/token AND the 5.3 capability score vs the uniform Q4_0/IQ4_XS baselines,
  at streaming caps, if quality holds. Use llama.cpp's quantiser in `runtimes/`;
  produce the GGUFs offline in the workbench. **All quants derive from the 5.3a
  F16 base and are scored against it — not from the QAT Q4_0 (which has no
  higher-precision reference).**
- [ ] Task 6.2. **Per-layer mixed precision.** "Last-K layers at higher precision"
  (DS4 `q2-q4-imatrix`) and any layer-sensitivity ordering from 6.1's imatrix.
  Cheap quality recovery for a small byte cost.
- [ ] Task 6.3. **Expert-friendly on-disk layout** (absorbed Task 3.4). Ensure each
  expert is a single ≥1 MB aligned blob to stay in the 14 GB/s read regime;
  especially check Qwen3.6's 544 KB sub-tensors don't fragment into slow reads.
- [ ] Task 6.4. **Quant × cache/util interaction.** Smaller experts ⇒ more fit a
  fixed budget ⇒ higher hit rate / more resident. Re-run the streaming band at
  each quant; report the joint Pareto front (cold_bytes/token × quality × RAM).
- [x] Task 6.5. **Do our models tolerate 2-bit routed quant?** DONE (gemma-4-26B): YES
  with a smart imatrix 2-bit; the earlier cliff was a *format* accident, now fixed.
  Progression: v1 (IQ2_XXS gate_up + Q4_0 down, 10.8 GB) = 9/10 coding; v2 (down→crude
  Q2_0, 8.66 GB) = 3/10 (cliff); ablation variant B (gate_up→crude Q2_0) = **0/10** →
  proved **FORMAT dominates, not bit-count** (same ~2 bits, smart i-quant fine / crude
  legacy quant destroys the model). Root cause: gemma's `ffn_down_exps` inner dim **704
  is not ÷256**, so Q2_K/IQ2_* can't tile it → silent fallback; only crude block-32/64
  types fit. **FIX BUILT & CONFIRMED — v1.5:** zero-pad routed inner dim 704→768 (bump
  `gemma4.expert_feed_forward_length`) so Q2_K tiles `down`; numerically exact (padded
  Q8 = byte-identical output), pure GGUF rewrite, no kernel change
  (`harness/pad-expert-ffn.py`). Result: **9.60 GB, coding 9/10, polish 0.969, −45% cold
  bytes & 1.54× decode @6G vs QAT Q4_0** — v1.5 Pareto-DOMINATES both v1 (smaller+faster,
  same quality) and v2 (recovers 3/10→9/10 at ~90% of v2 speed). Sensitivity order:
  gate_up > down. See notes/phase6.md "v1.5 — the padding fix".
- [x] Task 6.5b. **Second-model generalization (Qwen3.6-35B-A3B).** DONE. Confirms the
  recipe transfers to a different architecture. Qwen's routed experts are **separate**
  gate/up/down (not gemma's fused gate_up) and all natively **÷256** (down=512,
  gate/up=2048) → smart imatrix i-quants (Q2_K/IQ2_XXS) tile with **NO padding needed**;
  gemma's 704 problem was arch-specific. Asym quant (gate/up IQ2_XXS + down Q2_K, shared
  experts Q8_0) = **11.74 GB, coding 9/10** (matching the IQ4_XS 4-bit baseline and gemma
  v1/v1.5), polish intact, coherent. Universal rule holds: **sub-4-bit routed quant must
  use imatrix i-quants; pad non-÷256 tensors to keep them off crude legacy quants.** All
  four surviving models re-benchmarked with the steady-state meter into
  `scorecards/scorecard-final-unified.csv`. See notes/phase6.md "Qwen3.6 generalization".
- [ ] Task 6.5-orig. **Do our models tolerate 2-bit routed quant?** Explicit go/no-go
  per model against the 5.3 quality tolerance; if a model degrades, fall back to
  IQ3/mixed. This is the DS4 caveat made into a gate. **Imatrix-coverage gate
  (protects the verdict from a bad imatrix):** in an MoE, experts only accumulate
  imatrix statistics on inputs that route to them, so a low-coverage corpus
  silently mangles the untouched experts and would frame the *model* for a
  *calibration* failure. Before any negative verdict: (1) trace the calibration
  run itself (5.6 `GGML_EXPERT_LOG`) and report per-expert activation counts —
  near-zero-coverage experts mean the imatrix is blind there; (2) if coverage is
  poor or the quant fails 5.3, re-run once with an upgraded corpus (more chunks +
  code + supported-language slices) — if capability jumps, the imatrix was the
  bottleneck; only if it stays flat is "model doesn't tolerate 2-bit" a real
  verdict.
- [~] Task 6.6. **Generic-recipe rungs vs curated (the model-churn experiment).**
  Models change faster than curation; quantify what zero/low-curation gives up.
  **TOOLING BUILT (2026-07-22):** `harness/make-streamable.sh` — the consolidated
  offline authoring driver. Auto-detects routed-expert topology by name pattern
  (`ffn_*_exps`), handling both fused (`gate_up`, gemma) and separate
  (`gate`/`up`/`down`, qwen) layouts; auto-pads any routed reduction dim not
  ÷256 to the next multiple (bumps arch FFN-length metadata) and skips padding
  when already aligned; chains imatrix → asymmetric quant (routed → imatrix
  i-quants only, never legacy Q2_0/Q3_0; attention/router/shared-experts/embed
  stay high-precision); emits the streamable GGUF + a `.recipe.json` sidecar
  (per-tensor types, will_pad flags, expected steady cold-bytes/token). Dry-run
  validated on both gemma (→ v1.5 recipe: fused gate_up=iq2_xxs, down=q2_k+pad)
  and qwen (→ qwen-asym recipe: separate gate/up=iq2_xxs, down=q2_k, no pad);
  generated `--tensor-type` flags match the hand-run validated recipes exactly.
  Shape decision: **offline workbench/repo script, NOT a `fono` subcommand** —
  quantization is one-time author-side work; linking the quantizer/imatrix/GGUF
  rewriter + Python into the shipped binary would violate the size budget for a
  runtime that never quantizes. If graduated, lands in the fono repo `scripts/`
  (alongside `gen-ort-models.sh`), never the binary. Runtime consumer side (mmap
  + no-repack load in `shared_model()`) is a separate Phase 11 item.
  **STILL TODO:** the actual three-rung A/B (generic-auto vs generic+imatrix vs
  curated) to decide the curated-tier size with data.
  Original spec:
  Three rungs on the same model, scored on the 5.3 suite + cold_bytes/token:
  (1) **generic-auto** — detect routed-expert tensors by name pattern
  (`ffn_*_exps`), quantize to the lowest imatrix-free safe level (Q3_K/IQ3-ish),
  rest Q8; works on any MoE GGUF on release day. (2) **generic-auto + generic
  imatrix** — same recipe with an imatrix from a model-agnostic corpus; still
  automatic, unlocks the 2-bit rungs (IQ2_XXS practically requires an imatrix).
  "Generic" means *generic but role-aware*: the standing corpus is prose (e.g.
  bartowski `calibration_datav3`) **plus a code slice and slices of Fono's
  supported spoken languages** — fixed once for all models, no per-model
  curation, but not blind to the workloads Fono actually routes at experts.
  Corpus stays disjoint from the 5.3 benchmark tasks. (3) **curated** — the
  hand-tuned, quality-gated 6.1 mix. If rung 2 lands within tolerance of rung 3,
  the curated tier shrinks to the shipped defaults and every new model gets rung
  1/2 automatically. This decides the curated-tier size with data.
- [x] Task 6.7. **Prefill under cap (TTFT for the assistant role).** DONE — built
  `harness/prefill-cold.sh` (two-length delta over *prompt* length, fixed tiny
  decode, cancels one-time model load; parses real prompt-token count from the
  verbose `prompt eval time = … / N tokens` line). Measured gemma-4-26B v1.5 and
  Qwen3.6-35B asym at cap 6G/4G. **Key finding: prefill cold-bytes per prompt-token
  is far LOWER than decode** — gemma 7.9 MB/prompt-tok @6G (11.6 @4G) vs decode's
  39.3 MB/tok; qwen 14.0 MB/prompt-tok @6G. Batching reuses each loaded expert
  across all prompt tokens, so long prompts do NOT explode SSD traffic — prefill is
  not the streaming bottleneck. No OOM at any cap. **So the DS4 double-buffered
  whole-layer streaming is NOT needed** (measurement-gated, and the measurement says
  don't build it). Recorded in `notes/phase6.md`; data in `results/prefill.csv`.
- [ ] Task 6.8. **Oracle imatrix (diagnostic only — never shipped).** Build one
  extra imatrix calibrated **on the 5.3 benchmark corpus itself** (deliberate
  test-set contamination) and produce the same 2-bit quant with it. Its 5.3 score
  is the **upper bound of what any imatrix could achieve** on our suite; the gap
  between it and the generic-imatrix quant (6.6 rung 2) measures exactly how much
  the calibration corpus matters for this model — separating "imatrix quality"
  from "model tolerance" with data. Small oracle−generic gap ⇒ corpus choice is
  a non-issue and rung 2 is safe; large gap ⇒ invest in the corpus (or per-model
  calibration) before blaming the model in 6.5. The oracle GGUF is a measuring
  stick only: contaminated by construction, excluded from scorecards' ship
  candidates and from any Fono deliverable.

### Phase 7 — Scenario B & role deployment (closes v3's biggest gap)

- [ ] Task 7.1. Scenario B under the best Phase-2/6 config: two concurrent models
  (polish + assistant) sharing one RAM cap. Measure thrash/OOM, per-model
  cold_bytes/token, and whether a **shared global budget** beats one-cache-each.
- [ ] Task 7.2. Verdict: viable under a shared budget, or **steer Fono to
  shared-model-only when either role is over-RAM** (surface the trade-off in
  config/docs). Note the **disjoint-resources split** as the likely winner:
  polish = small dense on iGPU (compute-bound, no SSD traffic) + assistant =
  streamed MoE on CPU (SSD/bandwidth-bound, near-idle CPU) barely contend; the
  hard scenario B is only two *streamed* models sharing one SSD.

### Phase 8 — iGPU path (promoted to first-class) + the reconciled managed cache

> **READ THIS BEFORE QUOTING ANY NUMBER BELOW — but the rig is now FIXED.**
> Every timing recorded in this section was taken before the fix and **none
> should be quoted**. They are blends of two power regimes: the machine enforces
> a **14 W sustained package limit over a 28-second window** while allowing
> bursts to 37 W, so decode is ~37 % faster for the first half minute of load and
> the worst readings are transition runs straddling the boundary. That is why the
> same `-ngl 0` configuration read 7.42, 6.02 and 10.37 t/s in one session, why
> `membw` swung 61.5–83.7 GB/s, and why the offload ladder came out
> non-monotonic. The structural findings (Task 8.5's pinning and
> cgroup-accounting results, Task 8.0's device facts, Task 8.7's range-separated
> quant result) do not depend on timing and stand.
>
> **My own diagnosis of this was backwards once.** I traced the decline, found
> 1950 MHz flat, 54 °C and 14 W, and wrote "not thermal and not a power cap".
> Thermal was right; the second half was wrong, because the 37 W I compared
> against comes from `intel-rapl:0`, which the firmware does not enforce. The
> enforced limit is in `intel-rapl-mmio:0`, and it is the 14 W I was reading as
> headroom. It also moves (14.0 W idle, 17.0 W under load, same boot).
>
> **Method now required, and implemented in Task 5.4:** discard warm-up repeats
> so the measured ones share one regime; record package power per row and state
> the regime beside any number; **interleave configurations one repeat at a time,
> never block them** (`harness/compare.sh`); report ranges and treat overlapping
> ranges as no result; `-n 64` minimum. Validated — a configuration that spanned
> 6.0–17.5 tok/s now reproduces to **1 %**, and the interleaved ladder is
> monotonic. See `../llm-testing/notes/phase8-method.md`; Correction 4 in
> `../llm-testing/notes/phase8.md` is superseded.

- [x] Task 8.1. **CPU utilisation baseline & thread pinning.** DONE — the
  bandwidth ceiling is measured and **the plan's constant was wrong**: `membw`
  gives READ **81.5–83.7 GB/s** at 8 threads under favourable conditions, but
  **the "stable, 2.6 % apart" claim is RETRACTED** — later runs the same day gave
  61.5 and 77.3 GB/s, a 36 % swing against a shared 37 W package limit. There is
  no single ceiling for this machine at desktop-live conditions, so **every
  utilisation percentage derived from one is unsafe** (see Correction 4).
  the "practical ~75 GB/s" figure was the TRIAD number. Decode streams weights
  and barely writes, so READ is the correct denominator. Single-thread READ is
  only 16.3 GB/s, so decode needs many threads regardless of kernel quality.
  CPU decode is **reproducible** (dense 9B tg64 = 7.65 ± 0.06 at load 0.43,
  7.73 ± 0.10 at load 5.53); the variance the plan feared is in the **GPU clock**,
  not system load — pin `gt0/freq0/min_freq` for every measurement and restore it
  after. Thread sweep unchanged (`-t 8` wins). **Achieved-utilisation percentages
  are now SETTLED, with two separate denominators** — the original single-ceiling
  framing was the error. A pinned-clock `test-backend-ops` GEMV probe puts the
  **iGPU at ~95 GB/s on f16** (90.7 GB/s on a 235 MB f32 working set, 9 % rep
  spread) against the **CPU's 82 GB/s**: `membw` measures what CPU *cores* can
  pull, and the GPU has its own path to LPDDR5X that is not bound by it.
  **Compare like with like:** the ceiling relevant to a given model is its own
  weight format's GEMV rate, not f16's — for Q4_K that is 84.7 GB/s. On that basis
  CPU dense decode is **55 %** of its ceiling (clearly latency-bound) and iGPU
  dense decode **85 %** of its own (close to, but *not* at, the bandwidth limit;
  ~15 % of headroom likely sits in attention, norms, KV and sampling). An earlier
  version of this line claimed ~95 % and "no headroom" — that used the wrong
  decode rate and an f16 ceiling for a Q4_K model; see the note's Correction 3.
  Neither engine is near the ~136 GB/s theoretical bus limit. Details in
  `../llm-testing/notes/phase8.md`.
- [~] Task 8.2. **Vulkan iGPU decode at cap=max.** PARTIAL — three points
  measured, curve still owed. **SYCL is unavailable on the rig** (no oneAPI);
  Vulkan was sufficient. Rig: Intel Arc 140V (Lunar Lake), `xe`, Mesa 26.1.3,
  `uma: 1`, `KHR_coopmat`, fp16+bf16, `maxBufferSize` 4 GiB.
  **Decode: 1.60×–1.69×** — the ~2× hypothesis is **broadly confirmed, at the low
  end.** The dense 2.10× first reported here (7.65→16.04) **does not reproduce**:
  on a quiet box with the clock pinned the same model gives 7.99→12.86 = 1.61×,
  tight (±0.28 vs the old ±2.71), and the same 1.60× with the original
  `-p 512 -n 64` flags. MoE rows stand at 10.95→18.55 (1.69×) and 10.24→17.12
  (1.67×), taken unpinned. **Method note: `-n 32` is unusable for decode** — it
  inverts the result to 1.03× and inflates CPU spread 30-fold, and it explains the
  "unexplained" 10.23 t/s in `phase7-min.md`. Use `-n 64` minimum. See
  Correction 3.
  **Prefill: 4.7×–14.6×, far larger than anticipated** (22.3→327.0 dense;
  30.1→142.9 gemma; 37.4→212.2 qwen).
  **Key structural finding — `-ngl 0` buys 1.9×–4.9× prefill for ZERO GPU weight
  residency** (ggml op-offloads large-batch matmuls, borrowing host weights; free
  on UMA), while decode stays flat at 0.88×–0.98×. So the prefill/TTFT win
  **composes with SSD streaming as-is**; the decode win needs residency and does
  not. Still owed by the spec: a size curve rather than three points, and a real
  TTFT measurement rather than pp512 tok/s. Details + caveats in
  `../llm-testing/notes/phase8.md`.
  Original spec: the **fits-in-RAM iGPU speedup curve across model sizes** —
  including **one dense control model** (e.g. a current dense ~8–14B; dense
  prefill is compute-bound, so the iGPU TTFT win should be largest there) —
  since that curve is what enables the smaller-model-faster trade per role.
  Offload all layers to the rig's Arc iGPU; measure achieved BW utilisation,
  decode tok/s, and TTFT vs the CPU baseline on the *same* LPDDR5X. Hypothesis:
  the iGPU hides latency and pushes util from ~50 % toward the ceiling (≈2×
  decode) with no extra bandwidth. iGPU × streaming composition is the secondary
  bet (8.3–8.5). Treat the backend as an optional build; **measure binary-size
  delta against the budget gate.**
- [~] Task 8.3. **Managed expert cache in GPU-visible memory (reconciled Task 3.2).**
  **Premise CONFIRMED by Task 8.5, so this task lives — but the reasoning changes.**
  The plan assumed a managed cache is needed because GPU memory is separate VRAM
  with no OS demand-paging. On a UMA iGPU, GPU-visible memory *is* host memory —
  yet the driver **pins** it, so the OS still will not reclaim it. Same practical
  consequence: on the GPU path a managed cache is the only paging mechanism, and
  Task 3.2's "loses to OS LRU by 2.5×" negative does not apply. Bar is "necessary
  and correct", not "beat LRU". Hard constraint: build from ≤4 GiB buffers
  (`maxBufferSize`).
  **Not blocked on Task 5.2 any more (that is done) — blocked on being able to
  measure at all.** This task means patching a paging mechanism into the Vulkan
  backend, and the only thing that could justify that work is a tok/s delta under
  an over-RAM cap. Correction 4 says this rig cannot produce a trustworthy tok/s
  delta while the desktop is live, and Task 8.4 shows the over-RAM regime is not
  even reachable at the current desktop footprint. **Write no cache code until a
  quiet-box run establishes the baseline it would be judged against** — otherwise
  we build a paging mechanism and cannot tell whether it helped.
  Original spec:
  On the iGPU path there is no OS page cache, so a DS4-style cache sized in *whole
  experts* (`cache_experts = (80% * budget − non_routed_bytes) / per_expert_bytes`)
  is the paging mechanism, not an LRU competitor. Implement/borrow it; A/B a
  cold-start LRU vs a **static hotlist warm start** (DS4 `ds4_streaming_hotlist`)
  — here the hotlist's job is warm-up avoidance, not beating LRU. Validate whether
  the input-dependence that killed it on CPU (Task 3.2) still bites on GPU.
- [~] Task 8.4. **Tiered layer packing (iGPU + CPU + SSD). PROMOTED — now the
  central task of the phase, and precisely posed by Task 8.2's finding 3:**
  `-ngl N` for the layers that fit the pinnable budget (decode bandwidth win),
  remainder mmap'd and streamed on the CPU path with op-offload retained (prefill
  win).
  **Was blocked twice over; one blocker is now cleared.** (a) STILL BLOCKED — it
  needs the over-RAM regime, which needs Task 5.2's emulator on a **quiet** box:
  the desktop held 15.9 GiB, so the smallest safe emulation (19.0 GiB) sits above
  the 11 GiB model and no over-RAM test is possible. (b) CLEARED — the ladder
  used not to survive measurement: at `-n 64` with the clock pinned it came out
  **non-monotonic** (`ngl` 0/10/20/30/99 → 10.37 / 8.04 / 9.58 / 10.52 / 12.41
  against a 7.99 CPU bar), with `ngl 0` beating `ngl 10`, which is physically
  implausible. An earlier `-n 32` ladder is void (Correction 3).
  **Blocker (b) is CLEARED; only (a) remains.** The non-monotonic ladder was an
  artifact of the power clamp plus a block design (all repeats of one `ngl`, then
  the next), which hands the burst regime to whichever rung ran first. Re-run
  interleaved through `harness/compare.sh` on the dense 9B, `-n 48`, 3 rounds
  after 1 warm-up, the ladder is **monotonic and every step separated** except
  the top pair:

  | `-ngl` | median | min | max |
  |---|---:|---:|---:|
  | 0 | 7.5 | 6.8 | 7.5 |
  | 22 | 10.3 | 10.2 | 10.3 |
  | 44 | 13.3 | 11.4 | 15.3 |
  | 66 | 14.0 | 11.8 | 14.4 |

  `44` vs `66` reports *no result — ranges overlap*, and that is the whole
  finding for the top of the ladder: an earlier 2-round run had them at 13.05 and
  12.7, i.e. **the opposite order**. I briefly recorded that as "the last third of
  the layers may contribute nothing" — withdrawn, it was noise read out of a pair
  the tool had already declined to rank. A separate interleaved A/B puts
  sustained-regime `-ngl 99` at **1.85×** the `-ngl 0` decode (13.9 vs 7.5,
  separated, 1 % spread on the baseline; reproduced at 13.8 vs 7.4) — that
  supersedes the 1.60×/1.90×/2.10× figures recorded earlier in this phase.
  **So the ladder is measurable now.** What remains is (a): the over-RAM regime
  needs the desktop small enough for `mlock-run.sh` to emulate a machine below
  the 11 GiB model, and at a 15.9 GiB desktop the smallest safe emulation is
  19.0 GiB.

  **Attempted 2026-09-01 and it cost a second session.** The one model large
  enough to be over-RAM at that desktop size (`gemma-4-26B-it-Q8_0`, 25 GiB, in a
  19 GiB emulated machine) ran to completion reporting `rc=0 ballast_rc=0
  watchdog_tripped=0`, while the kernel swapped out ~7.9 GiB of the user's
  session and OOM-killed two browser processes. The watchdog was reading
  `MemAvailable`, which a streaming `mmap` workload holds high **by
  construction** — its pages are file-backed and reclaimable, and the kernel pays
  for them by evicting the desktop. It now also watches `SwapFree` and
  `/proc/pressure/memory`, either of which aborts the run.

  **UNBLOCKED 2026-09-02, and the previous verdict here was wrong.** This entry
  used to say the work needed "a headless box or a shut-down desktop". That
  declared a hardware blocker where there was a policy bug: the box ran
  `vm.swappiness=150` with zswap off, which tells the kernel to prefer writing
  anonymous memory to swap over dropping file-backed pages. An over-RAM streaming
  test is *nothing but* file-backed pages being evicted — that eviction is the
  measurement — so the policy protected what we wanted dropped and destroyed what
  we needed intact.

  `harness/desktop-shield.sh` states the priority instead: `memory.min` plus
  `memory.swap.max=0` on the session slices, swappiness lowered for the duration.
  The only reclaimable memory left is the workload's own weights. `mlock-run.sh`
  engages it before applying pressure and refuses to run without it. With a
  12.5 GiB desktop this makes the 11 GiB model testable at 59 % resident and the
  25 GiB model at 45 %; closing the browser frees ~5.4 GiB more.

  Two findings worth keeping: the desktop lives in `system.slice/startx.service`
  and `firefox.slice`, **not** `user.slice` (which holds ~20 MiB, so the obvious
  fix would have protected nothing); and kernel 7.0's cgroup `dmem` controller —
  which would exactly fix Task 8.5's DRM-accounting blind spot — reports an empty
  `dmem.capacity` on this UMA iGPU, because there is no discrete VRAM to
  partition. On a dGPU it would be the clean answer.

  **The shield is validated for correctness, not for efficacy** — it has not yet
  been tested under real starvation, which on this session's record is precisely
  where constraints turn out not to hold. `harness/validate-shield.sh` does that
  in one command: it walks rungs expressed as **resident percentages of the
  model** (90 → 70 → 50 → 40), samples the session slices' swap every second
  during each run, and fails on the *peak* rather than a post-run reading. Its
  pass criterion is that the session did not swap — not that a tok/s number
  appeared. Run it loosest-rung-first and stop at the first leak. `--dry-run`
  prints the derived ladder and the swap baseline without locking a byte.

  **The desktop is not a constant, and the floor now tracks it.** Across one
  afternoon its resident size read 7452, 12801 and 17464 MiB on the same session,
  tracking whether the browser was swapped out or faulted back in. `memory.min`
  was set once at engage time, so growth beyond `MARGIN_MIB` (1 GiB per slice)
  during a run sat outside the floor and stayed reclaimable — and a 10 GiB swing
  is within the observed range. `desktop-shield.sh on` now forks a refresher that
  recomputes each slice's anon+unevictable footprint every 2 s and **raises** the
  floor when it grows, never lowering it. That retires the "close the browser
  first" workaround. `off` kills the refresher before restoring, since one last
  pass racing the restore would leave the desktop pinned while reporting
  released. Round trip verified exact on an idle box.

  Three defects were found in the safety tooling by checking arithmetic before
  running it, all the same false-pass shape as the rest of this phase: the
  validator's original absolute-size ladder left 116–171 % of the model resident
  at every rung, so it would have reported PASS without ever starving anything;
  reading swap after a run hides a leak entirely, because the counter falls again
  as soon as a swapped-out window is touched; and `memory.min` was sized from
  `memory.current`, which pinned 2.2 GiB of *droppable page cache* on the session
  slice while protecting only 437 MiB of anon — stealing room from the model to
  protect the one kind of page whose loss costs nothing. The floor is now sized
  from `anon + unevictable`, which returned ~2.7 GiB.

  A fourth was found the same way, and it is the worst of them: the validator
  could report **PASS having tested nothing**. `mlock-run.sh` exits 2 for six
  distinct reasons, one of which is "could not engage the shield"; the validator
  treated every rc=2 as a benign refusal and incremented no counter, so a ladder
  refused at every rung — including refused *because the shield was broken* —
  printed "the shield holds; over-RAM runs may proceed". It now counts rungs that
  actually applied pressure and reports `INCONCLUSIVE` with exit 1 when that is
  zero. Verified against an impossible ladder that locks nothing.

  One property of the design to keep in mind when reading results: `memory.min`
  is a hard floor, so the shield does not deprioritise the desktop, it removes it
  from the reclaim pool. Under genuine shortage the kernel therefore **OOM-kills
  instead of swapping**, which makes `mlock-run.sh`'s `oom_score_adj` ordering
  (workload +1000, ballast +500, desktop untouched) load-bearing rather than
  defence in depth. Details in `notes/phase8-method.md`.

  Related gap closed the same day: **GPU clock pinning was never in the
  harness.** It was established early as mandatory — unpinned, prefill measured
  ~21 % lower with 35× the scatter — but no script did it, so it was applied by
  hand and therefore inconsistently, which is one of the ways this phase
  accumulated retracted numbers. Now `harness/gpu-clock.sh`, called by
  `run-bench.sh` and by `compare.sh` (once for a whole comparison, so no rung
  pays a ramp the others avoid), with traps so an interrupted batch cannot leave
  the machine clocked up. It saves and restores the prior floor rather than
  writing back the `550` that ad-hoc runs used, because `rpe_freq` — the driver's
  own efficient floor — was observed moving between 600 and 550 MHz on an idle
  box, so there is no correct constant to assume.

  The one data point bought at the earlier price: CPU-only, **4.05 tok/s**,
  37.9 GB read across load + 16 tokens — indicative only, since it was taken
  under the broken reclaim policy.
  What still stands, from Fono's own 2026-08-13 work and reproduced in direction
  here: **decode pays the host/device crossing on every token while prefill
  amortises it over the batch**, hence "all of the model or none of it" for
  decode, and a mid-ladder setting chosen to be polite about memory is a
  regression. Any 8.4 result must quote the fits-in-RAM CPU bar alongside the
  capped one.
  Original spec: DS4-style monotonic-
  contiguous placement (`ds4_layer_pack`): contiguous early layers resident in
  iGPU memory, resident floor + hot experts in fast memory, contiguous tail
  streamed from SSD. Measure vs pure-CPU streaming at matched caps.
- [x] Task 8.5. **iGPU expert streaming feasibility.** DONE — **NEGATIVE on
  streaming, POSITIVE on the copy penalty.**
  1. **No copy penalty:** the device reports `uma: 1`, one 23.12 GiB
     `DEVICE_LOCAL` heap whose `memoryTypes[2]` is
     `DEVICE_LOCAL | HOST_VISIBLE | HOST_COHERENT | HOST_CACHED`. GPU-visible
     allocations *are* host memory; there is no staging copy to pay for.
  2. **But experts CANNOT page into GPU-visible memory.** GPU-offloaded weights
     are pinned and unevictable, so full offload requires the offloaded mass to
     fit physical RAM *and* the Vulkan heap budget (which is shared with the
     desktop — only 13.2 GiB of 23.1 GiB free with a browser open). Full offload
     is therefore strictly incompatible with SSD streaming.
  3. **Instrument failure, the session's most consequential result:** DRM/`xe`
     buffer objects are **not charged to cgroup-v2 memory accounting**. A
     10.92 GiB model ran at full speed (18.96 tg16 t/s) inside a **1 GiB**
     `memory.max`, with cgroup `mem_peak` of 314 MiB and `rbytes` equal to exactly
     one model read. `harness/ram-run.sh` is valid **only for the CPU/mmap path**;
     on the GPU path it would have reported a spectacular false positive. Hence
     Task 5.2 is now blocking.
- [x] Task 8.6. **GPU-side bandwidth probe.** DONE — settled the retracted
  utilisation claim; result folded into Task 8.1 above. No new code: upstream
  `test-backend-ops perf -o MUL_MAT -b Vulkan0`, batch-1 GEMV, GPU clock floor
  pinned, converting the reported GFLOPS to GB/s via each type's block layout.
  **Pin the clock and take the widest matrices** — unpinned, per-type timings
  moved by up to 211 % between reps and inverted the ranking; only the f32/f16/bf16
  rows (117–235 MB working sets) are reproducible to 9–15 %.
- [~] Task 8.7. **Re-test the 2-bit recipe on the iGPU — cross-phase, CONFLICTS
  WITH PHASE 6.** Op-level half DONE; end-to-end A/B still owed.
  The op-level answer is now **measured, not hypothesised**: the
  i-quants are **dequantisation-bound, not bandwidth-bound**. Four pinned-clock
  reps, batch-1 GEMV, medians — `q2_K` 229 µs (84.0 GB/s), `q4_K` 390 µs
  (84.7 GB/s), `q4_0` 396 µs (83.5), `q3_K` 409 µs (61.7), `iq2_xs` 449 µs (37.8),
  `iq2_xxs` 502 µs (30.2). The K-quants all sit at a common ~84 GB/s bandwidth
  ceiling; the i-quants fall to a third of it.
  **`iq2_xxs` costs 2.19× the time of `q2_K` while reading 21 % fewer bytes, and
  the ranges do not overlap** (`iq2_xxs` best 290 µs > `q2_K` worst 250 µs), so
  this is not noise. The asymmetric recipe's `IQ2_XXS` up/gate tensors therefore
  buy SSD bytes at a real cost in iGPU decode.
  **Still owed before the recipe changes:** an end-to-end A/B on a full model, and
  a same-quality check — `Q2_K` and `IQ2_XXS` are not equal-accuracy at equal
  size, so this is a three-way speed/size/quality trade, not a swap. Likely
  landing point: **different quants for the streamed tail and the
  resident/offloaded floor**, which is a change to how Phase 6 frames the problem.

### Phase 9 — More tokens per weight pass (speculation)

- [ ] Task 9.1. **Speculative / MTP decode.** Wire a small draft model (or the
  model's MTP head where present, e.g. Qwen3.6/DeepSeek MTP) and measure
  accepted-tokens-per-target-pass and cold_bytes/**output**-token on the streaming
  path. DS4 reports this as marginal — measure honestly.
- [ ] Task 9.2. **Draft-model residency cost.** The draft contends for the RAM
  budget/cache; measure net-of-residency under a cap (can backfire).

### Phase 10 — External ceiling (reference only, not to ship)

- [ ] Task 10.1. Run **DwarfStar** (`make cpu`, and iGPU/ROCm where possible) and
  **ktransformers** on the same models/caps. Establishes how far a purpose-built
  engine gets and which tricks are worth porting to `bogdanr/llama-cpp-rs`.
  DwarfStar is DeepSeek/GLM-specific, so mainly a *technique* reference for our
  gemma/qwen targets, plus a possible opt-in backend (evaluated, likely
  reference-only per Fono's single-binary ethos).

### Phase 11 — Analysis & Fono integration

- [ ] Task 11.1. **Ranked results + plots**: cold_bytes/token and quality per
  technique; streaming bands; CPU vs iGPU utilisation; scenario A vs B; joint
  quant×cache Pareto. The decision artifact.
- [ ] Task 11.2. **Fono integration proposal.** Per-role knobs to expose in
  `shared_model()`/config: no-repack build flag, expert-quant variant (2-bit
  routed GGUF), optional iGPU offload + expert-cache byte budget + hotlist path.
  Which fork patches to upstream; projected **binary-size delta** (prefer C/C++;
  flag any Rust dep; gate on `./tests/check.sh --size-budget`; iGPU backend is an
  optional build).
- [ ] Task 11.3. **Registry cache-key change.** `shared_model()` must fold the
  offload/quant/iGPU-relevant `LlamaModelParams` into its key so (a) same file +
  same settings shares one copy (scenario A) while (b) same file + different
  per-role settings, or different files, each load separately (scenario B) —
  closing the "first-loaded params wins" gap (`llama_backend.rs:67-72`). Land with
  a regression test.
- [ ] Task 11.4. **Deferred license/productization check.** Once a technique wins,
  assess which shippable-default models satisfy Fono's rules (ADR 0004 / AGENTS.md);
  our self-built asymmetric-quant GGUFs may be redistributable where base weights
  allow, encumbered ones stay opt-in. gemma-4-26B-A4B (Apache-2.0) and
  Qwen3.6-35B-A3B (Apache-2.0) are both default-eligible on license grounds.
- [ ] Task 11.5. Size-budget path note: any shipped-binary change passes
  `./tests/check.sh --size-budget`; state projected impact so the cpu budget row
  (ADR 0022) is only revisited with sign-off.

## Verification Criteria

- Steady-state cold_bytes/token (5.1) reproduces within < 5 % median deviation,
  reported at both warmth endpoints (cold-start and warm) per config.
- Prefill tok/s and TTFT under streaming caps (6.7) are measured and reported;
  the overlapped-prefill mechanism is built only if plain-mmap prefill measures
  far below sequential SSD bandwidth.
- The generic-vs-curated rung comparison (6.6) yields an explicit decision on how
  much curation new models need (rung 1 / rung 2 / full curation).
- Any 6.5 negative verdict is backed by the imatrix-coverage gate: per-expert
  calibration coverage reported, and the oracle−generic imatrix gap (6.8) shown
  small enough that the corpus is not the culprit.
- Before the Phase 11 verdict, at least **one confirmation run at real 30–70 GB
  scale** on the reference machine validates that per-expert blob size and the
  absolute resident floor extrapolate from the small-model results.
- **Asymmetric 2-bit routed quant (6.1) achieves a materially lower cold_bytes/token
  at a quality score within an agreed tolerance of the uniform-quant baseline (5.3),
  confirmed on gemma-4-26B and Qwen3.6-35B.** (Primary success metric of the plan.)
- The technique is confirmed on at least one motivating large MoE (≥26B), not toy
  models — already satisfied for the mechanism; must be re-confirmed for quant.
- iGPU decode (8.2) gives a definitive, data-backed answer to "significantly faster
  on an iGPU?" — reported as achieved BW utilisation and tok/s vs the pinned-CPU
  baseline on the same memory, with the binary-size delta of the backend.
- The managed GPU-memory cache (8.3) is shown to be either necessary (no OS paging
  on that backend) and beneficial, or unnecessary — with data.
- Speculation (9) reported as cold_bytes/**output**-token including draft residency,
  with a ship/no-ship call.
- Scenario B (7) has a documented verdict: viable under a shared budget, or
  shared-model-only when over-RAM.
- The final proposal names concrete per-role knobs, the cache-key change, fork
  patches, and binary-size impact.

## Potential Risks and Mitigations

1. **Our models don't tolerate 2-bit routed quant as DeepSeek/GLM do.** Mitigation:
   Phase 6 is quality-gated (5.3); fall back to IQ3/mixed per model (6.5).
2. **Quality harness gives false confidence** (token-agreement ≠ capability).
   Mitigation: pair token-agreement with a rubric/task score; use held-out prompts.
3. **iGPU shares memory bandwidth, so gains may be modest.** Mitigation: 8.1 sets
   an honest CPU bar; report utilisation not just tok/s so a null result still
   informs.
4. **Vulkan/SYCL backend bloats the binary.** Mitigation: optional feature/build;
   measure size delta against the budget gate before any ship decision.
5. **Managed GPU cache re-inherits the input-dependence problem** that killed the
   CPU version. Mitigation: on GPU it is the *only* paging path, so the bar is
   "necessary + correct", not "beat LRU"; still validate hotlist hit-rate on
   held-out workloads and fall back to runtime LRU.
6. **Scenario B thrash/OOM.** Mitigation: measure under the cap; steer to
   shared-model-only if untenable (7.2).
7. **Speculation steals cache RAM and nets negative** (DS4 sees marginal).
   Mitigation: measure net-of-residency (9.2); keep behind a flag.
8. **Fork drift across quant-loader / cache / backend patches.** Mitigation: keep
   each patch small, independently toggleable, PR-ready (the fork already carries
   exactly one such patch).
9. **tok/s on the reference laptop is power/thermal-bound (±40 %).** Mitigation:
   rank on cold_bytes/token + quality; use cooldown-gated tok/s only as a coarse
   sanity check.

## Alternative Approaches

1. **Quantization-only campaign (Phase 6), skip iGPU + cache.** If 2-bit routed
   quant alone shrinks the pool enough to fit typical RAM budgets, this is the
   simplest ship and may be sufficient — the single highest-value path.
2. **iGPU-first for the iGPU-laptop segment.** If 8.2 shows the iGPU hits the BW
   ceiling on models that *fit* (post-quant), prioritise "make it fit in unified
   memory via quant" over SSD streaming for that hardware class.
3. **Ship stock no-repack + mmap only.** Already proven; zero further fork burden;
   the guaranteed fallback if Phases 6/8 underdeliver.
4. **Compressed-RAM tier only (zram/zswap, Phase 4.3).** Extends effective RAM with
   no model changes; helps scenario B most.
5. **Adopt DwarfStar as an external opt-in backend** rather than porting tricks —
   fastest route to its ceiling but conflicts with the single-binary/size ethos;
   evaluate in Phase 10, likely reference-only.
6. **Constrain to the shared-model (scenario A) case only** for over-RAM models,
   keeping distinct-model selection for models that fit in RAM.
