<!-- https://fono.page/offline-voice-assistant/ -->

> A private, open-source voice assistant that runs on your computer: Whisper speech-to-text, a llama.cpp model and local voices. No account, no telemetry.

# A voice assistant that runs on your computer.

Press `F8` and ask. Fono turns your speech into text with Whisper, answers with a language model running in llama.cpp, and speaks the reply with a local voice. **With the default setup, nothing leaves your computer.**

curl -fsSL https://fono.page/install | sh

[Source on GitHub](https://github.com/bogdanr/fono)

- Whisper, llama.cpp and voices built in
- Works offline once set up
- No telemetry, no account
- GPL-3.0

## How it works

1. **Ask out loud** — Hold `F8` while you talk, or tap it to start and again to stop. With the wake word turned on, say the phrase instead of pressing a key.
2. **A local model answers** — Whisper writes down what you said. Gemma 4 E2B, running in llama.cpp inside Fono, writes the answer. Follow-ups within 5 minutes continue the same conversation.
3. **The reply is spoken as it's written** — Fono speaks the answer sentence by sentence, so you hear it before the model has finished. Press `Esc` to stop it.

## What runs on your computer

Every part ships inside Fono, one download of under 25 MB (about 60 MB with GPU support), and downloads its model during setup or when you turn it on. **Speech-to-text, the language model and the voice can each use a cloud provider instead**, one at a time or all together.

| Part | What runs |
|---|---|
| Speech-to-text | **Whisper**, through whisper.cpp. Setup picks the largest model your machine runs comfortably, from Small (182 MB) to Large v3 Turbo (834 MB). |
| Language model | **Gemma 4 E2B** in llama.cpp, about 3.2 GB, Apache-2.0. Cleanup and the assistant share one loaded copy. Smaller Qwen3.5 models and larger ones you choose also work. |
| Voice | **Supertonic**, 31 languages in 10 voices. Kokoro (English) and Piper (38 languages) are built in too. |
| Wake word | An **openWakeWord**-style detector. Off until you turn it on. Idle audio is analysed on your computer. |
| Who's speaking | **ReDimNet2**. Off until you enrol a voice. The voiceprint never leaves your computer and is never attached to a cloud request. |

Fono's own “Hey Fono” wake word model is not published yet. Until it is, Fono uses a community openWakeWord phrase, “Hey Jarvis” by default, which is licensed for non-commercial use; Fono shows that licence when it downloads one.

## Fast on a laptop processor

On a laptop processor with no graphics card, the built-in model starts its answer in about a third of a second. **Fono keeps the work it has already done on a conversation, so each turn reads only what you just said.**

### Measured, with the commands to repeat it

On an 8-thread laptop CPU, the first word of each reply came after 341 to 641 ms, across a six-turn conversation. Ollama, running the same model file, took 2 to 4 times as long once warm. [Read how it's done](https://bogdan.nimblex.net/programming/2026/06/10/making-local-llm-fast.html).

### Your graphics card, when the model fits

The GPU build uses Vulkan, which covers most NVIDIA, AMD and Intel graphics, and Macs use Metal. Fono puts the whole model on the GPU when it fits in free graphics memory, and on the processor when it doesn't.

### Setup sizes speech-to-text to your machine

It estimates speed from your graphics chip, your processor's instructions and its core count, then picks the largest Whisper model that transcribes 10 seconds of speech in 5 seconds or less, within 1 GiB of memory. [See the measurements](https://fono.page/calibration/).

### Slower and older machines

Setup recommends local cleanup when you have a usable graphics card or a fast processor, and a cloud model otherwise. On a processor without AVX2, local speech-to-text and the local model switch off and say so; the voices and the wake word still work.

Conversations are saved to disk, so coming back to an older one takes about a second instead of reading it all again. A model bigger than your free memory can also run, streamed from disk, with slower replies. `fono doctor` shows what Fono chose and why.

## What goes online, and when

Every part defaults to a local backend that sends nothing. **Fono makes no analytics calls and has no telemetry.**

| When | What is sent, and where |
|---|---|
| Model download | A plain download with no account and no identifiers, from Hugging Face or Fono's model mirror on GitHub. |
| Update check | One request to GitHub for the latest release, carrying only Fono's version. Turn it off with `auto_check = false` under `[update]`. |
| Cloud provider | Only for a part you switched to a provider: the audio or text that part needs, sent to that provider. |

Your dictation history and your conversations are two SQLite files that only your user account can read, and entries older than 90 days are dropped. You can browse and delete them on the settings page. The [privacy doc](https://github.com/bogdanr/fono/blob/main/docs/privacy.md) lists every case.

## It can do things, not only answer

The assistant can use tools. **Connect Home Assistant or any other MCP server and it switches things by voice; ask for work that needs files or programs and it hands the job to a coding agent.**

### Tools from MCP servers

Add a server under Tools & actions in the settings page. Fono asks it what it can do and offers those tools to the assistant; you untick the ones you never want used. A phrase that has worked twice runs directly, in milliseconds. Off until you add a server.

### Jobs for coding agents

“Ask OpenCode why the build fails.” The assistant hands the job to OpenCode, Goose, Gemini CLI, Claude Code or Codex over ACP, the agent works in the background, and Fono speaks its report. [How hand-off works](https://fono.page/voice-coding-agents/#handoff).

## Other apps can use it

Fono can serve its assistant model, speech-to-text and voices over the OpenAI and Ollama APIs. **Editors, Open WebUI, llm, LangChain and Home Assistant can then use the models Fono already runs.**

```
# ~/.config/fono/config.toml
[server.llm]
enabled = true # off by default
bind = "127.0.0.1" # this computer only; "0.0.0.0" serves your network
port = 11434 # Ollama's port, so existing clients connect unchanged
```

The same switch is in the tray under Servers. Callers from other machines need an API key, which `fono server keys create` prints once. It works the other way round too: Fono can use an Ollama server, or any server with an OpenAI-compatible chat API, for cleanup and the assistant.

## Questions

### Can I run a voice assistant completely offline on Linux?

Yes. With the default setup, speech-to-text, the language model and the voice all run on your computer, so the assistant works without an internet connection once its models are downloaded.

### Which local language model does it use?

Gemma 4 E2B, 4-bit, about 3.2 GB, under Apache-2.0, running in llama.cpp inside Fono. You can install smaller Qwen3.5 models, pick a larger model, or point Fono at an Ollama server instead.

### Do I need a GPU for a local LLM voice assistant?

No. On a laptop processor without a graphics card, the built-in model starts answering in about a third of a second. If you have a graphics card and the model fits in its free memory, Fono runs the model there.

### Does it work with Ollama?

Both ways. Fono can use an Ollama server for cleanup and the assistant, and it can serve its own model over an Ollama- and OpenAI-compatible API on port 11434 for other apps.

### Which languages can it understand and speak?

Whisper recognises dozens of languages. The default voice, Supertonic, speaks 31, and Piper adds voices for 38. The wake word phrases are English.

### Does Fono collect telemetry?

No. Fono makes no analytics calls. It goes online to download models, to check for updates, which you can turn off, and to reach a cloud provider only if you choose one.

### Can it tell who is speaking?

Yes, if you turn it on. Enrol a voice once and Fono tags each dictation and question with the person it recognises. The voiceprint stays on your computer. It is identification, not a password: a recording of your voice can pass it.

## More you can do with Fono

[Voice dictation for Linux: Press a key, speak, and Fono types into any app, on X11 and Wayland.](https://fono.page/linux-voice-dictation/) [Home Assistant voice: Local speech-to-text, voices, a wake word and an agent that controls your home.](https://fono.page/home-assistant/) [Fono compared: How Fono differs from other dictation and voice tools.](https://fono.page/compare/)

## Try it in a minute.

One command installs Fono and walks you through setup, including a fully local install. **If it's useful to you, a star on GitHub helps other people find it.**

curl -fsSL https://fono.page/install | sh

[Star on GitHub](https://github.com/bogdanr/fono)
