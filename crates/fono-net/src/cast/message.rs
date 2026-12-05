// SPDX-License-Identifier: GPL-3.0-only
//! The Cast wire format: a 4-byte big-endian length, then one protobuf
//! `CastMessage` whose payload is a JSON string.

use anyhow::{anyhow, bail, Context, Result};
use fono_net_codec::protobuf::{Reader, Writer};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Virtual connections between a sender and a receiver or one of its apps.
pub const NS_CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
/// Keep-alive pings.
pub const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
/// Device level: status, launching and stopping apps.
pub const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
/// Speaker groups: which devices belong to one.
pub const NS_MULTIZONE: &str = "urn:x-cast:com.google.cast.multizone";
/// Media playback inside a running app.
pub const NS_MEDIA: &str = "urn:x-cast:com.google.cast.media";

/// Our id on the connection. Any string works; this is the customary one.
pub const SENDER_ID: &str = "sender-0";
/// The device itself, as opposed to an app running on it.
pub const RECEIVER_ID: &str = "receiver-0";

/// Cast caps a message at 64 KiB. Anything larger is not a Cast frame.
const MAX_FRAME: usize = 64 * 1024;

/// One message received from the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    pub source: String,
    pub namespace: String,
    pub payload: Value,
}

impl Incoming {
    /// The payload's `type` field, or `""`.
    #[must_use]
    pub fn kind(&self) -> &str {
        self.payload.get("type").and_then(Value::as_str).unwrap_or("")
    }
}

/// Encode one message, length prefix included.
#[must_use]
pub fn encode(source: &str, destination: &str, namespace: &str, payload: &Value) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(1, 0) // protocol_version = CASTV2_1_0
        .string(2, source)
        .string(3, destination)
        .string(4, namespace)
        .varint(5, 0) // payload_type = STRING
        .string(6, &payload.to_string());
    let body = w.finish();
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    frame
}

/// Decode the protobuf body of one frame (without the length prefix).
pub fn decode(body: &[u8]) -> Result<Incoming> {
    let (mut source, mut namespace, mut payload) = (None, None, None);
    for field in Reader::new(body) {
        let (number, value) = field.context("malformed Cast message")?;
        match number {
            2 => source = value.as_str(),
            4 => namespace = value.as_str(),
            6 => payload = value.as_str(),
            _ => {}
        }
    }
    let payload = payload.ok_or_else(|| anyhow!("Cast message without a text payload"))?;
    Ok(Incoming {
        source: source.unwrap_or_default().to_owned(),
        namespace: namespace.unwrap_or_default().to_owned(),
        payload: serde_json::from_str(payload).context("Cast payload is not JSON")?,
    })
}

pub async fn write_message<W: AsyncWrite + Unpin>(
    writer: &mut W,
    destination: &str,
    namespace: &str,
    payload: &Value,
) -> Result<()> {
    writer.write_all(&encode(SENDER_ID, destination, namespace, payload)).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_message<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Incoming> {
    let mut len = [0u8; 4];
    reader.read_exact(&mut len).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        bail!("Cast frame of {len} bytes exceeds the {MAX_FRAME} byte limit");
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).await?;
    decode(&body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn encode_decode_round_trip() {
        let payload = json!({ "type": "GET_STATUS", "requestId": 7 });
        let frame = encode(SENDER_ID, RECEIVER_ID, NS_RECEIVER, &payload);
        assert_eq!(u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize, frame.len() - 4);
        let msg = decode(&frame[4..]).unwrap();
        assert_eq!(msg.source, SENDER_ID);
        assert_eq!(msg.namespace, NS_RECEIVER);
        assert_eq!(msg.payload, payload);
        assert_eq!(msg.kind(), "GET_STATUS");
    }

    #[test]
    fn decodes_a_frame_captured_from_a_nest_hub() {
        // RECEIVER_STATUS as a Google Nest Hub sent it (2026-12-05), trimmed
        // to the fields the protocol requires.
        let body = [
            &[0x08, 0x00][..],
            &[0x12, 0x0a],
            b"receiver-0",
            &[0x1a, 0x01],
            b"*",
            &[0x22, 0x23],
            b"urn:x-cast:com.google.cast.receiver",
            &[0x28, 0x00],
            &[0x32, 0x1a],
            br#"{"type":"RECEIVER_STATUS"}"#,
        ]
        .concat();
        let msg = decode(&body).unwrap();
        assert_eq!(msg.source, "receiver-0");
        assert_eq!(msg.kind(), "RECEIVER_STATUS");
    }

    #[tokio::test]
    async fn oversized_frame_is_rejected() {
        let mut bytes: &[u8] = &[0x00, 0x10, 0x00, 0x00, 0x00];
        let err = read_message(&mut bytes).await.unwrap_err();
        assert!(err.to_string().contains("exceeds"), "{err}");
    }
}
