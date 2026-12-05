// SPDX-License-Identifier: GPL-3.0-only
//! mDNS browser. One tokio task per service type maintaining the
//! shared [`super::Registry`].
//!
//! The browser is **always-on** when the `discovery` cargo feature is
//! compiled in and the daemon is running. It consumes only passive
//! multicast traffic — no outbound queries beyond a periodic refresh
//! handled internally by `mdns-sd` — so cost is negligible even on
//! battery-powered laptops.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use futures::FutureExt;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tracing::{debug, trace, warn};

use super::txt::{
    parse_auth, parse_caps, KEY_AUTH, KEY_CAPS, KEY_MODEL, KEY_PATH, KEY_PROTO, KEY_VERSION,
};
use super::{DiscoveredPeer, PeerKind, Registry};

/// Cadence at which the browser sweeps the registry for stale peers
/// (peers whose `last_seen` is older than [`super::PEER_TTL`]).
const EVICTION_TICK: Duration = Duration::from_secs(15);

/// Cadence at which the browser re-issues `daemon.browse(ty)` for
/// each active service type. This forces a fresh PTR query, resets
/// `mdns-sd`'s exponential retransmission backoff, and replays the
/// daemon's cache to a new listener — defending against responses
/// that get load-balanced away from Fono's socket by `SO_REUSEPORT`
/// when another mDNS responder (e.g. `avahi-daemon`) is also bound
/// to UDP 5353.
pub(super) const REBROWSE_TICK: Duration = Duration::from_secs(180);

/// Handle returned by [`Browser::start`]. Drop or call
/// [`BrowserHandle::shutdown`] to stop the browse loop.
pub struct BrowserHandle {
    shutdown_tx: Option<oneshot::Sender<()>>,
    join: Option<JoinHandle<()>>,
}

impl BrowserHandle {
    /// Cancel the browse task. Existing entries in the registry are
    /// left intact — callers that want a clean slate should drop the
    /// `Registry` clone after shutdown.
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(h) = self.join.take() {
            let _ = h.await;
        }
    }
}

impl Drop for BrowserHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

/// mDNS browser façade. Constructed with a shared
/// [`mdns_sd::ServiceDaemon`] handle and a [`Registry`] to populate.
pub struct Browser {
    daemon: ServiceDaemon,
    registry: Registry,
}

impl Browser {
    #[must_use]
    pub fn new(daemon: ServiceDaemon, registry: Registry) -> Self {
        Self { daemon, registry }
    }

    /// Spawn one browse task per requested [`PeerKind`]. Returns a
    /// handle that, when dropped, cancels every spawned task. The
    /// returned future resolves once the browse subscriptions have
    /// been established, so callers can immediately
    /// `registry.snapshot()` without races.
    pub fn start(self, kinds: &[PeerKind]) -> Result<BrowserHandle> {
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let mut receivers = Vec::with_capacity(kinds.len());
        for kind in kinds {
            let rx = self
                .daemon
                .browse(kind.service_type())
                .with_context(|| format!("mdns browse({})", kind.service_type()))?;
            receivers.push((*kind, rx));
        }
        let registry = self.registry;
        let daemon = self.daemon;
        let join = tokio::spawn(async move {
            let mut eviction_tick = tokio::time::interval(EVICTION_TICK);
            let mut rebrowse_tick = tokio::time::interval(REBROWSE_TICK);
            // Skip the immediate first tick — registry is empty at startup
            // and the initial `browse()` calls above already queried.
            eviction_tick.tick().await;
            rebrowse_tick.tick().await;
            loop {
                let snapshot: Vec<(PeerKind, mdns_sd::Receiver<ServiceEvent>)> =
                    receivers.iter().map(|(k, r)| (*k, r.clone())).collect();
                tokio::select! {
                    biased;
                    _ = &mut shutdown_rx => {
                        debug!(target: "fono::discovery", "browser shutdown requested");
                        return;
                    }
                    _ = eviction_tick.tick() => {
                        let evicted = registry.evict_stale();
                        if evicted > 0 {
                            debug!(
                                target: "fono::discovery",
                                evicted, "evicted stale peers from registry"
                            );
                        }
                    }
                    _ = rebrowse_tick.tick() => {
                        for (kind, rx) in &mut receivers {
                            match daemon.browse(kind.service_type()) {
                                Ok(new_rx) => *rx = new_rx,
                                Err(e) => warn!(
                                    target: "fono::discovery",
                                    service_type = kind.service_type(),
                                    "rebrowse failed: {e:#}"
                                ),
                            }
                        }
                        trace!(target: "fono::discovery", "rebrowse cycle issued");
                    }
                    res = recv_first(snapshot) => {
                        match res {
                            Some((kind, ServiceEvent::ServiceResolved(info))) => {
                                if let Some(peer) = peer_from_info(kind, &info) {
                                    let inserted = registry.upsert(peer.clone());
                                    if inserted {
                                        debug!(
                                            target: "fono::discovery",
                                            kind = ?kind,
                                            fullname = %peer.fullname,
                                            host = %peer.hostname,
                                            port = peer.port,
                                            "peer discovered"
                                        );
                                    } else {
                                        trace!(
                                            target: "fono::discovery",
                                            fullname = %peer.fullname,
                                            "peer refreshed"
                                        );
                                    }
                                }
                            }
                            Some((_, ServiceEvent::ServiceRemoved(_, fullname))) => {
                                if registry.remove(&fullname).is_some() {
                                    debug!(
                                        target: "fono::discovery",
                                        %fullname, "peer goodbye"
                                    );
                                }
                            }
                            Some((kind, ServiceEvent::SearchStarted(_))) => {
                                log_browse_started(kind);
                            }
                            Some((kind, ServiceEvent::SearchStopped(_))) => {
                                log_browse_stopped(kind);
                            }
                            Some((_, ServiceEvent::ServiceFound(_, _))) => {
                                // Resolution still in progress; nothing
                                // to record yet.
                            }
                            None => {
                                // All receivers closed unexpectedly.
                                warn!(
                                    target: "fono::discovery",
                                    "all mdns browse receivers closed; exiting"
                                );
                                return;
                            }
                        }
                    }
                }
            }
        });

        Ok(BrowserHandle { shutdown_tx: Some(shutdown_tx), join: Some(join) })
    }
}

/// Receive the next event from any of the per-kind browse channels.
/// Returns `None` when every channel is closed. Takes ownership of
/// the snapshot so the canonical `receivers` Vec in the caller can
/// be mutated by other `select!` arms without borrow conflicts.
async fn recv_first(
    receivers: Vec<(PeerKind, mdns_sd::Receiver<ServiceEvent>)>,
) -> Option<(PeerKind, ServiceEvent)> {
    if receivers.is_empty() {
        return None;
    }
    let futs: Vec<_> = receivers
        .into_iter()
        .map(|(kind, rx)| async move { rx.recv_async().await.ok().map(|ev| (kind, ev)) }.boxed())
        .collect();
    let (winner, _idx, _rest) = futures::future::select_all(futs).await;
    winner
}

fn log_browse_started(kind: PeerKind) {
    debug!(
        target: "fono::discovery",
        service_type = kind.service_type(),
        "browse started"
    );
}

fn log_browse_stopped(kind: PeerKind) {
    debug!(
        target: "fono::discovery",
        service_type = kind.service_type(),
        "browse stopped"
    );
}

fn peer_from_info(kind: PeerKind, info: &ServiceInfo) -> Option<DiscoveredPeer> {
    let fullname = info.get_fullname().to_string();
    let port = info.get_port();
    if port == 0 {
        return None;
    }
    let hostname = info.get_hostname().to_string();
    let address = pick_best_address(info.get_addresses().iter().copied());
    let proto = info.get_property_val_str(KEY_PROTO).unwrap_or("").to_string();
    let version = info.get_property_val_str(KEY_VERSION).unwrap_or("").to_string();
    let caps = info.get_property_val_str(KEY_CAPS).map(parse_caps).unwrap_or_default();
    let model = info.get_property_val_str(KEY_MODEL).filter(|s| !s.is_empty()).map(str::to_owned);
    let auth_required = info.get_property_val_str(KEY_AUTH).and_then(parse_auth).unwrap_or(false);
    let path = info.get_property_val_str(KEY_PATH).filter(|s| !s.is_empty()).map(str::to_owned);
    // Friendly instance name = fullname minus its `.<service-type>` tail.
    let instance = info
        .get_fullname()
        .strip_suffix(&format!(".{}", info.get_type()))
        .map_or_else(|| fullname.clone(), str::to_owned);
    let txt = |key: &str| info.get_property_val_str(key).filter(|s| !s.is_empty());
    // Cast and ESPHome devices carry the name the user chose in a TXT key;
    // their instance names are ids (`Google-Nest-Hub-6474ac…`).
    let (name, device_id, model) = match kind {
        PeerKind::Cast => (txt("fn"), txt("id"), txt("md").map(str::to_owned)),
        PeerKind::Esphome => (txt("friendly_name"), txt("mac"), txt("board").map(str::to_owned)),
        PeerKind::Wyoming | PeerKind::Fono | PeerKind::Ollama | PeerKind::Upnp => {
            (None, None, model)
        }
    };
    let name = name.map_or(instance, str::to_owned);
    let device_id = device_id.map(str::to_owned);
    Some(DiscoveredPeer {
        kind,
        fullname,
        name,
        device_id,
        hostname,
        address,
        port,
        proto,
        version,
        caps,
        model,
        auth_required,
        path,
        last_seen: Instant::now(),
    })
}

/// Pick the most-likely-routable address from an mDNS resolver result.
///
/// `mdns-sd` returns the resolved address set as a `HashSet<IpAddr>`,
/// whose iteration order is non-deterministic. Naively taking
/// `.next()` can hand back an IPv6 link-local (`fe80::/10`) even when
/// a perfectly fine IPv4 is in the same set — and link-local without
/// a zone id is unconnectable from a different host (`EINVAL`).
///
/// Preference order:
///
/// 1. IPv4 (assumed to be a routable LAN address — Wyoming peers are
///    intra-LAN by definition).
/// 2. Non-link-local IPv6 (global / ULA).
/// 3. Link-local IPv6 — last resort, since we can't synthesise a
///    scope id and the caller is usually on a different host anyway.
///
/// Within each tier we keep the iterator's order, which is good
/// enough — the tiers themselves do the disambiguation we care about.
fn pick_best_address(
    addrs: impl IntoIterator<Item = std::net::IpAddr>,
) -> Option<std::net::IpAddr> {
    let mut v4: Option<std::net::IpAddr> = None;
    let mut v6_global: Option<std::net::IpAddr> = None;
    let mut v6_link_local: Option<std::net::IpAddr> = None;
    for addr in addrs {
        match addr {
            std::net::IpAddr::V4(_) if v4.is_none() => v4 = Some(addr),
            std::net::IpAddr::V6(v6) if v6.segments()[0] & 0xffc0 == 0xfe80 => {
                if v6_link_local.is_none() {
                    v6_link_local = Some(addr);
                }
            }
            std::net::IpAddr::V6(_) if v6_global.is_none() => v6_global = Some(addr),
            _ => {}
        }
    }
    v4.or(v6_global).or(v6_link_local)
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use super::pick_best_address;

    #[test]
    fn prefers_ipv4_over_link_local_v6() {
        let v4: IpAddr = "192.168.0.74".parse().unwrap();
        let ll: IpAddr = "fe80::7e10:c9ff:fed3:69b".parse().unwrap();
        // Try both insertion orders — pick must be stable.
        assert_eq!(pick_best_address([ll, v4]), Some(v4));
        assert_eq!(pick_best_address([v4, ll]), Some(v4));
    }

    #[test]
    fn prefers_global_v6_over_link_local() {
        let global: IpAddr = "2001:db8::1".parse().unwrap();
        let ll: IpAddr = "fe80::1".parse().unwrap();
        assert_eq!(pick_best_address([ll, global]), Some(global));
        assert_eq!(pick_best_address([global, ll]), Some(global));
    }

    #[test]
    fn falls_back_to_link_local_if_only_choice() {
        let ll: IpAddr = "fe80::1".parse().unwrap();
        assert_eq!(pick_best_address([ll]), Some(ll));
    }

    #[test]
    fn empty_returns_none() {
        assert_eq!(pick_best_address(std::iter::empty()), None);
    }
}
