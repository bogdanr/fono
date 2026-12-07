// SPDX-License-Identifier: GPL-3.0-only
//! Minimal ACP (Agent Client Protocol) **client** — enough to hand a coding
//! agent a job and hear how it went.
//!
//! The inverse of `fono-mcp-server`. There a coding agent calls Fono's voice
//! tools; here Fono starts the agent, sends it a prompt, and reads back what
//! it wrote. See `docs/decisions/0045-delegating-to-coding-agents-over-acp.md`.
//!
//! ## One transport
//!
//! An agent is a command that speaks ACP on its standard input and output:
//! newline-delimited JSON-RPC, one message per line. That is the only
//! transport ACP has stabilised (observed 2026-12-07), and it is enough for
//! every case Fono has: `opencode acp`, an adapter such as `codex-acp`, or the
//! same command behind `ssh` or `sudo -u`. Nothing here knows which.
//!
//! ## What Fono offers the agent
//!
//! Nothing. The client declares no filesystem and no terminal capability, so
//! the agent reads, writes and runs with its own tools and under its own
//! settings. A permission request is refused, every time: nobody is at a
//! screen to answer it, and a voice cannot be asked to. What an agent may do
//! without asking is decided in the agent's own configuration.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

/// The ACP major version this client speaks.
pub const PROTOCOL_VERSION: u64 = 1;

/// Set in the environment of every agent Fono starts. `fono mcp serve` reads
/// it and stays silent, so an agent that also has Fono's voice tools does not
/// talk over the result Fono is about to speak.
pub const DELEGATED_ENV: &str = "FONO_DELEGATED";

/// How long the agent gets to answer a setup request. Starting a session
/// connects the agent's own MCP servers, which is why this is not shorter.
const SETUP_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a closed agent gets to exit before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(3);

/// The longest line read from an agent. One message is one line, and a line
/// this long is not a message Fono has a use for.
const MAX_LINE: usize = 8 * 1024 * 1024;

/// How much of the agent's standard error is kept, to say why it failed.
const STDERR_KEPT: usize = 2000;

/// An error the agent returned, with its JSON-RPC code.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message} (code {code})")]
pub struct AcpError {
    pub code: i64,
    pub message: String,
}

impl AcpError {
    /// The agent wants its user to sign in first.
    #[must_use]
    pub fn auth_required(&self) -> bool {
        self.code == -32000
    }
}

/// What the agent said about itself when the connection opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentInfo {
    pub name: String,
    pub version: String,
    /// `session/resume` is available: carry on a session without a replay.
    pub resume: bool,
    /// `session/load` is available: carry on a session, with a replay.
    pub load: bool,
    /// `session/delete` is available.
    pub delete: bool,
    /// How the agent says to sign in, in its own words.
    pub sign_in: Option<String>,
}

/// One thing the agent reported while it worked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// A piece of the agent's own message.
    Text(String),
    /// One of the agent's tool calls, as it stands after this update: what
    /// it does, and how it ended once it has — `Some(true)` done,
    /// `Some(false)` failed. The same `id` comes again as it progresses.
    Step { id: String, title: String, ok: Option<bool> },
    /// The agent asked permission for one of its tool calls and Fono
    /// refused: the call's id and title.
    Refused { id: String, title: String },
}

/// Why the agent stopped. Anything but `EndTurn` means the answer is partial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    EndTurn,
    Cancelled,
    /// A reason this client has no special case for, in the agent's words:
    /// `max_tokens`, `max_turn_requests`, `refusal`.
    Other(String),
}

// Short lists searched by key rather than hash maps: a connection has a
// handful of requests and sessions open at once, and each distinct map type
// costs the binary its own copy of the hashing code.
type Waiting = Vec<(u64, oneshot::Sender<Result<Value, AcpError>>)>;
type Sessions = Vec<(String, mpsc::UnboundedSender<Update>)>;

/// Take the entry for `key` out of a short list.
fn take<K: PartialEq, V>(list: &mut Vec<(K, V)>, key: &K) -> Option<V> {
    let i = list.iter().position(|(k, _)| k == key)?;
    Some(list.swap_remove(i).1)
}

type Writer = Box<dyn AsyncWrite + Send + Unpin>;

struct Shared {
    /// `None` once the connection is closed. Dropping the writer is what
    /// closes the pipe: tokio's `shutdown` on a child's stdin does not.
    out: tokio::sync::Mutex<Option<Writer>>,
    next_id: AtomicU64,
    waiting: Mutex<Waiting>,
    sessions: Mutex<Sessions>,
    stderr: Mutex<String>,
    /// The agent's standard error is still being read.
    stderr_open: std::sync::atomic::AtomicBool,
}

impl Shared {
    async fn send(&self, msg: &Value) -> Result<()> {
        let mut line = msg.to_string();
        line.push('\n');
        let mut guard = self.out.lock().await;
        let out = guard.as_mut().ok_or_else(|| anyhow!("the connection to the agent is closed"))?;
        out.write_all(line.as_bytes()).await.context("write to agent")?;
        let flushed = out.flush().await.context("write to agent");
        drop(guard);
        flushed
    }

    /// What the agent wrote to standard error, to explain a failure.
    ///
    /// An agent that fails usually says why and exits, and its output and
    /// its error stream close together. Waiting a moment for the error
    /// stream to finish is what makes the reason arrive with the failure
    /// rather than be lost to whichever pipe was read first.
    async fn stderr_tail(&self) -> String {
        for _ in 0..50 {
            if !self.stderr_open.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let tail = self.stderr.lock().map(|s| s.trim().to_string()).unwrap_or_default();
        if tail.is_empty() {
            String::new()
        } else {
            format!(": {tail}")
        }
    }
}

/// One running agent: a process, or any pair of pipes that speaks ACP.
///
/// Cheap to share. Several sessions can run on one agent at once; their
/// updates are routed by session id.
pub struct AcpAgent {
    shared: Arc<Shared>,
    child: Mutex<Option<tokio::process::Child>>,
    info: Mutex<AgentInfo>,
}

impl AcpAgent {
    /// Start `argv` and speak ACP to it.
    ///
    /// The process is killed when this value is dropped. Its standard error is
    /// read and kept only to explain a failure.
    pub fn spawn(argv: &[String]) -> Result<Self> {
        let (program, args) = argv.split_first().ok_or_else(|| anyhow!("the command is empty"))?;
        let mut child = tokio::process::Command::new(program)
            .args(args)
            .env(DELEGATED_ENV, "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("cannot start `{program}`"))?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("agent has no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("agent has no stdout"))?;
        let agent = Self::over(stdout, stdin);
        if let Some(stderr) = child.stderr.take() {
            let shared = Arc::clone(&agent.shared);
            shared.stderr_open.store(true, Ordering::Release);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::debug!(target: "fono.acp", "agent stderr: {line}");
                    if let Ok(mut kept) = shared.stderr.lock() {
                        kept.push_str(&line);
                        kept.push('\n');
                        if kept.len() > STDERR_KEPT {
                            let mut cut = kept.len() - STDERR_KEPT;
                            while !kept.is_char_boundary(cut) {
                                cut += 1;
                            }
                            kept.drain(..cut);
                        }
                    }
                }
                shared.stderr_open.store(false, Ordering::Release);
            });
        }
        if let Ok(mut slot) = agent.child.lock() {
            *slot = Some(child);
        }
        Ok(agent)
    }

    /// Speak ACP over an existing pair of pipes.
    pub fn over<R, W>(reader: R, writer: W) -> Self
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let shared = Arc::new(Shared {
            out: tokio::sync::Mutex::new(Some(Box::new(writer))),
            next_id: AtomicU64::new(0),
            waiting: Mutex::new(Vec::new()),
            sessions: Mutex::new(Vec::new()),
            stderr: Mutex::new(String::new()),
            stderr_open: std::sync::atomic::AtomicBool::new(false),
        });
        tokio::spawn(read_loop(Arc::clone(&shared), reader));
        Self { shared, child: Mutex::new(None), info: Mutex::new(AgentInfo::default()) }
    }

    /// Whether the agent is still there to talk to.
    pub fn alive(&self) -> bool {
        let Ok(mut slot) = self.child.lock() else { return false };
        slot.as_mut().is_none_or(|child| matches!(child.try_wait(), Ok(None)))
    }

    /// What the agent said about itself. Empty until [`Self::initialize`].
    pub fn info(&self) -> AgentInfo {
        self.info.lock().map(|i| i.clone()).unwrap_or_default()
    }

    /// Send one request and wait for its answer. Boxed so its state machine
    /// exists once rather than once per caller.
    fn request<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        wait: Option<Duration>,
    ) -> futures::future::BoxFuture<'a, Result<Value>> {
        Box::pin(self.requesting(method, params, wait))
    }

    async fn requesting(
        &self,
        method: &str,
        params: Value,
        wait: Option<Duration>,
    ) -> Result<Value> {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        if let Ok(mut w) = self.shared.waiting.lock() {
            w.push((id, tx));
        }
        let sent = self
            .shared
            .send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        let forget = || {
            if let Ok(mut w) = self.shared.waiting.lock() {
                take(&mut w, &id);
            }
        };
        if let Err(e) = sent {
            forget();
            return Err(anyhow!("{e:#}{}", self.shared.stderr_tail().await));
        }
        let answer = match wait {
            Some(limit) => {
                let Ok(a) = tokio::time::timeout(limit, rx).await else {
                    forget();
                    bail!("the agent did not answer `{method}` within {limit:?}");
                };
                a
            }
            None => rx.await,
        };
        match answer {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(e.into()),
            // The reader dropped the sender: the agent's output ended.
            Err(_) => bail!("the agent closed the connection{}", self.shared.stderr_tail().await),
        }
    }

    /// Open the connection. Must be called once, before anything else.
    pub async fn initialize(&self) -> Result<AgentInfo> {
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": {},
            "clientInfo": {"name": "fono", "title": "Fono", "version": env!("CARGO_PKG_VERSION")},
        });
        let r = self.request("initialize", params, Some(SETUP_TIMEOUT)).await?;
        let version = r.get("protocolVersion").and_then(Value::as_u64).unwrap_or(0);
        if version != PROTOCOL_VERSION {
            bail!("the agent speaks ACP version {version}; Fono speaks {PROTOCOL_VERSION}");
        }
        let caps = &r["agentCapabilities"];
        let session = &caps["sessionCapabilities"];
        let info = AgentInfo {
            name: text_at(&r["agentInfo"], "name"),
            version: text_at(&r["agentInfo"], "version"),
            resume: session.get("resume").is_some_and(|v| !v.is_null()),
            load: caps["loadSession"].as_bool().unwrap_or(false),
            delete: session.get("delete").is_some_and(|v| !v.is_null()),
            sign_in: r["authMethods"]
                .as_array()
                .and_then(|a| a.first())
                .map(|m| text_at(m, "description"))
                .filter(|d| !d.is_empty()),
        };
        if let Ok(mut slot) = self.info.lock() {
            slot.clone_from(&info);
        }
        Ok(info)
    }

    /// Say what the agent itself says to do when it wants a sign-in.
    fn explain(&self, e: anyhow::Error) -> anyhow::Error {
        match e.downcast_ref::<AcpError>() {
            Some(acp) if acp.auth_required() => {
                let how = self.info().sign_in.unwrap_or_else(|| "sign in to the agent".into());
                anyhow!("the agent needs you to sign in first: {how}")
            }
            _ => e,
        }
    }

    /// Start a session in `cwd`, which must be absolute. Returns its id.
    pub async fn new_session(&self, cwd: &Path) -> Result<String> {
        let params = json!({"cwd": cwd, "mcpServers": []});
        let r = self
            .request("session/new", params, Some(SETUP_TIMEOUT))
            .await
            .map_err(|e| self.explain(e))?;
        r.get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("the agent started a session without an id"))
    }

    /// Carry on an earlier session after the agent was restarted.
    ///
    /// Uses `session/resume` where the agent has it and `session/load`
    /// otherwise. A load replays the whole conversation; nothing listens for
    /// it, so none of it is spoken. Fails when the agent offers neither.
    pub async fn resume_session(&self, session: &str, cwd: &Path) -> Result<()> {
        let info = self.info();
        let method = if info.resume {
            "session/resume"
        } else if info.load {
            "session/load"
        } else {
            bail!("the agent cannot carry on an earlier session");
        };
        let params = json!({"sessionId": session, "cwd": cwd, "mcpServers": []});
        self.request(method, params, Some(SETUP_TIMEOUT)).await.map_err(|e| self.explain(e))?;
        Ok(())
    }

    /// Send one prompt and wait for the agent to finish.
    ///
    /// `on_update` is called for each thing the agent reports, in order. There
    /// is no time limit here: a job takes as long as it takes, and the caller
    /// stops one with [`Self::cancel`].
    pub async fn prompt(
        &self,
        session: &str,
        text: &str,
        on_update: &mut (dyn FnMut(Update) + Send),
    ) -> Result<Stop> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        if let Ok(mut s) = self.shared.sessions.lock() {
            s.retain(|(id, _)| id != session);
            s.push((session.to_owned(), tx));
        }
        let params = json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]});
        let request = self.request("session/prompt", params, None);
        tokio::pin!(request);
        let answer = loop {
            tokio::select! {
                biased;
                Some(update) = rx.recv() => on_update(update),
                answer = &mut request => break answer,
            }
        };
        // The reader handles lines in order, so every update the agent sent
        // before its answer is already queued.
        if let Ok(mut s) = self.shared.sessions.lock() {
            take(&mut s, &session.to_owned());
        }
        while let Ok(update) = rx.try_recv() {
            on_update(update);
        }
        let r = answer.map_err(|e| self.explain(e))?;
        Ok(match r.get("stopReason").and_then(Value::as_str) {
            Some("end_turn") => Stop::EndTurn,
            Some("cancelled") => Stop::Cancelled,
            other => Stop::Other(other.unwrap_or("unknown").to_owned()),
        })
    }

    /// Ask the agent to stop the prompt running in `session`. The prompt
    /// itself then returns [`Stop::Cancelled`].
    pub async fn cancel(&self, session: &str) {
        let msg =
            json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}});
        if let Err(e) = self.shared.send(&msg).await {
            tracing::debug!(target: "fono.acp", "cancel not sent: {e:#}");
        }
    }

    /// Remove a session from the agent's history, where the agent can.
    pub async fn delete_session(&self, session: &str) -> Result<()> {
        if !self.info().delete {
            return Ok(());
        }
        match self
            .request("session/delete", json!({"sessionId": session}), Some(SETUP_TIMEOUT))
            .await
        {
            Ok(_) => Ok(()),
            // Already gone is what was asked for.
            Err(e) if e.downcast_ref::<AcpError>().is_some_and(|a| a.code == -32002) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// End the connection: close the agent's input, give it a moment to exit,
    /// then kill it.
    pub async fn close(&self) {
        let out = self.shared.out.lock().await.take();
        if let Some(mut out) = out {
            let _ = out.shutdown().await;
        }
        let child = self.child.lock().ok().and_then(|mut slot| slot.take());
        if let Some(mut child) = child {
            if tokio::time::timeout(EXIT_GRACE, child.wait()).await.is_err() {
                let _ = child.kill().await;
            }
        }
    }
}

fn text_at(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// Read the agent's output until it ends, routing each line.
async fn read_loop<R: AsyncRead + Unpin>(shared: Arc<Shared>, reader: R) {
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();
    // Titles of the tool calls seen, so a refusal can name what was refused:
    // a permission request may carry only the call's id.
    let mut titles: Vec<(String, String)> = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if buf.len() > MAX_LINE {
            tracing::debug!(target: "fono.acp", "dropped a {} byte line from the agent", buf.len());
            continue;
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&buf) else {
            // Not ACP. An agent must not do this, and some do: a login banner
            // over ssh, a stray log line. It is not worth the job.
            tracing::debug!(target: "fono.acp", "ignored a line that is not JSON");
            continue;
        };
        let id = msg.get("id").filter(|v| !v.is_null());
        match (msg.get("method").and_then(Value::as_str), id) {
            (Some(method), Some(id)) => {
                let reply = answer_agent(&shared, method, &msg["params"], &titles);
                let reply = match reply {
                    Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                    Err((code, message)) => json!({
                        "jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message},
                    }),
                };
                if shared.send(&reply).await.is_err() {
                    break;
                }
            }
            (Some("session/update"), None) => {
                on_session_update(&shared, &msg["params"], &mut titles);
            }
            (Some(_), None) => {}
            (None, Some(id)) => {
                let Some(id) = id.as_u64() else { continue };
                let waiter = shared.waiting.lock().ok().and_then(|mut w| take(&mut w, &id));
                let Some(waiter) = waiter else { continue };
                let result = msg.get("error").map_or_else(
                    || Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                    |e| {
                        Err(AcpError {
                            code: e.get("code").and_then(Value::as_i64).unwrap_or(0),
                            message: text_at(e, "message"),
                        })
                    },
                );
                let _ = waiter.send(result);
            }
            (None, None) => {}
        }
    }
    // Nothing more will arrive. Dropping the senders wakes every caller with
    // "the agent closed the connection" instead of leaving it to wait forever.
    if let Ok(mut w) = shared.waiting.lock() {
        w.clear();
    }
    if let Ok(mut s) = shared.sessions.lock() {
        s.clear();
    }
}

fn deliver(shared: &Shared, session: &str, update: Update) {
    if let Ok(s) = shared.sessions.lock() {
        if let Some((_, tx)) = s.iter().find(|(id, _)| id == session) {
            let _ = tx.send(update);
        }
    }
}

fn on_session_update(shared: &Shared, params: &Value, titles: &mut Vec<(String, String)>) {
    let Some(session) = params.get("sessionId").and_then(Value::as_str) else { return };
    let update = &params["update"];
    match update.get("sessionUpdate").and_then(Value::as_str) {
        Some("agent_message_chunk") if update["content"]["type"] == "text" => {
            deliver(shared, session, Update::Text(text_at(&update["content"], "text")));
        }
        Some("tool_call" | "tool_call_update") => {
            let id = text_at(update, "toolCallId");
            let at = titles.iter().position(|(t, _)| *t == id);
            let title = match (step_title(update), at) {
                (Some(title), Some(i)) => {
                    title.clone_into(&mut titles[i].1);
                    title
                }
                (Some(title), None) => {
                    if titles.len() >= 64 {
                        titles.remove(0);
                    }
                    titles.push((id.clone(), title.clone()));
                    title
                }
                (None, Some(i)) => titles[i].1.clone(),
                (None, None) => String::new(),
            };
            let ok = match update.get("status").and_then(Value::as_str) {
                Some("completed") => Some(true),
                Some("failed") => Some(false),
                _ => None,
            };
            deliver(shared, session, Update::Step { id, title, ok });
        }
        _ => {}
    }
}

/// What a tool call does, as well as this update tells it; `None` when the
/// update only moves it along. A bare tool name such as OpenCode's "read" or
/// "shell" gets what it acts on: its command, or the first path it touches —
/// but not for a command, whose only path is the directory it runs in. A
/// path with no title says nothing: OpenCode ends a command with its status
/// and that directory alone.
fn step_title(update: &Value) -> Option<String> {
    let title = update.get("title").and_then(Value::as_str).filter(|t| !t.is_empty());
    let command = update["rawInput"]["command"].as_str();
    let Some(title) = title else { return command.map(str::to_owned) };
    if title.contains(char::is_whitespace) {
        return Some(title.to_owned());
    }
    let path = update["locations"][0]["path"].as_str().filter(|_| update["kind"] != "execute");
    Some(command.or(path).map_or_else(|| title.to_owned(), |what| format!("{title} {what}")))
}

/// Answer a request the agent made of Fono.
///
/// There is one Fono understands, and the answer is always no.
fn answer_agent(
    shared: &Shared,
    method: &str,
    params: &Value,
    titles: &[(String, String)],
) -> Result<Value, (i64, String)> {
    if method != "session/request_permission" {
        return Err((-32601, format!("Fono does not implement `{method}`")));
    }
    let call = &params["toolCall"];
    let title = call
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            let id = text_at(call, "toolCallId");
            titles.iter().rev().find(|(t, _)| *t == id).map(|(_, title)| title.clone())
        })
        .unwrap_or_default();
    if let Some(session) = params.get("sessionId").and_then(Value::as_str) {
        let id = text_at(call, "toolCallId");
        deliver(shared, session, Update::Refused { id, title });
    }
    let options = params["options"].as_array().map(Vec::as_slice).unwrap_or_default();
    let pick = |kind: &str| {
        options.iter().find(|o| o["kind"] == kind).and_then(|o| o.get("optionId")).cloned()
    };
    // `reject_once` first: a refusal Fono makes for one job should not be
    // remembered by the agent as its user's standing wish.
    let option = pick("reject_once").or_else(|| pick("reject_always"));
    Ok(option.map_or_else(
        || json!({"outcome": {"outcome": "cancelled"}}),
        |option| json!({"outcome": {"outcome": "selected", "optionId": option}}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{duplex, DuplexStream, ReadHalf, WriteHalf};

    /// The agent's side of a pair of pipes, driven by hand in each test.
    struct FakeAgent {
        from_client: tokio::io::Lines<BufReader<ReadHalf<DuplexStream>>>,
        to_client: WriteHalf<DuplexStream>,
    }

    impl FakeAgent {
        async fn read(&mut self) -> Value {
            let line = self.from_client.next_line().await.unwrap().expect("client closed");
            serde_json::from_str(&line).expect("client wrote invalid JSON")
        }

        async fn write(&mut self, v: Value) {
            self.raw(&v.to_string()).await;
        }

        async fn raw(&mut self, line: &str) {
            self.to_client.write_all(format!("{line}\n").as_bytes()).await.unwrap();
        }

        async fn result(&mut self, to: &Value, result: Value) {
            self.write(json!({"jsonrpc": "2.0", "id": to["id"], "result": result})).await;
        }

        async fn update(&mut self, session: &str, update: Value) {
            self.write(json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": session, "update": update},
            }))
            .await;
        }

        async fn say(&mut self, session: &str, text: &str) {
            self.update(
                session,
                json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
            )
            .await;
        }
    }

    fn pair() -> (Arc<AcpAgent>, FakeAgent) {
        let (client_side, agent_side) = duplex(64 * 1024);
        let (cr, cw) = tokio::io::split(client_side);
        let (ar, aw) = tokio::io::split(agent_side);
        let fake = FakeAgent { from_client: BufReader::new(ar).lines(), to_client: aw };
        (Arc::new(AcpAgent::over(cr, cw)), fake)
    }

    fn caps() -> Value {
        json!({
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": true, "sessionCapabilities": {"delete": {}}},
            "agentInfo": {"name": "Fake", "version": "1.2"},
            "authMethods": [{"id": "login", "name": "Login", "description": "Run `fake login`"}],
        })
    }

    async fn opened() -> (Arc<AcpAgent>, FakeAgent) {
        let (client, mut fake) = pair();
        let c = Arc::clone(&client);
        let init = tokio::spawn(async move { c.initialize().await });
        let req = fake.read().await;
        assert_eq!(req["method"], "initialize");
        fake.result(&req, caps()).await;
        init.await.unwrap().unwrap();
        (client, fake)
    }

    /// Run a prompt on `session` in the background, collecting its updates.
    fn prompting(
        client: &Arc<AcpAgent>,
        session: &'static str,
    ) -> tokio::task::JoinHandle<(Result<Stop>, Vec<Update>)> {
        let c = Arc::clone(client);
        tokio::spawn(async move {
            let mut seen = Vec::new();
            let stop = c.prompt(session, "do it", &mut |u| seen.push(u)).await;
            (stop, seen)
        })
    }

    #[tokio::test]
    async fn initialize_reads_what_the_agent_can_do() {
        let (client, mut fake) = pair();
        let c = Arc::clone(&client);
        let init = tokio::spawn(async move { c.initialize().await });
        let req = fake.read().await;
        assert_eq!(req["params"]["protocolVersion"], 1);
        // Nothing is offered: the agent works with its own tools.
        assert_eq!(req["params"]["clientCapabilities"], json!({}));
        fake.result(&req, caps()).await;
        let info = init.await.unwrap().unwrap();
        assert_eq!(info.name, "Fake");
        assert!(info.load && info.delete && !info.resume);
        assert_eq!(info.sign_in.as_deref(), Some("Run `fake login`"));
    }

    #[tokio::test]
    async fn another_protocol_version_is_refused_in_words() {
        let (client, mut fake) = pair();
        let c = Arc::clone(&client);
        let init = tokio::spawn(async move { c.initialize().await });
        let req = fake.read().await;
        fake.result(&req, json!({"protocolVersion": 2})).await;
        let err = init.await.unwrap().unwrap_err().to_string();
        assert!(err.contains("version 2") && err.contains("Fono speaks 1"), "{err}");
    }

    #[tokio::test]
    async fn a_wanted_sign_in_says_how_to_sign_in() {
        let (client, mut fake) = opened().await;
        let c = Arc::clone(&client);
        let new = tokio::spawn(async move { c.new_session(Path::new("/tmp")).await });
        let req = fake.read().await;
        assert_eq!(req["params"], json!({"cwd": "/tmp", "mcpServers": []}));
        fake.write(json!({
            "jsonrpc": "2.0", "id": req["id"],
            "error": {"code": -32000, "message": "Authentication required"},
        }))
        .await;
        let err = new.await.unwrap().unwrap_err().to_string();
        assert!(err.contains("Run `fake login`"), "{err}");
    }

    #[tokio::test]
    async fn a_prompt_streams_updates_in_order_and_ends() {
        let (client, mut fake) = opened().await;
        let run = prompting(&client, "s1");
        let req = fake.read().await;
        assert_eq!(req["method"], "session/prompt");
        assert_eq!(req["params"]["prompt"], json!([{"type": "text", "text": "do it"}]));
        fake.say("s1", "Looking. ").await;
        fake.update(
            "s1",
            json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read a.rs"}),
        )
        .await;
        // Not for speaking, and not text.
        fake.update("s1", json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "hm"}}))
            .await;
        fake.say("s1", "Done.").await;
        fake.result(&req, json!({"stopReason": "end_turn"})).await;
        let (stop, seen) = run.await.unwrap();
        assert_eq!(stop.unwrap(), Stop::EndTurn);
        assert_eq!(
            seen,
            [
                Update::Text("Looking. ".into()),
                Update::Step { id: "t1".into(), title: "Read a.rs".into(), ok: None },
                Update::Text("Done.".into()),
            ]
        );
    }

    #[tokio::test]
    async fn a_permission_request_is_refused_and_reported() {
        let (client, mut fake) = opened().await;
        let run = prompting(&client, "s1");
        let req = fake.read().await;
        fake.update(
            "s1",
            json!({"sessionUpdate": "tool_call", "toolCallId": "t9", "title": "Run rm -rf build"}),
        )
        .await;
        fake.write(json!({
            "jsonrpc": "2.0", "id": 77, "method": "session/request_permission",
            "params": {
                "sessionId": "s1", "toolCall": {"toolCallId": "t9"},
                "options": [
                    {"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "never", "name": "Never", "kind": "reject_always"},
                    {"optionId": "no", "name": "Reject", "kind": "reject_once"},
                ],
            },
        }))
        .await;
        let answer = fake.read().await;
        assert_eq!(answer["id"], 77);
        assert_eq!(answer["result"]["outcome"], json!({"outcome": "selected", "optionId": "no"}));
        fake.result(&req, json!({"stopReason": "end_turn"})).await;
        let (_, seen) = run.await.unwrap();
        // Named from the tool call, because the request carried only its id.
        let refused = Update::Refused { id: "t9".into(), title: "Run rm -rf build".into() };
        assert!(seen.contains(&refused), "{seen:?}");
    }

    /// As OpenCode and Goose send them, trimmed: a bare tool name first, the
    /// real title or what it acts on later, then a status alone.
    #[test]
    fn a_step_is_named_by_what_it_does() {
        let named = |u: Value| step_title(&u);
        let shell = json!({"title": "shell", "kind": "execute", "rawInput": {"cwd": "/w"},
            "locations": [{"path": "/w"}]});
        assert_eq!(named(shell).as_deref(), Some("shell"), "not the directory it runs in");
        let ran = json!({"title": "echo hello", "kind": "execute",
            "rawInput": {"command": "echo hello", "cwd": "/w"}});
        assert_eq!(named(ran).as_deref(), Some("echo hello"));
        let read = json!({"title": "read", "kind": "read", "locations": [{"path": "/w/a.txt"}]});
        assert_eq!(named(read).as_deref(), Some("read /w/a.txt"));
        let goose = json!({"title": "shell · cat a.txt", "rawInput": {"command": "cat a.txt"}});
        assert_eq!(named(goose).as_deref(), Some("shell · cat a.txt"));
        assert_eq!(named(json!({"status": "completed"})), None);
        let done = json!({"status": "completed", "locations": [{"path": "/w"}]});
        assert_eq!(named(done), None, "the directory a command ran in is not its title");
    }

    #[tokio::test]
    async fn a_step_keeps_its_title_as_it_progresses() {
        let (client, mut fake) = opened().await;
        let run = prompting(&client, "s1");
        let req = fake.read().await;
        let step = |extra: Value| {
            let mut u = json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1"});
            u.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            u
        };
        let first = json!({"sessionUpdate": "tool_call", "title": "shell", "kind": "execute"});
        fake.update("s1", step(first)).await;
        fake.update("s1", step(json!({"title": "make test", "status": "in_progress"}))).await;
        fake.update("s1", step(json!({"status": "failed"}))).await;
        fake.result(&req, json!({"stopReason": "end_turn"})).await;
        let (_, seen) = run.await.unwrap();
        let s = |title: &str, ok| Update::Step { id: "t1".into(), title: title.into(), ok };
        assert_eq!(seen, [s("shell", None), s("make test", None), s("make test", Some(false))]);
    }

    #[tokio::test]
    async fn with_no_way_to_say_no_the_request_is_cancelled_not_allowed() {
        let (client, mut fake) = opened().await;
        let run = prompting(&client, "s1");
        let req = fake.read().await;
        fake.write(json!({
            "jsonrpc": "2.0", "id": 5, "method": "session/request_permission",
            "params": {
                "sessionId": "s1", "toolCall": {"toolCallId": "t1", "title": "Edit"},
                "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_always"}],
            },
        }))
        .await;
        assert_eq!(fake.read().await["result"]["outcome"], json!({"outcome": "cancelled"}));
        fake.result(&req, json!({"stopReason": "end_turn"})).await;
        run.await.unwrap().0.unwrap();
    }

    #[tokio::test]
    async fn anything_else_the_agent_asks_for_is_not_implemented() {
        let (_client, mut fake) = opened().await;
        fake.write(json!({"jsonrpc": "2.0", "id": 3, "method": "fs/read_text_file", "params": {"path": "/etc/passwd"}}))
            .await;
        let answer = fake.read().await;
        assert_eq!(answer["id"], 3);
        assert_eq!(answer["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn cancel_ends_the_prompt_as_cancelled() {
        let (client, mut fake) = opened().await;
        let run = prompting(&client, "s1");
        let req = fake.read().await;
        fake.say("s1", "Working").await;
        client.cancel("s1").await;
        let note = fake.read().await;
        assert_eq!(note["method"], "session/cancel");
        assert!(note.get("id").is_none(), "cancel is a notification");
        assert_eq!(note["params"]["sessionId"], "s1");
        fake.result(&req, json!({"stopReason": "cancelled"})).await;
        let (stop, seen) = run.await.unwrap();
        assert_eq!(stop.unwrap(), Stop::Cancelled);
        assert_eq!(seen, [Update::Text("Working".into())]);
    }

    #[tokio::test]
    async fn an_agent_that_dies_mid_prompt_fails_the_prompt() {
        let (client, mut fake) = opened().await;
        let run = prompting(&client, "s1");
        let _req = fake.read().await;
        fake.say("s1", "Half an ans").await;
        drop(fake);
        let (stop, seen) =
            tokio::time::timeout(Duration::from_secs(5), run).await.unwrap().unwrap();
        assert!(stop.unwrap_err().to_string().contains("closed the connection"));
        assert_eq!(seen, [Update::Text("Half an ans".into())]);
    }

    #[tokio::test]
    async fn lines_that_are_not_acp_are_ignored() {
        let (client, mut fake) = opened().await;
        let run = prompting(&client, "s1");
        let req = fake.read().await;
        fake.raw("Last login: Mon Dec  7 from 192.168.0.2").await;
        fake.raw("").await;
        fake.raw("{not json").await;
        fake.raw("[1, 2]").await;
        fake.say("s1", "ok").await;
        fake.result(&req, json!({"stopReason": "end_turn"})).await;
        let (stop, seen) = run.await.unwrap();
        assert_eq!(stop.unwrap(), Stop::EndTurn);
        assert_eq!(seen, [Update::Text("ok".into())]);
    }

    #[tokio::test]
    async fn two_sessions_on_one_agent_keep_their_own_updates() {
        let (client, mut fake) = opened().await;
        let a = prompting(&client, "a");
        let req_a = fake.read().await;
        let b = prompting(&client, "b");
        let req_b = fake.read().await;
        fake.say("a", "for a").await;
        fake.say("b", "for b").await;
        fake.say("nobody", "for a session no one is waiting on").await;
        fake.result(&req_b, json!({"stopReason": "end_turn"})).await;
        fake.result(&req_a, json!({"stopReason": "max_tokens"})).await;
        let (stop_a, seen_a) = a.await.unwrap();
        let (stop_b, seen_b) = b.await.unwrap();
        assert_eq!(stop_a.unwrap(), Stop::Other("max_tokens".into()));
        assert_eq!(stop_b.unwrap(), Stop::EndTurn);
        assert_eq!(seen_a, [Update::Text("for a".into())]);
        assert_eq!(seen_b, [Update::Text("for b".into())]);
    }

    #[tokio::test]
    async fn carrying_on_a_session_loads_it_and_hears_none_of_the_replay() {
        let (client, mut fake) = opened().await;
        let c = Arc::clone(&client);
        let resume = tokio::spawn(async move { c.resume_session("old", Path::new("/w")).await });
        let req = fake.read().await;
        // The fake offers `loadSession` and no `resume`.
        assert_eq!(req["method"], "session/load");
        assert_eq!(req["params"], json!({"sessionId": "old", "cwd": "/w", "mcpServers": []}));
        fake.say("old", "an answer from last week").await;
        fake.result(&req, json!({})).await;
        resume.await.unwrap().unwrap();
        // The replay went nowhere: the next prompt starts with a clean slate.
        let run = prompting(&client, "old");
        let req = fake.read().await;
        fake.say("old", "new").await;
        fake.result(&req, json!({"stopReason": "end_turn"})).await;
        assert_eq!(run.await.unwrap().1, [Update::Text("new".into())]);
    }

    #[tokio::test]
    async fn deleting_a_session_that_is_already_gone_is_not_an_error() {
        let (client, mut fake) = opened().await;
        let c = Arc::clone(&client);
        let del = tokio::spawn(async move { c.delete_session("gone").await });
        let req = fake.read().await;
        assert_eq!(req["method"], "session/delete");
        fake.write(json!({"jsonrpc": "2.0", "id": req["id"], "error": {"code": -32002, "message": "not found"}}))
            .await;
        del.await.unwrap().unwrap();
    }

    #[cfg(unix)]
    mod process {
        use super::*;

        fn sh(script: &str) -> Vec<String> {
            vec!["sh".into(), "-c".into(), script.into()]
        }

        /// Answers `initialize` like an agent, after first breaking both
        /// rules a real one sometimes breaks: a banner on stdout and a flood
        /// on stderr.
        const AGENT: &str = r#"
            echo "Welcome to the box"
            i=0; while [ $i -lt 3000 ]; do echo "noise noise noise noise $i" >&2; i=$((i+1)); done
            IFS= read -r line
            printf '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentInfo":{"name":"sh","version":"%s"}}}\n' "$FONO_DELEGATED"
            IFS= read -r line
        "#;

        #[tokio::test]
        async fn a_real_process_is_started_marked_and_closed() {
            let agent = AcpAgent::spawn(&sh(AGENT)).unwrap();
            let info = agent.initialize().await.unwrap();
            // The marker `fono mcp serve` looks for reached the agent.
            assert_eq!((info.name.as_str(), info.version.as_str()), ("sh", "1"));
            assert!(agent.alive());
            // Closing its input is all a well-behaved agent needs to exit.
            tokio::time::timeout(Duration::from_secs(2), agent.close()).await.unwrap();
        }

        #[tokio::test]
        async fn an_agent_that_ignores_a_closed_input_is_killed() {
            let agent = AcpAgent::spawn(&sh("exec sleep 600 <&-")).unwrap();
            let started = std::time::Instant::now();
            agent.close().await;
            assert!(started.elapsed() < EXIT_GRACE + Duration::from_secs(2));
        }

        #[tokio::test]
        async fn a_command_that_fails_says_what_it_wrote() {
            let agent =
                AcpAgent::spawn(&sh("echo 'ssh: connect to host box: No route' >&2; exit 255"))
                    .unwrap();
            let err = agent.initialize().await.unwrap_err().to_string();
            assert!(err.contains("No route"), "{err}");
        }

        #[tokio::test]
        async fn a_command_that_does_not_exist_names_itself() {
            let err = AcpAgent::spawn(&["fono-no-such-agent".to_string()]).err().unwrap();
            assert!(err.to_string().contains("fono-no-such-agent"));
        }
    }
}
