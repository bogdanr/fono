// SPDX-License-Identifier: GPL-3.0-only
//! Handing work to coding agents, and saying how it went.
//!
//! The assistant gets two tools: one hands a job to an agent, the other checks
//! on jobs or stops them. A job runs in the background over ACP
//! (`fono_assistant::acp_client`); the tool returns as soon as the agent has
//! accepted it, so the spoken turn ends at once. When the agent finishes, Fono
//! speaks a short report and files the agent's full answer in the conversation
//! history. Only the report reaches the assistant, and only when it asks: the
//! agent's files, tools and reasoning stay in the agent's own session.
//!
//! One process per agent, started on first use and stopped once it has been
//! idle for [`IDLE`]. See
//! `docs/decisions/0045-delegating-to-coding-agents-over-acp.md`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Result;
use fono_assistant::acp_client::{AcpAgent, Stop, Update};
use fono_assistant::{ToolCall, ToolOutcome};
use fono_core::{Config, Paths};
use futures::future::BoxFuture;
use serde_json::Value;
use tokio::sync::oneshot;
use tracing::{debug, info, warn};

/// The tool that hands a job over.
pub const HAND_OFF: &str = "hand_to_agent";
/// The tool that checks on jobs or stops them.
pub const JOBS: &str = "agent_jobs";

/// How long a turn waits for an agent to accept a job before saying it has
/// started anyway. Long enough to catch "not installed" and "needs a sign-in",
/// short enough that nobody is left waiting on a voice turn.
///
/// The turn never waits for the job itself. Saying "on it" as soon as the
/// agent has the job means that line always comes before the result; a turn
/// that waited for quick jobs said "on it" after a job that ended a moment
/// past the wait, with the result right behind it.
const SETUP_WAIT: Duration = Duration::from_secs(8);

/// How long an agent process with no job is kept before it is stopped.
pub const IDLE: Duration = Duration::from_secs(10 * 60);

/// Finished jobs kept for `agent_jobs status` and the tray.
const KEEP: usize = 10;

/// The most of an agent's answer kept while it works, to find its summary in.
/// The summary comes last, so a longer answer loses its beginning.
const MAX_ANSWER: usize = 8 * 1024;

/// The steps of a job named in the history; the rest are counted.
const MAX_STEPS: usize = 20;

/// The longest step kept in the history, in characters: room for a command
/// with its arguments and a path or two.
const MAX_STEP_CHARS: usize = 160;

/// The longest spoken summary, in characters.
const MAX_SPOKEN: usize = 400;

// ── Which agents ───────────────────────────────────────────────────────────

/// An agent the assistant may use, with everything needed to start it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    /// The key under `[delegate]`, which is also what the model names.
    pub name: String,
    pub label: String,
    pub command: Vec<String>,
    /// Where new jobs start. Absolute.
    pub workdir: PathBuf,
    /// The command that opens one of its sessions, `{id}` for the session
    /// id; empty when not known.
    pub open: String,
}

/// A registry agent that can be handed work, for the settings page and
/// `fono agent list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub name: String,
    pub label: String,
    pub command: Vec<String>,
    pub installed: bool,
    /// How to install the command, when it is a separate adapter.
    pub install: String,
    /// The command that opens one of its sessions, `{id}` for the session id.
    pub open: String,
}

/// A name the model, the config file and the settings page can all carry
/// without quoting: letters, digits, `-` and `_`.
#[must_use]
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Whether a command can be started, as asked of the system.
type Installed<'a> = &'a dyn Fn(&[String]) -> bool;

/// Every registry agent with an ACP command, and whether it is installed.
#[must_use]
pub fn known(paths: &Paths) -> Vec<Known> {
    known_with(paths, &installed)
}

fn known_with(paths: &Paths, installed: Installed<'_>) -> Vec<Known> {
    let registry = crate::agents::load_all(paths).unwrap_or_default();
    registry
        .into_iter()
        .filter(|e| !e.acp_command.is_empty())
        .map(|e| Known {
            label: e.label().to_owned(),
            installed: installed(&e.acp_command),
            command: e.acp_command,
            install: e.acp_install,
            open: e.acp_open,
            name: e.name,
        })
        .collect()
}

/// Where an agent stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// The assistant may hand it work.
    On,
    /// Switched off in `[[delegate]]`.
    Off,
    /// Its command is not installed here.
    Missing,
}

/// One agent as the tray, `fono doctor`, `fono agent list` and the settings
/// page show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub agent: Agent,
    pub standing: Standing,
    /// How to install its command, when that is a separate adapter.
    pub install: String,
    /// The user gave it its own command.
    pub own: bool,
}

/// Every agent that could be handed work: the `[[delegate]]` entries in their
/// order, then each registry agent with an ACP command that has no entry.
///
/// A registry agent needs no entry: installed means on. That is how MCP is
/// connected too — Fono uses what it finds, and the user switches off what
/// they do not want. An entry with no command that is not a registry agent
/// with one is skipped with a warning, as is a second entry of the same name.
#[must_use]
pub fn listed(cfg: &Config, paths: &Paths) -> Vec<Listed> {
    listed_with(cfg, paths, &installed)
}

fn listed_with(cfg: &Config, paths: &Paths, installed: Installed<'_>) -> Vec<Listed> {
    let mut out: Vec<Listed> = Vec::new();
    let known = known_with(paths, installed);
    for entry in &cfg.delegate {
        let name = &entry.name;
        if !valid_name(name) || out.iter().any(|l| l.agent.name == *name) {
            warn!("delegate: skipping agent {name:?}: a repeated name, or not letters, digits, - and _");
            continue;
        }
        let k = known.iter().find(|k| k.name == *name);
        let own = !entry.command.is_empty();
        let command = match (own, k) {
            (true, _) => entry.command.clone(),
            (false, Some(k)) => k.command.clone(),
            (false, None) => {
                warn!("delegate: skipping agent {name:?}: it has no command");
                continue;
            }
        };
        let standing = if !entry.enabled {
            Standing::Off
        } else if installed(&command) {
            Standing::On
        } else {
            Standing::Missing
        };
        let label = match (entry.label.is_empty(), k) {
            (false, _) => entry.label.clone(),
            (true, Some(k)) => k.label.clone(),
            (true, None) => name.clone(),
        };
        // A command of the user's own may run the agent elsewhere, where
        // this computer cannot open its sessions.
        let open = k.filter(|_| !own).map(|k| k.open.clone()).unwrap_or_default();
        let agent =
            Agent { name: name.clone(), label, command, workdir: workdir(&entry.workdir), open };
        out.push(Listed {
            agent,
            standing,
            install: k.map(|k| k.install.clone()).unwrap_or_default(),
            own,
        });
    }
    for k in known {
        if out.iter().any(|l| l.agent.name == k.name) {
            continue;
        }
        out.push(Listed {
            standing: if k.installed { Standing::On } else { Standing::Missing },
            agent: Agent {
                name: k.name,
                label: k.label,
                command: k.command,
                workdir: home(),
                open: k.open,
            },
            install: k.install,
            own: false,
        });
    }
    out
}

/// [`listed`], those on first, then those off, then those not installed; the
/// default stays first. For showing, not for choosing.
#[must_use]
pub fn shown(cfg: &Config, paths: &Paths) -> Vec<Listed> {
    let mut all = listed(cfg, paths);
    all.sort_by_key(|l| l.standing as u8);
    all
}

/// The agents the assistant may hand work to, the default first.
#[must_use]
pub fn configured(cfg: &Config, paths: &Paths) -> Vec<Agent> {
    listed(cfg, paths).into_iter().filter(|l| l.standing == Standing::On).map(|l| l.agent).collect()
}

/// Switch `name` on or off, writing as little into `[[delegate]]` as that
/// takes: a registry agent switched back on with nothing else set loses its
/// entry, because without one it is on.
pub fn switch(cfg: &mut Config, name: &str, on: bool) {
    if let Some(i) = cfg.delegate.iter().position(|e| e.name == name) {
        cfg.delegate[i].enabled = on;
        if cfg.delegate[i].is_bare() {
            cfg.delegate.remove(i);
        }
    } else if !on {
        cfg.delegate.push(fono_core::config::DelegateAgent {
            name: name.to_owned(),
            enabled: false,
            ..Default::default()
        });
    }
}

fn home() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

/// `~` is this computer's home; empty is the home directory itself.
pub(crate) fn workdir(raw: &str) -> PathBuf {
    let raw = raw.trim();
    if raw.is_empty() || raw == "~" {
        return home();
    }
    raw.strip_prefix("~/").map_or_else(|| PathBuf::from(raw), |rest| home().join(rest))
}

/// Whether `command` names something that can be started.
#[must_use]
pub fn installed(command: &[String]) -> bool {
    let Some(program) = command.first() else { return false };
    let program = Path::new(program);
    if program.components().count() > 1 {
        return program.is_file();
    }
    let Some(path) = std::env::var_os("PATH") else { return false };
    let suffixes: &[&str] = if cfg!(windows) { &["", ".exe", ".cmd", ".bat"] } else { &[""] };
    std::env::split_paths(&path).any(|dir| {
        suffixes.iter().any(|s| {
            let mut name = program.as_os_str().to_owned();
            name.push(s);
            dir.join(name).is_file()
        })
    })
}

// ── What the model is offered ──────────────────────────────────────────────

/// Whether `tool` is one of the two this module runs.
#[must_use]
pub fn is_ours(tool: &str) -> bool {
    tool == HAND_OFF || tool == JOBS
}

/// The two tools, as JSON text with `AGENTS` and `WHICH` to fill in. Text
/// rather than `json!`, which writes out code for every key.
const TOOLS: &str = r#"[
{"name":"hand_to_agent","description":"Have an agent do a job on this computer: run commands, change settings such as volume or brightness, take screenshots, work with files, code, email and programs. Takes seconds to minutes. Call it for anything that needs this computer and no other tool does; never say you can't, or that you will, without calling it. Answer what you know yourself.",
 "parameters":{"type":"object","properties":{
  "agent":{"type":"string","enum":AGENTS,"description":WHICH},
  "task":{"type":"string","description":"The job as a clear instruction, in the user's language, with anything from this conversation the agent needs. It cannot ask questions back."},
  "follow_up":{"type":"boolean","description":"true only when this continues the last job given to the same agent, so it keeps what it already found."}},
 "required":["agent","task"]}},
{"name":"agent_jobs","description":"Check on or stop jobs handed to agents. \"status\" says what is running and what finished jobs found; \"stop\" stops every running job.",
 "parameters":{"type":"object","properties":{"action":{"type":"string","enum":["status","stop"]}},"required":["action"]}}
]"#;

/// The two tools as `(name, description, parameters)`.
fn schemas(agents: &[Agent]) -> Vec<(String, String, Value)> {
    let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
    let which = agents
        .iter()
        .map(|a| format!("\"{}\" is {}", a.name, a.label))
        .collect::<Vec<_>>()
        .join("; ");
    let which = format!(
        "Which agent: {which}. Use \"{}\" unless the user names another.",
        names.first().copied().unwrap_or_default()
    );
    let text = TOOLS
        .replace("AGENTS", &serde_json::to_string(&names).unwrap_or_default())
        .replace("WHICH", &serde_json::to_string(&which).unwrap_or_default());
    let tools: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
    tools
        .into_iter()
        .map(|mut t| {
            let text = |key: &str| t[key].as_str().unwrap_or_default().to_owned();
            let (name, description) = (text("name"), text("description"));
            (name, description, t["parameters"].take())
        })
        .collect()
}

/// The two tools as OpenAI-style function descriptors. Depends on the
/// configuration alone, never on what is running, so the system prompt that
/// carries it stays byte-identical from turn to turn.
#[must_use]
pub fn descriptors(agents: &[Agent]) -> Vec<Value> {
    if agents.is_empty() {
        return Vec::new();
    }
    schemas(agents)
        .into_iter()
        .map(|(name, description, parameters)| {
            let mut function = serde_json::Map::new();
            function.insert("name".into(), name.into());
            function.insert("description".into(), description.into());
            function.insert("parameters".into(), parameters);
            let mut d = serde_json::Map::new();
            d.insert("type".into(), "function".into());
            d.insert("function".into(), function.into());
            Value::Object(d)
        })
        .collect()
}

/// The two tools as catalogue rows, so a model held to a grammar can still
/// write them.
#[must_use]
pub fn rows(agents: &[Agent]) -> Vec<fono_core::tool_catalog::ToolRow> {
    if agents.is_empty() {
        return Vec::new();
    }
    schemas(agents)
        .into_iter()
        .map(|(name, description, schema)| fono_core::tool_catalog::ToolRow {
            source: "fono".to_owned(),
            name,
            description,
            schema,
            schema_hash: String::new(),
            capability: fono_core::tool_catalog::Capability::Dangerous,
            verify_class: fono_core::tool_catalog::VerifyClass::None,
            readback_tool: None,
            available: true,
            enabled: true,
            user_touched: false,
            runs: 0,
            last_run: None,
        })
        .collect()
}

fn failed(summary: String) -> ToolOutcome {
    ToolOutcome { failed: true, ..ToolOutcome::worked(summary) }
}

/// Run one of the two tools for the model.
///
/// `refusal` is set when whoever is speaking may not use agents; it is the
/// whole answer then, for both tools — a job's results are theirs, not the
/// room's. `said` is what the user said this turn, passed on with the task.
pub async fn run_tool(
    agents: &[Agent],
    call: &ToolCall,
    refusal: Option<&str>,
    said: &str,
) -> ToolOutcome {
    if let Some(why) = refusal {
        return failed(why.to_owned());
    }
    let Some(jobs) = global() else {
        return failed("Handing work to agents is not available here.".to_owned());
    };
    let args: Value = serde_json::from_str(&call.arguments).unwrap_or(Value::Null);
    if call.name == JOBS {
        return match args["action"].as_str() {
            Some("stop") => ToolOutcome::worked(jobs.stop().await),
            _ => ToolOutcome::worked(jobs.status()),
        };
    }
    let wanted = args["agent"].as_str().unwrap_or_default();
    let agent = if wanted.is_empty() {
        agents.first()
    } else {
        agents.iter().find(|a| a.name == wanted || a.label.eq_ignore_ascii_case(wanted))
    };
    let Some(agent) = agent else {
        let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
        return failed(format!(
            "There is no agent called {wanted:?}; there is {}.",
            names.join(", ")
        ));
    };
    let task = args["task"].as_str().unwrap_or_default().trim();
    let task = if task.is_empty() { said.trim() } else { task };
    if task.is_empty() {
        return failed("Ask the user what the job is.".to_owned());
    }
    let follow_up = args["follow_up"].as_bool().unwrap_or(false);
    match jobs.start(agent.clone(), prompt(task, said), follow_up).await {
        Ok(note) => ToolOutcome::worked(note),
        Err(why) => failed(why),
    }
}

/// What the agent is sent: the task, the user's own words, and how to finish.
#[must_use]
pub fn prompt(task: &str, said: &str) -> String {
    let mut p = task.trim().to_owned();
    let said = said.trim();
    if !said.is_empty() && !p.contains(said) {
        let _ = write!(
            p,
            "\n\nThe user's own words, spoken to Fono, the voice assistant that passed this to \
             you: \"{said}\""
        );
    }
    p.push_str(
        "\n\nNobody is at a screen to answer questions, and any permission you ask for will be \
         refused: do what you can without them, and say what you could not do. When you finish, \
         end with one line that begins \"Summary:\" and gives the outcome in one short sentence, \
         in the language the user spoke, in plain words with no code, file paths or \
         formatting. Fono reads that line aloud.",
    );
    p
}

// ── The report ─────────────────────────────────────────────────────────────

/// How a job ended, for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The agent's key, under which the history files the job.
    pub agent: String,
    pub label: String,
    /// What to say aloud.
    pub spoken: String,
    /// For the history: the steps the agent took, one a line. Not its
    /// answer — what it ran says more about what happened, in far less space.
    pub steps: String,
    /// For the history: where the agent keeps the whole session, and how to
    /// open it. Empty when the job never had one.
    pub session: String,
    pub ok: bool,
    /// `false` when the user stopped the job: they already know.
    pub speak: bool,
}

/// Build the report for a job that ended with `outcome`, having written
/// `text` and been refused `refused`.
///
/// A job done is reported by its summary alone, in the user's language: the
/// user knows which agent they asked, and hearing its name first every time
/// was found tiresome. `named` puts the name in front, for when another
/// agent is also working and the two results could be mixed up.
#[must_use]
pub fn report(
    label: &str,
    outcome: &Result<Stop, String>,
    text: &str,
    refused: &[String],
    named: bool,
) -> Report {
    let summary = summary_of(text);
    let mut spoken = match outcome {
        Ok(Stop::EndTurn) if summary.is_empty() => format!("{label} is done."),
        Ok(Stop::EndTurn) if named => format!("{label}: {summary}"),
        Ok(Stop::EndTurn) => summary,
        Ok(Stop::Cancelled) => format!("{label} stopped."),
        Ok(Stop::Other(why)) => {
            format!("{label} stopped before finishing ({}). {summary}", why.replace('_', " "))
        }
        Err(why) => format!("{label} could not finish: {why}."),
    };
    if let Some(first) = refused.first() {
        let what = clip(first.trim(), 80);
        let what = if what.is_empty() { "something".to_owned() } else { what };
        let more = match refused.len() {
            1 => String::new(),
            2 => " and one more thing".to_owned(),
            n => format!(" and {} more things", n - 1),
        };
        let _ = write!(
            spoken,
            " It needed permission for {what}{more}, and Fono said no; allow that in {label}'s own \
             settings if you want it to."
        );
    }
    Report {
        agent: String::new(),
        label: label.to_owned(),
        spoken: spoken.trim().to_owned(),
        steps: String::new(),
        session: String::new(),
        ok: matches!(outcome, Ok(Stop::EndTurn)),
        speak: true,
    }
}

/// The part of an answer worth saying aloud: the paragraph that starts with
/// the last "Summary:", or failing that the last paragraph. Cleaned of
/// formatting and cut at a sentence.
#[must_use]
pub fn summary_of(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let marked = lines.iter().enumerate().rev().find_map(|(i, line)| {
        let t = line.trim_start_matches(|c: char| c.is_whitespace() || "*#>-_".contains(c));
        let rest = t.get(..7).filter(|h| h.eq_ignore_ascii_case("summary")).map(|_| &t[7..])?;
        let rest = rest.strip_prefix([':', '*', '_'])?;
        Some((i, rest.trim_start_matches([':', '*', '_', ' ', '\t'])))
    });
    let body = match marked {
        Some((i, first)) => {
            // The paragraph it starts. An agent that keeps writing after its
            // summary has started something else.
            let mut b = first.to_owned();
            for l in lines[i + 1..].iter().take_while(|l| !l.trim().is_empty()) {
                b.push(' ');
                b.push_str(l);
            }
            b
        }
        None => text
            .rsplit("\n\n")
            .map(str::trim)
            .find(|p| !p.is_empty())
            .unwrap_or_default()
            .to_owned(),
    };
    let clean = crate::speak_stream::sanitise_markdown(&body);
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    cut_at_sentence(&clean, MAX_SPOKEN)
}

fn cut_at_sentence(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let head: String = text.chars().take(max).collect();
    match head.rfind(['.', '!', '?']) {
        Some(end) if end > max / 3 => head[..=end].to_owned(),
        _ => format!("{}…", head.rsplit_once(' ').map_or(head.as_str(), |(a, _)| a)),
    }
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

fn short(e: &anyhow::Error) -> String {
    let one_line = format!("{e:#}").split_whitespace().collect::<Vec<_>>().join(" ");
    clip(&one_line, 240)
}

fn spell(d: Duration) -> String {
    let mins = d.as_secs() / 60;
    match mins {
        0 => "less than a minute".to_owned(),
        1 => "1 minute".to_owned(),
        2..=89 => format!("{mins} minutes"),
        _ => format!("{} hours", (mins + 30) / 60),
    }
}

// ── Steps ──────────────────────────────────────────────────────────────────

/// What an agent did on one job, step by step, for the history and the
/// daemon log: one line each, never their output, which can be large and
/// can hold secrets. The agent keeps everything in its own session.
#[derive(Default)]
struct Steps(Vec<Step>);

struct Step {
    id: String,
    title: String,
    ended: bool,
    /// How it ended, when that was not plainly done.
    mark: &'static str,
}

impl Steps {
    /// Note an update to a step. Returns its line once it has just ended.
    fn note(&mut self, id: String, title: &str, ok: Option<bool>) -> Option<String> {
        let at = match self.0.iter().position(|s| s.id == id) {
            Some(at) => at,
            // Enough for the history's twenty and a count of the rest.
            None if self.0.len() >= 10 * MAX_STEPS => return None,
            None => {
                let step = Step { id, title: String::new(), ended: false, mark: "" };
                self.0.push(step);
                self.0.len() - 1
            }
        };
        let step = &mut self.0[at];
        if !title.is_empty() {
            step.title = tidy(title);
        }
        if ok == Some(false) && step.mark.is_empty() {
            step.mark = " (failed)";
        }
        if ok.is_none() || std::mem::replace(&mut step.ended, true) {
            return None;
        }
        Some(format!("{}{}", step.title, step.mark))
    }

    /// The step Fono refused permission for.
    fn refuse(&mut self, id: String, title: &str) {
        self.note(id.clone(), title, None);
        if let Some(step) = self.0.iter_mut().find(|s| s.id == id) {
            step.mark = " (refused)";
        }
    }

    /// The steps for the history, one a line: the first [`MAX_STEPS`], then
    /// how many more.
    fn lines(&self) -> String {
        let mut out: Vec<String> = self
            .0
            .iter()
            .take(MAX_STEPS)
            .map(|s| format!("{}{}", if s.title.is_empty() { "a step" } else { &s.title }, s.mark))
            .collect();
        if self.0.len() > MAX_STEPS {
            out.push(format!("+{} more", self.0.len() - MAX_STEPS));
        }
        out.join("\n")
    }
}

/// The history's line saying where the agent keeps a job's session, and how
/// to open it when the registry says (`open`, `{id}` for the session id).
fn session_line(session: &str, open: &str) -> String {
    if open.is_empty() {
        format!("Session: {session}")
    } else {
        format!("Session: {session} (open it with: {})", open.replace("{id}", session))
    }
}

/// A step's title on one short line, with this computer's home shown as `~`.
fn tidy(title: &str) -> String {
    let one_line = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let home = format!("{}/", home().display());
    clip(&one_line.replace(&home, "~/"), MAX_STEP_CHARS)
}

// ── Jobs ───────────────────────────────────────────────────────────────────

/// Where a finished job is announced. The daemon speaks it and files it in
/// the history; tests collect it.
pub type Announce = Arc<dyn Fn(Report) -> BoxFuture<'static, ()> + Send + Sync>;

static GLOBAL: OnceLock<Jobs> = OnceLock::new();

/// Make `jobs` the one the assistant's tools use. The first call wins.
pub fn install(jobs: Jobs) {
    if GLOBAL.set(jobs).is_err() {
        debug!("delegate: jobs already installed");
    }
}

/// The jobs the assistant's tools use, once the daemon has installed them.
pub fn global() -> Option<&'static Jobs> {
    GLOBAL.get()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Working,
    Done,
    Failed,
    Stopped,
}

/// One job, as the tray and `agent_jobs status` see it.
pub struct Job {
    pub id: u64,
    pub agent: String,
    pub label: String,
    pub started: Instant,
    pub ended: Option<Instant>,
    pub state: JobState,
    /// The last step the agent reported.
    pub doing: String,
    /// What was said when it ended.
    pub spoken: String,
    /// The user asked for it to stop.
    stopped: bool,
    /// The connection and session it runs in, once it has one. Kept after it
    /// ends, so a follow-up can carry the session on.
    session: Option<(Arc<AcpAgent>, String, PathBuf)>,
}

/// One running agent process.
struct Link {
    name: String,
    command: Vec<String>,
    agent: Arc<AcpAgent>,
    /// The sessions this process has open.
    sessions: Vec<String>,
    idle_since: Instant,
}

// Short lists rather than maps throughout: there are a handful of agents and
// at most `KEEP` jobs.
#[derive(Default)]
struct Book {
    next: u64,
    jobs: Vec<Job>,
}

struct Inner {
    announce: Announce,
    links: tokio::sync::Mutex<Vec<Link>>,
    book: Mutex<Book>,
    setup_wait: Duration,
}

/// Every job handed to an agent since the daemon started, and the agent
/// processes running them. Cheap to clone.
#[derive(Clone)]
pub struct Jobs {
    inner: Arc<Inner>,
}

impl Jobs {
    #[must_use]
    pub fn new(announce: Announce) -> Self {
        Self::with_setup_wait(announce, SETUP_WAIT)
    }

    fn with_setup_wait(announce: Announce, setup_wait: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                announce,
                links: tokio::sync::Mutex::new(Vec::new()),
                book: Mutex::new(Book::default()),
                setup_wait,
            }),
        }
    }

    fn book(&self) -> std::sync::MutexGuard<'_, Book> {
        lock(&self.inner.book)
    }

    /// Hand `prompt` to `agent`. Returns once the agent has accepted it, or
    /// after a few seconds if it is slow to start; the job carries on and is
    /// announced when it ends. `Err` is a reason for the model to pass on.
    pub async fn start(
        &self,
        agent: Agent,
        prompt: String,
        follow_up: bool,
    ) -> Result<String, String> {
        let id = {
            let mut book = self.book();
            if let Some(j) =
                book.jobs.iter().find(|j| j.agent == agent.name && j.state == JobState::Working)
            {
                return Err(format!(
                    "{} is still working on the last job, started {} ago. Tell the user; they \
                     can wait for it or ask to stop it.",
                    j.label,
                    spell(j.started.elapsed())
                ));
            }
            book.next += 1;
            let id = book.next;
            book.jobs.push(Job {
                id,
                agent: agent.name.clone(),
                label: agent.label.clone(),
                started: Instant::now(),
                ended: None,
                state: JobState::Working,
                doing: "starting".to_owned(),
                spoken: String::new(),
                stopped: false,
                session: None,
            });
            while book.jobs.len() > KEEP {
                match book.jobs.iter().position(|j| j.state != JobState::Working) {
                    Some(i) => drop(book.jobs.remove(i)),
                    None => break,
                }
            }
            id
        };
        info!("delegate: job {id} for {} started", agent.name);
        let (ready_tx, ready_rx) = oneshot::channel();
        let label = agent.label.clone();
        tokio::spawn(run(Arc::clone(&self.inner), id, agent, prompt, follow_up, ready_tx));
        match tokio::time::timeout(self.inner.setup_wait, ready_rx).await {
            Ok(Ok(Err(why))) => {
                Err(format!("{label} could not start: {why}. Tell the user in one sentence."))
            }
            _ => Ok(format!(
                "{label} has the job. Say only that it is under way, in at most four words; Fono \
                 says the result when it is done."
            )),
        }
    }

    /// What is running and what the last jobs came to, for the model.
    #[must_use]
    pub fn status(&self) -> String {
        let mut lines = self.running();
        let book = self.book();
        for j in book.jobs.iter().rev().filter(|j| j.state != JobState::Working).take(3) {
            let ago = j.ended.map(|e| spell(e.elapsed())).unwrap_or_default();
            lines.push(format!("{} ended {ago} ago: {}", j.label, j.spoken));
        }
        drop(book);
        if lines.is_empty() {
            "No jobs have been handed to coding agents since Fono started.".to_owned()
        } else {
            lines.join("\n")
        }
    }

    /// The running jobs, one line each, for the tray and the status.
    #[must_use]
    pub fn running(&self) -> Vec<String> {
        self.book()
            .jobs
            .iter()
            .filter(|j| j.state == JobState::Working)
            .map(|j| {
                format!(
                    "{} — working, {}; last step: {}",
                    j.label,
                    spell(j.started.elapsed()),
                    j.doing
                )
            })
            .collect()
    }

    /// Stop every running job. Their reports are filed but not spoken: the
    /// user asked, and is told by whoever asked for them.
    pub async fn stop(&self) -> String {
        let mut to_stop = Vec::new();
        for j in &mut self.book().jobs {
            if let (JobState::Working, Some((agent, session, _))) = (j.state, &j.session) {
                j.stopped = true;
                to_stop.push((Arc::clone(agent), session.clone(), j.label.clone()));
            }
        }
        if to_stop.is_empty() {
            return "Nothing was running.".to_owned();
        }
        let mut labels = Vec::new();
        for (agent, session, label) in to_stop {
            agent.cancel(&session).await;
            labels.push(label);
        }
        format!("Asked {} to stop.", labels.join(" and "))
    }

    /// Stop agents that have had nothing to do for `idle`, and any that died.
    pub async fn tidy(&self, idle: Duration) {
        let busy: Vec<String> = self
            .book()
            .jobs
            .iter()
            .filter(|j| j.state == JobState::Working)
            .map(|j| j.agent.clone())
            .collect();
        let mut links = self.inner.links.lock().await;
        let mut kept = Vec::new();
        for link in links.drain(..) {
            if busy.contains(&link.name) || (link.idle_since.elapsed() < idle && link.agent.alive())
            {
                kept.push(link);
            } else {
                info!("delegate: stopping {}, idle", link.name);
                link.agent.close().await;
            }
        }
        *links = kept;
    }

    /// Stop every agent process. For daemon shutdown.
    pub async fn shutdown(&self) {
        let links: Vec<Link> = self.inner.links.lock().await.drain(..).collect();
        for link in links {
            link.agent.close().await;
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Start the agent if it is not running, and open the session the job runs in.
async fn connect(inner: &Inner, agent: &Agent, follow_up: bool) -> Result<(Arc<AcpAgent>, String)> {
    let mut links = inner.links.lock().await;
    if let Some(i) = links.iter().position(|l| l.name == agent.name) {
        if !links[i].agent.alive() || links[i].command != agent.command {
            links.swap_remove(i).agent.close().await;
        }
    }
    let i = if let Some(i) = links.iter().position(|l| l.name == agent.name) {
        i
    } else {
        let conn = Arc::new(AcpAgent::spawn(&agent.command)?);
        let info = conn.initialize().await?;
        info!("delegate: started {} ({} {})", agent.name, info.name, info.version);
        links.push(Link {
            name: agent.name.clone(),
            command: agent.command.clone(),
            agent: conn,
            sessions: Vec::new(),
            idle_since: Instant::now(),
        });
        links.len() - 1
    };
    let link = &mut links[i];
    let conn = Arc::clone(&link.agent);
    // The last job's session for this agent, wherever it ran.
    let previous = if follow_up {
        let book = lock(&inner.book);
        book.jobs.iter().rev().filter(|j| j.agent == agent.name).find_map(|j| {
            j.session.as_ref().map(|(_, session, cwd)| (session.clone(), cwd.clone()))
        })
    } else {
        None
    };
    let session = match previous {
        Some((session, _)) if link.sessions.contains(&session) => session,
        Some((session, cwd)) => match conn.resume_session(&session, &cwd).await {
            Ok(()) => session,
            Err(e) => {
                debug!("delegate: cannot carry on {session}, starting afresh: {e:#}");
                conn.new_session(&agent.workdir).await?
            }
        },
        None => conn.new_session(&agent.workdir).await?,
    };
    link.sessions.push(session.clone());
    link.idle_since = Instant::now();
    drop(links);
    Ok((conn, session))
}

async fn run(
    inner: Arc<Inner>,
    id: u64,
    agent: Agent,
    prompt: String,
    follow_up: bool,
    ready: oneshot::Sender<Result<(), String>>,
) {
    let (conn, session) = match connect(&inner, &agent, follow_up).await {
        Ok(opened) => opened,
        Err(e) => {
            let why = short(&e);
            warn!("delegate: job {id} for {} did not start: {why}", agent.name);
            let mut r = report(&agent.label, &Err(why.clone()), "", &[], true);
            r.agent.clone_from(&agent.name);
            end(&inner, id, JobState::Failed, &r.spoken);
            // The turn that asked already gave up waiting: tell the user now.
            if ready.send(Err(why)).is_err() {
                (inner.announce)(r).await;
            }
            return;
        }
    };
    let _ = ready.send(Ok(()));
    if let Some(j) = lock(&inner.book).jobs.iter_mut().find(|j| j.id == id) {
        j.session = Some((Arc::clone(&conn), session.clone(), agent.workdir.clone()));
    }

    let mut text = String::new();
    let mut refused = Vec::new();
    let mut steps = Steps::default();
    let outcome = conn
        .prompt(&session, &prompt, &mut |update| match update {
            Update::Text(t) => {
                text.push_str(&t);
                if text.len() > MAX_ANSWER {
                    let mut cut = text.len() - MAX_ANSWER;
                    while !text.is_char_boundary(cut) {
                        cut += 1;
                    }
                    text.drain(..cut);
                }
            }
            Update::Step { id: step, title, ok } => {
                if let Some(j) = lock(&inner.book).jobs.iter_mut().find(|j| j.id == id) {
                    j.doing = clip(&title, 80);
                }
                if let Some(line) = steps.note(step, &title, ok) {
                    info!("delegate: job {id} for {}: {line}", agent.name);
                }
            }
            Update::Refused { id: step, title } => {
                steps.refuse(step, &title);
                refused.push(title);
            }
        })
        .await
        .map_err(|e| short(&e));

    if let Some(link) = inner.links.lock().await.iter_mut().find(|l| l.name == agent.name) {
        link.idle_since = Instant::now();
    }
    let stopped = lock(&inner.book).jobs.iter().any(|j| j.id == id && j.stopped);
    let others = lock(&inner.book)
        .jobs
        .iter()
        .any(|j| j.state == JobState::Working && j.agent != agent.name);
    let mut r = report(&agent.label, &outcome, &text, &refused, others);
    r.speak = !stopped;
    r.agent.clone_from(&agent.name);
    r.steps = steps.lines();
    r.session = session_line(&session, &agent.open);
    let state = match &outcome {
        _ if stopped => JobState::Stopped,
        Ok(Stop::Cancelled) => JobState::Stopped,
        Ok(_) => JobState::Done,
        Err(_) => JobState::Failed,
    };
    info!("delegate: job {id} for {} ended: {state:?}", agent.name);
    end(&inner, id, state, &r.spoken);
    (inner.announce)(r).await;
}

fn end(inner: &Inner, id: u64, state: JobState, spoken: &str) {
    if let Some(j) = lock(&inner.book).jobs.iter_mut().find(|j| j.id == id) {
        j.state = state;
        j.ended = Some(Instant::now());
        spoken.clone_into(&mut j.spoken);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn agent(name: &str, command: &[&str]) -> Agent {
        Agent {
            name: name.into(),
            label: name.to_uppercase(),
            command: command.iter().map(|s| (*s).to_owned()).collect(),
            workdir: std::env::temp_dir(),
            open: String::new(),
        }
    }

    // ── which agents ──

    #[test]
    fn names_the_model_and_the_page_can_carry() {
        for ok in ["opencode", "claude-code", "box_2"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", "my box", "a.b", "x\"y", &"a".repeat(41)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    /// OpenCode, Goose and ssh are installed; nothing else is.
    fn here(command: &[String]) -> bool {
        ["opencode", "goose", "ssh"].contains(&command[0].as_str())
    }

    fn entry(name: &str, command: &[&str], workdir: &str) -> fono_core::config::DelegateAgent {
        fono_core::config::DelegateAgent {
            name: name.into(),
            command: command.iter().map(|s| (*s).to_owned()).collect(),
            workdir: workdir.into(),
            ..Default::default()
        }
    }

    fn on(cfg: &Config, paths: &Paths) -> Vec<String> {
        listed_with(cfg, paths, &here)
            .into_iter()
            .filter(|l| l.standing == Standing::On)
            .map(|l| l.agent.name)
            .collect()
    }

    #[test]
    fn installed_agents_are_on_without_any_setting() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::rooted_at(dir.path());
        let cfg = Config::default();
        assert_eq!(on(&cfg, &paths), ["opencode", "goose"], "registry order");
        let all = listed_with(&cfg, &paths, &here);
        let claude = all.iter().find(|l| l.agent.name == "claude-code").unwrap();
        assert_eq!(claude.standing, Standing::Missing);
        assert!(claude.install.contains("claude-agent-acp"));
        assert!(all.iter().all(|l| l.agent.name != "forge"), "no ACP mode, not listed");
    }

    #[test]
    fn entries_come_first_and_can_switch_an_agent_off() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::rooted_at(dir.path());
        let delegate = vec![
            entry("box", &["ssh", "box", "opencode", "acp"], ""),
            entry("opencode", &[], "/srv/work"),
            // Forge has no ACP mode, and this entry names no command.
            entry("forge", &[], ""),
            entry("bad name", &["x"], ""),
            entry("box", &["a second box"], ""),
        ];
        let mut cfg = Config { delegate, ..Config::default() };
        assert_eq!(on(&cfg, &paths), ["box", "opencode", "goose"], "the first is the default");
        let all = listed_with(&cfg, &paths, &here);
        assert!(all[0].own && all[0].agent.command == ["ssh", "box", "opencode", "acp"]);
        assert_eq!(all[0].agent.label, "box");
        assert_eq!(all[0].agent.workdir, home());
        assert_eq!(all[1].agent.label, "OpenCode");
        assert_eq!(all[1].agent.workdir, PathBuf::from("/srv/work"));

        switch(&mut cfg, "goose", false);
        assert_eq!(on(&cfg, &paths), ["box", "opencode"]);
        let goose = listed_with(&cfg, &paths, &here).into_iter().find(|l| l.agent.name == "goose");
        assert_eq!(goose.unwrap().standing, Standing::Off);
        // Back on: the entry said nothing else, so it goes.
        switch(&mut cfg, "goose", true);
        assert!(cfg.delegate.iter().all(|e| e.name != "goose"));
        // An entry that says more stays, switched off.
        switch(&mut cfg, "opencode", false);
        assert_eq!(cfg.delegate[1].workdir, "/srv/work");
        assert!(!cfg.delegate[1].enabled);
        assert_eq!(on(&cfg, &paths), ["box", "goose"]);
    }

    #[test]
    fn an_entry_whose_command_is_missing_is_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::rooted_at(dir.path());
        let delegate = vec![entry("far", &["mosh", "far", "opencode", "acp"], "")];
        let cfg = Config { delegate, ..Config::default() };
        let all = listed_with(&cfg, &paths, &here);
        assert_eq!(all[0].standing, Standing::Missing);
        assert_eq!(on(&cfg, &paths), ["opencode", "goose"]);
    }

    #[test]
    fn a_tilde_is_this_computers_home() {
        assert_eq!(workdir("~/Work"), home().join("Work"));
        assert_eq!(workdir(" ~ "), home());
        assert_eq!(workdir("/abs"), PathBuf::from("/abs"));
    }

    #[test]
    fn the_registry_offers_agents_with_an_acp_mode_only() {
        let dir = tempfile::tempdir().unwrap();
        let names: Vec<String> =
            known(&Paths::rooted_at(dir.path())).into_iter().map(|k| k.name).collect();
        for has in ["opencode", "goose", "gemini", "claude-code", "codex"] {
            assert!(names.iter().any(|n| n == has), "{has} missing from {names:?}");
        }
        for lacks in ["forge", "crush"] {
            assert!(!names.iter().any(|n| n == lacks), "{lacks} has no ACP mode");
        }
    }

    #[cfg(unix)]
    #[test]
    fn installed_looks_on_the_path_and_at_paths() {
        assert!(installed(&["sh".to_owned()]));
        assert!(installed(&["/bin/sh".to_owned()]));
        assert!(!installed(&["fono-no-such-agent".to_owned()]));
        assert!(!installed(&[]));
    }

    // ── what the model sees ──

    #[test]
    fn the_tools_depend_on_the_configuration_alone() {
        let agents = [agent("opencode", &["x"]), agent("box", &["y"])];
        let a = serde_json::to_string(&descriptors(&agents)).unwrap();
        let b = serde_json::to_string(&descriptors(&agents)).unwrap();
        assert_eq!(a, b);
        let d = &descriptors(&agents)[0]["function"];
        assert_eq!(d["name"], HAND_OFF);
        assert_eq!(d["parameters"]["properties"]["agent"]["enum"], json!(["opencode", "box"]));
        assert!(d["parameters"]["properties"]["agent"]["description"]
            .as_str()
            .unwrap()
            .contains("Use \"opencode\""));
        assert!(descriptors(&[]).is_empty());
    }

    #[test]
    fn a_grammar_built_from_the_rows_lets_the_model_write_both_tools() {
        let agents = [agent("opencode", &["x"])];
        let g = fono_core::tool_grammar::build(
            &rows(&agents),
            &fono_core::tool_grammar::SlotValues::new(),
        )
        .expect("a grammar");
        assert!(g.contains(HAND_OFF) && g.contains(JOBS));
        assert!(g.contains("opencode"), "the agent names are a closed list");
    }

    #[test]
    fn the_prompt_carries_the_task_the_words_and_how_to_finish() {
        let p = prompt("Find why the invoices differ", "ask opencode why my invoices differ");
        assert!(p.starts_with("Find why the invoices differ"));
        assert!(p.contains("\"ask opencode why my invoices differ\""));
        assert!(p.contains("begins \"Summary:\""));
        // The words are not repeated when the task already is them.
        let q = prompt("fix the build", "fix the build");
        assert_eq!(q.matches("fix the build").count(), 1);
    }

    // ── the report ──

    #[test]
    fn the_summary_line_is_what_is_spoken() {
        let text = "I looked at three files.\n\n```rust\nfn x() {}\n```\n\n**Summary:** The build \
                    failed because `serde` was missing. I added it and the tests pass.";
        assert_eq!(
            summary_of(text),
            "The build failed because serde was missing. I added it and the tests pass."
        );
        let plain =
            "Working…\nsummary: two invoices were billed twice\nin March.\n\nAnything else?";
        assert_eq!(summary_of(plain), "two invoices were billed twice in March.");
        // A word that merely starts with "summary" is not the marker.
        assert_eq!(summary_of("first\n\nsummarywise fine"), "summarywise fine");
    }

    #[test]
    fn without_a_summary_line_the_last_paragraph_is_spoken() {
        assert_eq!(summary_of("Step one.\n\nAll **done** now.\n\n"), "All done now.");
        assert_eq!(summary_of(""), "");
    }

    #[test]
    fn a_long_summary_is_cut_at_a_sentence() {
        let long = format!("Summary: {}", "A fairly long sentence here. ".repeat(30));
        let s = summary_of(&long);
        assert!(s.ends_with("here.") && s.chars().count() <= MAX_SPOKEN, "{s}");
        let one = format!("Summary: {}", "word ".repeat(200));
        let s = summary_of(&one);
        assert!(s.ends_with('…') && s.chars().count() <= MAX_SPOKEN + 1, "{s}");
    }

    #[test]
    fn each_ending_is_reported_in_words() {
        let done = report("OpenCode", &Ok(Stop::EndTurn), "Summary: Fixed it.", &[], false);
        assert_eq!(done.spoken, "Fixed it.");
        assert!(done.ok && done.speak);
        let named = report("OpenCode", &Ok(Stop::EndTurn), "Summary: Fixed it.", &[], true);
        assert_eq!(named.spoken, "OpenCode: Fixed it.", "while another agent works");
        let quiet = report("OpenCode", &Ok(Stop::EndTurn), "", &[], false);
        assert_eq!(quiet.spoken, "OpenCode is done.");
        let cut =
            report("Goose", &Ok(Stop::Other("max_tokens".into())), "Summary: Half.", &[], false);
        assert_eq!(cut.spoken, "Goose stopped before finishing (max tokens). Half.");
        assert!(!cut.ok);
        let broke = report("Goose", &Err("the agent closed the connection".into()), "", &[], false);
        assert_eq!(broke.spoken, "Goose could not finish: the agent closed the connection.");
        assert_eq!(report("Goose", &Ok(Stop::Cancelled), "x", &[], false).spoken, "Goose stopped.");
    }

    #[test]
    fn the_history_lists_each_step_once() {
        let mut steps = Steps::default();
        assert_eq!(steps.note("a".into(), "shell", None), None);
        assert_eq!(steps.note("a".into(), "echo   hello", None), None, "still running");
        assert_eq!(steps.note("a".into(), "", Some(true)).as_deref(), Some("echo hello"));
        assert_eq!(steps.note("a".into(), "", Some(true)), None, "logged once");
        let home = home().display().to_string();
        let read = format!("read {home}/notes.txt");
        assert_eq!(
            steps.note("b".into(), &read, Some(false)).as_deref(),
            Some("read ~/notes.txt (failed)")
        );
        steps.refuse("c".into(), "rm -rf build");
        assert_eq!(
            steps.note("c".into(), "", Some(false)).as_deref(),
            Some("rm -rf build (refused)")
        );
        assert_eq!(steps.lines(), "echo hello\nread ~/notes.txt (failed)\nrm -rf build (refused)");
        for i in 0..25 {
            steps.note(format!("x{i}"), "ls", Some(true));
        }
        let many = steps.lines();
        assert!(many.ends_with("\nls\n+8 more"), "{many}");
        assert_eq!(many.lines().count(), 21, "twenty shown, then the count");
        assert_eq!(Steps::default().lines(), "");
        let long = format!("grep -rn pattern {}", "x".repeat(200));
        let cut = Steps::default().note("l".into(), &long, Some(true)).unwrap();
        assert_eq!(cut.chars().count(), MAX_STEP_CHARS + 1, "cut, with an ellipsis: {cut}");
        assert_eq!(
            session_line("ses_1", "opencode --session {id}"),
            "Session: ses_1 (open it with: opencode --session ses_1)"
        );
        assert_eq!(session_line("s", ""), "Session: s");
    }

    #[test]
    fn a_refusal_is_reported_with_where_to_allow_it() {
        let r = report(
            "OpenCode",
            &Ok(Stop::EndTurn),
            "Summary: Could not delete the build folder.",
            &["rm -rf build".into(), "git push".into(), String::new()],
            false,
        );
        assert!(
            r.spoken.ends_with(
                "It needed permission for rm -rf build and 2 more things, and Fono said no; allow \
                 that in OpenCode's own settings if you want it to."
            ),
            "{}",
            r.spoken
        );
    }

    // ── jobs, against an agent written in sh ──

    /// An agent that answers the handshake and a session, then for each
    /// prompt says what `reply` says and ends its turn.
    #[cfg(unix)]
    fn script(reply: &str) -> Vec<String> {
        let body = format!(
            r#"
            while IFS= read -r line; do
              id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
              case "$line" in
                *'"initialize"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1}}}}\n' "$id" ;;
                *'"session/new"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"s1"}}}}\n' "$id" ;;
                *'"session/prompt"'*)
                  {reply}
                  printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$id" ;;
                *'"session/cancel"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"cancelled"}}}}\n' "$pid" ;;
              esac
              case "$line" in *'"session/prompt"'*) pid=$id ;; esac
            done
            "#
        );
        vec!["sh".into(), "-c".into(), body]
    }

    #[cfg(unix)]
    fn say(text: &str) -> String {
        format!(
            r#"printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"{text}"}}}}}}}}\n'"#
        )
    }

    fn collecting() -> (Announce, Arc<Mutex<Vec<Report>>>, Arc<tokio::sync::Notify>) {
        let seen: Arc<Mutex<Vec<Report>>> = Arc::default();
        let told = Arc::new(tokio::sync::Notify::new());
        let (s, t) = (Arc::clone(&seen), Arc::clone(&told));
        let announce: Announce = Arc::new(move |r| {
            lock(&s).push(r);
            t.notify_one();
            Box::pin(async {})
        });
        (announce, seen, told)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_job_is_accepted_at_once_and_announced_when_it_ends() {
        let (announce, seen, told) = collecting();
        let jobs = Jobs::new(announce);
        let a = agent("fake", &[]);
        let a = Agent { command: script(&say("Summary: All three tests pass.")), ..a };
        let note = jobs.start(a.clone(), "run the tests".into(), false).await.unwrap();
        assert!(note.contains("under way"), "{note}");
        tokio::time::timeout(Duration::from_secs(10), told.notified()).await.unwrap();
        let r = lock(&seen).pop().unwrap();
        assert_eq!(r.spoken, "All three tests pass.");
        assert!(r.ok && r.speak);
        assert!(jobs.status().contains("All three tests pass"), "{}", jobs.status());
        assert!(jobs.running().is_empty());
        // The process stays for the next job, until it has been idle.
        assert_eq!(jobs.inner.links.lock().await.len(), 1);
        jobs.tidy(Duration::ZERO).await;
        assert!(jobs.inner.links.lock().await.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_too_slow_to_start_is_announced_later() {
        let (announce, seen, told) = collecting();
        let jobs = Jobs::with_setup_wait(announce, Duration::from_millis(50));
        let slow = agent("slow", &["sh", "-c", "sleep 0.5; echo 'refused' >&2; exit 1"]);
        let note = jobs.start(slow, "x".into(), false).await.unwrap();
        assert!(note.contains("under way"));
        tokio::time::timeout(Duration::from_secs(5), told.notified()).await.unwrap();
        let r = lock(&seen).pop().unwrap();
        assert!(r.spoken.starts_with("SLOW could not finish:"), "{}", r.spoken);
        assert!(r.spoken.contains("refused"), "the agent's own words: {}", r.spoken);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn one_job_per_agent_and_a_stopped_job_is_not_spoken() {
        let (announce, seen, told) = collecting();
        let jobs = Jobs::new(announce);
        // Answers the prompt only when cancelled.
        let body = script("").pop().unwrap().replace(
            r#"printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;"#,
            ";;",
        );
        let a = Agent { command: vec!["sh".into(), "-c".into(), body], ..agent("busy", &[]) };
        jobs.start(a.clone(), "x".into(), false).await.unwrap();
        // Wait for the prompt to be in flight.
        for _ in 0..100 {
            if lock(&jobs.inner.book).jobs.iter().any(|j| j.session.is_some()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let again = jobs.start(a, "y".into(), false).await.unwrap_err();
        assert!(again.contains("still working on the last job"), "{again}");
        assert_eq!(jobs.running().len(), 1);
        assert_eq!(jobs.stop().await, "Asked BUSY to stop.");
        tokio::time::timeout(Duration::from_secs(5), told.notified()).await.unwrap();
        let r = lock(&seen).pop().unwrap();
        assert!(!r.speak, "the user asked for it");
        assert_eq!(jobs.book().jobs[0].state, JobState::Stopped);
        assert_eq!(jobs.stop().await, "Nothing was running.");
        jobs.shutdown().await;
    }

    /// A real agent does a job, Fono reports it, and a follow-up carries on
    /// the same session in a new agent process. `FONO_TEST_AGENT` is the
    /// command, `opencode acp` when unset:
    /// `FONO_TEST_AGENT="goose acp" cargo test -p fono --lib a_real_agent -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "starts a real coding agent and spends a few model calls"]
    async fn a_real_agent_does_a_job_and_remembers_it_for_a_follow_up() {
        let command = std::env::var("FONO_TEST_AGENT").unwrap_or_else(|_| "opencode acp".into());
        let (announce, seen, told) = collecting();
        let jobs = Jobs::new(announce);
        let a = Agent {
            command: command.split_whitespace().map(str::to_owned).collect(),
            ..agent("real", &[])
        };
        let started = Instant::now();
        let note = jobs
            .start(
                a.clone(),
                prompt(
                    "Remember the code word 'heron'. Run the shell command `echo heron` once, \
                     and use no other tool.",
                    "",
                ),
                false,
            )
            .await
            .unwrap();
        println!("[{:.1} s] {note}", started.elapsed().as_secs_f32());
        tokio::time::timeout(Duration::from_secs(180), told.notified()).await.unwrap();
        let first = lock(&seen).pop().unwrap();
        println!("[{:.1} s] {}", started.elapsed().as_secs_f32(), first.spoken);
        println!("history:\n{}\n{}", first.steps, first.session);
        assert!(first.ok, "{}", first.spoken);
        assert!(first.steps.contains("echo heron"), "{}", first.steps);
        assert!(first.session.starts_with("Session: "), "{}", first.session);
        // Stop the process, as an idle agent is stopped, so the follow-up has
        // to carry the session on in a new one.
        jobs.tidy(Duration::ZERO).await;
        assert!(jobs.inner.links.lock().await.is_empty());

        let again = Instant::now();
        jobs.start(
            a,
            prompt("What was the code word? Put it in the summary. Do not use any tools.", ""),
            true,
        )
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(180), told.notified()).await.unwrap();
        let second = lock(&seen).pop().unwrap();
        println!("[{:.1} s] {}", again.elapsed().as_secs_f32(), second.spoken);
        assert!(second.spoken.to_lowercase().contains("heron"), "{}", second.spoken);
        println!("status:\n{}", jobs.status());
        jobs.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_tool_refuses_for_the_voice_before_anything_starts() {
        let agents = [agent("opencode", &["fono-no-such-agent"])];
        let call = ToolCall {
            id: "1".into(),
            name: HAND_OFF.into(),
            arguments: r#"{"agent":"opencode","task":"x"}"#.into(),
        };
        let out = run_tool(&agents, &call, Some("Not done: nope."), "x").await;
        assert!(out.failed);
        assert_eq!(out.summary, "Not done: nope.");
    }
}
