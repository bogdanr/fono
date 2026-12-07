# ADR 0045 — Handing work to coding agents over ACP

- **Status:** Accepted
- **Date:** 2026-12-07
- **Amended:** 2026-12-07 — installed agents are on without an entry (item 8);
  one alert per report, the tray shows running jobs (item 4)
- **Related:** [ADR 0022 — Binary size budget](0022-binary-size-budget.md),
  [ADR 0029 — Voice-triggered actions](0029-voice-triggered-actions.md),
  [ADR 0030 — Fono as MCP server for coding agents](0030-fono-as-mcp-server-for-coding-agents.md)

## Context

The assistant answers questions and controls devices. Users also want it to
do work that needs files and programs: fix a failing test, find why some
invoices differ, read email. Coding agents already do that work. ADR 0030 made
Fono a voice for agents the user drives; this is the inverse: Fono drives the
agent.

The Agent Client Protocol (ACP) is the common way to drive one. OpenCode,
Goose and Gemini CLI speak it; Claude Code and Codex speak it through adapters
the ACP project maintains (`claude-agent-acp`, `codex-acp`). Forge and Crush do
not. As observed on 2026-12-07, ACP's only stable transport is newline-delimited
JSON-RPC over a child process's standard input and output; an HTTP and
WebSocket transport is a draft, implemented by `goose serve` alone.

Goose's `oi-kit` crates implement an ACP client and much more. Built with the
`release-slim` profile, its example agent came to 4,545,888 B more than the
same program on crates Fono already links, against 1,242,448 B of headroom under
the 25 MiB budget. It also pins `llama-cpp-2` to a version that cannot link
beside Fono's.

## Decision

1. **An agent is a command that speaks ACP on stdin and stdout.** Nothing
   else. A registry agent's command is in `assets/agents.toml`
   (`acp_command`); any other `[[delegate]]` entry brings its own. The first
   entry is the default.
   An agent on another machine, under another user or in a container is the
   same thing with `ssh`, `sudo -u` or `podman exec` in front. There is no
   remote feature and no adapter feature.

2. **A hand-written client, no new crates.** `fono_assistant::acp_client`
   speaks protocol version 1 with `tokio` and `serde_json`. It declares no
   client capability: the agent reads, writes and runs with its own tools.

3. **Two tools for the assistant.** `hand_to_agent {agent, task, follow_up}`
   and `agent_jobs {action: status|stop}`. Their descriptors depend on the
   configuration alone, so the cached system prompt (ADR 0029, item 2) stays
   byte-identical while jobs run and whoever speaks. They are also rows in the
   grammar a local model is held to.

4. **Jobs run in the background.** The tool returns once the agent has
   accepted the job, or after 8 s if it is slow to start, and the model says
   in a few words that it is under way. It never waits for the job itself:
   waiting up to 8 s for quick jobs was tried, and a job that ended just past
   the wait was announced as under way when it was already done, with the
   result a second behind. Saying it is under way at once means that line
   always comes first. While a job runs the tray icon is a gear instead of a
   dot, in the same colour.

   When the job ends, Fono files it in the conversation history as a command
   and its result: the agent's steps, one a line (at most 20: a command, a
   file it read, and whether it failed or was refused), then its session id
   with the command that opens it, from the registry's `acp_open`; after
   that, what Fono said of it. Neither step output nor the agent's answer is
   kept: what it ran says more about what happened, in far less space, and
   the agent keeps everything in that session. The same step lines go to the
   daemon log as each step ends. Fono speaks the report once the assistant is
   idle and no coding
   agent is mid-sentence; it does not wait out the gap between MCP sessions
   (ADR 0030), and leaves their order as it was. A report that cannot be said
   — no voice set up, the assistant busy for 2 minutes — is shown as a
   notification instead; never both, and never spoken over a recording. The
   report is the line the agent was asked to end with (`Summary: …`, one
   sentence, in the user's language), or its last paragraph; no model
   rewrites it. The agent's name comes first only while another agent is
   also working: the user knows whom they asked, and hearing the name before
   every result was tiresome. The assistant's own history is not
   touched: it reads reports through `agent_jobs status` when asked. One job
   per agent at a time; one process per agent, stopped after 10 minutes with
   no job.

5. **Every permission request is refused.** Nobody is at a screen to answer,
   a voice cannot be verified on one word, and the protocol makes approval
   advisory anyway: the agent performs the operation and only promises to
   honour the answer. The report names what was refused and says to allow it
   in the agent's own settings, which is where what an agent may do without
   asking already lives. The limit on a headless machine is the agent's
   configuration and the OS user it runs as.

6. **Who may hand work over.** A press of the assistant key comes from whoever
   is at the keyboard, who could open a terminal anyway: it may do everything.
   The wake word and network satellites open the microphone to the room:
   there an enrolled voice may do what the user ticked for it (Tools, Agents),
   and every other voice what `[speaker].anyone_tools` and
   `[speaker].anyone_agents` allow. Defaults: anyone may use tools, as before;
   only an enrolled voice may use agents. The gate refuses the call, never
   hides the tool.

7. **Silence for delegated sessions.** Every agent Fono starts gets
   `FONO_DELEGATED=1` in its environment; `fono mcp serve` started under it
   treats the session as muted, so the agent does not talk over the report.
   OpenCode 2.4.5 and Goose 1.60.2 were observed passing the variable on to
   the MCP servers they start.

8. **Installed agents are on.** A registry agent whose ACP command is on
   the `PATH` may be handed work with no `[[delegate]]` entry, as Fono adds
   its voice tools to every agent it finds. An entry switches one off
   (`enabled = false`), sets where it works, or adds an agent of the user's
   own; the first agent on, entries before registry order, is the default.
   The tray, `fono doctor`, `fono agent list` and the settings page show
   each agent as on, default, off, or not installed with how to install it.
   The safety that matters is unchanged: by the wake word only a voice the
   user allowed may hand work over.

## Consequences

- Agents that do not speak ACP (Forge, Crush) cannot be handed work.
- Attaching to a session already open in a terminal is not possible: ACP has
  no way for two clients to share one session. A job can carry on the last
  job's session with `follow_up`, through `session/resume` or `session/load`.
- A voice match is identification, not authentication. A recording of an
  allowed voice can start a job; what that job can do is bounded by the
  agent's own settings.
- Moving to ACP version 2, and to the HTTP transport once it leaves draft,
  are separate changes.
- The spoken wrapper around a report is in English; the summary itself is in
  the language the user spoke.
