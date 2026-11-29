//! TLS tests use ephemeral keys/certificates and loopback only. No verifier bypasses.
use super::*;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::net::TcpListener;
use std::thread;

type Server = rustls::StreamOwned<rustls::ServerConnection, TcpStream>;

fn certificate(expired: bool) -> rcgen::CertifiedKey {
    let mut params = rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap();
    if expired {
        params.not_before = rcgen::date_time_ymd(1999, 1, 1);
        params.not_after = rcgen::date_time_ymd(2000, 1, 1);
    }
    let key_pair = rcgen::KeyPair::generate().unwrap();
    let cert = params.self_signed(&key_pair).unwrap();
    rcgen::CertifiedKey { cert, key_pair }
}

fn server_config(key: &rcgen::CertifiedKey) -> Arc<rustls::ServerConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let private = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.key_pair.serialize_der()));
    Arc::new(rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions().unwrap()
        .with_no_client_auth().with_single_cert(vec![key.cert.der().clone()], private).unwrap())
}

fn client_config(cert: &CertificateDer<'_>) -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.clone().into_owned()).unwrap();
    Arc::new(rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions().unwrap()
        .with_root_certificates(roots).with_no_client_auth())
}

fn local_server<T: Send + 'static>(config: Arc<rustls::ServerConfig>, f: impl FnOnce(&mut Server) -> T + Send + 'static)
    -> (Endpoint, thread::JoinHandle<T>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let (tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        tcp.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut stream = rustls::StreamOwned::new(rustls::ServerConnection::new(config).unwrap(), tcp);
        f(&mut stream)
    });
    (Endpoint { host: "localhost".into(), port, tls: true }, handle)
}

fn read_line(s: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut byte = [0u8];
    while s.read(&mut byte)? != 0 {
        line.push(byte[0]);
        if byte[0] == b'\n' { return Ok(line); }
        assert!(line.len() <= MAX_LINE);
    }
    Ok(line)
}

fn job_notification() -> Value {
    json!({"method":"mining.notify","params":{"job_id":"tls-test","header":"00".repeat(76),
        "target":format!("{:064x}", 1),"cert_version":3}})
}

#[test]
fn endpoint_forms_and_invalid_input() {
    for scheme in ["stratum+ssl", "stratum+tls", "ssl", "tls", "STRATUM+SSL"] {
        let e = Endpoint::parse(&format!("{scheme}://prl-eu.kryptex.network:8048/")).unwrap();
        assert!(e.tls);
        assert_eq!(e.to_string(), "stratum+ssl://prl-eu.kryptex.network:8048");
    }
    for s in ["h:7048", "stratum+tcp://h:7048", "tcp://h:7048", "stratum://h:7048"] {
        assert!(!Endpoint::parse(s).unwrap().tls);
    }
    let e = Endpoint::parse("stratum+ssl://[2001:db8::1]:8048").unwrap();
    assert_eq!((e.host.as_str(), e.port), ("2001:db8::1", 8048));
    assert_eq!(e.to_string(), "stratum+ssl://[2001:db8::1]:8048");
    for bad in ["http://h:1", "h", ":8048", "h:0", "h:99999", "h:-1", "h:1/path", "h:1?query", "h:1#fragment",
        "user@host:1", "h :1", "h]:1", "[h:1", "[]:1", "[::1:1", "[[::1]]:1", "::1:8048", "stratum+ssl://bad*host:1"] {
        assert!(Endpoint::parse(bad).is_err(), "accepted {bad}");
    }
}

#[test]
fn verified_tls_authorize_fragmented_job_and_gzip_share() {
    let key = certificate(false);
    let cfg = client_config(key.cert.der());
    let (ep, server) = local_server(server_config(&key), |s| {
        let auth: Value = serde_json::from_slice(&read_line(s).unwrap()).unwrap();
        assert_eq!(auth["method"], "mining.authorize");
        assert_eq!(auth["params"]["wallet"], "test-account");
        let mut frame = serde_json::to_vec(&json!({"id":auth["id"],"result":true,"type":"v2"})).unwrap();
        frame.push(b'\n');
        frame.extend(serde_json::to_vec(&job_notification()).unwrap());
        frame.push(b'\n');
        // Deliberately split both TLS records and the Stratum line.
        s.write_all(&frame[..7]).unwrap(); s.flush().unwrap();
        thread::sleep(Duration::from_millis(10));
        s.write_all(&frame[7..]).unwrap(); s.flush().unwrap();
        let submit: Value = serde_json::from_slice(&read_line(s).unwrap()).unwrap();
        assert_eq!(submit["method"], "mining.submit");
        let compressed = STANDARD.decode(submit["params"]["plain_proof"].as_str().unwrap()).unwrap();
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(&compressed[..]).read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, vec![0x42; 65536]);
        let mut ack = serde_json::to_vec(&json!({"id":submit["id"],"result":true,"error":null})).unwrap();
        ack.push(b'\n'); s.write_all(&ack).unwrap(); s.flush().unwrap();
    });
    let cancel = AtomicBool::new(false);
    let tcp = TcpStream::connect(("127.0.0.1", ep.port)).unwrap();
    let conn = connect_tls(tcp, &ep, &cancel, cfg, Duration::from_secs(2)).unwrap();
    let mut pool = Pool::authorize(conn, "test-account", "worker", &cancel).unwrap();
    assert!(pool.is_tls());
    assert_eq!(pool.tls_version().as_deref(), Some("TLSv1_3"));
    assert!(pool.tls_cipher_suite().unwrap().contains("TLS13"));
    assert!(pool.gzip);
    assert_eq!(pool.latest.as_ref().unwrap().job_id, "tls-test");
    let (id, stats) = pool.submit("tls-test", &vec![0x42; 65536], 87384).unwrap();
    assert_eq!(stats.proof_compression, "gzip");
    let until = Instant::now() + Duration::from_secs(2);
    while !pool.responses.contains_key(&id) {
        assert!(Instant::now() < until, "TLS share acknowledgement timed out");
        pool.read(Duration::from_millis(20)).unwrap();
    }
    assert_eq!(pool.responses[&id]["result"], true);
    server.join().unwrap();
}

fn rejects_certificate(expired: bool, trusted: bool, host: &str, expected: &str) {
    let key = certificate(expired);
    let cfg = if trusted { client_config(key.cert.der()) } else { tls_config() };
    let (mut ep, server) = local_server(server_config(&key), |s| {
        let mut application_bytes = Vec::new();
        let _ = s.read_to_end(&mut application_bytes);
        application_bytes
    });
    ep.host = host.into();
    let tcp = TcpStream::connect(("127.0.0.1", ep.port)).unwrap();
    let cancel = AtomicBool::new(false);
    let result = connect_tls(tcp, &ep, &cancel, cfg, Duration::from_secs(2))
        .and_then(|conn| Pool::authorize(conn, "must-not-send-this-account", "worker", &cancel));
    let error = format!("{:#}", result.err().expect("invalid certificate accepted"));
    assert!(error.to_lowercase().contains(expected), "unexpected error {error}");
    // The server must not decrypt any authorization bytes on a rejected connection.
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn untrusted_certificate_is_rejected_before_auth() { rejects_certificate(false, false, "localhost", "unknownissuer"); }
#[test]
fn wrong_hostname_is_rejected_before_auth() { rejects_certificate(false, true, "wrong.invalid", "not valid for name"); }
#[test]
fn expired_certificate_is_rejected_before_auth() { rejects_certificate(true, true, "localhost", "expired"); }

#[test]
fn plaintext_peer_cannot_trigger_tls_downgrade_or_authorization() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut buf = [0u8; 8192];
        let n = tcp.read(&mut buf).unwrap();
        assert!(n > 5 && buf[0] == 22, "expected TLS ClientHello, not plaintext auth");
        tcp.write_all(b"{\"id\":1,\"result\":true,\"type\":\"v2\"}\n").unwrap();
        drop(tcp);
        listener.set_nonblocking(true).unwrap();
        let until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < until {
            assert!(listener.accept().is_err(), "unexpected fallback connection");
            thread::sleep(Duration::from_millis(10));
        }
    });
    let endpoint = format!("stratum+ssl://localhost:{port}");
    let result = Pool::connect(&endpoint, "must-not-send-this-account", "worker", &AtomicBool::new(false));
    assert!(result.is_err());
    server.join().unwrap();
}

#[test]
fn handshake_deadline_and_cancellation_are_bounded() {
    for cancelled in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cancel = Arc::new(AtomicBool::new(false));
        let c = cancel.clone();
        let server = thread::spawn(move || {
            let (mut tcp, _) = listener.accept().unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut buf = [0u8; 8192];
            let n = tcp.read(&mut buf).unwrap(); assert!(n > 0 && buf[0] == 22);
            if cancelled { c.store(true, Ordering::SeqCst); }
            thread::sleep(Duration::from_millis(300));
        });
        let ep = Endpoint { host: "localhost".into(), port, tls: true };
        let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let began = Instant::now();
        let result = connect_tls(tcp, &ep, &cancel, tls_config(), Duration::from_millis(100));
        let error = format!("{:#}", result.err().expect("stalled handshake succeeded"));
        assert!(error.contains(if cancelled { "cancelled" } else { "timed out" }), "{error}");
        assert!(began.elapsed() < Duration::from_secs(2));
        server.join().unwrap();
    }
}

#[test]
fn trickling_handshake_cannot_extend_total_deadline() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        tcp.set_write_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut hello = [0u8; 8192];
        assert!(tcp.read(&mut hello).unwrap() > 0);
        // A plausible 16-KiB handshake record, then an incomplete payload trickled
        // faster than the socket timeout. The client's total deadline must still win.
        tcp.write_all(&[22, 3, 3, 0x40, 0]).unwrap();
        for _ in 0..50 {
            if tcp.write_all(&[0]).is_err() { break; }
            thread::sleep(Duration::from_millis(10));
        }
    });
    let ep = Endpoint { host: "localhost".into(), port, tls: true };
    let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let began = Instant::now();
    let result = connect_tls(tcp, &ep, &AtomicBool::new(false), tls_config(), Duration::from_millis(100));
    let error = format!("{:#}", result.err().expect("trickled handshake succeeded"));
    assert!(error.contains("timed out"), "{error}");
    assert!(began.elapsed() < Duration::from_secs(2));
    server.join().unwrap();
}

#[test]
fn tls12_also_validates_and_connects() {
    let key = certificate(false);
    let cfg = client_config(key.cert.der());
    let private = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.key_pair.serialize_der()));
    let server_cfg = Arc::new(rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS12]).unwrap()
        .with_no_client_auth().with_single_cert(vec![key.cert.der().clone()], private).unwrap());
    let (ep, server) = local_server(server_cfg, |s| {
        let mut data = Vec::new(); let _ = s.read_to_end(&mut data); data
    });
    let tcp = TcpStream::connect(("127.0.0.1", ep.port)).unwrap();
    let conn = connect_tls(tcp, &ep, &AtomicBool::new(false), cfg, Duration::from_secs(2)).unwrap();
    match &conn {
        Conn::Tls(s) => assert_eq!(s.conn.protocol_version(), Some(rustls::ProtocolVersion::TLSv1_2)),
        _ => panic!("TLS unexpectedly downgraded to plaintext"),
    }
    drop(conn);
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn explicitly_requested_plain_tcp_remains_compatible() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let auth: Value = serde_json::from_slice(&read_line(&mut tcp).unwrap()).unwrap();
        let mut reply = serde_json::to_vec(&json!({"id":auth["id"],"result":true,"type":"v2"})).unwrap();
        reply.push(b'\n'); reply.extend(serde_json::to_vec(&job_notification()).unwrap()); reply.push(b'\n');
        tcp.write_all(&reply).unwrap();
    });
    let pool = Pool::connect(&format!("stratum+tcp://127.0.0.1:{port}"), "test-account", "worker", &AtomicBool::new(false)).unwrap();
    assert!(!pool.is_tls()); assert!(pool.tls_version().is_none()); assert!(pool.tls_cipher_suite().is_none());
    server.join().unwrap();
}

#[test]
#[ignore = "explicit live Kryptex TLS auth check; set BPM_LIVE_TLS_WALLET; no GPU required"]
fn live_kryptex_tls_auth() {
    let wallet = std::env::var("BPM_LIVE_TLS_WALLET").expect("BPM_LIVE_TLS_WALLET not set");
    let pool = Pool::connect("stratum+ssl://prl-eu.kryptex.network:8048", &wallet, "axiom", &AtomicBool::new(false)).unwrap();
    assert!(pool.is_tls() && pool.gzip && pool.latest.is_some());
    println!("TLS_AUTH={}", json!({"tls":pool.is_tls(),"version":pool.tls_version(),"cipher":pool.tls_cipher_suite(),"gzip":pool.gzip}));
}
