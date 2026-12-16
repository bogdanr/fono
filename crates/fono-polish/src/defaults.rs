// SPDX-License-Identifier: GPL-3.0-only
//! Thin accessor over the cloud-provider catalogue for the LLM
//! factory + wizard. Mirrors `fono_stt::defaults`.
//!
//! The literal model strings live in
//! [`fono_core::provider_catalog::CLOUD_PROVIDERS`] — that array is the
//! single source of truth. To change the default cleanup model for a
//! cloud provider, edit its `PolishDefaults` entry there.
//!
//! Gemma E2B is the shared default for self-hosted OpenAI-compatible
//! servers, whichever engine is behind them.

use fono_core::provider_catalog;

/// Default cleanup model for `provider`. Reads the catalogue for cloud
/// providers; hard-codes the self-hosted `network` backend; falls back to
/// `llama3.1-8b` for unknown ids.
#[must_use]
pub fn default_cloud_model(provider: &str) -> &'static str {
    if provider == "network" {
        return fono_core::config::DEFAULT_POLISH_LOCAL_MODEL;
    }
    provider_catalog::find(provider).and_then(|p| p.polish).map_or("llama3.1-8b", |l| l.model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_providers_resolve_via_catalogue() {
        assert_eq!(default_cloud_model("cerebras"), "gpt-oss-120b");
        assert_eq!(default_cloud_model("groq"), "qwen/qwen3.8-27b");
        assert_eq!(default_cloud_model("openai"), "gpt-6-luna");
        assert_eq!(default_cloud_model("anthropic"), "claude-haiku-5-5");
        assert_eq!(default_cloud_model("openrouter"), "openai/gpt-6-luna");
        assert_eq!(default_cloud_model("gemini"), "gemini-flash-lite-latest");
    }

    #[test]
    fn network_uses_local_gemma_default() {
        assert_eq!(default_cloud_model("network"), fono_core::config::DEFAULT_POLISH_LOCAL_MODEL);
    }

    #[test]
    fn unknown_falls_back() {
        assert_eq!(default_cloud_model("nope"), "llama3.1-8b");
    }
}
