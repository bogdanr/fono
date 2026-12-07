# Home Assistant

Fono gives Home Assistant speech-to-text, text-to-speech, a wake word and
a conversation agent that can control your home, over the
[Wyoming protocol](https://www.home-assistant.io/integrations/wyoming/)
on TCP `10300`. Use all of it or only the parts you want — local-first,
no cloud required.

There are two ways to run it:

- **The Home Assistant app** (recommended; Home Assistant OS or a
  Supervised install). One install, Home Assistant finds Fono by itself,
  and the settings page sits in the sidebar.
- **The Docker image** (`ghcr.io/bogdanr/fono`) for Home Assistant
  Container or Core, or to run Fono on a separate host. The image is
  multi-arch (`amd64` + `arm64`), so the same tag runs on an Intel/AMD
  mini-PC and on arm64 boards like the Raspberry Pi 5 or the NVIDIA Jetson
  Orin Nano.

> Looking for the native, non-Docker server install? See
> [install.md → Server mode](install.md#server-mode-wyoming-stt-tts-and-wake-word-host).

## The Home Assistant app (recommended)

1. In Home Assistant, go to **Settings → Apps → App store**.
2. Open the **⋮** menu (top right) → **Repositories**, and add
   `https://github.com/bogdanr/fono-hassio`.
3. Install **Fono** and start it.
4. Home Assistant finds Fono on its own: click **Add** on the Fono card under
   **Settings → Devices & services**.
5. In **Settings → Voice assistants**, open a voice assistant and choose
   Fono for speech-to-text, text-to-speech, the conversation agent, or all
   three.

Everything runs on your machine out of the box. The **Fono** panel in the
sidebar is where you add a cloud API key (Fono works out the provider and
sets itself up), try voices, pick languages and models, and read past
conversations. The app's **Configuration** tab has two options: an API
key to add, and **Languages** (for example `ro, en`, the one you use most
first). Left empty, the languages are read from Home Assistant's voice
assistants on first start.

On first start the app also sets up Home Assistant's **Model Context
Protocol Server** integration, if you don't have it, so the conversation
agent can control the devices you've exposed to Assist. Port `11434`
offers the OpenAI- and Ollama-compatible API to other devices on your
network; they need an API key created in the Fono panel.

The app runs the same Fono release binary and container start-up script
as the Docker image, so the rest of this page applies to it too, except
the Docker commands and the environment variables. Its own documentation
is in the
[fono-hassio](https://github.com/bogdanr/fono-hassio) repository.

## The Docker image

### docker compose

Grab [`packaging/container/compose.yaml`](../packaging/container/compose.yaml),
then:

```sh
docker compose up -d
```

### docker run

```sh
docker run -d --name fono \
  --restart unless-stopped \
  -p 10300:10300 \
  -v fono-data:/data \
  ghcr.io/bogdanr/fono:latest
```

The Wyoming endpoint answers on `10300` within a second of the first
start; the Whisper model and the voice pack download into the `/data`
volume in the background, and until they arrive a request that needs one
fails with "still downloading, try again in a minute". Models persist
across restarts because `/data` is a named volume.

## What you get out of the box

| Service | Default | Notes |
| --- | --- | --- |
| Speech-to-text | local Whisper `small` | on unless left out of `FONO_SERVICES` |
| Text-to-speech | local Supertonic | on whenever a TTS backend is set, unless left out of `FONO_SERVICES` |
| Wake word | the default wake phrase | on unless left out of `FONO_SERVICES` |
| Languages | `en` | comma-separated, e.g. `en,ro` |
| Listener | `0.0.0.0:10300` | the Wyoming/Home Assistant port |

No API keys; once the models have downloaded, everything runs on the box.

**Pick only what you need.** Home Assistant creates one entity per
service Fono offers. To use Fono for speech-to-text but keep Piper for
speech, set `FONO_SERVICES=asr`, or in `config.toml`:

```toml
[server.wyoming]
services = ["asr"]     # any of "asr", "tts", "wake", "handle"
```

Then reload the Wyoming entry in Home Assistant.

## Connect Home Assistant to the Docker image

The app is discovered by itself; for the Docker image:

1. In Home Assistant: **Settings → Devices & Services → Add Integration**.
2. Choose **Wyoming Protocol**.
3. Enter the container host's IP (or hostname) and port `10300`.
4. Open **Settings → Voice assistants**, edit (or create) a pipeline, and
   select **Fono** for **Speech-to-text**, **Text-to-speech**, the wake
   word or the conversation agent.

That's the whole integration — Wyoming support is built into Home
Assistant core, so there is nothing to install on the HA side.

> **mDNS note.** With Docker's default bridge network the container's
> mDNS advertisement does not cross onto your LAN, so add it by IP/port
> as above (this always works). If you want auto-discovery, run the
> container with `network_mode: host`.

## Wake word ("hey fono")

Fono has an optional always-on wake word that triggers dictation or the
assistant when you say a fixed phrase — no hotkey, no button. It is **off
by default**; enable it in `[wakeword]` (see
[configuration.md → `[wakeword]`](configuration.md#wakeword--always-on-wake-word)).
The built-in clean-licence phrase is **"hey fono"**; the matcher is
English-first and tied to whichever phrase model is loaded (it is not
free-form speech).

For Home Assistant, Fono's wake word works **the same way as its STT and
TTS**: whenever the `[server.wyoming]` listener is enabled, Fono
automatically advertises and serves its *own* local detector as a Wyoming
wake `Detection` service over that listener (TCP `10300`). There is **no
extra switch to flip** — turn the Wyoming server on and wake is offered
alongside STT and TTS. Home Assistant can then use Fono as a drop-in
wake-word provider for an Assist pipeline, and **the microphone audio
never leaves the Fono box** — the server *is* the detector. Until the
clean-licence "hey fono" model is published, the auto-served default
phrase is **"hey jarvis"** (a community openWakeWord model).

To connect it in Home Assistant, add the **Wyoming Protocol** integration
pointing at the Fono host's `10300` (the same endpoint that serves
STT/TTS) and select Fono as the wake-word provider in your Assist
pipeline.

> **Opt-in client direction (NOT default).** With `[wakeword].wyoming`
> enabled **and** a `uri` pointing at an external `wyoming-openwakeword`
> service, Fono instead delegates *its own* activation to that box.
>
> > ⚠️ **Privacy warning.** The client direction **streams idle
> > microphone audio over the LAN** to the external service and therefore
> > **breaks the "audio never leaves the machine while idle"
> > guarantee**. It is never a default, must be explicitly opted into, and
> > `fono doctor` prints a prominent warning whenever it is active. Prefer
> > the automatic server direction unless you have a specific reason to
> > centralise wake detection elsewhere.

## Use Fono's assistant as the conversation agent

When Fono's assistant is set up (`[assistant]`), the Wyoming listener
also offers it as a **conversation agent**. Home Assistant shows it as
**Fono** under **Settings → Voice assistants → Conversation agent**. Fono
then answers with its own model, prompt and tools. If Fono's tools
include Home Assistant (`[[assistant.tools.mcp]]`), Fono switches devices
itself and Home Assistant lists the agent as able to control the home.
Each Home Assistant conversation keeps its own short history.

Leave `handle` out of `[server.wyoming].services` to keep Home
Assistant's own agent. The next section covers the other way round:
Home Assistant's agent, with Fono providing only the model.

## Use Fono as a local LLM (Ollama conversation agent)

Beyond STT/TTS, Fono can also act as the **language model** behind Home
Assistant's Assist — controlling lights, scenes, and other exposed
entities — by serving its configured assistant over an Ollama-compatible
API (ADR 0036). Home Assistant's Ollama integration talks to Fono, the
model emits tool calls, and Home Assistant executes them against its own
entities.

1. Enable the LLM server on the Fono host:

   ```toml
   [server.llm]
   enabled = true
   bind    = "0.0.0.0"    # reachable from Home Assistant
   port    = 11434        # Ollama's default port
   ```

   (Or flip *Servers → Local LLM server* in the tray.) Make sure an
   `[assistant]` backend is configured — that's the model Fono serves.

2. In Home Assistant: **Settings → Devices & Services → Add Integration
   → Ollama**, and point it at `http://<fono-host>:11434`. Pick the model
   Fono advertises (run `fono doctor` on the host to see the served model
   id), then select it as the conversation agent for an Assist pipeline
   and expose the entities you want it to control.

**Realtime assistants still work here.** If your Fono `[assistant]` is a
realtime speech-to-speech model (e.g. Gemini Live) used for F8 voice,
the text API automatically serves the same provider's fast text model
(`gemini-flash-lite-latest` for Gemini, same key) so Home Assistant gets
a capable text model without you changing anything. Pin a different one
with `[server.llm].model` if you prefer. See
[configuration.md → Serve local inference](configuration.md#serve-local-inference-over-http-openai--ollama-api).

**Tool calls (device control).** For Home Assistant to control devices,
the model must emit tool calls that Home Assistant executes. The Ollama
`/api/chat` surface goes through Fono's own adapter for every backend,
cloud included: it hands Home Assistant's tools to the model and reads
the tool call out of the finished reply, so a reply that is offered
tools is not streamed. Clients of the **OpenAI** surface
(`/v1/chat/completions`) against a cloud `[assistant]` backend get the
provider's own tool calling, because those requests are forwarded to the
provider unchanged.

> **Security.** Like the Wyoming listener, the LLM server has no
> transport encryption. Access is gated by **inbound API keys**: with
> `auth = true` (the default), non-loopback callers must present a key
> as `Authorization: Bearer <key>`. Create one on the Fono host with
> `fono server keys create home-assistant` — the secret is printed once
> and stored only as a SHA-256 hash in `api_keys.sqlite`. Keys can also
> be managed from the web settings page. Keep the server on a trusted
> LAN or behind a reverse proxy / firewall when binding beyond loopback.
> Note that for a **cloud** `[assistant]` backend the OpenAI surface
> proxies to the provider with your stored key injected — an
> unauthenticated `0.0.0.0` instance is an open relay to your cloud
> account, so leave `auth` on and create a key before exposing it.
> (Upgrading from an older version? The removed `auth_token_ref` field
> is migrated into a named inbound key automatically; see
> [configuration.md → Inbound API keys](configuration.md#inbound-api-keys-for-the-llmstttts-api-and-web-ui).)

## GPU acceleration

The image bundles the Vulkan loader and Mesa drivers but runs on the CPU
by default, which works on every host. To transcribe on an Intel or AMD
GPU, give the container the host render node — in compose:

```yaml
    devices:
      - /dev/dri:/dev/dri
```

Leave this off on headless servers, VMs, NVIDIA-only hosts, and Docker
Desktop, where `/dev/dri` is absent and would stop the container from
starting (Fono falls back to CPU on its own). For **NVIDIA** (including
Jetson), install the NVIDIA Container Toolkit and use its runtime instead
of the `/dev/dri` mapping.

## Tuning (environment variables)

The entrypoint generates `/data/.config/fono/config.toml` on first start.
Set `FONO_CONTAINER_WRITE_CONFIG=always` to regenerate it from the
environment on **every** start, so editing your compose file and running
`docker compose up -d` re-applies changes.

| Variable | Default | Purpose |
| --- | --- | --- |
| `FONO_LANGUAGES` | `en` | recognised languages, comma-separated BCP-47 codes |
| `FONO_STT_MODEL` | `small` | `tiny`, `small`, `large-v3-turbo`, … (local Whisper) |
| `FONO_STT_BACKEND` | `local` | `local` or a cloud provider (see below) |
| `FONO_TTS_BACKEND` | `local` | `local` (Supertonic), a cloud provider, or `none` to disable TTS |
| `FONO_TTS_LOCAL_VOICE` | `0` | a Supertonic speaker, `0` to `9` |
| `FONO_SERVICES` | `asr,tts,wake,handle` | which services Home Assistant sees; leave one out to use another engine for it |
| `FONO_LLM_ENABLED` | `false` | serve the Ollama-compatible LLM API on `11434` (remote callers need an API key) |
| `FONO_WEB_ENABLED` | `false` | serve the web settings page on `10808` (remote callers need an API key) |
| `FONO_CONTAINER_WRITE_CONFIG` | `missing` | `always` regenerates config from env each start |

For Piper or Kokoro voices instead of Supertonic, set `engine = "piper"`
(or `"kokoro"`) under `[tts.local]` in `/data/.config/fono/config.toml`,
or pick the engine on the settings page; with
`FONO_CONTAINER_WRITE_CONFIG=always` that edit is overwritten at the next
start.

### Cloud backends (optional)

Cloud STT/TTS replaces the local engine. Set the backend and its API key;
the model/voice is chosen automatically. For example, Groq STT:

```yaml
    environment:
      FONO_STT_BACKEND: groq
      GROQ_API_KEY: "sk-..."
```

Supported STT/TTS backends include `groq`, `openai`, `deepgram`,
`gemini`, `elevenlabs`, `cartesia`, `speechmatics`, and `openrouter`.
Each reads its key from the matching `*_API_KEY` environment variable.
See [providers.md](providers.md) for the full matrix.

## Security

Wyoming v1 has no in-band authentication that Home Assistant sends, so
binding to `0.0.0.0` exposes inference to every host that can reach
TCP/10300. Keep the container on a trusted LAN and, if needed:

- publish the port only on a specific interface (`-p 192.168.1.5:10300:10300`), or
- block port 10300 at your firewall.

`[server.wyoming].auth_token_ref` is for Fono-to-Fono use only: when it is
set, remote peers must send the token, which other Fono daemons do and Home
Assistant cannot. Leave it empty if Home Assistant runs on another host.
A Home Assistant on the same host is still served, because loopback peers
without a token are admitted.

Audio and transcripts stay on the box with the default local backends;
cloud backends are strictly opt-in via the variables above.
