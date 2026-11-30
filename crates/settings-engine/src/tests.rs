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

// ----- P8-01 Settings Center (search / favorites / recent / reset_category /
// export / import) -----

fn secret_def() -> SettingDef {
    SettingDef {
        id: "vault.primary_ref".into(),
        value_type: ValueType::SecretRef,
        default: json!({"t":"secretref","v":"primary"}),
        range: None,
        enum_variants: None,
        allowed_scopes: vec![Scope::Global],
        description: "Primary secret reference".into(),
        keywords: vec!["vault".into()],
        applies: ApplicationPoint::NewConnection,
    }
}

#[test]
fn search_ranks_id_prefix_over_keyword_over_description() {
    let (engine, _bus) = make_engine(vec![font_def(), theme_def(), keepalive_def()]);
    // "font" — id prefix hit.
    let hits = engine.search("font").unwrap();
    assert_eq!(hits[0].id, "terminal.font.size");
    // "theme" — id contains ("general.theme") and keyword matches; id
    // substring outranks pure keyword/description hits.
    let hits = engine.search("theme").unwrap();
    assert_eq!(hits[0].id, "general.theme");
    // "appearance" — keyword-only hit on theme.
    let hits = engine.search("appearance").unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "general.theme");
    // "SSH keepalive" — description hit (case-insensitive substring).
    let hits = engine.search("keepalive interval").unwrap();
    assert_eq!(hits[0].id, "ssh.keepalive_interval_s");
    // Empty query lists everything (registry order).
    let hits = engine.search("").unwrap();
    assert_eq!(hits.len(), 3);
    // No match → empty.
    assert!(engine.search("zzz-nothing").unwrap().is_empty());
}

#[test]
fn recent_changes_track_set_and_reset() {
    let (engine, _bus) = make_engine(vec![font_def(), theme_def()]);
    let ui = app_db::repo::settings_ui::SettingsUiRepo::new(engine_db(&engine).clone());
    assert!(ui.recent(10).unwrap().is_empty());
    engine
        .set(
            Scope::Global,
            ScopeKey::Profile(String::new()),
            "terminal.font.size",
            &json!({"t":"int","v":18}),
        )
        .unwrap();
    assert_eq!(ui.recent(10).unwrap(), vec!["terminal.font.size"]);
    engine
        .reset(
            Scope::Global,
            ScopeKey::Profile(String::new()),
            "terminal.font.size",
        )
        .unwrap();
    assert!(
        ui.recent(10).unwrap().is_empty(),
        "reset drops the recent entry"
    );
    // Server-scope changes are NOT tracked (Settings Center lists globals).
    sample_profile(engine_db(&engine), "prof1");
    engine
        .set(
            Scope::Server,
            ScopeKey::Profile("prof1".into()),
            "terminal.font.size",
            &json!({"t":"int","v":30}),
        )
        .unwrap();
    assert!(ui.recent(10).unwrap().is_empty());
}

#[test]
fn reset_category_clears_only_that_prefix() {
    let (engine, _bus) = make_engine(vec![font_def(), theme_def(), keepalive_def()]);
    engine
        .set(
            Scope::Global,
            ScopeKey::Profile(String::new()),
            "terminal.font.size",
            &json!({"t":"int","v":20}),
        )
        .unwrap();
    engine
        .set(
            Scope::Global,
            ScopeKey::Profile(String::new()),
            "general.theme",
            &json!({"t":"enum","v":"dark"}),
        )
        .unwrap();
    let n = engine.reset_category("terminal").unwrap();
    assert_eq!(n, 1);
    let eff = engine
        .get_effective(None, None, "terminal.font.size")
        .unwrap();
    assert_eq!(
        eff.value,
        json!({"t":"int","v":14}),
        "font reset to default"
    );
    let eff = engine.get_effective(None, None, "general.theme").unwrap();
    assert_eq!(
        eff.value,
        json!({"t":"enum","v":"dark"}),
        "other category untouched"
    );
    // Unknown category → NotFound.
    let err = engine.reset_category("nosuch").unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[test]
fn export_excludes_secret_refs_and_round_trips_through_import() {
    let (engine, _bus) = make_engine(vec![font_def(), theme_def(), secret_def()]);
    engine
        .set(
            Scope::Global,
            ScopeKey::Profile(String::new()),
            "terminal.font.size",
            &json!({"t":"int","v":30}),
        )
        .unwrap();
    engine
        .set(
            Scope::Global,
            ScopeKey::Profile(String::new()),
            "vault.primary_ref",
            &json!({"t":"secretref","v":"other"}),
        )
        .unwrap();
    let doc = engine.export().unwrap();
    let doc_s = serde_json::to_string(&doc).unwrap();
    assert!(doc_s.contains("terminal.font.size"));
    assert!(!doc_s.contains("vault.primary_ref"), "SecretRef excluded");

    // Round-trip: same engine (fresh set → same values).
    engine.reset_category("terminal").unwrap();
    let applied = engine.import(&doc).unwrap();
    assert_eq!(applied, 1);
    let eff = engine
        .get_effective(None, None, "terminal.font.size")
        .unwrap();
    assert_eq!(eff.value, json!({"t":"int","v":30}));
}

#[test]
fn import_rejects_unknown_id_and_secret_ref_and_bad_value() {
    let (engine, _bus) = make_engine(vec![font_def()]);
    // Unknown id.
    let doc = json!({"format":1,"globals":{"nope.size":{"t":"int","v":10}},"servers":{}});
    let err = engine.import(&doc).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    // Out-of-range value → nothing applied.
    let doc =
        json!({"format":1,"globals":{"terminal.font.size":{"t":"int","v":9999}},"servers":{}});
    let err = engine.import(&doc).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let eff = engine
        .get_effective(None, None, "terminal.font.size")
        .unwrap();
    assert_eq!(
        eff.value,
        json!({"t":"int","v":14}),
        "no partial application"
    );
    // SecretRef entry refused even if a later engine version registers it.
    let (engine2, _bus) = make_engine(vec![secret_def()]);
    let doc =
        json!({"format":1,"globals":{"vault.primary_ref":{"t":"secretref","v":"x"}},"servers":{}});
    let err = engine2.import(&doc).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("SecretRef"));
    // Unsupported format.
    let doc = json!({"format":99,"globals":{},"servers":{}});
    let err = engine.import(&doc).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn import_restores_server_rows_for_existing_profiles_only() {
    let (engine, _bus) = make_engine(vec![keepalive_def()]);
    sample_profile(engine_db(&engine), "prof1");
    engine
        .set(
            Scope::Server,
            ScopeKey::Profile("prof1".into()),
            "ssh.keepalive_interval_s",
            &json!({"t":"int","v":77}),
        )
        .unwrap();
    let doc = engine.export().unwrap();
    engine
        .reset(
            Scope::Server,
            ScopeKey::Profile("prof1".into()),
            "ssh.keepalive_interval_s",
        )
        .unwrap();
    let applied = engine.import(&doc).unwrap();
    assert_eq!(applied, 1);
    let eff = engine
        .get_effective(Some("prof1"), None, "ssh.keepalive_interval_s")
        .unwrap();
    assert_eq!(eff.value, json!({"t":"int","v":77}));
    // Import targeting a missing profile fails cleanly.
    let doc = json!({
        "format":1,"globals":{},
        "servers":{"ghost":{"ssh.keepalive_interval_s":{"t":"int","v":10}}}
    });
    let err = engine.import(&doc).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

fn engine_db(engine: &SettingsEngine) -> &Db {
    engine.db_ref()
}
