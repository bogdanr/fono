// SPDX-License-Identifier: GPL-3.0-only
//! The audio a network speaker fetches from us: one stream of speech of
//! unknown length, served over HTTP while it is still being synthesised.

use std::sync::{Arc, Mutex};

use anyhow::{bail, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tracing::debug;

use super::flac;

/// A Nest Hub buffers about this many bytes of a stream that is still
/// arriving before it plays the first sample, whatever the audio format;
/// only the end of the stream starts it sooner. Measured on a Google Nest Hub
/// on 2026-12-05: playback began after 234 to 243 KB at 24 kHz mono, 48 kHz
/// stereo and 96 kHz stereo alike.
pub const DEVICE_START_BYTES: usize = 256 * 1024;

/// How the speech is packaged for the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// Uncompressed FLAC, for Cast devices; see [`flac`]. Because a Nest Hub
    /// counts bytes and not seconds before it starts, speech is sent at the
    /// highest rate Cast accepts: the sample rate is multiplied up to at
    /// least 88.2 kHz. At 96 kHz stereo the Hub's buffer holds 0.6 s of
    /// speech; at a voice's native 24 kHz mono it would hold 5 s.
    Flac,
    /// The same in mono at 44.1 kHz or more, for ESPHome devices. A voice
    /// satellite asks for mono FLAC at 48 kHz; at 96 kHz stereo its wake
    /// word engine ran out of buffer (ESP32-S3, 2026-12-06).
    FlacMono,
    /// WAV at 44.1 kHz or more, which every UPnP renderer plays.
    Wav,
}

impl Encoding {
    const fn min_rate(self) -> u32 {
        match self {
            Self::Flac => 88_200,
            Self::FlacMono | Self::Wav => 44_100,
        }
    }

    const fn channels(self) -> u8 {
        match self {
            Self::Flac | Self::Wav => 2,
            Self::FlacMono => 1,
        }
    }

    /// The URL's file extension; with `audio/`, also the content type.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Flac | Self::FlacMono => "flac",
            Self::Wav => "wav",
        }
    }
}

/// The WAV stream is stereo.
const CHANNELS: u32 = 2;
const BYTES_PER_FRAME: usize = 2 * CHANNELS as usize;

/// Source samples in one FLAC block. At 24 kHz that is 43 ms; the last
/// block of a stream is filled up with silence.
const BLOCK_SAMPLES: usize = 1024;

/// Source samples converted per HTTP chunk. Small enough that the lock is
/// held briefly and the device sees data promptly.
const CHUNK_SAMPLES: usize = 4 * BLOCK_SAMPLES;

/// Speech for one session, shared by the playback worker (which appends)
/// and the HTTP side (which reads from the start, for each request).
pub struct SpeechStream {
    encoding: Encoding,
    inner: Mutex<Inner>,
    changed: Notify,
}

#[derive(Default)]
struct Inner {
    /// Mono 16-bit samples at `rate`, as synthesised. Upsampling happens per
    /// request so a minute of speech costs 3 MB here, not 23 MB.
    samples: Vec<i16>,
    rate: u32,
    closed: bool,
    aborted: bool,
    /// How many times the audio has been asked for.
    requests: usize,
    /// How many of those requests got all of it.
    delivered: usize,
    /// Audio is held back until this many requests have arrived.
    wait_for: usize,
    /// Audio may flow. Set by the last awaited request, or by
    /// [`SpeechStream::release`].
    released: bool,
}

impl SpeechStream {
    /// A stream for `listeners` devices. No audio is sent until each of them
    /// has asked for it (or [`Self::release`] is called), so that devices
    /// which become ready at different times still start together.
    #[must_use]
    pub fn new(listeners: usize, encoding: Encoding) -> Arc<Self> {
        let inner = Inner { wait_for: listeners, released: listeners <= 1, ..Inner::default() };
        Arc::new(Self { encoding, inner: Mutex::new(inner), changed: Notify::new() })
    }

    #[must_use]
    pub const fn encoding(&self) -> Encoding {
        self.encoding
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("speech stream lock poisoned")
    }

    /// Append mono PCM. The first call fixes the stream's sample rate; audio
    /// at another rate is resampled to it.
    pub fn push(&self, pcm: &[f32], rate: u32) {
        if pcm.is_empty() || rate == 0 {
            return;
        }
        let mut inner = self.lock();
        if inner.closed {
            return;
        }
        if inner.rate == 0 {
            // A FLAC frame gives the rate in tens of Hz. No voice has a rate
            // that does not fit; if one ever does it is resampled.
            inner.rate = if rate.is_multiple_of(10) { rate } else { 24_000 };
        }
        let to_i16 = |s: f32| (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        if rate == inner.rate {
            inner.samples.extend(pcm.iter().copied().map(to_i16));
        } else {
            let target = inner.rate;
            inner.samples.extend(resample_linear(pcm, rate, target).into_iter().map(to_i16));
        }
        drop(inner);
        self.changed.notify_waiters();
    }

    /// No more audio will follow: the HTTP response ends once it has sent
    /// what is here, and the device plays to the end.
    pub fn close(&self) {
        self.lock().closed = true;
        self.changed.notify_waiters();
    }

    /// Cut the stream now. An HTTP response in progress stops mid-body.
    pub fn abort(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        inner.aborted = true;
        drop(inner);
        self.changed.notify_waiters();
    }

    /// How many times the audio has been asked for.
    #[must_use]
    pub fn requests(&self) -> usize {
        self.lock().requests
    }

    /// Whether a device has fetched the stream to its end.
    #[must_use]
    pub fn delivered(&self) -> bool {
        self.lock().delivered > 0
    }

    /// Whether audio is flowing to the devices that asked for it.
    #[must_use]
    pub fn released(&self) -> bool {
        self.lock().released
    }

    /// Stop waiting for the remaining devices and let the audio flow.
    pub fn release(&self) {
        self.lock().released = true;
        self.changed.notify_waiters();
    }

    /// Seconds of speech appended so far.
    #[must_use]
    pub fn seconds(&self) -> f64 {
        let inner = self.lock();
        if inner.rate == 0 {
            0.0
        } else {
            inner.samples.len() as f64 / f64::from(inner.rate)
        }
    }

    /// Bytes the device receives for the speech appended so far.
    #[must_use]
    pub fn output_bytes(&self) -> usize {
        let inner = self.lock();
        let frame = 2 * usize::from(self.encoding.channels());
        inner.samples.len() * self.upsample_factor(inner.rate) * frame
    }

    /// How many output frames each source sample becomes.
    fn upsample_factor(&self, rate: u32) -> usize {
        if rate == 0 {
            1
        } else {
            self.encoding.min_rate().div_ceil(rate).clamp(1, 8) as usize
        }
    }

    /// Everything appended so far as mono `f32`, with its sample rate. Used
    /// to replay the speech on this computer when the device fails.
    #[must_use]
    pub fn replay(&self) -> (Vec<f32>, u32) {
        let inner = self.lock();
        (inner.samples.iter().map(|s| f32::from(*s) / 32767.0).collect(), inner.rate)
    }
}

/// Convert between sample rates by linear interpolation. Only used when a
/// voice changes rate in the middle of one stream, which no backend does in
/// normal operation.
fn resample_linear(pcm: &[f32], from: u32, to: u32) -> Vec<f32> {
    let out_len = (pcm.len() as u64 * u64::from(to) / u64::from(from)) as usize;
    (0..out_len)
        .map(|i| {
            let pos = i as f64 * f64::from(from) / f64::from(to);
            let (a, frac) = (pos as usize, (pos.fract()) as f32);
            let b = (a + 1).min(pcm.len() - 1);
            (pcm[b] - pcm[a]).mul_add(frac, pcm[a])
        })
        .collect()
}

/// A 44-byte WAV header for 16-bit stereo PCM of unknown length: both size
/// fields carry `0xFFFFFFFF`, which players read as "until the stream ends".
fn wav_header(rate: u32) -> [u8; 44] {
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&(CHANNELS as u16).to_le_bytes());
    h[24..28].copy_from_slice(&rate.to_le_bytes());
    h[28..32].copy_from_slice(&(rate * BYTES_PER_FRAME as u32).to_le_bytes());
    h[32..34].copy_from_slice(&(BYTES_PER_FRAME as u16).to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
    h
}

/// Turns source samples into the bytes sent to one device: each sample is
/// interpolated up by `factor` and written to both channels.
struct Encoder {
    encoding: Encoding,
    factor: usize,
    /// The output sample rate.
    rate: u32,
    previous: i16,
    /// FLAC frames written so far.
    frames: u32,
    /// One block of upsampled samples.
    block: Vec<i16>,
}

impl Encoder {
    /// Start a stream of source samples at `rate`, writing its header to
    /// `out`.
    fn start(encoding: Encoding, factor: usize, rate: u32, first: i16, out: &mut Vec<u8>) -> Self {
        let rate = rate * factor as u32;
        match encoding {
            Encoding::Flac | Encoding::FlacMono => {
                let block = (BLOCK_SAMPLES * factor) as u16;
                out.extend_from_slice(&flac::stream_header(rate, encoding.channels(), block));
            }
            Encoding::Wav => out.extend_from_slice(&wav_header(rate)),
        }
        Self { encoding, factor, rate, previous: first, frames: 0, block: Vec::new() }
    }

    /// Encode the start of `pending` into `out` and return how many source
    /// samples that used up. FLAC takes whole blocks only, until `last` says
    /// no more samples will follow.
    fn encode(&mut self, pending: &[i16], last: bool, out: &mut Vec<u8>) -> usize {
        let pending = &pending[..pending.len().min(CHUNK_SAMPLES)];
        if self.encoding == Encoding::Wav {
            self.upsample(pending);
            for sample in &self.block {
                let bytes = sample.to_le_bytes();
                out.extend_from_slice(&bytes);
                out.extend_from_slice(&bytes);
            }
            return pending.len();
        }
        let mut used = 0;
        while used < pending.len() {
            let rest = &pending[used..];
            if rest.len() < BLOCK_SAMPLES && !last {
                break;
            }
            let block = &rest[..rest.len().min(BLOCK_SAMPLES)];
            self.upsample(block);
            self.block.resize(BLOCK_SAMPLES * self.factor, 0);
            flac::frame(out, self.frames, self.rate, self.encoding.channels(), &self.block);
            self.frames += 1;
            used += block.len();
        }
        used
    }

    /// Fill `self.block` with `samples` at the output rate.
    fn upsample(&mut self, samples: &[i16]) {
        let factor = self.factor as i32;
        self.block.clear();
        for &sample in samples {
            let (from, to) = (i32::from(self.previous), i32::from(sample));
            self.block.extend((1..=factor).map(|step| (from + (to - from) * step / factor) as i16));
            self.previous = sample;
        }
    }
}

/// Serve `stream` at `path` to whoever connects, until the task is aborted.
/// `path` carries a random token: it is the only thing protecting the audio,
/// so anything else gets a 404.
pub async fn serve(listener: TcpListener, path: String, stream: Arc<SpeechStream>) {
    loop {
        let Ok((socket, peer)) = listener.accept().await else { return };
        let (path, stream) = (path.clone(), stream.clone());
        tokio::spawn(async move {
            if let Err(e) = respond(socket, &path, &stream).await {
                debug!(target: "fono::speaker", %peer, "audio request ended early: {e:#}");
            }
        });
    }
}

async fn respond(mut socket: TcpStream, path: &str, stream: &SpeechStream) -> Result<()> {
    socket.set_nodelay(true)?;
    let head = read_head(&mut socket).await?;
    let mut request_line = head.lines().next().unwrap_or("").split_whitespace();
    let (method, target) = (request_line.next().unwrap_or(""), request_line.next().unwrap_or(""));
    if target != path || !matches!(method, "GET" | "HEAD") {
        socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await?;
        return Ok(());
    }
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: audio/{}\r\nTransfer-Encoding: chunked\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        stream.encoding.extension()
    );
    socket.write_all(head.as_bytes()).await?;
    if method == "HEAD" {
        return Ok(());
    }
    {
        let mut inner = stream.lock();
        inner.requests += 1;
        if inner.requests >= inner.wait_for {
            inner.released = true;
        }
    }
    stream.changed.notify_waiters();

    let mut offset = 0usize;
    let mut encoder: Option<Encoder> = None;
    let mut body = Vec::new();
    loop {
        // Register for the next change before looking, so an append between
        // the look and the wait is not missed.
        let changed = stream.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();

        body.clear();
        let finished = {
            let inner = stream.lock();
            if inner.aborted {
                bail!("stream aborted");
            }
            if inner.released && offset < inner.samples.len() {
                let encoder = encoder.get_or_insert_with(|| {
                    let factor = stream.upsample_factor(inner.rate);
                    Encoder::start(stream.encoding, factor, inner.rate, inner.samples[0], &mut body)
                });
                offset += encoder.encode(&inner.samples[offset..], inner.closed, &mut body);
            }
            inner.released && inner.closed && offset == inner.samples.len()
        };
        if !body.is_empty() {
            socket.write_all(format!("{:x}\r\n", body.len()).as_bytes()).await?;
            socket.write_all(&body).await?;
            socket.write_all(b"\r\n").await?;
        } else if finished {
            socket.write_all(b"0\r\n\r\n").await?;
            stream.lock().delivered += 1;
            socket.shutdown().await.ok();
            return Ok(());
        } else {
            changed.await;
        }
    }
}

/// Read an HTTP request head (up to the blank line). 8 KiB is far more than a
/// media player sends.
async fn read_head(socket: &mut TcpStream) -> Result<String> {
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        if head.len() > 8 * 1024 {
            bail!("request head too large");
        }
        let n = socket.read(&mut buf).await?;
        if n == 0 {
            bail!("connection closed before the request was complete");
        }
        head.extend_from_slice(&buf[..n]);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsample_factor_reaches_the_minimum_rate() {
        let flac = SpeechStream::new(1, Encoding::Flac);
        for (rate, factor) in [(16_000, 6), (22_050, 4), (24_000, 4), (44_100, 2), (48_000, 2)] {
            assert_eq!(flac.upsample_factor(rate), factor, "{rate} Hz");
        }
        assert_eq!(flac.upsample_factor(96_000), 1);
        assert_eq!(flac.upsample_factor(0), 1);
        assert_eq!(SpeechStream::new(1, Encoding::FlacMono).upsample_factor(24_000), 2);
        let wav = SpeechStream::new(1, Encoding::Wav);
        for (rate, factor) in [(16_000, 3), (22_050, 2), (24_000, 2), (44_100, 1), (48_000, 1)] {
            assert_eq!(wav.upsample_factor(rate), factor, "{rate} Hz");
        }
    }

    #[test]
    fn wav_interpolates_and_duplicates_channels() {
        let mut out = Vec::new();
        let mut encoder = Encoder::start(Encoding::Wav, 4, 24_000, 0, &mut out);
        assert_eq!(out, wav_header(96_000));
        out.clear();
        assert_eq!(encoder.encode(&[400, 0], false, &mut out), 2);
        let frames: Vec<(i16, i16)> = out
            .as_chunks::<4>()
            .0
            .iter()
            .map(|f| (i16::from_le_bytes([f[0], f[1]]), i16::from_le_bytes([f[2], f[3]])))
            .collect();
        let left: Vec<i16> = frames.iter().map(|f| f.0).collect();
        assert_eq!(left, [100, 200, 300, 400, 300, 200, 100, 0]);
        assert!(frames.iter().all(|(l, r)| l == r));
    }

    #[test]
    fn flac_sends_whole_blocks_and_pads_the_last() {
        let mut out = Vec::new();
        let mut encoder = Encoder::start(Encoding::Flac, 4, 24_000, 0, &mut out);
        assert_eq!(out, flac::stream_header(96_000, 2, 4096));
        out.clear();
        let speech = vec![1000i16; BLOCK_SAMPLES + 10];
        // The 10 samples past the first block wait for more.
        assert_eq!(encoder.encode(&speech, false, &mut out), BLOCK_SAMPLES);
        // Header with a one-byte frame number, two channels, checksum.
        let frame_len = 10 + 2 * (1 + 4096 * 2) + 2;
        assert_eq!(out.len(), frame_len);
        assert_eq!(encoder.encode(&speech[BLOCK_SAMPLES..], false, &mut out), 0);
        // At the end of the stream they go out, in a full block.
        assert_eq!(encoder.encode(&speech[BLOCK_SAMPLES..], true, &mut out), 10);
        assert_eq!(out.len(), 2 * frame_len);
        assert_eq!(&out[frame_len..frame_len + 5], [0xFF, 0xF8, 0x7E, 0x18, 1]);
        assert_eq!(&out[2 * frame_len - 4..2 * frame_len - 2], [0, 0], "padded with silence");
    }

    #[test]
    fn stream_counts_seconds_and_bytes() {
        let stream = SpeechStream::new(1, Encoding::Flac);
        stream.push(&[0.5; 24_000], 24_000);
        assert!((stream.seconds() - 1.0).abs() < 1e-9);
        // 24 kHz mono becomes 96 kHz stereo 16-bit: 384,000 bytes a second.
        assert_eq!(stream.output_bytes(), 384_000);
        // A second voice at 48 kHz is resampled to the stream's 24 kHz.
        stream.push(&[0.5; 48_000], 48_000);
        assert!((stream.seconds() - 2.0).abs() < 1e-3);
        let (pcm, rate) = stream.replay();
        assert_eq!(rate, 24_000);
        assert!((pcm[0] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn audio_is_held_until_every_listener_has_asked() {
        assert!(SpeechStream::new(1, Encoding::Flac).released());
        let stream = SpeechStream::new(3, Encoding::Flac);
        assert!(!stream.released());
        stream.release();
        assert!(stream.released());
    }

    #[test]
    fn wav_header_describes_stereo_16_bit_of_unknown_length() {
        let h = wav_header(96_000);
        assert_eq!(&h[0..4], b"RIFF");
        assert_eq!(u16::from_le_bytes([h[22], h[23]]), 2);
        assert_eq!(u32::from_le_bytes(h[24..28].try_into().unwrap()), 96_000);
        assert_eq!(u32::from_le_bytes(h[28..32].try_into().unwrap()), 384_000);
        assert_eq!(u32::from_le_bytes(h[40..44].try_into().unwrap()), u32::MAX);
    }
}
