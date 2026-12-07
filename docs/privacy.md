# Fono privacy

Fono is designed so that audio and transcripts leave your machine only
when you have explicitly chosen a cloud provider.

## What never leaves your machine

* Raw audio buffers (they live in RAM, get handed to the STT backend,
  then dropped).
* The SQLite history databases — dictation transcripts
  (`~/.local/share/fono/history.sqlite`) and assistant conversations
  (`~/.local/share/fono/conversations.sqlite`), both mode 0600. For a job
  handed to a coding agent, that includes the commands it ran and the files
  it touched, but not their output or the agent's answer.
* API keys (`~/.config/fono/secrets.toml`, mode 0600, refuses to load if
  world-readable; `$ENV_VAR` references never touch disk).
* Audio device names or application focus metadata.
* Voice embeddings (speaker verification). When `speaker.enabled` is on,
  Fono computes a numeric voiceprint locally to recognise who is
  speaking. That embedding **never** leaves the machine and is **never**
  attached to a cloud STT or LLM request — only the raw audio (to STT)
  and the transcript text (to a polish LLM, if configured) are sent,
  exactly as when verification is off. At most a matched speaker's
  **name** is stored in the local history database; the embedding itself
  stays in the local speakers database. This is covered by a regression
  test (`pipeline_speaker_verification_never_leaks_audio_or_embedding_to_stt`)
  asserting the STT payload is byte-for-byte unchanged with verification
  enabled.
* Your smart-home inventory, on a speech-to-text request. When Fono is
  connected to a home automation server it learns the names of your
  areas and devices, and the assistant model is told them so it can act
  on "turn off the kitchen light". Those names are **never** attached to
  a speech-to-text request, even though supplying them would make the
  recogniser mishear them less often. Speech-to-text and the assistant
  are separately configured stages: the recogniser is frequently a cloud
  service you chose for *audio*, while the assistant may be running
  on this machine, and a list of your areas and appliances is not audio.
* There isn't any telemetry at this point. Fono makes zero analytics calls.

## What leaves your machine (and when)

Every pipeline stage defaults to a local backend that sends nothing.
Each row below fires when you have explicitly pointed that stage at a cloud
or LAN backend.

When a cloud speech-to-text or text-to-speech request fails, Fono may redo it
with a local model that is already downloaded. That only moves work from the
cloud to this computer, never the other way.

| Scenario                               | Data sent                          | To                           |
|----------------------------------------|------------------------------------|------------------------------|
| `stt.backend` = local                  | nothing                            | —                            |
| `stt.backend` = Groq / OpenAI / etc.   | recorded audio (WAV); the languages you configured; your spelling-correction terms; for dictation, a short list of words typical of the focused application | configured STT endpoint      |
| `polish.backend` = local                  | nothing                            | —                            |
| `polish.backend` = Cerebras / OpenAI / … | raw transcript text + prompt      | configured LLM endpoint      |
| `assistant.backend` = local            | nothing                            | —                            |
| `assistant.backend` = OpenAI / Gemini / … | your transcribed question + recent conversation turns | configured chat LLM endpoint |
| `tts.backend` = local / none           | nothing                            | —                            |
| `tts.backend` = a cloud provider       | the reply or dictation text being spoken | configured TTS endpoint |
| Realtime assistant (Gemini Live model selected) | live microphone audio for the duration of the session, plus one screenshot of the focused window when vision is enabled | Google (`generativelanguage.googleapis.com`) |
| Screen vision (assistant `fono_screen` tool) | a screenshot of the focused window or a region you pick — only when the tool is invoked, never in the background; capture is blocked for password-manager windows | configured cloud vision model |
| Wake word, default local detection     | nothing — idle audio is analysed on-device | — |
| Wake word, opt-in `[wakeword.wyoming]` client mode | idle microphone audio, continuously | the `wyoming-openwakeword` host on your LAN |
| `stt.backend` / `tts.backend` = wyoming | recorded audio out / synthesized audio back | the Wyoming peer on your LAN |
| `[tts.speak_on]` set (a Google Nest / Cast speaker, a UPnP device or an ESPHome device) | the synthesized speech, fetched by the device over HTTP on your LAN | the device you chose |
| A coding agent that is on (installed, and not switched off under `[[delegate]]`), when you ask the assistant to hand it a job | the task the assistant wrote and the words you said that turn; the agent then works with its own model and tools | the agent's command (local, or wherever that command runs it); the agent's own provider |
| Whisper and language-model download (automatic, or `fono models install`) | HTTP GET (no auth, no identifiers) | `https://huggingface.co` or `FONO_MODEL_MIRROR` |
| On-device voice, wake-word and speaker-model download | HTTP GET (no auth, no identifiers) | `github.com/bogdanr/fono-voice` releases (or a mirror you configure) |
| Update check (`[update].auto_check`, on by default) | HTTP GET of the release list (no identifiers) | `api.github.com` |

The wake-word Wyoming **client** mode is the one flow that streams idle
audio off the machine. It is never a default, requires both
`enabled = true` and an explicit `uri`, and `fono doctor` prints a
prominent warning while it is active. The reverse direction — Fono
*serving* wake detection over `[server.wyoming]` — keeps audio on the
box; the server is the detector.

Fono can also *serve* inbound APIs (the OpenAI/Ollama chat API, the
STT/TTS routes, and the web settings page). Those listeners are off by
default and bind to loopback when enabled. Access from other machines is
gated by inbound API keys stored as SHA-256 hashes in `api_keys.sqlite`
(mode 0600); the settings page treats secrets as write-only (stored
values are never sent to the browser), and request logs record metadata
only — prompt and reply content are never logged.

Cloud providers' retention and training policies are **their** policies,
not Fono's. Read the provider's terms before pasting a key;
[providers.md](providers.md) lists the endpoint each one is reached at.

## Deleting history

The web settings page has a **History** view
(<http://127.0.0.1:10808/#/history>) that browses both dictation and
assistant conversations and can delete a single entry or clear either
store. From the shell:

```sh
rm ~/.local/share/fono/history.sqlite        # wipe dictation entirely
rm ~/.local/share/fono/conversations.sqlite  # wipe assistant conversations
```

The two are separate files on purpose, so erasing one leaves the other
intact. Retention (`[history].retention_days` and
`[conversations].retention_days`, both 90 days by default) drops older
records automatically; set either to `0` to keep forever.

## Removing Fono

The SlackBuild / PKGBUILD / dpkg `prerm` scripts **never** delete your
`~/.config/fono`, `~/.cache/fono`, `~/.local/share/fono`, or
`~/.local/state/fono` directories. Those are user data. `sudo fono
uninstall` removes `~/.cache/fono` (downloaded models, which can be
fetched again) but never the other three. Remove them by hand if you want
a clean slate.

## Reporting a vulnerability

See [SECURITY.md](../SECURITY.md).
