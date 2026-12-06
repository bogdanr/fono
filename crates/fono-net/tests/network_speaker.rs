// SPDX-License-Identifier: GPL-3.0-only
//! Speech through network speakers, against stand-ins: a receiver that
//! speaks the Cast protocol over plain TCP and fetches the audio the way a
//! Nest Hub does, a UPnP renderer, and an ESPHome device.

#![cfg(feature = "network-speakers")]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fono_audio::{AudioPlayback, PlaybackCmd};
use fono_net::cast::message::{encode, read_message, NS_MEDIA, NS_RECEIVER};
use fono_net::network_speaker::{open_with_fallback, Route, Target};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const MEDIA_RECEIVER: &str = "CC1AD845";

/// What the stand-in receiver saw.
#[derive(Default)]
struct Seen {
    /// Each fetched stream, as the bytes of its HTTP body.
    streams: Vec<Vec<u8>>,
    loads: usize,
    launches: usize,
    /// Every volume level the device was set to, in order.
    volumes: Vec<f64>,
    media_stops: usize,
    receiver_stops: usize,
}

struct Receiver {
    address: SocketAddr,
    seen: Arc<Mutex<Seen>>,
}

/// The app the receiver shows when a sender connects.
#[derive(Clone, Copy, PartialEq)]
enum Showing {
    IdleScreen,
    Music,
}

impl Receiver {
    async fn start(showing: Showing) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let app = Arc::new(Mutex::new(match showing {
            Showing::IdleScreen => json!({ "appId": "E8C28D3C", "displayName": "Backdrop",
                "isIdleScreen": true, "sessionId": "idle", "transportId": "idle" }),
            Showing::Music => json!({ "appId": "MUSIC", "displayName": "Music",
                "isIdleScreen": false, "sessionId": "music", "transportId": "music" }),
        }));
        let task_seen = seen.clone();
        tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                tokio::spawn(connection(socket, task_seen.clone(), app.clone()));
            }
        });
        Self { address, seen }
    }

    /// Everything seen so far, leaving the record empty.
    fn seen(&self) -> Seen {
        std::mem::take(&mut *self.seen.lock().unwrap())
    }

    fn target(&self) -> Target {
        cast("Test display", None, &[self])
    }
}

/// A Cast target: `members`, behind `group` if there is one.
fn cast(name: &str, group: Option<&Receiver>, members: &[&Receiver]) -> Target {
    Target {
        name: name.into(),
        route: Route::Cast {
            group: group.map(|g| g.address),
            members: members.iter().map(|m| m.address).collect(),
            plain: true,
        },
        volume: None,
    }
}

async fn connection(socket: TcpStream, seen: Arc<Mutex<Seen>>, app: Arc<Mutex<Value>>) {
    let (mut read, write) = socket.into_split();
    let write = Arc::new(tokio::sync::Mutex::new(write));
    let send = move |source: &'static str, namespace: &'static str, payload: Value| {
        let write = write.clone();
        async move {
            let frame = encode(source, "*", namespace, &payload);
            let _ = write.lock().await.write_all(&frame).await;
        }
    };
    let receiver_status = |app: &Value| {
        json!({ "type": "RECEIVER_STATUS", "status": { "applications": [app],
            "volume": { "level": 0.5, "muted": false } } })
    };
    while let Ok(msg) = read_message(&mut read).await {
        match (msg.namespace.as_str(), msg.kind()) {
            (NS_RECEIVER, "GET_STATUS") => {
                let status = receiver_status(&app.lock().unwrap());
                send("receiver-0", NS_RECEIVER, status).await;
            }
            (NS_RECEIVER, "LAUNCH") => {
                seen.lock().unwrap().launches += 1;
                *app.lock().unwrap() = json!({ "appId": MEDIA_RECEIVER,
                    "displayName": "Default Media Receiver", "isIdleScreen": false,
                    "sessionId": "session-1", "transportId": "transport-1" });
                let status = receiver_status(&app.lock().unwrap());
                send("receiver-0", NS_RECEIVER, status).await;
            }
            (NS_RECEIVER, "STOP") => {
                seen.lock().unwrap().receiver_stops += 1;
                *app.lock().unwrap() = json!({ "appId": "E8C28D3C", "displayName": "Backdrop",
                    "isIdleScreen": true, "sessionId": "idle", "transportId": "idle" });
                let status = receiver_status(&app.lock().unwrap());
                send("receiver-0", NS_RECEIVER, status).await;
            }
            (NS_RECEIVER, "SET_VOLUME") => {
                let level = msg.payload["volume"]["level"].as_f64().unwrap();
                seen.lock().unwrap().volumes.push(level);
            }
            (NS_MEDIA, "GET_STATUS") => {
                send("transport-1", NS_MEDIA, json!({ "type": "MEDIA_STATUS", "status": [] }))
                    .await;
            }
            (NS_MEDIA, "STOP") => seen.lock().unwrap().media_stops += 1,
            (NS_MEDIA, "LOAD") => {
                seen.lock().unwrap().loads += 1;
                let url = msg.payload["media"]["contentId"].as_str().unwrap().to_owned();
                let (seen, send) = (seen.clone(), send.clone());
                tokio::spawn(async move {
                    let status = |state: &str, reason: Value| {
                        json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 1,
                            "playerState": state, "idleReason": reason }] })
                    };
                    let playing = || send("transport-1", NS_MEDIA, status("PLAYING", Value::Null));
                    if let Some(body) = fetch(&url, playing).await {
                        seen.lock().unwrap().streams.push(body);
                        send("transport-1", NS_MEDIA, status("IDLE", json!("FINISHED"))).await;
                    }
                });
            }
            _ => {}
        }
    }
}

/// GET `url` and return its de-chunked body, or `None` if the server cut it
/// short. `on_first_audio` runs once the first audio bytes have arrived.
async fn fetch<F: std::future::Future<Output = ()>>(
    url: &str,
    mut on_first_audio: impl FnMut() -> F,
) -> Option<Vec<u8>> {
    let rest = url.strip_prefix("http://")?;
    let (host, path) = rest.split_once('/')?;
    let mut socket = TcpStream::connect(host).await.ok()?;
    socket
        .write_all(
            format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\nRange: bytes=0-\r\n\r\n").as_bytes(),
        )
        .await
        .ok()?;
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).await.ok()?;
    assert!(line.starts_with("HTTP/1.1 200"), "unexpected status line: {line}");
    loop {
        line.clear();
        reader.read_line(&mut line).await.ok()?;
        if line == "\r\n" {
            break;
        }
    }
    let mut body = Vec::new();
    let mut announced = false;
    loop {
        line.clear();
        if reader.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        let size = usize::from_str_radix(line.trim(), 16).ok()?;
        let mut chunk = vec![0u8; size + 2];
        reader.read_exact(&mut chunk).await.ok()?;
        if size == 0 {
            return Some(body);
        }
        body.extend_from_slice(&chunk[..size]);
        if !announced && body.len() > 42 {
            announced = true;
            on_first_audio().await;
        }
    }
}

/// A playback handle that plays nothing and counts what it was asked to play.
fn counting_playback(samples: Arc<AtomicUsize>) -> AudioPlayback {
    AudioPlayback::with_worker(move |mut worker| {
        tokio::spawn(async move {
            while let Some(cmd) = worker.commands.recv().await {
                match cmd {
                    PlaybackCmd::Play { pcm, .. } => {
                        samples.fetch_add(pcm.len(), Ordering::SeqCst);
                        worker.pending.fetch_sub(1, Ordering::SeqCst);
                    }
                    PlaybackCmd::StreamChunk { pcm, .. } => {
                        samples.fetch_add(pcm.len(), Ordering::SeqCst);
                    }
                    PlaybackCmd::StreamEnd => {
                        worker.pending.fetch_sub(1, Ordering::SeqCst);
                    }
                    PlaybackCmd::StreamBegin | PlaybackCmd::Drain => {}
                }
            }
        });
        Ok(())
    })
    .unwrap()
}

fn open(receiver: &Receiver) -> (AudioPlayback, Arc<AtomicUsize>) {
    let local = Arc::new(AtomicUsize::new(0));
    let counter = local.clone();
    let playback =
        open_with_fallback(receiver.target(), move || Ok(counting_playback(counter.clone())))
            .unwrap();
    (playback, local)
}

async fn until_idle(playback: &AudioPlayback) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !playback.is_idle() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("playback never finished");
}

/// Stereo frames in a stream of uncompressed FLAC, and its sample rate.
/// Walks the frames, so it also checks that they line up.
fn flac_frames(flac: &[u8]) -> (usize, u32) {
    assert_eq!(&flac[0..4], b"fLaC");
    let rate = u32::from_be_bytes([0, flac[18], flac[19], flac[20]]) >> 4;
    let (mut at, mut frames) = (42, 0);
    while at < flac.len() {
        assert_eq!(&flac[at..at + 4], [0xFF, 0xF8, 0x7E, 0x18], "frame header at {at}");
        // The frame number is one byte below 128, two bytes below 2048.
        let number = if flac[at + 4] < 0x80 { 1 } else { 2 };
        let size_at = at + 4 + number;
        let block = usize::from(u16::from_be_bytes([flac[size_at], flac[size_at + 1]])) + 1;
        frames += block;
        // Block size, sample rate, CRC-8; two channels; CRC-16.
        at = size_at + 5 + 2 * (1 + 2 * block) + 2;
    }
    assert_eq!(at, flac.len(), "the last frame is whole");
    (frames, rate)
}

/// Frames a stream of `samples` at 24 kHz becomes: four times the rate, in
/// blocks of 4096 with the last one filled up.
fn sent_frames(samples: usize) -> usize {
    (samples * 4).div_ceil(4096) * 4096
}

fn tone(samples: usize) -> Vec<f32> {
    (0..samples).map(|i| (i as f32 * 0.05).sin() * 0.5).collect()
}

#[tokio::test]
async fn one_utterance_is_fetched_as_flac_and_the_handle_goes_idle() {
    let receiver = Receiver::start(Showing::IdleScreen).await;
    let (playback, local) = open(&receiver);

    playback.enqueue(tone(12_000), 24_000).unwrap();
    assert!(!playback.is_idle());
    until_idle(&playback).await;

    let seen = receiver.seen();
    assert_eq!((seen.launches, seen.loads), (1, 1));
    // 24 kHz is sent at four times the rate, so the device's start-up buffer
    // holds a quarter of the speech.
    assert_eq!(flac_frames(&seen.streams[0]), (sent_frames(12_000), 96_000));
    assert!(seen.volumes.is_empty(), "the volume is left alone unless one is set");
    assert_eq!(local.load(Ordering::SeqCst), 0, "nothing played on this computer");
}

#[tokio::test]
async fn the_volume_is_set_for_the_speech_and_put_back_after() {
    let receiver = Receiver::start(Showing::IdleScreen).await;
    let target = Target { volume: Some(30), ..receiver.target() };
    let playback = open_with_fallback(target, || AudioPlayback::new(None)).unwrap();

    playback.enqueue(tone(2_400), 24_000).unwrap();
    until_idle(&playback).await;

    // The stand-in reports a volume of 0.5. Give it a moment to read the
    // last request.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(receiver.seen().volumes, [0.3, 0.5]);
}

#[tokio::test]
async fn sentences_that_follow_closely_share_one_stream() {
    let receiver = Receiver::start(Showing::IdleScreen).await;
    let (playback, _) = open(&receiver);

    // 0.8 s: enough for the device to start before the stream ends.
    playback.begin_stream().unwrap();
    playback.push_stream(tone(19_200), 24_000).unwrap();
    playback.end_stream().unwrap();
    // The next sentence arrives while the first is still playing.
    tokio::time::sleep(Duration::from_millis(250)).await;
    playback.begin_stream().unwrap();
    playback.push_stream(tone(4_800), 24_000).unwrap();
    playback.end_stream().unwrap();
    until_idle(&playback).await;

    let seen = receiver.seen();
    assert_eq!(seen.loads, 1, "both sentences in one stream");
    assert_eq!(flac_frames(&seen.streams[0]).0, sent_frames(19_200 + 4_800));
}

#[tokio::test]
async fn a_group_with_free_members_plays_through_the_group() {
    let group = Receiver::start(Showing::IdleScreen).await;
    let kitchen = Receiver::start(Showing::IdleScreen).await;
    let office = Receiver::start(Showing::IdleScreen).await;
    let local = Arc::new(AtomicUsize::new(0));
    let counter = local.clone();
    let target = cast("Home group", Some(&group), &[&kitchen, &office]);
    let playback =
        open_with_fallback(target, move || Ok(counting_playback(counter.clone()))).unwrap();

    playback.enqueue(tone(12_000), 24_000).unwrap();
    until_idle(&playback).await;

    let seen = group.seen();
    assert_eq!((seen.launches, seen.loads), (1, 1));
    assert_eq!(flac_frames(&seen.streams[0]).0, sent_frames(12_000));
    for room in [&kitchen, &office] {
        let seen = room.seen();
        assert_eq!((seen.launches, seen.loads), (0, 0), "the group plays in the rooms itself");
    }
    assert_eq!(local.load(Ordering::SeqCst), 0, "nothing played on this computer");
}

#[tokio::test]
async fn a_group_with_a_busy_member_plays_on_the_free_members() {
    let group = Receiver::start(Showing::IdleScreen).await;
    let kitchen = Receiver::start(Showing::IdleScreen).await;
    let office = Receiver::start(Showing::IdleScreen).await;
    let garage = Receiver::start(Showing::Music).await;
    let local = Arc::new(AtomicUsize::new(0));
    let counter = local.clone();
    let target = cast("Home group", Some(&group), &[&kitchen, &office, &garage]);
    let playback =
        open_with_fallback(target, move || Ok(counting_playback(counter.clone()))).unwrap();

    playback.enqueue(tone(12_000), 24_000).unwrap();
    until_idle(&playback).await;

    let seen = group.seen();
    assert_eq!((seen.launches, seen.loads), (0, 0), "starting the group would stop the music");
    for room in [&kitchen, &office] {
        let seen = room.seen();
        assert_eq!((seen.launches, seen.loads), (1, 1));
        assert_eq!(
            flac_frames(&seen.streams[0]).0,
            sent_frames(12_000),
            "all of the speech, in every free room"
        );
    }
    let seen = garage.seen();
    assert_eq!((seen.launches, seen.loads), (0, 0), "the music was not interrupted");
    assert_eq!(local.load(Ordering::SeqCst), 0, "nothing played on this computer");
}

#[tokio::test]
async fn a_busy_device_is_left_alone_and_speech_plays_locally() {
    let receiver = Receiver::start(Showing::Music).await;
    let (playback, local) = open(&receiver);

    playback.enqueue(tone(2_400), 24_000).unwrap();
    until_idle(&playback).await;

    let seen = receiver.seen();
    assert_eq!((seen.launches, seen.loads), (0, 0), "the music was not interrupted");
    assert_eq!(local.load(Ordering::SeqCst), 2_400);
}

#[tokio::test]
async fn an_unreachable_device_falls_back_to_this_computer() {
    // A port nothing listens on.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let local = Arc::new(AtomicUsize::new(0));
    let counter = local.clone();
    let target = Target {
        name: "Gone".into(),
        route: Route::Cast { group: None, members: vec![address], plain: true },
        volume: None,
    };
    let playback =
        open_with_fallback(target, move || Ok(counting_playback(counter.clone()))).unwrap();

    playback.begin_stream().unwrap();
    playback.push_stream(tone(1_000), 24_000).unwrap();
    playback.push_stream(tone(1_000), 24_000).unwrap();
    playback.end_stream().unwrap();
    until_idle(&playback).await;
    assert_eq!(local.load(Ordering::SeqCst), 2_000);
}

#[tokio::test]
async fn stop_cuts_speech_and_the_handle_keeps_working() {
    let receiver = Receiver::start(Showing::IdleScreen).await;
    let (playback, _) = open(&receiver);

    playback.begin_stream().unwrap();
    playback.push_stream(tone(48_000), 24_000).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    playback.stop();
    assert!(playback.is_idle());
    tokio::time::sleep(Duration::from_millis(200)).await;
    let seen = receiver.seen();
    assert_eq!(seen.media_stops, 1);
    assert!(seen.streams.is_empty(), "the cut stream never completed");

    playback.enqueue(tone(2_400), 24_000).unwrap();
    until_idle(&playback).await;
    let seen = receiver.seen();
    assert_eq!(flac_frames(&seen.streams[0]).0, sent_frames(2_400));
}

/// A stand-in UPnP media renderer: a device description and the SOAP actions
/// Fono uses, over HTTP.
#[derive(Default)]
struct Renderer {
    state: &'static str,
    /// How many `Play` requests to ignore first, like a device that is
    /// still waking up.
    asleep_for: usize,
    plays: usize,
    volumes: Vec<String>,
    streams: Vec<Vec<u8>>,
}

const DESCRIPTION: &str = "<root><device><friendlyName>Home Theater</friendlyName><serviceList>\
    <service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType>\
    <controlURL>/av</controlURL></service>\
    <service><serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType>\
    <controlURL>/rc</controlURL></service></serviceList></device></root>";

/// Start the renderer; returns the URL of its description.
async fn renderer(asleep_for: usize) -> (String, Arc<Mutex<Renderer>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let location = format!("http://{}/desc.xml", listener.local_addr().unwrap());
    let shared =
        Arc::new(Mutex::new(Renderer { state: "STOPPED", asleep_for, ..Renderer::default() }));
    let renderer = shared.clone();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::spawn(renderer_request(socket, renderer.clone()));
        }
    });
    (location, shared)
}

async fn renderer_request(socket: TcpStream, renderer: Arc<Mutex<Renderer>>) {
    let mut reader = BufReader::new(socket);
    let (mut head, mut line) = (String::new(), String::new());
    while reader.read_line(&mut line).await.unwrap_or(0) > 2 {
        head.push_str(&line.to_ascii_lowercase());
        line.clear();
    }
    let length = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .map_or(0, |v| v.trim().parse::<usize>().unwrap());
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).await.unwrap();
    let body = String::from_utf8(body).unwrap();
    let between = |open: &str, close: &str| -> String {
        body.split_once(open).and_then(|(_, rest)| rest.split_once(close)).unwrap().0.into()
    };
    let action =
        head.lines().find_map(|l| l.split_once('#')).map_or("", |(_, a)| a.trim_matches('"'));
    let reply = match action {
        "" => DESCRIPTION.to_owned(),
        "gettransportinfo" => {
            let state = renderer.lock().unwrap().state;
            format!("<CurrentTransportState>{state}</CurrentTransportState>")
        }
        "getvolume" => "<CurrentVolume>50</CurrentVolume>".to_owned(),
        "setvolume" => {
            renderer.lock().unwrap().volumes.push(between("<DesiredVolume>", "</DesiredVolume>"));
            String::new()
        }
        "setavtransporturi" => {
            let url = between("<CurrentURI>", "</CurrentURI>");
            let asleep = {
                let mut r = renderer.lock().unwrap();
                let asleep = r.asleep_for > 0;
                r.asleep_for = r.asleep_for.saturating_sub(1);
                r.plays += 1;
                asleep
            };
            if !asleep {
                let renderer = renderer.clone();
                tokio::spawn(async move {
                    let playing = || async { renderer.lock().unwrap().state = "PLAYING" };
                    let body = fetch(&url, playing).await;
                    // A real device is still playing what it fetched.
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    let mut r = renderer.lock().unwrap();
                    r.streams.extend(body);
                    r.state = "STOPPED";
                });
            }
            String::new()
        }
        _ => String::new(),
    };
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    );
    let _ = reader.get_mut().write_all(reply.as_bytes()).await;
}

fn upnp(location: String, volume: Option<u8>) -> AudioPlayback {
    let target = Target { name: "Home Theater".into(), route: Route::Upnp { location }, volume };
    open_with_fallback(target, || AudioPlayback::new(None)).unwrap()
}

#[tokio::test]
async fn a_upnp_renderer_plays_wav_at_the_chosen_volume() {
    let (location, renderer) = renderer(0).await;
    let playback = upnp(location, Some(20));

    playback.enqueue(tone(12_000), 24_000).unwrap();
    until_idle(&playback).await;

    let seen = std::mem::take(&mut *renderer.lock().unwrap());
    assert_eq!(seen.plays, 1);
    let wav = &seen.streams[0];
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 2, "stereo");
    assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 48_000);
    assert_eq!((wav.len() - 44) / 4, 12_000 * 2, "all of the speech, at twice the rate");
    assert_eq!(seen.volumes, ["20", "50"], "set for the speech, then put back");
}

#[tokio::test]
async fn a_upnp_renderer_that_is_waking_up_is_told_again() {
    let (location, renderer) = renderer(1).await;
    let playback = upnp(location, None);

    playback.enqueue(tone(2_400), 24_000).unwrap();
    until_idle(&playback).await;

    let seen = std::mem::take(&mut *renderer.lock().unwrap());
    assert_eq!(seen.plays, 2, "the first request was dropped");
    assert_eq!((seen.streams[0].len() - 44) / 4, 2_400 * 2);
    assert!(seen.volumes.is_empty());
}

/// What the stand-in ESPHome device saw.
#[derive(Default)]
struct Satellite {
    plays: usize,
    stops: usize,
    volumes: Vec<f32>,
    streams: Vec<Vec<u8>>,
    /// In a conversation with someone else: announcements are refused.
    busy: bool,
    /// Voice assistant events received, by number.
    events: Vec<u64>,
    /// When each of them arrived.
    event_times: Vec<std::time::Instant>,
    /// The text of each "speech-to-text end" event.
    heard: Vec<String>,
}

const SATELLITE_KEY: [u8; 32] = [42; 32];
/// The key of the stand-in's media player entity.
const PLAYER: u32 = 77;

/// Start a stand-in ESPHome device with one media player, speaking the
/// encrypted native API.
async fn satellite() -> (SocketAddr, Arc<Mutex<Satellite>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Satellite::default()));
    let shared = seen.clone();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::spawn(satellite_connection(socket, shared.clone()));
        }
    });
    (address, seen)
}

// One arm per message of the protocol; splitting it would scatter them.
#[allow(clippy::too_many_lines)]
async fn satellite_connection(mut socket: TcpStream, seen: Arc<Mutex<Satellite>>) {
    use fono_net::esphome::{noise, open, read_frame, seal, write_frame};
    use fono_net_codec::protobuf::{Reader, Value as Field, Writer};

    read_frame(&mut socket).await.unwrap();
    let first = read_frame(&mut socket).await.unwrap();
    write_frame(&mut socket, b"\x01satellite\0aabbccddeeff\0").await.unwrap();
    let Ok((answer, send, mut receive)) = noise::respond(&SATELLITE_KEY, &first[1..]) else {
        write_frame(&mut socket, b"\x01Handshake MAC failure").await.unwrap();
        return;
    };
    write_frame(&mut socket, &[&[0][..], &answer].concat()).await.unwrap();

    let (mut read, write) = socket.into_split();
    let out = Arc::new(tokio::sync::Mutex::new((write, send)));
    let send = move |kind: u16, body: Vec<u8>| {
        let out = out.clone();
        async move {
            let mut out = out.lock().await;
            let frame = seal(&mut out.1, kind, &body).unwrap();
            let _ = write_frame(&mut out.0, &frame).await;
            drop(out);
        }
    };
    let state = |state: u64| {
        let mut w = Writer::new();
        w.fixed32(1, PLAYER).varint(2, state).fixed32(3, 0.5f32.to_bits());
        w.finish()
    };
    while let Ok(frame) = read_frame(&mut read).await {
        let message = open(&mut receive, frame).unwrap();
        match message.kind {
            1 => send(2, Vec::new()).await,
            // List entities: a player without formats, then the real one.
            11 => {
                let mut group = Writer::new();
                group.fixed32(2, PLAYER + 1);
                send(63, group.finish()).await;
                let mut player = Writer::new();
                player.fixed32(2, PLAYER).bytes(9, b"\x0a\x04flac");
                send(63, player.finish()).await;
                send(19, Vec::new()).await;
            }
            20 => send(64, state(1)).await,
            5 => send(6, Vec::new()).await,
            // An announcement that starts a conversation: play it, report
            // it finished, then ask to start and stream the microphone.
            119 => {
                let fields: Vec<_> = Reader::new(&message.body).flatten().collect();
                let url = fields.iter().find(|(n, _)| *n == 1).and_then(|(_, v)| v.as_str());
                let mut finished = Writer::new();
                if seen.lock().unwrap().busy {
                    send(120, finished.finish()).await;
                    continue;
                }
                let clip = fetch(url.unwrap(), || async {}).await.unwrap();
                seen.lock().unwrap().streams.push(clip);
                finished.bool(1, true);
                send(120, finished.finish()).await;
                let mut start = Writer::new();
                start.bool(1, true);
                send(90, start.finish()).await;
            }
            // The reply to the start request: microphone audio from here on,
            // 32 ms at a time, until the run is ended.
            91 => {
                let (seen, send) = (seen.clone(), send.clone());
                tokio::spawn(async move {
                    let samples: Vec<u8> =
                        (0..512i16).flat_map(|i| (i * 16).to_le_bytes()).collect();
                    while !seen.lock().unwrap().events.contains(&2) {
                        let mut audio = Writer::new();
                        audio.bytes(1, &samples);
                        send(106, audio.finish()).await;
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                });
            }
            92 => {
                let mut seen = seen.lock().unwrap();
                for (number, value) in Reader::new(&message.body).flatten() {
                    match value {
                        Field::Bytes(pair) if number == 2 => seen.heard.extend(
                            Reader::new(pair)
                                .flatten()
                                .filter(|(n, _)| *n == 2)
                                .filter_map(|(_, v)| v.as_str().map(str::to_owned)),
                        ),
                        _ if number == 1 => {
                            seen.events.extend(value.as_u64());
                            seen.event_times.push(std::time::Instant::now());
                        }
                        _ => {}
                    }
                }
            }
            65 => {
                let fields: Vec<_> = Reader::new(&message.body).flatten().collect();
                let field = |number| fields.iter().find(|(n, _)| *n == number).map(|(_, v)| *v);
                assert_eq!(field(1), Some(Field::Fixed32(PLAYER)));
                if let Some(Field::Fixed32(bits)) = field(5) {
                    seen.lock().unwrap().volumes.push(f32::from_bits(bits));
                }
                if field(3) == Some(Field::Varint(2)) {
                    seen.lock().unwrap().stops += 1;
                }
                if let Some(url) = field(7).and_then(Field::as_str) {
                    assert_eq!(field(9), Some(Field::Varint(1)), "played as an announcement");
                    seen.lock().unwrap().plays += 1;
                    let (url, seen, send) = (url.to_owned(), seen.clone(), send.clone());
                    tokio::spawn(async move {
                        let playing = || send(64, state(2));
                        if let Some(body) = fetch(&url, playing).await {
                            seen.lock().unwrap().streams.push(body);
                            send(64, state(1)).await;
                        }
                    });
                }
            }
            _ => {}
        }
    }
}

fn esphome(address: SocketAddr, key: [u8; 32], volume: Option<u8>) -> Target {
    Target { name: "Satellite".into(), route: Route::Esphome { address, key }, volume }
}

#[tokio::test]
async fn an_esphome_device_plays_mono_flac_at_the_chosen_volume() {
    let (address, seen) = satellite().await;
    let target = esphome(address, SATELLITE_KEY, Some(30));
    let playback = open_with_fallback(target, || AudioPlayback::new(None)).unwrap();

    playback.enqueue(tone(12_000), 24_000).unwrap();
    until_idle(&playback).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let seen = std::mem::take(&mut *seen.lock().unwrap());
    assert_eq!((seen.plays, seen.stops), (1, 0));
    let flac = &seen.streams[0];
    assert_eq!(&flac[0..4], b"fLaC");
    assert_eq!(u32::from_be_bytes([0, flac[18], flac[19], flac[20]]) >> 4, 48_000);
    assert_eq!((flac[20] >> 1) & 7, 0, "one channel");
    // 12,000 samples at twice the rate, in blocks of 2048 with a one-byte
    // frame number: 12 blocks of 10 + (1 + 2 * 2048) + 2 bytes.
    assert_eq!(flac.len(), 42 + 12 * (10 + 1 + 2 * 2048 + 2));
    assert_eq!(seen.volumes, [0.3, 0.5], "set for the speech, then put back");
}

#[tokio::test]
async fn an_esphome_device_with_another_key_falls_back_to_this_computer() {
    let (address, seen) = satellite().await;
    let local = Arc::new(AtomicUsize::new(0));
    let counter = local.clone();
    let target = esphome(address, [1; 32], None);
    let playback =
        open_with_fallback(target, move || Ok(counting_playback(counter.clone()))).unwrap();

    playback.enqueue(tone(2_400), 24_000).unwrap();
    until_idle(&playback).await;

    assert_eq!(seen.lock().unwrap().plays, 0);
    assert_eq!(local.load(Ordering::SeqCst), 2_400);
}

#[tokio::test]
async fn a_satellite_plays_a_clip_then_streams_its_microphone() {
    use fono_net::network_speaker::stream::{serve, Encoding, SpeechStream};
    let (address, seen) = satellite().await;
    let mut conn =
        fono_net::esphome::Connection::connect(address, &SATELLITE_KEY, Duration::from_secs(2))
            .await
            .unwrap();
    // The clip the satellite plays before it listens.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/clip.flac", listener.local_addr().unwrap());
    let clip = SpeechStream::new(1, Encoding::FlacMono);
    clip.push(&[0.0; 2_400], 24_000);
    clip.close();
    let http = tokio::spawn(serve(listener, "/clip.flac".into(), clip));

    conn.ask(&url, Duration::from_secs(2)).await.unwrap();
    let audio = conn.next_audio().await.unwrap();
    assert_eq!(audio.len(), 512);
    assert_eq!(audio[..3], [0, 16, 32], "16-bit samples, low byte first");
    conn.stop_listening().await.unwrap();
    conn.end_conversation("lights on").await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    http.abort();

    let seen = std::mem::take(&mut *seen.lock().unwrap());
    assert_eq!(&seen.streams[0][0..4], b"fLaC", "the satellite fetched the clip");
    // Run start, speech-to-text start; then end of speech, what was heard,
    // run end.
    assert_eq!(seen.events, [1, 3, 12, 4, 2]);
    assert_eq!(seen.heard, ["lights on"]);
    // The satellite had time to close its microphone before the end.
    assert!(seen.event_times[4] - seen.event_times[2] >= Duration::from_millis(250));
}

#[tokio::test]
async fn a_conversation_ended_while_listening_closes_the_microphone_first() {
    use fono_net::network_speaker::stream::{serve, Encoding, SpeechStream};
    let (address, seen) = satellite().await;
    let mut conn =
        fono_net::esphome::Connection::connect(address, &SATELLITE_KEY, Duration::from_secs(2))
            .await
            .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/clip.flac", listener.local_addr().unwrap());
    let clip = SpeechStream::new(1, Encoding::FlacMono);
    clip.push(&[0.0; 2_400], 24_000);
    clip.close();
    let http = tokio::spawn(serve(listener, "/clip.flac".into(), clip));

    conn.ask(&url, Duration::from_secs(2)).await.unwrap();
    conn.end_conversation("").await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    http.abort();

    let seen = std::mem::take(&mut *seen.lock().unwrap());
    // Run start, speech-to-text start; then end of speech and, later, run end.
    assert_eq!(seen.events, [1, 3, 12, 2]);
    assert!(seen.event_times[3] - seen.event_times[2] >= Duration::from_millis(250));
}

#[tokio::test]
async fn a_busy_satellite_refuses_and_says_so() {
    let (address, seen) = satellite().await;
    seen.lock().unwrap().busy = true;
    let mut conn =
        fono_net::esphome::Connection::connect(address, &SATELLITE_KEY, Duration::from_secs(2))
            .await
            .unwrap();
    let refused =
        conn.ask("http://127.0.0.1:9/clip.flac", Duration::from_secs(2)).await.unwrap_err();
    assert!(refused.downcast_ref::<fono_net::esphome::Busy>().is_some(), "{refused:#}");
}
