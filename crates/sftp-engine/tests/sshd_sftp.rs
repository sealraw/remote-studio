//! Integration tests (D-011): real sshd SFTP subsystem on loopback.
//! Proves P3-01: real handshake over a real russh session, real operations,
//! honest status-code mapping. Requires sudo (D-016) + /usr/sbin/sshd.

use app_db::repo::known_hosts::KnownHostsRepo;
use app_db::repo::WithDb;
use app_errors::ErrorCode;
use connection_manager::profile::{
    AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
    TransportConfig,
};
use credential_vault::provider::PassphraseKeyProvider;
use credential_vault::Vault;
use secrecy::SecretString;
use sftp_engine::SftpEngine;
use ssh_engine::SshdFixture;
use std::sync::Arc;

fn sftp_profile(id: &str, port: u16, secret_id: String) -> ConnectionProfile {
    ConnectionProfile::new(
        id.to_string(),
        "sftp loopback".to_string(),
        HostSpec::parse("127.0.0.1").unwrap(),
        port,
        ProtocolType::Ssh,
        "rstest".to_string(),
        AuthConfig::Password { secret_id },
        TransportConfig::Tcp,
        SecurityConfig::default(),
        TimeoutConfig::default(),
    )
    .unwrap()
}

fn world() -> (app_db::Db, Arc<Vault>) {
    let dir = tempfile::tempdir().unwrap();
    let db = app_db::Db::open(dir.path().join("ws.db")).unwrap();
    let vault = Arc::new(Vault::new(db.clone(), app_events::EventBus::new()));
    let provider = PassphraseKeyProvider::new(SecretString::from("test-passphrase-2026")).unwrap();
    vault.create(&provider).unwrap();
    // Leak dir: tests are short-lived; keys/db must outlive assertions.
    std::mem::forget(dir);
    (db, vault)
}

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

#[tokio::test]
async fn sftp_handshake_and_roundtrip_over_real_sshd() {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let (db, vault) = world();

    let secret_id = vault
        .store("password", "sftp test", sshd.password.as_bytes())
        .unwrap();
    let profile = sftp_profile("p-sftp", sshd.port, secret_id);

    let engine = SftpEngine::new();
    // First dial pends on TOFU (unconfirmed host) — honest failure, then
    // explicit confirm (the UI flow) and reopen.
    let err = engine.open(&profile, db.clone(), vault.clone()).await;
    let e = err.err().expect("first open must pend on TOFU");
    assert_eq!(e.code, ErrorCode::HostKeyRejected);

    confirm_host(&db, "127.0.0.1", sshd.port);
    let h = engine
        .open(&profile, db.clone(), vault.clone())
        .await
        .expect("sftp open after confirm");

    // Real handshake: server reports the sftp protocol version.
    // canonicalize(".") runs a real realpath round-trip.
    let cwd = h.canonicalize(".").await.expect("canonicalize");
    assert!(cwd.starts_with("/"), "server-rooted absolute path: {cwd}");

    // Real file round-trip through the protocol session.
    let remote = format!("{}/rs-sftp-roundtrip.txt", cwd);
    let payload = b"remote-studio sftp payload \xe2\x9c\x93 utf8";
    use russh_sftp::protocol::OpenFlags;
    let mut file = h
        .session()
        .open_with_flags(
            &remote,
            OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
        )
        .await
        .expect("sftp open create");
    tokio::io::AsyncWriteExt::write_all(&mut file, payload)
        .await
        .expect("sftp write");
    file.close().await.expect("sftp close file");
    let read_back = h.session().read(&remote).await.expect("sftp read");
    assert_eq!(read_back, payload, "byte-exact round-trip");

    // stat reflects the real size.
    let md = h.session().metadata(&remote).await.expect("stat");
    assert_eq!(md.len(), payload.len() as u64);

    engine.close("p-sftp").await.expect("close");
    // After close, get() finds nothing.
    assert!(engine.get("p-sftp").await.is_none());
}

#[tokio::test]
async fn sftp_permission_denied_maps_to_typed_error() {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let (db, vault) = world();

    let secret_id = vault
        .store("password", "sftp perm", sshd.password.as_bytes())
        .unwrap();
    let profile = sftp_profile("p-perm", sshd.port, secret_id);

    let engine = SftpEngine::new();
    let _ = engine.open(&profile, db.clone(), vault.clone()).await.err();
    confirm_host(&db, "127.0.0.1", sshd.port);
    let h = engine
        .open(&profile, db.clone(), vault.clone())
        .await
        .expect("sftp open");

    // Read a root-only file as rstest: real server-side PermissionDenied.
    let err = h.session().read("/root/.bash_history").await.err();
    let e = err.expect("reading /root/.bash_history must fail as rstest");
    let mapped = sftp_engine::map_status("read /root/.bash_history".to_string())(e);
    assert_eq!(
        mapped.code,
        ErrorCode::PermissionDenied,
        "server status must map honestly, got: {}",
        mapped.message
    );
    assert!(
        mapped.message.contains("read /root/.bash_history"),
        "server context preserved: {}",
        mapped.message
    );
}
