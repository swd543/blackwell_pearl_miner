//! Pearl Stratum client (named-parameter dialect).
//! Protocol: https://gist.github.com/MattF42/7fe0ebf245e472c56e8822e7f9262a7b
//! Proof gzip-v2: https://gist.github.com/maxmalysh/eaaf4332dbc5ca99d0a78f24a733fffe
#[cfg(test)]
mod tests;
use crate::protocol::PoolJob;
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use flate2::{write::GzEncoder, Compression};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub const MAX_LINE: usize = 256 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// A pool address: `host:port`, `stratum+tcp://host:port` or `stratum+ssl://host:port` (also `stratum+tls`, `ssl`, `tls`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub tls: bool,
}

impl Endpoint {
    pub fn parse(s: &str) -> Result<Self> {
        let (tls, rest) = match s.split_once("://") {
            None => (false, s),
            Some((scheme, rest)) => match scheme.to_ascii_lowercase().as_str() {
                "stratum+tcp" | "stratum" | "tcp" => (false, rest),
                "stratum+ssl" | "stratum+tls" | "ssl" | "tls" => (true, rest),
                other => bail!("unsupported pool scheme '{other}://' in '{s}' (use stratum+tcp:// or stratum+ssl://)"),
            },
        };
        let rest = rest.trim_end_matches('/');
        ensure!(!rest.chars().any(|c| c.is_whitespace() || matches!(c, '@' | '/' | '?' | '#')),
            "pool endpoint must be HOST:PORT, without credentials, path, query or fragment");
        let (host, port) = rest.rsplit_once(':').with_context(|| format!("pool '{s}' needs HOST:PORT"))?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        ensure!(!host.is_empty(), "pool '{s}' has no host");
        if rest.starts_with('[') {
            ensure!(rest == format!("[{host}]:{port}") && host.parse::<std::net::Ipv6Addr>().is_ok(),
                "pool IPv6 address must be [ADDRESS]:PORT");
        } else {
            ensure!(rest == format!("{host}:{port}") && !host.contains([':', '[', ']']),
                "pool IPv6 address must be bracketed");
        }
        ensure!(host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':')),
            "invalid pool host");
        if tls {
            rustls::pki_types::ServerName::try_from(host.to_owned()).context("invalid TLS server name")?;
        }
        let port = port.parse::<u16>().with_context(|| format!("pool '{s}': invalid port"))?;
        ensure!(port > 0, "pool port must be nonzero");
        Ok(Endpoint { host: host.to_string(), port, tls })
    }
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        write!(f, "{}{host}:{}", if self.tls { "stratum+ssl://" } else { "" }, self.port)
    }
}

enum Conn {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Conn {
    fn tcp(&self) -> &TcpStream {
        match self {
            Conn::Plain(s) => s,
            Conn::Tls(s) => &s.sock,
        }
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(buf),
            Conn::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(buf),
            Conn::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(s) => s.flush(),
        }
    }
}

fn tls_config() -> Arc<rustls::ClientConfig> {
    static CFG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        Arc::new(
            rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("TLS protocol versions")
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    })
    .clone()
}

/// Try every resolved address in turn (round-robin DNS, dead IPv6 or edge nodes must not block the others).
fn connect_tcp(ep: &Endpoint) -> Result<TcpStream> {
    let addrs: Vec<SocketAddr> = (ep.host.as_str(), ep.port).to_socket_addrs().with_context(|| format!("resolve {}", ep.host))?.collect();
    ensure!(!addrs.is_empty(), "{} resolved to no address", ep.host);
    let mut errors = Vec::new();
    for addr in &addrs {
        match TcpStream::connect_timeout(addr, CONNECT_TIMEOUT) {
            Ok(s) => return Ok(s),
            Err(e) => errors.push(format!("{addr}: {e}")),
        }
    }
    bail!("connect {ep}: all {} addresses failed ({})", addrs.len(), errors.join("; "))
}

// Finish certificate-verified TLS before constructing/sending an authorization frame.
// Drive individual I/O operations so a trickling peer cannot reset the total deadline.
fn connect_tls(
    mut tcp: TcpStream, ep: &Endpoint, cancel: &AtomicBool,
    config: Arc<rustls::ClientConfig>, timeout: Duration,
) -> Result<Conn> {
    let name = rustls::pki_types::ServerName::try_from(ep.host.clone())
        .with_context(|| format!("TLS server name {}", ep.host))?;
    let mut tls = rustls::ClientConnection::new(config, name).context("TLS setup")?;
    let deadline = Instant::now() + timeout;
    while tls.is_handshaking() || tls.wants_write() {
        ensure!(!cancel.load(Ordering::Relaxed), "TLS handshake cancelled");
        let left = deadline.saturating_duration_since(Instant::now());
        ensure!(!left.is_zero(), "TLS handshake with {ep} timed out");
        let tick = left.min(Duration::from_millis(200));
        tcp.set_read_timeout(Some(tick))?;
        tcp.set_write_timeout(Some(tick))?;
        if tls.wants_write() {
            match tls.write_tls(&mut tcp) {
                Ok(0) => bail!("TLS handshake with {ep}: write returned zero"),
                Ok(_) => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => continue,
                Err(e) => return Err(e).with_context(|| format!("TLS handshake write to {ep}")),
            }
        } else if tls.is_handshaking() {
            match tls.read_tls(&mut tcp) {
                Ok(0) => bail!("TLS handshake with {ep}: connection closed"),
                Ok(_) => { tls.process_new_packets().with_context(|| format!("TLS handshake with {ep}"))?; }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => continue,
                Err(e) => return Err(e).with_context(|| format!("TLS handshake read from {ep}")),
            }
        }
    }
    // No credentials or shares are sent until the handshake, including verification, succeeds.
    tcp.set_write_timeout(Some(CONNECT_TIMEOUT))?;
    Ok(Conn::Tls(Box::new(rustls::StreamOwned::new(tls, tcp))))
}

#[derive(Clone, Debug, Default)]
pub struct SubmitStats {
    pub proof_compression: String,
    pub wire_proof_bytes: usize,
    pub wire_frame_bytes: usize,
    pub compression_ms: f64,
    pub wire_reduction_percent: f64,
}

pub struct Pool {
    conn: Conn,
    buffer: Vec<u8>,
    pub latest: Option<PoolJob>,
    pub responses: HashMap<u64, Value>,
    next_id: u64,
    pub gzip: bool,
    /// Jobs announced since the last call to `take_announcements` (for logging).
    announced: Vec<PoolJob>,
}

impl Pool {
    pub fn connect(endpoint: &str, wallet: &str, worker: &str, cancel: &AtomicBool) -> Result<Self> {
        let ep = Endpoint::parse(endpoint)?;
        ensure!(!cancel.load(Ordering::Relaxed), "pool connection cancelled");
        let tcp = connect_tcp(&ep)?;
        tcp.set_nodelay(true)?;
        tcp.set_write_timeout(Some(CONNECT_TIMEOUT))?;
        let conn = if ep.tls {
            connect_tls(tcp, &ep, cancel, tls_config(), CONNECT_TIMEOUT)?
        } else {
            Conn::Plain(tcp)
        };
        Self::authorize(conn, wallet, worker, cancel)
    }

    fn authorize(conn: Conn, wallet: &str, worker: &str, cancel: &AtomicBool) -> Result<Self> {
        ensure!(!cancel.load(Ordering::Relaxed), "pool authorization cancelled");
        let mut pool = Pool { conn, buffer: Vec::new(), latest: None, responses: HashMap::new(), next_id: 1, gzip: false, announced: Vec::new() };
        let req = pool.send(
            "mining.authorize",
            json!({"wallet":wallet,"worker":worker,"pass":"x","password":"x","agent":concat!("bpm/", env!("CARGO_PKG_VERSION")),"type":"v2"}),
        )?;
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut authorized = false;
        while Instant::now() < deadline {
            ensure!(!cancel.load(Ordering::Relaxed), "pool authorization cancelled");
            pool.read(Duration::from_secs(1))?;
            if let Some(r) = pool.responses.remove(&req) {
                if !r["error"].is_null() || r["result"] != json!(true) {
                    bail!("pool authorization rejected: {r}");
                }
                pool.gzip = r["type"] == "v2";
                authorized = true;
            }
            if authorized && pool.latest.is_some() {
                return Ok(pool);
            }
        }
        bail!("pool did not authorize and supply a documented job")
    }

    pub fn compression(&self) -> &'static str {
        if self.gzip { "gzip" } else { "none" }
    }

    pub fn is_tls(&self) -> bool {
        matches!(self.conn, Conn::Tls(_))
    }

    pub fn tls_version(&self) -> Option<String> {
        match &self.conn {
            Conn::Tls(s) => s.conn.protocol_version().map(|v| format!("{v:?}")),
            Conn::Plain(_) => None,
        }
    }

    pub fn tls_cipher_suite(&self) -> Option<String> {
        match &self.conn {
            Conn::Tls(s) => s.conn.negotiated_cipher_suite().map(|v| format!("{:?}", v.suite())),
            Conn::Plain(_) => None,
        }
    }

    fn write_frame(&mut self, frame: &[u8]) -> Result<()> {
        self.conn.write_all(frame)?;
        self.conn.flush()?;
        Ok(())
    }

    fn frame(id: u64, method: &str, params: &Value) -> Result<Vec<u8>> {
        let mut f = serde_json::to_vec(&json!({"id":id,"method":method,"params":params}))?;
        f.push(b'\n');
        Ok(f)
    }

    pub fn send(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        let f = Self::frame(id, method, &params)?;
        ensure!(f.len() <= MAX_LINE, "request exceeds documented {MAX_LINE}-byte frame limit");
        self.write_frame(&f)?;
        Ok(id)
    }

    /// Submit a share. `proof_b64` is the base64 bincode PlainProof; with gzip-v2 the
    /// binary proof is gzip-compressed (fresh RFC1952 member) before base64.
    pub fn submit(&mut self, job_id: &str, proof: &[u8], proof_b64_len: usize) -> Result<(u64, SubmitStats)> {
        let started = Instant::now();
        let wire = if self.gzip {
            let mut g = GzEncoder::new(Vec::new(), Compression::fast());
            g.write_all(proof)?;
            STANDARD.encode(g.finish()?)
        } else {
            STANDARD.encode(proof)
        };
        let compression_ms = started.elapsed().as_secs_f64() * 1000.0;
        let id = self.next_id;
        self.next_id += 1;
        let f = Self::frame(id, "mining.submit", &json!({"job_id":job_id,"plain_proof":wire}))?;
        ensure!(f.len() <= MAX_LINE, "submit exceeds documented {MAX_LINE}-byte frame limit");
        self.write_frame(&f)?;
        let stats = SubmitStats {
            proof_compression: self.compression().into(),
            wire_proof_bytes: wire.len(),
            wire_frame_bytes: f.len(),
            compression_ms,
            wire_reduction_percent: if proof_b64_len > 0 { (1.0 - wire.len() as f64 / proof_b64_len as f64) * 100.0 } else { 0.0 },
        };
        Ok((id, stats))
    }

    /// Read for up to `timeout`, then process every complete line.
    pub fn read(&mut self, timeout: Duration) -> Result<()> {
        self.conn.tcp().set_read_timeout(Some(timeout.max(Duration::from_millis(1))))?;
        let mut chunk = [0u8; 65536];
        match self.conn.read(&mut chunk) {
            Ok(0) => bail!("pool closed connection"),
            Ok(n) => self.buffer.extend_from_slice(&chunk[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(e.into()),
        }
        while let Some(pos) = self.buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=pos).collect();
            ensure!(line.len() <= MAX_LINE, "pool line exceeds frame limit");
            let line = &line[..line.len() - 1];
            if line.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            let msg: Value = serde_json::from_slice(line).context("pool sent invalid JSON")?;
            if msg["method"] == "mining.notify" {
                let job = PoolJob::parse(&msg["params"])?;
                self.announced.push(job.clone());
                self.latest = Some(job);
            } else if let Some(id) = msg["id"].as_u64() {
                self.responses.insert(id, msg);
            }
        }
        ensure!(self.buffer.len() <= MAX_LINE, "pool line exceeds frame limit");
        Ok(())
    }

    pub fn take_announcements(&mut self) -> Vec<PoolJob> {
        std::mem::take(&mut self.announced)
    }
}
