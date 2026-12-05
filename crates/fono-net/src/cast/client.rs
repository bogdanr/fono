// SPDX-License-Identifier: GPL-3.0-only
//! One connection to a Cast device.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinHandle;
use tokio_rustls::rustls;

use super::message::{read_message, write_message, Incoming, NS_CONNECTION, NS_HEARTBEAT};

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

type Writer = Arc<Mutex<WriteHalf<Box<dyn Stream>>>>;

/// An open connection. Messages from the device arrive on
/// [`Self::next`]; heartbeats are answered behind the scenes.
pub struct Connection {
    writer: Writer,
    events: mpsc::UnboundedReceiver<Incoming>,
    reader: JoinHandle<()>,
    request_id: u32,
    /// Our address on this connection: the interface the device can reach
    /// us on.
    pub local_ip: IpAddr,
}

impl Connection {
    /// Connect over TLS. Cast devices present a self-signed certificate, so
    /// the certificate is not verified; see [`tls_config`].
    pub async fn connect(addr: SocketAddr, timeout: Duration) -> Result<Self> {
        tokio::time::timeout(timeout, async {
            let tcp = TcpStream::connect(addr).await?;
            tcp.set_nodelay(true)?;
            let local_ip = tcp.local_addr()?.ip();
            let name = rustls::pki_types::ServerName::IpAddress(addr.ip().into());
            let tls = tokio_rustls::TlsConnector::from(tls_config()?).connect(name, tcp).await?;
            anyhow::Ok(Self::from_stream(Box::new(tls), local_ip))
        })
        .await
        .map_err(|_| anyhow!("no answer within {} ms", timeout.as_millis()))?
        .with_context(|| format!("connecting to {addr}"))
    }

    /// Connect without TLS. Real devices only speak TLS; this is for tests
    /// against a stand-in receiver.
    pub async fn connect_plain(addr: SocketAddr) -> Result<Self> {
        let tcp = TcpStream::connect(addr).await?;
        let local_ip = tcp.local_addr()?.ip();
        Ok(Self::from_stream(Box::new(tcp), local_ip))
    }

    fn from_stream(stream: Box<dyn Stream>, ip: IpAddr) -> Self {
        let (mut read, write) = tokio::io::split(stream);
        let writer: Writer = Arc::new(Mutex::new(write));
        let (tx, events) = mpsc::unbounded_channel();
        let pong_writer = writer.clone();
        let reader = tokio::spawn(async move {
            while let Ok(msg) = read_message(&mut read).await {
                if msg.namespace == NS_HEARTBEAT {
                    if msg.kind() == "PING" {
                        let mut w = pong_writer.lock().await;
                        let pong = json!({ "type": "PONG" });
                        if write_message(&mut *w, &msg.source, NS_HEARTBEAT, &pong).await.is_err() {
                            break;
                        }
                    }
                    continue;
                }
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });
        Self { writer, events, reader, request_id: 0, local_ip: ip }
    }

    /// Send one message.
    pub async fn send(
        &mut self,
        destination: &str,
        namespace: &str,
        payload: &Value,
    ) -> Result<()> {
        let mut w = self.writer.lock().await;
        write_message(&mut *w, destination, namespace, payload).await
    }

    /// Send a message that expects a reply, filling in `requestId`. Returns
    /// the id used.
    pub async fn request(
        &mut self,
        destination: &str,
        namespace: &str,
        mut payload: Value,
    ) -> Result<u32> {
        self.request_id += 1;
        payload["requestId"] = json!(self.request_id);
        self.send(destination, namespace, &payload).await?;
        Ok(self.request_id)
    }

    /// Open a virtual connection to the device or to an app on it. Nothing
    /// sent to that destination is delivered before this.
    pub async fn open(&mut self, destination: &str) -> Result<()> {
        self.send(destination, NS_CONNECTION, &json!({ "type": "CONNECT" })).await
    }

    /// Tell the device we are still here.
    pub async fn ping(&mut self) -> Result<()> {
        self.send(super::message::RECEIVER_ID, NS_HEARTBEAT, &json!({ "type": "PING" })).await
    }

    /// The next message from the device. `None` once it has hung up.
    pub async fn next(&mut self) -> Option<Incoming> {
        self.events.recv().await
    }

    /// Poll for the next message; for waiting on several connections at
    /// once. `Ready(None)` once the device has hung up.
    pub fn poll_next(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Incoming>> {
        self.events.poll_recv(cx)
    }

    /// Wait up to `timeout` for a message `pick` accepts, skipping others.
    pub async fn wait_for<T>(
        &mut self,
        timeout: Duration,
        what: &str,
        mut pick: impl FnMut(&Incoming) -> Option<T>,
    ) -> Result<T> {
        tokio::time::timeout(timeout, async {
            loop {
                let msg = self.next().await.ok_or_else(|| anyhow!("the device hung up"))?;
                if let Some(found) = pick(&msg) {
                    return anyhow::Ok(found);
                }
            }
        })
        .await
        .map_err(|_| anyhow!("no {what} within {} ms", timeout.as_millis()))?
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// TLS settings for Cast devices: encryption without certificate checks.
///
/// A Cast device signs its own certificate and replaces it regularly, so
/// there is no authority to verify it against and no stable key to pin.
/// Google's own apps prove a device genuine with a separate challenge that
/// needs Google's device keys; other senders, Home Assistant included, skip
/// it. The connection is therefore private against passive listeners on the
/// LAN but not proof against a device that impersonates the speaker.
fn tls_config() -> Result<Arc<rustls::ClientConfig>> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .context("TLS setup")?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Accepts whatever certificate the device presents, but still checks that
/// the handshake was signed with that certificate's key.
#[derive(Debug)]
struct AnyCertificate(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.0.signature_verification_algorithms;
        rustls::crypto::verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.0.signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
