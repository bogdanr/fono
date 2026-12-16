// SPDX-License-Identifier: GPL-3.0-only
//! Leading/trailing silence trim for PCM buffers fed to STT.
//!
//! Whisper compute scales linearly with audio length — a 5-second
//! utterance with 1.5 s of tail silence costs ~30 % more wall-clock
//! than the same utterance with the silence trimmed. See latency plan
//! tasks L11 and L12.
//!
//! Algorithm: split the buffer into fixed-size frames, compute RMS
//! energy per frame, then walk inward from each end skipping frames
//! whose RMS is below `threshold`. A small `pad_ms` keeps the first
//! and last spoken frames intact so we don't clip consonants.

/// Configuration for [`trim_silence`].
#[derive(Debug, Clone, Copy)]
pub struct TrimConfig {
    /// Sample rate of the input PCM in Hz.
    pub sample_rate: u32,
    /// Frame size in milliseconds. 20 ms (320 samples @ 16 kHz) is a
    /// reasonable default — small enough for tight trims, large enough
    /// that one stray sample doesn't flip a frame's verdict.
    pub frame_ms: u32,
    /// RMS energy threshold below which a frame counts as silence.
    /// 0.005 ≈ -46 dBFS — quiet rooms register slightly under this.
    pub threshold: f32,
    /// Pre/post padding around the speech region, in milliseconds, so
    /// trim doesn't clip consonants at boundaries.
    pub pad_ms: u32,
}

impl Default for TrimConfig {
    fn default() -> Self {
        Self { sample_rate: 16_000, frame_ms: 20, threshold: 0.005, pad_ms: 60 }
    }
}

/// Returns a trimmed view (`start..end`) of `pcm` with leading/trailing
/// silence removed. If the entire buffer is silent, returns the original
/// `(0, pcm.len())` so the caller can still pass it through (Whisper
/// will return empty text and the orchestrator will notify-rust).
#[must_use]
pub fn trim_silence(pcm: &[f32], cfg: TrimConfig) -> (usize, usize) {
    if pcm.is_empty() {
        return (0, 0);
    }
    let frame_len = ((cfg.sample_rate as u64) * (cfg.frame_ms as u64) / 1000) as usize;
    if frame_len == 0 || pcm.len() <= frame_len {
        return (0, pcm.len());
    }
    let pad = ((cfg.sample_rate as u64) * (cfg.pad_ms as u64) / 1000) as usize;

    let mut first = None;
    let mut last = None;
    let total_frames = pcm.len() / frame_len;
    for i in 0..total_frames {
        let s = i * frame_len;
        let e = s + frame_len;
        let rms = rms(&pcm[s..e]);
        if rms >= cfg.threshold {
            if first.is_none() {
                first = Some(s);
            }
            last = Some(e);
        }
    }

    match (first, last) {
        (Some(f), Some(l)) => {
            let start = f.saturating_sub(pad);
            let end = (l + pad).min(pcm.len());
            (start, end)
        }
        _ => (0, pcm.len()),
    }
}

fn rms(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = frame.iter().map(|x| x * x).sum();
    (sum_sq / frame.len() as f32).sqrt()
}

/// Seconds of `pcm` spent in frames at or above the silence threshold
/// [`trim_silence`] uses: how much speech a capture holds, however much
/// silence surrounds or interrupts it.
#[must_use]
pub fn speech_secs(pcm: &[f32], sample_rate: u32) -> f32 {
    let cfg = TrimConfig { sample_rate, ..Default::default() };
    let frame_len = (u64::from(sample_rate) * u64::from(cfg.frame_ms) / 1000) as usize;
    if frame_len == 0 {
        return 0.0;
    }
    let loud = pcm.chunks_exact(frame_len).filter(|f| rms(f) >= cfg.threshold).count();
    (loud * frame_len) as f32 / sample_rate as f32
}

/// Trim leading/trailing silence and hand back a buffer ready for STT,
/// borrowing when there was nothing to remove.
///
/// The one place every speech path goes through, so silence handling is
/// decided once. Dictation trimmed and the voice assistant did not,
/// which cost the assistant twice over: whisper spends its language
/// decision on the first 30 s of mel frames, so room noise and a
/// three-second silent tail dilute the verdict, and a silent tail is
/// exactly where whisper invents a sign-off it never heard.
///
/// `enabled` mirrors the `[audio].trim_silence` setting; when false the
/// buffer passes through untouched. Returns the trimmed audio and the
/// time the scan took, for the caller's metrics.
#[must_use]
pub fn trim_for_stt(
    pcm: &[f32],
    sample_rate: u32,
    enabled: bool,
) -> (std::borrow::Cow<'_, [f32]>, std::time::Duration) {
    if !enabled {
        return (std::borrow::Cow::Borrowed(pcm), std::time::Duration::ZERO);
    }
    let started = std::time::Instant::now();
    let (s, e) = trim_silence(pcm, TrimConfig { sample_rate, ..Default::default() });
    let took = started.elapsed();
    if s == 0 && e == pcm.len() {
        (std::borrow::Cow::Borrowed(pcm), took)
    } else {
        (std::borrow::Cow::Owned(pcm[s..e].to_vec()), took)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pulse(prefix: usize, body: usize, suffix: usize) -> Vec<f32> {
        let mut v = vec![0.0_f32; prefix];
        v.extend(std::iter::repeat_n(0.5_f32, body));
        v.extend(std::iter::repeat_n(0.0_f32, suffix));
        v
    }

    #[test]
    fn speech_secs_counts_only_the_loud_frames() {
        // 1 s silence + 0.5 s body + 1 s silence @ 16 kHz.
        assert!((speech_secs(&pulse(16_000, 8_000, 16_000), 16_000) - 0.5).abs() < 1e-6);
        // A capture of nothing but silence holds no speech, however long.
        assert!(speech_secs(&vec![0.0; 64_000], 16_000).abs() < 1e-6);
        assert!(speech_secs(&[], 16_000).abs() < 1e-6);
    }

    #[test]
    fn trims_leading_and_trailing_silence() {
        let cfg = TrimConfig::default();
        // 1s silence + 0.5s body + 1s silence @ 16 kHz
        let pcm = pulse(16_000, 8_000, 16_000);
        let (s, e) = trim_silence(&pcm, cfg);
        // Body is roughly 16_000..24_000; trim should be a strict subset
        // of the original buffer and contain the entire speech region.
        assert!(s < 16_000, "expected start before body, got {s}");
        assert!(e > 24_000, "expected end after body, got {e}");
        assert!(e - s < pcm.len(), "trim should be shorter than original");
    }

    #[test]
    fn all_silence_returns_full_buffer() {
        let cfg = TrimConfig::default();
        let pcm = vec![0.0_f32; 16_000];
        let (s, e) = trim_silence(&pcm, cfg);
        assert_eq!((s, e), (0, pcm.len()));
    }

    #[test]
    fn empty_returns_zero() {
        let (s, e) = trim_silence(&[], TrimConfig::default());
        assert_eq!((s, e), (0, 0));
    }

    #[test]
    fn trim_for_stt_disabled_passes_the_buffer_through() {
        // `[audio].trim_silence = false` must be a true no-op — no copy,
        // no scan, no time charged to the caller's metrics.
        let pcm = pulse(16_000, 8_000, 16_000);
        let (out, took) = trim_for_stt(&pcm, 16_000, false);
        assert!(matches!(out, std::borrow::Cow::Borrowed(_)));
        assert_eq!(out.len(), pcm.len());
        assert_eq!(took, std::time::Duration::ZERO);
    }

    #[test]
    fn trim_for_stt_removes_the_silent_tail() {
        // The assistant's own failure case: three seconds of quiet after
        // the question, which is where a recogniser invents a sign-off.
        let pcm = pulse(16_000, 8_000, 48_000);
        let (out, _) = trim_for_stt(&pcm, 16_000, true);
        assert!(matches!(out, std::borrow::Cow::Owned(_)));
        assert!(out.len() < pcm.len(), "expected a shorter buffer, got {}", out.len());
        assert!(out.len() >= 8_000, "the speech itself must survive, got {}", out.len());
    }

    #[test]
    fn trim_for_stt_borrows_when_there_is_nothing_to_remove() {
        // An all-quiet buffer is returned whole rather than emptied, so a
        // failed capture still reaches STT as itself.
        let pcm = vec![0.0_f32; 16_000];
        let (out, _) = trim_for_stt(&pcm, 16_000, true);
        assert!(matches!(out, std::borrow::Cow::Borrowed(_)));
        assert_eq!(out.len(), pcm.len());
    }
}
