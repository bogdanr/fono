<!-- https://fono.page/ -->

> Press a key and speak: Fono types into any app, answers out loud, talks with coding agents and powers Home Assistant voice. Free, open source, works offline.

# Talk to your computer.

Press a key and speak. Fono **types what you say into any app**, or **answers out loud**. It also works with your coding agents and your home, and it runs on your own computer.

curl -fsSL https://fono.page/install | sh

[Star on GitHub](https://github.com/bogdanr/fono)

Free and open source · Linux, macOS and Windows · No account

Press F7 and talk. Fono cleans up what you said and types it where your cursor is.

- **Knows who's talking** — Enrol a voice once and Fono tags who said what. The voiceprint stays on your computer.
- **Answers on any speaker** — Replies can play on a Nest Hub, a Cast speaker group, an AV receiver or an ESPHome satellite.
- **Your languages** — Dictate and ask in the languages you speak. Answers come back in the language you used.
- **On your computer** — Speech, the language model and the voices run locally. Cloud providers are optional, part by part.

## Dictate into any app.

Press `F7` and talk. Your words appear at the cursor of whatever you're using: a browser, an editor, a terminal, a chat. **Filler words, stutters and missing punctuation are fixed on the way in.**

Terminal

“git commit dash m fix audio capture on pipewire”

$ git commit -m "Fix audio capture on PipeWire"

Chat

“um hey are you uh free on friday around seven”

Hey, are you free on Friday around 7?

The same key in two apps. Fono reads which window has focus and adjusts how it writes.

- **Tap or hold** — Tap `F7` to start and again to stop, or hold it and let go when you're done.
- **See it as you speak** — Live mode shows the words while you're still talking.
- **Your languages** — Tell Fono which languages you speak. It works out which one you're using, accents included.
- **Nothing lost** — If typing fails, your words go to the clipboard. Password managers are never saved to history.

[Voice dictation on Linux, in detail](https://fono.page/linux-voice-dictation/)

## Ask, and hear the answer.

Press `F8` and ask. The reply is spoken sentence by sentence, so it starts talking before it has finished thinking, and **follow-up questions keep the context**.

- **No hands** — Say “Hey Fono” instead of pressing a key. The wake word is detected on your computer and is off until you turn it on.
- **A real conversation** — Conversation mode, on Gemini Live, keeps listening between turns, so you just keep talking.
- **It can see what you mean** — With a model that reads images, ask about something on screen and it looks at the window, or at the area you select.
- **It knows who's talking** — Enrol your voice once and every entry in your history shows who said it. Your voiceprint stays on your computer.

[The assistant on your own computer](https://fono.page/offline-voice-assistant/)

*Fono's history page with a conversation between Alex and the assistant*

Every question, answer and dictation is saved on your computer, with the speaker it recognised.

*Fono's tray menu with a voice setting per coding agent*

## Talk with your coding agents.

Your agent tells you out loud when it's done or stuck, and asks its questions by voice. **You answer without going back to the keyboard.**

- **Connects itself** — Fono adds its voice tools to Claude Code, Codex, OpenCode, Cursor, Gemini CLI, Goose, Forge and Crush when it starts. Nothing to paste into each project.
- **You set how much they talk** — Per agent, from the tray: Conversation, Speak only, or Muted. A change reaches running sessions on their next turn.
- **One at a time** — Agents take turns, so two of them never talk over each other or over your answer.
- **Give them jobs by voice** — Press `F8` and say “Ask OpenCode why the build fails.” The agent works in the background, and Fono tells you what it found.

[Voice for coding agents, in detail](https://fono.page/voice-coding-agents/)

## A voice for your whole home.

Install Fono as a Home Assistant app and it becomes your speech-to-text, your voices, your wake word and **an assistant that controls the devices you choose**. Everything stays on your network.

[Add to Home Assistant](https://my.home-assistant.io/redirect/supervisor_add_addon_repository/?repository_url=https%3A%2F%2Fgithub.com%2Fbogdanr%2Ffono-hassio) [How it works with Home Assistant](https://fono.page/home-assistant/)

### It does what you ask.

Fono uses the tools Home Assistant offers for the devices you expose. Commands you repeat get faster: once the same words have worked twice, they run immediately.

### Hear it in any room.

Replies and agent updates can play on a Nest Hub, a Cast speaker group, an AV receiver or an ESPHome voice satellite, at a volume of their own.

### One box serves the house.

Run Fono on your fastest machine and everything on the network can use it. Devices find it on their own.

## See what it hears.

While you talk, a small panel shows what the microphone picks up, so you always know Fono is listening. **Pick the look you like.**

## On your computer by default. Cloud if you want it.

Speech recognition, a language model and natural voices all ship inside Fono. **Any part can use a cloud provider instead**, independently, and switching takes one command.

<25 MBOne native program with no browser engine, Python or Node inside, so your memory and processor stay free for your work. About 60 MB with GPU support.

⅓ sUntil the built-in assistant starts its answer, on a laptop processor. [How it's done](https://bogdan.nimblex.net/programming/2026/06/10/making-local-llm-fast.html)

900+Benchmark runs behind the speech model setup picks for your hardware. [See the 629 with the current method](https://fono.page/calibration/)

NoneTelemetry, accounts or sign-ups. Audio leaves your computer only for a provider you chose.

| Part | Built in | Cloud providers |
|---|---|---|
| Speech-to-text | **Whisper** | Groq, OpenAI, Gemini, Deepgram, ElevenLabs, Cartesia, AssemblyAI, Speechmatics |
| Cleanup and assistant | **llama.cpp** with Gemma 4 E2B, or Ollama | OpenAI, Anthropic, Gemini, Groq, Cerebras, OpenRouter |
| Voices | **Supertonic**, Kokoro, Piper | Gemini, OpenAI, ElevenLabs, Cartesia, Deepgram, Groq, OpenRouter |
| Conversation mode | — | Gemini Live |
| Wake word, speaker recognition | **Built in** | — |

```
$ fono use cloud groq # one key for speech, cleanup, assistant and voice
$ fono use stt deepgram # or change one part
$ fono use local # everything back on this computer
```

## Every setting on one page.

Settings open in your browser, served by Fono itself. Search for what you need, change it, save. **No restart, no config file to learn.**

This is the real page with sample data. [Open it full size](https://fono.page/setup-demo/)

## How Fono compares.

Next to the dictation apps people use most, **Fono is the only one that is free, works offline, answers out loud and gives your coding agents and your home a voice.** It is also the smallest download on Linux.

| Feature | Fono | Wispr Flow | Superwhisper | OpenWhispr | Handy |
|---|---|---|---|---|---|
| Free and open source | Yes | No | No | Yes | Yes |
| Works offline | Yes | No | Yes | Yes | Yes |
| Linux, macOS and Windows | Yes | Partly | Partly | Yes | Partly |
| Spoken answers | Yes | No | No | Partly | No |
| Voice for coding agents | Yes | No | Partly | No | No |
| Home Assistant voice | Yes | No | No | No | No |
| Download size | 24 MB | 318 MB | 44 MB | 464 MB | 33 MB |

Partly means with limits, explained in the full comparison. Fono on macOS needs Apple silicon. Download sizes are for Linux; Wispr Flow has no Linux version, so its macOS download is shown. Checked December 2026 against each project's own site.

[See the full comparison](https://fono.page/compare/)

## Fono speaks through your network speakers.

- Nest Hubs, Cast speaker groups, UPnP receivers and ESPHome satellites, with a volume of their own.
- If a speaker is busy or off, the speech plays on your computer instead.
- On a supported ESPHome satellite, Fono also listens for your answer there.

[Release notes](https://github.com/bogdanr/fono/releases/latest)[What's next](https://github.com/bogdanr/fono/blob/main/ROADMAP.md)

## Install Fono.

One command. It picks the right build for your machine, including GPU support if you have a graphics card, and **walks you through setup in the same terminal**.

curl -fsSL https://fono.page/install | sh

Linux, macOS on Apple silicon, and Windows from Git Bash. [Read the script](https://fono.page/install) before you run it.

Home Assistant

Add the app from [the Fono repository](https://my.home-assistant.io/redirect/supervisor_add_addon_repository/?repository_url=https%3A%2F%2Fgithub.com%2Fbogdanr%2Ffono-hassio), or run the container below and add it with the Wyoming integration.

Docker

`docker run -d -p 10300:10300 -v fono-data:/data ghcr.io/bogdanr/fono`

Packages

`.deb`, `.pkg.tar.zst` and Slackware `.txz` on the [releases page](https://github.com/bogdanr/fono/releases/latest).

macOS and Windows

Newer than Linux, so expect rough edges. [Reports](https://github.com/bogdanr/fono/issues) help a lot.

Updating

`fono update` keeps you on the latest release and switches to the GPU build when your machine can use it.

## Questions

### Does it work without an internet connection?

Yes. With the default setup, speech recognition, the assistant and the voice all run on your computer. Fono goes online to download models, to check for updates, and to reach a cloud provider if you choose one.

### Is my voice sent anywhere?

Not with the default setup: audio, text and your voiceprint stay on your computer, and history is stored there too. If you choose a cloud provider for a part, only that part's audio or text goes to that provider. There is no telemetry.

### What does it cost?

Fono is free. If you choose a cloud provider, that provider may bill you; Groq and Gemini both have free tiers, and the first-start screen can connect either from one key.

### Which desktops does it work on?

Linux on X11 and Wayland, including GNOME, KDE Plasma, sway and Hyprland. macOS on Apple silicon and Windows are supported too; they are newer and less tested than Linux.

### Is there an open-source alternative to Wispr Flow or Superwhisper?

Fono is one. It is open source (GPL-3.0), dictates into any app on Linux, macOS and Windows, cleans up the text, and can run fully offline. [See how Fono compares](https://fono.page/compare/).

### Can I use it with Home Assistant?

Yes. Install the Fono app in Home Assistant and it provides speech-to-text, voices, a wake word and a conversation agent that controls the devices you expose. [How it works](https://fono.page/home-assistant/).

### Can I talk to Claude Code or other coding agents by voice?

Yes. Fono adds voice tools to Claude Code, Codex, OpenCode, Cursor, Gemini CLI, Goose, Forge and Crush over MCP. The agent speaks when it's done or needs you, and you answer by voice. It works the other way too: say “Ask OpenCode why the build fails”, and Fono hands the job to the agent over ACP and tells you what it found. [How it works](https://fono.page/voice-coding-agents/).

### Which languages does it understand?

Whisper recognises dozens of languages, and Fono detects which of your languages you're speaking. The built-in voice speaks many languages, and cloud voices such as Gemini cover more than 130.

### Does it use my graphics card?

Yes, if you have one. The GPU build uses Vulkan, which covers most NVIDIA, AMD and Intel graphics from the last several years, and Metal on Macs. The installer picks it for you.

### Can other devices use it?

Yes. Fono speaks the Wyoming protocol, so Home Assistant can use it for speech-to-text, voices and the wake word, and it offers an OpenAI- and Ollama-compatible API for editors and tools like Open WebUI. Access from other machines is protected by keys you create.

### Where does the name come from?

From the Greek root *φων-*, for voice or sound, as in phonetics and telephone. The φ is in the logo.

## Made in the open.

The code, the roadmap and the reasons behind each decision are all on GitHub. **If Fono is useful to you, a star helps other people find it.**

[Star on GitHub](https://github.com/bogdanr/fono) Install
