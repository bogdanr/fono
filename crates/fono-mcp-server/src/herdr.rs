// SPDX-License-Identifier: GPL-3.0-only
//! Shows in Herdr which agent is speaking or listening.
//!
//! Herdr (a terminal workspace manager for coding agents) exports the pane
//! id and its own binary path into every pane. An agent running there starts
//! `fono mcp serve` as a child, so this process inherits both and can label
//! its own pane through `herdr pane report-metadata`, which changes what
//! Herdr displays and nothing else: the agent's working / idle state stays
//! with whoever reports it.
//!
//! While a [`PaneMarker`] is alive the pane's agent label reads `🔊 claude`
//! (or `🎤 claude`), which Herdr's sidebar shows by default. The pane also
//! gets a `voice` metadata token (`speaking` or `listening`) for users who
//! put `$voice` in their own sidebar layout. The pane title is left alone:
//! Herdr's default layout does not show it. Everything here is best-effort and runs off the audio path:
//! outside Herdr it does nothing, and a failed report is ignored. Each label
//! also carries a time-to-live, so a server that dies mid-sentence does not
//! leave a stale one behind.

use std::ffi::OsString;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use fono_ipc::McpPhase;

/// Reports from this process are filed under this Herdr source id.
const SOURCE: &str = "custom:fono";

/// Longer than any single speak or listen span; the label is normally
/// cleared when the marker drops, long before this.
const TTL_MS: &str = "120000";

/// Phases currently shown, innermost last. `fono.listen` speaks its prompt
/// while its own listening span is open, so spans nest; when the inner one
/// ends the outer label must come back instead of the pane going blank.
static ACTIVE: Mutex<Vec<(u64, McpPhase)>> = Mutex::new(Vec::new());

/// Labels this process's Herdr pane for as long as it lives.
pub(crate) struct PaneMarker {
    id: Option<u64>,
}

impl PaneMarker {
    /// Label the pane for `phase`. Returns at once; the Herdr calls happen
    /// on a background thread.
    pub(crate) fn show(phase: McpPhase) -> Self {
        if Pane::from_env().is_none() {
            return Self { id: None };
        }
        let id = seq();
        if let Ok(mut active) = ACTIVE.lock() {
            active.push((id, phase));
        }
        report(Some(phase), id);
        Self { id: Some(id) }
    }
}

impl Drop for PaneMarker {
    fn drop(&mut self) {
        let Some(id) = self.id else { return };
        let outer = ACTIVE.lock().ok().and_then(|mut active| {
            active.retain(|(i, _)| *i != id);
            active.last().map(|(_, phase)| *phase)
        });
        report(outer, seq());
    }
}

/// Nanoseconds since the epoch. Herdr drops a report whose sequence number
/// is lower than one it already has, so a slow "show" that arrives after its
/// own "clear" cannot bring the label back.
fn seq() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

/// Show the label for `phase`, or clear it when `None`.
fn report(phase: Option<McpPhase>, seq: u64) {
    let Some(pane) = Pane::from_env() else { return };
    std::thread::spawn(move || {
        let mut cmd = pane.herdr();
        cmd.args(["pane", "report-metadata", &pane.id, "--source", SOURCE]);
        match phase {
            Some(phase) => {
                let (label, word) = labels(phase, &pane.agent());
                let token = format!("voice={word}");
                cmd.args(["--display-agent", &label, "--token", &token, "--ttl-ms", TTL_MS]);
            }
            None => {
                cmd.args(["--clear-display-agent", "--clear-token", "voice"]);
            }
        }
        cmd.args(["--seq", &seq.to_string()]);
        let _ = cmd.status();
    });
}

/// The agent label to show during `phase`, and the `voice` token value.
fn labels(phase: McpPhase, agent: &str) -> (String, &'static str) {
    let (icon, word) = match phase {
        McpPhase::Speaking => ("🔊", "speaking"),
        McpPhase::Listening | McpPhase::Confirming => ("🎤", "listening"),
    };
    let label = if agent.is_empty() { icon.to_string() } else { format!("{icon} {agent}") };
    (label, word)
}

/// The Herdr pane this process runs in.
struct Pane {
    herdr: OsString,
    id: String,
}

impl Pane {
    fn from_env() -> Option<Self> {
        Self::from(|k| std::env::var_os(k))
    }

    fn from(env: impl Fn(&str) -> Option<OsString>) -> Option<Self> {
        if env("HERDR_ENV")? != "1" {
            return None;
        }
        let id = env("HERDR_PANE_ID")?.into_string().ok().filter(|s| !s.is_empty())?;
        let herdr = env("HERDR_BIN_PATH").filter(|s| !s.is_empty())?;
        Some(Self { herdr, id })
    }

    fn herdr(&self) -> Command {
        let mut cmd = Command::new(&self.herdr);
        // stdout is the MCP channel; nothing Herdr prints may reach it.
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        cmd
    }

    /// The pane's agent name as Herdr knows it, without any label of ours.
    /// Empty when Herdr cannot be asked.
    fn agent(&self) -> String {
        let out = self.herdr().args(["pane", "get", &self.id]).stdout(Stdio::piped()).output();
        out.ok()
            .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
            .map(|v| parse_agent(&v))
            .unwrap_or_default()
    }
}

/// Pull the agent name out of a `herdr pane get` reply.
fn parse_agent(reply: &serde_json::Value) -> String {
    reply["result"]["pane"]["agent"].as_str().unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |k| vars.iter().find(|(name, _)| *name == k).map(|(_, v)| OsString::from(v))
    }

    #[test]
    fn inactive_outside_herdr() {
        assert!(Pane::from(env(&[])).is_none());
        assert!(Pane::from(env(&[("HERDR_ENV", "1"), ("HERDR_PANE_ID", "w1:p1")])).is_none());
        let off = [("HERDR_ENV", "0"), ("HERDR_PANE_ID", "w1:p1"), ("HERDR_BIN_PATH", "/h")];
        assert!(Pane::from(env(&off)).is_none());
    }

    #[test]
    fn active_inside_herdr() {
        let on = [("HERDR_ENV", "1"), ("HERDR_PANE_ID", "w2:p2"), ("HERDR_BIN_PATH", "/bin/herdr")];
        let pane = Pane::from(env(&on)).unwrap();
        assert_eq!(pane.id, "w2:p2");
        assert_eq!(pane.herdr, "/bin/herdr");
    }

    #[test]
    fn labels_put_the_icon_before_the_agent() {
        assert_eq!(labels(McpPhase::Speaking, "claude"), ("🔊 claude".to_string(), "speaking"));
        assert_eq!(labels(McpPhase::Listening, "codex"), ("🎤 codex".to_string(), "listening"));
        assert_eq!(labels(McpPhase::Confirming, ""), ("🎤".to_string(), "listening"));
    }

    #[test]
    fn reads_the_agent_from_a_pane_reply() {
        let reply = serde_json::json!({"result": {"pane": {"agent": "claude"}}});
        assert_eq!(parse_agent(&reply), "claude");
        assert_eq!(parse_agent(&serde_json::json!({})), "");
    }
}
