// SPDX-License-Identifier: GPL-3.0-only
//! `fono.speak` — synthesise text through the configured TTS backend
//! and play it back on the configured audio device.

use async_trait::async_trait;
use tracing::info;

use crate::protocol::ToolCallResult;
use crate::tools::{ClientIdentityHandle, McpContext, Tool};
use crate::voice_io::{resolve_program_voice, speak_text_in, FloorGuard};

/// Result of a `status` line that was not spoken because another agent
/// session had the floor.
pub(crate) const SKIPPED: &str = "{\"spoken\": false, \"reason\": \"floor_busy\"}";

/// `fono.speak` tool.
///
/// Accepts `{ "text": string }` and optionally `{ "voice": string }`,
/// `{ "language": string }` and `{ "importance": "status" | "important" }`. A `status` line is dropped
/// when another agent session has the floor; anything else waits its turn.
/// Synthesises the text through the configured TTS backend and blocks
/// until the audio finishes draining through the playback queue.
pub struct SpeakTool {
    cfg: fono_core::config::Config,
    secrets: fono_core::Secrets,
    daemon_ipc_candidates: Vec<std::path::PathBuf>,
    client_identity: ClientIdentityHandle,
}

impl SpeakTool {
    pub fn new(ctx: &McpContext) -> Self {
        Self {
            cfg: ctx.cfg.clone(),
            secrets: ctx.secrets.clone(),
            daemon_ipc_candidates: ctx.daemon_ipc_candidates.clone(),
            client_identity: ctx.client_identity.clone(),
        }
    }
}

#[async_trait]
impl Tool for SpeakTool {
    fn name(&self) -> &str {
        "fono.speak"
    }

    fn description(&self) -> &str {
        "Speak a declarative line to the user via TTS. Use `fono.confirm` (bounded \
         choices) or `fono.listen` (free-form) to ask questions — `fono.speak` does \
         not capture a reply."
    }

    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "text": {
                    "type": "string",
                    "description": "The text to speak. Not for questions — see tool description."
                },
                "voice": {
                    "type": "string",
                    "description": "Optional voice override (backend-specific)."
                },
                "language": {
                    "type": "string",
                    "description": "Optional language of `text`, as a code such as \"ro\" \
                                    or \"en-GB\". Pass it when the text is not in the \
                                    user's usual language, so a voice for that language \
                                    is used."
                },
                "importance": {
                    "type": "string",
                    "enum": ["status", "important"],
                    "description": "Pass \"status\" for a progress update the user can miss: \
                                    it is skipped (`spoken: false`) when another agent is \
                                    talking to the user. Do not retry a skipped line. The \
                                    default, \"important\", waits for its turn."
                }
            },
            "required": ["text"]
        })
    }

    async fn call(&self, arguments: serde_json::Value) -> ToolCallResult {
        let text = match arguments.get("text").and_then(|v| v.as_str()) {
            Some(t) if !t.trim().is_empty() => t.to_string(),
            _ => return ToolCallResult::failure("fono.speak: missing or empty `text` argument"),
        };
        let voice = arguments.get("voice").and_then(|v| v.as_str()).map(String::from);
        let language = arguments.get("language").and_then(|v| v.as_str());
        let program = crate::tools::client_program(&self.client_identity);
        let resolved = resolve_program_voice(&self.cfg, program.as_deref(), voice.as_deref());
        let tts_backend = fono_core::providers::tts_backend_str(&self.cfg.tts.backend);

        let skippable = arguments.get("importance").and_then(|v| v.as_str()) == Some("status");
        let Some(_floor) = FloorGuard::acquire(&self.daemon_ipc_candidates, skippable).await else {
            info!(
                target: "fono_mcp_server::speak",
                client = program.as_deref().unwrap_or(""),
                text_len = text.len(),
                "fono.speak skipped: another agent has the floor"
            );
            return ToolCallResult::success(SKIPPED);
        };

        match speak_text_in(
            &self.cfg,
            &self.secrets,
            &text,
            resolved.as_deref(),
            language,
            &self.daemon_ipc_candidates,
        )
        .await
        {
            Ok(timings) => {
                info!(
                    target: "fono_mcp_server::speak",
                    client = program.as_deref().unwrap_or(""),
                    tts_backend,
                    voice = resolved.as_deref().unwrap_or(""),
                    text_len = text.len(),
                    synth_ms = timings.synth_ms,
                    playback_ms = timings.playback_ms,
                    ok = true,
                    "fono.speak completed"
                );
                ToolCallResult::success("{\"spoken\": true}")
            }
            Err(e) => {
                info!(
                    target: "fono_mcp_server::speak",
                    client = program.as_deref().unwrap_or(""),
                    tts_backend,
                    voice = resolved.as_deref().unwrap_or(""),
                    text_len = text.len(),
                    ok = false,
                    error = %format!("{e:#}"),
                    "fono.speak completed"
                );
                ToolCallResult::failure(format!("fono.speak: {e:#}"))
            }
        }
    }
}
