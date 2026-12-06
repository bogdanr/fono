# Fono Roadmap

> Talk to your computer.

Fono gives your computer a voice interface: press a key and speak, and it types,
answers, or acts. It's the entire voice-AI stack (speech-to-text, natural
voices, a local LLM, wake word, speaker ID) in one small binary, local by
default, cloud only when you opt in. Open source, GPL-3.0.

For exact per-release details see [`CHANGELOG.md`](CHANGELOG.md).
The home page is [fono.page](https://fono.page).

---

<table width="100%">
<tr>
<td valign="top" width="50%"><img src="https://img.shields.io/badge/Up_next-2ea44f?style=for-the-badge" alt="Up next"><br><br><strong><a href="#automatic-translation">Automatic translation</a></strong><br>Speak in any language, type in another — any pair, per-app rules, batch and live parity.<br><br><strong><a href="#talk-over-the-assistant">Talk over the assistant</a></strong><br>Just start speaking — Fono hears you over its own voice and hands the turn back. No hotkey, no escape, no awkward "stop, stop, stop".<br><br><strong><a href="#larger-than-ram-local-models">Larger-than-RAM local models</a></strong><br>Run a local model bigger than your RAM — the hot parts stay in memory, the rest streams from your SSD.</td>
<td valign="top" width="50%"><img src="https://img.shields.io/badge/On_the_horizon-0075ca?style=for-the-badge" alt="On the horizon"><br><br><strong><a href="#self-hosted-modelship-backend">Self-hosted Modelship backend</a></strong><br>One box on your LAN runs the LLM, speech-to-text, text-to-speech, and embeddings — every Fono desktop points at it, fully local.<br><br><strong><a href="#local-rest-api">Local REST API</a></strong><br>Every CLI verb over plain HTTP, so scripts and editor plugins can drive the daemon you already run — no MCP, no special tooling.<br><br><strong><a href="#openai-realtime-backend">OpenAI Realtime backend</a></strong><br>The same hands-free conversation, now on OpenAI's voice models.</td>
</tr>
</table>

![Recently shipped](https://img.shields.io/badge/Recently_shipped-6e7681?style=for-the-badge)

**[v0.19.0 — A guided first start, and conversations kept on disk](#shipped)**  
The first start opens a welcome screen that connects a free cloud service from
one key, or keeps everything on this computer. Older assistant conversations are
saved to disk, so returning to one takes about a second instead of over a
minute. Local models run on the GPU whenever they fit. Also: dictated text is no
longer lost when typing fails, the LAN speech server enforces its token, and the
one-line installer works on Macs. *(2026-10-12)*

**[v0.18.1 — See what the assistant keeps warm](#shipped)**  
Fono holds on to the work it has already done on a conversation so your next
sentence starts warm instead of paying for the whole prompt again. Settings now
shows you that cache as a live tree: what is kept, how full it is, what goes
next, and the prompt behind any entry. About a fifth of the memory it reserved
was being held for nothing and is now free, leaving room for one more
conversation to stay warm. Also fixes a crash on Windows machines with no usable
graphics driver. *(2026-08-06)*

**[v0.18.0 — The assistant does things, not just answers](#shipped)**  
Point Fono at a server that speaks the Model Context Protocol — Home Assistant,
for example — and ask it to turn on the kitchen lights: it does, and tells you
what happened. A settings page lists everything your servers offer, lets you
switch off anything you would rather Fono never touched, and keeps a per-tool
history for when a command does not work. A command you give often stops waiting
for the model and fires straight away. Your conversations are now saved, so a
restart no longer loses your train of thought, and a new History page lets you
read back both your transcripts and your chats — with the recognised speaker
beside each one. Live dictation also works with OpenAI now, painting your words
into the overlay as you speak them. *(2026-08-03)*

**[v0.17.1 — Natural multilingual voice by default](#shipped)**  
Fono's built-in text-to-speech now speaks with the multilingual Supertonic
voice out of the box — one compact download that covers many languages
(Romanian included) in a single natural voice and stays comfortably faster than
real time even on older laptops, replacing the old automatic switch between
English-only and per-language voices. Piper and Kokoro are still there if you
prefer them, and Settings gains a speed control and an optional quality toggle
for the on-device voice. *(2026-07-21)*

**[v0.17.0 — Fono recognises who is speaking](#shipped)**  
Enrol your voice once and Fono can tell it's you when you dictate or talk to the
assistant, tagging each history entry with the recognised person — all on
device. A new Speakers settings page and `fono speaker` commands handle
enrolment, a "test my voice" check that charts how reliably you're told apart
and sets the match sensitivity for you, and sample review that drops weak clips.
Your voiceprint never leaves the machine; only the recognised name is saved.
Also: other apps on your LAN can now use Fono's speech-to-text and voices,
gated by inbound API keys you manage with per-key usage tracking; plus
settings-page improvements (local voice-engine picker and tester, inline
system health, network options). *(2026-07-20)*

**[v0.16.0 — Windows support](#shipped)**  
Fono now runs on Windows: one `fono.exe` with the tray icon, push-to-talk
dictation and the voice assistant, text typed at the cursor, the recording
overlay, local and cloud providers, and local text-to-speech. Like the macOS
build it is a single download that uses your GPU when a driver is present and
falls back to the processor otherwise. This is an early port, built and
exercised remotely rather than daily-driven — give it a try and file an issue
with what you find. Also: an interrupted model download can no longer leave a
broken model behind, on any platform. *(2026-07-14)*

**[v0.15.0 — macOS support](#shipped)**  
Fono now runs on Apple Silicon Macs: dictation, the voice assistant, a native
menu-bar icon with the full menu, the on-screen recording indicator, global
hotkeys, cursor injection, and local text-to-speech, all Metal-accelerated.
`fono install` sets up a self-signed app bundle and start-at-login with a
guided one-time permissions flow — no Apple developer account needed, and the
grant survives every update. Verified headless on remote Apple Silicon
hardware; give it a try and file an issue with what you find.
*(2026-07-04)*

**[v0.14.0 — Settings in your browser](#shipped)**  
Pick *Settings…* in the tray (or run `fono config web`) and every Fono option
opens as a searchable page in your browser — live section summaries, an
unsaved-changes bar, press-to-set hotkey capture, provider cards, dark and
light themes. Saves hot-reload the daemon, keys are write-only, and the server
stays loopback-only and off by default. Also: live transcript mode now degrades
gracefully on non-streaming STT backends instead of wedging the overlay.
*(2026-07-02)*

**[v0.13.0 — Share your model over a local API](#shipped)**  
Turn on one switch and Fono serves the assistant you already have on a local,
OpenAI- and Ollama-compatible HTTP API — so your editor, Open WebUI, `llm`,
LangChain, and Home Assistant's Ollama agent all talk to it unchanged. Cloud
backends pass straight through with full tool and vision fidelity, the key never
leaving the machine, and a realtime voice model automatically serves its fast
text sibling on the side. *(2026-07-01)*

**[v0.12.0 — Hands-free wake-word activation](#shipped)**  
Idle, listen for a spoken wake phrase, and start dictating or talking to the
assistant with no key and no hands — detection runs locally on the ONNX runtime
already in the binary, so it adds no new dependency and no measurable size. When
the LAN Wyoming server is on, Fono auto-serves wake detection over it, so Home
Assistant discovers it as a drop-in wake-word provider with audio staying on the
machine. *(2026-06-24)*

**[v0.11.1 — Hands-free realtime conversation](#shipped)**  
Tap the assistant hotkey to open one persistent realtime session and hold a
natural, back-and-forth spoken conversation — the model hears when you stop and
replies in its own voice, with no key between turns. The overlay shows whose turn
it is and animates to the live audio, and the session closes itself on a short
silence, a goodbye, or a hard cap so it never quietly burns cloud credits. The
realtime path now connects strictly on demand. *(2026-06-22)*

**[v0.11.0 — Realtime voice assistant + one-key Gemini](#shipped)**  
Hold a spoken conversation straight over the Gemini Live WebSocket — with memory
of earlier turns and an optional look at your screen — drive the whole pipeline
with a single Google Gemini key, and hear cloud voices stream back gaplessly.
Plus universal cloud-voice autodiscovery, per-program voices, and ElevenLabs and
Speechmatics backends. *(2026-06-18)*

**[v0.10.0 — Faster local AI, local voice out of the box](#shipped)**  
The embedded engine reuses prompt checkpoints so warm dictations and assistant
turns stay quick, offline Piper/Kokoro text-to-speech ships in the default
binary, and local AI cleanup now types into the cursor word-by-word instead of
making you wait for the whole pass. The speed work is written up in
[Making local LLM fast](https://bogdan.nimblex.net/programming/2026/06/10/making-local-llm-fast.html).
*(2026-06-12)*

**[v0.9.1 — See your screen, dictate in any language](#shipped)**  
The voice assistant and your coding agents can now look at your screen when you
point at something. AI cleanup no longer drops text or accents on non-English
dictation. Three new overlay looks. *(2026-05-29)*

**[v0.9.0 — Voice loop for coding agents](#shipped)**  
Talk to Forge, Claude Code, Cursor, Codex CLI, Gemini CLI and other
MCP-capable agents entirely by voice. Short spoken answers, A/B/C choices,
no keyboard between turns. Plus a Debian/Ubuntu install fix so the overlay
shows up on first run. *(2026-05-26)*

**[v0.8.2 — Context-aware dictation + Esc-to-cancel](#shipped)**  
Window-aware Whisper and LLM prompting (terminal, code editor, private windows),
Wayland Esc cancel, sharper wizard recommendations on older iGPUs,
assistant memory that survives a dictation pivot, PipeWire capture fix,
native aarch64 binary. *(2026-05-26)*

**[v0.8.1 — Two more cloud providers](#shipped)**  
Deepgram + Cartesia STT, headless install, pause UI polish. *(2026-05-23)*

[Full changelog ↓](#shipped)

---

## Up next

### Automatic translation

> Speak in Romanian, type in English. Or any other pair. Without leaving your editor.

Fono will translate as it transcribes — the pipeline becomes
**STT → translate → cleanup → inject**, entirely in the background:

- **Any source/target language pair**, not English-only. When the target is English,
  Whisper's native translation mode and the Groq/OpenAI `/audio/translations` endpoint
  provide a zero-latency fast path.
- **Per-app rules.** A `[[context_rules]]` override lets you target a different language
  per application — translate to English in your code editor, keep the original in your
  chat app.
- **Batch and live parity.** Works the same whether you use push-to-talk or streaming
  live-dictation mode.
- **One-shot CLI.** `fono translate <text> --to <code>` pipes any text through the
  configured translator without touching audio capture.

### Talk over the assistant

> Just start speaking. Fono will hear you over its own voice and hand the turn
> back to you.

The voice assistant already accepts a tap of F8 or Escape to barge in mid-reply,
but you have to reach for the keyboard. After this lands, the assistant listens
while it speaks: the moment you start a sentence aloud, it stops talking, drops
the rest of its planned reply, keeps the conversation history, and starts a new
turn on your follow-up — exactly as if you had pressed F8 at that instant.

The trick is acoustic echo cancellation, otherwise the assistant interrupts
itself the instant its own voice reaches the mic. Rather than grow the binary
with a built-in AEC, Fono asks PipeWire to do the work: a private echo-cancel
sink and source bound to the assistant's playback, never touching your default
audio devices, so Zoom calls and music in other apps are unaffected. On the
modern Linux distros where PipeWire is the default audio stack
(Fedora 34+, Arch / Manjaro, openSUSE Tumbleweed, Debian 12+, Ubuntu 22.10+),
this is enabled automatically with no setup. Where PipeWire's echo-cancel
module isn't installed, Fono silently keeps the manual F8 / Escape behaviour
and tells you in `fono doctor` how to enable it. macOS and Windows ship in a
later slice. Plan:
`plans/2026-05-25-double-talk-barge-in-pipewire-aec-v1.md`.

Voice UX polish follow-up: an optional server-side wake chime
before TTS after long idle gaps, as a deferred refinement to the
spoken refocus preamble.

### Larger-than-RAM local models

> Run a model bigger than your memory. The hot parts stay in RAM; the rest
> streams from your SSD.

Today a local model has to fit in your RAM. This work lifts that ceiling: Fono
keeps the always-needed parts of a mixture-of-experts model resident in fast
memory and streams the rarely-used expert weights from your SSD on demand, so
you can run a noticeably bigger, smarter local model than your machine could
normally hold — at speeds that still feel interactive.

This is a measurement-first campaign, not a shipped feature yet. Proven so far:
with the right build (memory-mapped weights, no weight repacking) a
mixture-of-experts model keeps decoding usably with only ~40% of it resident in
RAM, no out-of-memory crash — something the stock build can't do. The biggest
remaining wins are smarter quantization of the streamed expert weights and
moving the streaming path onto the integrated GPU. A ranked, machine-independent
benchmark and a concrete integration proposal — respecting Fono's binary-size
budget and its separate cleanup/assistant model choices — come out of it before
any shipping code. Research plan:
`plans/2026-07-21-fono-larger-than-ram-llm-research-v4.md`.

---

## On the horizon

### Local REST API

Fono already runs as a daemon with a Unix-socket IPC layer — every CLI subcommand
(`fono toggle`, `fono history`, `fono use …`) is a client talking to it. The next step
is exposing that same interface over HTTP, so scripts, editor plugins, and tools that
are not MCP-capable can drive Fono without any special tooling. This is a thin shim
over the existing IPC surface, independent of the MCP work. The HTTP plumbing
already exists since v0.13.0 (the local LLM server's `hyper` listener in
`fono-net`), so what remains is exposing the IPC verbs on it.

### Self-hosted Modelship backend

> One box on your LAN runs the whole stack. Fono just points at it.

Fono already speaks the OpenAI-compatible API for STT, cleanup, the assistant, and
TTS. [Modelship](https://github.com/alez007/modelship) (Apache-2.0) is a self-hosted,
multi-model inference server that runs an LLM, speech-to-text, text-to-speech, and
embeddings simultaneously behind a single OpenAI-compatible endpoint, with per-model
GPU/CPU allocation. The next step is making Modelship a first-class target: point every
Fono stage at one Modelship server on your LAN from a single base URL, so a household
or office runs all the heavy models on one machine while every desktop dictates against
it — fully local, no cloud, no per-desktop GPU. The wizard learns to detect a Modelship
server (it already advertises its models via `GET /v1/models`) and offers a one-key
setup that wires STT, polish, assistant, and TTS at once.

### Multi-provider routing for the local LLM server

> One local endpoint, every provider you hold a key for. The model name picks
> the backend.

Fono exposes its configured assistant over a local, OpenAI- and Ollama-compatible
HTTP API (port 11434), so editors, Open WebUI, `llm`, LangChain, and Home
Assistant's Ollama conversation agent can drive Fono's models unchanged — a local
embedded model, or a cloud backend passed through verbatim with full tool and
vision fidelity, the key never leaving the daemon.

The next step is a **model-based router**: with keys configured for several
providers, a request naming `gpt-…` routes to OpenAI, `gemini-…` to Google,
`claude-…` to Anthropic, and so on — one local endpoint that transparently fans
out to whichever provider owns the requested model, each with its own key injected
server-side, instead of serving only the single configured assistant. A default
fallback model covers requests that name nothing, and an allowlist bounds which
providers and models an exposed instance will relay so a shared box never becomes
an open, cost-burning gateway.

### Research spikes (low priority)

> Measure first, decide later. These are spike-first investigations that
> produce a go/no-go memo before any shipping code is written. Neither blocks
> or reorders anything above.

- **NPU offload for the always-on path.** Investigate offloading the
  wake-word, whisper encoder, and TTS to an on-device NPU (Intel AI Boost via
  OpenVINO) for battery and CPU/GPU headroom — never latency, and never in the
  default binary (opt-in build variant only). Reference hardware measured;
  candidate ranking and go-bar in
  `plans/2026-07-12-npu-offload-research-v1.md`.
- **Local screen vision (OCR + description).** Investigate whether the local
  model Fono already runs (Gemma 3n-class) can look at a screenshot and
  describe what's on screen — a local, offline counterpart to the cloud
  "see your screen" feature (v0.9.1). Scope is *description*, not verbatim
  page OCR; the multimodal runtime would be an opt-in variant, never in the
  default binary. Baseline numbers and go-bar in
  `plans/2026-07-12-gemma-vision-ocr-spike-v1.md`.

### OpenAI Realtime backend

> The same hands-free conversation, on OpenAI's voice models.

Live conversation mode is built provider-agnostic at the trait and catalogue
layer, so adding a second realtime backend is a self-contained client, not a
rearchitecture. OpenAI's Realtime API is a natural second provider: it speaks a
different wire protocol (`session.update` + `response.create` instead of Gemini's
`setupComplete` / `audioStreamEnd`) and runs at 24 kHz in and out, so it needs
its own client module and an input resampler, both already scoped. Once it lands,
tap-to-converse, the cost guardrails, the floor-ownership overlay, and the
mute-while-speaking baseline all apply unchanged — you simply pick OpenAI as your
assistant provider.

---

## Shipped

Newest first.

- ![v0.22.0](https://img.shields.io/badge/v0.22.0-2026--12--06-blue?style=flat-square)
  **Fono speaks through your network speakers.** Nest Hubs and other Cast
  devices, Google Home speaker groups, UPnP receivers and ESPHome voice
  satellites, with a speech volume of their own. On a satellite running the
  proposed ESPHome change, Fono also listens for your answer there. The LLM
  server forwards requests to the provider unchanged.

- ![v0.21.0](https://img.shields.io/badge/v0.21.0-2026--12--02-blue?style=flat-square)
  **Coding agents connect themselves and take turns.** Fono adds its voice
  tools to every coding agent it finds, and the tray sets how much each one
  talks. Agents no longer talk over each other. A failed cloud speech request
  is redone by a local model that is already downloaded, and setup uses every
  saved API key, not only the first.

- ![v0.20.1](https://img.shields.io/badge/v0.20.1-2026--11--07-blue?style=flat-square)
  **A fresh install answers within a second.** Models download in the
  background instead of before Fono starts listening, and a CPU without AVX2
  no longer stops Home Assistant from finding Fono.

- ![v0.20.0](https://img.shields.io/badge/v0.20.0-2026--11--06-blue?style=flat-square)
  **Fono as a Home Assistant voice app.** One app serves speech-to-text,
  text-to-speech, the wake word and a conversation agent that controls the
  devices you expose to Assist, with the settings page in Home Assistant's
  sidebar. Speech starts sooner: replies are spoken piece by piece, so first
  audio comes after about 0.7 s instead of 2.8 s.

  Also: languages can come from Home Assistant; Fono runs on CPUs without AVX2
  with local speech-to-text off; the OpenAI-compatible speech and chat
  endpoints accept any model name; and LAN adverts are fixed.

- ![v0.19.0](https://img.shields.io/badge/v0.19.0-2026--10--12-blue?style=flat-square)
  **A guided first start.** The first start opens a welcome screen in the
  browser: one card per free cloud service (Groq and Gemini), "This computer",
  and a field to paste a key you already have. Fono works out the service from
  the key, tests it and sets everything up. `fono setup` asks the same question
  in the terminal, and the tray's "Connect a service…" reopens it.

  Also: assistant conversations evicted from memory are saved to disk, so
  returning to one takes about a second instead of 70 to 114 seconds; local models run
  entirely on the GPU when they fit; long conversations and tool calls work over
  the local API; dictated text falls back to the clipboard when typing fails;
  the LAN speech server enforces its token; Fono shuts down cleanly; and the
  one-line installer installs the macOS build on a Mac.

- ![v0.18.1](https://img.shields.io/badge/v0.18.1-2026--08--06-blue?style=flat-square)
  **See what the assistant keeps warm.** The embedded engine keeps the work it
  has already done on a conversation, so the next thing you say starts warm
  rather than re-crunching the whole prompt — and nothing showed you what was in
  there. A new **Prompt cache** page in Settings, linked from the health view,
  draws it as a live tree: every kept prompt, how full the cache is, how recently
  each entry was used, which ones go next, and the prompt behind any entry on
  hover. Separate tabs for the assistant and the cleanup model. It also flags a
  cache in bad shape and counts warm starts, cold starts and the reason for each;
  `fono doctor` gains a one-line summary. Requests arriving on the local API port
  still never start warm — the page will show you that.

  Also: about a fifth of the reserved memory was held for prompts nothing could
  ever match and is now free, leaving room for roughly one more conversation to
  stay warm; and Windows machines with no usable graphics driver no longer crash
  on startup instead of falling back to the processor.

- ![v0.18.0](https://img.shields.io/badge/v0.18.0-2026--08--03-blue?style=flat-square)
  **Voice actions — the assistant does things, not just answers.** Point Fono at
  any server that speaks the [Model Context
  Protocol](https://modelcontextprotocol.io) — Home Assistant on your LAN is the
  typical setup — and the assistant can act on what you say: "turn on the
  kitchen lights" switches them on, and you hear what happened in the same
  breath. It is careful about what it claims: a server error is reported as one,
  and for an action nothing can check afterwards it says only that the request
  was sent. One action per request, so a sentence can never set off a chain.
  Everything your servers offer is listed on its own settings page — what each
  tool expects, what Fono narrows it to, every room and device reported, the
  exact words the assistant is given about your home, and a per-tool history of
  your words, the request built from them, and what came back, for when a
  command does not work. Switch off a single tool, a whole server, or every
  server but one, without editing config or restarting. Commands you repeat get
  **faster the more you use them**: once the same words have worked twice, they
  fire straight away with no model in the loop — several wordings in several
  languages can point at the same action, and anything learned can be edited or
  forgotten in Settings. Amounts are never shortcut. Works with cloud and
  on-device models alike, with a spoken-command benchmark against a real house
  driving the accuracy work. Design in
  [ADR 0029](docs/decisions/0029-voice-triggered-actions.md).

  Also in this release: your assistant conversations are saved as threads, so a
  restart no longer loses your train of thought; a new **History** page lets you
  read back both your transcripts and your chats, turn by turn, with the
  recognised speaker beside each entry and one-click deletion. Live dictation
  now works with OpenAI, painting your words into the overlay as you speak them,
  and no longer garbles what you said or swallows the pauses in it. Choosing
  where the assistant and cleanup models run is one consistent set of four
  choices — off, this computer, a server on your network, or a cloud provider —
  everywhere you look, with a **Test connection** button that lists the models a
  server offers (this retires `backend = "ollama"`; see the changelog). A command
  dictated into a terminal is typed as a command again, the assistant applies
  your spelling corrections and trims silence the way dictation does, and your
  history retention setting is finally enforced. OpenAI speech-to-text defaults
  to `gpt-transcribe`. *v0.18.0, 2026-08-03.*

- ![shipped](https://img.shields.io/badge/shipped-2026--07--21-6e7681?style=flat-square)
  **Personal vocabulary (deterministic correction).** Teach Fono once that a
  mishearing maps to the spelling you want — "Phono" to "Fono", "bug done" to
  "Bogdan", "cube ernetes" to "Kubernetes" — and it fixes every future
  dictation before the text reaches the cursor. The rewrite is deterministic
  and idempotent: whole-word and whole-phrase, case-insensitive, longest match
  first, no model call and no network round-trip, and it runs on every
  dictation whether AI cleanup is on or off. Manage the list with `fono
  vocabulary add/remove/list` or the browser settings page, and the diagnostic
  log shows the original speech-to-text wording alongside the corrected form
  when a correction fires. A later decoder-level hotword-biasing refinement is
  tracked separately; the deterministic pass is complete. Design in
  [ADR 0037](docs/decisions/0037-personal-vocabulary-deterministic-correction.md).
  *2026-07-21.*

- ![v0.17.1](https://img.shields.io/badge/v0.17.1-2026--07--21-blue?style=flat-square)
  **Natural multilingual voice by default.** Fono's built-in text-to-speech now
  uses the multilingual **Supertonic** voice out of the box — one compact
  download that speaks many languages (Romanian included) in a single natural
  voice, staying comfortably faster than real time even on older laptops. This
  replaces the previous setup that automatically switched between English-only
  and per-language voices behind the scenes; the automatic voice-switching
  option is gone, since the new default covers every language on its own. The
  older Piper and Kokoro voices remain available — just pick one in Settings
  under the on-device voice engine. Settings also gains two controls for the
  built-in voice: a **Speed** setting (slower / normal / faster) and an optional
  **extra passes** toggle that trades a little processing time for a small
  quality boost (off by default). Existing setups keep working; nothing needs
  reconfiguring. Also in this release: the diagnostic log now shows the exact
  words speech-to-text produced *before* your personal-vocabulary corrections,
  so the original wording is finally visible alongside the corrected form.
  *v0.17.1, 2026-07-21.*

- ![v0.17.0](https://img.shields.io/badge/v0.17.0-2026--07--20-blue?style=flat-square)
  **Fono recognises who is speaking (on-device speaker recognition).** Enrol
  your voice once and Fono can tell it's you when you dictate or talk to the
  assistant, tagging each entry in your history with the recognised person.
  Enrol from the new **Speakers** settings page or the `fono speaker`
  commands, then run **"test my voice"** — on the page or via `fono speaker
  test` — to see how reliably Fono tells you apart from other people: it
  charts your scores against a shipped comparison set, recommends a
  sensitivity, and works out the automatic match cut-off for you, leaning
  toward keeping other people out. Review each recorded sample (length,
  loudness, noise, how well it matches the rest) and drop weak clips in one
  click; Fono always keeps enough good audio behind and never deletes your
  last sample without asking. Recognition runs alongside transcription so it
  adds no delay, the model loads once, and when the assistant recognises you
  it's quietly told who it's speaking with. Your voiceprint is computed
  locally, stored on device, and never attached to any cloud request — only
  the recognised name is ever saved. Full guide in `docs/speakers.md`.

  Also in this release: other apps and machines on your LAN can now use
  Fono's speech-to-text and text-to-speech (building on the local LLM server
  from 0.13.0), gated by inbound API keys you manage yourself with per-key
  usage tracking, and `fono doctor` confirms a configured key actually works.
  The settings page gains a local voice-engine picker and built-in voice
  tester, inline system health with a one-click doctor view, and network
  options for cleanup and the assistant; the "watch it think" activity
  overlay was rebuilt to be clearer. And Fono is now described across the
  README, roadmap, and packaging as what it has become — a complete,
  open-source voice-AI stack (speech-to-text, natural voices, a local LLM,
  wake word, and speaker recognition) in one small binary. *v0.17.0,
  2026-07-20.*

- ![v0.16.0](https://img.shields.io/badge/v0.16.0-2026--07--14-blue?style=flat-square)
  **Windows support (experimental).** Fono now runs on Windows: a single
  `fono.exe` with the notification-area tray icon and menu, push-to-talk
  dictation and the voice assistant (F7 / F8, Escape to cancel), text typed
  straight into your apps with a clipboard fallback, the floating recording
  overlay, focused-app awareness, local speech-to-text, local text polishing,
  local text-to-speech and wake word, and every cloud provider. Like the
  macOS build there is one download rather than a CPU/GPU choice — it uses
  your graphics card to speed up transcription when a driver is present and
  quietly falls back to the processor when it isn't, and it starts fine on a
  machine or virtual machine with no graphics driver yet. `fono install`
  copies the app into your user folder and starts it at login with no
  administrator prompt, `fono uninstall` reverses that while keeping your
  settings and history, and `fono update` self-updates in place. This is an
  early port: most of it was built and exercised on a remote Windows machine
  rather than daily-driven, so expect rough edges and please file an issue
  with what you find. Nothing changes for Linux or macOS users — their binary
  is byte-for-byte identical, with no new dependencies. Also in this release:
  an interrupted model download (dropped connection, sleep, or the app
  closing mid-download) can no longer leave a half-finished model behind that
  fails on every later start — downloads complete to a temporary file and are
  only put in place once verified, on every platform; and an opt-in,
  experimental "Glass Cortex" overlay style shows a live view of the
  on-device AI thinking and speaking (off by default, still a preview).
  *v0.16.0, 2026-07-14.*

- ![v0.15.0](https://img.shields.io/badge/v0.15.0-2026--07--04-blue?style=flat-square)
  **macOS support (Apple Silicon, experimental).** Fono now runs on macOS:
  dictation, the voice assistant, local and cloud providers, a native
  menu-bar icon with the full menu, the on-screen recording indicator,
  global hotkeys (no special permission needed), text injection at the
  cursor, and local text-to-speech. Releases attach a single
  Metal-accelerated `aarch64-apple-darwin` binary — GPU transcription is
  ~4× faster than CPU at almost no size cost, so there is no separate CPU
  download. `fono install` sets everything up per-user (no sudo): an app
  bundle, start-at-login, and a guided one-time permissions flow — the
  microphone and Accessibility grants are keyed to a stable local
  signature, so they survive every `fono update` instead of breaking after
  each one. The port was developed and verified on a headless remote Mac;
  on-screen behaviour has not yet been eyeballed on a physical display —
  see `docs/build-macos.md` for what's been checked so far.
  *v0.15.0, 2026-07-04.*

- ![v0.14.0](https://img.shields.io/badge/v0.14.0-2026--07--02-blue?style=flat-square)
  **Browser-based settings UI.** Pick *Settings…* in the tray — or run
  `fono config web` — and Fono opens a searchable settings page in your
  browser: a nine-section accordion covering every option, with live value
  summaries per section, an unsaved-changes bar that shows exactly what you
  edited before you save, press-to-set hotkey capture, provider card grids
  for the STT / polish / assistant / TTS backends, and dark/light themes.
  Saves apply immediately via daemon hot-reload; API keys are write-only
  through the page. The `[server.web]` listener is off by default, binds to
  loopback only, takes an optional bearer token, and is plain embedded
  HTML/CSS/JS on the HTTP plumbing from v0.13.0 — no new dependencies, no
  measurable binary growth.

  Also in this release: live transcript mode degrades gracefully when the
  configured STT backend can't stream (e.g. Gemini) — the fallback session
  shows the standard audio visualisation, a one-time notification explains
  why there's no live text, and the overlay no longer gets stuck on screen.
  Three inert config keys (`[audio].sample_rate`, `[interactive].mode`,
  `[interactive].quality_floor`) were removed. *v0.14.0, 2026-07-02.*

- ![v0.13.0](https://img.shields.io/badge/v0.13.0-2026--07--01-blue?style=flat-square)
  **Share your model over a local OpenAI- and Ollama-compatible API.** Flip on
  `[server.llm]` — from the config or the tray — and Fono exposes whatever
  assistant you have configured on a local HTTP endpoint that speaks both the
  OpenAI (`/v1/chat/completions`, `/v1/models`) and Ollama-native (`/api/chat`,
  `/api/tags`) formats, on Ollama's usual port 11434 so existing clients connect
  unchanged. Editors, Open WebUI, `llm`, LangChain, and Home Assistant's Ollama
  conversation agent can use Fono as their model backend out of the box. It
  binds to loopback by default, takes an optional bearer token before you expose
  it on the LAN, hot-reloads from the tray without a restart, and follows a
  backend swap on the next request; `fono doctor` reports the served model and
  Fono advertises the endpoint over mDNS.

  When the model you serve is an OpenAI-compatible cloud provider (OpenAI,
  Gemini, Groq, Cerebras, OpenRouter), Fono passes the request straight through
  to the provider — injecting your stored key on the way out, keeping it on the
  machine — so every model, tool/function call, and vision request works at full
  fidelity, which is what lets Home Assistant drive smart-home devices through a
  cloud model behind Fono. If your assistant is a realtime speech-to-speech
  model (e.g. Gemini Live) that a text API can't expose, Fono automatically
  serves the same provider's fast text model instead, so voice and the API both
  work at once. A one-line-per-request debug log shows what was called, whether
  it was local or proxied, the model, timing, tokens, and the calling app —
  never any prompt or reply content. Design in
  [ADR 0036](docs/decisions/0036-local-llm-server-openai-ollama.md).
  *v0.13.0, 2026-07-01.*

- ![investigation](https://img.shields.io/badge/investigation-2026--06--24-lightgrey?style=flat-square)
  **Shared ggml size-reclaim spike — closed (deferred, reclaim ≈ 0 MiB).** Fono
  links `ggml` through both the local STT and local LLM stacks; the spike asked
  whether a source-level shared `ggml` runtime should replace the
  `--allow-multiple-definition` linker workaround (ADR 0018). Direct measurement
  of the shipped `cpu` artefact found `ggml` is already present as a *single*
  copy — `-ffunction-sections`/`-fdata-sections` + `--gc-sections` collect the
  duplicate copy's sections at link time — so the long-standing ~7 MiB estimate
  was an archive-size inheritance that does not survive the link. A source-level
  shared `ggml` would buy no binary size (only build time); the linker
  workaround is the documented steady state. See `docs/binary-size.md` §4 and
  `plans/2026-06-23-shared-ggml-size-reclaim-spike-v1.md`. *2026-06-24.*

- ![v0.12.0](https://img.shields.io/badge/v0.12.0-2026--06--24-blue?style=flat-square)
  **Hands-free wake-word activation.** Fono can now idle and listen for a
  spoken wake phrase, then start dictation or the assistant on the same path
  the hotkey uses — no key, no hands. Detection runs locally on the ONNX
  runtime already in the binary via
  [openWakeWord](https://github.com/dscripka/openWakeWord), so it adds no new
  dependency and no measurable size, and your audio never leaves the machine
  while idle on the default path. The listener suspends during any active
  recording or assistant turn and resumes when Fono goes idle. It ships with a
  clean Apache-2.0 default phrase as the only enabled model, plus an opt-in
  community phrase catalog that is downloaded on demand, never bundled, and
  shows its NonCommercial license as a notice when you pick one. When the LAN
  Wyoming server is enabled, Fono automatically serves wake detection over it —
  exactly like it serves STT and TTS, with no extra switch — so Home Assistant
  discovers Fono as a drop-in wake-word provider and detection runs on the Fono
  box with audio staying on the machine. Behind an explicit "idle mic audio
  leaves the machine over the LAN" warning, Fono can instead forward audio to an
  external `wyoming-openwakeword` service, and `fono doctor` reports the
  wake-word configuration and that privacy warning.

  The clean-license `hey_fono` default model is not yet hosted, so the local
  always-on listener stays off until you enable it; the auto-served Wyoming path
  uses the community `hey_jarvis` model as a temporary fetchable default in the
  meantime. An offline training pipeline for custom models ships alongside.
  Engine and licensing rationale is in
  [ADR 0012](docs/decisions/0012-wake-word-activation.md). *v0.12.0, 2026-06-24.*

- ![v0.11.1](https://img.shields.io/badge/v0.11.1-2026--06--22-blue?style=flat-square)
  **Hands-free realtime conversation mode.** Tapping the assistant hotkey now
  opens a first-class, back-and-forth spoken conversation with a realtime model
  (Gemini Live today): talk, listen to the reply, and just keep talking — no key
  press between turns, all over one persistent session. The on-screen overlay
  shows whose turn it is and animates to the live audio — green while you speak,
  sky-blue while the assistant does. The conversation ends on its own after a
  short silence or when you say you're done, and instantly on a second tap or
  Escape, so it never sits there running up cost. The session connects only when
  you start it, never at startup. Holding the hotkey is unchanged: hold to talk,
  release to hear the full reply. To stay clean on every desktop without echo
  cancellation, the mic is muted while the model speaks, so you take turns rather
  than talk over it — acoustic barge-in is the next upgrade.

  Also removes the realtime startup prewarm shipped in 0.11.0: it only warmed
  transient network caches that went stale within minutes, so realtime sessions
  now connect strictly on demand at first use. *(2026-06-22)*

- ![v0.11.0](https://img.shields.io/badge/v0.11.0-2026--06--18-blue?style=flat-square)
  **Realtime voice assistant, one-key Google Gemini, and gapless cloud
  speech.** The assistant hotkey can now talk straight to the model over
  the Gemini Live WebSocket instead of running the staged speech-to-text →
  chat → text-to-speech relay: audio streams up as you speak and the spoken
  reply streams back over one session, with memory of earlier turns and an
  optional one-shot look at the focused window when vision is enabled. A
  single Google Gemini API key now drives the whole pipeline — speech-to-text,
  cleanup, the assistant, and native Gemini text-to-speech — and cloud
  voices stream back gaplessly instead of arriving a sentence at a time.

  Plus: universal, fail-safe cloud-voice autodiscovery (probe a provider's
  live catalogue on demand, never on the speech path); per-program voices so
  different apps speak in different, stable voices chosen from friendly
  gendered labels; ElevenLabs (Scribe + Eleven v3) and Speechmatics as
  first-class cloud backends; two male English Kokoro voices; an automatic
  local fallback when an English-only cloud voice is handed non-English
  text; and turn traces you can actually read.

  Fixes: barge-in now works while the assistant is still thinking, not just
  while speaking; the first realtime turn no longer pays the full WebSocket
  handshake latency; Kokoro local voices no longer fail to load with a
  "Greater(13) node" error; payment-required cloud failures surface as a
  notification instead of failing silently. *(2026-06-18)*

- ![v0.10.0](https://img.shields.io/badge/v0.10.0-2026--06--12-blue?style=flat-square)
  **Faster local AI, local voice out of the box, and cleanup that types
  as it thinks.** The embedded llama.cpp engine now keeps reusable
  checkpoints of the prompts it has already processed — the cleanup
  instructions, the assistant's system prompt, your running conversation —
  so warm dictations and follow-up assistant turns skip re-crunching all of
  it and process only what's new. Time-to-first-token stays flat as a
  conversation grows instead of climbing every turn. Local text-to-speech
  now ships built into the `cpu` and `gpu` binaries by default: offline
  Piper across 42 voices / 38 languages, with **Kokoro** providing a
  higher-quality voice for English (four voices sharing one model). And
  local AI cleanup streams into the cursor word-by-word as the model
  decodes — first words in about one to three seconds on a long dictation
  instead of after the whole pass — while still running every safety check
  on the first sentence before a character is typed. The prompt-cache speed
  work is written up in
  [Making local LLM fast](https://bogdan.nimblex.net/programming/2026/06/10/making-local-llm-fast.html).

  Fixes: local cleanup with a Gemma model no longer loops or runs away;
  `[polish].backend = "local"` runs the embedded engine instead of silently
  routing Gemma models to an Ollama HTTP server; the transcription history
  database and `/var/log/fono.log` are clamped to owner-only permissions on
  shared machines; and several local-TTS language/voice-selection bugs are
  closed. Hands-free recording now auto-stops after 3 s of silence (was 5 s).
  *(2026-06-12)*

- ![v0.9.1](https://img.shields.io/badge/v0.9.1-2026--05--29-blue?style=flat-square)
  **See your screen, dictate in any language.** The F8 voice
  assistant and any connected coding agent can now look at your
  screen when you reference something on it — automatic mode grabs
  the focused window instantly, interactive mode opens your
  desktop's region picker so you frame exactly what to share.
  Private windows (KeePassXC, Bitwarden, 1Password) are never
  captured, and it works with whatever screenshot tool you already
  have — no new required dependencies. Coding agents reach it via
  the `fono.screen` MCP tool; the assistant calls `fono_screen` via
  LLM function-calling.

  AI cleanup of non-English dictation is fixed: it no longer
  silently returns empty (injecting the raw transcript) and no
  longer drops diacritics on the way to the cursor — Romanian,
  French, Spanish and the rest now come out polished and correctly
  accented. The voice assistant pipeline is on by default, and the
  recording overlay gains three new looks (Aurora Beziers,
  System/360, Terrain 3D). *(2026-05-29)*

- ![v0.9.0](https://img.shields.io/badge/v0.9.0-2026--05--26-blue?style=flat-square)
  **Voice loop for coding agents (early preview).** Fono ships an MCP
  server with three voice tools — `fono.speak`, `fono.listen`, and
  `fono.confirm` — that let any MCP-capable coding agent drive a
  voice loop: the agent speaks short replies, asks free-form
  questions, or offers A/B/C choices, and you answer with your
  voice. Verified end-to-end against Forge and Claude Code;
  best-effort against Cursor, Codex CLI, Gemini CLI, Cline,
  Continue, Windsurf, and Goose. `fono agent-setup <name>` wires
  everything in one shot — enables the MCP server, merges the
  right `mcpServers.fono` entry into your agent's MCP config, and
  appends the shared voice-mode preset to your project's
  `AGENTS.md` / `CLAUDE.md`. The same dictation overlay pops up
  while the agent is listening so you always know whether Fono is
  hearing you, and the tray icon turns amber while a voice turn is
  in flight. A built-in background-speech filter ignores radio /
  TV / side-conversation chatter when the agent is waiting for an
  answer (`[mcp].relevance_filter`, default `"heuristic"`, with an
  optional `"llm"` mode that uses the configured polish backend as
  a one-shot classifier with a 1.5 s timeout). New companion CLI
  verbs: `fono speak stream` (sentence-segments stdin and speaks
  through the configured TTS backend) and
  `fono use mcp-server on|off`. Disabled by default — opt in with
  `fono use mcp-server on`. ADR 0030 captures the design.
  Protocol, defaults, and tool surface may still shift before the
  feature graduates.

  Fixes: installing via `curl https://fono.page/install | sh` on
  Debian/Ubuntu desktops no longer skips the prompt that offers to
  install `libxkbcommon-x11` and `xdotool`, so the on-screen
  recording overlay shows up on first run instead of after a manual
  daemon restart. The background daemon spawn also reconstructs
  `DISPLAY` and `XAUTHORITY` when sudo strips them. Server installs
  are unaffected. *v0.9.0, 2026-05-26.*

- ![v0.8.2](https://img.shields.io/badge/v0.8.2-2026--05--26-blue?style=flat-square)
  **Context-aware dictation, Esc-to-cancel, and smarter first-run model
  picks.** Fono now reads the focused window at hotkey-press time and
  silently adjusts both the Whisper `initial_prompt` and the LLM cleanup
  suffix — no user configuration required. Terminal emulators get a
  shell-vocabulary Whisper hint (`ls -la`, `grep -r`, `chmod 755`,
  `git commit`, etc.) and a shell-syntax LLM cleanup suffix. Code
  editors (Cursor, Zed, Kate) get a language-specific hint derived
  from the file extension in the window title. Private windows
  (KeePassXC, Bitwarden) suppress history writes. On Linux, `/proc`
  enrichment detects the active project type (Rust, Python, Node, Go,
  Docker, K8s) and coding agents (Forge, Claude Code, Codex, Aider,
  Goose, and others) when a terminal is focused. Detection covers X11,
  sway, Hyprland, and GNOME Wayland (XWayland fallback for GNOME 46+).

  On Wayland, pressing **Esc** during an active recording or assistant
  reply cancels the turn — the portal hotkey backend opens a transient
  `GlobalShortcuts` session (KDE / sway / Hyprland) and the
  GNOME-Wayland shim writes a temporary custom-keybinding, so Esc is
  only grabbed while Fono actually needs it. The same job is exposed
  as a new `fono cancel` CLI verb.

  The first-run wizard is sharper on tricky hardware: CPU-only builds
  no longer get credited with a GPU multiplier, and Vulkan-capable
  integrated GPUs are split into `Integrated` (1.3×, fp16-only) and
  `IntegratedTensor` (2.0×, fp16 + cooperative-matrix) classes.

  Fixes: PipeWire-only Linux hosts (stock Ubuntu 24.04) were silently
  capturing noise because `pw-cat` was missing `--raw`; clean audio is
  back. Native aarch64 release binary built on `ubuntu-22.04-arm`.
  *v0.8.2, 2026-05-26.*

- ![v0.8.1](https://img.shields.io/badge/v0.8.1-2026--05--23-blue?style=flat-square)
  **Wayland hotkeys auto-register via the `GlobalShortcuts` portal.** On
  compositors that ship the `org.freedesktop.portal.GlobalShortcuts` portal
  (KDE-Wayland, GNOME 47+, Hyprland, sway), Fono binds the dictation and
  assistant hotkeys through the portal automatically — one consent dialog on
  first launch, silently reused afterwards — instead of requiring a manual
  compositor-settings binding. Sessions without the portal (e.g.
  xdg-desktop-portal-gnome < 47) keep the X11/XWayland listener as the
  fallback. *v0.8.1, 2026-05-23.*

- ![v0.8.1](https://img.shields.io/badge/v0.8.1-2026--05--23-blue?style=flat-square)
  **Two more cloud providers, friendlier installs, and a polished
  pause UI.** Deepgram and Cartesia speech-to-text are wired
  end-to-end (both were advertised in v0.8.0 but failed at startup
  if picked); Deepgram defaults to the newer Nova-3 model and streams
  over a real WebSocket for live dictation. Cartesia text-to-speech
  now picks a native voice per language — Romanian text reads in a
  Romanian voice, English in an English one, automatically.

  `sudo fono install` auto-detects headless servers (no graphical
  session, multi-user systemd target) and picks the systemd lane
  without `--server`; server installs also turn on the Wyoming STT
  listener on port 10300 out of the box so other machines on the LAN
  can use the box for dictation immediately. A new `--desktop` flag
  forces the desktop lane on hosts that just *look* headless.

  The PONDERING pause indicator is now consistent everywhere: it
  shows up on the assistant flow (F8) in the assistant palette, it
  works in live (streaming) dictation, it stays off if you've
  disabled auto-stop, and it no longer flickers on a single breath
  or mouse click. Auto-stop on silence now actually commits when the
  timer expires (previously it only painted the label). The tray
  presets moved from chat-app numbers (0.8 / 1.5 / 3 s) to
  prose-dictation ones (3 / 5 s).

  Smaller fixes: Wayland overlay no longer steals focus or paints
  opaque on GNOME (now backed by a pluggable layer with native
  `wlr-layer-shell` on KDE / wlroots / COSMIC / Hyprland);
  PipeWire audio playback works on every assistant reply;
  LAN dictation against IPv6-advertising Wyoming peers no longer
  fails with `EINVAL`; the history database rebuilds itself if it
  carries an older schema; `fono hwprobe` recommends the same model
  the setup wizard would actually pick. Local Whisper picks better
  defaults out of the box (quality-tested quantization ladder per
  ADR 0027; CPU threads default to physical core count, doubling
  throughput on Zen 3/4 SMT systems). 14 inert config keys were
  removed. One small breaking change: `[overlay].volume_bar` is now
  `"off" | "simple" | "advanced"` instead of a boolean.
  *v0.8.1, 2026-05-23.*

- ![v0.8.0](https://img.shields.io/badge/v0.8.0-2026--05--17-blue?style=flat-square)
  **One-key cloud setup, live preview as a waveform style, and full
  observability across cloud pipelines.** Picking a primary provider
  (OpenAI, Groq, Anthropic, Cerebras, OpenRouter) wires STT, polish,
  assistant, and TTS from a single API-key prompt — the wizard only
  asks for extra keys when the primary doesn't cover something. Four
  new TTS backends (Groq Orpheus, OpenRouter Mini TTS, Cartesia,
  Deepgram) join OpenAI and Wyoming, so users on a non-OpenAI primary
  can run the whole record → STT → polish → TTS loop with one key.
  Opt-in assistant extras in the wizard: vision-capable chat models
  and native web-search where the provider supports it.

  Live transcription becomes the fifth entry in the tray's
  Visualization picker (`Bars | Oscilloscope | Fft | Heatmap |
  Transcript`); picking it both swaps the overlay to streaming text
  *and* routes the dictation hotkey through the live pipeline,
  fixing a long-running bug where live preview only worked for the
  assistant. Hotkeys auto-detect toggle vs push-to-talk per press —
  short tap toggles, hold for 1 s is push-to-talk.

  Every cloud request now flows through a new HTTP layer with a
  per-stage stopwatch and stall watchdog, so a hung TTS upload
  surfaces in 15–30 s instead of waiting for a 60 s timeout. `fono
  doctor` is colorized with a tail mode; `sudo fono install` (and
  the `curl … | sh` one-liner) now walks the user through `fono
  setup` in the same terminal. Desktop notifications cover the
  important failure modes (missing key, daemon crash) with a
  per-session cap so one root cause doesn't spam you. Closes
  issues #8, #9, #11. *v0.8.0, 2026-05-17.*

- ![v0.7.1](https://img.shields.io/badge/v0.7.1-2026--05--05-blue?style=flat-square)
  **Default hotkeys overhauled.** Dictation collapses from F8/F9
  into a single key on `F7`; the voice assistant moves from F10 to
  `F8`. Both default to **toggle** (press once to start, press
  again to stop) via a single new `[hotkeys].mode = "toggle" |
  "hold"` setting that applies globally — no more juggling separate
  hold/toggle keys, and no more holding a key down through the
  multi-second STT → polish → TTS round-trip on the assistant. The old
  F9/F10 defaults collided with htop's kill/quit bindings and, for
  F10, the GTK menubar shortcut. `[hotkeys].toggle` was renamed to
  `[hotkeys].dictation` (old configs continue to parse via a serde
  alias); `[hotkeys].hold` is gone (express push-to-talk as `mode =
  "hold"`).

- ![v0.7.0](https://img.shields.io/badge/v0.7.0-2026--05--04-blue?style=flat-square)
  **Voice assistant.** A second hotkey turns Fono into a voice
  assistant: speak a question, hear the answer through your speakers.
  Fono streams the reply sentence-by-sentence into the text-to-speech
  backend, so the first sentence starts speaking before the model
  finishes generating — you don't wait for the full reply.

  Multi-turn rolling history is preserved across questions (default
  5-minute window). Pressing the dictation key clears the assistant's
  memory; pressing the assistant key again mid-reply barges in with
  history retained; Escape stops playback without forgetting. The
  assistant runs on its own configuration block with independent
  model selection from cleanup — mix a fast local 3B for cleanup with
  a bigger cloud model for the assistant, or any other combination.

  Text-to-speech supports the Wyoming protocol (any
  `wyoming-piper` server on the LAN) and the OpenAI
  `/v1/audio/speech` API. Chat supports Anthropic and the full
  OpenAI-compatible family (OpenAI, Cerebras, Groq, OpenRouter,
  Ollama). Audio playback on Linux uses `paplay`. `fono doctor`
  exercises both factories at startup so a missing API key or
  unreachable Wyoming server surfaces in one place.

- ![v0.6.1](https://img.shields.io/badge/v0.6.1-2026--05--03-blue?style=flat-square)
  **Headless and systemd robustness.** Fono now starts cleanly on a
  headless inference box with no display and no terminal: the GPU
  probe runs in a subprocess so a broken graphics driver can't take
  the daemon down, the hotkey listener is skipped when there's no
  graphical session, and the first-run wizard falls back to safe
  defaults instead of crash-looping under systemd. `sudo fono
  install` verifies the unit actually came up and prints recent logs
  on failure, so a misconfigured install no longer fails silently.
  CLI clients prefer the system-wide socket first, so the daemon
  installed under `fono.service` is reachable from any user on the
  box. LAN discovery on the hardened systemd unit is fixed (the
  service was previously blocking mDNS at the syscall layer). The
  audio-visualisation overlay is on by default; the old start/stop
  chime is gone in favour of the visual feedback shipped in v0.6.0.

- ![v0.6.0](https://img.shields.io/badge/v0.6.0-2026--05--03-blue?style=flat-square)
  **Audio-visualisation overlay + live-dictation VU bar.** A new
  `waveform` cargo feature (default-on, GUI-only) renders a 640-wide
  bottom-centre panel during batch (push-to-talk) recording with a
  selectable style: `bars` (scrolling RMS amplitude),
  `oscilloscope` (connected-line waveform from raw PCM), `fft`
  (real-input spectrum bars, 0–3 kHz), or `heatmap` (rolling
  spectrogram). Configured via `[overlay].waveform = true` and
  `[overlay].style`. The same audio-level pipeline feeds a thin
  right-side VU meter on the live-dictation panel
  (`[overlay].volume_bar = true` by default), so users can monitor
  mic level at a glance without breaking flow. Internally:
  `parec` is now invoked with `--latency-msec=20` for smooth
  chunked capture; `fill_round_rect` fast-paths its rectilinear
  interior; and the heatmap maintains a pre-blended pixel cache
  that scrolls leftward by one frame-width per FFT push, blitting
  straight to the framebuffer. End-to-end CPU per recording lands
  at ~13–15 % across all four styles. Server / headless builds
  (without `real-window`) keep working unchanged via the existing
  no-op `Overlay` stubs.

- ![v0.5.0](https://img.shields.io/badge/v0.5.0-2026--05--02-blue?style=flat-square)
  **Hardware acceleration on tap + self-installer + auto-variant
  update.** Releases now ship two binaries: the default
  `fono-vX.Y.Z-x86_64` (compact ~18 MB CPU-only build) and
  `fono-gpu-vX.Y.Z-x86_64` (Vulkan-enabled ~60 MB build with
  cross-vendor GPU acceleration on NVIDIA / AMD / Intel). `fono
  update` probes Vulkan on the host and auto-picks the matching
  asset every time — no flag, no prompt: a CPU build on a
  Vulkan-capable machine is switched to the GPU build on its next
  update; if that machine later loses its GPU it switches back. The
  tray surfaces a single discoverable "Update for GPU acceleration"
  entry on a CPU build with a usable Vulkan host. `fono doctor`
  reports the running variant and the live Vulkan device list.
  Separately: `sudo fono install` self-installs the running binary
  system-wide on a desktop (or `--server` for a hardened systemd
  unit); `sudo fono uninstall` reverses it cleanly. CUDA / ROCm
  remain available via build-from-source for the last 10–20 % of
  vendor-specific perf.

- ![v0.4.0](https://img.shields.io/badge/v0.4.0-2026--05--02-blue?style=flat-square)
  **Wyoming Home Assistant interop + tray-side LAN server picker.** Fono's
  Wyoming framing now matches the upstream Python library exactly (separate
  data block, version header, `info.asr` array shape with placeholder arrays
  for tts/handle/intent/wake/mic/snd/satellite), so Home Assistant treats Fono
  as a complete Wyoming endpoint. The server queues `transcribe` arriving
  before `audio-stop` (HA client behavior) and decodes variable bit-width /
  multi-channel `audio-chunk` headers. The tray gains a "Discovered Wyoming
  servers" submenu — clicking a peer hot-reloads the daemon's STT config to
  point at that remote. mDNS A/AAAA records now follow network topology
  changes via `enable_addr_auto`. The CI size-budget gate moved from the
  blocked static-musl target to a glibc-dynamic + NEEDED-allowlist check
  against the actual ship binary (~18 MB measured); artefact-producing
  runners pin to ubuntu-22.04 (glibc 2.35) so the binary runs on Ubuntu
  22.04+, Debian 12+, Fedora 36+. The Phase 2.4 static-musl ship is
  formally deferred (see ADR 0022 amendment).

- ![v0.3.7](https://img.shields.io/badge/v0.3.7-2026--04--30-blue?style=flat-square)
  **Wyoming + mDNS network foundations and binary-size prep.** Fono can now use
  Wyoming-compatible STT servers on the LAN and host its own Wyoming listener when
  enabled. mDNS/DNS-SD discovery tracks Wyoming and Fono peers in-memory and exposes
  them through IPC and `fono discover`. The tray backend moved to pure-Rust SNI via
  `ksni`, default Linux audio no longer pulls ALSA into the main build, and the
  release checks now include size/dependency guardrails for the canonical
  glibc-dynamic ship binary (gated by a NEEDED allowlist; see ADR 0022).

- ![v0.3.6](https://img.shields.io/badge/v0.3.6-2026--04--29-blue?style=flat-square)
  **Silent-dock auto-recovery + PulseAudio-first microphone.** When a 3+ second
  recording produces no transcribed text (e.g. an external dock's passive capture
  endpoint is the OS default), Fono pops a critical notification naming the silent
  device and alternative candidates. Microphone enumeration is now PulseAudio-first
  on Linux: the tray "Microphone" submenu lists `pactl` sources with friendly names
  and clicking a row runs `pactl set-default-source` system-wide. Removed:
  `[audio].input_device` config field, `fono use input`, Languages tray submenu,
  and all deprecated config scalars.

- ![v0.3.5](https://img.shields.io/badge/v0.3.5-2026--04--29-blue?style=flat-square)
  **Smarter first-run setup.** The setup wizard now asks whether you dictate only in
  English or multiple languages, then recommends the best on-device speech model your
  hardware can comfortably run. Plain-language hardware summary; model shortlist capped
  at three choices; `large-v3-turbo` added, `medium` retired. Live-mode recommendation
  calibrated against CPU-only vs. hardware-accelerated thresholds.

- ![v0.3.3](https://img.shields.io/badge/v0.3.3-2026--04--28-blue?style=flat-square)
  **Configurable streaming cadence + 429 awareness.** Live preview cadence controlled by
  `interactive.streaming_interval` (default 1.0 s, range 0.5–3.0). Values above 3.0
  disable the preview lane — recommended for free-tier cloud users with strict
  per-minute caps. HTTP 429 now surfaces a log suggestion to raise the interval.

- ![v0.3.2](https://img.shields.io/badge/v0.3.2-2026--04--28-blue?style=flat-square)
  **Banned-language gate actually fires.** v0.3.1's wrong-language self-correction was
  correct in design but unreachable in practice: the cloud transcribe call wasn't
  requesting the language field, so the gate never noticed a mismatch. Fixed.

- ![v0.3.1](https://img.shields.io/badge/v0.3.1-2026--04--28-blue?style=flat-square)
  **Cold-start language self-correction.** When the cloud transcriber's first response of
  a session is in the wrong language (e.g. English audio flagged as Russian for an
  accented speaker), Fono retries against every language you've configured and picks the
  one Whisper was most confident about.

- ![v0.3.0](https://img.shields.io/badge/v0.3.0-2026--04--28-blue?style=flat-square)
  **Release-time cloud quality gate.** Every tag now runs the full multilingual fixture
  set (English, Romanian, Spanish, French, Chinese) through Groq's cloud Whisper and
  refuses to publish if any fixture diverges from the committed baseline. Catches our
  regressions and upstream provider changes within minutes of tagging.

- ![v0.3.0](https://img.shields.io/badge/v0.3.0-2026--04--28-blue?style=flat-square)
  **Cloud transcription that learns your language.** If your cloud provider occasionally
  mishears your accent, Fono self-corrects after the first mistake. Bilingual users can
  switch languages freely without any toggle.

- ![v0.3.0](https://img.shields.io/badge/v0.3.0-2026--04--28-blue?style=flat-square)
  **Reliable AI cleanup.** Fixed a long-standing bug where the cleanup step would
  occasionally reply with a clarifying question instead of cleaning your dictation.
  Affects every cloud and local AI provider. Very short utterances now skip cleanup
  entirely, saving about half a second.

- ![v0.2.2](https://img.shields.io/badge/v0.2.2-2026--04--28-blue?style=flat-square)
  **Live dictation actually ships.** The streaming overlay was built but accidentally
  left out of the packaged binary. v0.2.2 turns it on by default.

- ![v0.2.2](https://img.shields.io/badge/v0.2.2-2026--04--28-blue?style=flat-square)
  **Tamper-proof self-update.** `fono update` now verifies every downloaded file against
  a published checksum, refuses to overwrite files installed by your system package
  manager, and accepts a custom install directory.

- ![v0.2.2](https://img.shields.io/badge/v0.2.2-2026--04--28-blue?style=flat-square)
  **Automated quality gate.** Every pull request runs a real speech-recognition test
  against committed audio samples, catching accuracy regressions before they ship.

- ![v0.2.1](https://img.shields.io/badge/v0.2.1-2026--04--28-blue?style=flat-square)
  **Streaming dictation mode.** First version of the live overlay — see your words
  appear as you speak, not only after you stop.

- ![v0.2.1](https://img.shields.io/badge/v0.2.1-2026--04--28-blue?style=flat-square)
  **Pick your dictation languages.** Replace the single-language setting with a list.
  Whisper constrains itself to the languages you actually speak.

- ![v0.2.1](https://img.shields.io/badge/v0.2.1-2026--04--28-blue?style=flat-square)
  **Overlay no longer steals keyboard focus** on X11 desktops.

- ![v0.2.0](https://img.shields.io/badge/v0.2.0-2026--04--27-blue?style=flat-square)
  **One binary, full local stack.** Whisper and a local LLM in the same executable, with
  optional GPU acceleration. No Python, no Node, no Electron.

- ![v0.2.0](https://img.shields.io/badge/v0.2.0-2026--04--27-blue?style=flat-square)
  **Local cleanup AI in the setup wizard.** First-run setup now offers an offline LLM
  sized automatically to your hardware.

- ![v0.2.0](https://img.shields.io/badge/v0.2.0-2026--04--27-blue?style=flat-square)
  **Friendlier hotkeys.** F9 to toggle, F8 for push-to-talk — single keys, no awkward
  chords, no clashes with desktop shortcuts.

- ![v0.1.0](https://img.shields.io/badge/v0.1.0-2026--04--25-blue?style=flat-square)
  **First public release.** Press a hotkey, speak, see your words at the cursor. Works
  with on-device Whisper out of the box, or with Groq / OpenAI / Anthropic / Cerebras /
  Deepgram. Tray icon, history, hot-swappable providers.

[v0.1.0]: https://github.com/bogdanr/fono/releases/tag/v0.1.0
[v0.2.0]: https://github.com/bogdanr/fono/releases/tag/v0.2.0
[v0.2.1]: https://github.com/bogdanr/fono/releases/tag/v0.2.1
[v0.2.2]: https://github.com/bogdanr/fono/releases/tag/v0.2.2
[v0.3.0]: https://github.com/bogdanr/fono/releases/tag/v0.3.0
[v0.3.1]: https://github.com/bogdanr/fono/releases/tag/v0.3.1
[v0.3.2]: https://github.com/bogdanr/fono/releases/tag/v0.3.2
[v0.3.3]: https://github.com/bogdanr/fono/releases/tag/v0.3.3
[v0.3.5]: https://github.com/bogdanr/fono/releases/tag/v0.3.5
[v0.3.6]: https://github.com/bogdanr/fono/releases/tag/v0.3.6
[v0.3.7]: https://github.com/bogdanr/fono/releases/tag/v0.3.7
[v0.4.0]: https://github.com/bogdanr/fono/releases/tag/v0.4.0
[v0.5.0]: https://github.com/bogdanr/fono/releases/tag/v0.5.0
[v0.6.0]: https://github.com/bogdanr/fono/releases/tag/v0.6.0
[v0.6.1]: https://github.com/bogdanr/fono/releases/tag/v0.6.1
[v0.7.0]: https://github.com/bogdanr/fono/releases/tag/v0.7.0
[v0.7.1]: https://github.com/bogdanr/fono/releases/tag/v0.7.1
[v0.10.0]: https://github.com/bogdanr/fono/releases/tag/v0.10.0
[v0.9.1]: https://github.com/bogdanr/fono/releases/tag/v0.9.1
[v0.9.0]: https://github.com/bogdanr/fono/releases/tag/v0.9.0
[v0.8.2]: https://github.com/bogdanr/fono/releases/tag/v0.8.2
[v0.8.1]: https://github.com/bogdanr/fono/releases/tag/v0.8.1
[v0.8.0]: https://github.com/bogdanr/fono/releases/tag/v0.8.0
[v0.13.0]: https://github.com/bogdanr/fono/releases/tag/v0.13.0
[v0.13.1]: https://github.com/bogdanr/fono/releases/tag/v0.13.1
[v0.14.0]: https://github.com/bogdanr/fono/releases/tag/v0.14.0
