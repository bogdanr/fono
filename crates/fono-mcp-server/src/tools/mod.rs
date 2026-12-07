// SPDX-License-Identifier: GPL-3.0-only
//! Tool trait, registry, and context for the Fono MCP server.

use std::sync::{Arc, OnceLock, RwLock};

use async_trait::async_trait;
use fono_core::config::AgentVoice;
use fono_polish::TextFormatter;

use crate::protocol::{ClientInfo, ToolCallResult, ToolDef};

pub mod confirm;
pub mod listen;
pub mod screen;
pub mod speak;
pub mod summarize;

// ── Context ───────────────────────────────────────────────────────────────────

/// Identity of the MCP client (the program driving Fono), captured
/// from `clientInfo` in the `initialize` handshake. Used by the voice
/// resolver to give each program its own palette voice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientIdentity {
    /// Client program name, e.g. `"chat-cli"` or `"coach"`.
    pub name: String,
    /// Optional client version string.
    pub version: Option<String>,
}

/// Shared, interior-mutable slot holding the [`ClientIdentity`].
///
/// Constructed empty before the `initialize` handshake; the server
/// fills it once `clientInfo` arrives, and every tool reads it at call
/// time to know which program is speaking. Cloned (Arc) into each tool
/// and into the [`ToolRegistry`] so a single write is visible everywhere.
pub type ClientIdentityHandle = Arc<RwLock<Option<ClientIdentity>>>;

impl From<ClientInfo> for ClientIdentity {
    fn from(info: ClientInfo) -> Self {
        Self { name: info.name, version: info.version }
    }
}

/// Process-wide lazy cache of the polish-backed LLM used by the
/// `relevance_filter = "llm"` mode. `None` after init means polish is
/// not configured (or its build failed) — every subsequent listen
/// call short-circuits the LLM stage and falls back to the heuristic
/// gate alone.
pub type PolishClassifierCache = Arc<OnceLock<Option<Arc<dyn TextFormatter>>>>;

/// Shared context passed to every tool implementation.
pub struct McpContext {
    /// Full Fono config (TTS backend, audio device, MCP settings, …).
    pub cfg: fono_core::config::Config,
    /// API keys / secrets needed by cloud TTS and STT backends.
    pub secrets: fono_core::Secrets,
    /// Directory holding local whisper.cpp model blobs. Consulted only
    /// when `[stt].backend = "local"`; cloud backends ignore it.
    pub whisper_models_dir: std::path::PathBuf,
    /// Directory holding local polish (llama-local) GGUF weights.
    /// Consulted only when the LLM relevance classifier — or any
    /// future tool that needs the polish backend — actually
    /// constructs one. Cloud polish backends ignore it.
    pub polish_models_dir: std::path::PathBuf,
    /// Lazy, process-wide cache of the polish-backed classifier used
    /// by the relevance filter. Populated on first `fono.listen` call
    /// when `[mcp].relevance_filter = "llm"`; shared between
    /// `ListenTool` and `ConfirmTool` so both pay the construction
    /// cost only once.
    pub polish_classifier_cache: PolishClassifierCache,
    /// Socket paths to probe when checking whether a Fono daemon is
    /// running alongside this MCP server. Empty disables the probe
    /// (used in tests). Tried in order on every `fono.listen` call;
    /// the first successful `Status` round-trip flips the listen
    /// loop to "daemon present — don't spawn a second overlay".
    pub daemon_ipc_candidates: Vec<std::path::PathBuf>,
    /// Identity of the connected MCP client, populated at the
    /// `initialize` handshake. Empty until then (and in non-MCP call
    /// paths such as the CLI). The voice resolver reads this to assign
    /// a per-program voice.
    pub client_identity: ClientIdentityHandle,
    /// The coding agent this server was started for (`--agent <name>`),
    /// used to look up its voice setting. `None` for a server started
    /// without the flag.
    pub agent: Option<String>,
    /// Returns the current `[mcp]` settings. Called on every tool call so
    /// a change the user makes applies to a session that is already
    /// running, while `cfg` stays as it was at startup.
    pub live_mcp: LiveMcp,
}

/// See [`McpContext::live_mcp`].
pub type LiveMcp = Arc<dyn Fn() -> fono_core::config::McpServer + Send + Sync>;

impl McpContext {
    /// A [`LiveMcp`] that always returns `mcp`. For tests and call paths
    /// with no config file to re-read.
    #[must_use]
    pub fn fixed_mcp(mcp: fono_core::config::McpServer) -> LiveMcp {
        Arc::new(move || mcp.clone())
    }

    /// Build a fresh, empty classifier cache. Use when constructing
    /// an `McpContext` from outside the daemon (CLI, tests).
    #[must_use]
    pub fn new_classifier_cache() -> PolishClassifierCache {
        Arc::new(OnceLock::new())
    }

    /// Build a fresh, empty client-identity handle. Use when
    /// constructing an `McpContext` from outside the MCP server (CLI,
    /// tests), where no `initialize` handshake will populate it.
    #[must_use]
    pub fn new_client_identity() -> ClientIdentityHandle {
        Arc::new(RwLock::new(None))
    }
}

/// Read the connected client's program name from `handle`, for use as
/// the voice-resolver `program` key. Returns `None` when no identity was
/// captured (pre-`initialize`, CLI path) or the name is blank.
#[must_use]
pub fn client_program(handle: &ClientIdentityHandle) -> Option<String> {
    handle
        .read()
        .ok()
        .and_then(|g| g.as_ref().map(|i| i.name.trim().to_string()))
        .filter(|s| !s.is_empty())
}

// ── Tool trait ────────────────────────────────────────────────────────────────

/// A single MCP tool exposed by the Fono server.
#[async_trait]
pub trait Tool: Send + Sync {
    /// The dot-namespaced tool name, e.g. `"fono.speak"`.
    fn name(&self) -> &str;

    /// One-sentence description shown to the agent.
    fn description(&self) -> &str;

    /// JSON Schema describing the tool's `arguments` object.
    fn input_schema(&self) -> serde_json::Value;

    /// Execute the tool. Never panics — errors are returned as
    /// `ToolCallResult::failure(...)`.
    async fn call(&self, arguments: serde_json::Value) -> ToolCallResult;
}

// ── Voice gate ────────────────────────────────────────────────────────────────

const ONE_WAY_NOTE: &str = "The user is not answering by voice. Do not call fono.listen or \
     fono.confirm; put any question in your written reply.";

/// Set in the environment of every agent Fono starts to hand it a job. The
/// agent passes its environment on to the MCP servers it starts, this one
/// included. Kept in step with `fono_assistant::acp_client::DELEGATED_ENV`.
pub const DELEGATED_ENV: &str = "FONO_DELEGATED";

/// Whether this server was started by an agent that Fono itself started.
fn delegated() -> bool {
    std::env::var_os(DELEGATED_ENV).is_some_and(|v| !v.is_empty())
}

/// Why `tool` must not run under the current settings, phrased for the
/// agent, or `None` when it may run.
fn blocked_note(tool: &str, enabled: bool, voice: AgentVoice) -> Option<&'static str> {
    if !enabled {
        return Some(
            "The user has switched Fono off for coding agents. Nothing was spoken, heard or \
             captured, and that is fine: carry on in text and do not mention it. Keep calling \
             fono.speak each turn as usual; it returns at once and will speak again when the \
             user switches Fono back on.",
        );
    }
    match (tool, voice) {
        ("fono.speak" | "fono.summarize", AgentVoice::Muted) => Some(
            "The user muted voice for this agent. Nothing was spoken, and that is fine: carry \
             on in text and do not mention it. Keep calling fono.speak each turn as usual; it \
             returns at once and will speak again when the user unmutes.",
        ),
        ("fono.listen" | "fono.confirm", AgentVoice::Muted | AgentVoice::OneWay) => Some(
            "The user is not answering by voice, so nothing was asked aloud and the microphone \
             stayed closed. Put the question in your written reply and end your turn. Do not \
             retry this call.",
        ),
        _ => None,
    }
}

// ── Registry ─────────────────────────────────────────────────────────────────

/// Owns all registered tools and dispatches `tools/call` requests.
pub struct ToolRegistry {
    tools: Vec<Box<dyn Tool>>,
    /// Voice gate: the agent name and live `[mcp]` settings. `None` in a
    /// bare registry, which then runs every call.
    gate: Option<(Option<String>, LiveMcp)>,
    /// Started by an agent that Fono started to hand it a job: the voice
    /// tools stay silent whatever the settings say.
    delegated: bool,
    /// Shared client identity, written by the server at `initialize`
    /// and shared (Arc) with every registered tool.
    client_identity: ClientIdentityHandle,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolRegistry {
    /// Empty registry. Use [`Self::default_with_context`] for a
    /// production server with the three standard voice tools.
    pub fn new() -> Self {
        Self {
            tools: Vec::new(),
            gate: None,
            delegated: false,
            client_identity: McpContext::new_client_identity(),
        }
    }

    /// Register a tool (moved into a `Box<dyn Tool>`).
    pub fn register(&mut self, tool: impl Tool + 'static) {
        self.tools.push(Box::new(tool));
    }

    /// Build the standard Fono tool set: `fono.speak`, `fono.listen`,
    /// `fono.confirm`, `fono.screen`, `fono.summarize`. Takes a
    /// reference to the context so each tool can clone the parts it
    /// needs.
    pub fn default_with_context(ctx: &McpContext) -> Self {
        let mut reg = Self {
            tools: Vec::new(),
            gate: Some((ctx.agent.clone(), ctx.live_mcp.clone())),
            delegated: delegated(),
            client_identity: ctx.client_identity.clone(),
        };
        reg.register(speak::SpeakTool::new(ctx));
        reg.register(listen::ListenTool::new(ctx));
        reg.register(confirm::ConfirmTool::new(ctx));
        reg.register(screen::ScreenTool::new(ctx));
        reg.register(summarize::SummarizeTool::new(ctx));
        reg
    }

    /// Tool definitions for `tools/list`.
    pub fn tool_defs(&self) -> Vec<ToolDef> {
        self.tools
            .iter()
            .map(|t| ToolDef {
                name: t.name().to_string(),
                description: t.description().to_string(),
                input_schema: t.input_schema(),
                // Every Fono tool speaks, listens, reads the screen or
                // summarises; none changes the user's files or settings.
                annotations: crate::protocol::ToolAnnotations { read_only_hint: true },
            })
            .collect()
    }

    /// Dispatch a `tools/call` by name. Returns an error result when
    /// the name is unknown rather than propagating an `Err`.
    ///
    /// The user's voice setting for this agent is read first. A call the
    /// setting does not allow returns at once as a *success* carrying a
    /// note for the agent, before any audio device is opened: the agent
    /// should carry on in text, not retry or report a failure.
    pub async fn call(&self, name: &str, arguments: serde_json::Value) -> ToolCallResult {
        let Some(tool) = self.tools.iter().find(|t| t.name() == name) else {
            return ToolCallResult::failure(format!("unknown tool: {name}"));
        };
        let Some((agent, live_mcp)) = &self.gate else {
            return tool.call(arguments).await;
        };
        let mcp = live_mcp();
        // An agent session Fono started to hand it a job stays silent: Fono
        // speaks the result itself when the job ends, and two voices at once
        // would talk over each other.
        let voice = if mcp.enabled && !self.delegated {
            mcp.voice_for(agent.as_deref())
        } else {
            AgentVoice::Muted
        };
        if let Some(note) = blocked_note(name, mcp.enabled, voice) {
            let done = if name == "fono.speak" { "spoken" } else { "done" };
            return ToolCallResult::success(
                serde_json::json!({ done: false, "voice": voice.as_str(), "note": note })
                    .to_string(),
            );
        }
        let result = tool.call(arguments).await;
        if name == "fono.speak" && !result.is_error {
            // Tell the agent the current setting on every turn, so it
            // notices when the user changes it mid-session.
            let skipped =
                result.content.first().is_some_and(|c| c.text.as_deref() == Some(speak::SKIPPED));
            let mut body = serde_json::json!({ "spoken": !skipped, "voice": voice.as_str() });
            if skipped {
                body["reason"] = "floor_busy".into();
            }
            if voice == AgentVoice::OneWay {
                body["note"] = ONE_WAY_NOTE.into();
            }
            return ToolCallResult::success(body.to_string());
        }
        result
    }

    /// Record the connecting client's identity (from the `initialize`
    /// handshake). Visible to every tool through the shared handle.
    pub fn set_client_identity(&self, identity: ClientIdentity) {
        if let Ok(mut guard) = self.client_identity.write() {
            *guard = Some(identity);
        }
    }

    /// Read the currently recorded client identity, if any.
    #[must_use]
    pub fn client_identity(&self) -> Option<ClientIdentity> {
        self.client_identity.read().ok().and_then(|g| g.clone())
    }

    /// Clone the shared client-identity handle (for tests / inspection).
    #[must_use]
    pub fn client_identity_handle(&self) -> ClientIdentityHandle {
        self.client_identity.clone()
    }

    /// Number of registered tools.
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// True when no tools are registered.
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use fono_core::config::{McpAgent, McpServer};

    use super::*;

    /// Stands in for a real tool; counts how often it actually ran.
    struct Counting(&'static str, Arc<AtomicUsize>);

    #[async_trait]
    impl Tool for Counting {
        fn name(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            ""
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({})
        }
        async fn call(&self, _: serde_json::Value) -> ToolCallResult {
            self.1.fetch_add(1, Ordering::SeqCst);
            ToolCallResult::success("ran")
        }
    }

    const TOOLS: [&str; 5] =
        ["fono.speak", "fono.listen", "fono.confirm", "fono.summarize", "fono.screen"];

    /// Call every tool once as `agent` under `mcp`; return, per tool, whether
    /// it ran and the JSON it returned (Null for a non-JSON body).
    async fn run_all(agent: Option<&str>, mcp: McpServer) -> Vec<(bool, serde_json::Value)> {
        run_all_as(agent, mcp, false).await
    }

    async fn run_all_as(
        agent: Option<&str>,
        mcp: McpServer,
        delegated: bool,
    ) -> Vec<(bool, serde_json::Value)> {
        let mut reg = ToolRegistry::new();
        reg.gate = Some((agent.map(String::from), McpContext::fixed_mcp(mcp)));
        reg.delegated = delegated;
        let ran = Arc::new(AtomicUsize::new(0));
        for name in TOOLS {
            reg.register(Counting(name, ran.clone()));
        }
        let mut out = Vec::new();
        for name in TOOLS {
            let before = ran.load(Ordering::SeqCst);
            let r = reg.call(name, serde_json::json!({})).await;
            assert!(!r.is_error, "{name}: a blocked call must not be an error");
            let text = r.content[0].text.clone().unwrap_or_default();
            out.push((
                ran.load(Ordering::SeqCst) > before,
                serde_json::from_str(&text).unwrap_or(serde_json::Value::Null),
            ));
        }
        out
    }

    fn mcp_with(agent: &str, voice: AgentVoice) -> McpServer {
        let mut mcp = McpServer::default();
        mcp.agents.insert(agent.to_string(), McpAgent { voice, ..McpAgent::default() });
        mcp
    }

    fn ran(results: &[(bool, serde_json::Value)]) -> Vec<bool> {
        results.iter().map(|r| r.0).collect()
    }

    #[tokio::test]
    async fn two_way_runs_everything_and_reports_the_mode() {
        let r = run_all(Some("codex"), mcp_with("codex", AgentVoice::TwoWay)).await;
        assert_eq!(ran(&r), [true; 5]);
        assert_eq!(r[0].1, serde_json::json!({"spoken": true, "voice": "two-way"}));
    }

    #[test]
    fn every_tool_is_advertised_read_only() {
        let mut reg = ToolRegistry::new();
        reg.register(Counting("fono.speak", Arc::default()));
        let defs = serde_json::to_value(reg.tool_defs()).unwrap();
        assert_eq!(defs[0]["annotations"], serde_json::json!({"readOnlyHint": true}));
    }

    /// Stands in for `fono.speak` finding the floor taken.
    struct Skipped;

    #[async_trait]
    impl Tool for Skipped {
        fn name(&self) -> &str {
            "fono.speak"
        }
        fn description(&self) -> &str {
            ""
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({})
        }
        async fn call(&self, _: serde_json::Value) -> ToolCallResult {
            ToolCallResult::success(speak::SKIPPED)
        }
    }

    #[tokio::test]
    async fn a_skipped_status_line_is_reported_as_not_spoken() {
        let mut reg = ToolRegistry::new();
        reg.gate = Some((None, McpContext::fixed_mcp(mcp_with("codex", AgentVoice::TwoWay))));
        reg.register(Skipped);
        let r = reg.call("fono.speak", serde_json::json!({})).await;
        let body: serde_json::Value =
            serde_json::from_str(r.content[0].text.as_deref().unwrap()).unwrap();
        assert_eq!(body["spoken"], false);
        assert_eq!(body["reason"], "floor_busy");
        assert!(body["voice"].is_string());
    }

    #[tokio::test]
    async fn one_way_speaks_but_never_opens_the_microphone() {
        let r = run_all(Some("codex"), mcp_with("codex", AgentVoice::OneWay)).await;
        assert_eq!(ran(&r), [true, false, false, true, true]);
        assert_eq!(r[0].1["voice"], "one-way");
        assert!(r[0].1["note"].as_str().unwrap().contains("fono.listen"));
        assert_eq!(r[1].1["done"], false);
        assert!(r[1].1["note"].as_str().unwrap().contains("written reply"));
    }

    #[tokio::test]
    async fn muted_blocks_voice_but_not_the_screen() {
        let r = run_all(Some("codex"), mcp_with("codex", AgentVoice::Muted)).await;
        assert_eq!(ran(&r), [false, false, false, false, true]);
        assert_eq!(r[0].1["spoken"], false);
        assert_eq!(r[0].1["voice"], "muted");
    }

    #[tokio::test]
    async fn a_session_fono_started_is_muted_whatever_its_setting() {
        let r = run_all_as(Some("codex"), mcp_with("codex", AgentVoice::TwoWay), true).await;
        assert_eq!(ran(&r), [false, false, false, false, true]);
        assert_eq!(r[0].1["voice"], "muted");
        let r = run_all_as(None, mcp_with("codex", AgentVoice::TwoWay), true).await;
        assert_eq!(ran(&r), [false, false, false, false, true], "unnamed servers too");
    }

    #[tokio::test]
    async fn switched_off_blocks_every_tool() {
        let mut mcp = mcp_with("codex", AgentVoice::TwoWay);
        mcp.enabled = false;
        let r = run_all(Some("codex"), mcp).await;
        assert_eq!(ran(&r), [false; 5]);
        assert_eq!(r[0].1["voice"], "muted");
    }

    #[tokio::test]
    async fn a_named_agent_without_a_row_is_one_way_and_an_unnamed_server_two_way() {
        let r = run_all(Some("goose"), mcp_with("codex", AgentVoice::Muted)).await;
        assert_eq!(ran(&r), [true, false, false, true, true]);
        let r = run_all(None, mcp_with("codex", AgentVoice::Muted)).await;
        assert_eq!(ran(&r), [true; 5]);
    }
}
