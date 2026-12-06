// SPDX-License-Identifier: GPL-3.0-only
//! ESPHome devices, over their native API: an encrypted TCP connection
//! carrying protobuf messages. Fono uses it to play speech on a voice
//! satellite's media player.
//!
//! Only devices with API encryption are supported, which is what ESPHome
//! sets up by default.

pub mod noise;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use fono_net_codec::protobuf::{Reader, Value, Writer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinHandle;

use noise::{Cipher, Initiator};

// Message types, as numbered in ESPHome's `api.proto`.
const HELLO_REQUEST: u16 = 1;
const HELLO_RESPONSE: u16 = 2;
const AUTHENTICATION_REQUEST: u16 = 3;
const DISCONNECT_REQUEST: u16 = 5;
const DISCONNECT_RESPONSE: u16 = 6;
const PING_REQUEST: u16 = 7;
const PING_RESPONSE: u16 = 8;
const LIST_ENTITIES_REQUEST: u16 = 11;
const LIST_ENTITIES_DONE: u16 = 19;
const SUBSCRIBE_STATES_REQUEST: u16 = 20;
const LIST_ENTITIES_MEDIA_PLAYER: u16 = 63;
const MEDIA_PLAYER_STATE: u16 = 64;
const MEDIA_PLAYER_COMMAND: u16 = 65;
const VOICE_ASSISTANT_REQUEST: u16 = 90;
const VOICE_ASSISTANT_RESPONSE: u16 = 91;
const VOICE_ASSISTANT_EVENT: u16 = 92;
const VOICE_ASSISTANT_AUDIO: u16 = 106;
const VOICE_ASSISTANT_ANNOUNCE: u16 = 119;
const VOICE_ASSISTANT_ANNOUNCE_FINISHED: u16 = 120;

// Voice assistant events, as numbered in `api.proto`.
const EVENT_RUN_START: u64 = 1;
const EVENT_RUN_END: u64 = 2;
const EVENT_STT_START: u64 = 3;
const EVENT_STT_END: u64 = 4;
const EVENT_STT_VAD_END: u64 = 12;

/// Every frame starts with this byte when the API is encrypted. A device
/// without encryption starts its frames with 0.
const ENCRYPTED: u8 = 1;

/// The API key from the device's configuration (`api:` → `encryption:` →
/// `key:`): 32 bytes in base64. The `=` at its end may be missing.
pub fn parse_key(text: &str) -> Result<[u8; 32]> {
    use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
    use base64::engine::DecodePaddingMode;
    use base64::Engine as _;
    let lenient =
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent);
    GeneralPurpose::new(&base64::alphabet::STANDARD, lenient)
        .decode(text.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .context("the encryption key must be 32 bytes in base64, as in the device's configuration")
}

/// The satellite is in a conversation with another program and refused ours.
#[derive(Debug, thiserror::Error)]
#[error("the satellite is busy")]
pub struct Busy;

/// One message of the native API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub kind: u16,
    pub body: Vec<u8>,
}

/// What a media player is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerState {
    Idle,
    /// Playing media or an announcement.
    Playing,
    Other,
}

struct Sender {
    socket: OwnedWriteHalf,
    cipher: Cipher,
}

/// An open, encrypted connection to a device. The device's keep-alive
/// pings are answered behind the scenes.
pub struct Connection {
    sender: Arc<Mutex<Sender>>,
    events: mpsc::UnboundedReceiver<Message>,
    reader: JoinHandle<()>,
    /// Our address on this connection: where the device can reach us.
    pub local_ip: IpAddr,
    /// When the satellite was told to close its microphone.
    mic_closed: Option<tokio::time::Instant>,
}

/// Write one frame: the marker byte, the length, then `body`.
pub async fn write_frame<W: AsyncWrite + Unpin>(socket: &mut W, body: &[u8]) -> Result<()> {
    let len = u16::try_from(body.len()).context("message too long for one frame")?;
    let mut frame = Vec::with_capacity(3 + body.len());
    frame.push(ENCRYPTED);
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(body);
    socket.write_all(&frame).await?;
    Ok(())
}

/// Read one frame and return its body.
pub async fn read_frame<R: AsyncRead + Unpin>(socket: &mut R) -> Result<Vec<u8>> {
    let mut header = [0u8; 3];
    socket.read_exact(&mut header).await?;
    if header[0] != ENCRYPTED {
        bail!("the device does not use API encryption");
    }
    let mut body = vec![0u8; usize::from(u16::from_be_bytes([header[1], header[2]]))];
    socket.read_exact(&mut body).await?;
    Ok(body)
}

/// Encrypt one message into a frame body: type and length, then the data.
pub fn seal(cipher: &mut Cipher, kind: u16, body: &[u8]) -> Result<Vec<u8>> {
    let len = u16::try_from(body.len()).context("message too long")?;
    let mut data = Vec::with_capacity(4 + body.len() + noise::TAG);
    data.extend_from_slice(&kind.to_be_bytes());
    data.extend_from_slice(&len.to_be_bytes());
    data.extend_from_slice(body);
    cipher.seal(&mut data)?;
    Ok(data)
}

/// Decrypt a frame body into the message it carries.
pub fn open(cipher: &mut Cipher, mut frame: Vec<u8>) -> Result<Message> {
    let data = cipher.open(&mut frame)?;
    if data.len() < 4 {
        bail!("message without a header");
    }
    let kind = u16::from_be_bytes([data[0], data[1]]);
    Ok(Message { kind, body: data[4..].to_vec() })
}

impl Sender {
    async fn send(&mut self, kind: u16, body: &[u8]) -> Result<()> {
        let frame = seal(&mut self.cipher, kind, body)?;
        write_frame(&mut self.socket, &frame).await
    }
}

impl Connection {
    /// Connect, prove we hold `api_key` and say hello.
    pub async fn connect(
        address: SocketAddr,
        api_key: &[u8; 32],
        timeout: Duration,
    ) -> Result<Self> {
        tokio::time::timeout(timeout, Self::connect_now(address, api_key))
            .await
            .map_err(|_| anyhow!("no answer within {} ms", timeout.as_millis()))?
            .with_context(|| format!("connecting to {address}"))
    }

    async fn connect_now(address: SocketAddr, api_key: &[u8; 32]) -> Result<Self> {
        let mut socket = TcpStream::connect(address).await?;
        socket.set_nodelay(true)?;
        let local_ip = socket.local_addr()?.ip();

        let (handshake, first) = Initiator::start(api_key)?;
        // An empty frame announces the handshake; the handshake message
        // follows a zero byte.
        write_frame(&mut socket, &[]).await?;
        write_frame(&mut socket, &[&[0][..], &first].concat()).await?;
        // The device first names itself, in the clear.
        read_frame(&mut socket).await?;
        let answer = read_frame(&mut socket).await?;
        let (send, mut receive) = match answer.split_first() {
            Some((0, message)) => {
                handshake.finish(message).context("the device has another encryption key")?
            }
            // "Handshake MAC failure" is the device's wording for a key
            // that is not its own.
            Some((_, reason)) => {
                bail!("the device refused the encryption key ({})", String::from_utf8_lossy(reason))
            }
            None => bail!("empty handshake answer"),
        };

        let (mut read, write) = socket.into_split();
        let sender = Arc::new(Mutex::new(Sender { socket: write, cipher: send }));
        let (tx, events) = mpsc::unbounded_channel();
        let replies = sender.clone();
        let reader = tokio::spawn(async move {
            while let Ok(frame) = read_frame(&mut read).await {
                let Ok(message) = open(&mut receive, frame) else { return };
                let reply = match message.kind {
                    PING_REQUEST => Some(PING_RESPONSE),
                    DISCONNECT_REQUEST => Some(DISCONNECT_RESPONSE),
                    _ => None,
                };
                if let Some(reply) = reply {
                    if replies.lock().await.send(reply, &[]).await.is_err() {
                        return;
                    }
                }
                if message.kind == DISCONNECT_REQUEST || tx.send(message).is_err() {
                    return;
                }
            }
        });
        let mut conn = Self { sender, events, reader, local_ip, mic_closed: None };

        let mut hello = Writer::new();
        hello.string(1, "Fono").varint(2, 1).varint(3, 10);
        conn.send(HELLO_REQUEST, &hello.finish()).await?;
        // Older firmware wants this before anything else; it carries the
        // password of the time before encryption, which we leave empty.
        conn.send(AUTHENTICATION_REQUEST, &[]).await?;
        conn.wait_for(Duration::from_secs(2), "hello", |m| {
            (m.kind == HELLO_RESPONSE).then_some(())
        })
        .await?;
        Ok(conn)
    }

    pub async fn send(&self, kind: u16, body: &[u8]) -> Result<()> {
        self.sender.lock().await.send(kind, body).await
    }

    /// The next message from the device. `None` once it has hung up.
    pub async fn next(&mut self) -> Option<Message> {
        self.events.recv().await
    }

    /// Poll for the next message; for waiting on several connections at
    /// once. `Ready(None)` once the device has hung up.
    pub fn poll_next(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Message>> {
        self.events.poll_recv(cx)
    }

    /// Wait up to `timeout` for a message `pick` accepts, skipping others.
    pub async fn wait_for<T>(
        &mut self,
        timeout: Duration,
        what: &str,
        mut pick: impl FnMut(&Message) -> Option<T>,
    ) -> Result<T> {
        tokio::time::timeout(timeout, async {
            loop {
                let message = self.next().await.ok_or_else(|| anyhow!("the device hung up"))?;
                if let Some(found) = pick(&message) {
                    return anyhow::Ok(found);
                }
            }
        })
        .await
        .map_err(|_| anyhow!("no {what} within {} ms", timeout.as_millis()))?
    }

    /// Find the device's media player and start following what it does.
    /// Returns its key, what it is doing now and its volume (0 to 1).
    ///
    /// The player chosen is the one that says which audio formats it takes,
    /// else the first: a voice satellite can have a second player for
    /// synchronised groups, which lists no formats.
    pub async fn open_player(&mut self) -> Result<(u32, PlayerState, f32)> {
        // Both requests at once; the answers come in this order.
        self.send(LIST_ENTITIES_REQUEST, &[]).await?;
        self.send(SUBSCRIBE_STATES_REQUEST, &[]).await?;
        let mut players: Vec<(u32, bool)> = Vec::new();
        self.wait_for(Duration::from_secs(5), "list of entities", |m| {
            if m.kind == LIST_ENTITIES_MEDIA_PLAYER {
                let fields = || Reader::new(&m.body).flatten();
                let key = fields().find(|(n, _)| *n == 2).and_then(|(_, v)| v.as_u64());
                let has_formats = fields().any(|(n, _)| n == 9);
                players.extend(key.map(|key| (key as u32, has_formats)));
            }
            (m.kind == LIST_ENTITIES_DONE).then_some(())
        })
        .await?;
        let player = players
            .iter()
            .find(|(_, has_formats)| *has_formats)
            .or_else(|| players.first())
            .map(|(key, _)| *key)
            .context("the device has no media player")?;
        let (state, volume) = self
            .wait_for(Duration::from_secs(3), "media player state", |m| player_state(m, player))
            .await?;
        Ok((player, state, volume))
    }

    async fn command(&self, player: u32, fill: impl FnOnce(&mut Writer)) -> Result<()> {
        let mut command = Writer::new();
        command.fixed32(1, player);
        fill(&mut command);
        self.send(MEDIA_PLAYER_COMMAND, &command.finish()).await
    }

    /// Fetch `url` and play it as an announcement. What happens to music
    /// that is playing is up to the device's firmware.
    pub async fn announce(&self, player: u32, url: &str) -> Result<()> {
        self.command(player, |c| {
            c.bool(6, true).string(7, url).bool(8, true).bool(9, true);
        })
        .await
    }

    /// Stop the announcement.
    pub async fn stop_announcement(&self, player: u32) -> Result<()> {
        // Command 2 is "stop".
        self.command(player, |c| {
            c.bool(2, true).varint(3, 2).bool(8, true).bool(9, true);
        })
        .await
    }

    /// Set the volume, 0 to 1.
    pub async fn set_volume(&self, player: u32, volume: f32) -> Result<()> {
        self.command(player, |c| {
            c.bool(4, true).fixed32(5, volume.to_bits());
        })
        .await
    }

    /// Play `url` on a voice satellite and have it listen afterwards.
    /// Returns once the satellite has opened its microphone; the audio then
    /// arrives through [`Self::next_audio`].
    ///
    /// Fono does not subscribe to the satellite's voice assistant, so the
    /// program that does (Home Assistant) keeps it. This needs firmware that
    /// accepts an announcement from any client; other firmware does not
    /// answer, which ends in the "no answer" error after `wait`.
    pub async fn ask(&mut self, url: &str, wait: Duration) -> Result<()> {
        self.mic_closed = None;
        let mut announce = Writer::new();
        announce.string(1, url).bool(4, true);
        self.send(VOICE_ASSISTANT_ANNOUNCE, &announce.finish()).await?;
        let field = |m: &Message, number: u32| {
            Reader::new(&m.body).flatten().find(|(n, _)| *n == number).and_then(|(_, v)| v.as_u64())
        };
        let started = self
            .wait_for(wait, "answer from the satellite's voice assistant", |m| match m.kind {
                // The run that follows the announcement.
                VOICE_ASSISTANT_REQUEST => Some(field(m, 1) == Some(1)),
                // An announcement that ends without having played was refused:
                // the satellite is in a conversation with someone else.
                VOICE_ASSISTANT_ANNOUNCE_FINISHED if field(m, 1) != Some(1) => Some(false),
                _ => None,
            })
            .await?;
        if !started {
            return Err(Busy.into());
        }
        // Port 0: send the audio over this connection.
        self.send(VOICE_ASSISTANT_RESPONSE, &[]).await?;
        self.event(EVENT_RUN_START, None).await?;
        self.event(EVENT_STT_START, None).await
    }

    /// The next piece of microphone audio after [`Self::ask`]: 16 kHz mono
    /// 16-bit samples. `None` once the satellite stops or hangs up.
    pub async fn next_audio(&mut self) -> Option<Vec<i16>> {
        loop {
            let message = self.next().await?;
            match message.kind {
                VOICE_ASSISTANT_AUDIO => {
                    let data = Reader::new(&message.body).flatten().find_map(|(n, v)| match v {
                        Value::Bytes(bytes) if n == 1 => Some(bytes),
                        _ => None,
                    });
                    let samples = data.unwrap_or_default().as_chunks::<2>().0;
                    return Some(samples.iter().map(|s| i16::from_le_bytes(*s)).collect());
                }
                // A request without `start`: the satellite stopped the run.
                VOICE_ASSISTANT_REQUEST => return None,
                _ => {}
            }
        }
    }

    /// The speaker has finished: the satellite closes its microphone and
    /// shows that the answer is being worked on.
    pub async fn stop_listening(&mut self) -> Result<()> {
        self.event(EVENT_STT_VAD_END, None).await?;
        self.mic_closed.get_or_insert_with(tokio::time::Instant::now);
        Ok(())
    }

    /// End the conversation [`Self::ask`] started. The satellite shows
    /// `heard` as what it understood, if anything, and goes back to idle.
    /// Follow it with [`Self::goodbye`], or the satellite may not get it.
    pub async fn end_conversation(&mut self, heard: &str) -> Result<()> {
        // A satellite that hears of the end while its microphone is still
        // closing does not return its display to idle. Seen on ESPHome
        // 2026.11.2 (2026-12-06): an end 60 ms after the microphone was
        // closed left the display on "thinking", one 100 ms after did not.
        const MIC_CLOSES_WITHIN: Duration = Duration::from_millis(300);
        if self.mic_closed.is_none() {
            self.stop_listening().await?;
        }
        if let Some(closed) = self.mic_closed {
            tokio::time::sleep_until(closed + MIC_CLOSES_WITHIN).await;
        }
        if !heard.is_empty() {
            self.event(EVENT_STT_END, Some(("text", heard))).await?;
        }
        self.event(EVENT_RUN_END, None).await
    }

    async fn event(&self, kind: u64, data: Option<(&str, &str)>) -> Result<()> {
        let mut event = Writer::new();
        event.varint(1, kind);
        if let Some((name, value)) = data {
            let mut pair = Writer::new();
            pair.string(1, name).string(2, value);
            event.bytes(2, &pair.finish());
        }
        self.send(VOICE_ASSISTANT_EVENT, &event.finish()).await
    }

    /// Tell the device we are leaving and wait until it has taken note, so
    /// it does not log a lost client.
    ///
    /// The wait matters. A connection closed with unread data in it (the
    /// satellite's microphone audio) is reset, and a reset connection makes
    /// the device discard what it had not read yet: the last messages sent
    /// before this one. A satellite that never read the end of a
    /// conversation kept showing that it was working (ESP32-S3, 2026-12-06).
    pub async fn goodbye(&mut self) {
        const ANSWER: Duration = Duration::from_millis(500);
        if self.send(DISCONNECT_REQUEST, &[]).await.is_ok() {
            let answered = |m: &Message| (m.kind == DISCONNECT_RESPONSE).then_some(());
            let _ = self.wait_for(ANSWER, "goodbye", answered).await;
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// If `message` reports the state of media player `player`: what it is
/// doing, and its volume (0 to 1).
#[must_use]
pub fn player_state(message: &Message, player: u32) -> Option<(PlayerState, f32)> {
    if message.kind != MEDIA_PLAYER_STATE {
        return None;
    }
    let (mut key, mut state, mut volume) = (0, 0, 0.0);
    for (number, value) in Reader::new(&message.body).flatten() {
        match (number, value) {
            (1, Value::Fixed32(v)) => key = v,
            (2, Value::Varint(v)) => state = v,
            (3, Value::Fixed32(v)) => volume = f32::from_bits(v),
            _ => {}
        }
    }
    let state = match state {
        1 => PlayerState::Idle,
        // 2 is "playing", 4 "announcing".
        2 | 4 => PlayerState::Playing,
        _ => PlayerState::Other,
    };
    (key == player).then_some((state, volume))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_api_key_is_read_with_or_without_padding() {
        let key = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
        let expected: [u8; 32] = std::array::from_fn(|i| i as u8);
        assert_eq!(parse_key(key).unwrap(), expected);
        assert_eq!(parse_key(key.trim_end_matches('=')).unwrap(), expected);
        assert_eq!(parse_key(&format!("  {key}\n")).unwrap(), expected);
        assert!(parse_key("AAEC").is_err(), "too short");
        assert!(parse_key("not a key").is_err());
    }

    #[test]
    fn a_player_state_is_read_for_its_own_key_only() {
        let mut state = Writer::new();
        state.fixed32(1, 77).varint(2, 4).fixed32(3, 0.5f32.to_bits());
        let message = Message { kind: MEDIA_PLAYER_STATE, body: state.finish() };
        assert_eq!(player_state(&message, 77), Some((PlayerState::Playing, 0.5)));
        assert_eq!(player_state(&message, 78), None);
        // An idle player with volume 0 sends neither field 2 = 1 nor 3.
        let mut idle = Writer::new();
        idle.fixed32(1, 77).varint(2, 1);
        let message = Message { kind: MEDIA_PLAYER_STATE, body: idle.finish() };
        assert_eq!(player_state(&message, 77), Some((PlayerState::Idle, 0.0)));
    }
}
