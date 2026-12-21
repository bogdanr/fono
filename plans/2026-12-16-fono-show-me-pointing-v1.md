# Show me: the assistant points at things on your screen

## Objective

Ask the assistant where something is ("where do I set the print margins?") and
have it circle the control on screen and say one sentence about it. The user
does the clicking. It must work with most models and providers, local models
included.

This is the tutor half of OpenAI's Skydive (launched 2026-12-14, macOS only, no
API) without the operator half. Fono injects no input, so there is no wrong
click to guard against, and it sends at most one image per turn, so cost stays
bounded.

Not in this plan: clicking and typing for the user, continuous screen video,
talking over the assistant's voice, the realtime (Gemini Live) path.

## Design

### One tool, two ways to say where

The model gets one tool, `point`, on the staged assistant path (key press →
speech-to-text → model → speech). That path already runs tool calls for cloud
providers and holds local models to a grammar (ADR 0029), so `point` is one
more tool, not new plumbing.

```json
{
  "name": "point",
  "description": "Mark a place on the user's screen so they can see where to click. Give either an element id from the element list, or x and y on the screenshot you were shown.",
  "parameters": {
    "type": "object",
    "properties": {
      "element": { "type": "integer" },
      "x": { "type": "integer", "minimum": 0, "maximum": 1000 },
      "y": { "type": "integer", "minimum": 0, "maximum": 1000 },
      "label": { "type": "string" }
    }
  }
}
```

| | By screenshot coordinates | By element id |
|---|---|---|
| How | Model sees the `fono_screen` image and returns x, y on a 0 to 1000 scale | Fono lists the focused window's named controls as text, from the accessibility tree (AT-SPI over D-Bus); the model returns an id |
| Works with | Vision models: OpenAI, Anthropic, Gemini in the catalogue, any vision model set by id | Any model with tool calling: Groq, Cerebras, OpenRouter, local |
| Accuracy | Varies by model, unmeasured | Exact; Fono holds the rectangle |
| Cost per turn | One image, only when the model asks | Text |
| Weak on | Models that place coordinates badly | Apps that expose no tree (canvases, image editors, some Electron apps) |

The model may call `point` more than once in a turn (a numbered sequence of
steps). Marks clear on the next turn, on Escape, or after a timeout.

### Coordinates

`x` and `y` refer to the image the model was shown. Fono keeps, for the last
capture, the rectangle of the screen that image covers and maps back to screen
pixels. Automatic capture grabs the focused window (ADR 0031), so on X11 the
window's origin and size come from `x11rb`, already linked.

On Wayland Fono cannot learn where a window sits, and accessibility positions
are relative to the window as far as I know (unverified). So Wayland needs a
whole-output capture for this feature, which ADR 0031 rules out today. X11
ships first; Wayland waits for the decision under Open decisions.

### Overlay

`fono-overlay` draws one small panel today. Pointing needs a second surface:
full-screen, transparent, click-through, never focused, on the output that
holds the target.

- X11: override-redirect window with an empty input shape (also used through
  Xwayland on GNOME, as the panel is today).
- wlroots, KDE: layer-shell overlay layer with an empty input region.
- Shapes, in the existing software renderer: ring, box, arrow, text label,
  step number. No new dependency.
- New `OverlayCmd` variants: show marks, clear marks.

### Element list

A module in `fono-core` (or `fono-inject`, next to focus detection) that walks
the focused window's accessibility tree over `zbus` (already linked) and
returns rows of id, role, name and rectangle.

- Keep only elements that are showing, named and actionable (button, menu
  item, check box, text field, tab, link, list item).
- Cap the list (start at 150 rows) and report the cut-off to the model.
- The list rides the turn as a tool result of a second tool, `screen_elements`,
  so it costs nothing on turns that do not need it and never touches the cached
  system prompt (ADR 0029, item 2).
- Skip the window entirely when it is on the private-window list
  (`PRIVATE_WINDOW_CLASSES`, `crates/fono-core/src/screen_capture.rs`).

### Which models may point by coordinates, and in which units

Measured 2026-12-16 (see `docs/status.md`): OpenAI `gpt-5.6-luna`, Gemini
`gemini-flash-lite-latest` and Claude Haiku 5.5 each hit 80 of 80 buttons, but
only in the units they follow. Gemini answers on a 0 to 1000 scale whatever it
is told; Haiku answers in image pixels whatever it is told; the OpenAI model
follows either.

So the provider catalogue gains a convention per model, not a flag:
`point_coords: Option<PointCoords>` with `Scale1000` or `ImagePixels`. The
`point` schema, the sentence in the prompt and the mapping back to the screen
all follow it. `None` means elements only. A model the user sets by id is
`None` until `fono bench-point --model provider=id` shows which convention it
passes under.

The `x`/`y` bounds in the schema above (0 to 1000) are the `Scale1000` form;
under `ImagePixels` they are the image's width and height, which the prompt
states.

### Gates and config

- `point` and `screen_elements` are offered when `[assistant.tools].enabled`
  is on. `x`/`y` are in the schema only when the model has vision,
  `[assistant].prefer_vision` is on and the model has a `point_coords`.
- No new config block. One new key if wanted: `[assistant].show_me = true`
  (default on; it only draws, and only when asked).
- Who may use it: the assistant key only. A wake word or a network satellite
  speaks to a room; drawing on the screen for them is harmless but pointless,
  so the tool is not offered there.

## Implementation plan

### Phase 0 — Measure pointing (blocking gate)

- [x] 0.1. Test page: a local HTML file that shows 40 labelled targets of
  mixed size (24 px to 200 px) and records where a mark lands.
- [x] 0.2. `fono bench-point` (feature `bench-point`): for each vision model,
  send the screenshot plus "where is the button labelled X?", collect x, y,
  score hit or miss and distance. Run at normal priority, not under `nice`.
- [x] 0.3. Run it against the catalogue's multimodal models for OpenAI,
  Anthropic and Gemini at two image sizes (long edge 1,280 and 1,600). Haiku
  went through OpenRouter; the Anthropic key on this machine is rejected.
- [x] 0.4. AT-SPI probe. Partial: Firefox, Chromium and gtk3-demo only; no
  office suite, file manager or Qt program is installed here.
- [x] 0.5. Results are in `docs/status.md`. Gate passed for all three
  providers, each under one coordinate convention.
- [ ] 0.6. A harder page: icon-only toolbar buttons, a dense dialog, two
  buttons with the same label in different groups. The first page scored
  100% for every model, so it cannot rank them.

### Phase 1 — ADR

- [ ] 1.1. ADR `0046-pointing-at-the-screen.md`: one tool with two targets,
  no input injection, the model flag, the Wayland position limit. Amend ADR
  0031 if whole-output capture is approved.
- [ ] 1.2. CHANGELOG `[Unreleased]` entry, ROADMAP "Up next" block.

### Phase 2 — Overlay surface and marks

- [x] 2.1. Renderer: ring, outline, underline, label, step number; unit
  tests on the pixels. No arrow.
- [x] 2.2. X11 backend. Built as one small shaped window per mark instead of
  a full-screen surface: a full-screen transparent window blacks out the
  screen when no compositor runs, and a shaped one does not.
- [ ] 2.3. Layer-shell backend.
- [x] 2.4. A `MarkLayer` handle of its own (show, clear) rather than
  `OverlayCmd` variants, so the five panel backends are untouched; clears on
  the next assistant key press, Escape and a 10 s timeout.
- [x] 2.5. Looked at on one 1920 by 1200 output at 96 dpi, with and without
  a compositor; not on two monitors or HiDPI. The debug command used for
  this was removed again; `examples/smoke_point.rs` draws through a model.

### Phase 3 — `point` by coordinates

- [x] 3.1. Capture records the screen rectangle it covers (`xwininfo` on the
  window the tool grabbed; dropped when the proportions do not match).
- [x] 3.2. `point` descriptor and reader in `fono-assistant/src/point.rs`,
  offered on the request after a screenshot. It carries a `say` argument so
  the turn needs no third request. No grammar row: local models have no
  vision and are not offered it.
- [ ] 3.3. Anthropic: the client has no `fono_screen`; wiring it and `point`
  is its own piece of work.
- [x] 3.4. `point_coords` in the provider catalogue: OpenAI and OpenRouter
  `ImagePixels`, Gemini `Scale1000`, others none.
- [x] 3.4a. The assistant sends `reasoning_effort: "none"` to OpenAI; a
  pointing turn on `gpt-6-luna` ran end to end.
- [x] 3.5. The tool result is templated; a mark that failed is handed back
  to the model as a failure.
- [x] 3.6. Unit tests for the mapping (offset window, reduced image, both
  conventions, out of range). Live runs on Xvfb for three providers.
- [x] 3.6a. `point` asks for a box and a shape; Fono draws a ring only for
  things up to 36 px. Boxes measured with `fono bench-point --boxes`.
- [ ] 3.7. Try it through the daemon on the real desktop, in daily programs.
  One text question was run against the real screen; none by voice yet.

### Phase 3b — Wayland, macOS, Windows (2026-12-19)

- [x] 3b.1. `CaptureArea` (`Rect` or `Screen`); `ScreenPoint` in fractions;
  `MarkLayer::screen_size()`.
- [x] 3b.2. Wayland portal rung (whole screen). Marks through Xwayland.
- [ ] 3b.3. Run end to end on GNOME: blocked on the first-time "allow
  screenshots" dialog on the test machine.
- [x] 3b.4. macOS `screencapture` rungs and NSPanel marks; panels checked
  in place.
- [ ] 3b.5. Run end to end on macOS: needs Screen Recording granted.
- [x] 3b.6. Windows GDI rung (foreground window, GDI+ PNG) and layered
  window marks with hook-based clearing; run end to end twice.
- [ ] 3b.7. Clear-on-press on Windows by a person; KDE, sway, Hyprland;
  Retina; several monitors.
- [x] 3b.8. ADR 0031 amended for whole-screen capture on Wayland and macOS.

### Phase 4 — `point` by element

- [ ] 4.0. Decide how accessibility gets switched on. On this i3 desktop
  `org.a11y.Status.IsEnabled` is `false` and no program exposes a tree; GTK
  programs register once it is `true`, Chromium and Electron also need
  `--force-renderer-accessibility`, Firefox needs `GNOME_ACCESSIBILITY=1` or
  the property at start. Options: Fono sets the property when the feature is
  on, or `fono doctor` says how. Either way this route is not the default
  one off GNOME and KDE.
- [ ] 4.1. AT-SPI walker with the filters and cap above; times out at 300 ms
  and reports "no elements" on failure. Firefox's tree for the test page
  (876 nodes) walked in 0.14 s.
- [ ] 4.2. `screen_elements` tool; `point {element}` resolves against the
  list from the same turn.
- [ ] 4.3. `fono doctor`: accessibility bus reachable, element count for the
  focused window.
- [ ] 4.4. Tests against a recorded tree fixture.

### Phase 5 — Docs and release

- [ ] 5.1. `docs/providers.md` (which models point by coordinates),
  `docs/troubleshooting.md` (apps with no accessibility tree, how to switch it
  on in Chromium and Electron).
- [ ] 5.2. Size-budget gate. Expected growth: small, no new crate. Headroom at
  0.23.0 was 972,624 B.
- [ ] 5.3. Pre-commit gate, CHANGELOG, ROADMAP.

## Verification criteria

- On X11, "where is the bold button?" in LibreOffice Writer draws a ring on
  Bold with a cloud vision model, and again with a local text-only model
  through the element list.
- A mark lands on the right pixel on a second monitor and on a scaled output.
- Clicking through a mark reaches the app underneath; the overlay never takes
  focus.
- With a password manager focused, no screenshot and no element list leave
  the machine, and the model says why.
- A model with no `point_coords` is never offered `x`/`y`.
- Marks clear on the next turn and on Escape.
- No new entry in `Cargo.lock`; size gate green.

## Open decisions

1. **Wayland.** Decided 2026-12-19: whole-screen capture through the portal,
   ADR 0031 amended. macOS takes the main display the same way.
2. **`show_me` key.** A switch of its own, or ride `[assistant.tools].enabled`?
   Recommendation: no new key.
3. **Realtime.** Offering `point` to Gemini Live needs the tool-call seam ADR
   0035 deferred. Separate plan once this ships.

## Unverified

- Pointing on anything harder than the first test page (task 0.6).
- AT-SPI on LibreOffice, a file manager and Qt programs; why 2 of 40 Firefox
  rectangles came back with a wrong position.
- The claim that Wayland positions are window-relative is from memory, not
  from a test. This machine runs i3 on X11.
- `fono_screen` is not wired on the Anthropic client (`anthropic_chat.rs` has
  no mention of it), so Phase 3.3 is real work, not a check.
