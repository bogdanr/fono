// SPDX-License-Identifier: GPL-3.0-only
//! Cloud pass-through proxy for the OpenAI surface (ADR 0036).
//!
//! When the served assistant backend is an OpenAI-compatible cloud
//! provider, the OpenAI-surface handlers forward the client's request
//! **verbatim** to the upstream provider instead of adapting it through
//! the `Assistant` trait. This preserves full wire fidelity — every
//! model, tool/function-calling, vision, and request parameter passes
//! through untouched — for near-zero code, and unlocks cloud
//! tool-calling (the Home Assistant device-control path).
//!
//! The only mutation Fono makes to the request body is the `model` field:
//! it is filled in when the client omits it, and replaced when it names
//! no model the upstream offers (such as `fono`, the name Fono advertises
//! for its own assistant). The API key is injected on
//! the outbound leg (never exposed to the client). The adapter remains
//! the universal floor for everything that is not proxyable (local
//! llama.cpp, Anthropic, realtime, and the Ollama-native surface).

use std::collections::HashSet;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use fono_assistant::CloudUpstream;
use futures::StreamExt;
use http_body_util::{BodyExt, StreamBody};
use hyper::body::Frame;
use hyper::{Response, StatusCode};

use super::access_log::ReqLog;
use super::{full, openai_error, ResBody};

/// Shared outbound client (connection pool reused across requests).
fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}

/// The two fields Fono reads from a proxied request. Everything else is
/// skipped without being built into a tree.
#[derive(serde::Deserialize)]
struct Peek {
    #[serde(default)]
    model: serde_json::Value,
    #[serde(default)]
    stream: serde_json::Value,
}

/// A request body ready to send upstream.
struct Outbound {
    body: Bytes,
    /// The model the upstream will see, for the access log.
    model: String,
    stream: bool,
}

/// Prepare a client's request body for the upstream.
///
/// The body goes out byte for byte as the client wrote it. The one
/// exception is `model`: it is set to `fallback` when the client omitted
/// or blanked it, or when `offered` says the upstream has no such model,
/// and even then every other field keeps its original bytes.
///
/// Parsing the body into a tree and writing it back would not do: the
/// writer sorts object keys, so a tool whose parameters the client
/// declared as `oldString, newString` would reach the model as
/// `newString, oldString`, and a model fills arguments in declared order.
///
/// Split out from `forward_chat` so the scope limit can be asserted
/// without a network call. Fono suppresses hidden reasoning on its *own*
/// assistant requests, because thinking dominates time-to-first-token on
/// the action path — but a client pointing at Fono's LLM server is not
/// Fono's assistant, and forcing that preference on it would silently
/// degrade a caller that wanted the model to think.
fn outbound(
    body: Bytes,
    fallback: &str,
    offered: impl Fn(&str) -> bool,
) -> serde_json::Result<Outbound> {
    let peek: Peek = serde_json::from_slice(&body)?;
    let stream = peek.stream.as_bool().unwrap_or(false);
    if let Some(m) = peek.model.as_str().filter(|s| !s.is_empty() && offered(s)) {
        return Ok(Outbound { model: m.to_owned(), body, stream });
    }
    let model_json = serde_json::value::to_raw_value(fallback)?;
    // A body that is valid JSON but not an object has no `model` to set;
    // it goes out as it came and the upstream rejects it.
    let rewritten = serde_json::from_slice::<
        std::collections::BTreeMap<String, &serde_json::value::RawValue>,
    >(&body)
    .ok()
    .map(|mut fields| {
        fields.insert("model".to_owned(), &model_json);
        serde_json::to_vec(&fields)
    })
    .transpose()?;
    Ok(Outbound { body: rewritten.map_or(body, Bytes::from), model: fallback.to_owned(), stream })
}

/// How long the upstream's model list is reused before it is fetched again.
const MODEL_LIST_TTL: Duration = Duration::from_secs(600);

/// The model ids `upstream` lists at its `/models` endpoint, cached for
/// [`MODEL_LIST_TTL`]. `None` when the list can't be had, in which case
/// every model the client names is passed through.
async fn offered_models(upstream: &CloudUpstream) -> Option<Arc<HashSet<String>>> {
    type Cache = Mutex<Option<(String, Instant, Arc<HashSet<String>>)>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let url = upstream.models_url.as_ref()?;
    let cache = CACHE.get_or_init(Mutex::default);
    if let Some((u, at, ids)) = cache.lock().ok()?.as_ref() {
        if u == url && at.elapsed() < MODEL_LIST_TTL {
            return Some(Arc::clone(ids));
        }
    }
    let mut req = client().get(url).timeout(Duration::from_secs(5));
    if !upstream.api_key.is_empty() {
        req = req.bearer_auth(&upstream.api_key);
    }
    let resp = req.send().await.ok()?.error_for_status().ok()?;
    let list: serde_json::Value = resp.json().await.ok()?;
    let ids: HashSet<String> = list
        .get("data")?
        .as_array()?
        .iter()
        .filter_map(|m| m.get("id")?.as_str())
        .map(|id| id.strip_prefix("models/").unwrap_or(id).to_owned())
        .collect();
    let ids = Arc::new(ids);
    *cache.lock().ok()? = Some((url.clone(), Instant::now(), Arc::clone(&ids)));
    Some(ids)
}

/// `true` when a client's `model` should reach the upstream: it isn't the
/// name Fono advertises for itself, and the upstream lists it (or its list
/// is unavailable).
fn model_is_offered(model: &str, served_name: &str, offered: Option<&HashSet<String>>) -> bool {
    model != served_name
        && offered.is_none_or(|ids| ids.contains(model.strip_prefix("models/").unwrap_or(model)))
}

/// Forward a `/v1/chat/completions` request body to the cloud upstream
/// and relay the response (SSE stream or single JSON) back verbatim.
pub async fn forward_chat(
    upstream: &CloudUpstream,
    served_name: &str,
    body: Bytes,
    log: &mut ReqLog,
) -> Response<ResBody> {
    let offered = offered_models(upstream).await;
    let out = match outbound(body, &upstream.model, |m| {
        model_is_offered(m, served_name, offered.as_deref())
    }) {
        Ok(o) => o,
        Err(e) => {
            return openai_error(StatusCode::BAD_REQUEST, &format!("invalid JSON body: {e}"));
        }
    };
    let stream = out.stream;
    log.set_model(out.model);

    let mut req = client()
        .post(&upstream.chat_url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(out.body);
    if !upstream.api_key.is_empty() {
        req = req.bearer_auth(&upstream.api_key);
    }
    if stream {
        req = req.header(reqwest::header::ACCEPT, "text/event-stream");
    }
    match req.send().await {
        Ok(resp) => relay(resp, stream, log).await,
        Err(e) => {
            tracing::warn!(target: "fono::llm::server", "proxy upstream request failed: {e:#}");
            openai_error(StatusCode::BAD_GATEWAY, &format!("upstream request failed: {e}"))
        }
    }
}

/// Upstream response headers a client needs to behave well: how long to
/// wait after a rate limit. Without them an agent that was told to back
/// off retries at once and is refused again.
const RELAYED_HEADERS: [&str; 2] = ["retry-after", "retry-after-ms"];

/// Start a response carrying the upstream's status, content type (or
/// `fallback_type`) and [`RELAYED_HEADERS`].
fn relayed_head(
    resp: &reqwest::Response,
    status: StatusCode,
    fallback_type: &str,
) -> hyper::http::response::Builder {
    let text = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok());
    let mut head = Response::builder()
        .status(status)
        .header(hyper::header::CONTENT_TYPE, text("content-type").unwrap_or(fallback_type));
    for name in RELAYED_HEADERS {
        if let Some(value) = text(name) {
            head = head.header(name, value);
        }
    }
    head
}

/// Proxy `GET /v1/models` to the provider's `/models` endpoint so
/// clients discover the full catalogue. Returns `None` (caller falls
/// back to a single-model list) when no URL is derivable or the upstream
/// call fails.
pub async fn forward_models(upstream: &CloudUpstream) -> Option<Response<ResBody>> {
    let url = upstream.models_url.as_ref()?;
    let mut req = client().get(url);
    if !upstream.api_key.is_empty() {
        req = req.bearer_auth(&upstream.api_key);
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.bytes().await.ok()?;
    Some(
        Response::builder()
            .status(StatusCode::OK)
            .header(hyper::header::CONTENT_TYPE, "application/json")
            .body(full(body))
            .expect("proxy models response builder"),
    )
}

/// Relay a `reqwest` response into a hyper response, streaming the body
/// through unchanged (SSE) or buffering it (single JSON). The upstream
/// status code and content-type are preserved. For streaming responses
/// the access line is emitted from the relay task (ttft = first frame);
/// non-streaming responses are finalised by `route()`.
async fn relay(resp: reqwest::Response, stream: bool, log: &mut ReqLog) -> Response<ResBody> {
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);

    if stream {
        let head = relayed_head(&resp, status, "text/event-stream");
        let mut slog = log.defer(false);
        slog.set_status(status.as_u16());
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Bytes>(32);
        tokio::spawn(async move {
            let mut s = resp.bytes_stream();
            while let Some(item) = s.next().await {
                match item {
                    Ok(b) => {
                        slog.on_frame();
                        if tx.send(b).await.is_err() {
                            break; // client hung up
                        }
                    }
                    Err(e) => {
                        tracing::warn!(target: "fono::llm::server", "proxy stream error: {e:#}");
                        break;
                    }
                }
            }
            slog.emit();
        });
        let body_stream = futures::stream::poll_fn(move |cx| {
            rx.poll_recv(cx).map(|opt| opt.map(|b| Ok::<Frame<Bytes>, Infallible>(Frame::data(b))))
        });
        let body: ResBody = BodyExt::boxed(StreamBody::new(body_stream));
        return head
            .header(hyper::header::CACHE_CONTROL, "no-cache")
            .body(body)
            .expect("proxy stream response builder");
    }

    let head = relayed_head(&resp, status, "application/json");
    match resp.bytes().await {
        Ok(b) => head.body(full(b)).expect("proxy response builder"),
        Err(e) => openai_error(StatusCode::BAD_GATEWAY, &format!("reading upstream response: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::{model_is_offered, outbound};
    use bytes::Bytes;
    use std::collections::HashSet;

    fn json(body: &Bytes) -> serde_json::Value {
        serde_json::from_slice(body).expect("outbound body is JSON")
    }

    /// A request naming a model the upstream offers goes out as the very
    /// bytes the client sent — spacing, key order and all.
    #[test]
    fn a_request_with_a_known_model_is_forwarded_byte_for_byte() {
        let sent = Bytes::from_static(
            br#"{ "stream": true, "model": "m", "tools": [{"zeta": 1, "alpha": 2}] }"#,
        );
        let out = outbound(sent.clone(), "fono-default", |_| true).unwrap();
        assert_eq!(out.body, sent);
        assert_eq!(out.model, "m");
        assert!(out.stream);
    }

    /// Replacing the model must not disturb anything else. A tool's
    /// parameters reach the model in the order the client declared them;
    /// sorting them would put `newString` ahead of `oldString`.
    #[test]
    fn replacing_the_model_leaves_every_other_field_as_written() {
        let tools = r#"[{"oldString": {"type":  "string"}, "newString": 1.50}]"#;
        let sent = Bytes::from(format!(r#"{{"model": "fono", "tools": {tools}}}"#));
        let out = outbound(sent, "real-model", |m| m != "fono").unwrap();
        let text = std::str::from_utf8(&out.body).unwrap();
        assert!(text.contains(tools), "tools were rewritten: {text}");
        assert_eq!(json(&out.body)["model"], "real-model");
        assert_eq!(out.model, "real-model");
        assert!(!out.stream);
    }

    /// A client's request body reaches the upstream provider carrying
    /// exactly what the client wrote, plus a model when it omitted one.
    ///
    /// The counterpart test in `fono-assistant` asserts that Fono's *own*
    /// assistant requests suppress hidden reasoning, because thinking is
    /// the largest single cost on the action path. This one draws the line
    /// around that: someone pointing their editor or their agent at Fono's
    /// LLM server is not Fono's assistant. Forcing `reasoning_effort` or
    /// `enable_thinking` on them here would quietly degrade a caller who
    /// wanted the model to think, and they would have no way to see why.
    #[test]
    fn a_proxied_request_keeps_the_thinking_settings_the_client_chose() {
        for model in ["some-reasoning-model", ""] {
            let sent = serde_json::json!({
                "model": model,
                "reasoning_effort": "high",
                "messages": [],
            });
            let out = outbound(sent.to_string().into(), "fono-default", |_| true).unwrap();
            let json = json(&out.body);
            assert_eq!(json["reasoning_effort"], "high", "Fono must not lower the client's effort");
            assert!(
                json.get("think").is_none(),
                "Fono must not inject a switch the client omitted"
            );
            assert!(json.get("chat_template_kwargs").is_none());
        }
    }

    /// The one mutation Fono is allowed to make (ADR 0036), and only when
    /// the client left the field out or blank.
    #[test]
    fn a_missing_model_is_filled_in_and_nothing_else_is() {
        for absent in [serde_json::json!({"messages": []}), serde_json::json!({"model": ""})] {
            let out = outbound(absent.to_string().into(), "fono-default", |_| true).unwrap();
            let json = json(&out.body);
            assert_eq!(out.model, "fono-default");
            assert_eq!(json["model"], "fono-default");
            assert!(json.get("reasoning_effort").is_none());
        }
    }

    /// `fono`, the name Fono advertises, and models the upstream doesn't
    /// list are replaced by the configured model.
    #[test]
    fn unknown_models_and_the_advertised_name_use_the_configured_model() {
        let ids: HashSet<String> = ["gemini-2.5-flash".to_string()].into();
        let offered = |m: &str| model_is_offered(m, "fono", Some(&ids));
        for model in ["fono", "gpt-4o"] {
            let sent = serde_json::json!({ "model": model });
            let out = outbound(sent.to_string().into(), "gemini-2.5-pro", offered).unwrap();
            assert_eq!(out.model, "gemini-2.5-pro");
            assert_eq!(json(&out.body)["model"], "gemini-2.5-pro");
        }
        let sent = Bytes::from_static(br#"{"model":"models/gemini-2.5-flash"}"#);
        let out = outbound(sent.clone(), "x", offered).unwrap();
        assert_eq!(out.model, "models/gemini-2.5-flash");
        assert_eq!(out.body, sent);
        // Without a model list every name except Fono's own goes through.
        assert!(model_is_offered("anything", "fono", None));
        assert!(!model_is_offered("fono", "fono", None));
    }

    /// Anything that is not JSON is refused here rather than sent on.
    #[test]
    fn a_body_that_is_not_json_is_an_error() {
        assert!(outbound(Bytes::from_static(b"{\"model\": "), "x", |_| true).is_err());
    }
}
