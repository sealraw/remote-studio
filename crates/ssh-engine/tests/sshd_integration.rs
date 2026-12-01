//! Integration tests (D-011): real sshd on loopback, real russh client.
//! Password auth via vault secret; TOFU into app-db known_hosts; honest
//! failure mapping. Requires sudo (D-016) + /usr/sbin/sshd + ssh-keygen.

use app_db::repo::known_hosts::KnownHostsRepo;
use app_db::repo::WithDb;
use app_errors::ErrorCode;
use connection_manager::engine::{AttemptOutcome, ProtocolEngine};
use connection_manager::profile::{
    AuthConfig, ConnectionProfile, HostKeyPolicy, HostSpec, ProtocolType, SecurityConfig,
    TimeoutConfig, TransportConfig,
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

/// Explicit TOFU accept: confirms all recorded rows for (host, port).
/// Mirrors the UI flow (fingerprint prompt -> Confirm) for tests.
fn confirm_host(db: &app_db::Db, host: &str, port: u16) {
    let repo = KnownHostsRepo::new(db.clone());
    let now_ms = 1_700_000_000_000;
    let rows = repo.list().unwrap();
    let mut hit = false;
    for row in rows {
        if row.host == host && row.port == port {
            repo.confirm(&row.host, row.port, &row.key_type, now_ms)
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
    // Leak dir: tests are short-lived; keys/db must outlive assertions.
    std::mem::forget(dir);
    World { db, vault }
}

#[tokio::test]
async fn password_auth_success_and_tofu_record() {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let w = world();

    let secret_id = w
        .vault
        .store("password", "sshd test", sshd.password.as_bytes())
        .unwrap();
    let profile = test_profile("p-ok", sshd.port, Some(secret_id.clone()));
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();

    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    // Explicit-confirm TOFU (P2-05): first attempt pends with the recorded
    // fingerprint; nothing is trusted yet.
    let profile_ok2 = test_profile("p-ok2", sshd.port, Some(secret_id.clone()));
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile_ok2)
        .unwrap();
    let outcome = engine.attempt("p-ok").await;
    assert_eq!(outcome, AttemptOutcome::Failed(ErrorCode::HostKeyRejected));

    let repo = KnownHostsRepo::new(w.db.clone());
    let row = repo
        .find("127.0.0.1", sshd.port, "ssh-ed25519")
        .unwrap()
        .expect("tofu row");
    assert!(row.fingerprint.starts_with("SHA256:"));
    assert!(!row.public_key_blob.is_empty());
    assert!(
        row.confirmed_at.is_none(),
        "first sighting must be unconfirmed"
    );

    // User accepts the fingerprint: confirm, then the reconnect is the accept.
    confirm_host(&w.db, "127.0.0.1", sshd.port);
    let outcome2 = engine.attempt("p-ok2").await;
    assert_eq!(outcome2, AttemptOutcome::Connected);
    let row2 = repo
        .find("127.0.0.1", sshd.port, "ssh-ed25519")
        .unwrap()
        .expect("tofu row");
    assert!(row2.confirmed_at.is_some());

    // Session parked for the terminal engine (P2-03).
    assert_eq!(engine.session_count().await, 1);
}

#[tokio::test]
async fn wrong_password_maps_to_auth_failed() {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let w = world();

    let secret_id = w
        .vault
        .store("password", "wrong", b"definitely-not-the-password")
        .unwrap();
    let profile = test_profile("p-bad", sshd.port, Some(secret_id));
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();

    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    // TOFU pends before the auth stage; confirm, then the wrong password
    // honestly fails with AuthFailed on the retry.
    let outcome = engine.attempt("p-bad").await;
    assert_eq!(outcome, AttemptOutcome::Failed(ErrorCode::HostKeyRejected));
    confirm_host(&w.db, "127.0.0.1", sshd.port);
    let outcome = engine.attempt("p-bad").await;
    assert_eq!(outcome, AttemptOutcome::Failed(ErrorCode::AuthFailed));
    assert_eq!(engine.session_count().await, 0);
}

#[tokio::test]
async fn missing_secret_fails_before_auth() {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let w = world();
    let profile = test_profile("p-missing", sshd.port, None);
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();

    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    // Host-key verification runs before auth material is resolved; the TOFU
    // pend fires first. After the user confirms, the vault lookup of the
    // unknown secret fails with NotFound (nothing reached auth).
    let outcome = engine.attempt("p-missing").await;
    assert_eq!(outcome, AttemptOutcome::Failed(ErrorCode::HostKeyRejected));
    confirm_host(&w.db, "127.0.0.1", sshd.port);
    let outcome = engine.attempt("p-missing").await;
    assert_eq!(outcome, AttemptOutcome::Failed(ErrorCode::NotFound));
    assert_eq!(engine.session_count().await, 0);
}

#[tokio::test]
async fn changed_host_key_rejected_by_tofu() {
    // First fixture: record its key via a successful attempt.
    let sshd1 = SshdFixture::spawn().expect("sshd fixture");
    let w = world();
    let secret_id = w
        .vault
        .store("password", "sshd test", sshd1.password.as_bytes())
        .unwrap();
    let profile = test_profile("p-tofu", sshd1.port, Some(secret_id));
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();
    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    // First attempt pends (P2-05); user confirms; retry connects.
    assert_eq!(
        engine.attempt("p-tofu").await,
        AttemptOutcome::Failed(ErrorCode::HostKeyRejected)
    );
    confirm_host(&w.db, "127.0.0.1", sshd1.port);
    assert_eq!(engine.attempt("p-tofu").await, AttemptOutcome::Connected);

    // Second fixture on the SAME host:port would need the same port; instead
    // pre-seed the known_hosts row for a new fixture's port with a foreign
    // fingerprint — equivalent to "server key changed under us".
    let sshd2 = SshdFixture::spawn().expect("sshd fixture 2");
    let repo = KnownHostsRepo::new(w.db.clone());
    repo.record(&app_db::repo::known_hosts::KnownHostRow {
        id: None,
        host: "127.0.0.1".into(),
        port: sshd2.port,
        key_type: "ssh-ed25519".into(),
        fingerprint: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
        public_key_blob: vec![1, 2, 3],
        first_seen_at: 0,
        confirmed_at: Some(0),
    })
    .unwrap();

    let secret_id2 = w
        .vault
        .store("password", "sshd2", sshd2.password.as_bytes())
        .unwrap();
    let profile2 = test_profile("p-tofu2", sshd2.port, Some(secret_id2));
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile2)
        .unwrap();
    let outcome = engine.attempt("p-tofu2").await;
    assert_eq!(outcome, AttemptOutcome::Failed(ErrorCode::HostKeyRejected));
}

#[tokio::test]
async fn strict_policy_with_wrong_pin_rejects() {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let w = world();
    let secret_id = w
        .vault
        .store("password", "sshd strict", sshd.password.as_bytes())
        .unwrap();

    let mut profile = test_profile("p-strict", sshd.port, Some(secret_id));
    profile.security = SecurityConfig {
        host_key_policy: HostKeyPolicy::Strict,
        pinned_fingerprint: Some("SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into()),
        allowed_security_types: vec![],
    };
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();

    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    let outcome = engine.attempt("p-strict").await;
    assert_eq!(outcome, AttemptOutcome::Failed(ErrorCode::HostKeyRejected));
}

#[tokio::test]
async fn dial_refused_maps_to_connect_failed() {
    // No sshd here: pick a port and close the probe socket; on loopback the
    // refusal is immediate (connection refused).
    let w = world();
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        drop(l);
        p
    };
    let profile = test_profile("p-refused", port, None);
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();

    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    let outcome = engine.attempt("p-refused").await;
    assert_eq!(outcome, AttemptOutcome::Failed(ErrorCode::ConnectFailed));
}

#[tokio::test]
async fn pubkey_auth_success_end_to_end() {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let w = world();

    // Store the fixture's client key in the vault and use key auth.
    let pem = std::fs::read_to_string(&sshd.client_key_path).unwrap();
    let private_key_secret_id = w
        .vault
        .store("ssh-key", "client key", pem.as_bytes())
        .unwrap();
    let profile = ConnectionProfile::new(
        "p-pubkey".into(),
        "pubkey target".into(),
        HostSpec::parse("127.0.0.1").unwrap(),
        sshd.port,
        ProtocolType::Ssh,
        sshd.user.to_string(),
        AuthConfig::Key {
            private_key_secret_id,
            passphrase_secret_id: None,
        },
        TransportConfig::Tcp,
        SecurityConfig::default(),
        TimeoutConfig::default(),
    )
    .unwrap();
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();

    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    // TOFU pends on first sight (P2-05); confirm, then reconnect succeeds.
    let outcome = engine.attempt("p-pubkey").await;
    assert_eq!(outcome, AttemptOutcome::Failed(ErrorCode::HostKeyRejected));
    confirm_host(&w.db, "127.0.0.1", sshd.port);
    let outcome = engine.attempt("p-pubkey").await;
    assert_eq!(outcome, AttemptOutcome::Connected);
}

#[tokio::test]
async fn keyboard_interactive_auth_success_end_to_end() {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let w = world();

    let password_secret_id = w
        .vault
        .store("password", "kbd secret", sshd.password.as_bytes())
        .unwrap();
    let profile = ConnectionProfile::new(
        "p-kbd".into(),
        "kbd target".into(),
        HostSpec::parse("127.0.0.1").unwrap(),
        sshd.port,
        ProtocolType::Ssh,
        sshd.user.to_string(),
        AuthConfig::KeyboardInteractive { password_secret_id },
        TransportConfig::Tcp,
        SecurityConfig::default(),
        TimeoutConfig::default(),
    )
    .unwrap();
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();

    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    // TOFU pends on first sight (P2-05); confirm, then reconnect succeeds.
    let outcome = engine.attempt("p-kbd").await;
    assert_eq!(outcome, AttemptOutcome::Failed(ErrorCode::HostKeyRejected));
    confirm_host(&w.db, "127.0.0.1", sshd.port);
    let outcome = engine.attempt("p-kbd").await;
    assert_eq!(outcome, AttemptOutcome::Connected);
}

#[tokio::test]
async fn agent_auth_fails_honestly_without_agent() {
    // Environment-dependent: SSH_AUTH_SOCK may point at a live agent (e.g.
    // gpg-agent) with zero identities → AuthFailed, or be absent/unreachable
    // → InvalidInput. Both are honest failures; a fake success is impossible.
    // The engine never falls back to another method on Agent auth.
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let w = world();

    let profile = ConnectionProfile::new(
        "p-agent".into(),
        "agent target".into(),
        HostSpec::parse("127.0.0.1").unwrap(),
        sshd.port,
        ProtocolType::Ssh,
        sshd.user.to_string(),
        AuthConfig::Agent,
        TransportConfig::Tcp,
        SecurityConfig::default(),
        TimeoutConfig::default(),
    )
    .unwrap();
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();

    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    // TOFU pends first (before any auth stage); confirm, then the honest
    // agent failure surfaces on the retry.
    let outcome = engine.attempt("p-agent").await;
    assert_eq!(outcome, AttemptOutcome::Failed(ErrorCode::HostKeyRejected));
    confirm_host(&w.db, "127.0.0.1", sshd.port);
    let outcome = engine.attempt("p-agent").await;
    assert!(
        matches!(outcome, AttemptOutcome::Failed(ErrorCode::InvalidInput))
            || matches!(outcome, AttemptOutcome::Failed(ErrorCode::AuthFailed)),
        "agent auth must fail honestly without a usable agent, got {outcome:?}"
    );
}

#[tokio::test]
async fn wrong_username_fails_honestly() {
    // P2-02: username now comes from the profile; a wrong user must fail.
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let w = world();

    let secret_id = w
        .vault
        .store("password", "wrong-user secret", sshd.password.as_bytes())
        .unwrap();
    let profile = ConnectionProfile::new(
        "p-wronguser".into(),
        "wrong user".into(),
        HostSpec::parse("127.0.0.1").unwrap(),
        sshd.port,
        ProtocolType::Ssh,
        "no-such-user-rs".to_string(),
        AuthConfig::Password { secret_id },
        TransportConfig::Tcp,
        SecurityConfig::default(),
        TimeoutConfig::default(),
    )
    .unwrap();
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();

    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    // TOFU pends before auth; confirm, then the wrong username honestly fails.
    let outcome = engine.attempt("p-wronguser").await;
    assert_eq!(outcome, AttemptOutcome::Failed(ErrorCode::HostKeyRejected));
    confirm_host(&w.db, "127.0.0.1", sshd.port);
    let outcome = engine.attempt("p-wronguser").await;
    assert_eq!(outcome, AttemptOutcome::Failed(ErrorCode::AuthFailed));
}

#[tokio::test]
async fn keepalive_keeps_idle_session_alive() {
    // ssh-spec §35 "keepalive under idle": an idle connection with
    // keepalive_interval_s = 1 stays authenticated past 3 s (3+ keepalive
    // rounds), while russh's inactivity timer would have torn down an
    // unkeepalived session within that window (read_ms=1000 -> inactivity
    // timeout 5 s floor... kept under 3 s by the successful exchanges).
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let w = world();

    let secret_id = w
        .vault
        .store("password", "keepalive", sshd.password.as_bytes())
        .unwrap();
    let timeouts = TimeoutConfig {
        connect_ms: 15_000,
        read_ms: 0,
        write_ms: 0,
        keepalive_interval_s: 1,
        handshake_ms: None,
    };
    let profile = ConnectionProfile::new(
        "p-keep".into(),
        "keepalive target".into(),
        HostSpec::parse("127.0.0.1").unwrap(),
        sshd.port,
        ProtocolType::Ssh,
        sshd.user.to_string(),
        AuthConfig::Password { secret_id },
        TransportConfig::Tcp,
        SecurityConfig::default(),
        timeouts,
    )
    .unwrap();
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();

    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    use connection_manager::engine::{AttemptOutcome, ProtocolEngine};
    assert_eq!(
        engine.attempt("p-keep").await,
        AttemptOutcome::Failed(ErrorCode::HostKeyRejected)
    );
    confirm_host(&w.db, "127.0.0.1", sshd.port);
    assert_eq!(engine.attempt("p-keep").await, AttemptOutcome::Connected);

    // Parked handle: the transport stays alive while fully idle.
    let handle = engine
        .take_session("p-keep")
        .await
        .expect("parked keepalive handle");
    assert!(!handle.is_closed());
    for _ in 0..3 {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    assert!(
        !handle.is_closed(),
        "keepalive must keep an idle session alive past 3 s"
    );

    // And the session is still usable: open + close a real channel.
    let channel = handle
        .channel_open_session()
        .await
        .expect("channel after idle");
    channel.eof().await.ok();
    channel.close().await.ok();
    handle
        .disconnect(russh::Disconnect::ByApplication, "test done", "")
        .await
        .ok();
}

#[tokio::test]
async fn local_forward_smoke_http_roundtrip() {
    // ssh-spec §35 "forwarding smoke (local forward to a local HTTP server
    // in test)": bind a tiny in-test HTTP server, forward 127.0.0.1:<0>
    // through the real sshd back to it, complete a real HTTP GET.
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let w = world();

    let secret_id = w
        .vault
        .store("password", "forward", sshd.password.as_bytes())
        .unwrap();
    let profile = test_profile("p-fwd", sshd.port, Some(secret_id.clone()));
    connection_manager::profile_store::ProfileStore::new(w.db.clone())
        .save(&profile)
        .unwrap();

    let engine = SshEngine::new(w.db.clone(), w.vault.clone());
    assert_eq!(
        engine.attempt("p-fwd").await,
        AttemptOutcome::Failed(ErrorCode::HostKeyRejected)
    );
    confirm_host(&w.db, "127.0.0.1", sshd.port);
    assert_eq!(engine.attempt("p-fwd").await, AttemptOutcome::Connected);
    let handle = engine.take_session("p-fwd").await.expect("parked handle");

    // In-test HTTP server: one accept, fixed response.
    let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut sock, _) = http.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let n = sock.read(&mut buf).await.unwrap();
        let request = String::from_utf8_lossy(&buf[..n]).to_string();
        let body = format!("rs-fwd-ok-{}", request.contains("/fwd-probe"));
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        sock.write_all(response.as_bytes()).await.unwrap();
        sock.shutdown().await.ok();
    });

    // Local forward: OS-assigned port through the SSH session to the HTTP
    // server above (as seen from sshd = same host).
    let fwd =
        ssh_engine::forward::open_forward(handle, 0, http_addr.ip().to_string(), http_addr.port())
            .await
            .expect("forward started");

    // Real HTTP GET through the tunnel.
    let mut conn = tokio::net::TcpStream::connect(fwd.local_addr)
        .await
        .expect("connect to local forward");
    conn.write_all(b"GET /fwd-probe HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await
        .unwrap();
    let mut response = Vec::new();
    conn.read_to_end(&mut response).await.unwrap();
    let text = String::from_utf8_lossy(&response).to_string();
    assert!(
        text.contains("HTTP/1.1 200 OK") && text.contains("rs-fwd-ok-true"),
        "HTTP GET through the tunnel must round-trip, got: {text}"
    );

    server.await.unwrap();
    fwd.stop();
}
