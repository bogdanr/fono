// SPDX-License-Identifier: GPL-3.0-only
//! Speech through network speakers, behind the same [`AudioPlayback`]
//! handle the local audio device uses.
//!
//! The worker has each device (Cast, UPnP or ESPHome) fetch a stream of
//! speech served from this computer. Utterances that follow each other closely share one stream, so
//! a reply spoken sentence by sentence plays without gaps. If no device can
//! be used the speech plays on this computer instead.
//!
//! A Cast speaker group is reached through the group's own address, where
//! Google keeps the rooms in sync. Starting the group stops whatever one of
//! its members plays on its own, so when a member is busy the worker speaks
//! on the free members one by one instead: every room hears all of it, but
//! the rooms are then tens of milliseconds apart.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use fono_audio::{AudioPlayback, PlaybackCmd, PlaybackWorker};
use tokio::net::TcpListener;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use super::stream::{serve, Encoding, SpeechStream, DEVICE_START_BYTES};
use super::{StartError, SPEECH_PATH};
use crate::cast::message::{Incoming, NS_CONNECTION, NS_MEDIA, NS_RECEIVER};
use crate::cast::receiver::{self, receiver_app, volume_level, Device, Receiver};
use crate::esphome::{self, PlayerState};
use crate::upnp::{Renderer, Transport};

/// A Nest Hub asked for the audio 1.15 s after a cold launch, 60 ms warm
/// (2026-12-05).
const FETCH_TIMEOUT: Duration = Duration::from_secs(6);
/// With several devices, how long the audio waits for all of them to ask
/// for it before it flows to those that have.
const GATE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a device may take to report playback once it has enough audio.
/// A Denon AVR in standby needed 9.6 s to wake and start (2026-12-06).
const PLAY_TIMEOUT: Duration = Duration::from_secs(15);
/// How long past the expected end to wait for a device to report it.
const FINISH_SLACK: Duration = Duration::from_secs(4);

/// An ESP32 took 0.4 s to connect, with the handshake (2026-12-06).
const ESPHOME_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// An ESPHome player reported "playing" 0.3 to 0.6 s after it was told to
/// (2026-12-06). After this long without a report, having fetched the
/// stream counts as playing.
const ESPHOME_STATE_WAIT: Duration = Duration::from_secs(2);

/// How often a UPnP renderer is asked what it is doing; it does not tell.
/// Also how often an ESPHome device is looked at until it plays.
const UPNP_POLL: Duration = Duration::from_millis(300);
/// A UPnP renderer that has not started after this long is told to play
/// again. One woken from standby drops the first request and then sits
/// stopped (Denon AVR, 2026-12-06).
const UPNP_RETRY: Duration = Duration::from_secs(2);

/// After the last audio of an utterance, how long to wait for more before
/// ending a stream the devices have not started playing. Ending it is what
/// makes a short utterance start, so this delay is heard.
const CLOSE_GRACE: Duration = Duration::from_millis(120);
/// A stream that is playing stays open until this long before the devices
/// run out of audio, so the next sentence can join it.
const CLOSE_BEFORE_END: Duration = Duration::from_millis(400);

const HEARTBEAT: Duration = Duration::from_secs(5);
/// The receiver stays loaded this long after speech so a follow-up starts in
/// about 0.2 s instead of 1.4 s. Then it is closed and the device shows its
/// own screen again.
const LINGER: Duration = Duration::from_secs(30);
/// After the devices failed, speak on this computer for this long before
/// trying them again, so each utterance does not pay for a timeout.
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(60);
const LOCAL_POLL: Duration = Duration::from_millis(50);

/// The network speaker to talk through.
#[derive(Debug, Clone)]
pub struct Target {
    /// The name the user gave the device or group, for messages.
    pub name: String,
    pub route: Route,
    /// The volume to speak at, in percent. The device gets its own volume
    /// back after each stream of speech. `None` leaves the volume alone.
    pub volume: Option<u8>,
}

/// How the speaker is reached.
#[derive(Debug, Clone)]
pub enum Route {
    Cast {
        /// A speaker group's own address.
        group: Option<SocketAddr>,
        /// One device, or every member of the group.
        members: Vec<SocketAddr>,
        /// Skip TLS. Only a stand-in receiver in tests speaks plain TCP.
        plain: bool,
    },
    Upnp {
        /// The URL of the renderer's device description.
        location: String,
    },
    Esphome {
        address: SocketAddr,
        /// The device's API encryption key.
        key: [u8; 32],
    },
}

/// Open a playback handle that speaks through `target`. Must be called from
/// inside a tokio runtime. Connecting happens on first use, so this cannot
/// fail because a device is off.
pub fn open(target: Target) -> Result<AudioPlayback> {
    spawn(target, Box::new(|| AudioPlayback::new(None)), true)
}

/// Like [`open`], with the playback used when no device can speak given by
/// `fallback`, and without a desktop notice when that happens. `fallback` is
/// called at most once, on the first failure.
pub fn open_with_fallback(
    target: Target,
    fallback: impl Fn() -> Result<AudioPlayback> + Send + 'static,
) -> Result<AudioPlayback> {
    spawn(target, Box::new(fallback), false)
}

type Fallback = Box<dyn Fn() -> Result<AudioPlayback> + Send>;

fn spawn(target: Target, fallback: Fallback, notify: bool) -> Result<AudioPlayback> {
    let runtime = tokio::runtime::Handle::try_current()
        .context("a network speaker needs the async runtime")?;
    AudioPlayback::with_worker(move |worker| {
        runtime.spawn(Worker::new(target, worker, fallback, notify).run());
        Ok(())
    })
}

/// One device playing the session's stream.
struct Member {
    /// The device's address, for log lines.
    label: String,
    link: Link,
    playing_since: Option<Instant>,
    /// Finished playing, or given up on.
    done: bool,
    /// The connection dropped; the end of playback can only be estimated.
    lost: bool,
}

/// The protocol a device is driven with.
enum Link {
    Cast(Receiver),
    Upnp(UpnpLink),
    Esphome(EsphomeLink),
}

struct EsphomeLink {
    conn: esphome::Connection,
    /// The key of the device's media player.
    player: u32,
    /// The volume to put back after the speech, 0 to 1.
    volume_before: Option<f32>,
    /// When the worker last looked whether the stream has been fetched.
    looked: Instant,
}

/// A message from a device that sends them on its own.
enum DeviceMessage {
    Cast(Incoming),
    Esphome(esphome::Message),
}

struct UpnpLink {
    renderer: Renderer,
    /// The audio URL, to tell the renderer again if it does not start.
    url: String,
    /// When the renderer was last told to play.
    told: Instant,
    /// When it was last asked what it is doing.
    asked: Instant,
    /// The volume to speak at, if it differs from the renderer's own.
    volume: Option<u8>,
    /// The volume to put back after the speech.
    volume_before: Option<u8>,
}

/// What a message, an answer or a dropped connection means for one device.
enum MemberEvent {
    Nothing,
    Finished,
    /// It will not play (any more), and why.
    Failed(String),
}

impl Member {
    fn new(label: String, link: Link) -> Self {
        Self { label, link, playing_since: None, done: false, lost: false }
    }

    fn note_playing(&mut self, session_started: Instant) {
        if self.playing_since.is_none() {
            self.playing_since = Some(Instant::now());
            debug!(
                target: "fono::speaker",
                device = %self.label,
                after_ms = session_started.elapsed().as_millis() as u64,
                "playing"
            );
        }
    }

    fn on_message(&mut self, msg: &DeviceMessage, session_started: Instant) -> MemberEvent {
        let (receiver, msg) = match (&mut self.link, msg) {
            (Link::Cast(receiver), DeviceMessage::Cast(msg)) => (receiver, msg),
            (Link::Esphome(link), DeviceMessage::Esphome(msg)) => {
                return match esphome::player_state(msg, link.player) {
                    Some((PlayerState::Playing, _)) => {
                        self.note_playing(session_started);
                        MemberEvent::Nothing
                    }
                    Some((PlayerState::Idle, _)) if self.playing_since.is_some() => {
                        MemberEvent::Finished
                    }
                    _ => MemberEvent::Nothing,
                };
            }
            _ => return MemberEvent::Nothing,
        };
        match (msg.namespace.as_str(), msg.kind()) {
            (NS_MEDIA, "MEDIA_STATUS") => {
                let entries = msg.payload["status"].as_array().map_or(&[][..], Vec::as_slice);
                let (mut playing, mut idle) = (false, None);
                for entry in entries {
                    if let Some(id) = entry["mediaSessionId"].as_i64() {
                        receiver.media_id = Some(id);
                    }
                    match (entry["playerState"].as_str(), entry["idleReason"].as_str()) {
                        (Some("PLAYING"), _) => playing = true,
                        (Some("IDLE"), Some(reason)) => idle = Some(reason),
                        _ => {}
                    }
                }
                if playing {
                    self.note_playing(session_started);
                }
                match idle {
                    None => MemberEvent::Nothing,
                    Some("FINISHED") => MemberEvent::Finished,
                    // ERROR, or CANCELLED / INTERRUPTED when something else
                    // took the device over.
                    Some(reason) => self.ended(format!("playback ended early ({reason})")),
                }
            }
            (NS_MEDIA, "LOAD_FAILED" | "LOAD_CANCELLED" | "INVALID_REQUEST") => {
                MemberEvent::Failed(format!("it refused the audio ({})", msg.kind()))
            }
            (NS_RECEIVER, "RECEIVER_STATUS") => {
                if let Some(level) = volume_level(&msg.payload) {
                    receiver.volume = Some(level);
                }
                let ours = receiver_app(&msg.payload)
                    .is_some_and(|app| app["sessionId"].as_str() == Some(&receiver.app_instance));
                if ours {
                    MemberEvent::Nothing
                } else {
                    self.ended("something else took over the speaker".into())
                }
            }
            (NS_CONNECTION, "CLOSE") if msg.source == receiver.transport => {
                self.ended("something else took over the speaker".into())
            }
            _ => MemberEvent::Nothing,
        }
    }

    /// Playback stopped without finishing: by voice, by touch, by another
    /// cast, or by an error. A fault only if nothing had been heard yet.
    fn ended(&self, reason: String) -> MemberEvent {
        if self.playing_since.is_some() {
            MemberEvent::Finished
        } else {
            MemberEvent::Failed(reason)
        }
    }

    fn on_hangup(&mut self, reason: String) -> MemberEvent {
        self.lost = true;
        if self.playing_since.is_some() {
            // Already audible: it plays out what it has buffered, and the
            // timer finishes it at the expected end.
            MemberEvent::Nothing
        } else {
            MemberEvent::Failed(reason)
        }
    }

    /// Keep in touch with the device: a heartbeat for Cast when `ping` is
    /// due, a look at what a UPnP renderer is doing when that is due.
    ///
    /// `requested` says the device has asked for the stream, `delivered`
    /// that the stream has been fetched to its end.
    async fn check(
        &mut self,
        now: Instant,
        ping: bool,
        session_started: Instant,
        (requested, delivered): (bool, bool),
    ) -> MemberEvent {
        let state = match &mut self.link {
            Link::Esphome(link) => {
                link.looked = now;
                // A player that was already playing music reports no change
                // when the speech starts over it. Fetching the stream is
                // the sign then; the timer finishes it.
                if requested && now >= session_started + ESPHOME_STATE_WAIT {
                    self.note_playing(session_started);
                }
                return MemberEvent::Nothing;
            }
            Link::Cast(receiver) => {
                if ping && !self.lost && receiver.conn.ping().await.is_err() {
                    return self.on_hangup("it closed the connection".into());
                }
                return MemberEvent::Nothing;
            }
            Link::Upnp(link) => {
                if self.lost || now < link.asked + UPNP_POLL {
                    return MemberEvent::Nothing;
                }
                link.asked = now;
                link.renderer.state().await
            }
        };
        match state {
            Ok(Transport::Playing) => self.note_playing(session_started),
            Ok(Transport::Stopped) if self.playing_since.is_some() => return MemberEvent::Finished,
            Ok(Transport::Stopped) => {
                if let Link::Upnp(link) = &mut self.link {
                    if now >= link.told + UPNP_RETRY && delivered {
                        // It took all of the audio and is idle again: a
                        // short phrase, played between two looks. Telling
                        // it again would say the phrase twice.
                        self.note_playing(session_started);
                        return MemberEvent::Finished;
                    }
                    if now >= link.told + UPNP_RETRY {
                        link.told = now;
                        // Asleep, it took the volume without applying it.
                        if let Some(volume) = link.volume {
                            let _ = link.renderer.set_volume(volume).await;
                        }
                        if let Err(e) = link.renderer.play(&link.url).await {
                            return MemberEvent::Failed(format!("{e:#}"));
                        }
                    }
                }
            }
            Ok(Transport::Starting | Transport::Paused) => {}
            Err(e) => return self.on_hangup(format!("{e:#}")),
        }
        MemberEvent::Nothing
    }

    /// When to look at the device next: a UPnP renderer is asked what it is
    /// doing, an ESPHome device is watched until it reports playing.
    fn next_check(&self) -> Option<Instant> {
        if self.done || self.lost {
            return None;
        }
        match &self.link {
            Link::Upnp(link) => Some(link.asked + UPNP_POLL),
            Link::Esphome(link) if self.playing_since.is_none() => Some(link.looked + UPNP_POLL),
            _ => None,
        }
    }

    /// Have the device fetch and play `url`.
    async fn load(&mut self, url: &str, encoding: Encoding) -> Result<()> {
        match &mut self.link {
            Link::Cast(receiver) => {
                receiver.load(url, &format!("audio/{}", encoding.extension())).await
            }
            Link::Upnp(link) => {
                link.url = url.to_owned();
                link.told = Instant::now();
                link.renderer.play(url).await
            }
            Link::Esphome(link) => link.conn.announce(link.player, url).await,
        }
    }

    /// Cut playback now.
    async fn stop(&mut self) {
        if self.lost {
            return;
        }
        match &mut self.link {
            Link::Cast(receiver) => receiver.stop_media().await,
            Link::Upnp(link) => {
                let _ = link.renderer.stop().await;
            }
            Link::Esphome(link) => {
                let _ = link.conn.stop_announcement(link.player).await;
            }
        }
    }

    /// Give the device back the volume it had before the speech.
    async fn restore_volume(&mut self) {
        match &mut self.link {
            Link::Cast(receiver) if !self.lost => receiver.restore_volume().await,
            Link::Upnp(link) => {
                if let Some(before) = link.volume_before.take() {
                    let _ = link.renderer.set_volume(before).await;
                }
            }
            Link::Esphome(link) if !self.lost => {
                if let Some(before) = link.volume_before.take() {
                    let _ = link.conn.set_volume(link.player, before).await;
                }
                link.conn.goodbye().await;
            }
            Link::Cast(_) | Link::Esphome(_) => {}
        }
    }

    /// When to stop waiting for this device to report the end of `audio`.
    fn overdue_at(&self, audio: Duration) -> Option<Instant> {
        let slack = if self.lost { Duration::ZERO } else { FINISH_SLACK };
        self.playing_since.map(|p| p + audio + slack)
    }
}

/// One stream of speech, from loading it to the end of playback on every
/// device.
struct Session {
    members: Vec<Member>,
    stream: Arc<SpeechStream>,
    http: JoinHandle<()>,
    /// Pending units of the playback handle carried by this stream.
    units: usize,
    /// A streamed utterance is between its begin and its end.
    unit_open: bool,
    started: Instant,
    last_audio: Instant,
    last_ping: Instant,
    closed_at: Option<Instant>,
    /// When the devices first had enough to start playing: the stream ended
    /// or passed [`DEVICE_START_BYTES`].
    ready_since: Option<Instant>,
    /// Why the last device that never played gave up.
    failure: Option<String>,
}

/// What became of a session after an event or a timer.
enum Outcome {
    Running,
    /// Playback ended (or must be assumed to have) on every device.
    Finished,
    /// Nothing was heard anywhere; speak on this computer instead.
    Failed(String),
}

impl Session {
    fn audio(&self) -> Duration {
        Duration::from_secs_f64(self.stream.seconds())
    }

    fn active(&self) -> impl Iterator<Item = &Member> {
        self.members.iter().filter(|m| !m.done)
    }

    /// When to end the stream, if no more audio arrives.
    fn close_at(&self) -> Option<Instant> {
        if self.closed_at.is_some() || self.unit_open || self.units == 0 {
            return None;
        }
        let grace = self.last_audio + CLOSE_GRACE;
        if self.stream.output_bytes() < DEVICE_START_BYTES {
            // Too little for a device to start on its own.
            return Some(grace);
        }
        let first = self.active().filter_map(|m| m.playing_since).min();
        first.map(|p| grace.max(p + self.audio().saturating_sub(CLOSE_BEFORE_END)))
    }

    /// When playback is overdue: the devices had enough audio this long ago
    /// and one of them has not reported playing.
    fn play_overdue_at(&self) -> Option<Instant> {
        let waiting = self.active().any(|m| m.playing_since.is_none());
        self.ready_since.filter(|_| waiting).map(|ready| ready + PLAY_TIMEOUT)
    }

    /// When to give up waiting for the first device to report the end.
    fn finish_overdue_at(&self) -> Option<Instant> {
        self.closed_at?;
        let audio = self.audio();
        self.active().filter_map(|m| m.overdue_at(audio)).min()
    }

    /// Record the moment the devices have enough audio to start.
    fn note_ready(&mut self, now: Instant) {
        if self.closed_at.is_some() || self.stream.output_bytes() >= DEVICE_START_BYTES {
            self.ready_since.get_or_insert(now);
        }
    }

    fn deadline(&self) -> Option<Instant> {
        let fetch = (self.stream.requests() == 0).then_some(self.started + FETCH_TIMEOUT);
        let gate = (!self.stream.released()).then_some(self.started + GATE_TIMEOUT);
        let ping = self.active().any(|m| !m.lost).then_some(self.last_ping + HEARTBEAT);
        let check = self.members.iter().filter_map(Member::next_check).min();
        [
            self.close_at(),
            fetch,
            gate,
            self.play_overdue_at(),
            self.finish_overdue_at(),
            ping,
            check,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Record what happened to one device.
    fn apply(&mut self, index: usize, event: MemberEvent) {
        let member = &mut self.members[index];
        match event {
            MemberEvent::Nothing => {}
            MemberEvent::Finished => member.done = true,
            MemberEvent::Failed(reason) => {
                member.done = true;
                debug!(target: "fono::speaker", device = %member.label, "gave up: {reason}");
                self.failure = Some(reason);
            }
        }
    }

    fn outcome(&mut self) -> Outcome {
        if self.active().next().is_some() {
            Outcome::Running
        } else if self.members.iter().any(|m| m.playing_since.is_some()) {
            Outcome::Finished
        } else {
            Outcome::Failed(self.failure.take().unwrap_or_else(|| "it did not play".into()))
        }
    }

    async fn on_timer(&mut self, now: Instant) -> Outcome {
        if self.close_at().is_some_and(|t| now >= t) {
            self.stream.close();
            self.closed_at = Some(now);
        }
        self.note_ready(now);
        if !self.stream.released() && now >= self.started + GATE_TIMEOUT {
            self.stream.release();
        }
        if self.stream.requests() == 0 && now >= self.started + FETCH_TIMEOUT {
            return Outcome::Failed(
                "it did not fetch the audio from this computer (a firewall may block it)".into(),
            );
        }
        let play_overdue = self.play_overdue_at().is_some_and(|t| now >= t);
        let closed = self.closed_at.is_some();
        let audio = self.audio();
        let ping = now >= self.last_ping + HEARTBEAT;
        if ping {
            self.last_ping = now;
        }
        let started = self.started;
        let fetched = (self.stream.requests() > 0, self.stream.delivered());
        for index in 0..self.members.len() {
            let member = &mut self.members[index];
            if member.done {
                continue;
            }
            let event = if play_overdue && member.playing_since.is_none() {
                MemberEvent::Failed("it did not start playing".into())
            } else if closed && member.overdue_at(audio).is_some_and(|t| now >= t) {
                MemberEvent::Finished
            } else {
                member.check(now, ping, started, fetched).await
            };
            self.apply(index, event);
        }
        self.outcome()
    }

    /// The Cast receiver instances this session used, to close them later.
    fn receivers(&self) -> Vec<(SocketAddr, String)> {
        self.members
            .iter()
            .filter_map(|m| match &m.link {
                Link::Cast(receiver) => Some((receiver.address, receiver.app_instance.clone())),
                Link::Upnp(_) | Link::Esphome(_) => None,
            })
            .collect()
    }

    /// The speech is over, heard or not: give the devices their volume back.
    async fn finish(&mut self) {
        for member in &mut self.members {
            member.restore_volume().await;
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.http.abort();
    }
}

/// Speech redirected to this computer while no device can be used.
struct Local {
    playback: AudioPlayback,
    /// Pending units of the remote handle now playing here.
    units: usize,
    unit_open: bool,
}

struct Worker {
    target: Target,
    fallback: Fallback,
    /// Tell the user on the desktop when speech falls back after a fault.
    notify: bool,
    commands: UnboundedReceiver<PlaybackCmd>,
    commands_open: bool,
    pending: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    session: Option<Session>,
    local: Option<Local>,
    /// Audio that arrived after the stream ended; it waits for the devices
    /// to finish, then starts a new stream.
    backlog: VecDeque<PlaybackCmd>,
    /// The receiver apps we left loaded, and when to close them.
    warm: Option<(Vec<(SocketAddr, String)>, Instant)>,
    avoid_device_until: Option<Instant>,
}

impl Worker {
    fn new(target: Target, worker: PlaybackWorker, fallback: Fallback, notify: bool) -> Self {
        Self {
            target,
            fallback,
            notify,
            commands: worker.commands,
            commands_open: true,
            pending: worker.pending,
            stop: worker.stop,
            session: None,
            local: None,
            backlog: VecDeque::new(),
            warm: None,
            avoid_device_until: None,
        }
    }

    async fn run(mut self) {
        loop {
            let local_busy = self.local.as_ref().is_some_and(|l| l.units > 0);
            if !self.commands_open && self.session.is_none() && !local_busy && self.warm.is_none() {
                return;
            }
            let deadline = self.deadline();
            tokio::select! {
                // Audio first. A timer round can take a second when a device
                // answers slowly; if it could win over waiting audio, the
                // audio would trickle in at one piece per round.
                biased;
                cmd = self.commands.recv(), if self.commands_open => match cmd {
                    Some(cmd) => self.on_command(cmd).await,
                    None => self.commands_open = false,
                },
                (index, msg) = next_message(&mut self.session) => {
                    if let Some(session) = self.session.as_mut() {
                        let member = &mut session.members[index];
                        let event = match msg {
                            Some(msg) => member.on_message(&msg, session.started),
                            None => member.on_hangup("it closed the connection".into()),
                        };
                        session.apply(index, event);
                        let outcome = session.outcome();
                        self.settle(outcome).await;
                    }
                }
                () = sleep_until(deadline) => self.on_timer().await,
            }
        }
    }

    fn deadline(&self) -> Option<Instant> {
        let mut at = self.session.as_ref().and_then(Session::deadline);
        let mut sooner = |t: Instant| at = Some(at.map_or(t, |a| a.min(t)));
        if self.local.as_ref().is_some_and(|l| l.units > 0) {
            sooner(Instant::now() + LOCAL_POLL);
        }
        if self.session.is_none() {
            if let Some((_, until)) = &self.warm {
                sooner(*until);
            }
        }
        at
    }

    async fn on_timer(&mut self) {
        let now = Instant::now();
        if let Some(session) = self.session.as_mut() {
            let outcome = session.on_timer(now).await;
            self.settle(outcome).await;
        }
        if let Some(local) = self.local.as_mut() {
            if local.units > 0 && !local.unit_open && local.playback.is_idle() {
                done(&self.pending, std::mem::take(&mut local.units));
            }
        }
        if self.session.is_none() && self.warm.as_ref().is_some_and(|(_, until)| now >= *until) {
            let (receivers, _) = self.warm.take().expect("checked above");
            let plain = matches!(self.target.route, Route::Cast { plain: true, .. });
            let closing = receivers
                .iter()
                .map(|(address, app_instance)| -> Joined<'_, Result<()>> {
                    Box::pin(receiver::close(*address, plain, app_instance))
                })
                .collect();
            for (result, (address, _)) in join_all(closing).await.iter().zip(&receivers) {
                if let Err(e) = result {
                    debug!(target: "fono::speaker", device = %address, "closing the receiver: {e:#}");
                }
            }
        }
    }

    async fn on_command(&mut self, cmd: PlaybackCmd) {
        if matches!(cmd, PlaybackCmd::Drain) {
            self.abort().await;
            self.stop.store(false, Ordering::SeqCst);
            return;
        }
        if self.stop.load(Ordering::SeqCst) {
            // `stop()` was called after this was queued; its Drain follows.
            return;
        }
        if self.local.as_ref().is_some_and(|l| l.units > 0) {
            self.play_locally(cmd);
            return;
        }
        if self.session.as_ref().is_some_and(|s| s.closed_at.is_some()) {
            self.backlog.push_back(cmd);
            return;
        }
        if self.session.is_none() {
            if self.avoid_device_until.is_some_and(|t| Instant::now() < t) {
                self.play_locally(cmd);
                return;
            }
            match start(&self.target).await {
                Ok(session) => {
                    self.warm = None;
                    self.session = Some(session);
                }
                Err(e) => {
                    self.device_unusable(&e);
                    self.play_locally(cmd);
                    return;
                }
            }
        }
        let session = self.session.as_mut().expect("session started above");
        let now = Instant::now();
        match cmd {
            PlaybackCmd::Play { pcm, sample_rate } => {
                session.stream.push(&pcm, sample_rate);
                session.units += 1;
                session.last_audio = now;
            }
            PlaybackCmd::StreamBegin => {
                session.units += 1;
                session.unit_open = true;
            }
            PlaybackCmd::StreamChunk { pcm, sample_rate } => {
                session.stream.push(&pcm, sample_rate);
                session.last_audio = now;
            }
            PlaybackCmd::StreamEnd => {
                session.unit_open = false;
                session.last_audio = now;
            }
            PlaybackCmd::Drain => unreachable!("handled above"),
        }
        session.note_ready(now);
    }

    /// Act on what a session reported.
    async fn settle(&mut self, outcome: Outcome) {
        let mut session = match outcome {
            Outcome::Running => return,
            Outcome::Finished | Outcome::Failed(_) => match self.session.take() {
                Some(session) => session,
                None => return,
            },
        };
        session.finish().await;
        self.warm = Some((session.receivers(), Instant::now() + LINGER));
        if let Outcome::Failed(reason) = outcome {
            self.device_unusable(&StartError::Failed(anyhow!(reason)));
            // Nothing was heard, so say all of it here.
            let (pcm, rate) = session.stream.replay();
            session.stream.abort();
            if let Some(local) = self.local_playback() {
                local.units += session.units;
                local.unit_open = session.unit_open;
                let ok = local.playback.begin_stream().is_ok()
                    && local.playback.push_stream(pcm, rate).is_ok()
                    && (session.unit_open || local.playback.end_stream().is_ok());
                if !ok {
                    local.unit_open = false;
                }
            } else {
                done(&self.pending, session.units);
            }
        } else {
            debug!(
                target: "fono::speaker",
                speaker = %self.target.name,
                seconds = session.stream.seconds(),
                "speech finished"
            );
            done(&self.pending, session.units);
        }
        for cmd in std::mem::take(&mut self.backlog) {
            self.on_command(cmd).await;
        }
    }

    /// Note that no device can speak right now, and why.
    fn device_unusable(&mut self, error: &StartError) {
        let name = &self.target.name;
        match error {
            StartError::Busy(what) => info!(
                target: "fono::speaker",
                "{name} is playing {what}; speaking on this computer instead"
            ),
            StartError::Failed(e) => {
                warn!(
                    target: "fono::speaker",
                    "cannot speak on {name}: {e:#}; speaking on this computer instead"
                );
                if self.notify {
                    fono_core::notify::send(
                        &format!("Fono could not speak on {name}"),
                        &format!("{e:#}. Speaking on this computer instead."),
                        "audio-speakers",
                        6_000,
                        fono_core::notify::Urgency::Normal,
                    );
                }
                self.avoid_device_until = Some(Instant::now() + RETRY_AFTER_FAILURE);
            }
        }
    }

    fn local_playback(&mut self) -> Option<&mut Local> {
        if self.local.is_none() {
            match (self.fallback)() {
                Ok(playback) => {
                    self.local = Some(Local { playback, units: 0, unit_open: false });
                }
                Err(e) => warn!(target: "fono::speaker", "no local audio either: {e:#}"),
            }
        }
        self.local.as_mut()
    }

    fn play_locally(&mut self, cmd: PlaybackCmd) {
        let opens_unit = matches!(cmd, PlaybackCmd::Play { .. } | PlaybackCmd::StreamBegin);
        let Some(local) = self.local_playback() else {
            if opens_unit {
                done(&self.pending, 1);
            }
            return;
        };
        let sent = match cmd {
            PlaybackCmd::Play { pcm, sample_rate } => local.playback.enqueue(pcm, sample_rate),
            PlaybackCmd::StreamBegin => {
                local.unit_open = true;
                local.playback.begin_stream()
            }
            PlaybackCmd::StreamChunk { pcm, sample_rate } => {
                local.playback.push_stream(pcm, sample_rate)
            }
            PlaybackCmd::StreamEnd => {
                local.unit_open = false;
                local.playback.end_stream()
            }
            PlaybackCmd::Drain => Ok(()),
        };
        if opens_unit {
            local.units += 1;
        }
        if let Err(e) = sent {
            warn!(target: "fono::speaker", "local playback failed: {e:#}");
            local.unit_open = false;
        }
    }

    /// Cut speech now: `stop()` on the handle, for barge-in and Escape.
    async fn abort(&mut self) {
        self.backlog.clear();
        if let Some(mut session) = self.session.take() {
            session.stream.abort();
            for member in &mut session.members {
                member.stop().await;
            }
            session.finish().await;
            self.warm = Some((session.receivers(), Instant::now() + LINGER));
        }
        if let Some(local) = self.local.as_mut() {
            local.playback.stop();
            local.units = 0;
            local.unit_open = false;
        }
    }
}

/// The next message from any device of the session, with the device's index.
/// `None` means that device hung up. Never resolves without a live
/// connection.
async fn next_message(session: &mut Option<Session>) -> (usize, Option<DeviceMessage>) {
    let Some(session) = session else { return std::future::pending().await };
    std::future::poll_fn(|cx| {
        for (index, member) in session.members.iter_mut().enumerate() {
            if member.lost {
                continue;
            }
            let next = match &mut member.link {
                Link::Cast(receiver) => {
                    receiver.conn.poll_next(cx).map(|m| m.map(DeviceMessage::Cast))
                }
                Link::Esphome(link) => {
                    link.conn.poll_next(cx).map(|m| m.map(DeviceMessage::Esphome))
                }
                Link::Upnp(_) => Poll::Pending,
            };
            if let Poll::Ready(msg) = next {
                return Poll::Ready((index, msg));
            }
        }
        Poll::Pending
    })
    .await
}

type Joined<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Run `futures` at the same time and return their results in order. Every
/// future is polled on each wake-up, which is fine for a handful of devices
/// and keeps the general-purpose combinator out of the binary.
async fn join_all<T>(mut futures: Vec<Joined<'_, T>>) -> Vec<T> {
    let mut results: Vec<Option<T>> = futures.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut waiting = false;
        for (future, result) in futures.iter_mut().zip(&mut results) {
            if result.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *result = Some(value),
                    Poll::Pending => waiting = true,
                }
            }
        }
        if waiting {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    results.into_iter().flatten().collect()
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Mark `units` of the handle as played. `stop()` may have reset the count
/// meanwhile, so never go below zero.
fn done(pending: &AtomicUsize, units: usize) {
    let mut current = pending.load(Ordering::SeqCst);
    while let Err(actual) = pending.compare_exchange(
        current,
        current.saturating_sub(units),
        Ordering::SeqCst,
        Ordering::SeqCst,
    ) {
        current = actual;
    }
}

/// Start the media receiver on a speaker group itself, which keeps its
/// rooms in sync. `None` when a member plays something of its own: starting
/// the group would stop that.
async fn through_group(
    group: SocketAddr,
    members: &[SocketAddr],
    plain: bool,
    volume: Option<u8>,
) -> Result<Option<Receiver>, StartError> {
    let device = Device::connect(group, plain).await?;
    if device.is_idle() {
        let checks = members
            .iter()
            .map(|address| -> Joined<'_, bool> {
                Box::pin(async move {
                    match Device::connect(*address, plain).await {
                        Ok(mut member) => !matches!(member.busy_with().await, Ok(None)),
                        // Off or out of reach: the group plays without it.
                        Err(_) => false,
                    }
                })
            })
            .collect();
        if join_all(checks).await.contains(&true) {
            return Ok(None);
        }
    }
    device.prepare(volume).await.map(Some)
}

/// The Cast devices to load the stream on: the group when it can be used,
/// else every member that is free.
async fn cast_members(
    target: &Target,
    group: Option<SocketAddr>,
    addresses: &[SocketAddr],
    plain: bool,
) -> Result<Vec<Member>, StartError> {
    let member =
        |receiver: Receiver| Member::new(receiver.address.to_string(), Link::Cast(receiver));
    if let Some(group) = group {
        match through_group(group, addresses, plain, target.volume).await {
            Ok(Some(receiver)) => return Ok(vec![member(receiver)]),
            Ok(None) => info!(
                target: "fono::speaker",
                "a member of {} is busy; speaking on the others", target.name
            ),
            Err(StartError::Busy(what)) => return Err(StartError::Busy(what)),
            Err(StartError::Failed(e)) => debug!(
                target: "fono::speaker",
                "{} does not answer as a group ({e:#}); trying its members", target.name
            ),
        }
    }
    let volume = target.volume;
    let preparing = addresses
        .iter()
        .map(|address| -> Joined<'_, Result<Receiver, StartError>> {
            Box::pin(async move { Device::connect(*address, plain).await?.prepare(volume).await })
        })
        .collect();
    let prepared = join_all(preparing).await;

    let several = addresses.len() > 1;
    let mut members = Vec::new();
    let mut error = None;
    for (address, result) in addresses.iter().zip(prepared) {
        match result {
            Ok(receiver) => members.push(member(receiver)),
            Err(e) => {
                match &e {
                    StartError::Busy(what) if several => {
                        info!(target: "fono::speaker", "{address} is playing {what}; skipping it");
                    }
                    StartError::Failed(e) if several => {
                        warn!(target: "fono::speaker", "skipping {address}: {e:#}");
                    }
                    _ => {}
                }
                // A fault outranks "busy": it is the one worth a retry delay.
                if error.is_none() || matches!(e, StartError::Failed(_)) {
                    error = Some(e);
                }
            }
        }
    }
    if members.is_empty() {
        return Err(error.unwrap_or_else(|| StartError::Failed(anyhow!("no device to speak on"))));
    }
    Ok(members)
}

/// Find a UPnP renderer and make sure it is free.
async fn upnp_member(location: &str, volume: Option<u8>) -> Result<Member, StartError> {
    let renderer = Renderer::describe(location).await?;
    if renderer.state().await? != Transport::Stopped
        && !renderer.current_url().await?.contains(SPEECH_PATH)
    {
        return Err(StartError::Busy("something".into()));
    }
    let before = match volume {
        Some(_) => renderer.volume().await.ok().flatten(),
        None => None,
    };
    let volume = volume.filter(|wanted| before.is_some_and(|before| before != *wanted));
    if let Some(wanted) = volume {
        renderer.set_volume(wanted).await?;
    }
    let now = Instant::now();
    let link = UpnpLink {
        renderer,
        url: String::new(),
        told: now,
        asked: now,
        volume,
        volume_before: before.filter(|_| volume.is_some()),
    };
    Ok(Member::new(location.to_owned(), Link::Upnp(link)))
}

/// Connect to an ESPHome device and find its media player.
async fn esphome_member(
    address: SocketAddr,
    key: &[u8; 32],
    volume: Option<u8>,
) -> Result<Member, StartError> {
    let mut conn = esphome::Connection::connect(address, key, ESPHOME_CONNECT_TIMEOUT).await?;
    let (player, _, now) = conn.open_player().await?;
    let wanted = volume.map(|percent| f32::from(percent) / 100.0);
    let wanted = wanted.filter(|wanted| (wanted - now).abs() > 0.03);
    if let Some(wanted) = wanted {
        conn.set_volume(player, wanted).await?;
    }
    let link =
        EsphomeLink { conn, player, volume_before: wanted.map(|_| now), looked: Instant::now() };
    Ok(Member::new(address.to_string(), Link::Esphome(link)))
}

/// Get every usable device of `target` ready and tell it to load our stream.
async fn start(target: &Target) -> Result<Session, StartError> {
    let started = Instant::now();
    let (mut members, encoding) = match &target.route {
        Route::Cast { group, members, plain } => {
            (cast_members(target, *group, members, *plain).await?, Encoding::Flac)
        }
        Route::Upnp { location } => {
            (vec![upnp_member(location, target.volume).await?], Encoding::Wav)
        }
        Route::Esphome { address, key } => {
            (vec![esphome_member(*address, key, target.volume).await?], Encoding::FlacMono)
        }
    };

    // One port for all devices, on the interface that reaches the first.
    let local_ip = match &members[0].link {
        Link::Cast(receiver) => receiver.conn.local_ip,
        Link::Upnp(link) => link.renderer.local_ip,
        Link::Esphome(link) => link.conn.local_ip,
    };
    let listener = TcpListener::bind((local_ip, 0)).await.context("opening the audio port")?;
    let port = listener.local_addr().context("audio port")?.port();
    let path = format!("{SPEECH_PATH}{}.{}", random_token()?, encoding.extension());
    let host = match local_ip {
        std::net::IpAddr::V6(ip) => format!("[{ip}]"),
        std::net::IpAddr::V4(ip) => ip.to_string(),
    };
    let stream = SpeechStream::new(members.len(), encoding);
    let http = tokio::spawn(serve(listener, path.clone(), stream.clone()));

    let url = format!("http://{host}:{port}{path}");
    let mut failure = None;
    for member in &mut members {
        if let Err(e) = member.load(&url, encoding).await {
            warn!(target: "fono::speaker", "skipping {}: {e:#}", member.label);
            member.done = true;
            member.lost = true;
            failure = Some(format!("{e:#}"));
        }
    }
    debug!(
        target: "fono::speaker",
        speaker = %target.name,
        devices = members.len(),
        setup_ms = started.elapsed().as_millis() as u64,
        "stream offered"
    );
    let now = Instant::now();
    Ok(Session {
        members,
        stream,
        http,
        units: 0,
        unit_open: false,
        started: now,
        last_audio: now,
        last_ping: now,
        closed_at: None,
        ready_since: None,
        failure,
    })
}

pub(super) fn random_token() -> Result<String> {
    use std::fmt::Write as _;
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|e| anyhow!("no random source: {e}"))?;
    Ok(bytes.iter().fold(String::with_capacity(32), |mut token, b| {
        let _ = write!(token, "{b:02x}");
        token
    }))
}
