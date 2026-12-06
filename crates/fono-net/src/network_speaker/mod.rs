// SPDX-License-Identifier: GPL-3.0-only
//! Where speech goes: this computer, or the network speaker the user chose.

pub mod flac;
pub mod playback;
pub mod stream;

use anyhow::{Context, Result};
use fono_audio::AudioPlayback;
use fono_core::config::{NetworkSpeaker, NetworkSpeakerKind};
use tracing::warn;

pub use playback::{open, open_with_fallback, Route, Target};

/// Path prefix of the audio URL. Also how a stream that is playing is
/// recognised as Fono's own when another Fono process finds the device busy.
pub(crate) const SPEECH_PATH: &str = "/fono-speech/";

/// Why a device could not be used.
pub enum StartError {
    /// The device is playing something else. Not a fault, so no retry delay.
    Busy(String),
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for StartError {
    fn from(e: anyhow::Error) -> Self {
        Self::Failed(e)
    }
}

/// Open playback for speech. With a `speaker` (`[tts.speak_on]`), speech goes
/// to that device, at `volume` percent if one is given, and falls back to
/// this computer if the device cannot be used. `device` names the local
/// output device; `None` is the system default.
pub fn open_playback(
    speaker: Option<&NetworkSpeaker>,
    volume: Option<u8>,
    device: Option<&str>,
) -> Result<AudioPlayback> {
    if let Some(speaker) = speaker {
        match target(speaker, volume).and_then(open) {
            Ok(playback) => return Ok(playback),
            Err(e) => {
                warn!(
                    target: "fono::speaker",
                    "cannot use {}: {e:#}; speaking on this computer instead", speaker.name
                );
                fono_core::notify::send(
                    &format!("Fono could not speak on {}", speaker.name),
                    &format!("{e:#}. Speaking on this computer instead."),
                    "audio-speakers",
                    6_000,
                    fono_core::notify::Urgency::Normal,
                );
            }
        }
    }
    AudioPlayback::new(device)
}

fn target(speaker: &NetworkSpeaker, volume: Option<u8>) -> Result<Target> {
    let address =
        |host: &String| host.parse().with_context(|| format!("bad speaker address {host:?}"));
    let route = match speaker.kind {
        NetworkSpeakerKind::Cast if speaker.members.is_empty() => {
            Route::Cast { group: None, members: vec![address(&speaker.address)?], plain: false }
        }
        NetworkSpeakerKind::Cast => Route::Cast {
            group: Some(address(&speaker.address)?),
            members: speaker.members.iter().map(address).collect::<Result<_>>()?,
            plain: false,
        },
        NetworkSpeakerKind::Upnp => Route::Upnp { location: speaker.address.clone() },
        NetworkSpeakerKind::Esphome => {
            let name = NetworkSpeaker::esphome_key_name(&speaker.name);
            let secrets = fono_core::Paths::resolve()
                .and_then(|paths| fono_core::Secrets::load(&paths.secrets_file()))
                .unwrap_or_default();
            let key = secrets.resolve(&name).with_context(|| {
                format!("no encryption key for it ({name}); add it in Settings")
            })?;
            Route::Esphome {
                address: address(&speaker.address)?,
                key: crate::esphome::parse_key(&key)?,
            }
        }
    };
    Ok(Target { name: speaker.name.clone(), route, volume: volume.map(|v| v.min(100)) })
}
