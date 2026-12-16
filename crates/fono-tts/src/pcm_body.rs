// SPDX-License-Identifier: GPL-3.0-only
//! Streams a raw PCM HTTP response body as [`TtsChunk`]s.
//!
//! Several cloud TTS endpoints answer with a chunked body of headerless
//! int16 LE mono PCM that arrives faster than realtime. Reading it as it
//! arrives lets playback start on the first bytes instead of after the
//! whole sentence has been synthesised.

use std::time::Duration;

use anyhow::{anyhow, Result};
use futures::stream::BoxStream;
use futures::StreamExt;

use crate::traits::TtsChunk;

/// How long one body chunk may take before the stream is treated as dead.
const CHUNK_TIMEOUT: Duration = Duration::from_secs(20);

/// Decodes int16 LE samples from byte chunks split at arbitrary offsets:
/// a network chunk may end between the two bytes of a sample, so the odd
/// byte is carried into the next chunk.
#[derive(Default)]
pub struct S16leDecoder {
    carry: Option<u8>,
}

impl S16leDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<f32> {
        let mut out = Vec::with_capacity(bytes.len() / 2 + 1);
        let mut rest = bytes;
        if let (Some(lo), Some((&hi, tail))) = (self.carry, rest.split_first()) {
            out.push(sample(lo, hi));
            self.carry = None;
            rest = tail;
        }
        let (pairs, odd) = rest.as_chunks::<2>();
        out.extend(pairs.iter().map(|p| sample(p[0], p[1])));
        if let Some(&b) = odd.first() {
            self.carry = Some(b);
        }
        out
    }
}

fn sample(lo: u8, hi: u8) -> f32 {
    f32::from(i16::from_le_bytes([lo, hi])) / 32767.0
}

/// Turn a successful response whose body is raw int16 LE mono PCM at
/// `sample_rate` into a chunk stream. The stream ends with one empty
/// `is_final` chunk, or with an error if the body stalls or breaks.
pub fn stream_pcm_body(
    resp: reqwest::Response,
    sample_rate: u32,
    provider: &'static str,
) -> BoxStream<'static, Result<TtsChunk>> {
    // A small channel applies backpressure to the network read when
    // playback lags behind the download.
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<TtsChunk>>(16);
    tokio::spawn(async move {
        let mut body = resp.bytes_stream();
        let mut decoder = S16leDecoder::default();
        loop {
            let bytes = match tokio::time::timeout(CHUNK_TIMEOUT, body.next()).await {
                Ok(Some(Ok(b))) => b,
                Ok(Some(Err(e))) => {
                    let _ = tx.send(Err(anyhow!("{provider} TTS stream chunk error: {e}"))).await;
                    return;
                }
                Ok(None) => break,
                Err(_) => {
                    let _ = tx
                        .send(Err(anyhow!(
                            "{provider} TTS stream stalled for {} s",
                            CHUNK_TIMEOUT.as_secs()
                        )))
                        .await;
                    return;
                }
            };
            let pcm = decoder.push(&bytes);
            if pcm.is_empty() {
                continue;
            }
            if tx.send(Ok(TtsChunk { pcm, sample_rate, is_final: false })).await.is_err() {
                return; // consumer dropped (cancelled playback)
            }
        }
        let _ = tx.send(Ok(TtsChunk { pcm: Vec::new(), sample_rate, is_final: true })).await;
    });
    Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx))
}

/// One empty terminal chunk: what `synthesize_stream` yields for empty text.
pub fn empty_stream(sample_rate: u32) -> BoxStream<'static, Result<TtsChunk>> {
    let chunk = TtsChunk { pcm: Vec::new(), sample_rate, is_final: true };
    Box::pin(futures::stream::once(async move { Ok(chunk) }))
}

/// Shorten a provider error body for an error message, on a char boundary.
pub fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decode a complete buffer in one go: the reference result.
    fn pcm_i16_le_to_f32(bytes: &[u8]) -> Vec<f32> {
        S16leDecoder::default().push(bytes)
    }

    fn bytes(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    #[test]
    fn decodes_whole_buffer() {
        let f = pcm_i16_le_to_f32(&bytes(&[0, 32767, -32767]));
        assert_eq!(f.len(), 3);
        assert!((f[1] - 1.0).abs() < 1e-6);
        assert!((f[2] + 1.0).abs() < 1e-6);
    }

    /// A chunk boundary inside a sample must not drop or shift samples.
    #[test]
    fn odd_split_matches_whole_buffer() {
        let raw = bytes(&[100, -200, 300, -400, 500]);
        let whole = pcm_i16_le_to_f32(&raw);
        for split in 0..=raw.len() {
            let mut d = S16leDecoder::default();
            let mut got = d.push(&raw[..split]);
            got.extend(d.push(&raw[split..]));
            assert_eq!(got, whole, "split at byte {split}");
        }
    }

    #[test]
    fn single_byte_chunks_still_decode() {
        let raw = bytes(&[1234, -4321]);
        let mut d = S16leDecoder::default();
        let got: Vec<f32> = raw.iter().flat_map(|b| d.push(&[*b])).collect();
        assert_eq!(got, pcm_i16_le_to_f32(&raw));
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("ăăă", 3), "ă…");
    }
}
