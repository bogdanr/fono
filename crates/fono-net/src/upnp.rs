// SPDX-License-Identifier: GPL-3.0-only
//! UPnP media renderers (DLNA): AV receivers, network speakers, TVs.
//!
//! A renderer is told over SOAP to fetch an audio URL and play it. Fono
//! uses three of its services: `AVTransport` to play and stop,
//! `RenderingControl` for the volume, and the device description that
//! names their control URLs. Everything is plain HTTP on the LAN, written
//! out by hand here: a general HTTP client would follow the system proxy
//! settings, which must not apply to a device next door.

use std::net::IpAddr;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TIMEOUT: Duration = Duration::from_secs(3);
/// Far more than a device description or a SOAP reply.
const MAX_REPLY: usize = 512 * 1024;

/// A renderer's control points, from its device description.
#[derive(Debug, Clone)]
pub struct Renderer {
    /// The name the user gave the device.
    pub name: String,
    /// Our address on the connection to it: where it can reach us.
    pub local_ip: IpAddr,
    av_transport: Endpoint,
    rendering_control: Option<Endpoint>,
}

#[derive(Debug, Clone)]
struct Endpoint {
    /// `host:port`.
    host: String,
    path: String,
}

/// What a renderer is doing, from `GetTransportInfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Playing,
    /// Loading or buffering.
    Starting,
    Paused,
    /// Stopped, or nothing loaded.
    Stopped,
}

impl Renderer {
    /// Fetch the device description at `location` (the URL a renderer
    /// announces) and find the services in it. Boxed, so that its two
    /// callers share one copy of the code.
    pub fn describe(
        location: &str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Self>> + Send + '_>> {
        Box::pin(async move {
            let base = Endpoint::parse(location).context("bad device description URL")?;
            let (xml, local_ip) = http(&base.host, "GET", &base.path, "", "").await?;
            let endpoint = |service: &str| {
                elements(&xml, "service")
                    .into_iter()
                    .find(|s| element(s, "serviceType").is_some_and(|t| t.contains(service)))
                    .and_then(|s| element(s, "controlURL"))
                    .map(|url| base.join(&unescape(url)))
            };
            Ok(Self {
                name: element(&xml, "friendlyName").map(unescape).unwrap_or_default(),
                local_ip,
                av_transport: endpoint(":AVTransport:").context("the device plays no media")?,
                rendering_control: endpoint(":RenderingControl:"),
            })
        })
    }

    async fn transport(&self, action: &str, args: &str) -> Result<String> {
        soap(&self.av_transport, "AVTransport", action, args).await
    }

    /// Fetch `url` and play it.
    pub async fn play(&self, url: &str) -> Result<()> {
        let args = format!("<CurrentURI>{}</CurrentURI><CurrentURIMetaData/>", escape(url));
        self.transport("SetAVTransportURI", &args).await?;
        self.transport("Play", "<Speed>1</Speed>").await.map(drop)
    }

    pub async fn stop(&self) -> Result<()> {
        self.transport("Stop", "").await.map(drop)
    }

    pub async fn state(&self) -> Result<Transport> {
        let reply = self.transport("GetTransportInfo", "").await?;
        Ok(match element(&reply, "CurrentTransportState").unwrap_or_default() {
            "PLAYING" => Transport::Playing,
            "TRANSITIONING" => Transport::Starting,
            "PAUSED_PLAYBACK" => Transport::Paused,
            _ => Transport::Stopped,
        })
    }

    /// The URL the renderer has loaded.
    pub async fn current_url(&self) -> Result<String> {
        let reply = self.transport("GetMediaInfo", "").await?;
        Ok(element(&reply, "CurrentURI").map(unescape).unwrap_or_default())
    }

    /// The volume on the renderer's own scale, usually 0 to 100. `None` if
    /// the renderer has no volume control.
    pub async fn volume(&self) -> Result<Option<u8>> {
        let Some(control) = &self.rendering_control else { return Ok(None) };
        let reply =
            soap(control, "RenderingControl", "GetVolume", "<Channel>Master</Channel>").await?;
        Ok(element(&reply, "CurrentVolume").and_then(|v| v.trim().parse().ok()))
    }

    pub async fn set_volume(&self, volume: u8) -> Result<()> {
        let Some(control) = &self.rendering_control else { return Ok(()) };
        let args = format!("<Channel>Master</Channel><DesiredVolume>{volume}</DesiredVolume>");
        soap(control, "RenderingControl", "SetVolume", &args).await.map(drop)
    }
}

impl Endpoint {
    /// Split `http://host:port/path`.
    fn parse(url: &str) -> Option<Self> {
        let rest = url.strip_prefix("http://")?;
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = if host.contains(':') { host.to_owned() } else { format!("{host}:80") };
        Some(Self { host, path: format!("/{path}") })
    }

    /// Resolve a control URL from the description, absolute or relative to
    /// the device's own address.
    fn join(&self, url: &str) -> Self {
        Self::parse(url).unwrap_or_else(|| Self {
            host: self.host.clone(),
            path: format!("/{}", url.trim_start_matches('/')),
        })
    }
}

/// Call `action` of a UPnP service and return the reply's XML.
async fn soap(endpoint: &Endpoint, service: &str, action: &str, args: &str) -> Result<String> {
    let urn = format!("urn:schemas-upnp-org:service:{service}:1");
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
         <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>\
         <u:{action} xmlns:u=\"{urn}\"><InstanceID>0</InstanceID>{args}</u:{action}>\
         </s:Body></s:Envelope>"
    );
    let headers =
        format!("Content-Type: text/xml; charset=\"utf-8\"\r\nSOAPACTION: \"{urn}#{action}\"\r\n");
    let started = std::time::Instant::now();
    let reply = http(&endpoint.host, "POST", &endpoint.path, &headers, &body).await;
    tracing::trace!(
        target: "fono::speaker",
        action,
        ms = started.elapsed().as_millis() as u64,
        ok = reply.is_ok(),
        "upnp"
    );
    Ok(reply.with_context(|| format!("{action} failed"))?.0)
}

/// One HTTP request on its own connection. Returns the reply's body and our
/// address on that connection. A reply that is not a 200 is an error, which
/// quotes the UPnP error description when there is one.
async fn http(
    host: &str,
    method: &str,
    path: &str,
    headers: &str,
    body: &str,
) -> Result<(String, IpAddr)> {
    let exchange = async {
        let mut socket = TcpStream::connect(host).await?;
        let local_ip = socket.local_addr()?.ip();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n{headers}\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(request.as_bytes()).await?;
        let mut reply = Vec::new();
        socket.take(MAX_REPLY as u64).read_to_end(&mut reply).await?;
        anyhow::Ok((reply, local_ip))
    };
    let (reply, local_ip) = tokio::time::timeout(TIMEOUT, exchange)
        .await
        .map_err(|_| anyhow!("no answer from {host} within {} s", TIMEOUT.as_secs()))?
        .with_context(|| format!("talking to {host}"))?;
    let split = reply.windows(4).position(|w| w == b"\r\n\r\n").context("not an HTTP reply")?;
    let head = String::from_utf8_lossy(&reply[..split]).to_ascii_lowercase();
    let body = &reply[split + 4..];
    let body = if head.contains("transfer-encoding: chunked") {
        String::from_utf8_lossy(&unchunk(body)).into_owned()
    } else {
        String::from_utf8_lossy(body).into_owned()
    };
    if head.split_whitespace().nth(1) != Some("200") {
        let status = head.lines().next().unwrap_or_default();
        match element(&body, "errorDescription").or_else(|| element(&body, "errorCode")) {
            Some(error) => bail!("{status} ({error})"),
            None => bail!("{status}"),
        }
    }
    Ok((body, local_ip))
}

/// Join the chunks of a chunked HTTP body.
fn unchunk(mut body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(line_end) = body.windows(2).position(|w| w == b"\r\n") {
        let size = String::from_utf8_lossy(&body[..line_end]);
        let size = size.split(';').next().unwrap_or_default().trim();
        let Ok(size) = usize::from_str_radix(size, 16) else { break };
        let rest = &body[line_end + 2..];
        let Some(chunk) = rest.get(..size).filter(|_| size > 0) else { break };
        out.extend_from_slice(chunk);
        body = rest.get(size + 2..).unwrap_or_default();
    }
    out
}

/// The content of the first `tag` element in `xml`, whatever its namespace
/// prefix. Enough for the flat documents UPnP devices send; not a general
/// XML parser.
fn element<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    elements(xml, tag).into_iter().next()
}

/// The content of every `tag` element in `xml`.
fn elements<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        let after = &rest[open + 1..];
        let Some(end) = after.find('>') else { break };
        let (head, body) = (&after[..end], &after[end + 1..]);
        let name = head.split_whitespace().next().unwrap_or_default();
        rest = body;
        if name.rsplit(':').next() != Some(tag) || head.ends_with('/') {
            continue;
        }
        if let Some(close) = body.find(&format!("</{name}>")) {
            found.push(&body[..close]);
            rest = &body[close..];
        }
    }
    found
}

fn unescape(text: &str) -> String {
    text.trim()
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A renderer that answered a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The device's own id (`uuid:…`), which survives an address change.
    pub id: String,
    /// The URL of its device description.
    pub location: String,
}

/// Ask the LAN which media renderers are there (SSDP) and collect the
/// answers that arrive within `wait`. `from` is the local address to ask
/// from, which picks the network interface.
pub async fn search(from: IpAddr, wait: Duration) -> Result<Vec<Found>> {
    const TARGET: &str = "urn:schemas-upnp-org:device:MediaRenderer:1";
    let socket = tokio::net::UdpSocket::bind((from, 0)).await?;
    let question = format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\n\
         MX: 1\r\nST: {TARGET}\r\n\r\n"
    );
    // UDP may lose one.
    for _ in 0..2 {
        socket.send_to(question.as_bytes(), "239.255.255.250:1900").await?;
    }
    let mut found: Vec<Found> = Vec::new();
    let mut buf = [0u8; 2048];
    let collect = async {
        loop {
            let Ok((len, _)) = socket.recv_from(&mut buf).await else { break };
            let answer = String::from_utf8_lossy(&buf[..len]);
            let header = |name: &str| {
                answer.lines().find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.trim().eq_ignore_ascii_case(name).then(|| value.trim().to_owned())
                })
            };
            let (Some(location), Some(usn)) = (header("location"), header("usn")) else { continue };
            // `uuid:…::urn:…MediaRenderer:1`
            let id = usn.split("::").next().unwrap_or_default().to_owned();
            if !found.iter().any(|f| f.id == id) {
                found.push(Found { id, location });
            }
        }
    };
    let _ = tokio::time::timeout(wait, collect).await;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESCRIPTION: &str = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0"><device>
<friendlyName>Home &amp; Theater</friendlyName>
<deviceList><device><deviceType>urn:schemas-upnp-org:device:MediaRenderer:1</deviceType>
<serviceList>
<service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType>
<controlURL>/upnp/control/renderer_dvc/AVTransport</controlURL></service>
<service><serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType>
<controlURL>http://192.168.0.30:9000/rc</controlURL></service>
</serviceList></device></deviceList></device></root>"#;

    #[test]
    fn elements_are_found_under_any_prefix() {
        let xml =
            "<s:Body><u:R xmlns:u=\"x\"><CurrentVolume>28</CurrentVolume><Empty/></u:R></s:Body>";
        assert_eq!(element(xml, "CurrentVolume"), Some("28"));
        assert_eq!(element(xml, "R"), Some("<CurrentVolume>28</CurrentVolume><Empty/>"));
        assert_eq!(element(xml, "Empty"), None);
        assert_eq!(element(xml, "Volume"), None);
        assert_eq!(elements(DESCRIPTION, "service").len(), 2);
        assert_eq!(element(DESCRIPTION, "friendlyName").map(unescape).unwrap(), "Home & Theater");
    }

    #[test]
    fn control_urls_resolve_against_the_device() {
        let base = Endpoint::parse("http://192.168.0.30:60006/upnp/desc/device.xml").unwrap();
        assert_eq!(
            (base.host.as_str(), base.path.as_str()),
            ("192.168.0.30:60006", "/upnp/desc/device.xml")
        );
        let relative = base.join("upnp/control/AVTransport");
        assert_eq!(
            (relative.host.as_str(), relative.path.as_str()),
            ("192.168.0.30:60006", "/upnp/control/AVTransport")
        );
        let absolute = base.join("http://192.168.0.30:9000/rc");
        assert_eq!((absolute.host.as_str(), absolute.path.as_str()), ("192.168.0.30:9000", "/rc"));
        assert_eq!(Endpoint::parse("http://tv").unwrap().host, "tv:80");
    }

    #[test]
    fn chunked_replies_are_joined() {
        assert_eq!(unchunk(b"5\r\nhello\r\n6; x=y\r\n world\r\n0\r\n\r\n"), b"hello world");
    }
}
