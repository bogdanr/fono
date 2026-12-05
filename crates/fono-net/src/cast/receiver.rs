// SPDX-License-Identifier: GPL-3.0-only
//! Google's Default Media Receiver on one Cast device or speaker group:
//! starting it, pointing it at an audio URL, and closing it again.

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};

use super::client::Connection;
use super::message::{NS_MEDIA, NS_RECEIVER, RECEIVER_ID};
use crate::network_speaker::{StartError, SPEECH_PATH};

/// Google's Default Media Receiver: plays a media URL, needs no registration.
const MEDIA_RECEIVER: &str = "CC1AD845";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const STATUS_TIMEOUT: Duration = Duration::from_secs(2);
/// A cold launch took 1.4 to 2.2 s on a Nest Hub (2026-12-05).
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(6);

/// Volume levels closer than this are the same level. A device rounds the
/// level it is given to its own steps, up to 0.05 apart on a speaker group.
const SAME_VOLUME: f64 = 0.03;

pub(super) async fn connect(address: SocketAddr, plain: bool) -> Result<Connection> {
    let mut conn = if plain {
        Connection::connect_plain(address).await?
    } else {
        Connection::connect(address, CONNECT_TIMEOUT).await?
    };
    conn.open(RECEIVER_ID).await?;
    Ok(conn)
}

async fn receiver_status(conn: &mut Connection) -> Result<Value> {
    conn.request(RECEIVER_ID, NS_RECEIVER, json!({ "type": "GET_STATUS" })).await?;
    conn.wait_for(STATUS_TIMEOUT, "status", |m| {
        (m.namespace == NS_RECEIVER && m.kind() == "RECEIVER_STATUS").then(|| m.payload.clone())
    })
    .await
}

/// Media sessions the receiver app reports, playing or not.
async fn media_status(conn: &mut Connection, transport: &str) -> Result<Vec<Value>> {
    conn.request(transport, NS_MEDIA, json!({ "type": "GET_STATUS" })).await?;
    conn.wait_for(STATUS_TIMEOUT, "media status", |m| {
        (m.namespace == NS_MEDIA && m.kind() == "MEDIA_STATUS")
            .then(|| m.payload["status"].as_array().cloned().unwrap_or_default())
    })
    .await
}

fn is_active(media: &Value) -> bool {
    matches!(media["playerState"].as_str(), Some("PLAYING" | "BUFFERING" | "PAUSED"))
}

/// The app in a `RECEIVER_STATUS`, if one is running.
pub fn receiver_app(status: &Value) -> Option<&Value> {
    status["status"]["applications"].as_array()?.first()
}

/// The volume level in a `RECEIVER_STATUS`, 0 to 1.
pub fn volume_level(status: &Value) -> Option<f64> {
    status["status"]["volume"]["level"].as_f64()
}

/// A connection to a device, and what the device said it is doing.
pub struct Device {
    address: SocketAddr,
    conn: Connection,
    status: Value,
}

impl Device {
    pub async fn connect(address: SocketAddr, plain: bool) -> Result<Self> {
        let mut conn = connect(address, plain).await?;
        let status = receiver_status(&mut conn).await?;
        Ok(Self { address, conn, status })
    }

    /// The app on screen, unless it is the idle screen.
    fn running(&self) -> Option<&Value> {
        receiver_app(&self.status).filter(|app| !app["isIdleScreen"].as_bool().unwrap_or(false))
    }

    /// Nothing is running on the device.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.running().is_none()
    }

    /// What the device is playing that is not Fono's own speech, if
    /// anything.
    pub async fn busy_with(&mut self) -> Result<Option<String>> {
        let Some(app) = self.running() else { return Ok(None) };
        if app["appId"].as_str() != Some(MEDIA_RECEIVER) {
            return Ok(Some(app["displayName"].as_str().unwrap_or("something").into()));
        }
        // The media receiver is up, ours or someone else's. It is free
        // unless it plays something other than Fono's speech.
        let transport = app["transportId"].as_str().context("receiver without a transport")?;
        let transport = transport.to_owned();
        self.conn.open(&transport).await?;
        let foreign = media_status(&mut self.conn, &transport).await?.into_iter().any(|media| {
            let url = media["media"]["contentId"].as_str().unwrap_or("");
            is_active(&media) && !url.contains(SPEECH_PATH)
        });
        Ok(foreign.then(|| "other media".into()))
    }

    /// Make sure the media receiver is running and free, and set the volume
    /// to `volume` percent if one is given.
    pub async fn prepare(mut self, volume: Option<u8>) -> Result<Receiver, StartError> {
        if let Some(what) = self.busy_with().await? {
            return Err(StartError::Busy(what));
        }
        let running = self.running().cloned();
        let Self { address, mut conn, status } = self;
        let app = if let Some(app) = running {
            app
        } else {
            let launch = json!({ "type": "LAUNCH", "appId": MEDIA_RECEIVER });
            conn.request(RECEIVER_ID, NS_RECEIVER, launch).await?;
            let app = conn
                .wait_for(LAUNCH_TIMEOUT, "launch", |m| match (m.namespace.as_str(), m.kind()) {
                    (NS_RECEIVER, "RECEIVER_STATUS") => receiver_app(&m.payload)
                        .filter(|app| app["appId"].as_str() == Some(MEDIA_RECEIVER))
                        .filter(|app| app["transportId"].is_string())
                        .map(|app| Ok(app.clone())),
                    (NS_RECEIVER, "LAUNCH_ERROR") => {
                        Some(Err(anyhow!("it could not start the media receiver")))
                    }
                    _ => None,
                })
                .await??;
            conn.open(app["transportId"].as_str().unwrap_or_default()).await?;
            app
        };
        let transport =
            app["transportId"].as_str().context("receiver without a transport")?.to_owned();
        let app_instance = app["sessionId"].as_str().unwrap_or_default().to_owned();

        let mut receiver = Receiver {
            address,
            conn,
            transport,
            app_instance,
            media_id: None,
            volume: volume_level(&status),
            volume_set: None,
        };
        if let (Some(wanted), Some(now)) = (volume, receiver.volume) {
            let wanted = f64::from(wanted.min(100)) / 100.0;
            if (wanted - now).abs() > SAME_VOLUME {
                receiver.set_volume(wanted).await?;
                receiver.volume = Some(wanted);
                receiver.volume_set = Some((now, wanted));
            }
        }
        Ok(receiver)
    }
}

/// The media receiver running on a device, ready to play.
pub struct Receiver {
    pub address: SocketAddr,
    pub conn: Connection,
    /// Where messages for the receiver app go.
    pub transport: String,
    /// The receiver app instance, needed to stop it later.
    pub app_instance: String,
    pub media_id: Option<i64>,
    /// The device's volume as last reported.
    pub volume: Option<f64>,
    /// When Fono changed the volume: the level before, and the level set.
    volume_set: Option<(f64, f64)>,
}

impl Receiver {
    /// Have the receiver fetch and play `url`.
    pub async fn load(&mut self, url: &str, content_type: &str) -> Result<()> {
        let load = json!({
            "type": "LOAD",
            "autoplay": true,
            "media": {
                "contentId": url,
                "contentType": content_type,
                "streamType": "BUFFERED",
                "metadata": { "metadataType": 0, "title": "Fono" },
            },
        });
        self.conn.request(&self.transport.clone(), NS_MEDIA, load).await.map(drop)
    }

    /// Stop what the receiver is playing.
    pub async fn stop_media(&mut self) {
        if let Some(id) = self.media_id {
            let stop = json!({ "type": "STOP", "mediaSessionId": id });
            let _ = self.conn.request(&self.transport.clone(), NS_MEDIA, stop).await;
        }
    }

    async fn set_volume(&mut self, level: f64) -> Result<()> {
        let set = json!({ "type": "SET_VOLUME", "volume": { "level": level } });
        self.conn.request(RECEIVER_ID, NS_RECEIVER, set).await.map(drop)
    }

    /// Put the volume back to what it was before Fono changed it, unless
    /// someone has changed it since.
    pub async fn restore_volume(&mut self) {
        let Some((before, set)) = self.volume_set.take() else { return };
        if self.volume.is_none_or(|now| (now - set).abs() <= SAME_VOLUME) {
            let _ = self.set_volume(before).await;
        }
    }
}

/// Close the receiver app we launched on one device, unless it has been
/// replaced or is playing again (another Fono process may be using it).
pub async fn close(address: SocketAddr, plain: bool, app_instance: &str) -> Result<()> {
    let mut device = Device::connect(address, plain).await?;
    let Some(app) = receiver_app(&device.status) else { return Ok(()) };
    if app["sessionId"].as_str() != Some(app_instance) {
        return Ok(());
    }
    let transport = app["transportId"].as_str().context("receiver without a transport")?.to_owned();
    let conn = &mut device.conn;
    conn.open(&transport).await?;
    if media_status(conn, &transport).await?.iter().any(is_active) {
        anyhow::bail!("still playing");
    }
    conn.request(RECEIVER_ID, NS_RECEIVER, json!({ "type": "STOP", "sessionId": app_instance }))
        .await?;
    // Give the device a moment to read the request before the socket closes.
    let _ = conn
        .wait_for(Duration::from_millis(500), "stop", |m| {
            (m.namespace == NS_RECEIVER && m.kind() == "RECEIVER_STATUS").then_some(())
        })
        .await;
    Ok(())
}
