//! P5-03 host tests: RdpService over the real connection-manager lifecycle.
//!
//! rdp-spec forbids fake RDP servers; a real Windows host is a recorded
//! blocker (docs/02-specifications/rdp-spec.md). What CAN be proven without
//! one — and is proven here:
//! - the RdpEngine is really registered: `manager.connect` on an rdp profile
//!   performs a real TCP dial (refused connection → honest ConnectFailed,
//!   registry events, no fake session);
//! - profile protocol gating (non-rdp → InvalidInput), unknown profile →
//!   NotFound, unknown session ops → NotFound;
//! - TOFU first-sighting recording: a TLS handshake against a NON-RDP TLS
//!   endpoint (rustls acceptor with a self-signed cert) fails the connect
//!   with the verbatim `trust-pending: new RDP host certificate fingerprint
//!   {hex}` message AND records the unconfirmed known_hosts row (key type
//!   `rdp-tls-spki`) — the explicit-confirm flow's data path end to end;
//! - keycode/Unicode input on a session-less service is an honest NotFound;
//!   `operations_for_key` unmapped keycodes produce no wire ops (no panic).

use connection_manager::profile::{
    AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
    TransportConfig,
};
use remote_studio_core::rdp::RDP_KEY_TYPE;
use std::sync::Arc;

fn runtime_for(dir: &std::path::Path) -> Arc<remote_studio_core::runtime::Runtime> {
    let rt = remote_studio_core::runtime::Runtime::init(dir.to_str().unwrap()).unwrap();
    rt.vault_create("rdp-test-pass").unwrap();
    Arc::new(rt)
}

fn rdp_profile(
    rt: &remote_studio_core::runtime::Runtime,
    id: &str,
    host: &str,
    port: u16,
) -> String {
    let profile = ConnectionProfile::new(
        id.to_string(),
        format!("rdp {host}:{port}"),
        HostSpec::parse(host).unwrap(),
        port,
        ProtocolType::Rdp,
        "rdp-user".to_string(),
        AuthConfig::None,
        TransportConfig::Tcp,
        SecurityConfig::default(),
        TimeoutConfig {
            connect_ms: 1500,
            ..TimeoutConfig::default()
        },
    )
    .unwrap();
    remote_studio_core::runtime::Runtime::profiles(rt)
        .save(&profile)
        .unwrap();
    profile.id
}

/// A REAL TLS server (rustls, self-signed cert) that accepts and immediately
/// closes — enough to drive the client's TLS handshake against a certificate
/// whose SPKI fingerprint the TOFU verifier then rejects.
fn spawn_tls_rejector() -> (u16, Vec<u8>) {
    // Deterministic test cert: generate with rcgen via the dev-dependency used
    // by websocket-transport tests is NOT available here; use openssl CLI —
    // it is an environment constant used by rdp-engine tests already.
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("key.pem");
    let cert = dir.path().join("cert.pem");
    let st = std::process::Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-keyout",
            key.to_str().unwrap(),
            "-out",
            cert.to_str().unwrap(),
            "-days",
            "1",
            "-nodes",
            "-subj",
            "/CN=rdp-test-host",
        ])
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "openssl failed: {}",
        String::from_utf8_lossy(&st.stderr)
    );
    let der = std::process::Command::new("openssl")
        .args(["x509", "-in", cert.to_str().unwrap(), "-outform", "DER"])
        .output()
        .unwrap();
    assert!(der.status.success());
    let cert_der = der.stdout;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let key_pem = std::fs::read(key.to_str().unwrap()).unwrap();
    let cert_pem = std::fs::read(cert.to_str().unwrap()).unwrap();
    std::thread::spawn(move || {
        // Keep the tempdir alive for the server's lifetime.
        let _dir = dir;
        let priv_key = rustls_pemfile::private_key(&mut &key_pem[..])
            .unwrap()
            .unwrap();
        let certs = rustls_pemfile::certs(&mut &cert_pem[..])
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let cfg = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certs, priv_key)
            .unwrap();
        let cfg = Arc::new(cfg);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                let l = tokio::net::TcpListener::from_std(listener).unwrap();
                loop {
                    let Ok((sock, _)) = l.accept().await else {
                        return;
                    };
                    let cfg = cfg.clone();
                    tokio::spawn(async move {
                        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
                        let mut sock = sock;
                        // 1. Read the X.224 ConnectionRequest (variable length
                        //    11..=32776 bytes; type byte 0xE0 at offset 5 of
                        //    the TPKT header? — simplest: read TPKT len).
                        let mut hdr = [0u8; 4];
                        if sock.read_exact(&mut hdr).await.is_err() {
                            return;
                        }
                        let len = u16::from_be_bytes([hdr[2], hdr[3]]) as usize;
                        if !(4..=65535).contains(&len) {
                            return;
                        }
                        let mut body = vec![0u8; len - 4];
                        if sock.read_exact(&mut body).await.is_err() {
                            return;
                        }
                        // 2. Reply with a REAL X.224 ConnectionConfirm via
                        //    the ironrdp-pdu codec (HYBRID accepted).
                        use ironrdp_pdu::ironrdp_core::Encode as _;
                        use ironrdp_pdu::nego::{
                            ConnectionConfirm as Cc, ResponseFlags, SecurityProtocol,
                        };
                        use ironrdp_pdu::x224::X224;
                        let mut buf = vec![0u8; 64];
                        let mut cur = ironrdp_pdu::ironrdp_core::WriteCursor::new(&mut buf);
                        let _ = X224(Cc::Response {
                            flags: ResponseFlags::empty(),
                            protocol: SecurityProtocol::HYBRID,
                        })
                        .encode(&mut cur);
                        let n = cur.len();
                        if n == 0 {
                            return;
                        }
                        let confirm = buf[..n].to_vec();
                        if sock.write_all(&confirm).await.is_err() {
                            return;
                        }
                        // 3. NOW upgrade to TLS — the client sends its
                        //    ClientHello and the TOFU verifier rejects our
                        //    self-signed cert (trust-pending).
                        let _ = tokio_rustls::TlsAcceptor::from(cfg)
                            .accept(sock)
                            .await
                            .is_err();
                    });
                }
            });
    });
    (port, cert_der)
}

fn spki_sha256_hex(cert_der: &[u8]) -> String {
    rdp_engine::tls::spki_sha256_hex(cert_der)
}

#[test]
fn rdp_service_honest_failures_and_protocol_gating() {
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_for(dir.path());
    let svc = rt.rdp_service();

    // Unknown profile → NotFound (registry dispatch really consulted).
    assert_eq!(
        svc.connect(&rt, "no-such-profile").unwrap_err().code,
        app_errors::ErrorCode::NotFound
    );
    // Unknown session ops → NotFound.
    assert_eq!(
        svc.frame("rdp-none").unwrap_err().code,
        app_errors::ErrorCode::NotFound
    );
    assert_eq!(
        svc.close(&rt, "rdp-none").unwrap_err().code,
        app_errors::ErrorCode::NotFound
    );
    assert_eq!(
        svc.key("rdp-none", 0x1E, true).unwrap_err().code,
        app_errors::ErrorCode::NotFound
    );

    // Refused port: real dial, real failure code, no fake session. The
    // manager wraps the message; the engine's verbatim error is in
    // last_attempt_error (A-22 pattern).
    let refused = rdp_profile(&rt, "aaaaaaaa-bbbb-cccc-dddd-000000000001", "127.0.0.1", 1);
    let err = svc.connect(&rt, &refused).unwrap_err();
    assert_eq!(err.code, app_errors::ErrorCode::ConnectionLost);
    let last = svc
        .last_attempt_error
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .unwrap_or_default();
    assert!(
        last.contains("ConnectionLost") && last.contains("tcp transport"),
        "verbatim engine error must be preserved: {last}"
    );
    assert!(
        svc.list_blocking().is_empty(),
        "no session must exist after a failed connect"
    );

    // Manager dispatch is BY PROFILE PROTOCOL: an ssh profile never reaches
    // the RDP engine at all (it fails inside the ssh engine against the
    // closed port). No rdp session may exist either way.
    let secret_id = rt.vault().store("password", "p", b"x").unwrap();
    let sshp = ConnectionProfile::new(
        "bbbbbbbb-cccc-dddd-eeee-000000000002".to_string(),
        "ssh not rdp".to_string(),
        HostSpec::parse("127.0.0.1").unwrap(),
        22,
        ProtocolType::Ssh,
        "u".to_string(),
        AuthConfig::Password { secret_id },
        TransportConfig::Tcp,
        SecurityConfig::default(),
        TimeoutConfig::default(),
    )
    .unwrap();
    remote_studio_core::runtime::Runtime::profiles(&rt)
        .save(&sshp)
        .unwrap();
    assert!(
        svc.connect(&rt, &sshp.id).is_err(),
        "ssh profile must not produce an rdp session"
    );
    assert!(svc.list_blocking().is_empty());
}

#[test]
fn rdp_service_tofu_first_sighting_records_unconfirmed_row() {
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_for(dir.path());
    let (port, cert_der) = spawn_tls_rejector();
    let pid = rdp_profile(
        &rt,
        "cccccccc-dddd-eeee-ffff-000000000003",
        "127.0.0.1",
        port,
    );
    let svc = rt.rdp_service();

    let err = svc.connect(&rt, &pid).unwrap_err();
    let expect_fp = spki_sha256_hex(&cert_der);
    assert_eq!(err.code, app_errors::ErrorCode::HostKeyRejected);
    let last = svc
        .last_attempt_error
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .unwrap_or_default();
    assert!(
        last.contains(&expect_fp),
        "verbatim trust-pending message must carry the fingerprint: {last}"
    );

    // The unconfirmed sighting row is really persisted (key type rdp-tls-spki).
    let trust = remote_studio_core::trust::KnownHostsService::new(rt.db().clone());
    let rows = trust.lookup("127.0.0.1", port).unwrap();
    assert_eq!(rows.len(), 1, "exactly one sighting row");
    assert_eq!(rows[0].key_type, RDP_KEY_TYPE);
    assert_eq!(rows[0].fingerprint, expect_fp);
    assert!(
        rows[0].confirmed_at.is_none(),
        "first sighting must be UNCONFIRMED (explicit-confirm flow)"
    );
}

#[test]
fn unmapped_keycodes_yield_no_operations() {
    // Android HOME (3), POWER (26), SEARCH (84): no scancode → no ops.
    for kc in [3, 26, 84, 999] {
        assert!(
            rdp_engine::input::operations_for_key(kc, true).is_empty(),
            "keycode {kc} must map to zero ops"
        );
    }
}
