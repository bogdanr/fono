# Text injection in Fono

Fono delivers transcribed text to your active window via a layered injection
stack. This document explains the precedence, override mechanisms, and
troubleshooting recipes for each scenario.

## How injection works

For every dictation Fono:

1. **Types the text** into the focused window with the first available
   backend (priority order below).
2. **Falls back to the clipboard** if typing fails or no backend is
   available. The first time this happens a notification says "Press
   Ctrl+V or Shift+Insert to paste". The clipboard is written in-process
   (Wayland data-control or X11), and `wl-copy`, `xclip` or `xsel` are
   used only when that fails.

The tray's *Preferences → Also copy transcript to clipboard*
(`[general].also_copy_to_clipboard`, off by default) also puts every
typed dictation on the clipboard, so it can be pasted again.

## Backend detection priority

On Linux, Fono picks the first match from this list:

| # | Backend | Detection | Notes |
|---|---|---|---|
| 1 | `[inject].backend` or `FONO_INJECT_BACKEND` | manual | `auto`, `clipboard`, `wtype`, `ydotool`, `xdotool`, `xtest`, `enigo`, `none`; set with `fono use inject <backend>` |
| 2 | clipboard | GNOME on Wayland | GNOME asks "Allow input emulation?" for typed keys, so Fono pastes by default there; `fono use inject xdotool` opts in to typing |
| 3 | `xdotool` | X11 session + `which xdotool` | X11 subprocess injection |
| 4 | `wtype` | `which wtype` + the compositor offers the virtual-keyboard protocol | Wayland (sway, Hyprland and other wlroots compositors) |
| 5 | `ydotool` | `which ydotool` | Wayland uinput; needs ydotoold running |
| 6 | `xdotool` | `which xdotool` | XWayland apps on a Wayland session |
| 7 | `xtest-type` | x11rb XTEST probe | **Pure-Rust X11 fallback** that types each character via XTEST. Used on X11 when nothing above is installed. |
| 8 | clipboard only | — | Last resort — populates the clipboard, you paste manually |

`enigo` is the only typing backend on macOS and Windows. On Linux it is an
opt-in build feature (`enigo-backend`, needs libxdo) and, when built in,
replaces `xdotool` at step 3.

Run `fono doctor` to see which backend was picked on your machine, and run
`fono test-inject "hello"` to send a test string without touching the
recording pipeline.

## Common scenarios

### Wayland (sway, Hyprland, wlroots compositors)

Install `wtype` for direct typing. Fono auto-detects it.

```sh
sudo pacman -S wtype          # Arch
sudo apt install wtype        # Debian/Ubuntu
sudo slackpkg install wtype   # NimbleX/Slackware (if available)
```

If `wtype` isn't packaged, fall back to `ydotool` (needs `ydotoold` running)
or accept the clipboard-only path.

### KDE Plasma Wayland (KWin)

`wtype` needs the `virtual-keyboard-v1` protocol. Fono checks whether
KWin offers it to clients and skips `wtype` when it does not, moving on
to `ydotool` (works everywhere, needs `ydotoold` running) or `xdotool`
(XWayland apps only). With neither installed, Wayland-native KDE apps get
the clipboard fallback and a manual Ctrl+V.

### X11 (i3, KDE-X11, GNOME-X11, Xfce, MATE, LXQt)

The built-in `xtest-type` backend works without any extra system
packages. `xdotool` is picked first if it is installed; `xtest-type`
covers the same ground without it.

### Terminals, Vim/Emacs, tmux

Because Fono types characters directly rather than synthesizing a paste
shortcut, terminal copy-paste rebindings and Vim's normal-vs-insert mode
don't interfere — as long as the focused window accepts keyboard input,
the text lands. In Vim, you still need to be in insert mode when the
dictation finishes for the characters to enter the buffer.

## Troubleshooting

### "Nothing pasted into the focused window"

1. Run `fono test-inject "smoke-test" --no-clipboard` and check which
   backend it reports. If it says `none`, install one of the tools above.
2. If the backend ran successfully but the text didn't land, the focused
   app may not accept synthesized key events (some Electron-on-Wayland
   builds are picky). Try forcing a different backend with
   `FONO_INJECT_BACKEND=wtype fono test-inject "smoke-test"`.
3. If keystroke injection fails entirely (e.g. `wtype` on KDE Wayland),
   the clipboard fallback should have populated your clipboard. Press
   your usual paste shortcut to recover.

### "Clipboard is empty"

Run `fono test-inject "x" --no-inject` and inspect the per-tool diagnostic.
Each row shows whether the tool is installed and whether it succeeded:

```
✓ wl-copy  [wayland  ] ok
✗ xclip    [-        ] not installed
✓ xsel     [clipboard] ok
✓ xsel     [primary  ] ok
readback: MATCHES (1 byte via wl-paste)
```

`readback: MATCHES` means the bytes are in the clipboard — if your
clipboard manager doesn't show them, the issue is on the manager's side,
not Fono's. Install `xclip` (most clipboard managers register `xclip`
writes more reliably than `xsel`).

### "First dictation works, second one doesn't"

Possibly a clipboard-manager race. Run
`fono test-inject "x" --no-inject` to confirm the clipboard tools succeed
on a fresh invocation, and file an issue with the diagnostic output if the
problem reproduces.

### "Text appears in the wrong window"

Fono types into whichever window has keyboard focus when the pipeline
finishes. If your compositor doesn't keep focus during the brief
recording-toast period, increase `audio.auto_stop_silence_ms` in config
so the recording ends with a deliberate pause instead of mid-word,
giving focus time to settle.
