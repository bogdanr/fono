// SPDX-License-Identifier: GPL-3.0-only
//! Google Cast devices: Nest Hubs, Nest speakers, Chromecasts and speaker
//! groups.
//!
//! Fono acts as a Cast sender. It connects to a device, starts Google's
//! Default Media Receiver and has it fetch the speech from a short-lived
//! HTTP port on this computer. [`crate::network_speaker`] drives this.

pub mod client;
pub mod message;
pub mod receiver;

/// The members of a speaker group, as `(device id, name)`, asked from the
/// group itself at `address`. The id is the one the member announces over
/// mDNS (32 hex digits, no dashes). A single device answers with itself.
pub async fn group_members(address: std::net::SocketAddr) -> anyhow::Result<Vec<(String, String)>> {
    use message::{NS_MULTIZONE, RECEIVER_ID};
    let mut conn = receiver::connect(address, false).await?;
    conn.request(RECEIVER_ID, NS_MULTIZONE, serde_json::json!({ "type": "GET_STATUS" })).await?;
    let devices = conn
        .wait_for(std::time::Duration::from_secs(2), "group status", |m| {
            (m.namespace == NS_MULTIZONE && m.kind() == "MULTIZONE_STATUS")
                .then(|| m.payload["status"]["devices"].as_array().cloned().unwrap_or_default())
        })
        .await?;
    Ok(devices
        .iter()
        .filter_map(|device| {
            let id = device["deviceId"].as_str()?.replace('-', "");
            Some((id, device["name"].as_str().unwrap_or_default().to_owned()))
        })
        .collect())
}
