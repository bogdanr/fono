<div align="center">

<img src="assets/logo.svg" alt="fono" width="400">

### Talk to your computer.

Press a key and speak. Fono types what you say into any app, answers out loud,<br>
talks with your coding agents and gives your home a voice.<br>
Free, open source, and it runs on your own computer.

<a href="https://github.com/bogdanr/fono/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/bogdanr/fono/ci.yml?branch=main&amp;style=flat-square&amp;label=ci&amp;labelColor=16140f" alt="CI status"></a>
<a href="https://github.com/bogdanr/fono/releases/latest"><img src="https://img.shields.io/github/v/release/bogdanr/fono?style=flat-square&amp;label=release&amp;labelColor=16140f&amp;color=d9342f" alt="Latest release"></a>
<a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-555049?style=flat-square&amp;labelColor=16140f" alt="License: GPL-3.0-only"></a>

<a href="https://fono.page">Website</a> ·
<a href="docs/README.md">Docs</a> ·
<a href="docs/install.md">Install</a> ·
<a href="docs/quickstart.md">Quickstart</a> ·
<a href="docs/coding-agents.md">Coding agents</a> ·
<a href="docs/home-assistant.md">Home Assistant</a> ·
<a href="ROADMAP.md">Roadmap</a>

<a href="assets/fono.webp"><img src="assets/fono.webp" alt="Fono demo: press a key, speak, and the text appears in the focused window" width="720"></a>

</div>

Speech-to-text, a language model, natural voices, a wake word and voice ID, in one small program. No account, no services to run: install it, press a key, talk. Every part runs on your computer by default, and any part can use a cloud provider instead. If you're an engineer, think *SQLite for voice AI*.

## Install

```sh
curl -fsSL https://fono.page/install | sh
```

The script picks the right build for your machine, including the GPU build if you have a graphics card, starts Fono and runs setup in the same terminal. Setup measures your hardware and picks the Whisper model it can run comfortably. It works on Linux, macOS on Apple silicon, and Windows from Git Bash.

Already installed? `fono update` keeps you current. Packages and manual installs: [other ways to install](#other-ways-to-install).

## Two keys

Tap a key to start and again to stop, or hold it and let go when you're done.

| Key | |
|---|---|
| `F7` | **Dictate.** Your words are typed into the focused window: terminal, browser, editor, anything, on X11 and Wayland. If typing fails, they go to the clipboard. GNOME on Wayland asks permission before an app may type, so there Fono puts them on the clipboard for you to paste ([details](docs/inject.md)). |
| `F8` | **Ask.** Hear the answer, spoken sentence by sentence while the rest is still being written. |
| `Esc` | Cancel a recording, or stop a reply. |

```
F7   mic ▸ speech-to-text ▸ optional cleanup ▸ typed into the focused window (or clipboard)
F8   mic ▸ speech-to-text ▸ assistant        ▸ spoken reply, streamed sentence by sentence
```

Rather not press anything? Turn on the wake word. It's detected on your computer, and it's off until you enable it.

While you speak, a small panel shows what the microphone hears. Pick its style in the tray: bars, oscilloscope, FFT or heatmap.

<p align="center">
  <a href="assets/styles.webp"><img src="assets/styles.webp" alt="Four overlay styles: bars, oscilloscope, FFT, heatmap" width="720"></a>
</p>

## What it does

**Dictation that fits the app.** Optional cleanup removes filler words and fixes punctuation, and it adapts to where you're typing: shell syntax in terminals, identifier casing in code editors. A searchable history keeps what you said.

**An assistant that answers and acts.** The local assistant starts its answer in about ⅓ s on a laptop processor, 2–4× sooner than Ollama with the same model ([how](https://bogdan.nimblex.net/programming/2026/06/10/making-local-llm-fast.html)). It can look at your screen when you point at something, switch things through Home Assistant or any other MCP server, and keep a hands-free conversation going with Gemini Live. It also hands jobs to coding agents: say "turn the volume up to 100%" or "ask OpenCode why the tests fail" and hear the result. [Guide](docs/coding-agents.md#handing-work-to-an-agent)

**A voice for your coding agents.** Fono connects itself to Claude Code, Codex, OpenCode, Cursor, Gemini CLI, Goose, Forge and Crush over MCP. Agents tell you out loud when they're done or stuck, ask their questions by voice and hear your answer. You set how much each one talks from the tray, and they take turns, so two never talk at once. [Guide](docs/coding-agents.md)

**A voice for your home.** Install the Fono app in Home Assistant and it provides speech-to-text, voices, the wake word and a conversation agent that controls the devices you expose, all on your own hardware. [Guide](docs/home-assistant.md)

[![Add the Fono repository to your Home Assistant](https://my.home-assistant.io/badges/supervisor_add_addon_repository.svg)](https://my.home-assistant.io/redirect/supervisor_add_addon_repository/?repository_url=https%3A%2F%2Fgithub.com%2Fbogdanr%2Ffono-hassio)

**Speakers around the house.** Replies and agent speech can play on a Google Nest Hub, a Cast speaker group, a UPnP receiver or an ESPHome satellite, at a volume of their own. If the speaker is busy or off, Fono plays on your computer instead. [Guide](docs/network-speakers.md)

**It knows who's talking.** On-device voice ID tags each entry in your history with the person who said it. The voiceprint never leaves your computer. [Guide](docs/speakers.md)

## Why Fono

- **Light.** One native program and a 25 MB download (about 60 MB with GPU support through Vulkan), with no browser engine, Python or Node inside. On Linux it links four system libraries from glibc and libgcc. Your memory and processor stay free for your work, and the local language model is loaded once and shared by cleanup and the assistant.
- **Private by default.** With the default setup, audio and text never leave your computer. No telemetry, no account. [What leaves, when, and to whom](docs/privacy.md).
- **Any cloud you like, part by part.** Switch only speech-to-text, or only the voice, to any of a dozen providers with one command, using your own key.
- **Linux first.** Used every day on Linux, on GNOME, KDE Plasma, sway, Hyprland, COSMIC and X11. The macOS and Windows builds are newer.
- **Measured, not guessed.** Setup's choice of speech model rests on more than 900 benchmark runs on real machines. The [629 that use the current method](https://fono.page/calibration/) are published.
- **It serves your network.** One Fono can be the voice of Home Assistant over Wyoming, the model behind your editor, Open WebUI or LangChain through an OpenAI- and Ollama-compatible API, and the speech server for other Fono computers, which find it over mDNS.
- **Open source.** GPL-3.0, developed in the open.

## How it compares

|  | Fono | Wispr Flow | Superwhisper | OpenWhispr | Handy |
|---|:-:|:-:|:-:|:-:|:-:|
| Free and open source | ✓ | – | – | ✓ | ✓ |
| Works offline | ✓ | – | ✓ | ✓ | ✓ |
| Linux, macOS and Windows | ✓ | Partly | Partly | ✓ | Partly |
| Spoken answers | ✓ | – | – | Partly | – |
| Voice for coding agents | ✓ | – | Partly | – | – |
| Home Assistant voice | ✓ | – | – | – | – |
| Download size | **25 MB** | 318 MB | 44 MB | 464 MB | 33 MB |

<sub>Partly means with limits. Sizes are Linux downloads; Wispr Flow has no Linux version, so its macOS download is shown. Fono on macOS needs Apple silicon. Checked December 2026 against each project's own site. The <a href="https://fono.page/compare/">full comparison</a> adds Talon, more features and a source for every cell.</sub>

## Providers

Local by default, and each part can switch to a cloud provider on its own. Models and config keys for every provider: [docs/providers.md](docs/providers.md).

| Part | On your computer | Cloud |
|------|------------------|-------|
| Speech-to-text | Whisper (bundled) | Groq · OpenAI · Gemini · Deepgram · Cartesia · Speechmatics · ElevenLabs · OpenRouter |
| Cleanup | llama.cpp (bundled)\* · Ollama | Cerebras · Groq · OpenAI · Anthropic · Gemini · OpenRouter |
| Assistant | llama.cpp (bundled)\* · Ollama | OpenAI · Groq · Anthropic · Cerebras · Gemini · OpenRouter |
| Live conversation | — | Gemini Live, hands-free back-and-forth |
| Text-to-speech | Supertonic (31 languages, default) · Kokoro (English) · Piper (38 languages) | OpenAI · Groq · Gemini · OpenRouter · Cartesia · Deepgram · ElevenLabs · Fish Audio |

<sub>\* Cleanup and the assistant share one llama.cpp instance, so the local model is loaded once, not twice.</sub>

Switching is one command, or one save on the settings page. Fono picks up the change without a restart:

```sh
fono use cloud groq           # one key covers speech-to-text, cleanup, assistant and voice
fono use stt deepgram         # change a single part
fono use tts cartesia
fono use local                # back to fully local

fono keys add GROQ_API_KEY    # keys live in ~/.config/fono/secrets.toml
fono keys check               # test every stored key
```

## Run it as a server

Fono doesn't need a desktop. `sudo fono install --server` sets up a hardened systemd service on a headless machine, and that machine becomes the voice of your house:

- Home Assistant finds it over mDNS as a Wyoming speech-to-text, text-to-speech and wake word provider.
- Editors, Open WebUI, `llm` and LangChain use its OpenAI- and Ollama-compatible API on port 11434.
- Other Fono computers on your network send their dictation through it.

Audio stays on your network. A Docker image runs the same server for Home Assistant Container and Core installs; see [docs/home-assistant.md](docs/home-assistant.md).

## Settings in your browser

Pick **Settings…** in the tray and every option opens as a searchable page in your browser. There you can also pick the microphone and see whether Fono hears you. Changes apply when you save, with no restart. The page is served by Fono itself, only to your own computer, and API keys are write-only: the page can set them but never read them back. [Try the demo](https://fono.page/setup-demo/).

## Other ways to install

- **Distro packages.** `.deb`, `.pkg.tar.zst` and `.txz` files are built by CI and attached to each [release](https://github.com/bogdanr/fono/releases/latest). They aren't tested regularly; please open an issue if one misbehaves.
- **macOS (Apple silicon, experimental).** Each release has a Metal-accelerated `fono-vX.Y.Z-aarch64-apple-darwin` binary. Download it, `chmod +x` it and run `fono install`, which sets up start at login and walks you through the one-time permission grants. It has been tested on a headless remote Mac but not yet on a physical display, so a report from a real Mac, good or bad, helps. Details in [docs/build-macos.md](docs/build-macos.md).
- **Windows (experimental).** Each release has a `fono-vX.Y.Z-x86_64.exe`. Download it and open it: Fono copies itself into your user folder, adds itself to the Start menu and to Settings > Apps, and starts at sign-in, with no administrator prompt and no Visual C++ Redistributable needed. It uses your GPU when a driver is present and the processor otherwise. It's an early port, built and tested remotely rather than used daily, so expect rough edges and please report what you find. Details in [docs/build-windows.md](docs/build-windows.md).

## Documentation

- [Documentation index](docs/README.md): the full map
- [Install](docs/install.md): the one-liner, manual install, server mode, updating
- [Quickstart](docs/quickstart.md): your first dictation and the commands you'll reach for next
- [Configuration](docs/configuration.md): every key in `config.toml`
- [Providers](docs/providers.md): speech-to-text, cleanup, assistant and text-to-speech providers
- [Coding agents](docs/coding-agents.md): voice tools for Claude Code, Codex, OpenCode, Cursor and others, and handing them work
- [Home Assistant](docs/home-assistant.md): the Home Assistant app, or the Docker image as a Wyoming server
- [Network speakers](docs/network-speakers.md): speak through a Nest Hub, Cast speaker, UPnP device or ESPHome satellite
- [Voice ID](docs/speakers.md): on-device speaker recognition
- [Privacy](docs/privacy.md): exactly what leaves your computer, and when
- [Live dictation](docs/interactive.md): words on screen while you speak
- [Troubleshooting](docs/troubleshooting.md): recipes by symptom, and `fono doctor`

## Status

Linux first, and used daily by the maintainer. The macOS and Windows builds are experimental (see [above](#other-ways-to-install)). There are rough edges; issues and patches are welcome. The [roadmap](ROADMAP.md) shows what's next.

## Contributing

Pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) for the workflow; commits need a DCO sign-off.

## License

GPL-3.0-only. See [LICENSE](LICENSE).
