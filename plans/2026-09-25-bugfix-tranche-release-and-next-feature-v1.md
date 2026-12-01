# Bug-fix tranche, 0.18.2 release, then automatic translation

## Objective

Turn the finished-but-unactioned code audit (`docs/audit/findings.md`) into shipped fixes,
cut a release for the 7 weeks of unreleased work since v0.18.1, then start the next
roadmap feature. Nothing in this plan adds a crate new to `Cargo.lock`.

## Findings that shape the plan

- The audit ran Stages 1–2 and Tasks 3.1–3.3 in full; only **Task 3.4 (approval) was
  never done**, so no fix has landed. Spot-checks on today's tree confirm the top
  findings are still open: `crates/fono-inject/src/inject.rs:575-585` (non-zero exit
  still returns `Ok`), `crates/fono/src/daemon.rs:2030-2032` (`Shutdown` exits before
  replying), `crates/fono/src/daemon.rs:3639-3640` (bare `env::var`),
  `crates/fono-net/src/wyoming/server.rs:67` + `:139` (token never checked),
  `crates/fono-download/src/lib.rs:131` (append on a 200), `crates/fono/src/daemon.rs:1192`
  (Pause hotkeys is a no-op).
- `CHANGELOG.md:8` `[Unreleased]` is empty, yet `docs/status.md` records shipped-quality
  work since v0.18.1: conversations kept on disk, automatic GPU offload, `q8_0` KV,
  chunked long-prompt prefill (F-J001 fix), doctor compute listing, GPU-crash fallback.
- Since 2026-09-01 all effort went into the larger-than-RAM research workbench, which
  changed no Fono code and is blocked on a memory-starvation run that needs explicit go.
- Automatic translation is first in "Up next" (`ROADMAP.md:160-176`) and nothing of it is
  built (`set_translate(false)` everywhere in `crates/fono-stt/src/whisper_local.rs`). Its
  plan, `plans/2026-04-28-fono-auto-translation-v1.md`, predates the four-way backend
  model, context rules and streaming cleanup, so it needs a refresh, not a rewrite.

## Implementation Plan

### Part A — Audit first tranche (all XS/S, net-zero size)

- [ ] A1. Approve by ID in the ledger (Task 3.4) the eight-ID first tranche plus the cheap
      extras: `F-M001`, `F-H001`+`F-H002`, `F-B001`+`F-B002`+`F-C001`, `F-O002`, `F-B004`,
      and `F-L001`, `F-O001`, `F-G001`, `F-A004`. Rationale: the audit's own rules forbid
      fixing without ID-level approval.
- [ ] A2. `F-M001` — make failed injector subprocesses return an error so the clipboard
      fallback fires. Recreate the `ydotool` shim harness from the ledger and keep it as the
      regression test. Highest value in the whole audit: dictations are lost while reported
      as typed.
- [ ] A3. `F-H001` + `F-H002` together — enforce the Wyoming server token through the
      existing `auth::decide` path and resolve both tokens via `secrets.resolve`. Must ship
      together or users who set the token via `fono keys add` get locked out.
- [ ] A4. `F-B001` + `F-B002` + `F-C001` as one shutdown channel fed by SIGTERM, SIGINT,
      tray Quit and `Request::Shutdown`; reply `Ok` before exiting. Fixes unclean systemd
      stops, lost mDNS goodbye, and the installer's anti-race wait.
- [ ] A5. `F-O002` — truncate instead of append when a resume request gets a 200; pairs
      with pinning the wake-model SHA (`F-0008`, XS).
- [ ] A6. `F-O001` — restore the backup binary when `persist` fails during `fono update`.
- [ ] A7. `F-B004` — hide "Pause hotkeys" until implemented, and update the menu test that
      locks it in.
- [ ] A8. `F-L001` — raise the 45 s cloud STT cap to the project's 300 s so long dictations
      are slow rather than lost.
- [ ] A9. `F-G001` — bound the Wyoming header read before allocating; `F-A004` — stop one
      hyphen switching prose into shell-cleanup mode, with a Romanian fixture.
- [ ] A10. Mark each ledger row resolved with its commit SHA. One finding (or approved
      group) per commit, full pre-commit gate each time.

### Part B — Release 0.18.2 (or 0.19.0, since disk conversations is user-visible)

- [ ] B1. Reconstruct `[Unreleased]` from `docs/status.md` entries 2026-08-06 → 2026-08-17
      plus Part A fixes, in user-facing language.
- [ ] B2. Move shipped items into `ROADMAP.md` Shipped; refresh the "Recently shipped" box.
- [ ] B3. Size-budget gate, then tag. Push only on explicit instruction.

### Part C — Next feature: automatic translation

- [ ] C1. Refresh the April translation plan against the current pipeline: backend
      four-way choice, `[[context_rules]]`, streaming cleanup injection, live dictation.
- [ ] C2. Fast path to English: Whisper `translate` mode locally and the
      `/audio/translations` endpoint for Groq/OpenAI — zero extra latency.
- [ ] C3. General pair path: translation folded into the existing cleanup LLM call rather
      than a new stage, so it costs no extra round trip. Note the cleanup guard
      `looks_like_translated_cleanup` in `crates/fono-polish/src/llama_local.rs:1149` must
      be told translation is intended, or it will reject the output.
- [ ] C4. Per-app target language via `[[context_rules]]`; `fono translate <text> --to`.
- [ ] C5. Batch and live parity, then fixtures in the multilingual quality gate.

### Part D — Parked, explicitly

- [ ] D1. Larger-than-RAM research: leave paused at the dry-run point; resume only with an
      explicit go for the starvation run.

## Verification Criteria

- Each Part A fix lands with a kept regression test; the five reproduced findings' harnesses
  fail before and pass after.
- `cargo fmt --check`, `clippy -D warnings`, `cargo test --workspace --tests --lib` and
  `./tests/check.sh --size-budget` all green; binary size delta ≈ 0.
- The ledger shows a disposition for every approved ID and a SHA for every resolved one.
- The release has a non-empty CHANGELOG section and an updated ROADMAP.
- Translation: Romanian speech → English text at the cursor on batch and live paths, with
  English-target latency no worse than plain dictation.

## Potential Risks and Mitigations

1. **Findings drifted since the 2026-08-07 anchor.**
   Mitigation: re-anchor each finding against today's tree before fixing (spot-checks show
   the top six unchanged).
2. **Wyoming token enforcement breaks existing Home Assistant setups.**
   Mitigation: only enforce when a token is configured; call it out in the changelog.
3. **Shutdown-channel refactor touches the daemon loop at 7% coverage.**
   Mitigation: add a SIGTERM integration test; keep the change to the `select!` arm.
4. **Translation collides with the cleanup safety checks built to stop translation.**
   Mitigation: pass the target language into the guard explicitly; test both directions.

## Alternative Approaches

1. **Talk over the assistant (PipeWire AEC barge-in) next instead of translation:** plan
   exists and it finishes the conversation story, but it is Linux-only at first, depends on
   a PipeWire module being present, and serves fewer users than dictation does.
2. **Whole audit ledger instead of the first tranche:** closes the 26 S3s too, but several
   (config file lock, FSM dead-surface removal) are design changes better done one at a time.
3. **Resume larger-than-RAM research first:** highest ceiling, but a month in it has shipped
   nothing and needs a risky run; better after a release is out.
