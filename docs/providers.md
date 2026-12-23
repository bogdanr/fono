# Fono provider matrix

Fono's pipeline has five swappable stages — **speech-to-text (STT)**,
**polish** (transcript cleanup), the **voice assistant**,
**text-to-speech (TTS)**, and the **wake word** — each with a local
default and cloud alternatives. This page is the per-stage matrix.
Backends are selected in `~/.config/fono/config.toml` and can be swapped
at any time with `fono use`, `fono setup`, or by editing the file
directly. API keys are stored in `~/.config/fono/secrets.toml`
(mode 0600, never logged) or read from `$ENV_VAR`.

## Capability matrix

The wizard, tray, `fono use cloud`, and `fono doctor` all consume the
single capability catalogue defined in
`fono_core::provider_catalog::CLOUD_PROVIDERS`. The matrix below mirrors
that catalogue. See
[ADR 0025](decisions/0025-cloud-provider-catalogue.md) for the design
rationale.

| Provider       | STT | polish | Assistant chat | Vision                       | Web search                      | TTS                       |
|----------------|-----|-------------|----------------|------------------------------|----------------------------------|---------------------------|
| **OpenAI**     | ✓   | ✓           | ✓              | ✓ (`gpt-6-luna`)          | ✓ `web_search_preview`           | ✓ Realtime mini           |
| **Groq**       | ✓   | ✓           | ✓              | —                            | —                                | ✓ Orpheus                 |
| **Anthropic**  | —   | ✓           | ✓              | ✓ (Claude Haiku 5.5)         | ✓ `web_search_20250305`          | —                         |
| **Cerebras**   | —   | ✓           | ✓              | —                            | —                                | —                         |
| **Gemini**     | ✓   | ✓           | ✓              | ✓ (`gemini-flash-lite-latest`) | native `google_search` *(not wired)* | ✓ native (24 kHz, 30 voices) |
| **OpenRouter** | ✓   | ✓           | ✓              | ✓ (`qwen/qwen4-35b-a3b`)     | *(route-dependent)*              | ✓ Grok Voice              |
| **Cartesia**   | ✓   | —           | —              | —                            | —                                | ✓ Sonic-3.6               |
| **Deepgram**   | ✓   | —           | —              | —                            | —                                | ✓ Flux                    |
| **Speechmatics** | ✓ | —           | —              | —                            | —                                | ✓ preview (English)       |
| **ElevenLabs** | ✓   | —           | —              | —                            | —                                | ✓ Eleven v4               |
| **Fish Audio** | —   | —           | —              | —                            | —                                | ✓ S3 Pro (free tier)      |

Picking any cloud provider as the *primary* now walks its whole row:
every capability the provider covers with a wired backend is taken
from the catalogue, and every capability it doesn't cover transparently
leans on the local backend (local Whisper for STT, embedded GGUF for
cleanup, the on-device voice for TTS). The primary picker therefore
lists **every** provider with at least one wired capability — including
speech-only ones like Speechmatics, Deepgram and Cartesia
— not just the LLM-capable rows. Assistant chat stays opt-in. Any
provider with STT + an LLM can drive the assistant end-to-end today —
TTS is optional (without it the reply is shown as on-screen text). OpenAI,
Groq, and OpenRouter add spoken replies out of the box; Anthropic and
Cerebras speak once paired with any cloud TTS.

The wizard's cloud STT picker, cloud LLM/cleanup picker, and API-key
reachability validation are generated entirely from this catalogue
(each entry carries a `key_validation` probe descriptor). Adding a new
provider is a single `CLOUD_PROVIDERS` edit — it then surfaces in every
wizard list and validates its key with no changes to the wizard code.

## Free services and first-run setup

On the first start of a graphical session, Fono opens a welcome screen in
the browser. It shows one card per free service, "This computer" (local
models), and a field to paste a key you already have; the tray's
"Connect a service…" opens it again later. `fono setup` asks the same
question in the terminal. Fono recognises the service from the key's
prefix and tests the key before saving it. A saved key that still works
is offered first, so reinstalling never needs a new key. Policy:
[ADR 0043](decisions/0043-free-cloud-onboarding.md).

A service is in the free row only when it has an ongoing free tier with
no card that runs both speech-to-text and cleanup on Fono's default
models. Checked against each pricing page on 2026-10-06:

| Service | Free of charge | On the welcome screen |
|---|---|---|
| Groq | Ongoing free plan (speech-to-text and cleanup, daily limits) | Free row |
| Gemini | Ongoing free tier | Free row |
| Cerebras | Ongoing free tier, no speech-to-text | Other services |
| ElevenLabs, Cartesia | Ongoing free plan, speech only | Other services |
| OpenRouter | Free models exist, but Fono's defaults are paid | Other services, one-click sign-in |
| Deepgram, Speechmatics | One-off trial credit | Other services |
| OpenAI, Anthropic | Paid | Other services |

OpenRouter connects without copying a key: Fono opens OpenRouter's
sign-in page, and after you click **Authorize** the key comes back to
Fono on `127.0.0.1`, labelled `fono-<hostname>`. For the other services
Fono opens the key page and picks the key up when you copy it (or paste
it on the welcome screen). On Wayland, background clipboard reads may
not work; pasting on the page always does.

## Switching providers (no daemon restart)

The smallest valid cloud config is two lines plus one key:

```toml
[stt]
backend = "groq"     # or openai, deepgram, …
[polish]
backend = "cerebras" # or none, local, network, openai, anthropic, groq, openrouter
enabled = true
```

…and `GROQ_API_KEY` + `CEREBRAS_API_KEY` either in `secrets.toml` or
exported in the environment. The factories fall through to the canonical
env-var name when the optional `[stt.cloud]` / `[polish.cloud]` sub-block is
absent — there is no need to repeat the provider name twice.

Once that is in place, switching providers is one command:

```sh
fono use stt groq         # flip STT only
fono use polish cerebras     # flip polish only
fono use cloud cerebras   # paired preset (STT=Groq + Polish=Cerebras)
fono use local            # whisper-local + skip polish
fono use show             # print active selection + key refs
```

Each `fono use` writes the change atomically and then issues a hot-reload
to any running daemon (no restart, no lost state). Per-call overrides
without persisting use the same backend names:

```sh
fono record --stt openai --polish anthropic
fono transcribe sample.wav --stt groq --polish none
```

API keys for as many providers as you like coexist in `secrets.toml`:

```sh
fono keys add GROQ_API_KEY
fono keys add CEREBRAS_API_KEY
fono keys list                   # masked listing
fono keys check                  # reachability probe per key
```

## Automatic local fallback when a cloud request fails

With a cloud speech-to-text or text-to-speech provider configured, Fono keeps
a local model as a spare when one is already downloaded:

- **Speech-to-text (batch dictation, `fono.listen`, `fono record`).** If the
  cloud request fails, the same recording is transcribed by local whisper: the
  model named in `[stt.local]`, or else the largest multilingual model in the
  models directory.
- **Text-to-speech.** If a sentence fails, it is spoken by a local voice for
  its language. A streamed sentence fails over only if the error arrives
  before any audio.

Any error triggers it: rate limit (429), server error, network failure,
timeout, rejected key, exhausted quota. After a rate limit or a network
failure Fono skips the cloud provider for 60 seconds. A notification says
which provider failed and why, at most once every 10 minutes per stage.

Fono does not download a model for this. To have a spare, install one:
`fono models install <name>` for whisper; local voices are downloaded the
first time `tts.backend = "local"` is used. Without a local model the cloud
error is reported as before.

Not covered yet: live (streaming) dictation, cleanup, and the assistant.
History shows the cloud provider's name even for a dictation the local model
transcribed.

## Debugging slow or stalled cloud requests

Every cloud-backed pipeline (STT, polish, voice-assistant chat,
TTS, wizard key validation) emits one structured log line per HTTP
request under the `fono.http` tracing target. The lines are silent at
the default `info` log level and turn on per session via the
`FONO_LOG` env var:

```
FONO_LOG=info,fono.http=debug fono
```

Schema (one line per HTTP request):

| Field             | Meaning                                                |
|-------------------|--------------------------------------------------------|
| `stage`           | `stt` / `polish` / `assistant` / `tts` / `wizard`         |
| `provider`        | `openrouter` / `openai` / `groq` / `cerebras` / ...    |
| `endpoint`        | last URL segment, e.g. `audio/speech`                  |
| `status`          | HTTP status                                            |
| `headers_ms`      | time to response headers                               |
| `ttfb_ms`         | time from headers to first body byte                   |
| `body_ms`         | time from first byte to last byte                      |
| `decode_ms`       | post-processing (WAV strip, JSON parse, ...)           |
| `total_ms`        | request-start → decode-done                            |
| `body_bytes`      | actual bytes read                                      |
| `chunks`          | stream chunk count (1 for one-shot bodies)             |
| `request_id`      | upstream `x-request-id` (paste into provider support)  |
| `attempt`         | 1 on first try, 2 on retried                           |
| `outcome`         | `ok` / `stalled` / `http_error` / `decode_error` / ... |

Each backend uses an inter-chunk watchdog so a stalled body fails
fast rather than waiting for the overall reqwest timeout: TTS 15 s,
STT 30 s, polish 30 s, assistant SSE 20 s inter-event. TTS
retries once automatically on a stall.

## Speech-to-text

| Backend       | Type       | Model(s)                               | API key env var       | Streaming |
|---------------|------------|----------------------------------------|-----------------------|-----------|
| Whisper local | local      | ggml `tiny` · `tiny.en` · `small` · `small.en` · `large-v3-turbo` (per ADR 0027) | — | no |
| Groq          | cloud HTTP | `whisper-large-v3`, `whisper-large-v3-turbo` | `GROQ_API_KEY`        | yes (pseudo-stream, opt-in) |
| OpenAI        | cloud HTTP + WS | `gpt-transcribe` (default), `gpt-4o-transcribe`, `whisper-1`; live preview always uses `gpt-live-transcribe` | `OPENAI_API_KEY`      | yes (realtime session, opt-in) |
| Deepgram      | cloud WS   | `nova-2`, `nova-3`                     | `DEEPGRAM_API_KEY`    | yes |
| Cartesia      | cloud HTTP | `ink-whisper` (batch only; `ink-2` is realtime-only and not wired yet) | `CARTESIA_API_KEY`    | no  |
| AssemblyAI    | —          | named in the config schema, but Fono has no client for it yet, so it isn't offered and `fono use stt assemblyai` is refused (the same holds for `azure`, `google` and `nemotron`) | `ASSEMBLYAI_API_KEY`  | —   |
| Speechmatics  | cloud WS   | `enhanced`, `standard` (accuracy tiers) | `SPEECHMATICS_API_KEY` | yes |
| ElevenLabs    | cloud HTTP | `scribe_v1` (Scribe; batch only) | `ELEVENLABS_API_KEY`  | no  |
| Gemini        | cloud HTTP | `gemini-flash-lite-latest` (prompt-driven; batch only) | `GEMINI_API_KEY` | no |
| OpenRouter    | cloud HTTP | `openai/whisper-large-v3-turbo` (batch only) | `OPENROUTER_API_KEY` | no |
| Wyoming       | LAN TCP    | whatever the server runs (`[stt.wyoming].uri`) | — | no |

Whisper model files land in `~/.cache/fono/models/whisper/ggml-<name><suffix>.bin`
where `<suffix>` is empty for fp16 or `-q5_1` / `-q8_0` for the
shipped quantizations. The pick per model is driven by the
acceptance rule in [ADR 0027](decisions/0027-stt-quantization-ladder.md):

| Rung | Multilingual | English-only | Default file | Approx size |
|---|---|---|---|---:|
| T1 minimal | `tiny` | `tiny.en` | `ggml-<name>-q5_1.bin` | 31 MB |
| T2 sweet spot | `small` | `small.en` | `ggml-small-q5_1.bin` / `ggml-small.en-q8_0.bin` | 182 / 253 MB |
| T3 quality | `large-v3-turbo` | `large-v3-turbo` | `ggml-large-v3-turbo-q8_0.bin` | 834 MB |

Users override the picked quantization with `[stt.local].quantization`
(`auto` | `fp16` | `q8_0` | `q5_1`). `auto` is the default and resolves
to the table above. `base` / `base.en` are intentionally absent: the
perf-pass found them dominated by T2 on every reference host
(strictly better English-fixture accuracy at similar RTF for ~40 MB
more disk).

Override the download host with `FONO_MODEL_MIRROR=https://your.mirror`.

### Groq streaming dictation (pseudo-stream)

Groq has no native streaming endpoint today. Fono ships an opt-in
"pseudo-stream" backend that re-POSTs the trailing 28 s of buffered
audio to the standard batch endpoint every 700 ms while the user is
speaking, pipes each decode through a stable-prefix agreement
helper, and emits preview text into the live overlay. On
`SegmentBoundary` / `Eof` a single final POST against the full
segment audio produces the finalized transcript.

Trade-off: roughly 25–40× the dollar cost per utterance vs the
single batch POST that the non-live `record` path uses, because each
preview tick re-uploads the trailing window. On a usage-billed Groq
plan, opt in deliberately.

Enable with the master live-dictation switch:

```toml
[overlay]
style = "transcript"

[stt.cloud]
provider = "groq"
api_key_ref = "GROQ_API_KEY"
model = "whisper-large-v3-turbo"
```

Pick the Transcript overlay style (tray *Preferences → Visualisation
overlay → Transcript*, or set `[overlay].style = "transcript"` by hand) and Fono
auto-routes the Groq STT through the pseudo-stream lane. To bound cost,
set `interactive.streaming_interval` above `3.0`: only finalize requests
fire on VAD boundaries, previews are disabled.

Design + cost rationale: [ADR 0020](decisions/0020-groq-pseudo-stream.md).

### Deepgram STT (Nova-3)

Deepgram's `POST /v1/listen` endpoint at
`https://api.deepgram.com/v1/listen` takes the raw audio as the
request body (no multipart form). Fono uploads WAV — the same encoder
shared with the Groq path — so the sample rate and channel count
travel with the audio and we don't have to thread them through query
parameters. Per-request settings (`model`, `language` or
`language=multi`, `smart_format`, `punctuate`) go on the URL.

```toml
[stt]
backend = "deepgram"

[stt.cloud]
provider = "deepgram"
api_key_ref = "DEEPGRAM_API_KEY"
model = "nova-3"   # or "nova-2" for broader multilingual coverage
```

Auth header gotcha: Deepgram uses `Authorization: Token <key>` —
literally the word `Token`, **not** `Bearer`. A copy-paste from
Groq / OpenAI will return 401 with no hint that the prefix is wrong.

Language stickiness behaviour is the same as Groq: forced
(`general.languages = ["en"]`) sends `language=en`; auto / allow-list
sends `language=multi` and Fono post-validates the returned
alpha-2 code against the allow-list. On a mismatch with
`cloud_rerun_on_language_mismatch = true` (default), Fono runs one
forced request per peer and picks the response with the highest
top-alternative `confidence` (Deepgram's batch endpoint doesn't
expose per-segment `avg_logprob`, so confidence is the tiebreak signal).

Model menu:

* `nova-3` (default) — production-default Deepgram model. Lowest
  latency, best English WER. Multilingual matrix is smaller than
  `nova-2`.
* `nova-2` — broader multilingual coverage. Pin
  `[stt.cloud].model = "nova-2"` when `general.languages` lists a
  code Nova-3 doesn't cover at full quality.

### Deepgram streaming dictation (WebSocket)

Unlike Groq, Deepgram has a first-class realtime endpoint. With
`[overlay].style = "transcript"` Fono opens a single
`wss://api.deepgram.com/v1/listen` WebSocket per session and streams
16 kHz s16le mono PCM as binary frames. Partial transcripts (`Results`
with `is_final: false`) paint into the overlay at ~150 ms cadence;
`is_final: true` finalize frames commit a segment. Deepgram's
`UtteranceEnd` VAD event drives the same `SegmentBoundary` signal the
local Whisper streaming path emits, so the overlay's "Pondering…" +
auto-stop hook works without backend-specific code.

Cost note: Deepgram bills by audio seconds processed, **not** per
request. That makes the streaming path *cheaper* than Groq's
pseudo-stream (which re-uploads the trailing window on every cadence
tick) — opt in freely.

### OpenAI live dictation (realtime WebSocket)

The batch endpoint (`POST /v1/audio/transcriptions`) handles ordinary
push-to-talk. With `[overlay].style = "transcript"` Fono instead opens a
realtime **transcription session** on
`wss://api.openai.com/v1/realtime` and runs `gpt-live-transcribe`, so
transcript text paints into the overlay while you speak.

```toml
[overlay]
style = "transcript"

[stt]
backend = "openai"

[stt.cloud]
provider = "openai"
api_key_ref = "OPENAI_API_KEY"
model = "gpt-transcribe"   # batch model; live preview picks its own
```

How it behaves:

* **Audio.** Capture is resampled to the session's 24 kHz PCM and sent
  base64-encoded as `input_audio_buffer.append` events. Pauses between
  words travel with it: the VAD labels frames rather than filtering them,
  so what the model hears is continuous speech rather than voiced frames
  spliced end to end. Silence before the first word and after a segment
  ends is still dropped, matching the batch path's edge trimming.
* **One dictation, one turn.** Server-side turn detection is switched off,
  and Fono sends a single `input_audio_buffer.commit` when you release the
  hotkey — never on a mid-sentence pause. The model transcribes each turn
  in isolation, so committing per pause would split one dictation into
  unrelated fragments, with broken agreement, restarted capitalisation and
  duplicated words at the seams. Partial text keeps arriving as deltas
  without any commit, so the overlay loses nothing by waiting.
* **Model.** Live preview always runs `gpt-live-transcribe`, whatever
  `[stt.cloud].model` says. That is the only OpenAI model that emits text
  while you are still speaking — `gpt-transcribe` starts transcribing
  once a turn is committed, and `whisper-1` / `gpt-4o-transcribe` have no
  realtime endpoint at all. Your batch dictation keeps the model you
  chose.
* **Latency knob.** `interactive.streaming_interval` maps onto the
  model's `delay` setting (`minimal` / `low` / `medium` / `high`). A
  tighter cadence shows text sooner; a looser one gives the model more
  audio context and a better word error rate.
* **Expected languages.** `general.languages` is sent as the session's
  `languages` list, in your configured order. OpenAI recommends this
  whenever the audio may contain more than one language, and without it
  the model drifts into scripts you never speak — a Romanian dictation
  can come back peppered with Arabic and CJK. Naming the languages here
  is safe in a way it is not on the batch path (see
  [Multilingual STT](#multilingual-stt-and-language-stickiness)), because
  `gpt-live-transcribe` reports no detected language at all, so there is
  no verdict for the hint to bias.
* **No detected language.** `gpt-live-transcribe` returns no language,
  no timestamps and no confidence scores. Fono therefore reports no
  language for live turns rather than guessing one — nothing pins the
  assistant reply or the TTS voice to a language the recogniser never
  confirmed.
* **Cost.** Realtime audio is billed at roughly 4× the batch per-minute
  price, which is why this lane only opens when you ask for live
  preview.

### Speechmatics STT (realtime WebSocket)

Speechmatics has no batch-vs-stream split that matters for
push-to-talk: Fono opens the realtime endpoint at
`wss://eu.rt.speechmatics.com/v2`, sends a `StartRecognition`
message, streams the buffered capture as binary `AddAudio` frames,
then `EndOfStream`, and collects the `AddTranscript` finals as the
buffer drains. This reuses the same `tokio-tungstenite` dependency
the Deepgram streaming path already pulls in — no new crates.

```toml
[stt]
backend = "speechmatics"

[stt.cloud]
provider = "speechmatics"
api_key_ref = "SPEECHMATICS_API_KEY"
```

Auth header gotcha: Speechmatics uses `Authorization: Bearer <key>`
on the WebSocket handshake — the **opposite** of Deepgram's literal
`Token` prefix. A unit test pins the `Bearer` form so a copy-paste
from the Deepgram client can't regress it.

The `model` knob selects the accuracy tier via the realtime
`operating_point` (`enhanced` for best accuracy, `standard` for
lower latency/cost). Region is the EU realtime host by default; set
a different `[stt.cloud]` endpoint to target another region.

### ElevenLabs STT (Scribe)

ElevenLabs' Scribe model transcribes via a batch
`POST https://api.elevenlabs.io/v1/speech-to-text` multipart upload:
`model_id` (`scribe_v1`) plus the buffered capture as a `file` part.
A forced language goes in the optional `language_code` form field
(ISO 639-1/3), not a query parameter. Auth is the `xi-api-key: <key>`
header.

```toml
[stt]
backend = "elevenlabs"

[stt.cloud]
provider = "elevenlabs"
api_key_ref = "ELEVENLABS_API_KEY"
```

Scribe returns `{ language_code, language_probability, text, words }`
with **no** per-segment confidence scores, so — like Cartesia's
`ink-whisper` — Fono cannot run the Whisper-style logprob rerun or the
silence-hallucination filter. When `general.cloud_rerun_on_language_mismatch
= true` the backend logs a single warning per process to flag the
degradation and otherwise accepts the detected response. Scribe also
has no equivalent of Whisper's `prompt` field; any `[stt.prompts]`
entries are accepted for forward compatibility but unused on the wire.

## Polish

| Backend            | Type         | Default model                 | API key env var        |
|--------------------|--------------|-------------------------------|------------------------|
| `local`            | embedded GGUF (llama.cpp) | `gemma-4-e2b` (q4_0) | —                  |
| `network`          | any OpenAI-compatible server | `[polish.network].model` | — (optional bearer) |
| Cerebras           | cloud HTTP   | `gpt-oss-120b`                | `CEREBRAS_API_KEY`     |
| Groq               | cloud HTTP   | `qwen/qwen3.8-27b`            | `GROQ_API_KEY`         |
| OpenAI             | cloud HTTP   | `gpt-6-luna`                | `OPENAI_API_KEY`       |
| Anthropic          | cloud HTTP   | `claude-haiku-5-5`            | `ANTHROPIC_API_KEY`    |
| Gemini             | cloud HTTP (OpenAI-compat) | `gemini-flash-lite-latest` | `GEMINI_API_KEY`       |
| OpenRouter         | cloud HTTP   | `openai/gpt-6-luna`         | `OPENROUTER_API_KEY`   |

Every cloud default can be replaced with `model` under `[polish.cloud]`.

`backend = "local"` always runs the **embedded** `llama-cpp-2` engine on a
local GGUF — it never talks to an Ollama server. The GGUF is downloaded to
`~/.cache/fono/models/polish/<model>.gguf` on first run; if it is missing,
Fono surfaces a one-shot notification pointing at `fono models install
<model>` and injects the raw transcript until the model is present.

To use a **server you run yourself** for cleanup instead — Ollama,
`llama-server`, LM Studio, vLLM, LiteLLM, or anything else speaking the
OpenAI chat wire format — set `backend = "network"` and fill in
`[polish.network]`:

```toml
[polish]
backend = "network"

[polish.network]
url   = "http://192.168.0.200:11434/v1/chat/completions"
model = "qwen2.5-3b-instruct"
# api_key_ref = "MY_SERVER_TOKEN"   # optional; only if your server requires a bearer
```

Fono does not care which engine is behind the URL — compatibility is the
only requirement. A bare origin like `http://host:11434` is completed to
`/v1/chat/completions` automatically. The **Test connection** button on
the web settings page probes the server and turns its model list into a
dropdown. `api_key_ref` names a secret, never a URL.

This is a manual opt-in; the setup wizard never configures a server for
the "local polish" choice.

The `enabled` flag in
`[polish]` can be set to `false` to skip cleanup entirely — in which case Fono
types the raw STT output verbatim.

### The four ways to pick an LLM

Both LLM roles — `[polish]` (transcript cleanup) and `[assistant]` (the
F8 voice assistant) — use the **same** `backend` vocabulary, so what you
learn once applies to both:

| `backend`   | Where the model runs                     | Configured in        |
|-------------|------------------------------------------|----------------------|
| `none`      | nowhere — the role is off                | —                    |
| `local`     | embedded llama.cpp, in the Fono process  | `[<role>.local]`     |
| `network`   | a server you run (LAN or localhost)      | `[<role>.network]`   |
| a provider name (`openai`, `anthropic`, `groq`, `cerebras`, `openrouter`, `gemini`) | that vendor's cloud API | `[<role>.cloud]` |

`local` is always the embedded engine — it never opens a socket.
`network` never loads a GGUF. The two are separate words for separate
things, and the tray, the CLI (`fono use`), and `config.toml` all use
that one vocabulary.

`network` is deliberately **engine-agnostic**: Fono only requires an
OpenAI-compatible `/v1/chat/completions` endpoint. Ollama,
`llama-server`, LM Studio, vLLM, LiteLLM, text-generation-webui, and
anything else speaking that format all work, and none of them are named
in the config.

`api_key_ref` always names a **secret** (an entry in `secrets.toml` or an
environment variable) — never a URL. For `[<role>.network]` it is
optional and only needed if your server demands a bearer token.

#### Switching a role on without picking a backend

`none` means "this role is switched off", and Fono only leaves it there
if that is genuinely what you asked for. If you turn a role **on**
without saying where it should run — most often by hand-editing
`config.toml` — Fono picks the best thing you already have, writes the
choice into `config.toml`, and logs it, so the tray, the settings page
and the file never disagree about what is running:

1. a server, if `[<role>.network].url` is filled in;
2. a cloud provider whose API key is already in `secrets.toml`, in the
   order Groq, Cerebras, OpenAI, Anthropic, Gemini, OpenRouter;
3. `local` — the on-device model, which needs no key and no network and
   therefore always works.

Only keys saved in `secrets.toml` count here; a key exported in one
shell will not silently change where a role runs. A role you have
switched **off** is never touched, and an explicit backend always wins.

### Gemini (single key, free tier)

Google support in Fono is the **Gemini API** (Google AI Studio), not Google
Cloud Speech. A single `GEMINI_API_KEY` from
<https://aistudio.google.com/apikey> configures every Gemini capability, and it
works on Google's **free tier** — no billing account, just an active project.
See [ADR 0034](decisions/0034-google-via-gemini-single-key.md) for the rationale
(and why the Cloud Speech / Chirp service-account path was dropped).

```toml
[polish]
backend = "gemini"          # gemini-flash-lite-latest via the OpenAI-compatible surface
```

Polish, STT, the staged assistant chat, native TTS, and the realtime (Live API)
assistant are all wired today on the single key.
Polish and the staged assistant reuse Gemini's OpenAI-compatible endpoint
(`/v1beta/openai/chat/completions`, `Authorization: Bearer <key>`); STT, TTS, and
Live use the native `generateContent` / `BidiGenerateContent` surfaces
(`x-goog-api-key: <key>`).

**TTS.** `[tts] backend = "gemini"` uses the native
`gemini-3.8-flash-tts` model (`generateContent` with
`responseModalities: ["AUDIO"]`), returning 24 kHz mono PCM. There are 30
prebuilt voices (`Kore`, `Puck`, `Charon`, …); Fono curates a gender-balanced
subset of ten into the positional voice palette (`fono voices`), default
`Kore`. Gemini TTS is multilingual (130+ languages incl. Romanian) and
auto-detects the spoken language from the text, so it is **not** wrapped by the
English-only local fallback.

**Streaming TTS.** Gemini TTS streams via `streamGenerateContent?alt=sse`:
Fono plays each PCM frame gaplessly as it arrives instead of waiting for the
whole clip, cutting assistant time-to-first-audio. OpenAI, ElevenLabs and
Deepgram stream too (see their sections under *Text-to-speech*). Streaming is automatic for
streaming-capable cloud backends (the assistant pump, `fono speak`, and the MCP
`fono.speak` tool all use it); local engines and batch-only cloud backends keep
the synthesize-then-enqueue path unchanged. A small fixed jitter buffer
(300 ms, not configurable) is held back before the first frame so the device
never underruns mid-utterance.

**Realtime (speech-to-speech).** Setting `[assistant.cloud].model` to the
catalogue's Gemini Live model (the wizard offers this as "realtime
speech-to-speech" when you pick Gemini for the assistant) switches the F8
assistant from the staged STT→LLM→TTS pipeline to a single Gemini Live
`BidiGenerateContent` WebSocket. The model synthesises the whole reply as **one
continuous voice** (no per-sentence drift) and streams audio back
**incrementally** (sub-second first audio), fixing the two problems the staged
Gemini TTS path cannot — see
[ADR 0035](decisions/0035-realtime-assistant-gemini-live.md). It is **opt-in by
model id**: the default Gemini assistant stays staged. Push-to-talk is one-shot
for now (capture on release, then stream in), and this path does not use your
tool servers, so home control needs the staged assistant. `fono doctor` shows
`assistant: … (realtime speech-to-speech)` when it is active.

**Free-tier limits.** Each model has its own requests-per-minute (RPM),
tokens-per-minute (TPM), and requests-per-day (RPD) caps; the daily counts reset
at **midnight Pacific**. A burst of dictation or a long assistant session can hit
the RPD wall — Fono surfaces the 429 as an actionable error and keeps running.
The Live model (`gemini-3.1-flash-live-preview`) is a **Preview**; its id and
wire shape may change, so it lives only in the catalogue and `fono doctor`
reports the active id. Gemini STT is prompt-driven transcription (no per-segment confidence,
batch-only), so it is an opt-in choice rather than the default — streaming
dictation (F7) stays on the dedicated streaming STT backends.

### Short-utterance handling and clarification refusals

Any chat-trained LLM — cloud or local — can occasionally interpret a
very short capture as a conversational fragment and reply with a
clarification question instead of a cleaned transcript. Fono mitigates
this uniformly across every backend: `[polish].skip_if_words_lt`
(default `3`) bypasses the polish step for one- and two-word captures,
the default prompt forbids clarification questions and delimits the
transcript with `<<<` / `>>>`, and clarification-shaped replies are
detected post-hoc and replaced with the raw STT text. See
[the troubleshooting recipe](troubleshooting.md#polish-responds-with-a-question-instead-of-cleaning-my-text)
for the user-facing symptoms and tuning options.

### Multilingual STT and language stickiness

Fono treats every entry of `general.languages` as an equal peer — there is
no primary/secondary distinction. Cloud STT calls go out **without** a
forced `language=` so the provider's auto-detect handles language switching
for free. When the provider returns a banned (out-of-allow-list) detection
Fono re-issues the same audio once with `language=<cached>` from a tiny
in-memory per-backend cache of recently-correct detections — a self-healing
rerun that recovers from one Turbo misfire per occurrence. Knob:
`[stt.cloud].cloud_rerun_on_language_mismatch` (default `true`). The tray's
*Preferences → Language* has a checkbox per language. A region in a
language code (`pt-BR`) is not sent to speech recognition.

Design rationale:
[ADR 0017](decisions/0017-cloud-stt-language-stickiness.md); the
user-facing recipe lives in
[troubleshooting.md](troubleshooting.md#cloud-stt-keeps-detecting-the-wrong-language).

**OpenAI: Fono never sends a language.** The `/v1/audio/transcriptions`
endpoint accepts `language` / `languages[]` hints, and both are actively
harmful: measured over 45 calls on Fono's Romanian fixtures plus French,
Chinese and English cross-checks, whenever `en` was the first configured
language the response claimed the audio was English — every single time,
for every clip, including Chinese — while the transcript itself came
back perfectly correct. That bogus label then picks the TTS voice and
tells the assistant to "reply in English", which is how a Romanian
question earned an English answer. With the hint omitted, detection was
correct on all eight fixtures, three runs each. The hint does not even
constrain the model (asking for Romanian only, French audio still came
back tagged French), so dropping it costs nothing. Your
`general.languages` list is still honoured — as a filter on what comes
back, not as an instruction going out.

## Default picks (rationale)

* **Local default:** `whisper small` (resolves to `small-q5_1`, 182 MB, multilingual)
  + `gemma-4-e2b` (Gemma 4 E2B Instruct, Q4_0, ~3.2 GB, Apache-2.0) for polish
  and assistant chat. The smaller `qwen3.5-0.8b` (528 MB) and `qwen3.5-2b`
  (1.3 GB) GGUFs remain installable alternatives via `fono models install`,
  both Apache-2.0. Per-model quantization picks are recorded
  in [ADR 0027](decisions/0027-stt-quantization-ladder.md).
* **Cloud presets:** `fono use cloud groq` pairs Groq whisper-large-v3-turbo
  with Groq `qwen/qwen3.8-27b` (single key, sub-1 s end-to-end).
  `fono use cloud cerebras` pairs Groq STT with Cerebras `gpt-oss-120b`
  (Cerebras has no STT, so STT falls back to Groq). Both have
  free tiers. `fono use show` prints the active pair.

## Text-to-speech (assistant audio replies)

The voice assistant streams its reply sentence-by-sentence to whichever
TTS backend is selected in `[tts].backend`: the on-device voice
(`local`), a Wyoming server, or one of the cloud providers in the table
below.

**Text-only mode (no TTS).** TTS is optional. When `[tts].backend` is
`none` (the default), the assistant no longer refuses to run — instead
of speaking, it shows the reply as an on-screen text panel that stays up
long enough to read at a relaxed pace and auto-scrolls long answers.
Press **Escape** to dismiss it early. This makes providers without a TTS
of their own (e.g. an Anthropic-only setup: STT + LLM, no TTS) usable
end-to-end. `fono doctor` reports this as an informational line, not a
warning.

**Local engines.** The default binaries bundle three on-device TTS engines,
selected via `[tts.local].engine` (`supertonic` | `piper` | `kokoro`):
**Supertonic** (the default: one shared pack of about 140 MiB serving 31
languages in 10 voices at 44.1 kHz), **Piper** (opt-in: 42 voices across 38
languages, one download per voice), and **Kokoro** (opt-in: English only, six
voices on one shared model). There is no automatic engine choice any more;
pinning `piper` or `kokoro` downloads one voice per configured language, or
the voice named in `[tts.local].voice`. `[tts.local].speed` (default `1.0`) and `[tts.local].num_steps`
(default `5`; `10` is the "extra passes" toggle on the settings page) tune
Supertonic only.

| Backend       | Type       | Default model       | Endpoint                                               | Auth header                  |
|---------------|------------|---------------------|--------------------------------------------------------|------------------------------|
| Wyoming       | local LAN  | server-side voice   | `tcp://<host>:10200`                                   | —                            |
| OpenAI        | cloud WebSocket | `gpt-realtime-2.1-mini` | `wss://api.openai.com/v1/realtime`                 | `Authorization: Bearer <k>`  |
| Groq          | cloud HTTP | `canopylabs/orpheus-v1-english` | `https://api.groq.com/openai/v1/audio/speech`          | `Authorization: Bearer <k>`  |
| OpenRouter    | cloud HTTP | `x-ai/grok-voice-tts-1.0` | `https://openrouter.ai/api/v1/audio/speech`            | `Authorization: Bearer <k>`  |
| Cartesia      | cloud HTTP | `sonic-3.6`         | `https://api.cartesia.ai/tts/bytes`                    | `X-API-Key: <k>`             |
| Deepgram      | cloud HTTP | `flux-sienna-en`    | `https://api.deepgram.com/v2/speak`                    | `Authorization: Token <k>`   |
| Speechmatics  | cloud HTTP | preview (voice in URL) | `https://preview.tts.speechmatics.com/generate/<voice>` | `Authorization: Bearer <k>`  |
| Fish Audio    | cloud HTTP | `s3-pro-free` (model in a header) | `https://api.fish.audio/v1/tts`                   | `Authorization: Bearer <k>`  |
| ElevenLabs    | cloud HTTP | `eleven_v4_turbo` (voice in URL) | `https://api.elevenlabs.io/v1/text-to-speech/<voice>/stream` | `xi-api-key: <k>`     |
| Gemini        | cloud HTTP | `gemini-3.8-flash-tts` (voice in body) | `https://generativelanguage.googleapis.com/v1beta/models/<model>:generateContent` | `x-goog-api-key: <k>` |

`CARTESIA_API_KEY` and `DEEPGRAM_API_KEY` may already be in
`secrets.toml` from STT usage — the assistant reuses them, so flipping
the assistant onto Cartesia or Deepgram TTS doesn't require a fresh
key prompt for existing users.

**Default models are not written to the config.** An empty `model`
under `[stt.cloud]`, `[polish.cloud]`, `[assistant.cloud]` or
`[tts.cloud]` means "the provider's current default", and that is what
the setup wizard writes. When a provider's default changes in a new
Fono release, every such config follows it. Set `model` only to pin a
specific one.

Older releases wrote the default's name instead. A config that holds a
provider's current default or one of its earlier ones (`whisper-1`,
`tts-1`, `sonic-3.5`, `aura-2-thalia-en`, `eleven_v3`, …) is read as
empty. Any other model is kept as written.

### OpenAI TTS (Realtime)

OpenAI shuts down every model on its `/v1/audio/speech` endpoint
(`tts-1`, `tts-1-hd`, `gpt-4o-mini-tts`) on **January 6, 2027**. The
replacement it names, `gpt-realtime-2.1-mini`, is served only by the
Realtime API, so Fono's OpenAI TTS now opens a WebSocket to
`wss://api.openai.com/v1/realtime?model=gpt-realtime-2.1-mini` and
sends each sentence as one `response.create` event. Audio comes back
as base64 24 kHz PCM in `response.output_audio.delta` events and is
played as it arrives.

A Realtime model converses rather than reads, so Fono instructs it to
speak the text word for word and sends each sentence with
`"conversation": "none"`, which keeps every request stateless. On
2026-12-16, 7 of 7 probe texts came back verbatim in English and
Romanian, including a question and a line telling the model to ignore
its instructions. Fono compares the model's own transcript with the
text it sent and logs a warning if they ever differ.

Voices: `marin` (default), `coral`, `shimmer`, `sage`, `alloy`,
`cedar`, `ash`, `echo`, `ballad`, `verse`. The Speech API voices
`nova`, `fable` and `onyx` do not exist on the Realtime API; a config
that names one gets `coral`, `ballad` or `cedar` instead. A config
that pins one of the three retired models uses the default model.

The socket is kept open between sentences, because opening one takes
0.8 to 1.7 s. After a long pause OpenAI closes it and the next
sentence opens a new one. First audio arrives about 0.6 s after a
sentence is sent on an open socket.

Cost: the Realtime model bills by token ($20 per 1M audio output
tokens on 2026-12-16). For speech that is roughly twice the `tts-1`
price.

### Groq TTS

Groq exposes an OpenAI-compatible TTS endpoint at
`https://api.groq.com/openai/v1/audio/speech`. Fono points its
parameterised OpenAI-compat client at that base URL with model
`canopylabs/orpheus-v1-english` (Canopy Labs' Orpheus) and voice
`hannah` (neutral female). Groq's hosted Orpheus exposes a curated
six-voice set — `autumn`, `diana`, `hannah`, `austin`, `daniel`,
`troy` — which is narrower than Canopy's open-source Orpheus
checkpoint (`tara`, `leah`, `jess`, `leo`, `dan`, `mia`, `zac`,
`zoe`); requesting one of those upstream-only voices against
Groq returns HTTP 400 (`voice must be one of ...`).
Request/response shape is identical to OpenAI's — 24 kHz raw PCM in
the response body.

Orpheus replaces the PlayAI family that previously powered Groq TTS,
which Groq decommissioned in 2026; requests against the retired model
ids now return `model_not_found`.

### OpenRouter TTS (xAI Grok Voice)

OpenRouter ships its own OpenAI-compatible TTS endpoint at
`https://openrouter.ai/api/v1/audio/speech`. The default model is
`x-ai/grok-voice-tts-1.0` (xAI's Grok Voice, multilingual) with voice
`ara`. Same body shape as OpenAI; the response is 24 kHz raw PCM.
Useful for users who already route their LLM through OpenRouter and
want a single key covering chat + audio.

OpenRouter has no voice list Fono can read, so the palette holds only
`ara` and `fono voices` cannot give each program a different voice on
this backend. To use another model or voice, set them by hand:

```toml
[tts]
backend = "openrouter"
voice = "coral"

[tts.cloud]
provider = "openrouter"
model = "openai/gpt-4o-mini-tts-2025-12-15"
```

OpenAI retires `gpt-4o-mini-tts` and `tts-1` on January 6, 2027, so
expect the `openai/…` speech models to leave OpenRouter then; pick
another model before that date.

Not every model behind the proxy streams well: with
`openai/gpt-4o-mini-tts` OpenRouter was observed to hold back most of
the audio until synthesis finished, which made long replies time out.

### OpenRouter app attribution

Every outbound request Fono makes to `openrouter.ai` — STT, polish
cleanup, voice-assistant chat, TTS, and the wizard's
`validate_cloud_key` probe — carries three static app-attribution
headers per <https://openrouter.ai/docs/app-attribution>:

| Header | Value |
|---|---|
| `HTTP-Referer` | `https://fono.page` |
| `X-OpenRouter-Title` | `Fono` |
| `X-OpenRouter-Categories` | `personal-agent,writing-assistant` |

These values are baked into the binary and are identical across every
install — no per-user or per-machine identifier is embedded, and no
request body changes. The effect is that Fono appears on OpenRouter's
public rankings (https://openrouter.ai/rankings), in the "Apps" tab of
each model it routes through, and gets a public usage dashboard at
https://openrouter.ai/apps?url=https://fono.page. The shared source
of truth is `fono_core::openrouter_attribution`.

### Cartesia TTS (Sonic-3.6)

Cartesia uses a native (non-OpenAI-compatible) `POST /tts/bytes`
endpoint at `https://api.cartesia.ai/tts/bytes`. Fono pins model
`sonic-3.6` and voice id `a0e99841-438c-4a64-b679-ae501e7d6091`
(Cartesia's neutral English preset) as the fallback voice. The
request asks for raw `pcm_s16le` @ 24 kHz to match the assistant's
audio pipeline; the response body is contiguous PCM with no header.
Auth headers are `X-API-Key: <CARTESIA_API_KEY>` and
`Cartesia-Version: 2026-08-14` (the version pin is required — the
API 400s without it). Sonic-3.6 speaks 44 languages and is backwards
compatible with Sonic-3.5: same voices, same request.

**Regional reading conventions.** Sonic-3.6 reads dates, times and
numbers the way the region does when `language` carries one:
"05/04/2026" is "the fifth of April" for `en-GB` and "May fourth" for
`en`. Put the regional code in `general.languages` (`"en-GB"`,
`"pt-BR"`, `"de-AT"`) and Fono sends it. A region Cartesia does not
know is retried with the bare language code.

**Per-language voice selection.** Each non-English code in
`general.languages` (and each language STT detects at runtime) gets
its own native voice, fetched lazily via
`GET /voices?language=<code>&limit=1` the first time we need to
synthesise in that language and cached for the process lifetime. A
multilingual user dictating in Romanian plays through a Romanian
voice with `language = "ro"` on the wire; the same user dictating
in English plays through the catalogue's dedicated English voice
with `language = "en"` — both native, not a single voice forced to
bilingual duty. Resolution order: explicit `tts.voice` config pin
wins; else the language STT detected on the current utterance; else
the first non-English entry in `general.languages`; else the English
fallback. Any failure (offline, auth, no voices for that language,
or a language code the model itself rejects) silently falls back to
the English voice — TTS never errors out *because of* voice routing.

### Deepgram TTS (Flux)

Deepgram's current model is Flux TTS, on `POST
https://api.deepgram.com/v2/speak` with a JSON body of the shape
`{"text": "..."}`. The voice is encoded in the model id,
`flux-<voice>-<language>`; the default is `flux-sienna-en` (American
English, female). Fono asks for `encoding=linear16&sample_rate=24000
&container=none` and plays the PCM as it arrives. Auth header is
`Authorization: Token <DEEPGRAM_API_KEY>` (the literal word `Token`,
not `Bearer` — a frequent confusion). A request is limited to 2,000
characters.

The palette holds six featured voices: `flux-sienna-en`,
`flux-jess-en`, `flux-heather-en` (female) and `flux-jordan-en`,
`flux-cole-en`, `flux-warren-en` (male). Any other Flux voice from
[Deepgram's list](https://developers.deepgram.com/docs/flux-tts/voices)
works as `[tts].voice` or `[tts.cloud].model`.

**Per-language voices.** A Flux voice speaks one language well; an
English voice reading Romanian is unintelligible. Flux has voices for
42 languages, so when Fono knows the language of the text (the
assistant passes the language it transcribed) and the selected voice
is for another one, it uses a Flux voice of the same gender for that
language: Romanian text with `flux-sienna-en` selected is spoken by
`flux-ioana-ro`. `fono speak` and the `fono.speak` tool do not know
the language unless told: pass `--lang ro` or `"language": "ro"`.
Languages Deepgram marks Early Access, Romanian
among them, have no text normalisation yet: numbers and dates are
read as written.

**Aura voices still work.** Aura-2 ids such as `aura-2-apollo-en` are
served on `/v1/speak`, and Fono sends them there. A config that holds
the old default, `aura-2-thalia-en`, moves to `flux-sienna-en`; set
`[tts].voice = "aura-2-thalia-en"` to keep Thalia.

### Speechmatics TTS (preview)

Speechmatics' preview TTS endpoint at
`https://preview.tts.speechmatics.com/generate/<voice>` takes a JSON
body of the shape `{"text": "..."}` and returns raw signed 16-bit
little-endian PCM at 16 kHz. The voice is chosen via the URL path —
there is no model selector. Auth header is
`Authorization: Bearer <SPEECHMATICS_API_KEY>` (the same `Bearer`
form as the STT socket).

Limitation: the preview service is **English-only** with four voices
(`sarah`, `theo`, `megan`, `jack`); the default is `sarah`. Set
`[tts].voice` to pick another. This is a documented preview
limitation, not a bug — broaden voice/language coverage when
Speechmatics promotes the endpoint out of preview.

### ElevenLabs TTS (Eleven v4)

ElevenLabs synthesises via
`POST https://api.elevenlabs.io/v1/text-to-speech/<voice_id>/stream?output_format=pcm_24000`
with a JSON body of `{"text": "...", "model_id": "eleven_v4_turbo"}` and the
`xi-api-key: <ELEVENLABS_API_KEY>` header. The **voice is the path
segment** (not a body/query field); the catalogue default is
`EXAVITQu4vr4xnSDxMaL` ("Sarah" — a current default premade voice
present in every account, multilingual, and usable on the free tier).
Set `[tts].voice` to a different voice id to pin another speaker. The
response is raw signed 16-bit little-endian PCM at 24 kHz, played as
it arrives.

The default is Eleven v4 Turbo, the low-latency variant of the
expressive Eleven v4 model. Both understand inline
**audio tags** like `[whispering]`, `[laughing]`, or `[excited]` (see the
[v4 prompting best-practices](https://elevenlabs.io/docs/overview/capabilities/text-to-speech/best-practices#prompting-eleven-v4)).
Fono posts plain text and adds none of these itself, but tags in an
assistant reply pass through verbatim. v4 has no Style or Speed
setting and does not accept SSML.

**Turbo or full v4.** Measured 2026-12-16 on one sentence, Turbo gave
first audio after about 0.26 s, against 0.8 to 1.1 s for `eleven_v4`.
It costs $0.04 per 1,000 characters against $0.08, and the free tier
includes 20,000 characters a month on it against 10,000. ElevenLabs
describes its quality as slightly below `eleven_v4`. For the highest
quality:

```toml
[tts.cloud]
provider = "elevenlabs"
model = "eleven_v4"
```

Plan note: the **free tier can use this API** (you get a monthly
character quota), but only with voices your account actually owns —
the *default premade* voices and any you add to "My Voices". Voices
from the shared **Voice Library** (and *professional*/cloned voices)
require a paid plan and are rejected for free users with
`402 paid_plan_required` ("Free users cannot use library voices via
the API"). The catalogue default ("Sarah") is a premade voice, so it
works out of the box; if you pin `[tts].voice` to a library voice on a
free key you'll get that 402. Eleven v4 renders 90+ languages, so it
is **not** flagged English-only.

### Fish Audio TTS (S3 Pro)

`[tts] backend = "fish"` speaks through Fish Audio's `POST
https://api.fish.audio/v1/tts`. The model goes in a `model` header, the
voice in the body's `reference_id`, and Fono asks for raw PCM at 24 kHz
and plays it as it arrives. S3 Pro covers 68 languages and detects the
language from the text; Romanian is in its lowest of four tiers.

**Free tier.** The default model, `s3-pro-free`, is S3 Pro at no charge
under Fish's fair-use limits, so a key is all you need. It is slower
than the paid model. Measured 2026-12-16 on one sentence: first audio
after 0.4 to 1.2 s, against 0.17 s for `s3-pro`. `s3-pro` costs $15 per
1M UTF-8 bytes of text and needs API credit:

```toml
[tts.cloud]
provider = "fish"
model = "s3-pro"
```

**The key.** Create it at <https://fish.audio/app/api-keys/> and store
it with `fono keys add FISH_API_KEY`. It needs the `tts:write`
permission. A "Classic" key has it; a "Scoped" key created without it
gets `403 … does not have the required scope` on every sentence.

**Voices.** With no voice set, Fish uses its own default voice. Fish's
library is community-made and very large, so `fono voices list --all`
and the settings page list only your own voices plus, for each of your
languages, the ones Fish licensed, designed or cloned professionally.
That leaves out community uploads, many of which imitate real people;
any voice still works by its id as `[tts].voice`. There is no curated
palette, so programs are not given distinct voices automatically.

### Gemini TTS (native, single key)

Gemini synthesises via
`POST https://generativelanguage.googleapis.com/v1beta/models/<model>:generateContent`
with the `x-goog-api-key: <GEMINI_API_KEY>` header and a body of
`{"contents":[{"parts":[{"text":"..."}]}], "generationConfig":{
"responseModalities":["AUDIO"], "speechConfig":{"voiceConfig":{
"prebuiltVoiceConfig":{"voiceName":"Kore"}}}}}`. The **voice is a body
field** (`voiceName`), and the catalogue default model is
`gemini-3.8-flash-tts`. The response carries base64 signed
16-bit little-endian PCM in `candidates[0].content.parts[0].inlineData`.
The streaming call sends it raw, and the companion `mimeType`
(`audio/L16;codec=pcm;rate=24000`) is parsed for the sample rate, defaulting
to 24 kHz. The one-shot call wraps it in a WAV container (`audio/wav`), which
Fono unwraps.

There are 30 prebuilt voices (`Kore`, `Puck`, `Charon`, `Aoede`,
`Fenrir`, …); Fono curates a gender-balanced subset of ten into the
positional voice palette, default `Kore`. A per-call `[tts].voice`
override (or `fono voices`) selects any voice by name. Gemini TTS renders
130+ languages and auto-detects the spoken language from the text, so it
is **not** flagged English-only. Set `model` under `[tts.cloud]` to use a
different Gemini TTS model.

For low-latency playback Gemini overrides `synthesize_stream` to call the
same model with `:streamGenerateContent?alt=sse`, decoding each SSE event's
`inlineData` PCM frame and pushing it to the gapless playback session as it
arrives (see *Streaming TTS* above).

### English-only voices and the automatic local fallback

Some cloud voices only render intelligible English: Groq's Orpheus
`…-english` and the Speechmatics preview above. Sending them non-English text yields an English
phonemization of the foreign words — gibberish, not speech in that
language. The capability catalogue flags these backends with a single
`english_only` boolean (it defaults to `false`, so any unflagged or
newly-added provider is treated as multilingual — the historical
behaviour).

When the active backend is flagged English-only and an utterance is
reliably non-English, Fono transparently synthesizes that one
utterance with the local multilingual Piper voice for its language
instead of the cloud backend. English (or text whose language can't be
determined) still goes to the cloud voice unchanged, so the common
path is untouched and pays no detection cost. The utterance's language
is taken from the signal Fono already has where one exists (e.g. the
assistant's transcribed language) and otherwise detected with the
bundled `whatlang` trigram classifier — no model files, well under a
millisecond, and run only for English-only backends.

This requires a local TTS voice to fall back to: build Fono with the
`tts-local` feature, and have (or let Fono download) a catalogue voice
for the target language. When no local engine is available, the
non-English utterance is skipped with a single warning rather than
spoken as gibberish. There is no configuration for any of this — it is
automatic and only engages for English-only backends.

## Assistant capabilities

The voice assistant (F8 by default) can opt into two server-side
extras when the chosen primary provider supports them. See
[ADR 0024](decisions/0024-assistant-multimodal-and-search.md) for the
full design.

| Provider   | Vision (multimodal model)              | Web search (native tool)            |
|------------|-----------------------------------------|--------------------------------------|
| OpenAI     | `gpt-6-luna` (same as text default)     | `web_search_preview`                 |
| Anthropic  | `claude-haiku-5-5` (same as text default) | `web_search_20250305`              |
| Gemini     | `gemini-flash-lite-latest`              | `google_search` *(not yet wired)*    |
| Groq       | —                                       | —                                    |
| Cerebras   | —                                       | —                                    |
| OpenRouter | `qwen/qwen4-35b-a3b` (same as text default) | *(route-dependent — deferred)*   |

Two config flags in `[assistant]` drive the runtime behaviour:

* `prefer_vision = true` — the assistant builder swaps the provider's
  `text_model` for `multimodal_model` at startup. If the chosen
  provider has no multimodal variant (e.g. Cerebras), Fono logs a
  warning and stays on the text model. **Screen-capture is not yet
  implemented** — the model variant is selected but Fono does not
  yet attach images to user turns. Manual image input via the
  assistant remains a follow-up.
* `prefer_web_search = true` — the assistant's per-provider chat
  client appends the matching native tool to every request body:
  * OpenAI: `tools: [{"type":"web_search_preview"}]`.
  * Anthropic: `tools: [{"type":"web_search_20250305","name":"web_search","max_uses":3}]`.
  * Gemini: `tools: [{"google_search": {}}]` *(declared but not yet
    wired — Gemini chat client is a follow-up).*
  For providers whose catalogue entry says `WebSearchSupport::None`,
  the flag is a no-op (no tool is injected). Each invocation logs a
  one-line `info!` at target `fono.assistant` when the tool is active.

In `[assistant]`, `prefer_vision` defaults to **`true`** and
`prefer_web_search` defaults to **`false`**; both are no-ops for
providers whose catalogue entry doesn't carry the matching capability
(e.g. Cerebras gets neither). The wizard auto-enables them as part of
the assistant fast path and reports the resulting set on a single
`Extras:` info line; no MultiSelect prompt is shown. To disable, edit
`~/.config/fono/config.toml` (a future tray submenu will offer the
same toggles):

```toml
[assistant]
prefer_vision = false
prefer_web_search = false
```

## Hosting a Wyoming STT server

`sudo fono install --server` sets up a hardened systemd unit that
exposes Whisper over the Wyoming protocol on TCP/10300 so other Fono
clients, Home Assistant, and Rhasspy can route transcription through
this host (auto-discovery via mDNS). The installer seeds a minimal
`/etc/fono/config.toml` and verifies the listener bound. See
[install.md → Server mode](install.md#server-mode-wyoming-stt-tts-and-wake-word-host) for
the install, security, and key-management story.

## Wake-word models

The optional always-on wake word (`[wakeword]`, see
[configuration.md](configuration.md#wakeword--always-on-wake-word)) loads
small openWakeWord-style ONNX classifiers. Each phrase is a per-phrase
classifier riding a shared melspectrogram graph and a frozen Google
`speech_embedding` backbone, so adding extra phrases is nearly free. The
hosted models are listed in the `wake_models` section of the `fono-voice`
mirror's `manifest.json`, which Fono reads once at startup (if that read
fails, it tries again the next time the list is needed: opening the wake-word
settings, or saving a model that is not downloaded yet); none are compiled
in. Any `<id>.ort` placed in `~/.cache/fono/models/wakeword/` is also listed
and loads as a local model (an optional `<id>.json` beside it gives it a
label, a starting threshold and a license).

There are **two classes** of model, and the distinction is a licensing
one:

| Model id | Phrase | Class | Licence | Notice? |
|---|---|---|---|---|
| `hey_fono` | "Hey Fono" | **default** | Apache-2.0 | none — shippable |
| `hey_jarvis` | "Hey Jarvis" | community | CC-BY-NC-SA-4.0 | shown at download |
| `alexa` | "Alexa" | community | CC-BY-NC-SA-4.0 | shown at download |
| `hey_mycroft` | "Hey Mycroft" | community | CC-BY-NC-SA-4.0 | shown at download |

**Default, clean-licence model.** `hey_fono` is a freshly-trained
Apache-2.0 classifier (Apache melspectrogram + Apache Google embedding +
Piper-synthetic positive samples + openly-licensed negatives). It carries
**no usage restriction** and is the only model eligible to be a default or
to be bundled in a release. The `hey_fono` artifact is **not yet
hosted**, and local always-on listening stays off until you enable it in
`[wakeword]`; in the meantime, the auto-served Wyoming wake path (see
below) uses the community `hey_jarvis` model as a temporary fetchable
default.

**Opt-in NonCommercial community models.** The upstream openWakeWord
phrases (`hey_jarvis`, `alexa`, `hey_mycroft`) are published under
**CC-BY-NC-SA-4.0** — Attribution + **NonCommercial** + ShareAlike. Per
the project's model-licensing policy they are **never a default and never
bundled in the shipped artifact**. They download only when you explicitly
pick one, and Fono **shows the NonCommercial licence notice** at that
point so the choice is informed — the notice does not block the download,
and nothing is recorded. `fono doctor` flags when a configured phrase is
a NonCommercial community model. Both default and community models are
SHA-256-verified on download.

**Custom phrases.** To train your own clean-licence phrase, generate
positive samples with [Piper](https://github.com/rhasspy/piper) synthetic
text-to-speech and mix in openly-licensed negative audio; the training
pipeline that produces a `.ort` classifier is provided separately. Drop
the resulting `<id>.ort` into the wake-word model cache and reference it
by id in `[[wakeword.phrases]]`. For a **private, non-shippable** custom
phrase you can additionally synthesize positives across the cloud TTS
providers you already have keys for (`CLOUD_TTS_PROVIDERS=openai,elevenlabs,
groq,openrouter`), which greatly widens voice diversity. This is gated
behind `CLOUD_TTS_ACCEPT_TERMS=1`, **never** permitted for the clean
`hey_fono` default, and stamps the output as a PRIVATE model — cloud audio
is proprietary and ToS-bound, so such a model must not be shipped. See
[calibration/wakeword/README.md](../calibration/wakeword/README.md).

**Wyoming and privacy.** Fono automatically serves its **local** detector
as a Wyoming wake `Detection` service whenever `[server.wyoming]` is
enabled — same as STT and TTS, with audio staying on the machine and
no extra switch. Opt-in only, it can instead delegate detection to an
external `wyoming-openwakeword` service (client direction, which
**streams idle mic audio over the LAN** and triggers a prominent
`fono doctor` warning). See
[home-assistant.md → Wake word](home-assistant.md#wake-word-hey-fono).

## Screen capture

Fono can capture screenshots to give agents and the voice assistant visual
context. Two modes are available: **automatic** (grabs the focused window
instantly) and **interactive** (opens the OS-native region picker).

A **privacy gate** blocks capture when the focused window belongs to a
known sensitive application (KeePassXC, Bitwarden, 1Password, GNOME
Keyring, Seahorse). Fono returns an error instead of leaking the screen
contents.

All screen-capture tools are **entirely optional runtime dependencies** —
Fono probes PATH at startup and builds a tool ladder from whichever subset
is installed, falling back gracefully when tools are absent. No tool is
required; the feature degrades to "unavailable" only when none are present.

| Tool | Distro package | Ladder rungs covered | Example install |
|------|---------------|----------------------|-----------------|
| `scrot` | `scrot` (Debian/Ubuntu/Fedora/Arch) | X11 auto (rung 1), X11 interactive (rung 1) | `sudo apt install scrot` |
| `maim` | `maim` (Debian/Ubuntu/Fedora/Arch) | X11 auto (rung 2), X11 interactive (rung 2) | `sudo apt install maim` |
| `xdotool` | `xdotool` (Debian/Ubuntu/Fedora/Arch) | Required helper for `maim` focused-window mode | `sudo apt install xdotool` |
| `grim` | `grim` (Debian/Ubuntu/Fedora/Arch) | Wayland interactive (rung 1, paired with `slurp`) | `sudo apt install grim` |
| `slurp` | `slurp` (Debian/Ubuntu/Fedora/Arch) | Wayland interactive region picker (paired with `grim`) | `sudo apt install slurp` |
| `spectacle` | `kde-spectacle` / `spectacle` (Debian/Ubuntu/Fedora/Arch) | Wayland auto (rung 3), Wayland interactive (rung 3) | `sudo apt install kde-spectacle` |
| `gnome-screenshot` | `gnome-screenshot` (Debian/Ubuntu/Fedora/Arch) | All ladders (last resort, rung 4) | `sudo apt install gnome-screenshot` |
| `import` (ImageMagick) | `imagemagick` / `ImageMagick` (Debian/Ubuntu/Arch/Fedora) | Wayland auto (rung 2, Xwayland only when `DISPLAY` set); X11 auto (rung 3), X11 interactive (rung 3) | `sudo apt install imagemagick` |

Recommended minimal install per desktop:

```bash
# Wayland / wlroots (sway, Hyprland)
sudo apt install grim slurp

# X11
sudo apt install scrot

# KDE (Wayland or X11)
sudo apt install kde-spectacle

# GNOME
sudo apt install gnome-screenshot
```

No configuration is needed; `fono doctor` shows which tools are
available and which rung is active.

## Adding a new backend

Implement the `fono_stt::SpeechToText` or `fono_polish::TextCleanup` async
trait, register the factory in `crates/fono-{stt,polish}/src/registry.rs`,
then expose the new variant in `fono_core::config::{SttBackend,PolishBackend}`.
See `CONTRIBUTING.md` for full coding guidelines.
