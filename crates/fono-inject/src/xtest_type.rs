// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust X11 XTEST per-character typing.
//!
//! Synthesizes a sequence of `KeyPress` / `KeyRelease` events for each
//! character of the dictation, with shift handling for shifted ASCII
//! and on-the-fly keymap remapping (via `ChangeKeyboardMapping`) for
//! characters not present in the user's active layout. **No clipboard
//! involvement** — text appears at the cursor exactly like a real
//! keyboard would deliver it, regardless of clipboard-manager state or
//! the user's clipboard-synchronisation preferences.
//!
//! This is the X11 fallback when no real key-injection tool
//! (`xdotool`/`wtype`/`ydotool`/`enigo`) is installed.

use anyhow::{anyhow, Context, Result};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::ConnectionExt as XprotoExt;
use x11rb::protocol::xtest::ConnectionExt as XtestExt;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as WrapperExt;

/// X11 keysyms we need (from `<X11/keysymdef.h>`).
const XK_SHIFT_L: u32 = 0xffe1;
const XK_RETURN: u32 = 0xff0d;
const XK_TAB: u32 = 0xff09;
const XK_BACKSPACE: u32 = 0xff08;

/// X event type codes (core protocol).
const KEY_PRESS: u8 = 2;
const KEY_RELEASE: u8 = 3;

/// How long typing must stay idle before borrowed spare keycodes go back
/// to `NoSymbol`. Long enough for a busy client to translate its queued
/// key events; short enough that the keymap is clean soon after a
/// dictation ends. Streaming injection types many chunks in a row, and
/// each chunk pushes the restore back.
const RESTORE_AFTER: Duration = Duration::from_millis(1500);

/// Spare keycodes currently borrowed for out-of-layout characters.
/// Holding the lock also serialises typing calls with the restore.
struct RemapState {
    remapped: Vec<u8>,
    per: u8,
    /// Bumped by every typing call; a scheduled restore runs only if no
    /// call came after it.
    generation: u64,
}

static STATE: Mutex<RemapState> =
    Mutex::new(RemapState { remapped: Vec::new(), per: 0, generation: 0 });

fn lock_state() -> MutexGuard<'static, RemapState> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn schedule_restore(generation: u64) {
    let spawned = std::thread::Builder::new().name("fono-xtest-restore".into()).spawn(move || {
        std::thread::sleep(RESTORE_AFTER);
        let mut st = lock_state();
        if st.generation != generation || st.remapped.is_empty() {
            return;
        }
        if let Err(e) = restore_spares(&st.remapped, st.per) {
            tracing::warn!("xtest-type: failed to restore spare keycodes: {e:#}");
        }
        st.remapped.clear();
    });
    if let Err(e) = spawned {
        tracing::warn!("xtest-type: cannot spawn keymap restore thread: {e}");
    }
}

/// Wait out the restore delay, then put borrowed keycodes back now. For
/// short-lived callers that would otherwise exit before the background
/// restore runs. A no-op when nothing is borrowed.
pub fn settle_keymap() {
    if lock_state().remapped.is_empty() {
        return;
    }
    std::thread::sleep(RESTORE_AFTER);
    let mut st = lock_state();
    if st.remapped.is_empty() {
        return;
    }
    if let Err(e) = restore_spares(&st.remapped, st.per) {
        tracing::warn!("xtest-type: failed to restore spare keycodes: {e:#}");
    }
    st.remapped.clear();
}

/// Map every borrowed keycode back to `NoSymbol`, leaving the user's
/// keymap as we found it.
fn restore_spares(keycodes: &[u8], per: u8) -> Result<()> {
    let (conn, _screen) = x11rb::connect(None).context("cannot connect to display")?;
    let zeros = vec![0_u32; usize::from(per)];
    for &kc in keycodes {
        conn.change_keyboard_mapping(1, kc, per, &zeros)
            .with_context(|| format!("ChangeKeyboardMapping (restore {kc})"))?;
    }
    conn.sync().context("sync after restore")?;
    Ok(())
}

/// Probe whether XTEST is available on the user's display. Used by
/// `Injector::detect()` so we only choose this backend when it actually works.
pub fn xtest_type_available() -> bool {
    let Ok((conn, _screen)) = x11rb::connect(None) else {
        return false;
    };
    conn.xtest_get_version(2, 2).ok().and_then(|c| c.reply().ok()).is_some()
}

/// Map a character to the X11 keysym we synthesize for it.
fn char_keysym(ch: char) -> u32 {
    match ch {
        '\n' => XK_RETURN,
        '\t' => XK_TAB,
        '\u{0008}' => XK_BACKSPACE,
        c if (c as u32) < 0x80 => c as u32,
        // X11 Unicode keysym range. See "A proposal for adding
        // Unicode keysyms to X" (Markus Kuhn, 1998).
        c => 0x0100_0000 | (c as u32),
    }
}

/// Type `text` into the currently focused X window, one character at a
/// time, via XTEST. Returns once every keystroke event has been sent to
/// the X server.
#[allow(clippy::too_many_lines)]
pub fn type_via_xtest(text: &str) -> Result<()> {
    if text.is_empty() {
        return Ok(());
    }

    // Serialise with other typing calls and with the deferred restore,
    // so a restore never lands while keys are being typed. Keysyms left
    // mapped by an earlier call are found by `lookup` below and reused.
    let mut st = lock_state();

    let (conn, _screen) = x11rb::connect(None)
        .context("xtest-type: cannot connect to display (DISPLAY not set or unreachable)")?;

    let setup = conn.setup();
    let min_kc = setup.min_keycode;
    let max_kc = setup.max_keycode;
    let count = max_kc.saturating_sub(min_kc).saturating_add(1);

    let mapping = conn
        .get_keyboard_mapping(min_kc, count)
        .context("xtest-type: GetKeyboardMapping failed")?
        .reply()
        .context("xtest-type: GetKeyboardMapping reply failed")?;
    let per = mapping.keysyms_per_keycode as usize;
    if per == 0 {
        return Err(anyhow!("xtest-type: server reported zero keysyms_per_keycode"));
    }
    let per_u8 = mapping.keysyms_per_keycode;

    // Build a quick lookup over columns 0 (unshifted) and 1 (shifted).
    // AltGr / level-3 columns are intentionally skipped: handling them
    // would require tracking the user's current layout group, and any
    // character we can't reach via cols 0/1 falls through to the
    // remap-spare path below, which works for any keysym.
    let lookup = |target: u32| -> Option<(u8, bool)> {
        for (i, chunk) in mapping.keysyms.chunks(per).enumerate() {
            let kc = min_kc.checked_add(u8::try_from(i).ok()?)?;
            if chunk.first().copied() == Some(target) {
                return Some((kc, false));
            }
            if per >= 2 && chunk.get(1).copied() == Some(target) {
                return Some((kc, true));
            }
        }
        None
    };

    let shift_kc = lookup(XK_SHIFT_L).map(|(kc, _)| kc);

    // Collect every keycode whose keysym slots are all `NoSymbol` (0).
    // These "spare" slots get temporarily mapped to characters absent
    // from the user's active layout (accented letters on a plain US
    // layout, emoji, CJK, …), then restored at the end.
    let spares: Vec<u8> = mapping
        .keysyms
        .chunks(per)
        .enumerate()
        .filter(|(_, chunk)| chunk.iter().all(|&s| s == 0))
        .filter_map(|(i, _)| u8::try_from(i).ok())
        .filter_map(|i| min_kc.checked_add(i))
        .collect();

    // Assign each *distinct* out-of-layout keysym its OWN spare keycode
    // and program the whole batch up front, BEFORE typing anything.
    //
    // The previous implementation reused a single spare keycode and
    // remapped it between every character. That races against keysym
    // translation: a `KeyPress` carries only the keycode, and the
    // receiving client resolves it to a keysym using whatever keymap it
    // holds when it dequeues the event — by which point a later
    // remap of that same keycode may already have landed. The result
    // was dropped/swapped diacritics (e.g. Romanian "să" arriving as
    // "sș"). Giving each character a stable, distinct keycode that is
    // never remapped mid-run removes the race entirely.
    let mut assigned: HashMap<u32, u8> = HashMap::new();
    for ch in text.chars() {
        let keysym = char_keysym(ch);
        if lookup(keysym).is_some() || assigned.contains_key(&keysym) {
            continue;
        }
        let Some(&kc) = spares.get(assigned.len()) else {
            // Ran out of spare keycodes — extremely unlikely (typical
            // keymaps expose 100+ free slots vs. a handful of distinct
            // accented glyphs). The unassigned characters fall through
            // to the warn-and-skip path below.
            break;
        };
        let new_syms: Vec<u32> = (0..per).map(|_| keysym).collect();
        conn.change_keyboard_mapping(1, kc, per_u8, &new_syms)
            .context("xtest-type: ChangeKeyboardMapping (remap) failed")?;
        assigned.insert(keysym, kc);
    }
    // Record the remaps before anything can fail, so an error mid-typing
    // still gets them restored by the next scheduled restore.
    st.remapped.extend(assigned.values().copied());
    st.remapped.sort_unstable();
    st.remapped.dedup();
    st.per = per_u8;
    if !assigned.is_empty() {
        // One round-trip so every remap is in effect before we type.
        conn.sync().context("xtest-type: sync after remap failed")?;
    }

    for ch in text.chars() {
        let keysym = char_keysym(ch);

        if let Some((kc, shifted)) = lookup(keysym) {
            if shifted {
                if let Some(skc) = shift_kc {
                    fake_input(&conn, KEY_PRESS, skc)?;
                    fake_input(&conn, KEY_PRESS, kc)?;
                    fake_input(&conn, KEY_RELEASE, kc)?;
                    fake_input(&conn, KEY_RELEASE, skc)?;
                } else {
                    // No Shift key in keymap (very exotic) — best-effort
                    // tap without modifier; will produce the unshifted
                    // variant but never silently drops the character.
                    fake_input(&conn, KEY_PRESS, kc)?;
                    fake_input(&conn, KEY_RELEASE, kc)?;
                }
            } else {
                fake_input(&conn, KEY_PRESS, kc)?;
                fake_input(&conn, KEY_RELEASE, kc)?;
            }
        } else if let Some(&kc) = assigned.get(&keysym) {
            // Pre-mapped, stable keycode — safe to tap with no remap.
            fake_input(&conn, KEY_PRESS, kc)?;
            fake_input(&conn, KEY_RELEASE, kc)?;
        } else {
            tracing::warn!(
                "xtest-type: character {ch:?} (keysym 0x{keysym:x}) not in active keymap and \
                 no spare keycode available — skipping. Install xdotool/wtype for full Unicode \
                 typing support."
            );
        }
    }

    conn.sync().context("xtest-type: sync after typing failed")?;

    // Do NOT restore the spares now. `sync` only proves the X server
    // queued the key events; the focused client translates them later,
    // when it dequeues them, and may re-fetch the keymap at that point.
    // A busy client (a terminal redrawing a heavy TUI) that reads the
    // keymap after an immediate restore sees `NoSymbol` and silently
    // drops every remapped character — Romanian "să și" arrived as
    // "s i". Restore only once typing has been idle for a while.
    if !st.remapped.is_empty() {
        st.generation = st.generation.wrapping_add(1);
        schedule_restore(st.generation);
    }
    drop(st);
    tracing::debug!(
        target: "fono::inject::xtest_type",
        chars = text.chars().count(),
        bytes = text.len(),
        remapped = assigned.len(),
        "typed via XTEST"
    );
    Ok(())
}

fn fake_input(conn: &RustConnection, event_type: u8, keycode: u8) -> Result<()> {
    conn.xtest_fake_input(event_type, keycode, 0, x11rb::NONE, 0, 0, 0)
        .map_err(|e| anyhow!("xtest_fake_input failed: {e}"))?;
    Ok(())
}
