// SPDX-License-Identifier: GPL-3.0-only
//! Local `whisper-rs` backend. Compiled only with the `whisper-local` feature
//! since it vendors whisper.cpp (C++ build) and materially increases build
//! time.
//
// We hold the context mutex for the whole `transcribe` call (and
// likewise inside `prewarm`) by design: whisper.cpp inference borrows
// from the loaded `WhisperContext`, and serialising calls is the
// simplest way to avoid concurrent state misuse. Silence clippy.
#![allow(clippy::significant_drop_tightening)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Once;
use tracing::{debug, warn};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

/// Whether this build links a GPU-accelerated `ggml` backend whose first
/// inference call must materialise a large set of compute pipelines
/// (Vulkan `VkPipeline`, CUDA / HIP kernels, Metal pipeline state). On those
/// builds, `prewarm()` runs an extra silent-decode pass so the user does
/// not pay 5–10 s of pipeline-create cost on their first dictation.
/// CPU-only builds keep `prewarm()` as a cheap mmap.
#[cfg(any(
    feature = "accel-cuda",
    feature = "accel-metal",
    feature = "accel-vulkan",
    feature = "accel-hipblas",
    feature = "accel-coreml",
))]
const GPU_PREWARM: bool = true;
#[cfg(not(any(
    feature = "accel-cuda",
    feature = "accel-metal",
    feature = "accel-vulkan",
    feature = "accel-hipblas",
    feature = "accel-coreml",
)))]
const GPU_PREWARM: bool = false;

use crate::lang::LanguageSelection;
use crate::traits::{SpeechToText, TranscribeOptions, Transcription};

/// Install whisper-rs's tracing bridge once per process so whisper.cpp + GGML
/// logs flow through `tracing` (where they are filtered by the daemon's normal
/// log-level config) instead of being printed straight to stderr at every
/// transcription. The default CLI filter keeps whisper.cpp/GGML `info` chatter
/// hidden; users can re-enable it with an explicit `FONO_LOG` module filter
/// when debugging.
static WHISPER_LOG_INIT: Once = Once::new();

fn init_whisper_logging() {
    WHISPER_LOG_INIT.call_once(|| {
        whisper_rs::install_logging_hooks();
    });
}

pub struct WhisperLocal {
    model_path: PathBuf,
    ctx: Arc<Mutex<Option<WhisperContext>>>,
    threads: i32,
    /// Configured allow-list. Empty = unconstrained auto-detect.
    /// One = forced. Two or more = constrained auto-detect via
    /// `state.lang_detect` masked to this set.
    languages: Vec<String>,
    /// Optional per-language initial prompts. Keys are BCP-47 alpha-2
    /// codes (e.g. `"en"`, `"ro"`). Selected at call time based on
    /// the resolved language.
    prompts: HashMap<String, String>,
}

/// Built-in default prompt used when the model is English-only and
/// the user has not configured a custom `[stt.prompts].en`. Biases
/// Whisper away from training-set closers ("Thank you for watching")
/// without affecting accent / vocabulary.
const DEFAULT_EN_PROMPT: &str =
    "Professional dictation. Output exactly what the speaker says with proper \
     punctuation and capitalization.";

impl WhisperLocal {
    pub fn new(model_path: impl Into<PathBuf>) -> Self {
        Self::with_threads(model_path, num_cpus())
    }

    pub fn with_threads(model_path: impl Into<PathBuf>, threads: i32) -> Self {
        init_whisper_logging();
        Self {
            model_path: model_path.into(),
            ctx: Arc::new(Mutex::new(None)),
            threads,
            languages: Vec::new(),
            prompts: HashMap::new(),
        }
    }

    /// Builder: set the language allow-list. Codes are normalised
    /// (trimmed, lowercased, `"auto"` collapsed). See
    /// [`crate::lang::LanguageSelection`] for semantics.
    #[must_use]
    pub fn with_languages(mut self, codes: Vec<String>) -> Self {
        self.languages = codes;
        self
    }

    /// Builder: set the per-language initial-prompt map.
    #[must_use]
    pub fn with_prompts(mut self, prompts: HashMap<String, String>) -> Self {
        self.prompts = prompts;
        self
    }

    /// Returns true when the model file name carries Whisper's `.en`
    /// suffix (e.g. `ggml-small.en.bin`), indicating an English-only
    /// model.
    fn model_is_english_only(&self) -> bool {
        self.model_path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.contains(".en"))
    }

    /// Resolve the initial prompt for a given language and optional context hint.
    ///
    /// Merging rules:
    /// - If both a language prompt and a `context_hint` are present, concatenate
    ///   them: `"{lang_prompt} {hint}"`.
    /// - If only a `context_hint` is present (language is auto-detect / unknown),
    ///   still return the hint — context tokens don't bias language detection.
    /// - If neither is present, return `None`.
    /// - The merged result is truncated to 200 chars with a `warn!` if exceeded.
    fn resolve_prompt(&self, lang: Option<&str>, context_hint: Option<&str>) -> Option<String> {
        let lang_prompt: Option<String> = lang.and_then(|code| {
            if let Some(p) = self.prompts.get(code) {
                return Some(p.clone());
            }
            // English-only model + English audio + no custom prompt:
            // ship the built-in default to suppress the YouTube-flavoured
            // "Thank you" hallucination at minimal risk.
            if code == "en" && self.model_is_english_only() {
                return Some(DEFAULT_EN_PROMPT.to_string());
            }
            None
        });

        let merged: Option<String> = match (lang_prompt, context_hint) {
            (Some(lp), Some(hint)) => Some(format!("{lp} {hint}")),
            (Some(lp), None) => Some(lp),
            (None, Some(hint)) => Some(hint.to_string()),
            (None, None) => None,
        };

        if let Some(ref s) = merged {
            if s.len() > 200 {
                tracing::warn!("whisper initial_prompt truncated from {} to 200 chars", s.len());
                return Some(s.chars().take(200).collect());
            }
        }
        merged
    }

    /// Resolve the effective selection for a single call: a per-call
    /// `lang` override beats the configured allow-list, and the alias
    /// `"auto"` clears any constraint.
    fn effective_selection(&self, lang_override: Option<&str>) -> LanguageSelection {
        LanguageSelection::from_config(&self.languages).with_override(lang_override)
    }

    fn ensure_ctx(&self) -> Result<()> {
        let mut guard = self.ctx.lock().map_err(|_| anyhow!("whisper mutex poisoned"))?;
        if guard.is_none() {
            if let Some(why) = fono_core::hwcheck::local_models_unsupported() {
                return Err(anyhow!("{why}"));
            }
            let path = self.model_path.to_str().ok_or_else(|| anyhow!("non-UTF-8 model path"))?;
            let ctx = WhisperContext::new_with_params(path, WhisperContextParameters::default())
                .context("load whisper model")?;
            *guard = Some(ctx);
        }
        Ok(())
    }
}

#[async_trait]
impl SpeechToText for WhisperLocal {
    async fn transcribe(
        &self,
        pcm: &[f32],
        _sample_rate: u32,
        lang: Option<&str>,
    ) -> Result<Transcription> {
        self.ensure_ctx()?;
        let selection = self.effective_selection(lang);
        let threads = self.threads;
        let guard = self.ctx.lock().map_err(|_| anyhow!("whisper mutex poisoned"))?;
        let ctx = guard.as_ref().expect("ensure_ctx succeeded");

        // Resolve the single language code we'll lock the decoder to.
        // For `Auto` this stays `None` (full whisper auto-detect).
        // For `Forced` we use the code directly. For `AllowList` we
        // run an encoder-only `lang_detect` pass over the audio prefix
        // and argmax over the masked subset — that's the "banning"
        // mechanism that gives users multi-language dictation without
        // letting Whisper drift into unrelated languages.
        let resolved = resolve_language(ctx, &selection, pcm, threads)?;

        let prompt = self.resolve_prompt(resolved.code.as_deref(), None);
        let (text, post_lang) =
            decode_committed(ctx, pcm, threads, resolved.code.as_deref(), prompt.as_deref())?;
        // Surface the language whisper actually decoded against —
        // either our resolved pick or, for unconstrained auto, the
        // post-hoc lang id from the state. A pick we could not make
        // confidently is reported as no language at all.
        let detected = resolved.reported().or(post_lang);
        Ok(Transcription { text, language: detected, duration_ms: None })
    }

    /// Context-aware override: routes `opts.context_hint` into
    /// `resolve_prompt()` so Whisper's `initial_prompt` carries both the
    /// language-specific vocabulary and the app-context hint.
    async fn transcribe_with_opts(
        &self,
        pcm: &[f32],
        _sample_rate: u32,
        opts: &TranscribeOptions,
    ) -> Result<Transcription> {
        self.ensure_ctx()?;
        let lang = opts.lang_override.as_deref();
        let selection = self.effective_selection(lang);
        let threads = self.threads;
        let guard = self.ctx.lock().map_err(|_| anyhow!("whisper mutex poisoned"))?;
        let ctx = guard.as_ref().expect("ensure_ctx succeeded");

        let resolved = resolve_language(ctx, &selection, pcm, threads)?;

        // Resolve prompt with context_hint + keyword terms merged in.
        // Whisper has no keyword field; `initial_prompt` is the
        // spelling-bias channel, so the terms ride there.
        let hint = opts.folded_hint();
        let prompt = self.resolve_prompt(resolved.code.as_deref(), hint.as_deref());
        let (text, post_lang) =
            decode_committed(ctx, pcm, threads, resolved.code.as_deref(), prompt.as_deref())?;
        let detected = resolved.reported().or(post_lang);
        Ok(Transcription { text, language: detected, duration_ms: None })
    }

    fn name(&self) -> &'static str {
        "whisper-local"
    }

    fn is_local(&self) -> bool {
        true
    }

    async fn prewarm(&self) -> Result<()> {
        // mmap the model on a blocking thread so we don't park an
        // async executor for 200–600 ms (latency plan L2).
        //
        // On GPU-accelerated builds we additionally run a tiny silent
        // decode here so `whisper.cpp`'s backend materialises every
        // `VkPipeline` / CUDA kernel / Metal PSO it needs, allocates
        // the KV cache on-device, and primes the driver shader cache.
        // Without this, the first real dictation pays a 5–10 s
        // pipeline-create cost. CPU-only builds skip the silent decode
        // (`GPU_PREWARM = false`) since CPU TTFF is already in the
        // 100 ms range.
        let path = self.model_path.clone();
        let ctx = Arc::clone(&self.ctx);
        let threads = self.threads;
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut guard = ctx.lock().map_err(|_| anyhow!("whisper mutex poisoned"))?;
            if guard.is_none() {
                if let Some(why) = fono_core::hwcheck::local_models_unsupported() {
                    return Err(anyhow!("{why}"));
                }
                let p = path.to_str().ok_or_else(|| anyhow!("non-UTF-8 model path"))?;
                let c = WhisperContext::new_with_params(p, WhisperContextParameters::default())
                    .context("load whisper model")?;
                *guard = Some(c);
            }
            if GPU_PREWARM {
                if let Some(ctx) = guard.as_ref() {
                    // Best-effort: any failure here must not block the
                    // user from dictating, since a real non-silent
                    // buffer might still decode fine. Log at `debug!`
                    // so we can spot driver bugs without spamming the
                    // default log level.
                    if let Err(e) = run_silent_decode(ctx, threads) {
                        debug!("whisper prewarm: silent decode skipped: {e:#}");
                    }
                }
            }
            Ok(())
        })
        .await
        .context("whisper prewarm join")?
    }
}

/// True when this build sends Whisper to a GPU. Those decodes are fast
/// enough that the full encoder window costs almost nothing (measured
/// on a Vulkan build: 0.53–0.67 s vs 0.50 s for a 5.5 s clip), so they
/// always use it and never need the repetition fallback below. Shares
/// the build switch with [`GPU_PREWARM`].
const GPU_ENCODER: bool = GPU_PREWARM;

/// Encoder audio context (in mel frames) for one decode, or `None` to
/// leave Whisper's full 1500-frame (30 s) window in place.
///
/// Truncating the encoder window is a tempting speed win on short
/// clips, but it pushes decoding out of the distribution the model was
/// trained on. The same audio that transcribes cleanly at the full
/// window can come back as a repetition loop ("…语音识别模型…语音识别
/// 模型…"), a language-mixed fragment, or a hallucinated ending. The
/// failure band moves with the audio and the value chosen, so no
/// shortened setting is reliably safe; observed on Chinese and English
/// alike.
///
/// Policy:
/// * GPU builds always use the full window — the trim buys them nothing.
/// * A committed decode on a CPU build starts trimmed for speed, and
///   `decode_committed` re-decodes at the full window if the result
///   shows the loop (`looks_like_repetition_loop`).
/// * Only the transient preview lane trims and never retries; its text
///   is never committed.
///
/// ADR 0027 records the measurements behind this.
fn audio_ctx_frames(pcm_len: usize, committed: bool) -> Option<i32> {
    if committed || GPU_ENCODER {
        return None;
    }
    let duration_s = pcm_len as f32 / 16_000.0;
    if duration_s <= 0.0 || duration_s >= 30.0 {
        return None;
    }
    Some((((duration_s + 1.0) * 50.0).ceil() as i32).clamp(200, 1500))
}

/// One Whisper decode with the shared parameter set. Returns the text
/// and the post-hoc language id (used by the `Auto` path for history
/// rows).
fn decode_with_params(
    ctx: &WhisperContext,
    pcm: &[f32],
    threads: i32,
    lang: Option<&str>,
    prompt: Option<&str>,
    audio_ctx: Option<i32>,
) -> Result<(String, Option<String>)> {
    let mut state = ctx.create_state().context("create whisper state")?;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(threads);
    params.set_translate(false);
    if let Some(frames) = audio_ctx {
        params.set_audio_ctx(frames);
    }
    if let Some(l) = lang.filter(|l| *l != "auto") {
        params.set_language(Some(l));
    }
    // Hallucination guards. `whisper-rs::FullParams::new()` leaves these
    // disabled even though canonical whisper.cpp enables them by
    // default. Without these, Whisper-large/turbo readily hallucinate
    // "Thank you" / "Bye" / "you you you" on silent or low-volume
    // tails. Values match whisper.cpp defaults.
    params.set_no_speech_thold(0.6);
    params.set_logprob_thold(-1.0);
    params.set_temperature_inc(0.2);
    if let Some(p) = prompt {
        params.set_initial_prompt(p);
    }
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);

    state.full(params, pcm).context("whisper full()")?;
    let segments = state.full_n_segments();
    let mut text = String::new();
    for i in 0..segments {
        if let Some(seg) = state.get_segment(i) {
            if let Ok(s) = seg.to_str_lossy() {
                text.push_str(&s);
            }
        }
    }
    Ok((text.trim().to_string(), post_hoc_lang(&state)))
}

/// Decode a clip whose text can be committed.
///
/// CPU builds start with the trimmed window for speed. If the result
/// shows a repetition loop — the failure mode a trimmed window can
/// produce — the clip is decoded again with Whisper's full 30 s window,
/// and that second result is what gets committed. GPU builds skip the
/// trimmed window and the check entirely: the full window is already
/// their fast path.
fn decode_committed(
    ctx: &WhisperContext,
    pcm: &[f32],
    threads: i32,
    lang: Option<&str>,
    prompt: Option<&str>,
) -> Result<(String, Option<String>)> {
    let first =
        decode_with_params(ctx, pcm, threads, lang, prompt, audio_ctx_frames(pcm.len(), false))?;
    if GPU_ENCODER || !looks_like_repetition_loop(&first.0) {
        return Ok(first);
    }
    warn!(
        target: "fono_stt::whisper",
        "whisper repetition loop on a trimmed window; re-decoding {} samples with the full context",
        pcm.len()
    );
    decode_with_params(ctx, pcm, threads, lang, prompt, None)
}

/// Units compared for the repetition check: words for alphabetic
/// scripts, characters for CJK (which Whisper writes without spaces,
/// and sometimes with stray spaces that must not split the comparison).
fn repetition_units(text: &str) -> (Vec<String>, usize) {
    if text.chars().any(is_cjk_char) {
        let chars =
            text.chars().filter(|c| c.is_alphanumeric()).map(|c| c.to_lowercase().to_string());
        (chars.collect(), 8)
    } else {
        let words = text
            .split_whitespace()
            .filter(|w| w.chars().any(char::is_alphanumeric))
            .map(|w| {
                w.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
            })
            .collect();
        (words, 4)
    }
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c,
        '\u{3040}'..='\u{30FF}'      // kana
            | '\u{3400}'..='\u{4DBF}' // CJK extension A
            | '\u{4E00}'..='\u{9FFF}' // CJK unified ideographs
            | '\u{F900}'..='\u{FAFF}' // CJK compatibility ideographs
    )
}

/// True when `text` repeats a phrase verbatim, the signature of
/// Whisper's repetition loop. A `true` result means "re-decode this
/// clip at the full window", not "the speaker repeated themselves": a
/// legitimate repeat only costs one extra decode, because the full
/// window returns the same words.
fn looks_like_repetition_loop(text: &str) -> bool {
    let (units, n) = repetition_units(text);
    if units.len() < 2 * n {
        return false;
    }
    // One pass with a hash map keeps this cheap enough to run on every
    // committed decode; the slice comparison rules out a collision.
    let mut seen: HashMap<u64, usize> = HashMap::new();
    for i in 0..=units.len() - n {
        let hash = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            units[i..i + n].hash(&mut h);
            h.finish()
        };
        match seen.get(&hash) {
            Some(&first) if i >= first + n && units[first..first + n] == units[i..i + n] => {
                return true;
            }
            Some(_) => {}
            None => {
                seen.insert(hash, i);
            }
        }
    }
    false
}

/// Drive a single short, silent decode through the loaded
/// `WhisperContext` to force the GPU backend to materialise its
/// compute pipelines and on-device buffers. Returns `Err` only on
/// genuine API failures; the caller treats the error as a warning.
fn run_silent_decode(ctx: &WhisperContext, threads: i32) -> Result<()> {
    // 1.0 s of silence at 16 kHz. Long enough that the encoder runs a
    // full 30 s mel window (whisper.cpp pads internally) and the
    // decoder emits at least one no-speech token, which is what
    // touches the bulk of the per-shape pipeline variants.
    let silence = vec![0.0_f32; 16_000];
    let mut state = ctx.create_state().context("create whisper prewarm state")?;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(threads);
    params.set_translate(false);
    params.set_language(Some("en"));
    params.set_no_context(true);
    params.set_single_segment(true);
    params.set_temperature(0.0);
    params.set_no_speech_thold(0.6);
    params.set_logprob_thold(-1.0);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    state.full(params, &silence).context("whisper prewarm full()")?;
    Ok(())
}

fn num_cpus() -> i32 {
    // Default thread count for whisper.cpp. Use physical cores (not
    // logical / SMT siblings) clamped to 1..=16.
    //
    // Rationale (validated by 2026-05-19 perf-pass on ryzen-5950x):
    //   * whisper.cpp's GEMM kernels are FMA-bound. Each x86 physical
    //     core has one 256-bit FMA unit shared between its SMT
    //     siblings, so a second hyperthread cannot issue while the
    //     primary is computing. Running N=logical halves throughput on
    //     a SMT-on CPU (small batch RTF: 11.0 @ t=16 vs 5.77 @ t=32).
    //   * Beyond 16 threads the gains flatten and NUMA / cross-CCD
    //     traffic on Threadripper / Epyc actively hurts. The bench
    //     harness has used a hard cap of 16 since the Phase-0
    //     calibration.
    //   * Power users can override with `FONO_WHISPER_THREADS`; the
    //     bench binary already honours that env knob and this default
    //     keeps parity.
    let physical = physical_cores_or_logical();
    physical.clamp(1, 16) as i32
}

/// Best-effort physical core count. Linux: parse
/// `/proc/cpuinfo` for unique `(physical id, core id)` pairs. Other
/// platforms or unparseable cpuinfo: fall back to logical/2 when
/// logical is even and ≥ 2 (assumes SMT on; correct for nearly all
/// x86 desktops/laptops since ~2008) and to logical otherwise (Apple
/// Silicon, single-core VMs, etc.).
fn physical_cores_or_logical() -> usize {
    let logical = std::thread::available_parallelism().map(std::num::NonZero::get).unwrap_or(4);
    if let Ok(s) = std::fs::read_to_string("/proc/cpuinfo") {
        let mut pairs = std::collections::HashSet::new();
        let mut phys = None;
        let mut core = None;
        for line in s.lines() {
            if let Some(v) = line.strip_prefix("physical id\t: ") {
                phys = v.trim().parse::<u32>().ok();
            } else if let Some(v) = line.strip_prefix("core id\t: ") {
                core = v.trim().parse::<u32>().ok();
            } else if line.is_empty() {
                if let (Some(p), Some(c)) = (phys, core) {
                    pairs.insert((p, c));
                }
                phys = None;
                core = None;
            }
        }
        if !pairs.is_empty() {
            return pairs.len();
        }
    }
    // Fallback heuristic: assume SMT-on when logical is even and ≥ 2.
    // Wrong on Apple Silicon (no SMT, even logical count) — but Linux
    // is Fono's primary target and that branch is the cpuinfo path.
    if logical >= 2 && logical % 2 == 0 {
        logical / 2
    } else {
        logical
    }
}

// ---------------------------------------------------------------------
// Constrained language detection. The "ban languages outside the
// allow-list" mechanism: run an encoder-only `lang_detect` pass over
// the audio prefix, mask the resulting probability vector to the
// allow-list, argmax -- then pin the decoder to that single code via
// `params.set_language`. Whisper itself has no native multi-language
// constraint; this is the supported wrapper-layer enforcement.
// ---------------------------------------------------------------------

/// At most this many seconds of leading audio are fed to the
/// `lang_detect` encoder pass. Whisper internally only looks at the
/// first 30 s anyway; capping in the wrapper keeps very long buffers
/// from re-running the encoder over audio the detector won't use.
const LANG_DETECT_PREFIX_SAMPLES: usize = 16_000 * 30;

/// The language we lock the decoder to for one pipeline call, plus
/// whether the choice is solid enough to tell the rest of Fono about.
///
/// The two answers are deliberately separate. The decoder always needs
/// *some* code when an allow-list is configured — that is the whole
/// point of the feature — but downstream consumers use the reported
/// language to pick a TTS voice and to tell the assistant which
/// language to reply in. A coin-flip between the user's two languages
/// must not steer a conversation, so in that case we decode with our
/// best guess and report `None`.
#[derive(Debug, Clone, Default)]
struct LangPick {
    /// Code to force on the decoder; `None` means "let whisper decide".
    code: Option<String>,
    /// Whether [`Self::code`] should be reported to callers.
    trusted: bool,
}

impl LangPick {
    /// The code to report upwards: the pick when trusted, else nothing.
    fn reported(&self) -> Option<String> {
        self.trusted.then(|| self.code.clone()).flatten()
    }
}

/// Resolve the single language code we'll lock the decoder to for one
/// pipeline call. Returns an empty code for [`LanguageSelection::Auto`],
/// which keeps today's "let whisper auto-detect freely" behaviour.
fn resolve_language(
    ctx: &WhisperContext,
    selection: &LanguageSelection,
    pcm: &[f32],
    threads: i32,
) -> Result<LangPick> {
    match selection {
        LanguageSelection::Auto => Ok(LangPick { code: None, trusted: true }),
        LanguageSelection::Forced(c) => Ok(LangPick { code: Some(c.clone()), trusted: true }),
        LanguageSelection::AllowList(codes) => {
            let (code, trusted) = pick_from_allow_list(ctx, codes, pcm, threads)?;
            Ok(LangPick { code: Some(code), trusted })
        }
    }
}

/// Minimum detector probability for the winning allow-list entry. Below
/// this the audio does not resemble any allowed language (noise, music,
/// a third language), so the pick is a formality, not a finding.
const LANG_PICK_MIN_PROB: f32 = 0.10;
/// How far ahead of the runner-up the winner must be before we believe
/// it. Scale-free, so it works whether the detector is confident
/// overall or not: 0.60 vs 0.25 is a verdict, 0.31 vs 0.29 is a
/// coin flip. This is the exact shape of the "I switched to English
/// and it guessed Romanian" complaint.
const LANG_PICK_MIN_RATIO: f32 = 2.0;

/// Run `pcm_to_mel` + `lang_detect` on the first ~30 s of audio and
/// argmax over the allow-list. Falls back to the first allow-list
/// entry if the detector returns nonsense (negative probs, all-zero
/// row, unknown codes), so the worst-case "ban" still produces a
/// transcript in a known-allowed language.
fn pick_from_allow_list(
    ctx: &WhisperContext,
    codes: &[String],
    pcm: &[f32],
    threads: i32,
) -> Result<(String, bool)> {
    let prefix_len = pcm.len().min(LANG_DETECT_PREFIX_SAMPLES);
    let prefix = &pcm[..prefix_len];

    let mut state = ctx.create_state().context("create whisper state (lang_detect)")?;
    state.pcm_to_mel(prefix, threads as usize).context("whisper pcm_to_mel for lang_detect")?;
    let (_top_id, probs) =
        state.lang_detect(0, threads.max(1) as usize).context("whisper lang_detect")?;

    // Translate each user-supplied BCP-47 code to whisper's internal
    // language id, then argmax. Unknown codes are dropped with a warn.
    let mut best: Option<(f32, &str)> = None;
    let mut runner_up: f32 = 0.0;
    let mut considered = 0usize;
    for code in codes {
        let Some(id) = whisper_rs::get_lang_id(code) else {
            tracing::warn!("language allow-list contains unknown BCP-47 code {code:?}; skipping");
            continue;
        };
        let idx = id as usize;
        let prob = probs.get(idx).copied().unwrap_or(0.0);
        considered += 1;
        if best.is_none_or(|(p, _)| prob > p) {
            if let Some((p, _)) = best {
                runner_up = runner_up.max(p);
            }
            best = Some((prob, code.as_str()));
        } else {
            runner_up = runner_up.max(prob);
        }
    }

    if considered == 0 {
        // Every supplied code was unknown to whisper. Fall through to
        // the first entry as a deterministic last resort — and never
        // report a language we arrived at by shrugging.
        let fallback = codes.first().cloned().unwrap_or_default();
        tracing::warn!(
            "no language in allow-list {codes:?} is known to whisper; \
             falling back to {fallback:?} (transcript may be garbled)"
        );
        return Ok((fallback, false));
    }

    let (best_prob, best_code) = best.expect("considered > 0 implies Some(best)");
    // A single-entry allow-list has nothing to be unsure between — it
    // behaves as a forced language, so trust it.
    let decisive = considered == 1
        || (best_prob >= LANG_PICK_MIN_PROB && best_prob >= runner_up * LANG_PICK_MIN_RATIO);
    if decisive {
        tracing::debug!(
            target: "fono_stt::lang",
            "lang_detect picked {best_code} (p={best_prob:.3}, runner-up {runner_up:.3}) \
             from allow-list of {} codes",
            codes.len()
        );
    } else {
        tracing::info!(
            target: "fono_stt::lang",
            "lang_detect could not decide between the allowed languages \
             (best {best_code} p={best_prob:.3}, runner-up p={runner_up:.3}); \
             decoding as {best_code} but reporting no language"
        );
    }
    Ok((best_code.to_string(), decisive))
}

/// Best-effort post-decode language id read-back. Used for the `Auto`
/// path where we want history rows to record the language whisper
/// actually decoded against, not just `None`.
fn post_hoc_lang(state: &whisper_rs::WhisperState) -> Option<String> {
    let id = state.full_lang_id_from_state();
    if id < 0 {
        return None;
    }
    whisper_rs::get_lang_str(id).map(str::to_string)
}

// ---------------------------------------------------------------------
// Streaming impl. Plan R3.
// ---------------------------------------------------------------------

#[cfg(feature = "streaming")]
mod streaming_impl {
    #[allow(clippy::wildcard_imports)]
    use super::*;
    use std::time::{Duration, Instant};

    use async_trait::async_trait;
    use futures::stream::{BoxStream, StreamExt};
    use tokio::sync::mpsc;
    use tokio_stream::wrappers::UnboundedReceiverStream;

    use crate::streaming::{LocalAgreement, StreamFrame, StreamingStt, TranscriptUpdate};

    /// Minimum buffered audio (in samples at 16 kHz) before we run the
    /// preview lane. 0.8 s — small enough to hit a sub-400 ms TTFF after
    /// VAD onset, large enough that whisper does not hallucinate. Plan
    /// R3 / "adaptive chunking math".
    const PREVIEW_MIN_SAMPLES: usize = 16_000 * 8 / 10;
    /// Run the preview lane at most every `PREVIEW_MIN_INTERVAL` of
    /// wall-clock time so we don't peg the CPU on a long monologue.
    const PREVIEW_MIN_INTERVAL: Duration = Duration::from_millis(700);

    #[async_trait]
    impl StreamingStt for WhisperLocal {
        async fn stream_transcribe(
            &self,
            mut frames: BoxStream<'static, StreamFrame>,
            sample_rate: u32,
            lang: Option<String>,
        ) -> anyhow::Result<BoxStream<'static, TranscriptUpdate>> {
            self.ensure_ctx()?;

            let (tx, rx) = mpsc::unbounded_channel::<TranscriptUpdate>();
            // Selection seed for this entire stream. Constraint
            // resolution (allow-list -> single code) happens per
            // segment in `resolve_segment_lang` below so each segment
            // re-reads the prefix language; users routinely switch
            // languages mid-session and a stream-wide cache would lock
            // them into the first guess.
            let selection_seed = self.effective_selection(lang.as_deref());
            let started = Instant::now();
            let stt = self.clone_arc();

            tokio::spawn(async move {
                let mut segment_index: u32 = 0;
                let mut segment_pcm: Vec<f32> = Vec::with_capacity(16_000 * 30);
                let mut last_preview_at: Option<Instant> = None;
                let mut agreement = LocalAgreement::new();
                // Per-segment cached pick from `lang_detect`. We
                // detect on the first qualifying preview pass and
                // reuse the picked code for every subsequent decode
                // of this segment, resetting on SegmentBoundary/Eof.
                let mut segment_lang: Option<String> = None;

                while let Some(frame) = frames.next().await {
                    match frame {
                        StreamFrame::Pcm(chunk) => {
                            segment_pcm.extend_from_slice(&chunk);
                            // Decide whether to fire a preview pass.
                            let big_enough = segment_pcm.len() >= PREVIEW_MIN_SAMPLES;
                            let cooled =
                                last_preview_at.is_none_or(|t| t.elapsed() >= PREVIEW_MIN_INTERVAL);
                            if big_enough && cooled {
                                if segment_lang.is_none() {
                                    segment_lang =
                                        resolve_segment_lang(&stt, &selection_seed, &segment_pcm);
                                }
                                let preview_pcm = segment_pcm.clone();
                                let lang = segment_lang.clone();
                                let stt2 = Arc::clone(&stt);
                                let res = tokio::task::spawn_blocking(move || {
                                    decode_blocking(
                                        &stt2,
                                        &preview_pcm,
                                        sample_rate,
                                        lang.as_deref(),
                                        false,
                                    )
                                })
                                .await;
                                if let Ok(Ok(text)) = res {
                                    let tokens = whitespace_tokens(&text);
                                    agreement.observe(tokens.iter().cloned());
                                    let stable = agreement.stable().join(" ");
                                    let upd = TranscriptUpdate::preview(
                                        segment_index,
                                        if stable.is_empty() { text } else { stable },
                                        started.elapsed(),
                                    )
                                    .with_language(segment_lang.clone());
                                    if tx.send(upd).is_err() {
                                        return;
                                    }
                                }
                                last_preview_at = Some(Instant::now());
                            }
                        }
                        StreamFrame::SegmentBoundary | StreamFrame::Eof => {
                            // Dual-pass finalize: decode twice and keep
                            // the prefix both passes agreed on.
                            if !segment_pcm.is_empty() {
                                if segment_lang.is_none() {
                                    segment_lang =
                                        resolve_segment_lang(&stt, &selection_seed, &segment_pcm);
                                }
                                let final_text = finalize_segment(
                                    &stt,
                                    &segment_pcm,
                                    sample_rate,
                                    segment_lang.as_deref(),
                                )
                                .await;
                                let upd = TranscriptUpdate::finalize(
                                    segment_index,
                                    final_text,
                                    started.elapsed(),
                                )
                                .with_language(segment_lang.clone());
                                let _ = tx.send(upd);
                            }
                            segment_pcm.clear();
                            agreement.reset();
                            last_preview_at = None;
                            segment_lang = None;
                            segment_index += 1;
                            if matches!(frame, StreamFrame::Eof) {
                                break;
                            }
                        }
                    }
                }
            });

            Ok(UnboundedReceiverStream::new(rx).boxed())
        }

        fn name(&self) -> &'static str {
            <Self as crate::SpeechToText>::name(self)
        }

        fn is_local(&self) -> bool {
            true
        }
    }

    /// Resolve the allow-list to a single locked code for the current
    /// segment, calling `lang_detect` once. Returns the forced code
    /// directly, `None` for `Auto`, and the detector's pick for
    /// `AllowList`. Errors degrade to the allow-list's first entry so
    /// streaming never aborts mid-session over a transient detect
    /// failure.
    fn resolve_segment_lang(
        stt: &Arc<WhisperLocal>,
        selection: &LanguageSelection,
        pcm: &[f32],
    ) -> Option<String> {
        if matches!(selection, LanguageSelection::Auto) {
            return None;
        }
        let Ok(guard) = stt.ctx.lock() else {
            return selection.fallback_hint().map(str::to_string);
        };
        let Some(ctx) = guard.as_ref() else {
            return selection.fallback_hint().map(str::to_string);
        };
        match resolve_language(ctx, selection, pcm, stt.threads) {
            // The streaming lane needs a code to decode with, trusted or
            // not — a mid-stream chunk is short and the detector is
            // often unsure. Trust grading happens on the batch path,
            // which is what feeds the assistant's reply language.
            Ok(pick) => pick.code.or_else(|| selection.fallback_hint().map(str::to_string)),
            Err(e) => {
                tracing::warn!(
                    "lang_detect failed mid-stream ({e}); falling back to {:?}",
                    selection.fallback_hint()
                );
                selection.fallback_hint().map(str::to_string)
            }
        }
    }

    /// Dual-pass finalize for one segment: decode twice and keep the
    /// longest common token prefix. Each pass goes through the
    /// committed lane, so a repetition loop is re-decoded at the full
    /// encoder window before it can reach the transcript.
    async fn finalize_segment(
        stt: &Arc<WhisperLocal>,
        pcm: &[f32],
        sample_rate: u32,
        lang: Option<&str>,
    ) -> String {
        let mut agreement = LocalAgreement::new();
        let mut last_text = String::new();
        for _ in 0..2 {
            let pcm = pcm.to_vec();
            let lang = lang.map(str::to_string);
            let stt2 = Arc::clone(stt);
            let res = tokio::task::spawn_blocking(move || {
                decode_blocking(&stt2, &pcm, sample_rate, lang.as_deref(), true)
            })
            .await;
            if let Ok(Ok(text)) = res {
                let toks = whitespace_tokens(&text);
                agreement.observe(toks.iter().cloned());
                last_text = text;
            }
        }
        let stable = agreement.stable().join(" ");
        if stable.is_empty() {
            last_text
        } else {
            stable
        }
    }

    /// Helper used by the streaming task to invoke whisper from a
    /// blocking thread. `committed` selects the retry policy: the
    /// finalize lane gets `decode_committed` (trimmed window, re-decoded
    /// at full context if it loops); the preview lane gets one trimmed
    /// decode and never retries.
    fn decode_blocking(
        stt: &Arc<WhisperLocal>,
        pcm: &[f32],
        _sample_rate: u32,
        lang: Option<&str>,
        committed: bool,
    ) -> anyhow::Result<String> {
        let guard = stt.ctx.lock().map_err(|_| anyhow!("whisper mutex poisoned"))?;
        let ctx = guard.as_ref().expect("ensure_ctx already called");
        let lang_code = lang.filter(|l| *l != "auto");
        let prompt = stt.resolve_prompt(lang_code, None);
        let text = if committed {
            decode_committed(ctx, pcm, stt.threads, lang, prompt.as_deref())?.0
        } else {
            decode_with_params(
                ctx,
                pcm,
                stt.threads,
                lang,
                prompt.as_deref(),
                audio_ctx_frames(pcm.len(), false),
            )?
            .0
        };
        Ok(strip_whisper_artifacts(text.trim()))
    }

    fn whitespace_tokens(s: &str) -> Vec<String> {
        s.split_whitespace().map(ToString::to_string).collect()
    }

    /// Filter out whisper meta-tokens emitted on silence / non-speech
    /// audio. Whisper-large/medium/small were trained on transcripts
    /// that bracket non-verbal segments with all-caps tags like
    /// `[BLANK_AUDIO]`, `[MUSIC PLAYING]`, `[SILENCE]`, `(applause)`,
    /// or `*coughing*`. When the user pauses or there's ambient noise,
    /// these leak into the transcript and are visually noisy in the
    /// overlay (and worse — get injected as text into the focused app).
    ///
    /// Strategy: drop any all-uppercase or "(verb)" parenthetical /
    /// bracketed run that consists only of letters, spaces, and
    /// underscores. Real bracketed content the user dictated (e.g.
    /// "see RFC 1234" or "[TODO] write tests") survives because it's
    /// not all-uppercase pseudo-tokens.
    fn strip_whisper_artifacts(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let c = bytes[i] as char;
            if c == '[' || c == '(' || c == '*' {
                let close = match c {
                    '[' => ']',
                    '(' => ')',
                    _ => '*',
                };
                if let Some(end) = s[i + 1..].find(close) {
                    let inner = &s[i + 1..i + 1 + end];
                    if is_meta_token(inner) {
                        i += 1 + end + 1;
                        // Eat one trailing space so we don't leave
                        // a double-space hole.
                        while i < bytes.len() && bytes[i] == b' ' {
                            i += 1;
                        }
                        continue;
                    }
                }
            }
            out.push(c);
            i += 1;
        }
        out.trim().to_string()
    }

    fn is_meta_token(inner: &str) -> bool {
        if inner.is_empty() {
            return false;
        }
        // Letters, spaces, and underscores only — and at least one
        // alphabetic letter. Whisper meta-tokens never contain
        // digits or sentence punctuation.
        let valid = inner.chars().all(|ch| ch.is_ascii_alphabetic() || ch == ' ' || ch == '_');
        if !valid {
            return false;
        }
        let alpha = inner.chars().filter(char::is_ascii_alphabetic);
        let upper_only = alpha.clone().all(|c| c.is_ascii_uppercase());
        let lower_only = alpha.clone().all(|c| c.is_ascii_lowercase());
        // Treat as meta if it's all-uppercase ([BLANK_AUDIO],
        // [MUSIC PLAYING]) OR all-lowercase short verb-like
        // ((applause), (coughing), (laughs)). Mixed case is treated
        // as user content and preserved.
        upper_only || (lower_only && inner.len() <= 24)
    }

    impl WhisperLocal {
        fn clone_arc(&self) -> Arc<Self> {
            Arc::new(Self {
                model_path: self.model_path.clone(),
                ctx: Arc::clone(&self.ctx),
                threads: self.threads,
                languages: self.languages.clone(),
                prompts: self.prompts.clone(),
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::strip_whisper_artifacts;

        #[test]
        fn strips_uppercase_bracketed_meta() {
            assert_eq!(strip_whisper_artifacts("[BLANK_AUDIO]"), "");
            assert_eq!(strip_whisper_artifacts("[MUSIC PLAYING]"), "");
            assert_eq!(strip_whisper_artifacts("[SILENCE]"), "");
            assert_eq!(strip_whisper_artifacts("hello [BLANK_AUDIO] world"), "hello world");
        }

        #[test]
        fn strips_lowercase_parenthetical_verbs() {
            assert_eq!(strip_whisper_artifacts("(applause)"), "");
            assert_eq!(strip_whisper_artifacts("(coughing)"), "");
            assert_eq!(strip_whisper_artifacts("hello (laughs) world"), "hello world");
        }

        #[test]
        fn preserves_mixed_case_user_content() {
            // Mixed case → user dictated "see Fig 3", whisper rendered it.
            assert_eq!(strip_whisper_artifacts("see (Fig 3)"), "see (Fig 3)");
            assert_eq!(strip_whisper_artifacts("note [version 2]"), "note [version 2]");
        }

        #[test]
        fn strips_all_caps_bracketed_even_if_user_might_have_meant_them() {
            // Trade-off: a user dictating "open bracket TODO close
            // bracket" almost certainly won't get whisper to emit
            // "[TODO]"; whisper meta-tokens are the dominant cause of
            // all-caps bracketed runs in transcripts. Strip them.
            assert_eq!(strip_whisper_artifacts("[TODO]"), "");
        }

        #[test]
        fn collapses_double_spaces_after_strip() {
            assert_eq!(strip_whisper_artifacts("hello [BLANK_AUDIO]  world"), "hello world");
        }

        #[test]
        fn empty_brackets_are_left_alone() {
            assert_eq!(strip_whisper_artifacts("[]"), "[]");
        }

        #[test]
        fn unmatched_bracket_is_preserved() {
            assert_eq!(strip_whisper_artifacts("hello ["), "hello [");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{audio_ctx_frames, looks_like_repetition_loop, GPU_ENCODER};

    /// The bug this guards: a decode whose text is committed must never
    /// run on a trimmed window unless it is re-decoded on a loop. The
    /// `committed` flag forces the full 30 s window.
    #[test]
    fn committed_decodes_keep_the_full_audio_context() {
        assert_eq!(audio_ctx_frames(16_000 * 6, true), None);
        assert_eq!(audio_ctx_frames(16_000 * 29, true), None);
    }

    /// Preview text is transient, so that lane may still trim the
    /// window for latency — on CPU builds, where the trim buys speed.
    #[test]
    fn preview_decodes_size_the_window_to_the_clip() {
        if GPU_ENCODER {
            // GPU builds always use the full window, even for previews.
            assert_eq!(audio_ctx_frames(16_000 * 555 / 100, false), None);
            return;
        }
        // 5.55 s + 1 s margin ≈ 328 mel frames at 50 fps.
        assert_eq!(audio_ctx_frames(16_000 * 555 / 100, false), Some(328));
        // Very short clips clamp at the 200-frame floor.
        assert_eq!(audio_ctx_frames(1, false), Some(200));
        // 30 s and longer already span the whole window.
        assert_eq!(audio_ctx_frames(16_000 * 30, false), None);
    }

    /// Real corrupted rows from `history.sqlite` (the raw text, before
    /// polish). Every one of these looped; the check must catch them.
    #[test]
    fn detects_the_repetition_loops_from_real_history() {
        // A single Chinese sentence repeated four times.
        assert!(looks_like_repetition_loop(
            "今天天气怎么样帮我查一下今天的天气预报今天天气怎么样帮我查一下今天的天气预报\
             今天天气怎么样帮我查一下今天的天气预报今天天气怎么样帮我查一下今天的天气预报\
             今天天气怎么样帮我查一下今天的天气预报今天天气怎么样帮我查一下今天的天气预报\
             今天天气怎么样帮我查一下今天的天气预报今天天气预报帮我查一下今天的天气预报\
             今天天气预报帮我查一下今天的天气预报今天天气预报今天天气预报今天天气预报\
             帮我查一下今天的天气预报"
        ));
        // Short clause repeated twice.
        assert!(looks_like_repetition_loop("查询一下明天的天气查询一下明天的天气"));
        // Same, with stray spaces inserted by Whisper: still character mode.
        assert!(looks_like_repetition_loop("查询一下明天的天气 查询一下明天的天气"));
        assert!(looks_like_repetition_loop(
            "告诉我今天天气怎么样今天天气不好雾霾大的很到现在还没有散掉\
             今天天气不好雾霾大的很到现在还没有散掉"
        ));
        // English wake-phrase loop.
        assert!(looks_like_repetition_loop(
            "hey, Lucy, hey, Lucy, hey, Lucy, hey, Lucy, hey, Lucy, hey, Lucy,"
        ));
        // Full English sentence repeated twice.
        assert!(looks_like_repetition_loop(
            "And so my fellow Americans, ask not what your country can do for you, \
             ask what you can do for your country. And so my fellow Americans, ask not \
             what your country can do for you, ask what you can do for your country."
        ));
    }

    /// Clean rows from the same database: no false positives.
    #[test]
    fn clean_transcripts_do_not_look_like_loops() {
        assert!(!looks_like_repetition_loop(
            "好消息,现在似乎已经没有通知误报的情况了,看起来你的修复起了作用。"
        ));
        assert!(!looks_like_repetition_loop(
            "测完,告诉我,我在同日志,确认拒绝通过的比例,看是否需要把灵敏度调高一点,减少stt调用。"
        ));
        assert!(!looks_like_repetition_loop("明天的天气怎么样帮我查询一下明天是上海市的天气预报"));
        assert!(!looks_like_repetition_loop("好 好 好 好 好"));
        assert!(!looks_like_repetition_loop(""));
        assert!(!looks_like_repetition_loop("yes"));
    }
}
