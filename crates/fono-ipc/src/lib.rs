// SPDX-License-Identifier: GPL-3.0-only
//! Length-prefixed bincode frames over a cross-platform local socket.
//!
//! On Linux/macOS this is a Unix-domain socket at a filesystem path
//! (`$XDG_STATE_HOME/fono/fono.sock` and friends); on Windows it is a
//! named pipe under `\\.\pipe\`. Both are provided by the
//! [`interprocess`] crate so the daemon and CLI share one code path.
//! The wire framing (length-prefixed bincode) is identical on every
//! platform.

use std::path::Path;

use anyhow::{Context, Result};
use interprocess::local_socket::tokio::prelude::*;
use interprocess::local_socket::{ListenerOptions, Name};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Local-socket listener (Unix-domain socket / Windows named pipe).
pub use interprocess::local_socket::tokio::Listener;
/// Receive half of a split [`Stream`].
pub use interprocess::local_socket::tokio::RecvHalf;
/// Send half of a split [`Stream`].
pub use interprocess::local_socket::tokio::SendHalf;
/// Local-socket byte stream (Unix-domain socket / Windows named pipe).
pub use interprocess::local_socket::tokio::Stream;

/// Build the platform local-socket name for a Fono socket path.
///
/// On Unix the path is used directly as a filesystem socket, preserving
/// the exact pre-Windows behaviour (same paths, same permissions). On
/// Windows the socket file name is mapped into the named-pipe namespace
/// (`\\.\pipe\<name>`), since Windows has no filesystem sockets.
fn socket_name(socket: &Path) -> Result<Name<'static>> {
    #[cfg(not(windows))]
    {
        use interprocess::local_socket::{GenericFilePath, ToFsName};
        Ok(socket
            .to_path_buf()
            .to_fs_name::<GenericFilePath>()
            .with_context(|| format!("invalid IPC socket path {socket:?}"))?)
    }
    #[cfg(windows)]
    {
        use interprocess::local_socket::{GenericNamespaced, ToNsName};
        // Derive a stable pipe name from the socket file name so
        // distinct socket paths (per-user vs system service) map to
        // distinct pipes.
        let stem = socket.file_name().and_then(|s| s.to_str()).unwrap_or("fono.sock").to_owned();
        Ok(stem
            .to_ns_name::<GenericNamespaced>()
            .with_context(|| format!("invalid IPC pipe name derived from {socket:?}"))?)
    }
}

/// Split a connected stream into independently-owned receive and send
/// halves. Wraps [`interprocess`]'s split so callers don't need the
/// crate's traits in scope.
#[must_use]
pub fn split_stream(stream: Stream) -> (RecvHalf, SendHalf) {
    stream.split()
}

/// Accept the next incoming connection on a [`Listener`]. Wraps
/// [`interprocess`]'s `Listener::accept` so callers don't need the
/// crate's traits in scope.
pub async fn accept(listener: &Listener) -> Result<Stream> {
    listener.accept().await.context("accept IPC connection")
}

/// Commands from the CLI to the running daemon.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Request {
    /// Start-or-stop recording (toggle).
    Toggle,
    /// Press-and-hold start.
    HoldPress,
    /// Press-and-hold release.
    HoldRelease,
    /// Re-type the last cleaned transcription.
    PasteLast,
    /// Run diagnostics.
    Doctor,
    /// Query daemon status.
    Status,
    /// Re-read config + secrets and rebuild STT/LLM in-place. Used by
    /// `fono use …` and `fono keys …` so the user doesn't need to
    /// restart the daemon to switch providers.
    Reload,
    /// Snapshot the current LAN-discovery registry. Backs
    /// `fono discover` and the tray's *Discovered on LAN* submenu.
    ListDiscovered,
    /// Voice-assistant push-to-talk start. Mirrors `HoldPress` but
    /// routes to the assistant pipeline (STT → assistant chat → TTS →
    /// playback) instead of dictation. Step 3 of the assistant plan.
    AssistantHoldPress,
    /// Voice-assistant push-to-talk release. Triggers the streaming
    /// assistant pump.
    AssistantHoldRelease,
    /// Stop assistant playback / pump immediately. Used for "shut
    /// up"-style cancellation (Escape, tray "Stop assistant"). The
    /// rolling history is preserved so a follow-up turn can build on
    /// the conversation.
    AssistantStop,
    /// Wipe the assistant's rolling conversation history (and stop
    /// any in-flight playback). Backs the tray "Forget conversation"
    /// entry. Distinct from [`Self::AssistantStop`] so a casual stop
    /// doesn't lose context.
    AssistantForget,
    /// Cancel any in-flight activity: aborts an active recording
    /// (batch or live dictation) AND stops in-flight assistant
    /// playback / pump. Idempotent — no-op when nothing is active.
    /// Backs `fono cancel` (replacing the older `fono assistant stop`
    /// CLI verb) and the Wayland Escape fallback.
    Cancel,
    /// Graceful shutdown.
    Shutdown,
    /// Open the settings page in the browser, as the tray's Settings item
    /// does. Sent by a second plain `fono` launch (a click on the Start
    /// menu shortcut while Fono already runs) instead of failing.
    OpenSettings,
    /// MCP server is starting a voice interaction with the user
    /// (`fono.listen`, `fono.speak`, or `fono.confirm`). The daemon
    /// increments an internal depth counter and — on the 0→1
    /// transition — snapshots the current tray state and flips the
    /// tray to [`fono_tray::TrayState::Processing`] (amber). The
    /// `phase` field is logged for observability but all three phases
    /// map to the same amber tint today.
    McpActivityStart { phase: McpPhase },
    /// Companion to [`Self::McpActivityStart`]. Decrements the
    /// daemon's depth counter; on the →0 transition the previously
    /// snapshotted tray state is restored (unless another writer has
    /// taken over in the meantime — last-writer-wins).
    McpActivityEnd,
    /// MCP server asks the daemon for the floor: the right to use the
    /// speakers and the microphone for one `fono.speak`, `fono.listen`
    /// or `fono.confirm` call. Each coding agent session runs its own
    /// `fono mcp serve` process, and only one of them may talk to the
    /// user at a time.
    ///
    /// `session` names the calling process. The session that spoke last
    /// gets the floor back at once; any other session waits until the
    /// floor has been free for a set gap, so two agents never alternate
    /// sentence by sentence. A session may ask again while it already
    /// holds the floor.
    ///
    /// The daemon answers `Response::Ok` once the floor is granted and
    /// keeps the connection open while it is held. Closing the socket
    /// releases it, so a crashed MCP server never blocks the others.
    /// With `skippable` set, a caller that would have to wait gets
    /// `Response::McpFloorBusy` at once instead.
    ///
    /// Clients fall back to no coordination when the daemon is
    /// unreachable.
    McpSpeakAcquire { session: String, skippable: bool },
    /// Connection-scoped MCP activity hold. The daemon increments the
    /// depth counter, flips the tray to amber on the 0→1 transition,
    /// writes `Response::Ok`, and keeps the connection open. While
    /// open the daemon can push `Response::McpListenCancelled` (e.g.
    /// when the user presses Escape) to ask the MCP server to abort
    /// its current listen. On EOF (MCP server completed or was
    /// killed), the daemon decrements the depth counter and restores
    /// the tray. This replaces the fire-and-forget
    /// `McpActivityStart` + `McpActivityEnd` pair for the listen and
    /// confirm paths — the persistent connection guarantees the tray
    /// is always cleaned up even when the MCP server crashes.
    McpActivityHold { phase: McpPhase },
    /// Ask where Fono speaks right now. A coding agent's MCP server keeps
    /// the config it started with, so it asks before each utterance and the
    /// tray's "Speak on" choice applies without restarting the agent.
    /// Answered with [`Response::SpeakOn`].
    SpeakOn,
    /// One press of the assistant key in toggle mode: the first starts
    /// capture, the next ends it and runs the reply, as a tap of F8 does.
    /// For shortcut systems that run a command per key press and never
    /// report the release, such as GNOME's custom keybindings.
    AssistantToggle,
}

/// Sub-state of an MCP voice interaction. Logged on the daemon side
/// for observability; all three variants map to the same
/// [`fono_tray::TrayState::Processing`] (amber) tint in v7. Future
/// versions may map them to distinct tints; the wire format already
/// carries the discriminator so the change is daemon-local.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum McpPhase {
    /// `fono.listen` — microphone is open.
    Listening,
    /// `fono.speak` — TTS audio is playing back (only emitted for
    /// utterances ≥ 1 s so short prompts don't flash the tray).
    Speaking,
    /// `fono.confirm` — listening for an A/B/C answer.
    Confirming,
}

/// Serializable, IPC-friendly view of one mDNS-discovered peer. Mirrors
/// `fono_net::discovery::DiscoveredPeer` minus the `Instant`/`IpAddr`
/// types.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredPeer {
    /// `"wyoming"` | `"fono"` | `"ollama"` | `"cast"` | `"esphome"` | `"upnp"`.
    pub kind: String,
    /// The device's own stable id (Cast `id`, ESPHome `mac`), when it has
    /// one.
    pub device_id: Option<String>,
    /// mDNS instance fullname (e.g. `fono-A._wyoming._tcp.local.`).
    pub fullname: String,
    /// Friendly instance name (the part before the service type), or the
    /// name the user gave a Cast or ESPHome device.
    pub name: String,
    /// Resolved hostname (typically `<host>.local.`, trailing dot
    /// stripped before serialisation).
    pub hostname: String,
    /// First resolved address as a string, if any.
    pub address: Option<String>,
    /// Service port.
    pub port: u16,
    /// `proto` TXT key (`wyoming/1` / `fono/1`).
    pub proto: String,
    /// `version` TXT key.
    pub version: String,
    /// `caps` TXT key, comma-split.
    pub caps: Vec<String>,
    /// `model` TXT key — Wyoming-only.
    pub model: Option<String>,
    /// `auth` TXT key — `true` if peer expects a bearer token.
    pub auth_required: bool,
    /// `path` TXT key — WebSocket path for Fono-native peers.
    pub path: Option<String>,
    /// Seconds since the registry last saw a `ServiceResolved` for
    /// this peer (truncated `u64`).
    pub age_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Response {
    Ok,
    /// Textual payload (e.g. status summary, doctor report).
    Text(String),
    /// Snapshot of the LAN-discovery registry.
    Discovered(Vec<DiscoveredPeer>),
    Error(String),
    /// Sent by the daemon over an active [`Request::McpActivityHold`]
    /// connection to signal that the current MCP listen should be
    /// cancelled (e.g. because the user pressed Escape). The MCP
    /// server should abort its current `listen_once` call as soon as
    /// it observes this response.
    McpListenCancelled,
    /// Answer to a skippable [`Request::McpSpeakAcquire`] when another
    /// agent session has the floor: nothing should be spoken.
    McpFloorBusy,
    /// Reply to [`Request::SpeakOn`]: the network speaker to talk through,
    /// or `None` for this computer.
    SpeakOn(Option<NetworkSpeaker>),
}

/// A network speaker, as `[tts.speak_on]` in the config describes it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetworkSpeaker {
    /// `"cast"` | `"upnp"` | `"esphome"`.
    pub kind: String,
    pub name: String,
    pub id: String,
    /// `host:port`, or the device description URL for UPnP.
    pub address: String,
    /// `host:port` of each member of a speaker group; empty otherwise.
    pub members: Vec<String>,
    /// `[tts].speak_on_volume`: the volume to speak at, in percent.
    pub volume: Option<u8>,
}

/// Write a length-prefixed bincode frame to any async writer.
pub async fn write_frame<T, W>(stream: &mut W, value: &T) -> Result<()>
where
    T: Serialize,
    W: AsyncWrite + Unpin,
{
    let bytes = bincode::serialize(value).context("bincode serialize")?;
    let len = u32::try_from(bytes.len()).context("frame too large")?;
    stream.write_all(&len.to_le_bytes()).await?;
    stream.write_all(&bytes).await?;
    stream.flush().await?;
    Ok(())
}

/// Read a length-prefixed bincode frame from any async reader.
pub async fn read_frame<T, R>(stream: &mut R) -> Result<T>
where
    T: for<'de> Deserialize<'de>,
    R: AsyncRead + Unpin,
{
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).await?;
    let len = u32::from_le_bytes(len_buf) as usize;
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf).await?;
    Ok(bincode::deserialize(&buf).context("bincode deserialize")?)
}

/// Bind a local-socket listener, removing any stale socket first. On
/// Unix this sets mode 0600 on the socket file.
pub fn bind_listener(socket: &Path) -> Result<Listener> {
    // Filesystem-socket housekeeping only applies on Unix; Windows
    // named pipes have no on-disk artefact to clean up.
    #[cfg(not(windows))]
    if socket.exists() {
        let _ = std::fs::remove_file(socket);
    }
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let name = socket_name(socket)?;
    let listener = ListenerOptions::new()
        .name(name)
        .create_tokio()
        .with_context(|| format!("bind IPC listener at {socket:?}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600));
    }
    Ok(listener)
}

/// Dial the daemon. Returns a descriptive error when the daemon isn't running.
pub async fn connect(socket: &Path) -> Result<Stream> {
    let name = socket_name(socket)?;
    Stream::connect(name).await.with_context(|| {
        format!(
            "fono: daemon not running at {socket:?}; start it with 'fono' or install the \
             autostart unit"
        )
    })
}

/// Try a sequence of socket paths in order and return the first
/// successful connection. Used by the CLI which prefers the
/// system-service socket (`/var/lib/fono/fono.sock` — installed by the
/// headless `fono.service` unit) and falls back to the per-user XDG
/// socket so `systemctl --user` and standalone deployments keep
/// working. The error path reports every path that was tried.
pub async fn connect_any(sockets: &[std::path::PathBuf]) -> Result<Stream> {
    let mut last_err: Option<std::io::Error> = None;
    for sock in sockets {
        let name = match socket_name(sock) {
            Ok(n) => n,
            Err(e) => {
                tracing::debug!(
                    target: "fono::ipc",
                    socket = %sock.display(),
                    error = %e,
                    "ipc socket name invalid; skipping candidate"
                );
                continue;
            }
        };
        match Stream::connect(name).await {
            Ok(s) => return Ok(s),
            Err(e) => {
                tracing::debug!(
                    target: "fono::ipc",
                    socket = %sock.display(),
                    error = %e,
                    "ipc connect candidate failed"
                );
                last_err = Some(e);
            }
        }
    }
    let summary = if sockets.is_empty() {
        "<none>".to_string()
    } else {
        sockets.iter().map(|p| format!("{}", p.display())).collect::<Vec<_>>().join(", ")
    };
    let cause = last_err
        .map_or_else(|| "no IPC socket candidates configured".to_string(), |e| format!("{e}"));
    Err(anyhow::anyhow!(
        "fono: daemon not running (tried: {summary}; last error: {cause}); start it with \
         'fono' or install the autostart unit"
    ))
}

/// Round-trip a single request on a fresh connection.
pub async fn request(socket: &Path, req: &Request) -> Result<Response> {
    let mut stream = connect(socket).await?;
    write_frame(&mut stream, req).await?;
    let resp: Response = read_frame(&mut stream).await?;
    Ok(resp)
}

/// Like [`request`] but tries each socket in `sockets` in order. The
/// first successful connection is used to send the request.
pub async fn request_any(sockets: &[std::path::PathBuf], req: &Request) -> Result<Response> {
    let mut stream = connect_any(sockets).await?;
    write_frame(&mut stream, req).await?;
    let resp: Response = read_frame(&mut stream).await?;
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Round-trip a `Request` through bincode. Mirrors the wire-level
    /// `write_frame` / `read_frame` codec used at runtime so a future
    /// breaking change to the encoding shows up here.
    fn bincode_roundtrip(req: &Request) -> Request {
        let bytes = bincode::serialize(req).expect("serialize");
        bincode::deserialize(&bytes).expect("deserialize")
    }

    #[test]
    fn mcp_activity_start_roundtrips() {
        for phase in [McpPhase::Listening, McpPhase::Speaking, McpPhase::Confirming] {
            let req = Request::McpActivityStart { phase };
            assert_eq!(bincode_roundtrip(&req), req);
        }
    }

    #[test]
    fn mcp_activity_end_roundtrips() {
        let req = Request::McpActivityEnd;
        assert_eq!(bincode_roundtrip(&req), req);
    }

    #[test]
    fn mcp_speak_acquire_roundtrips() {
        let req = Request::McpSpeakAcquire { session: "4242".into(), skippable: true };
        assert_eq!(bincode_roundtrip(&req), req);
        let bytes = bincode::serialize(&Response::McpFloorBusy).expect("serialize");
        let back: Response = bincode::deserialize(&bytes).expect("deserialize");
        assert_eq!(back, Response::McpFloorBusy);
    }

    #[test]
    fn mcp_activity_hold_roundtrips() {
        for phase in [McpPhase::Listening, McpPhase::Speaking, McpPhase::Confirming] {
            let req = Request::McpActivityHold { phase };
            assert_eq!(bincode_roundtrip(&req), req);
        }
    }

    fn response_roundtrip(resp: &Response) -> Response {
        let bytes = bincode::serialize(resp).expect("serialize");
        bincode::deserialize(&bytes).expect("deserialize")
    }

    #[test]
    fn mcp_listen_cancelled_roundtrips() {
        let resp = Response::McpListenCancelled;
        assert_eq!(response_roundtrip(&resp), resp);
    }
}
