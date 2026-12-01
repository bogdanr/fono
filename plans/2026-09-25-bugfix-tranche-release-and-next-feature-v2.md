# Bug-fix tranche (4 commits), release, then automatic translation

## Objective

Ship the audit's first tranche of fixes from `docs/audit/findings.md` as **four themed
commits**, cut a release for the unreleased work since v0.18.1, then start automatic
translation. No crate new to `Cargo.lock`; binary size delta ≈ 0.

## Changes from v1

- **`F-L001` dropped** (45 s cloud STT cap stays). Record it in the ledger as *rejected*.
- **One-finding-per-commit rule overridden** by the user: findings are grouped by what the
  user notices. Record this override at the top of the ledger's Stage 3.5 rules so the
  ledger doesn't contradict the history.
- **`F-0008` (wake-model SHA pin) dropped** from this tranche: the default `hey_fono`
  model isn't hosted yet (`crates/fono-audio/src/wake_registry.rs:189`), so there is
  nothing to pin. It stays open in the ledger.

## Implementation Plan

- [ ] 0. Ledger housekeeping (goes in commit 1, no separate commit): approve the IDs below,
      mark `F-L001` rejected and `F-0008` deferred, and note the grouping override.
      Re-check each finding against today's tree before fixing it. The anchor is 2026-08-07,
      and spot-checks show the listed sites are unchanged.

### Commit 1 — "Dictated text is never lost silently"

- [ ] 1a. `F-M001`: a failed typing tool (`ydotool` / `wtype` / `xdotool`) returns an
      error so the clipboard fallback fires, instead of reporting success
      (`crates/fono-inject/src/inject.rs:575-585`). Keep the recreated shim harness as
      the regression test.
- [ ] 1b. `F-A004`: one hyphen in ordinary prose no longer switches cleanup into
      shell-command mode; add the Romanian hyphenated fixture from the ledger.
- [ ] 1c. `F-B004`: hide the tray's "Pause hotkeys" item until it works
      (`crates/fono-tray/src/menu.rs:138`, handler `crates/fono/src/daemon.rs:1192`), and
      update the menu test that locks it in.
      Rationale: all three are things a desktop user sees directly.

### Commit 2 — "Fono shuts down cleanly"

- [ ] 2a. `F-B001` + `F-B002` + `F-C001`: one shutdown channel fed by SIGTERM, SIGINT,
      tray Quit and the `Shutdown` IPC request, all ending in the daemon's existing clean
      exit path. `Shutdown` replies before exiting (`crates/fono/src/daemon.rs:2030-2032`),
      so the installers' wait works; mDNS sends its goodbye; systemd stops stop cleanly.
- [ ] 2b. Add a test that sends SIGTERM and asserts a clean exit. The daemon loop has 7%
      coverage, so this test is the only check on the change.

### Commit 3 — "The LAN speech server is protected by its token"

- [ ] 3a. `F-H001`: the Wyoming server checks the configured token through the existing
      `auth::decide` path. The comparison is written in-tree to take constant time (no
      `subtle`). It is enforced only when a token is set, so setups without one are
      unaffected.
- [ ] 3b. `F-H002`: resolve server tokens via `secrets.resolve`, not bare `env::var`
      (`crates/fono/src/daemon.rs:3639-3640`, `:3843-3844`), so `fono keys add` works.
      Must ship with 3a.
- [ ] 3c. `F-G001`: bound the Wyoming header read before allocating, so a peer that
      never sends a newline can't use up memory. Keep the newline-free-stream harness.
      The changelog must say plainly that a configured token is now enforced, so a user
      whose Home Assistant starts failing knows why.

### Commit 4 — "Updates and downloads can't leave you with a broken install"

- [ ] 4a. `F-O001`: if replacing the binary fails during `fono update`, the backup is
      renamed back, so a `fono` binary is always present.
- [ ] 4b. `F-O002`: when a resumed download gets a full `200` instead of a partial
      response, truncate and rewrite instead of appending
      (`crates/fono-download/src/lib.rs:131`).

### After the fixes

- [ ] 5. Mark each approved ledger row resolved with its commit SHA (fold into the release
      doc commit so this is not a fifth fix commit).
- [ ] 6. Release: write `[Unreleased]` in `CHANGELOG.md` from `docs/status.md`
      (2026-08-06 → 2026-08-17: disk-kept conversations, automatic GPU offload, `q8_0` KV,
      chunked long-prompt prefill, GPU-crash fallback) plus the four fixes; update
      `ROADMAP.md` Shipped; size-budget gate; tag. Push only when told.
- [ ] 7. Next feature: refresh `plans/2026-04-28-fono-auto-translation-v1.md` against the
      current pipeline, then build translation. The first slice is the zero-latency
      English-target path.

## Verification Criteria

- Exactly four fix commits, each signed off, each naming its finding IDs in the body (not
  the subject), each passing `cargo fmt --check`, `clippy -D warnings`, and
  `cargo test --workspace --tests --lib` under `nice -n 10`.
- Regression tests from the ledger harnesses for `F-M001`, `F-A004`, `F-G001` are kept and
  fail on the pre-fix tree.
- `./tests/check.sh --size-budget` green before any push.
- Ledger shows `F-L001` rejected, `F-0008` deferred, every fixed ID resolved with a SHA.

## Potential Risks and Mitigations

1. **Grouped commits are harder to revert one fix at a time.**
   Mitigation: themes are independent of each other; within a commit, keep each finding's
   change and test clearly separable so a partial revert is a manual edit, not archaeology.
2. **Token enforcement breaks a Home Assistant setup that set a token but never sent it.**
   Mitigation: enforce only when configured; call it out in the changelog.
3. **Shutdown refactor regresses the daemon loop.**
   Mitigation: the SIGTERM test in 2b, plus a manual `systemctl stop` check.
4. **Ledger drift since the August anchor.**
   Mitigation: task 0 re-checks every finding before its fix.

## Alternative Approaches

1. **Three commits:** merge commits 3 and 4 into "Network and update hardening". Fewer
   commits, but it mixes a behaviour change users may notice (token enforcement) with
   silent robustness fixes, which makes the release notes muddier.
2. **Two commits (user-visible vs. internal):** the minimum, but commit 2 of that split
   would bundle shutdown, auth and update logic, making review and bisecting poor.
