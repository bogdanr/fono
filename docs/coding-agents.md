# Voice-driven coding agents

Fono ships an MCP server with three voice tools (`fono.speak`, `fono.listen`,
`fono.confirm`), so any MCP-capable coding agent such as Claude Code, Cursor, or
Forge can talk to you and hear your answers, keyboard optional. This page covers
the one-command setup and the manual config for each agent.

> **Early preview.** This integration is young: the protocol, the defaults, and
> the tool surface may still shift between releases. Re-running
> `fono agent-setup` after an upgrade is always safe.

## It connects itself

When the Fono daemon starts it looks for coding agents on your machine and adds
its MCP server to each one's own config file: Claude Code, Codex, OpenCode,
Goose, Forge, Crush, Cursor and Gemini CLI. An agent counts as installed when
its config directory exists. You get one notification naming the agents that
were connected; the next session you start in any of them has the voice tools.
There is no per-project file to edit: the server sends the agent its
instructions itself.

Each agent is connected once. If you later remove the `fono` entry from an
agent's config, Fono does not put it back; `fono agent-setup <agent>` does.
Nothing is connected while MCP is switched off (`fono use mcp-server off`).

Fono cannot edit a config it cannot rewrite safely (a `.jsonc` file, invalid
JSON or TOML, a Goose config with no `extensions:` section). It leaves the file
alone, logs why, and tries again at the next start.

Claude Code asks before each Fono tool call until you allow the tools; pick
"always allow" once, or run `fono agent-setup claude-code`, which adds the rule.

## How much voice each agent gets

The tray has a **Coding agents** submenu with one entry per connected agent:

| Setting | The agent speaks | The agent opens the microphone |
|---|---|---|
| **Conversation** (`two-way`) | yes | yes, to ask you something |
| **Speak only** (`one-way`, the default) | yes | no: questions stay on screen |
| **Muted** (`muted`) | no | no |

A change applies to sessions that are already running, on the agent's next
turn. You do not restart the agent to mute it, and you do not restart it to
bring the voice back. The setting is per agent, so muting Claude Code leaves
Codex talking.

To silence every agent at once, untick **MCP (local)** under **Servers** (or
`fono use mcp-server off`). That also applies at once, and also stops screen
capture through `fono.screen`.

The same settings live in `~/.config/fono/config.toml`:

```toml
[mcp.agents.claude-code]
voice = "two-way"     # two-way | one-way | muted
```

A server started without `--agent <name>` (an entry you wrote by hand, or a
program that is not a coding agent) is not governed by these settings and keeps
full two-way voice.

## Herdr shows who is talking

If your agents run inside [Herdr](https://herdr.dev), the agent that has the
voice is marked in Herdr's sidebar while it lasts: its name becomes `🔊 claude`
while it speaks and `🎤 claude` while it listens, and goes back to normal when
it stops. There is nothing to set up, and outside Herdr nothing happens.

Fono also reports a `voice` metadata token with the value `speaking` or
`listening`. Herdr shows it only if you add `$voice` to your own sidebar
layout (`ui.sidebar.agents.rows` in Herdr's `config.toml`).

## Manual setup (one command)

```sh
fono agent-setup forge   # or claude-code, codex, opencode, goose, crush, cursor, gemini
```

Use this to connect an agent again after removing it, or to also append the
voice instructions to a project's `AGENTS.md` / `CLAUDE.md` for an agent that
ignores the instructions the server sends. It does three idempotent steps:

| Step | Action |
|---|---|
| 0/3 Agent check | Verifies the agent's launcher is on `$PATH`. If missing **and** the registry has an `install_command` for it (e.g. `curl -fsSL https://forgecode.dev/cli \| sh` for Forge, `curl -fsSL https://claude.ai/install.sh | bash` for Claude Code), prompts before running the installer. Bails with manual-install instructions when no install command is registered (e.g. Cursor — a GUI editor). Skipped in `--dry-run` (prints what would happen). |
| 1/3 MCP server | Sets `mcp.enabled = true` in `~/.config/fono/config.toml`. No-op if already on. |
| 2/3 Agent config | Adds a `fono` MCP server that runs `fono mcp serve --agent <name>` to the agent's own config file, in that agent's format (JSON, TOML for Codex, YAML for Goose). Other entries are untouched, and so is a `fono` entry you wrote by hand. |
| 3/3 Voice preset | Appends the shared voice-mode system prompt to `AGENTS.md` / `CLAUDE.md` in the current directory. Guarded by a sentinel — running twice never double-injects. |

Running it again is always safe.

```
Setting up Fono voice integration for forge…

  [1/3] MCP server        fono use mcp-server on             ✓ already configured
  [2/3] Agent config      /home/you/.forge/.mcp.json         ✓ written
  [3/3] Voice preset      AGENTS.md                          ✓ written

Done. Start a voice session by launching `forge` the way you normally do.
```

**Flags:**

| Flag | Purpose |
|---|---|
| `--dry-run` | Preview all changes without writing anything. |
| `--project-dir <path>` | Override the directory for preset-file injection (default: `.`). |
| `--list` | Print all registered agents and exit (no agent name required). |

**List agents:**

```sh
fono agent-setup --list
```
```
AGENT          MCP CONFIG                   PRESET       COMMAND
forge          ~/.forge/.mcp.json           agents-md    forge
claude-code    ${CLAUDE_CONFIG_DIR:-~}/.claude.json claude-md    claude
cursor         ~/.cursor/mcp.json           none         cursor
codex          ${CODEX_HOME:-~/.codex}/config.toml agents-md    codex
gemini         ~/.gemini/settings.json      none         gemini
opencode       ${XDG_CONFIG_HOME:-~/.config}/opencode/opencode.json agents-md    opencode
goose          ${XDG_CONFIG_HOME:-~/.config}/goose/config.yaml agents-md    goose
crush          ${XDG_CONFIG_HOME:-~/.config}/crush/crush.json agents-md    crush
```

---

## The MCP tools

Fono's built-in MCP server (`fono mcp serve`) exposes your microphone and
speakers over the Model Context Protocol, so any MCP-capable coding agent can
use it for speech input and audio output. The tools are:

| Tool | Purpose |
|---|---|
| `fono.speak { text, importance? }` | Synthesise `text` and block until audio finishes. With `importance: "status"` the line is skipped when another agent is talking. |
| `fono.listen { prompt?, max_seconds? }` | Optionally speak `prompt`, then record until silence; returns transcript. |
| `fono.confirm { question, choices, timeout_seconds? }` | Speak question + choices, listen for a spoken A/B/C answer; returns matched choice or `timeout`. |
| `fono.summarize { message_text, sender_name?, chat_name?, silent?, … }` | Summarise an incoming notification (chat message, log, alert) into 1-2 spoken sentences via the configured `[assistant]` backend, then speak the summary (skipped with `silent: true`). Raw content is never read aloud verbatim. Failed requests are retried once on the same backend, then once on the first other backend with a usable key/model (cloud timeouts are short, local timeouts long). Returns the summary. |

The integration is **agent-agnostic**: every agent session starts its own
`fono mcp serve` process from the same binary. There is no per-agent code in Fono. Adding a new agent means adding a config
snippet — no Fono changes needed.

**One agent talks at a time.** While the Fono daemon runs, an agent session that
speaks or asks a question holds the floor until its call ends, so no other agent
speaks while the microphone is open for an answer. The session that spoke last can
speak again at once. Any other session waits until 60 seconds have passed with
nobody speaking; a `fono.speak` call marked `importance: "status"` is skipped
instead of waiting and returns `{"spoken": false, "reason": "floor_busy"}`. Without
the daemon there is no coordination and agents can overlap.

Each connecting agent is identified by its MCP `clientInfo.name`, so Fono can speak
with a **different voice per program** — the coding agent, a chat notifier, and a coach
each get a distinct, stable voice. Voices are picked automatically and addressed by
friendly positional labels (`Female 1`, `Male 2`); see
[configuration.md](configuration.md#per-program-voices) and `fono voices list`.

---

## Dictate-in, pipe-speak-out

Before or alongside the MCP server, you can use `fono speak stream` as a
pipe to give any tool a voice. It reads from stdin, sanitises markdown, sentence-splits
the text, and speaks each sentence through your configured TTS backend.

```sh
# Speak any command's output
echo "Hello there. This is sentence two." | fono speak stream

# Stream Forge's response audio as it writes
forge | fono speak stream

# Claude Code, Gemini, or any other CLI tool
claude | fono speak stream
gemini | fono speak stream
```

**Requirements:**

- A TTS backend must be configured: `fono use tts openai` (or `wyoming`, `piper`,
  `groq`, `cartesia`, `deepgram`). Without a backend the command exits with a clear
  error message.
- The daemon does **not** need to be running for `fono speak stream` — it is
  completely standalone.

**What the markdown sanitiser does:**

The sanitiser strips agent output before it reaches your ears:

- Fenced code blocks (` ``` `…` ``` `) → `"(code block elided)"`.
- `**bold**` / `__bold__` / `*em*` / `_em_` → plain text.
- ATX headings (`## …`) → drop the `#` prefix.
- `[text](url)` Markdown links → keep only `text`.
- Inline `` `code` `` → keep only `code`.
- URLs longer than 30 characters → `"a link"`.

**Backpressure:** at most 5 sentences are queued for synthesis at a time. When the
queue is full, stdin stalls until the synthesiser drains a slot, so a fast-writing
agent can never run arbitrarily far ahead of the listener.

**Cancellation:** Ctrl-C flushes the queue and exits cleanly.

---

## MCP server setup

### Enable the server

```sh
fono use mcp-server on
```

This sets `[mcp] enabled = true` in your config, which is the default. While the
flag is off, every Fono tool call returns at once without speaking, listening or
capturing the screen. A running server reads the flag on each call, so switching
it off silences agent sessions that are already open, and switching it on brings
them back.

### Latency expectations

- **`fono.speak`** — TTS synthesis: ~200 ms (local Piper/Wyoming) or ~400 ms (cloud
  OpenAI/Cartesia). Audio plays while the synthesis streams, so first audio is heard
  sooner.
- **`fono.listen`** — depends on your silence-detection settings
  (`auto_stop_silence_ms` in your config). Typical turn: 2–10 seconds.
- **`fono.confirm`** — speak + listen; roughly `fono.speak` latency + 3–5 s for the
  response.

Recommended: bump your agent's MCP tool timeout to at least 120 seconds so a long
dictation doesn't time out mid-sentence.

### What you see and hear during an MCP voice turn

When the coding agent calls `fono.listen`, `fono.speak`, or `fono.confirm`,
Fono provides three concurrent feedback channels so it never feels like
your microphone has been hijacked silently:

- **Fono overlay panel.** During `fono.listen` the same on-screen panel
  used by F7 dictation paints `Recording`, then `Pondering` once you
  stop talking, then disappears when the silence-watch state machine
  commits. The panel is scoped to the actual microphone-open phase —
  it does **not** appear during prompt TTS — so it lights up only
  when Fono is genuinely listening to you. If the daemon is already
  running, the daemon's overlay is used; otherwise `fono mcp serve`
  spawns its own panel.
- **Tray icon turns amber** for the entire duration of the
  interaction (`fono.listen` + `fono.speak` + `fono.confirm`).
  Amber is the same colour Fono uses while STT or polish is running
  during dictation — palette reuse is intentional; the overlay
  carries the precise sub-state ("RECORDING" / "IGNORED" /
  "CONFIRMING"). The previous tray state is restored when the call
  ends. Nested spans — e.g. `fono.listen` speaking its prompt
  before recording — keep the icon steady (no flicker).
- **Audio cue.** `fono.speak` and the prompt prelude of
  `fono.listen` are heard through your speakers as normal.

### Silence defaults

- **`fono.listen` silence default: 10 s.** The MCP listen loop uses
  a deliberately generous silence floor so the user can pause for
  thought without being cut off mid-sentence. Override via the
  user's existing `[audio].auto_stop_silence_ms`; the MCP listen
  path honours it when set, otherwise falls back to 10 s.
- **Default `max_seconds`: 45 s** per `fono.listen` call. Coupled
  with the multi-utterance loop (see below) this gives a responsive
  turn-taking budget without stranding the user.

### Relevance filter

`fono.listen` accepts an optional `context` argument describing the
kind of answer expected (e.g. `"asking the user for their favourite
colour"` or the question text itself). When `[mcp].relevance_filter`
is on (default `"heuristic"`), each captured utterance is scored;
clear background speech (radio, TV, side conversation, prompt-TTS
echo) is dropped, the overlay flashes the `Ignoring` state for
~700 ms, and the loop re-arms for a fresh capture. The loop bails
out after `[mcp].relevance_max_rejections` rejections (default `2`)
and returns the most recent transcript so the agent is never
stranded.

Modes:

| Mode | Behaviour |
|---|---|
| `"off"` | Filter disabled — every transcript is returned. |
| `"heuristic"` (default) | Length, filler-only, and prompt-echo rules only. Cheap, deterministic. |
| `"llm"` | Heuristic gate first, then the configured polish backend as a one-shot classifier. Hardcoded 1.5 s timeout; on timeout / parse failure the filter fails open and accepts the utterance. |

The `rejected_count` field in the tool reply surfaces how many
utterances the filter dropped before the returned one was accepted.

### Voice-mode system prompt

The canonical preset ships inside the binary. The MCP server sends it to the
agent as its `instructions` when a session starts, and `fono agent-setup` can
also append it to a project's `AGENTS.md` / `CLAUDE.md` (step 3/3,
sentinel-guarded so re-runs never double-inject). It is **identical for every
agent**. For the full text,
[read the shipped preset](../assets/agent-presets/voice.md). In short, it tells
the agent to:

- call `fono.speak` on every turn with a short conversational summary, and put
  the detail (paths, commands, lists) in the written chat reply;
- read the `voice` field of each `fono.speak` result (`two-way`, `one-way` or
  `muted`) and follow it: ask by voice only in `two-way`, put questions on
  screen in `one-way`, and keep calling `fono.speak` while muted so it notices
  when you unmute;
- in `two-way`, end each turn in one of three modes: read (nothing to ask, the
  default), listen (free-form answer via `fono.listen` with a `context` hint for
  the background-speech filter), or confirm (a bounded choice of up to ~4
  options via `fono.confirm`);
- open every spoken turn with a 1–2 second refocus cue, never end a spoken
  question without a capture call, and never take voice authorisation for
  destructive or irreversible actions;
- speak the user's language.

---

## Forge

Add to `~/.forge/.mcp.json`:

```json
{
  "mcpServers": {
    "fono": {
      "command": "fono",
      "args": ["mcp", "serve"],
      "transport": "stdio"
    }
  }
}
```

**Load the voice preset.** Copy `assets/agent-presets/voice.md` into your project's
`AGENTS.md` (or append it to the existing file). Forge reads `AGENTS.md`
automatically on every session. `fono agent-setup forge` does this for you.

**Audio-device note:** `fono.listen` and `fono.speak` are serialised in v1 — they will
not run simultaneously. Full-duplex is planned for v2.

**Privacy note:** if you use a cloud Forge backend, your voice transcripts will be sent
to the backend provider along with the rest of your session — the same trade-off as any
cloud dictation backend. See [what stays local and what leaves the machine](privacy.md).

---

## Claude Code

Add to `~/.claude.json` (Claude Code stores MCP servers in this single file at the
root of your home directory, alongside its other settings — `fono agent-setup`
merges in the `mcpServers.fono` entry without touching anything else):

```json
{
  "mcpServers": {
    "fono": {
      "command": "fono",
      "args": ["mcp", "serve"],
      "transport": "stdio"
    }
  }
}
```

**Load the voice preset:** copy `assets/agent-presets/voice.md` into your project's
`CLAUDE.md` (or append it). Claude Code reads `CLAUDE.md` at the start of each session.
`fono agent-setup claude-code` does this for you.

**Stop the permission prompts:** Claude Code asks before every MCP tool call
unless a rule allows it, which interrupts each spoken turn. Fono adds one rule
to `~/.claude/settings.json` that allows every tool of the Fono server, in all
projects (`fono agent-setup claude-code` adds it too):

```json
{
  "permissions": {
    "allow": ["mcp__fono"]
  }
}
```

Existing rules and settings are kept. Fono checks the rule each time the
daemon starts and puts it back if it is missing, so deleting the line by hand
does not last. To get the
prompts back, untick **Coding agents → Claude Code → Use Fono without asking**
in the tray; Fono then removes the rule and stops adding it. That sets
`ask_first = true` under `[mcp.agents.claude-code]` in `config.toml`.

Plan mode ignores allow rules and asks before any tool that is not read-only.
Fono marks all its tools read-only (`readOnlyHint`), since none changes your
files or settings, so they run in plan mode without asking too.

---

## Cursor

Go to **Settings → Features → MCP Servers → Add Server**. Set the command to
`fono mcp serve` with stdio transport.

Alternatively, add to `~/.cursor/mcp.json`:

```json
{
  "mcpServers": {
    "fono": {
      "command": "fono",
      "args": ["mcp", "serve"]
    }
  }
}
```

**Load the voice preset:** paste the contents of `assets/agent-presets/voice.md` into
your Cursor system-prompt settings (Settings → General → Rules for AI).

---

## Codex CLI

Codex keeps MCP servers in `$CODEX_HOME/config.toml` (default
`~/.codex/config.toml`) as TOML tables. Fono adds this one, leaving your
comments and other settings as they are:

```toml
[mcp_servers.fono]
command = "fono"
args = ["mcp", "serve", "--agent", "codex"]
# fono.listen and fono.confirm block while you speak
tool_timeout_sec = 300
```

---

## Gemini CLI

Add to `~/.gemini/settings.json` (Gemini CLI reads `mcpServers` from its main
settings file; `fono agent-setup` merges the entry in without touching the
other keys):

```json
{
  "mcpServers": {
    "fono": {
      "command": "fono",
      "args": ["mcp", "serve"]
    }
  }
}
```

Load the voice preset by passing it as a system instruction. See Gemini CLI docs for
the exact mechanism.

---

## Cline / Continue / Windsurf (VS Code extensions)

All three extensions support MCP servers. Configure via the extension's settings panel
(usually a JSON config or a GUI "Add MCP server" form). Point the command at
`fono mcp serve` with stdio transport.

Paste the contents of `assets/agent-presets/voice.md` into the extension's system
prompt field.

---

## Goose

Goose keeps its extensions in `~/.config/goose/config.yaml`. Fono adds a `fono`
entry under `extensions:`:

```yaml
extensions:
  fono:
    enabled: true
    type: stdio
    name: fono
    cmd: fono
    args:
    - mcp
    - serve
    - "--agent"
    - goose
    timeout: 300
```

Fono edits this file as text and only understands the block layout Goose itself
writes. A config with no `extensions:` section is left alone; run
`goose configure` once first.

## OpenCode and Crush

Both use a JSON file with an `mcp` object: `~/.config/opencode/opencode.json`
(`{"type": "local", "command": ["fono", "mcp", "serve", "--agent", "opencode"]}`)
and `~/.config/crush/crush.json`
(`{"type": "stdio", "command": "fono", "args": ["mcp", "serve", "--agent", "crush"]}`).
An `opencode.jsonc` file is not edited, because rewriting it would drop its
comments; add the entry by hand.

---

## Adding your own agent

Any MCP-capable CLI tool can be integrated by:

1. Adding the `fono mcp serve` entry to the tool's MCP config file.
2. Loading `assets/agent-presets/voice.md` as a system prompt (or prepending it to
   your prompt file).
3. Optionally adding an entry to `~/.config/fono/agents.toml` so
   `fono agent-setup my-agent` can configure it for you:

```toml
[[agent]]
name = "my-agent"
command = ["my-agent-cli"]
args    = []
mcp_config_path = "~/.config/my-agent/mcp.json"
preset_injection = "manual"   # cli-flag | config-file | agents-md | claude-md | manual
# Optional, for agents that ask before every tool call: a JSON settings file
# and the rules to add to its `permissions.allow` list.
# permissions_path  = "~/.config/my-agent/settings.json"
# permissions_allow = ["mcp__fono"]
```

PRs adding first-party entries for new agents are welcome — see `CONTRIBUTING.md`.

---

## Quick reference

```sh
# One-shot setup for a known agent
fono agent-setup forge
fono agent-setup claude-code

# Check MCP server status
fono doctor | grep -A 6 "Coding agents"
```

After `fono agent-setup` finishes, launch your agent the way you normally would
(`forge`, `claude`, etc.). Adding a new agent is a `~/.config/fono/agents.toml`
edit, not a Fono code change.
