//! M28 session defaults: the `connections.*` settings must reach real dial
//! sites (terminal connect, monitor, SFTP open, automation exec) and only
//! override fields with an explicit stored row. The consumer-facing surface
//! is `effective_timeouts` applied over a profile's own `TimeoutConfig`.

use app_events::EventBus;
use connection_manager::profile::TimeoutConfig;
use settings_engine::session_defaults::effective_timeouts;
use settings_engine::{Scope, ScopeKey, SettingsEngine};

fn engine() -> SettingsEngine {
    let db = app_db::Db::open_in_memory().expect("db");
    SettingsEngine::new(
        db,
        EventBus::new(),
        remote_studio_core::settings_defs::builtin_defs(),
    )
    .expect("engine")
}

fn engine_with_db(db: app_db::Db) -> SettingsEngine {
    SettingsEngine::new(
        db,
        EventBus::new(),
        remote_studio_core::settings_defs::builtin_defs(),
    )
    .expect("engine")
}
/// Dials resolve timeouts through the runtime profile, so the merged value
/// must equal the profile value when nothing is stored (identity merge).
#[test]
fn merge_is_identity_without_stored_rows() {
    let e = engine();
    let base = TimeoutConfig {
        connect_ms: 4242,
        read_ms: 111,
        write_ms: 222,
        keepalive_interval_s: 333,
        handshake_ms: None,
    };
    let eff = effective_timeouts(&e, Some("p1"), Some("ssh"), &base).expect("effective");
    assert_eq!(eff.timeouts, base);
    assert_eq!(eff.handshake_ms, None);
}

/// A stored global must land in the merged config consumed by dial sites
/// (terminal open, monitor exec, SFTP open, automation exec).
#[test]
fn global_stored_row_changes_merged_timeouts() {
    let e = engine();
    e.set(
        Scope::Global,
        ScopeKey::Profile(String::new()),
        "connections.connect_timeout_ms",
        &serde_json::json!({"t":"int","v":7777}),
    )
    .expect("set global connect timeout");
    let base = TimeoutConfig::default();
    let eff = effective_timeouts(&e, Some("p1"), Some("ssh"), &base).expect("effective");
    assert_eq!(eff.timeouts.connect_ms, 7777);
    assert_eq!(eff.timeouts.write_ms, base.write_ms);
}

/// Server scope beats global (the monitor/sftp merge passes the profile id).
#[test]
fn server_scope_beats_global_in_merge() {
    let db = app_db::Db::open_in_memory().expect("db");
    let e = engine_with_db(db.clone());
    e.set(
        Scope::Global,
        ScopeKey::Profile(String::new()),
        "connections.connect_timeout_ms",
        &serde_json::json!({"t":"int","v":1000}),
    )
    .expect("global");
    // server_settings FK: seed the profile row first.
    db.lock()
        .execute(
            "INSERT INTO connection_profiles (id, name, host, port, protocol, username, auth_json, transport_json, security_json, timeouts_json, created_at, updated_at)
             VALUES ('srv-x', 'srv', 'h', 22, 'ssh', 'u', '{}', '\"Tcp\"', '{}', '{}', 1, 1)",
            [],
        )
        .expect("seed profile");
    e.set(
        Scope::Server,
        ScopeKey::Profile("srv-x".into()),
        "connections.connect_timeout_ms",
        &serde_json::json!({"t":"int","v":9999}),
    )
    .expect("server");
    let eff = effective_timeouts(&e, Some("srv-x"), Some("ssh"), &TimeoutConfig::default())
        .expect("effective");
    assert_eq!(eff.timeouts.connect_ms, 9999);
}

/// The runtime registry carries the four `connections.*` defs so the UI can
/// set them and the dial sites resolve them.
#[test]
fn runtime_registry_contains_connection_defs() {
    let dir = tempfile::tempdir().expect("dir");
    let rt =
        remote_studio_core::runtime::Runtime::init(dir.path().to_str().unwrap()).expect("runtime");
    for id in [
        "connections.connect_timeout_ms",
        "connections.handshake_timeout_ms",
        "connections.read_timeout_ms",
        "connections.keepalive_interval_s",
    ] {
        rt.settings().def(id).expect(id);
    }
}
