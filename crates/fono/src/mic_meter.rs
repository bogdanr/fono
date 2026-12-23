// SPDX-License-Identifier: GPL-3.0-only
//! The microphone row of the settings page: which microphones there are,
//! which one is in use, and how loud it is right now.
//!
//! The level comes from the daemon's own capture, not from the browser's:
//! the question is whether *Fono* hears the user, and the page may be open
//! on another machine. Only a loudness number leaves this module.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use fono_audio::capture::{AudioCapture, CaptureConfig};
use fono_audio::devices::{list_input_devices, InputBackend, InputDevice};
use serde_json::{json, Value};

/// The microphone is let go this long after the page last asked, so closing
/// the page closes the microphone.
const IDLE: Duration = Duration::from_millis(1_500);
/// Quietest and loudest level the bar shows, in dBFS.
const FLOOR_DB: f32 = -60.0;
const CEIL_DB: f32 = -10.0;

struct Meter {
    /// Loudest block since the page last asked, as `f32` bits.
    peak: Arc<AtomicU32>,
    asked: Arc<Mutex<Instant>>,
    /// Dropping it ends the capture thread.
    _stop: std::sync::mpsc::Sender<()>,
}

static METER: Mutex<Option<Meter>> = Mutex::new(None);

/// Microphones the audio server lets Fono switch between.
pub fn switchable_inputs() -> Vec<InputDevice> {
    list_input_devices()
        .into_iter()
        .filter(|d| matches!(d.backend, InputBackend::Pulse { .. }))
        .collect()
}

/// Every microphone, for the picker. `id` is empty where only the operating
/// system can switch.
pub fn list() -> Value {
    let devices: Vec<Value> = list_input_devices()
        .into_iter()
        .map(|d| {
            let id = match d.backend {
                InputBackend::Pulse { pa_name } => pa_name,
                InputBackend::Cpal { .. } => String::new(),
            };
            json!({ "id": id, "name": d.display_name, "current": d.is_default })
        })
        .collect();
    json!({ "devices": devices })
}

/// Loudness of the microphone since the last call, 0 to 1, opening the
/// microphone on the first call. Blocks while it opens.
pub fn level() -> Result<Value, String> {
    let mut slot = METER.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.as_ref().is_none_or(|m| Arc::strong_count(&m.asked) == 1) {
        *slot = Some(start()?);
    }
    let meter = slot.as_ref().expect("set above");
    *meter.asked.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    let peak = f32::from_bits(meter.peak.swap(0, Ordering::Relaxed));
    drop(slot);
    Ok(json!({ "level": bar(peak) }))
}

/// Close the microphone, so the next [`level`] opens the one now in use.
pub fn stop() {
    *METER.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

fn start() -> Result<Meter, String> {
    let peak = Arc::new(AtomicU32::new(0));
    let asked = Arc::new(Mutex::new(Instant::now()));
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    let (started_tx, started_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let (peak_cb, asked_thread) = (Arc::clone(&peak), Arc::clone(&asked));
    std::thread::Builder::new()
        .name("fono-mic-meter".into())
        .spawn(move || {
            // The thread's clone of `asked` tells `level` that it is alive.
            let asked = asked_thread;
            let capture = AudioCapture::new(CaptureConfig::default())
                .start_with_forwarder(move |pcm: &[f32]| {
                    peak_cb.fetch_max(rms(pcm).to_bits(), Ordering::Relaxed);
                })
                .map_err(|e| format!("{e:#}"));
            let handle = match capture {
                Ok(h) => h,
                Err(e) => {
                    let _ = started_tx.send(Err(e));
                    return;
                }
            };
            let _ = started_tx.send(Ok(()));
            while stop_rx.recv_timeout(Duration::from_millis(250))
                == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            {
                if asked.lock().unwrap_or_else(PoisonError::into_inner).elapsed() > IDLE {
                    break;
                }
            }
            drop(handle);
        })
        .map_err(|e| e.to_string())?;
    started_rx.recv().map_err(|_| "the microphone could not be opened".to_string())??;
    Ok(Meter { peak, asked, _stop: stop_tx })
}

fn rms(pcm: &[f32]) -> f32 {
    if pcm.is_empty() {
        return 0.0;
    }
    (pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len() as f32).sqrt()
}

/// Loudness as a share of the bar. Zero only for digital silence, so the
/// page can tell a muted microphone from a quiet room.
fn bar(rms: f32) -> f32 {
    if rms <= 1.5 / f32::from(i16::MAX) {
        return 0.0;
    }
    (20.0f32.mul_add(rms.log10(), -FLOOR_DB) / (CEIL_DB - FLOOR_DB)).clamp(0.01, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_is_empty_only_for_a_muted_microphone() {
        assert!(bar(0.0) <= 0.0);
        assert!(bar(0.0002) > 0.0, "a quiet room still shows a sign of life");
        assert!(bar(0.03) > 0.5, "ordinary speech fills more than half");
        assert!(bar(1.0) <= 1.0);
    }
}
