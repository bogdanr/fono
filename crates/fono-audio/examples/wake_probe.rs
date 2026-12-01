// SPDX-License-Identifier: GPL-3.0-only
//! Score a WAV file through the wake detector exactly as the daemon does.
//!
//! `cargo run -p fono-audio --features wakeword-onnx --example wake_probe -- \
//!      ~/.cache/fono/models/wakeword /path/to/clip.wav hey_lucy 0.5`
//!
//! Args: model dir, WAV path, phrase id (default `hey_lucy`), sensitivity
//! (default `0.5`), trigger level (default `2`). The WAV may be any sample rate / channel count; it is
//! folded to mono and linearly resampled to 16 kHz, then fed in 10 ms frames
//! so the detector's 1280-sample hops line up. Prints every fire, the peak
//! score, and how many hops crossed the threshold — the count the activation
//! window needs (two crossings within five hops).

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use fono_audio::wakeword::{OnnxWakeWord, PhraseModelSpec, WakeModelPaths, HOP_SAMPLES};
use fono_audio::WakeWord;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = args.next().map(PathBuf::from).unwrap_or_else(default_dir);
    let wav = args.next().context("usage: wake_probe <model-dir> <wav> [phrase] [sensitivity]")?;
    let phrase = args.next().unwrap_or_else(|| "hey_lucy".to_string());
    let sensitivity = args.next().map_or(Ok(0.5), |s| s.parse::<f32>())?;
    let trigger_level = args.next().map_or(Ok(2usize), |s| s.parse::<usize>())?;

    let paths = WakeModelPaths {
        melspec: dir.join("melspectrogram.ort"),
        embedding: dir.join("embedding.ort"),
        phrases: vec![PhraseModelSpec {
            phrase: phrase.clone(),
            model: dir.join(format!("{phrase}.ort")),
            threshold: sensitivity,
            trigger_level,
        }],
    };
    let mut detector = OnnxWakeWord::load(&paths)?;
    let pcm = read_wav_16k_mono(Path::new(&wav))?;
    println!(
        "loaded '{phrase}' from {} · {} samples ({:.2}s @16k) · sens {sensitivity} · trigger {trigger_level}",
        dir.display(),
        pcm.len(),
        pcm.len() as f32 / 16_000.0
    );

    let trace = std::env::var_os("WAKE_TRACE").is_some();
    let mut fed = 0usize;
    let mut peak = 0.0_f32;
    let mut crossings = 0usize;
    let mut fires = 0usize;
    for frame in pcm.chunks(HOP_SAMPLES / 8) {
        let decision = detector.feed(frame)?;
        fed += frame.len();
        peak = peak.max(decision.score);
        if trace && decision.score >= 0.2 {
            println!("  t={:.2}s score={:.3}", fed as f32 / 16_000.0, decision.score);
        }
        if decision.score >= sensitivity {
            crossings += 1;
        }
        if decision.fired {
            fires += 1;
            println!(
                "FIRE at {:.2}s score={:.3} phrase={:?}",
                fed as f32 / 16_000.0,
                decision.score,
                decision.phrase
            );
        }
    }
    println!("peak_score={peak:.3} hops_over_threshold={crossings} fires={fires}");
    Ok(())
}

fn default_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join(".cache").join("fono").join("models").join("wakeword")
}

/// Minimal RIFF/WAVE reader: 16-bit PCM, folded to mono, resampled to 16 kHz.
fn read_wav_16k_mono(path: &Path) -> Result<Vec<f32>> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("{} is not a RIFF/WAVE file", path.display());
    }
    let mut pos = 12usize;
    let mut channels = 1u16;
    let mut rate = 16_000u32;
    let mut bits = 16u16;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body = pos + 8;
        if body + len > bytes.len() {
            break;
        }
        match id {
            b"fmt " => {
                channels = u16::from_le_bytes(bytes[body + 2..body + 4].try_into().unwrap());
                rate = u32::from_le_bytes(bytes[body + 4..body + 8].try_into().unwrap());
                bits = u16::from_le_bytes(bytes[body + 14..body + 16].try_into().unwrap());
            }
            b"data" => {
                if bits != 16 {
                    bail!("only 16-bit PCM is supported (got {bits}-bit)");
                }
                let samples = bytes[body..body + len]
                    .chunks_exact(2)
                    .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
                    .collect::<Vec<f32>>();
                let mono = if channels <= 1 {
                    samples
                } else {
                    samples
                        .chunks_exact(channels as usize)
                        .map(|c| c.iter().sum::<f32>() / channels as f32)
                        .collect()
                };
                return Ok(resample_16k(&mono, rate));
            }
            _ => {}
        }
        pos = body + len + (len & 1);
    }
    bail!("{} has no data chunk", path.display())
}

fn resample_16k(input: &[f32], rate: u32) -> Vec<f32> {
    if rate == 16_000 || input.len() <= 1 {
        return input.to_vec();
    }
    let out_len = (input.len() as f64 * 16_000.0 / rate as f64).round() as usize;
    let step = rate as f64 / 16_000.0;
    (0..out_len)
        .map(|i| {
            let x = i as f64 * step;
            let j = x.floor() as usize;
            let frac = (x - j as f64) as f32;
            let a = input[j.min(input.len() - 1)];
            let b = input[(j + 1).min(input.len() - 1)];
            (b - a).mul_add(frac, a)
        })
        .collect()
}
