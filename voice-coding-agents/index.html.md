<!-- https://fono.page/voice-coding-agents/ -->

> Claude Code, Codex, OpenCode and other coding agents speak to you and hear your answer over MCP, and take jobs you give by voice over ACP. Free, open source.

# Talk with your coding agents.

Your coding agent tells you out loud when it's done or stuck, asks its questions by voice, and hears your answer. You can also give it a job by voice and hear its report. **Fono connects itself to Claude Code, Codex, OpenCode, Cursor, Gemini CLI, Goose, Forge and Crush.**

curl -fsSL https://fono.page/install | sh

[Coding agents guide](https://github.com/bogdanr/fono/blob/main/docs/coding-agents.md)

- Voice tools over MCP
- Hands work to agents over ACP
- Nothing to paste into each project
- Speech recognition on your computer
- GPL-3.0, no account

## How it works

1. **Fono connects your agents** — When Fono starts, it adds its voice tools to every coding agent it finds on your computer and shows one notification naming them.
2. **Start the agent as usual** — The next session has the tools and the instructions for using them: say a short summary each turn, and keep paths, code and lists on screen.
3. **Answer out loud** — In Conversation mode, when the agent asks something, the recording panel appears. Fono waits for 10 seconds of silence before it decides you're done, then gives the agent your answer as text.

## The voice tools

Fono has a Model Context Protocol (MCP) server built in. **Each agent session starts its own copy from the same `fono` binary**, and the running Fono app makes the sessions take turns.

| Tool | What the agent can do with it |
|---|---|
| `fono.speak` | Say a short message and wait until it has been spoken. A progress update marked as a status is skipped while another agent is talking. |
| `fono.listen` | Ask a question out loud if it wants, then record until you stop talking and get back what you said as text. |
| `fono.confirm` | Read out a question with a few choices and listen for your answer, such as “A” or “B”. |
| `fono.screen` | Take a screenshot of the focused window, or of an area you select, so it can see what you mean. |
| `fono.summarize` | Turn a notification, chat message or alert into one or two spoken sentences, using Fono's assistant. |

The agent sees your screen only when it calls `fono.screen`, and only if its model reads images. When the focused window is a password manager such as KeePassXC, Bitwarden or 1Password, Fono refuses to capture it. Screenshots need a capture tool: grim and slurp on sway or Hyprland, Spectacle on KDE, gnome-screenshot on GNOME, or scrot on X11.

## You decide how much each agent talks

The tray has a Coding agents menu with one entry per agent. **A change reaches sessions that are already running on the agent's next turn**, so you never restart an agent to mute it.

| Setting | The agent speaks | The agent opens the microphone |
|---|---|---|
| Conversation | Yes | Yes, to ask you something |
| Speak only | Yes | No, questions stay on screen. New agents start here. |
| Muted | No | No |

```
# ~/.config/fono/config.toml, the same setting the tray writes
[mcp.agents.claude-code]
voice = "two-way" # two-way (Conversation) | one-way (Speak only) | muted
```

Muting Claude Code leaves Codex talking. To silence every agent at once, untick MCP under Servers in the tray, or run `fono use mcp-server off`; that also stops screen capture.

## Several agents, one voice at a time

Run agents in several terminals and Fono keeps them from talking over each other or over your answer.

### Agents take turns

An agent that asked a question keeps the floor until your answer is captured. After one agent speaks, a different agent waits until 60 seconds have passed in silence, which can look like a stalled agent.

### Background speech is ignored

Each answer is checked before it goes back to the agent. A radio, a TV, a side conversation or the agent's own question coming back through the microphone is dropped, and Fono listens again. After two rejections it returns what it heard.

### A voice for each program

Each program that connects gets its own voice, and keeps it across restarts, so you can tell two agents apart by ear.

### On a speaker in another room

Agent speech can play on a Nest Hub, a Cast speaker group, a UPnP receiver or an ESPHome voice satellite. Listening through a satellite needs a firmware change that ESPHome hasn't merged yet; without it Fono listens on your computer.

### No permission prompts in Claude Code

Fono adds one rule so Claude Code doesn't ask before each Fono tool call, and marks its tools read-only so plan mode doesn't ask either. To get the prompts back, untick Use Fono without asking in the tray.

### Your answers stay on your computer

Whisper transcribes what you say on your own computer unless you chose a cloud provider. If a cloud request fails, Fono redoes it with a local model that's already downloaded.

## Give an agent a job by voice

The other way round: press `F8` or say “Hey Fono”, and ask for something that needs files or programs. **Fono's assistant hands the job to a coding agent, which works in the background while you do something else.**

```
# said to the assistant
“Ask OpenCode why the build fails on the release branch.”
“Have the box agent check my email for invoices from March and tell me why they differ.”
“What did it find?” # the assistant reads the report back
“And April?” # continues the same agent session
```

### A spoken report when it's done

The assistant answers at once, so you aren't kept waiting. When the agent finishes, Fono says a short report, shows a notification and saves the agent's whole answer in the history. “Stop the agent” stops it.

### The agents you already use

OpenCode, Goose and Gemini CLI speak the Agent Client Protocol (ACP) themselves; Claude Code and Codex speak it through the ACP project's adapters. Every one that is installed is on. Say an agent's name to choose it; otherwise the default does the job.

### Several jobs at once

Each agent does one job at a time, and different agents can work at the same time. Follow-ups carry on the same agent session, so the agent keeps what it already read.

### On another machine or in a container

An agent is any command that speaks ACP, so put `ssh`, `sudo -u` or `podman exec` in front of it. `fono agent test` names the step that failed and what to do about it.

### It asks you nothing, and gets no extra rights

Fono answers every permission request the agent sends with no, because nobody is at a screen to answer it, and the report says what was refused. What the agent may do on its own stays in the agent's own settings.

### Only the voices you allow

A press of the assistant key always may hand work over. After the wake word, only voices you enrolled may, unless you allow any voice. A voice match is not a password, so decide what an agent may do on its own with that in mind.

```
$ fono agent list # the agents that can take work, and the default
$ fono agent on box --workdir /home/me/Work -- ssh -o BatchMode=yes box opencode acp
$ fono agent test box --prompt # start it, send a test job, explain any failure
```

Forge and Crush have no ACP mode, so they can talk to you but can't be handed work. The same switches are in the tray under Coding agents and in the Coding agents section of the settings page.

## Connect an agent again, or by hand

Fono connects each agent once. **If you remove it from an agent, it stays removed** until you run `fono agent-setup` for that agent.

```
$ fono agent-setup claude-code # or codex, opencode, goose, forge, crush, cursor, gemini
$ fono agent-setup --list # the agents Fono knows and their config files
$ fono use mcp-server off # silence every agent at once
```

`fono agent-setup` can also add the voice instructions to a project's `AGENTS.md` or `CLAUDE.md`, for an agent that ignores the ones the server sends. Other MCP clients, such as Cline, Continue or Windsurf, can run `fono mcp serve` as a stdio server. Because `fono.listen` waits while you talk, give the agent's MCP tool timeout at least 120 seconds; Fono sets 300 for Codex and Goose. The integration is an early preview, so tools and defaults can still change between releases.

## Questions

### Can I talk to Claude Code by voice?

Yes. Install Fono and it adds its voice tools to Claude Code when it starts. Claude Code then says a short summary each turn, and in Conversation mode it asks its questions out loud and hears your answer. Fono also stops Claude Code from asking permission before each of its tool calls.

### Can I give my coding agent a job by voice?

Yes. Press the assistant key and say, for example, “Ask OpenCode why the build fails.” Fono hands the job to the agent over the Agent Client Protocol (ACP), the agent works in the background, and Fono speaks a short report when it's done. It works with OpenCode, Goose, Gemini CLI, and Claude Code and Codex through their ACP adapters.

### What's the difference between MCP and ACP in Fono?

Over MCP the agent leads: it calls Fono's tools to speak to you and to hear your answer. Over ACP Fono leads: its assistant starts the agent, gives it the job you asked for and reads you its report. Fono does both, with the same agents.

### How do I add voice input to Codex, Cursor or Gemini CLI?

Fono connects them by itself when it starts, if their config folders exist. To connect one again, run fono agent-setup codex, fono agent-setup cursor or fono agent-setup gemini. Any other MCP client can run fono mcp serve as a stdio server.

### What is an MCP voice tool?

The Model Context Protocol (MCP) lets a coding agent call tools that another program provides. Fono's MCP server gives the agent tools to speak (fono.speak), to listen and get back what you said as text (fono.listen), to ask a question with a few choices (fono.confirm) and to take a screenshot (fono.screen).

### Does voice coding work on Linux?

Yes. Linux is where Fono is developed and used every day, on X11 and Wayland, and it runs Whisper on your own computer. macOS and Windows builds exist too; they are newer and less tested.

### Can several agents talk at the same time?

No. While Fono is running, agents take turns: an agent that asked a question keeps the floor until your answer is captured, and a different agent waits until 60 seconds have passed in silence. Status updates are skipped instead of queued.

### Does my voice go to the cloud?

Not with the default setup: Whisper turns your answer into text on your computer. The text then goes to the agent, which sends it to its own model provider, as it does with anything you type.

### Can the agent see my screen?

Only when it calls fono.screen, and only if its model reads images. Fono captures the focused window or an area you select, and refuses when the focused window is a password manager.

## More you can do with Fono

[Voice dictation for Linux: Press a key, speak, and Fono types into any app, on X11 and Wayland.](https://fono.page/linux-voice-dictation/) [Home Assistant voice: Local speech-to-text, voices, a wake word and an agent that controls your home.](https://fono.page/home-assistant/) [Fono compared: How Fono differs from other dictation and voice tools.](https://fono.page/compare/)

## Try it in a minute.

One command installs Fono, and it connects your agents when it starts. **If it's useful to you, a star on GitHub helps other people find it.**

curl -fsSL https://fono.page/install | sh

[Star on GitHub](https://github.com/bogdanr/fono)
