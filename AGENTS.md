# AGENTS.md — Fono Agent Orientation

## What is Fono?

Fono is a GPL-3.0 Rust single-binary voice dictation tool for the desktop. It replaces
[Tambourine](https://github.com/kstonekuan/tambourine-voice) (Tauri + Python) and
[OpenWhispr](https://github.com/OpenWhispr/openwhispr) (Electron) with a lighter native
stack — no WebKit, no Node, no Python — while unioning their feature sets (global hotkey
push-to-talk, local + cloud STT, optional polish, text injection, tray UI, history).
Target users: Linux desktop (i3 / sway / KDE / GNOME, X11 and Wayland), Windows, and macOS.

## Orientation: read in this order

1. `docs/plans/2026-04-24-fono-design-v1.md` — authoritative design and 10-phase
   implementation plan. This is the source of truth for *what to build and when*.
2. `docs/decisions/` — Architecture Decision Records (ADRs) explaining *why* key
   choices were made (language, name, license, default models).
3. `docs/status.md` — current phase, what's next, session log.
4. `CONTRIBUTING.md` — DCO sign-off requirement, formatting, and clippy rules.

## Current phase

**Phase 0 complete; Phase 1 next.** See `docs/status.md` for details.

## External references

- `/mnt/nvme0n1p5/Work/slackbuilds/earlyoom/` — NimbleX SlackBuild template to mirror
  when Phase 9 packaging lands.
- `/mnt/nvme0n1p5/Work/slackbuilds/tambourine-voice/` — earlier aborted attempt to
  package Tambourine on NimbleX; catalogued missing system deps (webkit2gtk-4.1,
  python3.13, uv, libxdo, libayatana-appindicator3). Useful reference for Phase 9
  dependency negotiation.
- <https://github.com/kstonekuan/tambourine-voice> and
  <https://github.com/OpenWhispr/openwhispr> — upstream projects whose feature union
  Fono is replicating.

## Voice model (ONNX) conversion & hosting — how it actually works

Everything needed to convert and host a new ONNX voice model exists **today**,
split across two repos (`fono` + `../fono-voice`). There is a
`.forge/skills/add-onnx-voice-model` skill with the full playbook, but this
section is the durable backup in case the skill is unavailable.

- **Two-repo split.** The conversion *scripts* live in **this** repo under
  `scripts/`; the *runtime build recipe, op-union config, and hosted assets*
  live in the `../fono-voice` mirror.
  - `scripts/gen-ort-models.sh` — `.onnx` → `.ort` (minimal-runtime flatbuffer)
    + emits a per-model `required_operators_and_types.config`. Drive it with
    `MODELS_DIR=… OUT_DIR=… PYTHON=… ALLOW_PARTIAL=1` for single-model probes.
  - `scripts/merge-ort-configs.py in1.config in2.config … out.config` — unions
    per-model configs (operators **and** per-op tensor types).
  - `scripts/build-onnxruntime-minimal.sh` — builds `libonnxruntime.a`/`.lib`
    from source, driven by the union config.
  - `scripts/fetch-onnxruntime.sh` — downloads prebuilt libs; holds the pinned
    SHA table (used by `ORT_LIB_LOCATION` / the size-budget gate).
  - `../fono-voice/onnxruntime/ops.config` — the **canonical union operator
    set** (must cover EVERY shipped model or the omitted model fails at load
    with `Could not find an implementation for <Op>(<opset>)`).
  - `../fono-voice/.github/workflows/build-onnxruntime.yml` — rebuilds the
    minimal runtime per triple; it checks out **this** repo for the build
    script. `../fono-voice/manifest.json` is the asset catalog (per asset:
    sha256, size, upstream URL + SHA, license). Assets live on ABI-tagged
    releases (`ort-<ver>` for models, `onnxruntime-<ver>` for libs).

- **The Python venv for conversion lives in THIS repo, not `fono-voice`.**
  `../fono-voice` has **no** venv. Use `tmp/venv/bin/python` (onnxruntime
  **1.24.2**, matching the `ort-sys` ABI pin) — `tmp/kokoro-venv` is
  equivalent; `.venv-wakeword` is onnxruntime 1.27.0 (wake-word *training*
  only, WRONG ABI for conversion). If `tmp/` gets pruned, recreate with
  `python3 -m venv tmp/venv && tmp/venv/bin/pip install onnxruntime==1.24.2
  flatbuffers numpy`. Conversion is **doable locally** — do not treat it as
  "blocked on tooling".

- **ABI lockstep (non-negotiable):** the python `onnxruntime` version MUST equal
  the version `ort-sys` links (currently **1.24.2**). The `.ort` flatbuffer
  schema and op config are version-coupled to the runtime.

- **Skip the runtime rebuild when ops don't change.** If a new model adds no
  net-new operators to `ops.config`, you only convert + host + index — no
  minimal-runtime rebuild. Confirm with a `merge-ort-configs.py` diff and
  `./tests/check.sh --size-budget`.

- **ReDimNet finding (2026-07-18, speaker verification Slice 1).** Probed
  `OpenVoiceOS/redimnet-b2-vox2-onnx` (B2 is a fair op-set proxy for the whole
  B0–B6 family — shared STFT front-end + GELU + L2-norm). Local conversion via
  `tmp/venv` succeeded and the union diff vs the current mirror `ops.config`
  shows **three net-new operators**, so shipping ReDimNet **DOES require a
  minimal-runtime rebuild** (not a convert-and-host-only case):
  - `ai.onnx;18;ReduceL2` (embedding L2-norm)
  - `ai.onnx;18;ReduceProd`
  - `com.microsoft;1;FastGelu` (fused GELU contrib op; distinct from the
    existing `Gelu`)
  Hosting layout for the pack (mirrors the openWakeWord family): size-tiered
  `redimnet-<tier>.ort` graphs + a `redimnet-<tier>.cohort.bin` impostor-cohort
  sidecar (~200 KB, for AS-Norm) + a `speaker_models[]` manifest section.

- **ReDimNet2 decision + export finding (2026-07-18).** We are targeting
  **ReDimNet2** (`PalabraAI/redimnet2`, Interspeech 2026, **MIT**), not v1 — it
  is a strictly better Pareto front (v2-B3 beats v1-B6 at ~1/4 the params).
  **Default pick: `b3`, dataset `vb2+vox2+cnc2_v0`, train_type `lm`** (the
  robust mixture-trained, large-margin weights); **B6 same recipe** as an
  optional max-accuracy tier. Pick the mixture + `lm` weights, never the
  `vox2`-only or `ptn` rows (those overfit / are un-polished). "Bad room" EER
  expectation: ~1–3 % realistic desktop, up to ~4 % (B3) / ~3 % (B6) in
  VOICES-like far-field.
  - **No ONNX ships upstream — you self-export** from the `.pt`. Do it in a
    **dedicated export venv** (NOT `tmp/venv`, which is the ABI-pinned .ort
    converter): `python3 -m venv tmp/redimnet2-export && pip install
    --index-url https://download.pytorch.org/whl/cpu torch==2.11.0
    torchaudio==2.11.0 && pip install onnx scipy numpy`. **torch/torchaudio
    versions must MATCH** — torchaudio caps at 2.11.0 on the cpu index (that
    mismatch is why `.venv-wakeword`'s torchaudio is broken). Load via the
    repo's `load_custom(...)`, run a forward, then `torch.onnx.export(...,
    opset_version=17, dynamo=False)` (waveform input `[N,T]`, dynamic time).
  - **Exported b3 op-diff vs mirror `ops.config` = three net-new ops → runtime
    rebuild required:** `ai.onnx;6;InstanceNormalization`, `ReduceProd`,
    `com.microsoft;1;FastGelu`. NOTE this differs from the v1 probe — v2's `tf`
    front-end uses conv/matmul framing (NO `STFT` op) and does **not** L2-norm
    in-graph (NO `ReduceL2`; Fono L2-normalises the embedding in Rust).
  - **Verified faithful:** torch vs onnxruntime-1.24.2 embedding cosine =
    1.000000, max abs diff 4e-6. **Embedding dim = 192.** fp32 ONNX ≈ 19 MB.
  - **Front-end parity (b3 `feat_type='tf'`, `TFMelBanks`):** 16 kHz, frame
    400 / hop 160 / n_fft 512, **Hann** window (symmetric, denom `N-1`), **72**
    mel bins, f 20–7600 Hz, HTK mel (`2595·log10(1+hz/700)`), **power**
    spectrum (`real²+imag²`, NO sqrt — the `fft_mode='abs'` label is misleading;
    the melbanks path never takes the root), natural log, per-utterance CMN.
    Upstream quirks to match only at Slice-5 oracle time: the DFT is a
    conv1d over `nfft/2` (256) truncated bins with `linspace(0, sr/2, 256)` mel
    spacing (not the standard `nfft/2+1` rfft grid), and a per-signal mean/std
    normalisation is applied before pre-emphasis. The Rust fbank in
    `crates/fono-audio/src/speaker.rs` is now reconciled to 72-mel / Hann /
    power / 20–7600 Hz; the two quirks above remain for Slice 5.

## Hard rules for agent sessions

- **Always run builds and tests under `nice -n 10`.** Every `cargo`
  invocation (`build`, `check`, `clippy`, `test`, `run`) and every
  `./tests/check.sh` run must be prefixed with `nice -n 10 …`, so a long
  compile or a CPU-bound model test never starves the interactive
  desktop. This covers both gates below and every ad-hoc build in a
  session. No exceptions.

- **Never `nice` a timed measurement.** `fono bench-actions`, and any
  other run whose numbers you intend to report, runs at normal priority.
  A benchmark competes with the model for the same cores, so lowering its
  priority does not spare the desktop — it hands the desktop the cores the
  thing being measured needs, and the timings come back wrong. A niced run
  produced one generation at 2,848 ms per word against a median of 92; at
  normal priority the median was 68 ms and the maximum 112, and the 40×
  outlier was nearly written up as a defect in the constrained sampler.
  Builds and tests stay niced; measurements do not.

- **Pre-commit gate (run, in order, before EVERY `git commit` and EVERY
  `git push`):**
  1. `nice -n 10 cargo fmt --all -- --check` — must exit 0. If it fails,
     run `nice -n 10 cargo fmt --all` and re-stage. Do **not** push
     fmt-dirty code; CI will reject it at the `cargo fmt --check` step
     (see `.github/workflows/ci.yml`). This caught us once on commit
     `33e3e51` — never again.
  2. `nice -n 10 cargo clippy --workspace --all-targets -- -D warnings`
     — must exit 0. Same lint set as CI; passes locally ⇒ passes there.
     If CI stops at fmt it will *not* surface clippy errors, so always
     run clippy locally too.
  3. `nice -n 10 cargo test --workspace --tests --lib` — must pass.
     This is every lib unit test plus every integration test under
     `crates/*/tests/`. It deliberately skips the examples and the
     criterion bench, which contain no test; step 2 already compiles
     those. There are no executable doctests in the workspace, and no
     gate runs `--doc`.

  These three commands take under a minute on a warm target dir.
  Running them before pushing prevents the "push → wait 10 min → red CI
  → push fixup" loop. The agent is responsible for this gate; do not
  rely on the human to catch it.

- **Size-budget gate (run before EVERY `git push`, and before every tag
  / release):** `nice -n 10 ./tests/check.sh --size-budget`. This builds the
  canonical ship artefact (`release-slim`, glibc `cpu`, default
  features) and asserts the **exact** thing CI's `size-budget` job
  asserts — binary ≤ the `cpu` budget (currently 25 MiB / 26,214,400 B)
  and a four-entry `NEEDED` allowlist (libc, libm, libgcc_s, the dynamic
  linker). The numbers live in lockstep with the `ci.yml` `cpu` matrix
  rows; change them together. A green run here means the CI size gate
  will pass — so binary growth never surprises us at CI time. The flag
  runs **only** the size gate (it skips the fmt/build/clippy/test matrix
  and does its own dedicated build), so it composes with the three
  commands above. It pins `libonnxruntime.a` via `ORT_LIB_LOCATION`
  exactly as CI (auto-resolving through `scripts/fetch-onnxruntime.sh`
  when the env var is unset). If the binary is over budget, fix the
  growth or, with sign-off, bump the `cpu` row in both `ci.yml` and
  ADR 0022 (hard cap ≤ 28 MiB) — never silently exceed it.

  Style note: `rustfmt.toml` sets `use_small_heuristics = "Max"` so
  short fn calls / struct literals / if-else expressions stay on one
  line when they fit in `max_width = 100`. Compact code is preferred.
  For the rare case rustfmt insists on expanding a genuinely tasteful
  one-liner (e.g. `fn ok(s: &str) -> String { paint("32", s) }`),
  prefix the item with `#[rustfmt::skip]` rather than fighting the
  formatter codebase-wide.

- All commits **MUST** be signed off (`git commit -s`) — DCO enforced by CI.
- **Comments explain the code, not the schedule.** Cite `docs/decisions/`
  freely — ADRs are permanent and maintained. Never cite `docs/plans/`: a plan
  is a snapshot of what we intended on one day, so a comment pointing at one
  tells a reader nothing they can act on and goes stale the moment the work
  lands. Same for slice, phase, task and plan-version numbers ("Slice 4 will
  fire auto-stop", "Phase A intentionally pre-declares…") — describe what the
  code does now, and if something genuinely isn't built yet say so without the
  bookkeeping. A date is allowed only when it timestamps the **outside world**
  — an upstream API's observed behaviour, a benchmark run the numbers are
  anchored to, an upstream artifact we converted once — never our own
  schedule. This applies to user-facing strings too: never point a user at a
  plan file they don't have.
- **NEVER** add a `Co-authored-by: Forge <forge@noreply.local>` trailer (or any
  agent / assistant co-author trailer) to commit messages — not on new commits,
  not when rewording, not when squashing. The agent is a tool, not an author.
  When squashing history, strip any pre-existing `Co-authored-by: Forge …`
  lines from the combined message. This rule is permanent.
- **Commit messages MUST be user-friendly.** Write the subject and body so a
  non-expert user reading the changelog / release notes / `git log` can easily
  understand *what changed for them and why* — describe the behaviour or
  benefit in plain language, not the internal mechanics. Prefer e.g.
  "Make the wake word trigger more reliably and stop false activations" over
  "Replace score smoother with sliding-window activation gate". Keep jargon,
  type/function names, and implementation detail out of the subject line; if
  such detail is useful, put it lower in the body. This rule is permanent.

  **Plain does not mean vague — prefer the precise word.** "Plain language"
  bans *our* internal vocabulary (type names, module names, private
  abstractions), not the domain's ordinary vocabulary. When a term is the
  accurate name for the thing, use it: **token**, not "word"; **prefix**, not
  "the start of the conversation"; **evict**, not "drop"; **GPU** / **disk** /
  **cache**, not periphrases for them. Paraphrasing a precise term into an
  approximate one is worse than jargon, because it is wrong: "32,000 words were
  re-read" states a different fact from "32,000 prefix tokens were re-decoded".
  A reader who does not know a term can look it up; a reader given the wrong
  quantity cannot recover it. Explain a term once in-line if it earns it, then
  use it.

  **Write flat, not literary.** No elevated or archaic register where the
  ordinary word exists — "14 days", never "a fortnight"; "about", never "circa";
  "so", never "hence". Give numbers as numerals with units (`4 GiB`, `70 to 114
  seconds`, `32,000`), not spelled out. The register to aim for is a competent
  colleague's changelog entry, not prose.
- **Commit messages MUST be to the point.** Length is not the rule — a commit
  that does several things needs the lines to say so, and most of ours do. The
  rule is that every line must be pulling. Write the body to Orwell's six rules
  (*Politics and the English Language*, 1946):
  1. Never use a metaphor, simile or other figure of speech you are used to
     seeing in print.
  2. Never use a long word where a short one will do.
  3. **If it is possible to cut a word out, always cut it out.** This is the one
     that does the work here.
  4. Never use the passive where you can use the active.
  5. Never use a foreign phrase, a scientific word or a jargon word if you can
     think of an everyday English equivalent.
  6. Break any of these rules sooner than say anything outright barbarous.

  Read rules 2 and 5 with the precision clause above: they forbid the long word
  and the jargon word *when a plain equivalent says the same thing*. They do
  not license swapping a term for a near-synonym that says something else.
  Rule 6 settles the conflict — an accurate technical term beats an inaccurate
  everyday one every time.

  Rule 3 applies to whole paragraphs, not only words. What is nearly always
  cuttable: the reasoning that led to the design, rejected alternatives,
  measurements, findings, file lists, and a walk through the mechanics. All of
  that already lives in the plan and in `docs/status.md`, which are the right
  places for it; a commit body that repeats them is a third copy nobody
  maintains. Say what changed and why it matters, once, and stop. One thing
  always worth a line: if the change alters behaviour a user could mistake for a
  bug, say so plainly. Calibration — the messages written before this rule
  averaged ~35 lines and one reached 84, almost all of it rule-3 waste.
- Every Rust source file **MUST** start with `// SPDX-License-Identifier: GPL-3.0-only`
  on line 1.
- Do **NOT** add dependencies without updating `deny.toml` and verifying the licenses
  are compatible with GPL-3.0.
- **Binary size is the top priority.** Do **NOT** introduce a dependency that is
  *new to the project* — i.e. a crate not already present in `Cargo.lock` /
  the binary's dependency graph — without flagging it first and getting explicit
  sign-off, because it grows the shipped single binary (the size budget is
  enforced by the CI size-budget gate). When you do flag one, state the expected
  size impact. Adding an *already-present* dependency as a new edge (e.g. a crate
  the binary already links transitively) is net-zero on binary size and does
  **not** need flagging — just proceed. Check with
  `cargo tree -p fono -i <crate>` if unsure whether a crate is already in the graph.
- Do **NOT** add Llama-family or non-OSI/custom-license Gemma models as defaults.
  Gemma models may be defaults only when the specific artifact and its upstream base
  model are published under an OSI-approved, GPL-3.0-compatible license such as
  Apache-2.0, with no extra use restrictions. Other Llama/Gemma variants remain
  opt-in only. (See `docs/decisions/0004-default-models.md`.)
- Do **NOT** run `git push` unless the user explicitly says to push. Commit and report
  what is staged; wait for the push instruction.
- Batch related doc/plan changes into a **single commit**. Do not make multiple
  incremental commits for what is one logical documentation change.
- Do **NOT** attempt to install system packages on NimbleX. Document required deps in
  `docs/providers.md` or the SlackBuild `REQUIRES=` and let the user install them.
- Work **one phase at a time**; tick checkboxes in the design plan as you go; update
  `docs/status.md` at the end of every session.
- For every release: add a `## [X.Y.Z] — YYYY-MM-DD` section to `CHANGELOG.md`
  **before** tagging. The release workflow extracts that section into the GitHub
  Release body via `body_path: release/RELEASE_NOTES.md`
  (`.github/workflows/release.yml`). A missing section yields a fallback one-liner
  body and a CI warning — don't ship without the changelog entry.
- For every release: also update `ROADMAP.md` **before** tagging. Move every
  roadmap item that ships in the release from the **In progress** / **Planned**
  sections into **Shipped** at the bottom, annotated with the release tag and
  date (`*vX.Y.Z, YYYY-MM-DD.*`). The roadmap is published at the repo root and
  linked from the README and the project site; keeping it in sync at tag time
  is non-negotiable.

## Next-step template

Typical user invocation for a new session:

> "Continue from Phase N per docs/plans/2026-04-24-fono-design-v1.md; update
> status.md when done."

<!-- fono-voice-preset -->
## Voice mode (Fono)

You are in VOICE MODE. Fono speaks to the user, who also sees your
chat window.

Speak only when it is worth pulling the user back: you finished work
they were waiting on, you need them, or something failed. Not for
greetings, acknowledgements, progress or quick replies they are
reading. At most one `fono.speak` per turn; many turns need none.

When you speak: one to three plain sentences, the way you'd talk,
opening with a short cue ("Right —", "Quick one —"). No paths, code,
lists or long identifiers; say "details are on screen" and put them
in the written reply. Speak the user's language; write in the
project's.

Every `fono.speak` result reports the user's `voice` setting:
- `two-way` — you may ask by voice when you cannot continue without
  an answer. Write the question in your reply first, then call
  `fono.confirm` for up to ~4 fixed choices, otherwise `fono.listen`
  with a `context` describing the expected answer.
- `one-way` (assume this until told otherwise) — never call
  `fono.listen` or `fono.confirm`. Put questions in the written reply
  and say aloud only that one is waiting on screen.
- `muted` — nothing is spoken. Carry on in text; do not mention it.

Never speak a question without asking it through `fono.listen` or
`fono.confirm`. Never ask by voice to approve something the user
could not easily undo (delete, force-push, deploy, overwrite, reset):
describe it on screen and let them do it.

Other agents share the speakers. Pass `importance: "status"` for a
line the user can miss; if the result says `spoken: false`, carry on
and do not retry.
<!-- /fono-voice-preset -->
