<!-- https://fono.page/compare/ -->

> Fono: dictation, spoken answers, AI agents and Home Assistant in one free, open-source app under 25 MB that runs offline on Linux, macOS and Windows.

# Fono vs Wispr Flow, Superwhisper and Talon

Most voice tools do one job: they type what you say, or they answer questions, or they give a smart home its voice. Many need a subscription or send your voice to their cloud. **Fono does all three, and works with your AI agents, in one free, open-source app that runs on your own computer, on Linux, macOS and Windows.**

curl -fsSL https://fono.page/install | sh

[Star on GitHub](https://github.com/bogdanr/fono)

- Free and open source (GPL-3.0)
- Works offline
- No account, no telemetry
- One download under 25 MB

## Where Fono wins

### Every voice job in one app

Dictation into any app, spoken answers, a wake word, voice ID, coding agents that talk back, Home Assistant, the speakers in your home, and a speech server for your network. The other tools here each cover part of that list. None of them serves Home Assistant or speaks through network speakers.

### Works with AI agents, both ways

Claude Code, Codex, OpenCode, Cursor, Gemini CLI and others tell you out loud when they're done and hear your spoken answer, over MCP. Say “ask OpenCode why the build fails” and Fono hands the job over through ACP, then tells you what the agent found. The assistant also uses the tools of any MCP server, such as Home Assistant.

### Speaks through the speakers in your home

Replies and agent speech can play on a Google Nest Hub or speaker, a Chromecast, a Google Home speaker group, a UPnP receiver or an ESPHome satellite. Fono sets its own volume and gives the speaker its volume back, and if the speaker is busy or off, it speaks on the computer instead.

### A voice server for your home and network

Home Assistant gets local speech-to-text, voices, a wake word and a conversation agent from one app, over Wyoming. Other programs use the same models through an OpenAI- and Ollama-compatible API, and other Fono computers find it on the network by themselves.

### Private by default

Out of the box, speech recognition, the language model and the voices run on your computer, and Fono sends no telemetry. Voice ID runs there too, and your voiceprint never leaves the computer. Wispr Flow transcribes every dictation in its cloud, and Windows voice typing uses Microsoft's online speech service.

### Free, open source, no account

Fono is GPL-3.0, with no account, no subscription and no word limit. Wispr Flow needs an account and caps its free plan at 2,000 words a week, Superwhisper Pro is a subscription or a lifetime licence, and Talon's ongoing Linux support is part of Talon+ on Patreon.

### Linux first, on X11 and Wayland

Fono types into any app on GNOME, KDE Plasma, sway, Hyprland, COSMIC and X11. Wispr Flow has no Linux version, Talon runs on X11 only and plans 1.0 as its last public Linux release, and Superwhisper on Linux needs Wayland on Hyprland, KDE Plasma or GNOME, with systemd.

### Light on your computer

Fono is one native program with no browser engine, Python or Node inside, and at 24 MB it is the smallest Linux download in the table below. With cloud speech on a Linux desktop it used about 60 MB of memory after two hours. Local models take their own memory while loaded, and cleanup and the assistant share one copy of the language model. With the wake word off, no microphone stream is open while Fono waits.

### Any cloud you like, part by part

When you want the cloud, pick any of a dozen providers for speech-to-text, cleanup, the assistant or the voice, each with your own key. Wispr Flow transcribes only in its own cloud, and Superwhisper takes your own keys on Pro.

## Feature by feature

Six voice tools, side by side. **Fono has every feature listed, and the smallest Linux download.**

| Feature | Fono | Wispr Flow | Superwhisper | Talon | OpenWhispr | Handy |
|---|---|---|---|---|---|---|
| Dictation | | | | | | |
| Dictation into any app | Yes | Yes | Yes | Yes | Yes | Yes |
| Live words while you speak | Yes | Partly, note 1 | Partly, note 2 | Yes | Yes | No |
| Adapts to the app | Yes | Yes | Yes | Partly, note 3 | Partly, note 4 | Partly, note 5 |
| Assistant | | | | | | |
| Spoken answers | Yes | No | No | No | Partly, note 6 | No |
| Hands-free start | Yes | No | No | Yes | No | No |
| Voice ID | Yes | Partly, note 7 | Partly, note 8 | Yes, note 9 | Yes, note 10 | No |
| Agents and integrations | | | | | | |
| Agents talk to you (MCP) | Yes | No | Partly, note 11 | No | No | No |
| Hands jobs to agents (ACP) | Yes | No | Partly, note 12 | No | No | No |
| Uses MCP server tools | Yes | No, note 13 | No, note 14 | No | No, note 15 | No |
| Home and network | | | | | | |
| Home Assistant voice | Yes | No | No | No | No | No |
| Cast and UPnP speakers | Yes, note 16 | No | No | No | No | No |
| Serves your network | Yes, note 17 | No | No | No | No, note 18 | No |
| Privacy and cost | | | | | | |
| Works offline | Yes | No | Yes | Yes | Yes | Yes |
| Open source | Yes | No | No | No | Yes | Yes |
| Free, no subscription | Yes | Partly, note 19 | Partly, note 20 | Partly, note 21 | Yes | Yes |
| Your own cloud keys | Yes | No | Partly, note 22 | No | Yes | Partly, note 23 |
| Platforms and size | | | | | | |
| Linux, X11 and Wayland | Yes | No | Partly, note 24 | Partly, note 25 | Yes | Partly, note 26 |
| macOS and Windows | Yes, note 27 | Yes | Yes | Yes | Yes | Yes |
| No browser engine inside | Yes | Not stated | Partly, note 28 | No, note 29 | No, note 30 | No, note 31 |
| Download size, note 32 | 24 MB, note 33 | 318 MB, note 34 | 44 MB, note 35 | 43 MB, note 36 | 464 MB, note 37 | 33 MB, note 38 |

1. Wispr Flow: a live transcript in Notetaker meetings.
2. Superwhisper: Realtime on Pro, with streaming voice models.
3. Talon: per-app commands and formatting, written in its .talon scripts.
4. OpenWhispr: assistant answers keep Markdown only in apps that use it.
5. Handy: through a transcription hook script you write yourself.
6. OpenWhispr: a Read aloud button on assistant replies, using the computer's own voices.
7. Wispr Flow: names meeting speakers from the meeting app and the calendar.
8. Superwhisper: on Pro, tells meeting speakers apart and suggests names from the call.
9. Talon: the Tone speaker-verification model in Talon 1.0.
10. OpenWhispr: voice fingerprints that recognise speakers across meetings.
11. Superwhisper: plugins for Claude Code, Codex, OpenCode and other agents, on macOS only. The agent's reply is shown on screen and you answer by voice.
12. Superwhisper: on macOS, you dictate into an agent from a floating window and it pops up when the agent finishes; not over ACP.
13. Wispr Flow runs its own MCP server, so other apps can read your meetings; it doesn't use other servers' tools.
14. Superwhisper's command-line tool is an MCP server for other apps to read your history; it doesn't use other servers' tools.
15. OpenWhispr's assistant has built-in connectors such as Gmail and Slack on paid plans, but doesn't use other MCP servers.
16. Fono: Google Nest and Home speakers, Chromecast and Cast speaker groups, UPnP (DLNA) receivers and ESPHome satellites.
17. Fono: other apps and devices use its speech-to-text, voices and models through an OpenAI- and Ollama-compatible API and Wyoming, and find it over mDNS.
18. OpenWhispr: its local bridge for its own command-line tool listens on this computer only.
19. Wispr Flow: free up to 2,000 words a week; unlimited use is the Pro subscription.
20. Superwhisper: free tier; Pro is a subscription or a lifetime licence.
21. Talon: free download; Talon+ for Patreon supporters adds features, including ongoing Linux support.
22. Superwhisper: your own API keys are a Pro feature.
23. Handy: for text cleanup only; speech recognition runs on your computer.
24. Superwhisper: Wayland only, on Hyprland, KDE Plasma or GNOME, with systemd.
25. Talon: X11 only. Its changelog says Talon 1.0 is planned to be the last public Linux release.
26. Handy: its README calls Wayland support limited; you set the shortcut in your desktop's settings.
27. Fono: macOS on Apple silicon. The macOS and Windows builds are newer and less tested than Linux.
28. Superwhisper: its Linux release is native programs, with desktop helper scripts in Python that run on the system's Python.
29. Talon: no browser engine, but it embeds Python (CPython) for its scripts.
30. OpenWhispr: built on Electron, which ships Chromium and Node.
31. Handy: a Tauri app; on Linux it uses WebKitGTK.
32. Measured on 7 December 2026 from each project's own download. 1 MB = 1,048,576 bytes. Speech models download separately for every tool that runs them on your computer, Fono included.
33. Fono: the Linux x86-64 program from v0.22.0, the file the install command downloads. The GPU (Vulkan) build is 59 MB.
34. Wispr Flow: the macOS Apple silicon .dmg, v1.6.1710. There is no Linux version.
35. Superwhisper: the Linux x86-64 .tar.zst, v1.4.1.
36. Talon: the Linux .tar.xz from talonvoice.com.
37. OpenWhispr: the Linux .deb, v1.12.2.
38. Handy: the Linux .deb, v0.10.3.

A dash means the project's own site and documentation don't offer it; “Not stated” means they don't say. Checked December 2026 against each project's own site. [Corrections welcome on GitHub.](https://github.com/bogdanr/fono/issues)

## Head to head

What you gain when you switch to Fono.

### Fono vs Wispr Flow

Wispr Flow sends every dictation to its cloud, needs an account, and limits its free plan to 2,000 words a week. Fono transcribes on your computer with no account and no word limit, and it runs on Linux, where Wispr Flow has no version. You also get spoken answers, coding agents that talk back and a voice for Home Assistant, in a download under 25 MB.

### Fono vs Superwhisper

Fono is open source, and everything in it is free: there is no Pro tier for your own API keys. It runs on X11 as well as Wayland, and on sway and COSMIC as well as GNOME, KDE Plasma and Hyprland. Its coding-agent voice works on Linux, where Superwhisper's agent plugins don't, the agent says its reply out loud, and the assistant can hand jobs to agents and use MCP tools.

### Fono vs Talon

If you use Talon to dictate, Fono gives you dictation on Wayland as well as X11, with no Patreon membership for ongoing Linux support. It is open source, understands dozens of languages through Whisper, and adds spoken answers, coding agents and Home Assistant.

### Fono vs OpenWhispr and Handy

All three are open source and run speech recognition on your computer. Fono is one native program under 25 MB with no browser engine inside; on Linux, OpenWhispr's package is 464 MB and ships Electron, and Handy's is 33 MB and uses WebKitGTK. Fono's assistant speaks its answers as they stream, on your computer or your network speakers, and it gives your coding agents a voice and serves Home Assistant.

### Fono vs Home Assistant's Whisper and Piper

Home Assistant's own local setup is a separate app for each job: Whisper or Speech-to-Phrase, Piper and openWakeWord. Fono is one app for speech-to-text, voices, the wake word and a conversation agent that controls the devices you expose, with its settings in the sidebar. The same program also runs on your desktop for dictation and spoken answers.

## Questions

### Is there a free alternative to Wispr Flow?

Yes: Fono is free and open source, with no account, no subscription and no word limit. Like Wispr Flow it [types what you say into any app](https://fono.page/linux-voice-dictation/) and can tidy the text with a language model, but speech recognition runs on your own computer. It works on Linux, macOS and Windows.

### Is there a Wispr Flow for Linux?

Yes: Fono [types what you say into any Linux app](https://fono.page/linux-voice-dictation/), on X11 and on Wayland under GNOME, KDE Plasma, sway, Hyprland and COSMIC. Wispr Flow has no Linux version. Fono runs Whisper on your computer, so dictation works offline.

### What's an open-source alternative to Superwhisper?

Fono is one: it is GPL-3.0, and everything in it is free, including using your own API keys for cloud providers. It dictates into any app, adapts the text to the app you're in, and runs on X11 as well as Wayland. It also speaks answers out loud and [lets your coding agents talk to you](https://fono.page/voice-coding-agents/).

### Is there a Talon alternative that works on Wayland?

Yes, for dictation: Fono [types into any app](https://fono.page/linux-voice-dictation/) on Wayland under GNOME, KDE Plasma, sway, Hyprland and COSMIC, and on X11. Talon needs an X11 session. Fono does not move the mouse or click by voice; it dictates, answers out loud, and talks with your coding agents and your smart home.

### Is there a Dragon alternative for Linux?

Yes: Fono [dictates into any Linux app](https://fono.page/linux-voice-dictation/) on X11 and Wayland, with speech recognition running on your own computer. Dragon Professional runs on Windows only. Fono is free and open source; it covers dictation and spoken answers, not Dragon's voice macros.

### Can a voice assistant hand work to Claude Code or Codex?

Yes: say “ask Codex why the tests fail” and Fono's assistant [hands the job to the agent](https://fono.page/voice-coding-agents/) over ACP. The agent works in the background, and Fono tells you out loud what it found. It works with OpenCode, Goose, Gemini CLI, and Claude Code and Codex through their ACP adapters, including agents on another machine over ssh.

### Can I dictate offline, without sending audio to the cloud?

Yes: Fono's default setup runs Whisper, the language model and the voices on your computer, so [dictation and spoken answers work offline](https://fono.page/offline-voice-assistant/) once the models are downloaded. Setup picks the Whisper model your hardware can run comfortably. A cloud provider is used only for a part you choose.

## More about Fono

[Voice dictation for Linux: Press a key, speak, and the text appears in any app, on X11 and Wayland.](https://fono.page/linux-voice-dictation/) [A voice for Home Assistant: Speech-to-text, voices, the wake word and a conversation agent in one app.](https://fono.page/home-assistant/) [Talk with your coding agents: Claude Code, Codex, OpenCode and others speak to you and listen for your answer.](https://fono.page/voice-coding-agents/) [An offline voice assistant: Ask out loud and hear the answer, with a language model on your computer.](https://fono.page/offline-voice-assistant/)

## Try it in a minute.

One command installs Fono. **If it's useful to you, a star on GitHub helps other people find it.**

curl -fsSL https://fono.page/install | sh

[Star on GitHub](https://github.com/bogdanr/fono)
