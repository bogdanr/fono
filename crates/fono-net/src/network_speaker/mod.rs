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

/// The address of an ESPHome speaker and its API encryption key, which the
/// secrets file holds.
fn esphome_device(speaker: &NetworkSpeaker) -> Result<(std::net::SocketAddr, [u8; 32])> {
    let name = NetworkSpeaker::esphome_key_name(&speaker.name);
    let secrets = fono_core::Paths::resolve()
        .and_then(|paths| fono_core::Secrets::load(&paths.secrets_file()))
        .unwrap_or_default();
    let key = secrets
        .resolve(&name)
        .with_context(|| format!("no encryption key for it ({name}); add it in Settings"))?;
    let address = speaker
        .address
        .parse()
        .with_context(|| format!("bad speaker address {:?}", speaker.address))?;
    Ok((address, crate::esphome::parse_key(&key)?))
}

/// A voice satellite listening for an answer; see [`listen_on`].
///
/// When the speaker has finished, call [`Self::stop`], and once the answer
/// is transcribed, [`Self::finish`]. Dropped without `finish`, the
/// conversation is still ended, in the background.
pub struct SatelliteMic {
    /// `None` once the conversation has been handed off to be ended.
    conn: Option<crate::esphome::Connection>,
    /// Serves the short clip the satellite plays before it listens.
    http: tokio::task::JoinHandle<()>,
}

impl SatelliteMic {
    /// The next piece of microphone audio: 16 kHz mono. `None` once the
    /// satellite stops listening.
    pub async fn next_audio(&mut self) -> Option<Vec<i16>> {
        self.conn.as_mut()?.next_audio().await
    }

    /// Close the satellite's microphone: the speaker has finished.
    pub async fn stop(&mut self) {
        if let Some(conn) = &mut self.conn {
            let _ = conn.stop_listening().await;
        }
    }

    /// End the conversation. The satellite shows `heard` as what it
    /// understood, if anything, and goes back to idle.
    pub async fn finish(mut self, heard: &str) {
        if let Some(conn) = self.conn.take() {
            end(conn, heard).await;
        }
    }
}

async fn end(mut conn: crate::esphome::Connection, heard: &str) {
    let _ = conn.end_conversation(heard).await;
    conn.goodbye().await;
}

impl Drop for SatelliteMic {
    fn drop(&mut self) {
        self.http.abort();
        // Never leave the satellite waiting for an end that does not come.
        if let (Some(conn), Ok(runtime)) = (self.conn.take(), tokio::runtime::Handle::try_current())
        {
            runtime.spawn(end(conn, ""));
        }
    }
}

/// Open the microphone of the voice satellite `speaker`, if it is one. The
/// satellite stays with the program that drives it (Home Assistant); Fono
/// borrows it for this one answer.
///
/// Fails when `speaker` is not an ESPHome device, when the satellite is in
/// another conversation (the error is then [`crate::esphome::Busy`]), and
/// when its firmware does not let a second client do this. The caller then
/// listens on this computer.
pub async fn listen_on(speaker: &NetworkSpeaker) -> Result<SatelliteMic> {
    use stream::{serve, Encoding, SpeechStream};
    /// Connecting took 0.4 s, and the microphone opened 2.2 s after the
    /// request on an ESP32-S3 (2026-12-06).
    const CONNECT: std::time::Duration = std::time::Duration::from_secs(3);
    const MICROPHONE: std::time::Duration = std::time::Duration::from_secs(5);

    if speaker.kind != NetworkSpeakerKind::Esphome {
        anyhow::bail!("{} has no microphone Fono can use", speaker.name);
    }
    let (address, key) = esphome_device(speaker)?;
    let conn = crate::esphome::Connection::connect(address, &key, CONNECT).await?;

    // The satellite listens after an announcement, so give it one: a moment
    // of silence. The question itself has already been spoken.
    let listener = tokio::net::TcpListener::bind((conn.local_ip, 0)).await?;
    let port = listener.local_addr()?.port();
    let path = format!("{SPEECH_PATH}{}.flac", playback::random_token()?);
    let clip = SpeechStream::new(1, Encoding::FlacMono);
    clip.push(&[0.0; 2_400], 24_000);
    clip.close();
    let http = tokio::spawn(serve(listener, path.clone(), clip));
    let host = match conn.local_ip {
        std::net::IpAddr::V6(ip) => format!("[{ip}]"),
        std::net::IpAddr::V4(ip) => ip.to_string(),
    };
    let mut conn = conn;
    let asked = conn.ask(&format!("http://{host}:{port}{path}"), MICROPHONE).await;
    if let Err(e) = asked {
        http.abort();
        return Err(e);
    }
    Ok(SatelliteMic { conn: Some(conn), http })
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
            let (address, key) = esphome_device(speaker)?;
            Route::Esphome { address, key }
        }
    };
    Ok(Target { name: speaker.name.clone(), route, volume: volume.map(|v| v.min(100)) })
}
