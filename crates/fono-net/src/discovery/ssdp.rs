// SPDX-License-Identifier: GPL-3.0-only
//! Finds UPnP media renderers on the LAN and keeps them in the
//! [`Registry`], next to the devices mDNS finds.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use tracing::debug;

use super::{DiscoveredPeer, PeerKind, Registry};
use crate::upnp::{self, Renderer};

/// How often the LAN is asked. Well inside [`super::PEER_TTL`], so a
/// renderer that misses a round or two stays listed.
const SEARCH_EVERY: Duration = Duration::from_secs(60);
const ANSWER_WAIT: Duration = Duration::from_secs(3);

/// Search for renderers now and every minute, for as long as the task runs.
pub async fn watch(registry: Registry) {
    // (Device description URL, name), so a description is fetched once.
    let mut names: Vec<(String, String)> = Vec::new();
    let mut tick = tokio::time::interval(SEARCH_EVERY);
    loop {
        tick.tick().await;
        for from in lan_addresses() {
            let found = match upnp::search(from, ANSWER_WAIT).await {
                Ok(found) => found,
                Err(e) => {
                    debug!(target: "fono::discovery", "ssdp search from {from}: {e:#}");
                    continue;
                }
            };
            for device in found {
                let known = names.iter().find(|(location, _)| *location == device.location);
                let name = if let Some((_, name)) = known {
                    name.clone()
                } else {
                    match Renderer::describe(&device.location).await {
                        Ok(renderer) => {
                            names.push((device.location.clone(), renderer.name.clone()));
                            renderer.name
                        }
                        Err(e) => {
                            debug!(target: "fono::discovery", "{}: {e:#}", device.location);
                            continue;
                        }
                    }
                };
                registry.upsert(peer(device, name));
            }
        }
    }
}

fn peer(device: upnp::Found, name: String) -> DiscoveredPeer {
    // `http://host:port/path`
    let host_port = device.location.split('/').nth(2).unwrap_or_default();
    let (host, port) = host_port.rsplit_once(':').unwrap_or((host_port, "80"));
    DiscoveredPeer {
        kind: PeerKind::Upnp,
        fullname: device.id.clone(),
        name,
        device_id: Some(device.id),
        hostname: host.to_owned(),
        address: host.parse().ok(),
        port: port.parse().unwrap_or(80),
        proto: String::new(),
        version: String::new(),
        caps: Vec::new(),
        model: None,
        auth_required: false,
        path: Some(device.location),
        last_seen: Instant::now(),
    }
}

/// This computer's IPv4 addresses that other LAN devices can reach.
fn lan_addresses() -> Vec<IpAddr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|intf| !intf.is_loopback() && intf.ip().is_ipv4())
        .filter(|intf| !super::unreachable_from_lan(&intf.name, intf.ip()))
        .map(|intf| intf.ip())
        .collect()
}
