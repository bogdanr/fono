// SPDX-License-Identifier: GPL-3.0-only
//! mDNS / DNS-SD autodiscovery for LAN Fono and Wyoming servers, and for
//! the speakers Fono can talk through.
//!
//! Google Cast devices (`_googlecast._tcp.local.`) and ESPHome devices
//! (`_esphomelib._tcp.local.`) are watched only; Fono never advertises
//! those types.
//!
//! Two service types are watched and (optionally) advertised:
//!
//! * `_wyoming._tcp.local.` — the de-facto Wyoming service type used by
//!   wyoming-faster-whisper, Home Assistant satellites, Rhasspy, and
//!   any future Fono daemon hosting `[server.wyoming]`.
//! * `_fono._tcp.local.` — the WebSocket-based Fono-native protocol.
//!   Reserved here so the registry can already surface such peers; the
//!   advertiser only publishes the kinds the daemon currently serves.
//!
//! All discovery state is **ephemeral** — the registry is an
//! `Arc<RwLock<HashMap>>`. Restart Fono and the LAN is rediscovered
//! from scratch. There is no on-disk cache by design (eliminates a
//! whole class of stale-state failure modes).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

pub mod advertiser;
pub mod browser;
#[cfg(feature = "network-speakers")]
pub mod ssdp;
pub mod txt;

pub use advertiser::Advertiser;
pub use browser::Browser;

/// Default Wyoming service type. Matches wyoming-faster-whisper,
/// Rhasspy, and Home Assistant.
pub const WYOMING_SERVICE_TYPE: &str = "_wyoming._tcp.local.";

/// Fono-native service type (WebSocket).
pub const FONO_SERVICE_TYPE: &str = "_fono._tcp.local.";

/// Local LLM inference service type. `_ollama._tcp` is the de-facto
/// record for Ollama-compatible HTTP endpoints; Fono advertises it when
/// `[server.llm].enabled` so `fono discover` (and Ollama-aware tooling)
/// can locate the OpenAI/Ollama API. See ADR 0036.
pub const OLLAMA_SERVICE_TYPE: &str = "_ollama._tcp.local.";

/// Google Cast devices: Nest Hubs, Nest speakers, Chromecasts and speaker
/// groups. A group is announced by one of its members on its own port.
pub const CAST_SERVICE_TYPE: &str = "_googlecast._tcp.local.";

/// Devices running ESPHome firmware. The announcement does not say what a
/// device does; a voice satellite looks the same as a light switch here.
pub const ESPHOME_SERVICE_TYPE: &str = "_esphomelib._tcp.local.";

/// UPnP media renderers. Not an mDNS service type: these devices are found
/// with SSDP, by [`ssdp::watch`], and this is the search target.
pub const UPNP_RENDERER_TYPE: &str = "urn:schemas-upnp-org:device:MediaRenderer:1";

/// Peers older than this are evicted from the registry on every
/// browser tick. Sized to comfortably exceed several browser
/// re-query cycles (see `browser::REBROWSE_TICK`) so a co-resident
/// mDNS responder stealing some of our replies via `SO_REUSEPORT`
/// cannot drain the registry. Goodbye packets still evict instantly.
pub const PEER_TTL: Duration = Duration::from_secs(300);

/// Which Fono protocol family a discovered peer speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PeerKind {
    /// `_wyoming._tcp.local.` — speaks the Wyoming protocol on raw
    /// TCP. Compatible with `fono-stt::wyoming::WyomingStt`.
    Wyoming,
    /// `_fono._tcp.local.` — speaks the Fono-native protocol over
    /// WebSocket.
    Fono,
    /// `_ollama._tcp.local.` — an OpenAI/Ollama-compatible local LLM
    /// inference HTTP endpoint (Fono's `[server.llm]`). See ADR 0036.
    Ollama,
    /// `_googlecast._tcp.local.` — a Google Cast device or speaker group.
    Cast,
    /// `_esphomelib._tcp.local.` — a device running ESPHome firmware.
    Esphome,
    /// A UPnP media renderer (DLNA), found with SSDP and not mDNS.
    Upnp,
}

impl PeerKind {
    /// mDNS service type string this kind subscribes to.
    #[must_use]
    pub fn service_type(self) -> &'static str {
        match self {
            Self::Wyoming => WYOMING_SERVICE_TYPE,
            Self::Fono => FONO_SERVICE_TYPE,
            Self::Ollama => OLLAMA_SERVICE_TYPE,
            Self::Cast => CAST_SERVICE_TYPE,
            Self::Esphome => ESPHOME_SERVICE_TYPE,
            Self::Upnp => UPNP_RENDERER_TYPE,
        }
    }

    /// Short lowercase name, as `fono discover` prints it.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Wyoming => "wyoming",
            Self::Fono => "fono",
            Self::Ollama => "ollama",
            Self::Cast => "cast",
            Self::Esphome => "esphome",
            Self::Upnp => "upnp",
        }
    }

    /// Best-effort classify a service type string.
    #[must_use]
    pub fn from_service_type(ty: &str) -> Option<Self> {
        match ty {
            WYOMING_SERVICE_TYPE => Some(Self::Wyoming),
            FONO_SERVICE_TYPE => Some(Self::Fono),
            OLLAMA_SERVICE_TYPE => Some(Self::Ollama),
            CAST_SERVICE_TYPE => Some(Self::Cast),
            ESPHOME_SERVICE_TYPE => Some(Self::Esphome),
            _ => None,
        }
    }
}

/// One LAN peer the browser has resolved. Cheap to clone (single
/// `String` allocation per field).
#[derive(Debug, Clone)]
pub struct DiscoveredPeer {
    /// Wyoming or Fono-native.
    pub kind: PeerKind,
    /// mDNS instance fullname (`fono-A._wyoming._tcp.local.`). Used as
    /// the registry key — guaranteed unique per advertiser.
    pub fullname: String,
    /// Friendly instance name (`fono-A`) — the part before the type. For
    /// Cast and ESPHome devices, the name the user gave the device
    /// (`Kitchen display`) when it announces one.
    pub name: String,
    /// The device's own stable id: the Cast `id`, the ESPHome `mac` or the
    /// UPnP `uuid:…`. It
    /// survives an address change, unlike everything else here. `None` for
    /// the other kinds.
    pub device_id: Option<String>,
    /// Resolved hostname (typically `<host>.local.`).
    pub hostname: String,
    /// First resolved address; clients connect via `hostname` unless
    /// DNS-SD is broken on their side, in which case this fallback
    /// keeps things working.
    pub address: Option<IpAddr>,
    /// Service port (`10300` for Wyoming, `10301` default for Fono).
    pub port: u16,
    /// `proto` TXT key — protocol-specific revision. Wyoming uses
    /// `wyoming/1`; Fono uses `fono/1`.
    pub proto: String,
    /// `version` TXT key — server version string for diagnostics.
    pub version: String,
    /// `caps` TXT key, comma-split. E.g. `["stt"]`, `["stt","polish"]`.
    pub caps: Vec<String>,
    /// `model` TXT key — a primary model hint (Wyoming only). The
    /// browser pre-caches this so the tray menu can render
    /// `Wyoming · kitchen-pc.local (whisper-small)` without a side
    /// channel.
    pub model: Option<String>,
    /// `auth` TXT key — `"token"` if the peer expects a pre-shared
    /// bearer; `"none"` (or missing) otherwise.
    pub auth_required: bool,
    /// `path` TXT key — WebSocket path for Fono-native peers
    /// (e.g. `/fono/v1`). For a UPnP renderer, the URL of its device
    /// description. `None` for the other kinds.
    pub path: Option<String>,
    /// Last time we saw a `ServiceResolved` for this fullname. Used
    /// by [`Registry::evict_stale`].
    pub last_seen: Instant,
}

impl DiscoveredPeer {
    /// `host:port` form suitable for `tcp://...` URI construction.
    #[must_use]
    pub fn host_port(&self) -> String {
        format!("{}:{}", self.hostname.trim_end_matches('.'), self.port)
    }

    /// Human-readable label for the tray submenu.
    #[must_use]
    pub fn tray_label(&self) -> String {
        let host = self.hostname.trim_end_matches('.');
        match (self.kind, self.model.as_deref()) {
            (PeerKind::Wyoming, Some(model)) => format!("Wyoming · {host} ({model})"),
            (PeerKind::Wyoming, None) => format!("Wyoming · {host}"),
            (PeerKind::Fono, _) => format!("Fono server · {host}"),
            (PeerKind::Ollama, Some(model)) => format!("LLM · {host} ({model})"),
            (PeerKind::Ollama, None) => format!("LLM · {host}"),
            (PeerKind::Cast | PeerKind::Esphome | PeerKind::Upnp, _) => self.name.clone(),
        }
    }
}

/// Shared registry of currently-known LAN peers, keyed by mDNS
/// fullname. Cheap to clone — the inner `Arc` is reference-counted.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    inner: Arc<RwLock<HashMap<String, DiscoveredPeer>>>,
}

impl Registry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Take a snapshot of the current peer list, sorted by
    /// `(kind, hostname, port)` for stable tray menu ordering.
    #[must_use]
    pub fn snapshot(&self) -> Vec<DiscoveredPeer> {
        let mut out: Vec<_> =
            self.inner.read().expect("registry lock poisoned").values().cloned().collect();
        out.sort_by(|a, b| {
            (a.kind as u8, a.hostname.as_str(), a.port).cmp(&(b.kind as u8, &b.hostname, b.port))
        });
        out
    }

    /// Number of currently-known peers (across all kinds).
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.read().expect("registry lock poisoned").len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Insert / refresh a peer. Replaces any existing entry with the
    /// same fullname. Returns `true` if this is a new fullname.
    pub fn upsert(&self, peer: DiscoveredPeer) -> bool {
        let mut g = self.inner.write().expect("registry lock poisoned");
        g.insert(peer.fullname.clone(), peer).is_none()
    }

    /// Remove a peer by fullname. Returns the removed entry, if any.
    pub fn remove(&self, fullname: &str) -> Option<DiscoveredPeer> {
        self.inner.write().expect("registry lock poisoned").remove(fullname)
    }

    /// Evict peers whose `last_seen` is older than [`PEER_TTL`].
    /// Returns the number of evictions.
    pub fn evict_stale(&self) -> usize {
        let now = Instant::now();
        let mut g = self.inner.write().expect("registry lock poisoned");
        let before = g.len();
        g.retain(|_, p| now.duration_since(p.last_seen) <= PEER_TTL);
        before - g.len()
    }
}

/// Stop `daemon` announcing on interfaces other devices on the LAN cannot
/// reach: container and VM bridges (`docker0` at 172.17.0.1 and the like)
/// and IPv6 link-local addresses. A client that resolves a service to a
/// single address, such as Android's NSD, could otherwise pick one of
/// these and fail to connect.
pub fn skip_unreachable_interfaces(daemon: &mdns_sd::ServiceDaemon) {
    let Ok(interfaces) = if_addrs::get_if_addrs() else { return };
    for intf in interfaces {
        let ip = intf.ip();
        if unreachable_from_lan(&intf.name, ip) {
            if let Err(e) = daemon.disable_interface(mdns_sd::IfKind::Addr(ip)) {
                tracing::debug!("mdns: cannot skip {} ({ip}): {e}", intf.name);
            }
        }
    }
}

/// Interface name prefixes of container, VM and VPN bridges.
const VIRTUAL_PREFIXES: &[&str] =
    &["docker", "veth", "br-", "virbr", "vboxnet", "vmnet", "cni", "flannel", "podman", "lxc"];

/// `true` for an address other LAN devices cannot use to reach this host.
#[must_use]
pub fn unreachable_from_lan(name: &str, ip: IpAddr) -> bool {
    let link_local_v6 = matches!(ip, IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80);
    link_local_v6 || VIRTUAL_PREFIXES.iter().any(|p| name.starts_with(p))
}

#[cfg(test)]
mod lan_tests {
    use super::*;

    #[test]
    fn container_bridges_and_link_local_are_skipped() {
        let v4 = |s: &str| -> IpAddr { s.parse().unwrap() };
        assert!(unreachable_from_lan("docker0", v4("172.17.0.1")));
        assert!(unreachable_from_lan("veth1a2b", v4("172.17.0.2")));
        assert!(unreachable_from_lan("br-5f3c", v4("172.18.0.1")));
        assert!(unreachable_from_lan("eth0", v4("fe80::1")));
        assert!(!unreachable_from_lan("eth0", v4("192.168.0.20")));
        assert!(!unreachable_from_lan("wlan0", v4("fd00::20")));
        assert!(!unreachable_from_lan("enp3s0", v4("2a02:2f0e::1")));
    }
}
