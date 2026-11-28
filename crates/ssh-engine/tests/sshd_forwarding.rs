//! Phase 6 / P6-01 extended forwarding (ssh-spec §Forwarding):
//! dynamic SOCKS5 (-D), remote -R over the real sshd, jump chain (-J)
//! hop-by-hop. All evidence real: the fixture sshd is a genuine OpenSSH
//! server (D-011/D-016); no mock client or mock server code paths.

use app_db::repo::WithDb as _;
use app_errors::ErrorCode;
use connection_manager::profile::{
    AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
    TransportConfig,
};
use credential_vault::provider::PassphraseKeyProvider;
use credential_vault::Vault;
use secrecy::SecretString;
use ssh_engine::{SshEngine, SshdFixture};
use std::sync::Arc;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

fn test_profile(id: &str, port: u16, password_secret: Option<String>) -> ConnectionProfile {
    ConnectionProfile::new(
        id.to_string(),
        "sshd loopback".to_string(),
        HostSpec::parse("127.0.0.1").unwrap(),
        port,
        ProtocolType::Ssh,
        "rstest".to_string(),
        match password_secret {
            Some(s) => AuthConfig::Password { secret_id: s },
            None => AuthConfig::Password {
                secret_id: "missing".into(),
            },
        },
        TransportConfig::Tcp,
        SecurityConfig::default(),
        TimeoutConfig::default(),
    )
    .unwrap()
}

/// Explicit TOFU accept, mirroring the P2-05 UI flow in sshd_integration.rs.
fn confirm_host(db: &app_db::Db, host: &str, port: u16) {
    let repo = app_db::repo::known_hosts::KnownHostsRepo::new(db.clone());
    let rows = repo.list().unwrap();
    let mut hit = false;
    for row in rows {
        if row.host == host && row.port == port {
            repo.confirm(&row.host, row.port, &row.key_type, 1_700_000_000_000)
                .unwrap();
            hit = true;
        }
    }
    assert!(hit, "no known-host row to confirm for {host}:{port}");
}

struct World {
    db: app_db::Db,
    vault: Arc<Vault>,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let db = app_db::Db::open(dir.path().join("ws.db")).unwrap();
    let vault = Arc::new(Vault::new(db.clone(), app_events::EventBus::new()));
    let provider = PassphraseKeyProvider::new(SecretString::from("test-passphrase-2026")).unwrap();
    vault.create(&provider).unwrap();
    std::mem::forget(dir);
    World { db, vault }
}

/// Connects a profile through the engine with explicit TOFU accept and
/// returns the parked russh handle.
async fn connect_parked(engine: &SshEngine, w: &World, id: &str, sshd: &SshdFixture, secret: &str) {
    let profile = test_profile(id, sshd.port, Some(secret.to_string()));
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();
    use connection_manager::engine::{AttemptOutcome, ProtocolEngine};
    assert_eq!(
        engine.attempt(id).await,
        AttemptOutcome::Failed(ErrorCode::HostKeyRejected)
    );
    confirm_host(&w.db, "127.0.0.1", sshd.port);
    assert_eq!(engine.attempt(id).await, AttemptOutcome::Connected);
}

/// One-accept in-test TCP echo server (protocol peer, not a mock of our
/// client code): echoes everything back, closes on client EOF.
async fn spawn_echo() -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = match listener.accept().await {
                Ok(x) => x,
                Err(_) => return,
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                loop {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => {
                            if sock.write_all(&buf[..n]).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            });
        }
    });
    addr
}

// ---------------------------------------------------------------------------
// Dynamic SOCKS5 (-D)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn socks5_connect_roundtrips_via_sshd() {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let w = world();
    let secret_id = w
        .vault
        .store("password", "socks", sshd.password.as_bytes())
        .unwrap();
    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    connect_parked(&engine, &w, "p-socks", &sshd, &secret_id).await;
    let handle = engine.take_session("p-socks").await.expect("parked handle");

    let echo = spawn_echo().await;
    let marker = b"rs-socks5-probe-42";

    let fwd = ssh_engine::forward::open_dynamic_forward(handle, 0)
        .await
        .expect("socks5 listener");

    // SOCKS5 client: greeting NO_AUTH, expect choice NO_AUTH, CONNECT,
    // expect success reply, then a real byte round-trip through the tunnel.
    let mut sock = tokio::net::TcpStream::connect(fwd.local_addr)
        .await
        .unwrap();
    sock.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
    let mut hdr = [0u8; 2];
    sock.read_exact(&mut hdr).await.unwrap();
    assert_eq!(hdr, [0x05, 0x00], "server must choose NO_AUTH");

    let mut req = vec![0x05, 0x01, 0x00, 0x01];
    match echo.ip() {
        std::net::IpAddr::V4(v4) => req.extend_from_slice(&v4.octets()),
        _ => panic!("echo fixture must bind ipv4"),
    }
    req.extend_from_slice(&echo.port().to_be_bytes());
    sock.write_all(&req).await.unwrap();
    let mut rep = [0u8; 10];
    sock.read_exact(&mut rep).await.unwrap();
    assert_eq!(rep[0], 0x05, "reply version");
    assert_eq!(rep[1], 0x00, "reply success");
    assert_eq!(rep[3], 0x01, "reply BIND.ADDR.TYPE ipv4");

    sock.write_all(marker).await.unwrap();
    let mut echoed = vec![0u8; marker.len()];
    sock.read_exact(&mut echoed).await.unwrap();
    assert_eq!(echoed, marker, "payload must round-trip through sshd");

    fwd.stop();
}

#[tokio::test]
async fn socks5_rejects_auth_methods_and_unsupported_commands() {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let w = world();
    let secret_id = w
        .vault
        .store("password", "socks2", sshd.password.as_bytes())
        .unwrap();
    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    connect_parked(&engine, &w, "p-socks2", &sshd, &secret_id).await;
    let handle = engine
        .take_session("p-socks2")
        .await
        .expect("parked handle");
    let fwd = ssh_engine::forward::open_dynamic_forward(handle, 0)
        .await
        .expect("socks5 listener");

    // (a) Client offers only username/password auth → server must pick none.
    let mut sock = tokio::net::TcpStream::connect(fwd.local_addr)
        .await
        .unwrap();
    sock.write_all(&[0x05, 0x01, 0x02]).await.unwrap();
    let mut hdr = [0u8; 2];
    sock.read_exact(&mut hdr).await.unwrap();
    assert_eq!(hdr, [0x05, 0xFF], "no acceptable methods → 0xFF");

    // (b) Valid greeting, then BIND → reply command-not-supported.
    // Fresh connection: after 0xFF the server closed (a) (RFC 1928).
    let mut sock = tokio::net::TcpStream::connect(fwd.local_addr)
        .await
        .unwrap();
    sock.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
    let mut hdr = [0u8; 2];
    sock.read_exact(&mut hdr).await.unwrap();
    assert_eq!(hdr, [0x05, 0x00]);
    // BIND with a dummy ipv4 target.
    let mut bind = vec![0x05, 0x02, 0x00, 0x01];
    bind.extend_from_slice(&[127, 0, 0, 1]);
    bind.extend_from_slice(&8080u16.to_be_bytes());
    sock.write_all(&bind).await.unwrap();
    let mut rep = [0u8; 4];
    sock.read_exact(&mut rep).await.unwrap();
    assert_eq!(rep[1], 0x07, "command not supported");

    // (c) Malformed greeting (version 4) → connection closed, no reply.
    let mut sock4 = tokio::net::TcpStream::connect(fwd.local_addr)
        .await
        .unwrap();
    sock4.write_all(&[0x04, 0x01, 0x00]).await.unwrap();
    let mut got = vec![0u8; 1];
    let n = sock4.read(&mut got).await.unwrap_or(0);
    assert_eq!(n, 0, "bad version must close the connection");

    fwd.stop();
}

// ---------------------------------------------------------------------------
// Remote forward (-R)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn remote_forward_roundtrip_then_cancel_stops_accepting() {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let w = world();
    let secret_id = w
        .vault
        .store("password", "rfwd", sshd.password.as_bytes())
        .unwrap();
    let _engine = SshEngine::new(w.db.clone(), w.vault.clone());
    // open_remote_forward dials its own fresh session; the parked engine
    // below only drives the cancel check.

    // In-test HTTP server (same pattern as the P2-06 local-forward smoke):
    // real protocol peer answering one request per connection.
    let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http.local_addr().unwrap();
    let server = tokio::spawn(async move {
        loop {
            let (mut sock, _) = match http.accept().await {
                Ok(x) => x,
                Err(_) => return,
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let body = format!(
                    "rs-rfwd-ok-{}",
                    String::from_utf8_lossy(&buf[..n]).contains("/rfwd-probe")
                );
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(response.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    // -R 0:echo → the server assigns the real listening port. Fresh dial
    // with the forwarded-tcpip queue armed (profile "p-rfwd").
    let profile = test_profile("p-rfwd", sshd.port, Some(secret_id.clone()));
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();
    let mut remote = match ssh_engine::forward::open_remote_forward(
        &profile,
        w.db.clone(),
        w.vault.clone(),
        "127.0.0.1",
        0,
    )
    .await
    {
        Ok(r) => r,
        Err(e) if e.code == ErrorCode::HostKeyRejected => {
            confirm_host(&w.db, "127.0.0.1", sshd.port);
            ssh_engine::forward::open_remote_forward(
                &profile,
                w.db.clone(),
                w.vault.clone(),
                "127.0.0.1",
                0,
            )
            .await
            .expect("tcpip_forward accepted after TOFU confirm")
        }
        Err(e) => panic!("unexpected open_remote_forward error: {e:?}"),
    };
    let port = remote.bound_port;
    assert!(port > 0, "sshd must report the bound port");
    assert!(remote.bound_address.contains("127.0.0.1"));
    // Pump accepted forwarded-tcpip channels to the local HTTP server.
    let _pump = remote.spawn_pump(http_addr.ip().to_string(), http_addr.port());

    // Drive the tunnel from the server side: a second SSH session (the
    // client of the remote forward) connects to sshd and opens a
    // direct-tcpip channel to the bound remote port.
    let secret_id2 = w
        .vault
        .store("password", "rfwd-client", sshd.password.as_bytes())
        .unwrap();
    let engine2 = SshEngine::new(w.db.clone(), w.vault.clone());
    // Host was already TOFU-confirmed above (shared known_hosts db), so a
    // plain dial connects on the first attempt.
    let profile2 = test_profile("p-rfwd2", sshd.port, Some(secret_id2.clone()));
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile2)
        .unwrap();
    use connection_manager::engine::{AttemptOutcome, ProtocolEngine};
    assert_eq!(engine2.attempt("p-rfwd2").await, AttemptOutcome::Connected);
    let handle2 = engine2
        .take_session("p-rfwd2")
        .await
        .expect("parked handle 2");

    let channel = handle2
        .channel_open_direct_tcpip("127.0.0.1", port as u32, "127.0.0.1", 50000u32)
        .await
        .expect("channel into remote forward");
    let mut stream = channel.into_stream();
    stream
        .write_all(b"GET /rfwd-probe HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let text = String::from_utf8_lossy(&response).to_string();
    assert!(
        text.contains("HTTP/1.1 200 OK") && text.contains("rs-rfwd-ok-true"),
        "HTTP GET must cross the remote forward to the local HTTP server, got: {text}"
    );
    drop(stream);

    // Cancel via the owning handle (real cancel-tcpip-forward wire message);
    // afterwards the server must refuse new connections to that port.
    remote.stop().await;

    // After cancel, new connections to the bound port must be refused.
    let refused = tokio::net::TcpStream::connect(("127.0.0.1", port)).await;
    assert!(
        refused.is_err(),
        "remote forward must stop listening after cancel"
    );
    server.abort();
}

// ---------------------------------------------------------------------------
// Jump chain multi-hop (-J)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn jump_chain_reaches_target_through_two_hops() {
    let (first, second) = (SshdFixture::spawn().unwrap(), SshdFixture::spawn().unwrap());
    let w = world();
    let engine = SshEngine::new(w.db.clone(), w.vault.clone());

    let s1 = w
        .vault
        .store("password", "j1", first.password.as_bytes())
        .unwrap();
    let s2 = w
        .vault
        .store("password", "j2", second.password.as_bytes())
        .unwrap();
    for (n, f, s) in [("h1", &first, &s1), ("h2", &second, &s2)] {
        let p = test_profile(n, f.port, Some(s.clone()));
        connection_manager::profile_store::ProfileStore::new(w.db.clone())
            .save(&p)
            .unwrap();
    }

    // TOFU confirm for hop 1 before the chain dial (hop 2's first sighting
    // arrives through the tunnel and must pend exactly like a direct dial).
    connect_parked(&engine, &w, "h1-probe", &first, &s1).await;

    let secret_id = w
        .vault
        .store("password", "jt", second.password.as_bytes())
        .unwrap();
    let profile = test_profile("p-target", second.port, Some(secret_id.clone()));
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();

    // The first chain dial pends on hop 2: its host key is first seen THROUGH
    // hop 1's tunnel and must behave exactly like a direct dial (D-021 per
    // hop). Confirm, then the second run is the real accept.
    let first_try = ssh_engine::jump::connect_via_chain(
        &w.db,
        &w.vault,
        "p-target",
        &["h1".to_string(), "h2".to_string()],
    )
    .await;
    assert!(
        matches!(
            first_try.as_ref().err().map(|e| &e.code),
            Some(ErrorCode::HostKeyRejected)
        ),
        "hop-2 TOFU first sighting must pend the chain, got {:?}",
        first_try.as_ref().err()
    );
    confirm_host(&w.db, "127.0.0.1", second.port);

    // Two-hop chain h1 → h2 (target = the second sshd, a real TCP service).
    let handle = ssh_engine::jump::connect_via_chain(
        &w.db,
        &w.vault,
        "p-target",
        &["h1".to_string(), "h2".to_string()],
    )
    .await
    .expect("two-hop chain connects");

    // Real evidence the handle is a live SSH session on the target: exec a
    // command only the target sshd can answer.
    let channel = handle
        .channel_open_session()
        .await
        .expect("session channel");
    channel.exec(true, "echo rs-jump-$((21*2))").await.unwrap();
    let mut out = Vec::new();
    let mut stream = channel.into_stream();
    stream.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).to_string();
    assert!(
        text.contains("rs-jump-42"),
        "target must answer exec through the chain, got: {text}"
    );
}
