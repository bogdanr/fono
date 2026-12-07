# Fono documentation

Everything about installing, using, hosting, and hacking on Fono lives here.
Pick the section that matches what you're trying to do.

## Get started

- [Install Fono](install.md) — the one-liner, manual install, server mode,
  macOS and Windows, updating, uninstalling.
- [Do your first dictation](quickstart.md) — first dictation, first assistant
  turn, and the follow-up commands you'll reach for next.

## Use it

- [Change any setting](configuration.md) — every section of `config.toml`,
  the settings page in the browser, hotkey rebinding, secrets, XDG paths.
- [Pick your STT, polish, and TTS providers](providers.md) — the full provider
  matrices, the on-device voices, per-provider quirks, wake-word models, and
  first-run setup.
- [Lock dictation to your own voice](speakers.md) — on-device speaker
  verification: enrolling, calibration, what each voice may do, the
  `fono speaker` commands.
- [Speak through a network speaker](network-speakers.md) — play Fono's
  voice on a Google Nest Hub, Cast speaker or speaker group, UPnP (DLNA)
  device or ESPHome voice satellite elsewhere in the house, and listen for
  answers through the satellite.
- [Watch words appear while you speak](interactive.md) — live streaming
  dictation and how the overlay paints during it.
- [Fix where text lands](inject.md) — text-injection backends, the clipboard
  fallback, per-compositor notes.
- [Sort out Wayland quirks](wayland.md) — overlay backends, hotkey registration
  (portal vs gsettings), per-compositor caveats.
- [Diagnose a problem](troubleshooting.md) — symptom-first recipes, plus
  `fono doctor` for a full diagnostic report.
- [See what stays local and what leaves the machine](privacy.md) — data flows
  and where files live on disk.
- [Report a vulnerability](../SECURITY.md) — disclosure process.

## Work with coding agents

- [Talk to your coding agents by voice, and hand them work](coding-agents.md) —
  Fono connects its voice tools to Claude Code, Codex, OpenCode, Cursor,
  Gemini CLI, Goose, Forge and Crush by itself; the tray sets how much each
  agent talks. The assistant can also hand a job to OpenCode, Goose, Gemini
  CLI, Claude Code or Codex over ACP (`fono agent on|off|list|test`) and tell
  you the result.

## Serve your network

- [Connect Home Assistant](home-assistant.md) — install the Fono app from the
  Home Assistant app store (recommended), or run the Docker image, for
  speech-to-text, text-to-speech, the wake word and a conversation agent that
  controls your home.
- [Run a headless voice server](install.md#server-mode-wyoming-stt-tts-and-wake-word-host) —
  server mode from the install guide.
- [Serve your assistant as a local LLM API](configuration.md#serve-local-inference-over-http-openai--ollama-api)
  — an OpenAI- and Ollama-compatible HTTP endpoint for editors, Open WebUI, and
  Home Assistant.
- [Change settings in your browser](configuration.md#settings-in-the-browser) —
  the local web settings page, started with `fono config web`.

## Build on it

- [Understand how Fono is put together](architecture.md) — workspace crate map,
  runtime model, the dictation FSM.
- [Keep the binary small](binary-size.md) — the size budget and how it's
  enforced.
- [Build on macOS](build-macos.md) and [build on Windows](build-windows.md) —
  platform-specific build notes.
- [Read why key choices were made](decisions/) — Architecture Decision Records
  (language, default models, FSM design, overlay style, and more).
- [Browse the implementation plans](plans/) — phased plans driving the roadmap.
- [Check performance baselines](bench/) — benchmark reports and sweep results.

Contributor notes: [get oriented for agent sessions](../AGENTS.md),
[read the contribution rules](../CONTRIBUTING.md) (DCO sign-off, formatting,
clippy), [see what's planned and shipped](../ROADMAP.md),
[follow the release checklist](dev/release-checklist.md),
[QA an update](dev/update-qa.md), and
[read the running session log](status.md).
