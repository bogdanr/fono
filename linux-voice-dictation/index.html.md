<!-- https://fono.page/linux-voice-dictation/ -->

> Press a key, speak, and Fono types into any Linux app. Works on GNOME, KDE Plasma, sway, Hyprland and X11, runs Whisper offline, free and open source.

# Voice dictation for Linux.

Press `F7`, speak, and Fono types what you said into the window you're using: a browser, an editor, a terminal or a chat. **It works on X11 and Wayland, runs Whisper on your own computer, and is free and open source.**

curl -fsSL https://fono.page/install | sh

[Source on GitHub](https://github.com/bogdanr/fono)

- GNOME, KDE Plasma, sway, Hyprland, COSMIC and X11
- Works offline
- One download under 25 MB
- GPL-3.0, no account

## How it works

1. **Press the key and talk** — Tap `F7` to start and again to stop, or hold it and let go when you're done. A small panel at the bottom of the screen shows that Fono is listening.
2. **Whisper turns speech into text** — Whisper runs on your processor, or on your graphics card through Vulkan. An optional language model removes filler words and fixes punctuation.
3. **The text appears at your cursor** — Fono types into the focused window. If typing fails, the text goes to the clipboard, so nothing is lost.

## Works with your desktop

Fono picks the right way to show its panel, register the hotkey and type text for each desktop. `fono doctor` tells you what it chose.

| Desktop | Hotkey | Typing |
|---|---|---|
| GNOME on Wayland | Global shortcuts portal (GNOME 47 and later) | Clipboard, then `Ctrl`+`V`, because GNOME asks permission before an app may type. `fono use inject ydotool` types instead. |
| KDE Plasma on Wayland | Global shortcuts portal, one consent dialog | `wtype` where KWin allows it, otherwise `ydotool`, or `xdotool` for Xwayland apps |
| sway, Hyprland, river, niri, COSMIC | Global shortcuts portal or your compositor's bindings | `wtype` |
| X11 (any window manager) | Built in | Built-in XTEST typing, or `xdotool` |

If typing fails, the text goes to the clipboard and a notification tells you to paste it. Audio comes from PipeWire, PulseAudio or ALSA. Fono runs on any glibc-based distribution from Ubuntu 22.04, Debian 12 and Fedora 36 on, on x86-64 and ARM64. See the [Wayland guide](https://github.com/bogdanr/fono/blob/main/docs/wayland.md) and [how typing works](https://github.com/bogdanr/fono/blob/main/docs/inject.md) for details.

## Speech recognition on your own computer

Fono ships whisper.cpp inside the binary. **Setup measures your machine and picks the largest Whisper model it can run comfortably**, based on more than 900 benchmark runs.

### The right model for your hardware

From Whisper Small (182 MB, many languages) up to Large v3 Turbo (834 MB), with 8-bit versions where they're as accurate and faster. [See the measurements](https://fono.page/calibration/).

### Your graphics card, if you have one

The GPU build uses Vulkan, which covers most NVIDIA, AMD and Intel graphics from recent years. The installer picks it for you.

### Cloud only if you choose it

Groq, OpenAI, Deepgram and others are one command away, for example `fono use stt groq`. With the default setup, audio never leaves your computer.

### Words as you speak

Live mode shows the text in the panel while you're still talking, then types the final version when you stop.

## It writes for the app you're in

Fono looks at which window has focus and adjusts how it writes. **In a terminal it expects shell commands; in a chat it writes sentences.** Password managers are never saved to history.

```
# You say: "git commit dash m fix audio capture on pipewire"
$ git commit -m "Fix audio capture on PipeWire"
```

## Get started

The install command downloads the right build, starts Fono and runs setup in the same terminal. Setup offers free cloud services or a fully local install.

```
$ curl -fsSL https://fono.page/install | sh
$ fono doctor # what Fono found on this machine
$ fono use local # everything on this computer
```

Prefer packages? Each release has `.deb`, `.pkg.tar.zst` and Slackware `.txz` files on the [releases page](https://github.com/bogdanr/fono/releases/latest). `fono update` keeps you current.

## Questions

### Does voice dictation work on Wayland?

Yes. Fono supports GNOME, KDE Plasma, sway, Hyprland, COSMIC and other Wayland compositors. It registers its hotkey through the global shortcuts portal where available and types with the method each compositor supports. On GNOME, which asks permission before an app may type, it puts the text on the clipboard for you to paste unless you turn typing on.

### Does it work offline?

Yes. Whisper runs on your computer, so dictation works without an internet connection once the model is downloaded.

### Which languages can I dictate in?

Whisper recognises dozens of languages. Tell Fono which ones you speak and it detects which one you're using, including accented speech.

### Do I need a graphics card?

No. On a recent laptop processor, Whisper Small runs faster than real time. A graphics card lets setup pick a larger, more accurate model.

### Is it free?

Yes. Fono is open source under GPL-3.0, with no account and no telemetry. Cloud providers bill you only if you choose to use one.

## More you can do with Fono

[An offline voice assistant: Ask out loud and hear the answer, with a language model on your computer.](https://fono.page/offline-voice-assistant/) [Talk with your coding agents: Claude Code, Codex, OpenCode and others speak to you and listen for your answer.](https://fono.page/voice-coding-agents/) [Fono compared: How Fono differs from other dictation and voice tools.](https://fono.page/compare/)

## Try it in a minute.

One command installs Fono. **If it's useful to you, a star on GitHub helps other people find it.**

curl -fsSL https://fono.page/install | sh

[Star on GitHub](https://github.com/bogdanr/fono)
