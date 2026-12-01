// SPDX-License-Identifier: GPL-3.0-only
//! Shared pieces of the cloud-to-local fallback: when a cloud speech-to-text
//! or text-to-speech call fails and a local model is already on disk, the
//! stage wrappers (`fono_stt::local_fallback`, `fono_tts::failover`) redo the
//! work on this computer. This module holds what both need: the cooldown that
//! keeps a failing provider from being retried on every request, and the
//! notification that tells the user it happened.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::critical_notify::{classify, ErrorClass, Stage};
use crate::notify::{self, Urgency};

/// How long the cloud provider is skipped after a rate-limit or network
/// failure. One minute matches the per-minute request caps cloud providers
/// publish, and spares an offline user the client timeout on every request.
pub const COOLDOWN: Duration = Duration::from_secs(60);

/// At most one "fell back" notification per stage in this window.
const NOTIFY_EVERY: Duration = Duration::from_secs(600);

/// Tracks whether the cloud provider should be skipped for now.
#[derive(Debug, Default)]
pub struct Cooldown(Mutex<Option<Instant>>);

impl Cooldown {
    #[must_use]
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// True while the provider should be skipped.
    #[must_use]
    pub fn active(&self) -> bool {
        self.0.lock().is_ok_and(|g| g.is_some_and(|until| Instant::now() < until))
    }

    /// Classify a cloud error and start the cooldown when it is a rate limit
    /// or a network failure — the two classes that will fail again right
    /// away. Other errors (a bad request, a server error) are retried on the
    /// next call.
    pub fn record_failure(&self, err: &str) -> ErrorClass {
        let class = classify(err);
        if matches!(class, ErrorClass::RateLimit | ErrorClass::Network) {
            if let Ok(mut g) = self.0.lock() {
                *g = Some(Instant::now() + COOLDOWN);
            }
        }
        class
    }
}

static LAST_NOTIFIED: Mutex<[Option<Instant>; 2]> = Mutex::new([None, None]);

/// Tell the user that `provider` failed and the local model did the work
/// instead. Without this a rejected key or an exhausted quota would stay
/// hidden behind a result that merely arrives slower. Fires at most once per
/// stage every ten minutes; returns whether it fired.
pub fn notify_fell_back(stage: Stage, provider: &str, class: ErrorClass) -> bool {
    let slot = usize::from(matches!(stage, Stage::Tts));
    {
        let Ok(mut g) = LAST_NOTIFIED.lock() else {
            return false;
        };
        if g[slot].is_some_and(|at| at.elapsed() < NOTIFY_EVERY) {
            return false;
        }
        g[slot] = Some(Instant::now());
    }
    let (summary, body) = render(stage, provider, class);
    notify::send(&summary, &body, "dialog-warning", 8_000, Urgency::Normal);
    true
}

fn render(stage: Stage, provider: &str, class: ErrorClass) -> (String, String) {
    let why = match class {
        ErrorClass::RateLimit => "is rate-limited",
        ErrorClass::Network => "could not be reached",
        ErrorClass::Auth => "rejected the API key",
        ErrorClass::PaymentRequired => "needs a paid plan for this request",
        _ => "returned an error",
    };
    let (what, did) = if matches!(stage, Stage::Tts) {
        ("text-to-speech", "Fono spoke with the voice on this computer instead.")
    } else {
        ("speech-to-text", "Fono transcribed on this computer instead.")
    };
    (
        format!("Fono — using the local model ({provider} failed)"),
        format!("{provider} {what} {why}. {did} Run `fono doctor` for details."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooldown_starts_on_rate_limit_and_network_only() {
        let c = Cooldown::new();
        assert!(!c.active());
        assert_eq!(c.record_failure("groq STT 500 Internal Server Error: oops"), ErrorClass::Other);
        assert!(!c.active(), "a server error is retried on the next call");
        assert_eq!(c.record_failure("groq STT 429 Too Many Requests: slow"), ErrorClass::RateLimit);
        assert!(c.active());

        let c = Cooldown::new();
        assert_eq!(c.record_failure("groq POST failed: operation timed out"), ErrorClass::Network);
        assert!(c.active());
    }

    #[test]
    fn render_names_the_provider_the_reason_and_the_outcome() {
        let (summary, body) = render(Stage::Stt, "groq", ErrorClass::RateLimit);
        assert!(summary.contains("groq"));
        assert!(body.contains("rate-limited") && body.contains("transcribed on this computer"));
        let (_, body) = render(Stage::Tts, "elevenlabs", ErrorClass::Auth);
        assert!(body.contains("rejected the API key") && body.contains("voice on this computer"));
    }
}
