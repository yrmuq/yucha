// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{Login, Proxy, ProxyKind, Tls};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{io, net::IpAddr, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::{Instant, timeout, timeout_at},
};
use tokio_rustls::{
    TlsConnector,
    rustls::{
        ClientConfig, RootCertStore,
        pki_types::{CertificateDer, ServerName, pem::PemObject},
    },
};

const TIMEOUT: Duration = Duration::from_millis(12_500);
const MAX_RECEIVE: u64 = 1 << 20;
const MAX_SEND: usize = 16_384; // Twisted LineReceiver.MAX_LENGTH

#[derive(Debug)]
pub(crate) struct Failure {
    pub code: u16,
    pub detail: String,
    pub retry: bool,
}

impl Failure {
    pub fn fatal(code: u16, text: impl Into<String>) -> Self {
        Self {
            code,
            detail: text.into(),
            retry: false,
        }
    }

    fn transient(code: u16, text: impl Into<String>) -> Self {
        Self {
            code,
            detail: text.into(),
            retry: true,
        }
    }
}

impl From<io::Error> for Failure {
    fn from(err: io::Error) -> Self {
        Self::transient(300, err.to_string())
    }
}

impl From<tokio::time::error::Elapsed> for Failure {
    fn from(_: tokio::time::error::Elapsed) -> Self {
        Self::transient(301, "Syncplay connection timed out")
    }
}

trait Tunnel: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Tunnel for T {}
type Stream = Box<dyn Tunnel>;

pub(crate) struct Connection {
    stream: BufReader<Stream>,
    pending: Vec<u8>,
    deadline: Instant,
    pub encrypted: bool,
    pub missing_ca: bool,
}

fn hostname(raw: &str) -> Result<String, Failure> {
    let host = raw.trim();
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        return Ok(ip.to_string());
    }
    if host.is_empty()
        || host
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "/?#@:".contains(c))
    {
        return Err(Failure::fatal(46, "Invalid server name"));
    }
    url::Host::parse(host)
        .map(|name| name.to_string())
        .map_err(|_| Failure::fatal(46, "Invalid server name"))
}

fn trust(path: Option<&Path>) -> Result<RootCertStore, Failure> {
    let mut store = RootCertStore::empty();
    if let Some(path) = path {
        let certs = CertificateDer::pem_file_iter(path)
            .map_err(|_| Failure::fatal(49, "Could not read the CA bundle"))?;
        for cert in certs {
            let cert = cert.map_err(|_| Failure::fatal(49, "Invalid PEM certificate"))?;
            store
                .add(cert)
                .map_err(|_| Failure::fatal(49, "Invalid trust anchor"))?;
        }
        if store.is_empty() {
            return Err(Failure::fatal(49, "Empty CA bundle"));
        }
    } else {
        store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    }
    Ok(store)
}

async fn tls(stream: Stream, host: &str, roots: RootCertStore) -> Result<Stream, Failure> {
    let name = ServerName::try_from(host.to_string())
        .map_err(|_| Failure::fatal(302, "Invalid TLS server name"))?;
    let config = ClientConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| Failure::fatal(302, e.to_string()))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let stream = TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
        .map_err(|e| Failure::fatal(302, e.to_string()))?;
    Ok(Box::new(stream))
}

fn proxy_error() -> Failure {
    Failure::fatal(303, "Proxy refused the tunnel or credentials")
}

async fn socks(stream: &mut Stream, proxy: &Proxy, host: &str, port: u16) -> Result<(), Failure> {
    let auth = !proxy.username.is_empty() || !proxy.password.is_empty();
    let method = if auth { 2 } else { 0 };
    stream.write_all(&[5, 1, method]).await?;
    if stream.read_u16().await? != u16::from_be_bytes([5, method]) {
        return Err(proxy_error());
    }
    if auth {
        let mut bytes = vec![1];
        for field in [&proxy.username, &proxy.password] {
            if field.is_empty() || field.len() > 255 {
                return Err(proxy_error());
            }
            bytes.push(field.len() as u8);
            bytes.extend_from_slice(field.as_bytes());
        }
        stream.write_all(&bytes).await?;
        if stream.read_u16().await? != 0x0100 {
            return Err(proxy_error());
        }
    }
    let mut request = vec![5, 1, 0];
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            request.push(1);
            request.extend_from_slice(&ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            request.push(4);
            request.extend_from_slice(&ip.octets());
        }
        Err(_) => {
            request.extend_from_slice(&[3, u8::try_from(host.len()).map_err(|_| proxy_error())?]);
            request.extend_from_slice(host.as_bytes());
        }
    }
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request).await?;
    let mut reply = [0; 4];
    stream.read_exact(&mut reply).await?;
    if reply[..3] != [5, 0, 0] {
        return Err(proxy_error());
    }
    let count = match reply[3] {
        1 => 4,
        3 => stream.read_u8().await? as usize,
        4 => 16,
        _ => return Err(proxy_error()),
    };
    stream.read_exact(&mut [0; 257][..count + 2]).await?;
    Ok(())
}

async fn http(stream: &mut Stream, proxy: &Proxy, host: &str, port: u16) -> Result<(), Failure> {
    let target = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let mut header = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if !proxy.username.is_empty() || !proxy.password.is_empty() {
        let auth = STANDARD.encode(format!("{}:{}", proxy.username, proxy.password));
        header.push_str(&format!("Proxy-Authorization: Basic {auth}\r\n"));
    }
    header.push_str("\r\n");
    stream.write_all(header.as_bytes()).await?;
    stream.flush().await?;
    // Read exactly through the header. Bytes after it belong to the nested TLS session.
    let mut response = Vec::new();
    while !response.ends_with(b"\r\n\r\n") {
        if response.len() >= 65_536 {
            return Err(proxy_error());
        }
        response.push(stream.read_u8().await?);
    }
    let status = response.split(|&b| b == b'\n').next().unwrap_or_default();
    if !status.starts_with(b"HTTP/") || status.split(|&b| b == b' ').nth(1) != Some(b"200") {
        return Err(proxy_error());
    }
    Ok(())
}

async fn tunnel(login: &Login, host: &str) -> Result<Stream, Failure> {
    transport(
        host,
        login.port,
        login.proxy.as_ref(),
        login.ca_file.as_deref(),
    )
    .await
}

async fn transport(
    host: &str,
    target_port: u16,
    proxy: Option<&Proxy>,
    ca: Option<&Path>,
) -> Result<Stream, Failure> {
    let (endpoint, port) = match proxy {
        Some(proxy) if proxy.kind == ProxyKind::Blocked => {
            return Err(Failure::fatal(177, "Proxy unavailable"));
        }
        Some(proxy) => (hostname(&proxy.host)?, proxy.port),
        None => (host.to_owned(), target_port),
    };
    let tcp = TcpStream::connect((endpoint.as_str(), port)).await?;
    tcp.set_nodelay(true)?;
    let mut stream: Stream = Box::new(tcp);
    if let Some(proxy) = proxy {
        if proxy.kind == ProxyKind::Https {
            stream = tls(stream, &endpoint, trust(ca)?).await?;
        }
        if proxy.kind == ProxyKind::Socks5 {
            socks(&mut stream, proxy, host, target_port).await?;
        } else {
            http(&mut stream, proxy, host, target_port).await?;
        }
    }
    Ok(stream)
}

/// Connect to a TLS destination through the configured proxy. The caller
/// handles destination TLS. There is deliberately no direct connection mode.
pub async fn proxy_tunnel(
    proxy: Proxy,
    host: &str,
) -> io::Result<impl AsyncRead + AsyncWrite + Unpin + Send + use<>> {
    let host = hostname(host).map_err(|_| io::ErrorKind::InvalidInput)?;
    timeout(TIMEOUT, transport(&host, 443, Some(&proxy), None))
        .await?
        .map_err(|_| io::ErrorKind::ConnectionRefused.into())
}

impl Connection {
    pub async fn open(login: Login) -> Result<Self, Failure> {
        timeout(TIMEOUT, Self::negotiate(login)).await?
    }

    async fn negotiate(login: Login) -> Result<Self, Failure> {
        let host = hostname(&login.host)?;
        if login.port == 0 || login.username.trim().is_empty() || login.room.trim().is_empty() {
            return Err(Failure::fatal(46, "Invalid login"));
        }
        let stream = tunnel(&login, &host).await?;
        let mut conn = Self {
            stream: BufReader::new(stream),
            pending: Vec::new(),
            deadline: Instant::now() + TIMEOUT,
            encrypted: false,
            missing_ca: false,
        };
        if login.tls == Tls::Off {
            return Ok(conn);
        }
        let roots = match trust(login.ca_file.as_deref()) {
            Ok(roots) => roots,
            Err(_) if login.tls == Tls::Prefer => {
                conn.missing_ca = true;
                return Ok(conn);
            }
            Err(err) => return Err(err),
        };
        conn.write(&json!({"TLS":{"startTLS":"send"}})).await?;
        let response = conn.read().await?;
        let answer = &response["TLS"]["startTLS"];
        if answer == "true" || answer == true {
            if !conn.stream.buffer().is_empty() {
                return Err(Failure::fatal(302, "Unexpected bytes before TLS handshake"));
            }
            conn.stream = BufReader::new(tls(conn.stream.into_inner(), &host, roots).await?);
            conn.encrypted = true;
        } else if login.tls == Tls::Require {
            return Err(Failure::fatal(
                302,
                "Room requires TLS but the server declined it",
            ));
        } else if response["Error"]["message"]
            .as_str()
            .is_some_and(|s| s.contains("startTLS"))
        {
            // Legacy servers drop the connection on an unknown TLS command.
            conn.stream = BufReader::new(tunnel(&login, &host).await?);
        } else if answer != "false" && answer != false {
            return Err(Failure::fatal(302, "Invalid STARTTLS response"));
        }
        Ok(conn)
    }

    pub async fn write(&mut self, packet: &Value) -> Result<(), Failure> {
        let mut line = packet.to_string();
        if line.len() > MAX_SEND {
            return Err(Failure::fatal(
                304,
                "Message exceeds the server's line limit",
            ));
        }
        line.push_str("\r\n");
        timeout(TIMEOUT, async {
            self.stream.write_all(line.as_bytes()).await?;
            self.stream.flush().await
        })
        .await??;
        Ok(())
    }

    /// read_until is cancellation-safe. Preserve incomplete lines across UI commands and ticks.
    pub async fn read(&mut self) -> Result<Value, Failure> {
        loop {
            let mut reader = (&mut self.stream).take(MAX_RECEIVE - self.pending.len() as u64);
            let count =
                timeout_at(self.deadline, reader.read_until(b'\n', &mut self.pending)).await??;
            if count == 0 {
                return Err(Failure::transient(300, "Server closed the connection"));
            }
            if self.pending.last() != Some(&b'\n') {
                return Err(Failure::fatal(
                    305,
                    "Incomplete or oversized server message",
                ));
            }
            if self.pending.iter().all(u8::is_ascii_whitespace) {
                self.pending.clear();
                continue;
            }
            let packet = serde_json::from_slice(&self.pending)
                .map_err(|_| Failure::fatal(305, "Malformed server message"))?;
            self.pending.clear();
            self.deadline = Instant::now() + TIMEOUT;
            return Ok(packet);
        }
    }
}
