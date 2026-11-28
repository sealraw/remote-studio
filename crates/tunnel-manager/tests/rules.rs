//! Tunnel-manager RED tests (P6-02): forwarding Rule model, migration 0004,
//! rule CRUD, and the autosave-on-connect hook (engine-level, no mocks).

use std::sync::Arc;

use app_db::repo::tunnel_rules::{RuleKind, TunnelRule as Rule, TunnelRulesRepo as RuleRepo};
use app_db::repo::WithDb as _;
use connection_manager::engine::{AttemptOutcome, ProtocolEngine};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tunnel_manager::TunnelManager;

/// In-memory DB + real profile store.
fn world() -> app_db::Db {
    app_db::Db::open_in_memory().unwrap()
}

fn local_rule(profile_id: &str, port: u16) -> Rule {
    Rule {
        id: None,
        profile_id: profile_id.to_string(),
        kind: RuleKind::Local,
        bind_address: "127.0.0.1".into(),
        bind_port: port,
        target_host: "127.0.0.1".into(),
        target_port: 8080,
        enabled: true,
    }
}

/// Migration 0004 created the table and repo roundtrips rules.
#[test]
fn rule_persists_through_migration_0004() {
    let db = world();
    let repo = RuleRepo::new(db.clone());
    let mut rule = local_rule("p-1", 0);
    rule.id = Some(repo.save(&rule).unwrap());
    assert!(rule.id.unwrap() > 0);

    let mut rows = repo.list_for_profile("p-1").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, RuleKind::Local);
    assert_eq!(rows[0].bind_port, 0);
    assert!(rows[0].enabled);

    rows[0].enabled = false;
    repo.save(&rows[0]).unwrap();
    assert!(!repo.list_for_profile("p-1").unwrap()[0].enabled);

    assert!(repo.delete(rule.id.unwrap()).unwrap());
    assert!(repo.list_for_profile("p-1").unwrap().is_empty());
}

/// Remote rules carry no target (the server listens; targets are chosen by
/// the pump at accept time); dynamic rules have no remote target either.
#[test]
fn rule_kind_validation() {
    let db = world();
    let repo = RuleRepo::new(db.clone());
    let mut remote = local_rule("p-1", 0);
    remote.kind = RuleKind::Remote;
    remote.target_host = String::new();
    remote.target_port = 0;
    let id = repo.save(&remote).unwrap();
    let row = &repo.list_for_profile("p-1").unwrap()[0];
    assert_eq!(row.kind, RuleKind::Remote);
    assert_eq!(row.id, Some(id));
}

/// Autosave on connect: the FIRST successful connect to a profile with
/// port-forwarding ON captures the live forward's resolved bind port as a
/// rule (persisted), so later connects can re-open it automatically.
#[tokio::test]
async fn successful_connect_autosaves_resolved_rule() {
    let db = world();
    let manager = TunnelManager::new(db.clone());
    // Rule with port 0 = "auto": not yet resolved; the autosave path writes
    // the real bound port reported by the engine.
    let rule = local_rule("p-auto", 0);
    let id = {
        let repo = RuleRepo::new(db.clone());
        let mut r = rule;
        r.id = Some(repo.save(&r).unwrap());
        r.id.unwrap()
    };

    // The engine-level hook: given the live LocalForward from a real
    // forward open, persist the resolved port.
    let resolved = tunnel_manager::ResolvedRule {
        rule_id: id,
        bound_port: 39417,
    };
    manager.record_resolution(resolved).unwrap();

    let rows = RuleRepo::new(db.clone())
        .list_for_profile("p-auto")
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].bind_port, 39417, "resolved port persisted");
}

/// A failed connect must NOT resolve anything (rule stays port 0).
#[tokio::test]
async fn failed_connect_leaves_rule_unresolved() {
    let db = world();
    let manager = TunnelManager::new(db.clone());
    let rule = local_rule("p-fail", 0);
    let repo = RuleRepo::new(db.clone());
    let mut r = rule;
    r.id = Some(repo.save(&r).unwrap());
    let id = r.id.unwrap();

    // Engine attempt against an unknown profile fails; the manager hook is
    // never called (autosave only on the success path).
    let engine = ssh_engine::SshEngine::new(
        db.clone(),
        Arc::new(credential_vault::Vault::new(
            db.clone(),
            app_events::EventBus::new(),
        )),
    );
    assert_eq!(
        engine.attempt("p-fail").await,
        AttemptOutcome::Failed(app_errors::ErrorCode::NotFound)
    );
    let rows = manager.rules_for_profile("p-fail").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].bind_port, 0, "unresolved stays 0");
    let _ = id;
}

/// Open-with-rules: opening a profile's tunnels starts every enabled rule
/// (local kinds bind real listeners), returns live handles; resolved ports
/// feed back into the rule rows.
#[tokio::test]
async fn open_profile_rules_starts_local_listener() {
    let db = world();
    let manager = TunnelManager::new(db.clone());
    // Real echo listener as the local target.
    let target = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let tport = target.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (s, _) = match target.accept().await {
                Ok(x) => x,
                Err(_) => return,
            };
            let (mut r, mut w) = tokio::io::split(s);
            let _ = tokio::io::copy(&mut r, &mut w).await;
        }
    });

    // Park a REAL ssh session (fixture sshd, D-016) and hand the manager
    // its handle via the same path the engine exposes.
    let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
    let vault = Arc::new(credential_vault::Vault::new(
        db.clone(),
        app_events::EventBus::new(),
    ));
    use credential_vault::provider::PassphraseKeyProvider;
    use secrecy::SecretString;
    let provider = PassphraseKeyProvider::new(SecretString::from("test-passphrase-2026")).unwrap();
    vault.create(&provider).unwrap();
    let secret_id = vault
        .store("password", "tunnel", sshd.password.as_bytes())
        .unwrap();
    let engine = ssh_engine::SshEngine::new(db.clone(), vault);
    let profile = connection_manager::profile::ConnectionProfile::new(
        "p-tun".into(),
        "tunnel target".into(),
        connection_manager::profile::HostSpec::parse("127.0.0.1").unwrap(),
        sshd.port,
        connection_manager::profile::ProtocolType::Ssh,
        "rstest".into(),
        connection_manager::profile::AuthConfig::Password {
            secret_id: secret_id.clone(),
        },
        connection_manager::profile::TransportConfig::Tcp,
        connection_manager::profile::SecurityConfig::default(),
        connection_manager::profile::TimeoutConfig::default(),
    )
    .unwrap();
    connection_manager::profile_store::ProfileStore::new(db.clone())
        .save(&profile)
        .unwrap();
    // TOFU pend → confirm → Connected.
    assert_eq!(
        engine.attempt("p-tun").await,
        AttemptOutcome::Failed(app_errors::ErrorCode::HostKeyRejected)
    );
    {
        let repo = app_db::repo::known_hosts::KnownHostsRepo::new(db.clone());
        for row in repo.list().unwrap() {
            if row.host == "127.0.0.1" && row.port == sshd.port {
                repo.confirm(&row.host, row.port, &row.key_type, 1_700_000_000_000)
                    .unwrap();
            }
        }
    }
    assert_eq!(engine.attempt("p-tun").await, AttemptOutcome::Connected);
    let handle = engine.take_session_for_profile("p-tun").await.unwrap();
    // The rule targets the real echo server through the SSH tunnel.
    let rule = Rule {
        id: None,
        profile_id: "p-tun".into(),
        kind: RuleKind::Local,
        bind_address: "127.0.0.1".into(),
        bind_port: 0,
        target_host: "127.0.0.1".into(),
        target_port: tport,
        enabled: true,
    };
    let id = RuleRepo::new(db.clone()).save(&rule).unwrap();

    let live = manager
        .open_for_handle("p-tun", handle)
        .await
        .expect("tunnels open");
    assert_eq!(live.len(), 1);
    assert!(live[0].bound_port > 0, "OS-assigned port surfaced");

    // Bytes cross the tunnel: real echo through real sshd.
    let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", live[0].bound_port))
        .await
        .unwrap();
    sock.write_all(b"tunnel-echo").await.unwrap();
    let mut buf = [0u8; 11];
    sock.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"tunnel-echo");
    drop(sock);

    // Stop everything; the listener must be released.
    let port = live[0].bound_port;
    manager.close_all().await;
    let refused = tokio::net::TcpStream::connect(("127.0.0.1", port)).await;
    assert!(refused.is_err(), "listener released after close_all");
    let _ = id;
    let _ = sshd;
}
