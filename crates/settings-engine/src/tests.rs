//! Engine tests: precedence, scope isolation, validation, events, persistence.

use app_db::Db;
use app_errors::ErrorCode;
use app_events::events::Event;
use app_events::events::SettingsEvent;
use app_events::{Category, EventBus};
use serde_json::json;

use crate::def::{ApplicationPoint, Range, Scope, SettingDef, ValueType};
use app_db::repo::WithDb;

use crate::{ScopeKey, SettingsEngine};

fn now_ms() -> i64 {
    1732600000000
}

fn font_def() -> SettingDef {
    SettingDef {
        id: "terminal.font.size".into(),
        value_type: ValueType::Int,
        default: json!({"t":"int","v":14}),
        range: Some(Range {
            min: 8.0,
            max: 48.0,
        }),
        enum_variants: None,
        allowed_scopes: vec![Scope::Global, Scope::Server],
        description: "Terminal font size".into(),
        keywords: vec!["font".into()],
        applies: ApplicationPoint::Immediate,
    }
}

fn theme_def() -> SettingDef {
    SettingDef {
        id: "general.theme".into(),
        value_type: ValueType::Enum,
        default: json!({"t":"enum","v":"system"}),
        range: None,
        enum_variants: Some(vec!["system".into(), "light".into(), "dark".into()]),
        allowed_scopes: vec![Scope::Global],
        description: "Theme".into(),
        keywords: vec!["theme".into(), "appearance".into()],
        applies: ApplicationPoint::Immediate,
    }
}

fn keepalive_def() -> SettingDef {
    SettingDef {
        id: "ssh.keepalive_interval_s".into(),
        value_type: ValueType::Int,
        default: json!({"t":"int","v":30}),
        range: Some(Range {
            min: 0.0,
            max: 3600.0,
        }),
        enum_variants: None,
        allowed_scopes: vec![Scope::Global, Scope::Protocol, Scope::Server],
        description: "SSH keepalive interval".into(),
        keywords: vec!["ssh".into(), "keepalive".into()],
        applies: ApplicationPoint::NewConnection,
    }
}

fn make_engine(defs: Vec<SettingDef>) -> (SettingsEngine, EventBus) {
    let db = Db::open_in_memory().unwrap();
    let bus = EventBus::new();
    let engine = SettingsEngine::new(db, bus.clone(), defs).unwrap();
    (engine, bus)
}

fn sample_profile(db: &Db, id: &str) {
    app_db::repo::ProfilesRepo::new(db.clone())
        .upsert(&app_db::repo::profiles::ProfileRow {
            id: id.into(),
            name: "t".into(),
            host: "127.0.0.1".into(),
            port: 22,
            protocol: "ssh".into(),
            username: "tester".into(),
            auth_json: "{}".into(),
            transport_json: "{}".into(),
            security_json: "{}".into(),
            timeouts_json: "{}".into(),
            created_at: now_ms(),
            updated_at: now_ms(),
            last_connected_at: None,
        })
        .unwrap();
}

#[test]
fn precedence_server_over_protocol_over_global_default() {
    let (engine, _bus) = make_engine(vec![keepalive_def()]);
    sample_profile(engine_db(&engine), "prof1");

    // default (no stored values anywhere)
    let eff = engine
        .get_effective(Some("prof1"), Some("ssh"), "ssh.keepalive_interval_s")
        .unwrap();
    assert_eq!(eff.value, json!({"t":"int","v":30}));
    assert_eq!(eff.from, Scope::Global);

    // protocol override
    engine
        .set(
            Scope::Protocol,
            ScopeKey::Protocol("ssh".into()),
            "ssh.keepalive_interval_s",
            &json!({"t":"int","v":45}),
        )
        .unwrap();
    let eff = engine
        .get_effective(Some("prof1"), Some("ssh"), "ssh.keepalive_interval_s")
        .unwrap();
    assert_eq!(eff.value, json!({"t":"int","v":45}));
    assert_eq!(eff.from, Scope::Protocol);

    // server override wins
    engine
        .set(
            Scope::Server,
            ScopeKey::Profile("prof1".into()),
            "ssh.keepalive_interval_s",
            &json!({"t":"int","v":60}),
        )
        .unwrap();
    let eff = engine
        .get_effective(Some("prof1"), Some("ssh"), "ssh.keepalive_interval_s")
        .unwrap();
    assert_eq!(eff.value, json!({"t":"int","v":60}));
    assert_eq!(eff.from, Scope::Server);

    // server without override falls back to protocol
    sample_profile(engine_db(&engine), "prof2");
    let eff = engine
        .get_effective(Some("prof2"), Some("ssh"), "ssh.keepalive_interval_s")
        .unwrap();
    assert_eq!(eff.value, json!({"t":"int","v":45}));
    assert_eq!(eff.from, Scope::Protocol);

    // no protocol context: server still wins over global
    let eff = engine
        .get_effective(Some("prof1"), None, "ssh.keepalive_interval_s")
        .unwrap();
    assert_eq!(eff.value, json!({"t":"int","v":60}));
}

#[test]
fn global_write_never_touches_server_rows() {
    let (engine, _bus) = make_engine(vec![keepalive_def()]);
    sample_profile(engine_db(&engine), "prof1");
    engine
        .set(
            Scope::Server,
            ScopeKey::Profile("prof1".into()),
            "ssh.keepalive_interval_s",
            &json!({"t":"int","v":60}),
        )
        .unwrap();
    engine
        .set(
            Scope::Global,
            ScopeKey::Profile(String::new()),
            "ssh.keepalive_interval_s",
            &json!({"t":"int","v":90}),
        )
        .unwrap();
    let eff = engine
        .get_effective(Some("prof1"), None, "ssh.keepalive_interval_s")
        .unwrap();
    assert_eq!(
        eff.value,
        json!({"t":"int","v":60}),
        "server row must survive global write"
    );
}

#[test]
fn scope_permission_enforced() {
    let (engine, _bus) = make_engine(vec![theme_def()]);
    let err = engine
        .set(
            Scope::Server,
            ScopeKey::Profile("x".into()),
            "general.theme",
            &json!({"t":"enum","v":"dark"}),
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn invalid_value_rejected_and_not_persisted() {
    let (engine, _bus) = make_engine(vec![font_def()]);
    let err = engine
        .set(
            Scope::Global,
            ScopeKey::Profile(String::new()),
            "terminal.font.size",
            &json!({"t":"int","v":5000}),
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ProfileInvalid);
    // falls back to default
    let eff = engine
        .get_effective(None, None, "terminal.font.size")
        .unwrap();
    assert_eq!(eff.value, json!({"t":"int","v":14}));
}

#[test]
fn unknown_setting_rejected() {
    let (engine, _bus) = make_engine(vec![font_def()]);
    let err = engine
        .set(
            Scope::Global,
            ScopeKey::Profile(String::new()),
            "nope.size",
            &json!({"t":"int","v":10}),
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert!(engine.get_effective(None, None, "nope.size").is_err());
}

#[test]
fn set_emits_settings_changed_event() {
    let (engine, bus) = make_engine(vec![font_def()]);
    let mut rx = bus.subscribe(&[Category::Settings]);
    engine
        .set(
            Scope::Global,
            ScopeKey::Profile(String::new()),
            "terminal.font.size",
            &json!({"t":"int","v":18}),
        )
        .unwrap();
    let event = loop {
        match rx.try_recv() {
            Some(Ok(ev)) => break ev,
            Some(Err(e)) => panic!("bus error: {e}"),
            None => std::thread::yield_now(),
        }
    };
    match event {
        Event::Settings(SettingsEvent::Changed { id, value }) => {
            assert_eq!(id, "terminal.font.size");
            assert_eq!(value, json!({"t":"int","v":18}));
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn reset_falls_back_to_lower_scope() {
    let (engine, _bus) = make_engine(vec![keepalive_def()]);
    sample_profile(engine_db(&engine), "prof1");
    engine
        .set(
            Scope::Server,
            ScopeKey::Profile("prof1".into()),
            "ssh.keepalive_interval_s",
            &json!({"t":"int","v":60}),
        )
        .unwrap();
    engine
        .set(
            Scope::Protocol,
            ScopeKey::Protocol("ssh".into()),
            "ssh.keepalive_interval_s",
            &json!({"t":"int","v":45}),
        )
        .unwrap();
    let removed = engine
        .reset(
            Scope::Server,
            ScopeKey::Profile("prof1".into()),
            "ssh.keepalive_interval_s",
        )
        .unwrap();
    assert!(removed);
    let eff = engine
        .get_effective(Some("prof1"), Some("ssh"), "ssh.keepalive_interval_s")
        .unwrap();
    assert_eq!(
        eff.value,
        json!({"t":"int","v":45}),
        "falls back to protocol"
    );
    assert_eq!(eff.from, Scope::Protocol);
}

#[test]
fn stored_type_drift_fails_closed() {
    let (engine, _bus) = make_engine(vec![font_def()]);
    engine
        .set(
            Scope::Global,
            ScopeKey::Profile(String::new()),
            "terminal.font.size",
            &json!({"t":"int","v":20}),
        )
        .unwrap();
    // Simulate older-version drift by rewriting the stored row with wrong type.
    let repo = app_db::repo::settings::SettingsRepo::new(engine_db(&engine).clone());
    repo.set_global(&app_db::repo::settings::StoredSetting {
        id: "terminal.font.size".into(),
        value_type: "string".into(), // drifted
        value: "{\"t\":\"string\",\"v\":\"20\"}".into(),
        updated_at: now_ms(),
        category: Some("terminal".into()),
    })
    .unwrap();
    let err = engine
        .get_effective(None, None, "terminal.font.size")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Database);
}

#[test]
fn application_point_queryable() {
    let (engine, _bus) = make_engine(vec![font_def(), keepalive_def()]);
    assert_eq!(
        engine.application_point("terminal.font.size").unwrap(),
        ApplicationPoint::Immediate
    );
    assert_eq!(
        engine
            .application_point("ssh.keepalive_interval_s")
            .unwrap(),
        ApplicationPoint::NewConnection
    );
}

#[test]
fn persistence_survives_engine_restart() {
    // Engine 1 writes; engine 2 over same db file reads.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.db");
    let db1 = Db::open(&path).unwrap();
    let bus = EventBus::new();
    let e1 = SettingsEngine::new(db1, bus.clone(), vec![font_def()]).unwrap();
    e1.set(
        Scope::Global,
        ScopeKey::Profile(String::new()),
        "terminal.font.size",
        &json!({"t":"int","v":22}),
    )
    .unwrap();
    drop(e1);
    let db2 = Db::open(&path).unwrap();
    let e2 = SettingsEngine::new(db2, bus, vec![font_def()]).unwrap();
    let eff = e2.get_effective(None, None, "terminal.font.size").unwrap();
    assert_eq!(eff.value, json!({"t":"int","v":22}));
}

fn engine_db(engine: &SettingsEngine) -> &Db {
    engine.db_ref()
}
