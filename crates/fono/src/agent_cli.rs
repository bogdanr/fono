// SPDX-License-Identifier: GPL-3.0-only
//! `fono agent` — turn coding agents on and off for the assistant, and check
//! that one works.
//!
//! The check is the same one the settings page's Test button runs: start the
//! agent, open a session where its jobs will run, optionally have it answer
//! one word, and close. Each step says what went wrong in terms of what to do
//! about it, so a person — or a coding agent setting Fono up — can fix the
//! command and run the check again.

use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use fono_assistant::acp_client::{AcpAgent, Stop, Update};
use fono_core::{Config, Paths};

use crate::agent_jobs::{self, Agent, Standing};

/// How long the one-word answer may take. It goes through the agent's model.
const PROMPT_WAIT: Duration = Duration::from_secs(120);

#[derive(Debug, clap::Subcommand)]
pub enum AgentCmd {
    /// List the coding agents the assistant can hand work to: which are on,
    /// which is the default, and how to install the rest.
    List,
    /// Switch an agent on, or change where it works. Agents Fono finds
    /// installed are on already. Any other name needs the command that starts
    /// it speaking ACP, after `--`.
    ///
    /// Example: `fono agent on opencode --workdir ~/Work --default`
    ///
    /// Example: `fono agent on box --workdir /home/me/Work -- ssh box opencode acp`
    On {
        /// Letters, digits, `-` and `_`. The assistant uses it to tell agents
        /// apart.
        name: String,
        /// Where new jobs start. Default: your home directory. For an agent
        /// on another machine, an absolute path on that machine.
        #[arg(long)]
        workdir: Option<String>,
        /// What to call it. Default: the known name, or `name`.
        #[arg(long)]
        label: Option<String>,
        /// Use it when a request names no agent.
        #[arg(long)]
        default: bool,
        /// The command that starts it speaking ACP on its standard input and
        /// output.
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Switch an agent off. A known agent stays off until switched on again;
    /// an agent with a command of your own is forgotten.
    Off { name: String },
    /// Check that an agent starts, opens a session and closes again.
    Test {
        name: String,
        /// Also have it answer one word. This goes through the agent's model.
        #[arg(long)]
        prompt: bool,
    },
}

pub async fn run(paths: &Paths, cmd: AgentCmd) -> Result<()> {
    match cmd {
        AgentCmd::List => {
            list(paths);
            Ok(())
        }
        AgentCmd::On { name, workdir, label, default, command } => {
            switch_on(paths, &name, workdir, label, default, command).await
        }
        AgentCmd::Off { name } => switch_off(paths, &name).await,
        AgentCmd::Test { name, prompt } => {
            let cfg = Config::load(&paths.config_file()).unwrap_or_default();
            let agent = find(&cfg, paths, &name)?;
            println!("Testing {}: {}", agent.name, agent.command.join(" "));
            let checked = check(&agent, prompt).await;
            for step in &checked.steps {
                println!("  ✓ {step}");
            }
            match checked.failed {
                None => {
                    println!("{} works.", agent.label);
                    Ok(())
                }
                Some(why) => {
                    println!("  ✗ {why}");
                    bail!("{} does not work yet", agent.label)
                }
            }
        }
    }
}

fn list(paths: &Paths) {
    let cfg = Config::load(&paths.config_file()).unwrap_or_default();
    let all = agent_jobs::shown(&cfg, paths);
    println!("Coding agents the assistant can hand work to:");
    for (i, l) in all.iter().enumerate() {
        let command = l.agent.command.join(" ");
        let (state, detail) = match l.standing {
            Standing::On => (
                if i == 0 { "on, default" } else { "on" },
                format!("{command}, works in {}", l.agent.workdir.display()),
            ),
            Standing::Off => ("off", command),
            Standing::Missing if l.install.is_empty() => {
                ("not installed", format!("`{}` not found", l.agent.command[0]))
            }
            Standing::Missing => ("not installed", l.install.clone()),
        };
        println!("  {:<12} {state:<14} {detail}", l.agent.name);
    }
    println!(
        "\nSay an agent's name to choose it (\"ask Goose to …\"); otherwise the default is used.\n\
         Each agent does one job at a time; different agents can work at once."
    );
}

async fn switch_on(
    paths: &Paths,
    name: &str,
    workdir: Option<String>,
    label: Option<String>,
    default: bool,
    command: Vec<String>,
) -> Result<()> {
    if !agent_jobs::valid_name(name) {
        bail!("`{name}` cannot be an agent name: use letters, digits, - and _ only");
    }
    let known = agent_jobs::known(paths).into_iter().find(|k| k.name == name);
    let mut cfg = Config::load(&paths.config_file()).unwrap_or_default();
    let at = cfg.delegate.iter().position(|e| e.name == name);
    let mut entry = at.map(|i| cfg.delegate.remove(i)).unwrap_or_default();
    if entry.command.is_empty() && command.is_empty() && known.is_none() {
        bail!(
            "`{name}` is not a known agent, so it needs its command after `--`, for example:\n  \
             fono agent on {name} -- ssh my-box opencode acp"
        );
    }
    name.clone_into(&mut entry.name);
    entry.enabled = true;
    if !command.is_empty() {
        entry.command = command;
    }
    if let Some(w) = workdir {
        entry.workdir = w;
    }
    if let Some(l) = label {
        entry.label = l;
    }
    let own_command = !entry.command.is_empty();
    // An entry that says nothing the registry does not is not needed, unless
    // it has to stand first to be the default.
    if default {
        cfg.delegate.insert(0, entry);
    } else if !entry.is_bare() {
        cfg.delegate.insert(at.unwrap_or(cfg.delegate.len()), entry);
    }
    cfg.save(&paths.config_file())?;
    println!("{name} is on. Check it with `fono agent test {name}`.");
    if let Some(k) = known.filter(|k| !k.installed && !own_command) {
        println!("Note: `{}` is not installed yet. {}", k.command[0], k.install);
    }
    if !cfg.speaker.anyone_agents {
        println!(
            "The assistant key may always hand it work. By the wake word, only a voice Fono \
             recognises may: enroll yours on the Speakers page."
        );
    }
    reload(paths).await;
    Ok(())
}

async fn switch_off(paths: &Paths, name: &str) -> Result<()> {
    let mut cfg = Config::load(&paths.config_file()).unwrap_or_default();
    let own = cfg.delegate.iter().any(|e| e.name == name && !e.command.is_empty());
    let known = agent_jobs::known(paths).iter().any(|k| k.name == name);
    if own && !known {
        cfg.delegate.retain(|e| e.name != name);
    } else if known || own {
        agent_jobs::switch(&mut cfg, name, false);
    } else {
        bail!("no agent called `{name}`; `fono agent list` shows them");
    }
    cfg.save(&paths.config_file())?;
    println!("{name} is off.");
    reload(paths).await;
    Ok(())
}

async fn reload(paths: &Paths) {
    let req = fono_ipc::Request::Reload;
    if fono_ipc::request_any(&paths.client_ipc_socket_candidates(), &req).await.is_err() {
        println!("(Fono is not running; this applies when it starts.)");
    }
}

/// The agent called `name`, whether it is on or not.
pub fn find(cfg: &Config, paths: &Paths, name: &str) -> Result<Agent> {
    agent_jobs::listed(cfg, paths)
        .into_iter()
        .find(|l| l.agent.name == name)
        .map(|l| l.agent)
        .ok_or_else(|| anyhow!("no agent called `{name}`; `fono agent list` shows them"))
}

/// What a check found: the steps that worked, and why the next one did not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checked {
    pub steps: Vec<String>,
    pub failed: Option<String>,
}

fn secs(since: Instant) -> String {
    format!("{:.1} s", since.elapsed().as_secs_f32())
}

/// Start `agent`, open a session, optionally have it answer one word, close.
///
/// Boxed so the command line and the settings page share one copy of it.
pub fn check(agent: &Agent, with_prompt: bool) -> futures::future::BoxFuture<'_, Checked> {
    Box::pin(checking(agent, with_prompt))
}

async fn checking(agent: &Agent, with_prompt: bool) -> Checked {
    let mut out = Checked::default();
    let started = Instant::now();
    let conn = match AcpAgent::spawn(&agent.command) {
        Ok(c) => c,
        Err(e) => {
            out.failed = Some(format!(
                "{e:#}. Is it installed, and on the PATH Fono runs with? `fono agent list` says \
                 how to install a known agent."
            ));
            return out;
        }
    };
    match conn.initialize().await {
        Ok(info) => out.steps.push(format!(
            "started and answered in {} ({} {})",
            secs(started),
            if info.name.is_empty() { "unnamed agent" } else { &info.name },
            info.version
        )),
        Err(e) => {
            out.failed = Some(format!(
                "it started but did not speak ACP: {e:#}. The command must print nothing but \
                 ACP messages on its standard output; run it by hand to see what it prints."
            ));
            conn.close().await;
            return out;
        }
    }
    let opened = Instant::now();
    let session = match conn.new_session(&agent.workdir).await {
        Ok(s) => {
            out.steps.push(format!(
                "opened a session in {} in {}",
                agent.workdir.display(),
                secs(opened)
            ));
            s
        }
        Err(e) => {
            out.failed = Some(format!(
                "it could not open a session in {}: {e:#}. The directory must be absolute and \
                 exist where the agent runs.",
                agent.workdir.display()
            ));
            conn.close().await;
            return out;
        }
    };
    if with_prompt {
        let asked = Instant::now();
        let mut text = String::new();
        let prompt = "Reply with the single word pong and nothing else. Do not use any tools.";
        let answer = tokio::time::timeout(
            PROMPT_WAIT,
            conn.prompt(&session, prompt, &mut |u| {
                if let Update::Text(t) = u {
                    text.push_str(&t);
                }
            }),
        )
        .await;
        match answer {
            Ok(Ok(Stop::EndTurn)) if text.to_lowercase().contains("pong") => {
                out.steps.push(format!("answered \"{}\" in {}", text.trim(), secs(asked)));
            }
            Ok(Ok(stop)) => {
                out.failed = Some(format!(
                    "it answered {:?} and stopped with {stop:?}, not \"pong\"",
                    text.trim()
                ));
            }
            Ok(Err(e)) => out.failed = Some(format!("it could not answer: {e:#}")),
            Err(_) => {
                conn.cancel(&session).await;
                out.failed = Some(format!("it did not answer within {PROMPT_WAIT:?}"));
            }
        }
    }
    // A check leaves nothing behind in the agent's own history.
    if let Err(e) = conn.delete_session(&session).await {
        tracing::debug!("agent check: could not delete the session: {e:#}");
    }
    conn.close().await;
    if out.failed.is_none() {
        out.steps.push("closed".to_owned());
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn agent(command: &[&str]) -> Agent {
        Agent {
            name: "t".into(),
            label: "T".into(),
            command: command.iter().map(|s| (*s).to_owned()).collect(),
            workdir: std::env::temp_dir(),
            open: String::new(),
        }
    }

    #[tokio::test]
    async fn a_missing_command_says_to_install_it() {
        let c = check(&agent(&["fono-no-such-agent"]), false).await;
        assert!(c.steps.is_empty());
        assert!(c.failed.unwrap().contains("Is it installed"));
    }

    #[tokio::test]
    async fn a_command_that_prints_something_else_says_so() {
        let c = check(&agent(&["sh", "-c", "echo hello; echo 'bad login' >&2"]), false).await;
        let why = c.failed.unwrap();
        assert!(why.contains("did not speak ACP") && why.contains("bad login"), "{why}");
    }

    #[tokio::test]
    async fn a_working_agent_passes_every_step() {
        let script = r#"
            while IFS= read -r line; do
              id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
              case "$line" in
                *'"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"Fake","version":"9"}}}\n' "$id" ;;
                *'"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"s"}}\n' "$id" ;;
                *'"session/prompt"'*)
                  printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Pong."}}}}\n'
                  printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
              esac
            done
        "#;
        let c = check(&agent(&["sh", "-c", script]), true).await;
        assert_eq!(c.failed, None);
        assert_eq!(c.steps.len(), 4, "{:?}", c.steps);
        assert!(c.steps[0].contains("Fake 9"));
        assert!(c.steps[2].starts_with("answered \"Pong.\""));
    }
}
