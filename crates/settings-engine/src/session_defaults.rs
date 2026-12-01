//! Session-default application (Phase 8, catalog `connections.*`): the
//! global/protocol/server settings override a profile's `TimeoutConfig`
//! fields at dial sites. Only fields the user explicitly set are
//! overridden; everything else keeps the profile's own value (per-server
//! overrides must never be clobbered by globals).
//!
//! Ranges are enforced by the settings registry on write; a stored value
//! that is corrupt/out-of-range (written outside the engine) falls back to
//! the profile value instead of failing the dial.

use crate::SettingsEngine;
use app_errors::AppResult;
use connection_manager::profile::TimeoutConfig;

/// Merges the effective `connections.*` settings over `base`.
///
/// Overridden fields (when a value resolves at any scope for
/// `profile_id`/`protocol`):
/// - `connections.connect_timeout_ms` → `connect_ms`
/// - `connections.handshake_timeout_ms` → auth/handshake budget (returned
///   via [`EffectiveTimeouts::handshake_ms`], applied by the dial site)
/// - `connections.read_timeout_ms` → `read_ms`
/// - `connections.keepalive_interval_s` → `keepalive_interval_s`
///
/// `write_ms` has no knob and is never touched.
pub fn effective_timeouts(
    settings: &SettingsEngine,
    profile_id: Option<&str>,
    protocol: Option<&str>,
    base: &TimeoutConfig,
) -> AppResult<EffectiveTimeouts> {
    let mut out = EffectiveTimeouts {
        timeouts: base.clone(),
        handshake_ms: None,
    };
    let apply = |settings: &SettingsEngine, id: &str, field: &mut u32| -> AppResult<()> {
        // An override exists ONLY when some row was stored (global/protocol/
        // server); the definition default must NOT clobber the profile value.
        if !settings.has_any_override(id)? {
            return Ok(());
        }
        if let Ok(eff) = settings.get_effective(profile_id, protocol, id) {
            if let Some(v) = eff.value.get("v").and_then(|v| v.as_i64()) {
                *field = v as u32;
            }
        }
        Ok(())
    };
    apply(
        settings,
        "connections.connect_timeout_ms",
        &mut out.timeouts.connect_ms,
    )?;
    apply(
        settings,
        "connections.read_timeout_ms",
        &mut out.timeouts.read_ms,
    )?;
    apply(
        settings,
        "connections.keepalive_interval_s",
        &mut out.timeouts.keepalive_interval_s,
    )?;
    if settings.has_any_override("connections.handshake_timeout_ms")? {
        if let Ok(eff) =
            settings.get_effective(profile_id, protocol, "connections.handshake_timeout_ms")
        {
            if let Some(v) = eff.value.get("v").and_then(|v| v.as_i64()) {
                out.handshake_ms = Some(v as u64);
                out.timeouts.handshake_ms = out.handshake_ms;
            }
        }
    }
    Ok(out)
}

/// Effective session timeouts plus the handshake budget (no profile-level
/// field exists for it, so dial sites consume it separately).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveTimeouts {
    /// Profile timeouts with the overridden fields applied.
    pub timeouts: TimeoutConfig,
    /// Auth/handshake budget in ms (None = no explicit knob set).
    pub handshake_ms: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::def::{Range, Scope, SettingDef, ValueType};
    use crate::ScopeKey;
    use app_db::Db;
    use app_events::EventBus;
    use serde_json::json;

    fn def(id: &str, default: i64, min: f64, max: f64) -> SettingDef {
        SettingDef {
            id: id.into(),
            value_type: ValueType::Int,
            default: json!({"t":"int","v":default}),
            range: Some(Range { min, max }),
            enum_variants: None,
            allowed_scopes: vec![Scope::Global, Scope::Server, Scope::Protocol],
            description: "test".into(),
            keywords: vec![],
            applies: crate::def::ApplicationPoint::NewConnection,
        }
    }

    fn engine() -> SettingsEngine {
        let db = Db::open_in_memory().expect("db");
        let defs = vec![
            def("connections.connect_timeout_ms", 15000, 1000.0, 120000.0),
            def("connections.handshake_timeout_ms", 20000, 1000.0, 120000.0),
            def("connections.read_timeout_ms", 0, 0.0, 3600000.0),
            def("connections.keepalive_interval_s", 30, 0.0, 3600.0),
        ];
        SettingsEngine::new(db, EventBus::new(), defs).expect("engine")
    }

    fn set(settings: &SettingsEngine, id: &str, v: i64) {
        settings
            .set(
                Scope::Global,
                ScopeKey::Profile(String::new()),
                id,
                &json!({"t":"int","v":v}),
            )
            .expect("set");
    }

    #[test]
    fn global_overrides_apply_only_to_set_fields() {
        let s = engine();
        set(&s, "connections.connect_timeout_ms", 1000);
        set(&s, "connections.read_timeout_ms", 5000);
        let base = TimeoutConfig {
            connect_ms: 30000,
            read_ms: 0,
            write_ms: 777,
            keepalive_interval_s: 45,
            handshake_ms: None,
        };
        let eff = effective_timeouts(&s, None, Some("ssh"), &base).expect("effective");
        assert_eq!(eff.timeouts.connect_ms, 1000, "global override wins");
        assert_eq!(eff.timeouts.read_ms, 5000, "global override wins");
        assert_eq!(
            eff.timeouts.keepalive_interval_s, 45,
            "unset keeps profile value"
        );
        assert_eq!(eff.timeouts.write_ms, 777, "no knob for write_ms");
    }

    #[test]
    fn unset_settings_keep_profile_values_untouched() {
        let s = engine();
        let base = TimeoutConfig {
            connect_ms: 4242,
            read_ms: 111,
            write_ms: 222,
            keepalive_interval_s: 333,
            handshake_ms: None,
        };
        let eff = effective_timeouts(&s, Some("p1"), Some("ssh"), &base).expect("effective");
        assert_eq!(eff.timeouts, base, "no settings = identity");
        assert_eq!(eff.handshake_ms, None);
    }

    #[test]
    fn server_scope_override_beats_global() {
        let s = engine();
        set(&s, "connections.connect_timeout_ms", 1000);
        // server_settings FK: the profile row must exist first.
        s.db_ref()
            .lock()
            .execute(
                "INSERT INTO connection_profiles (id, name, host, port, protocol, username, auth_json, transport_json, security_json, timeouts_json, created_at, updated_at)
                 VALUES ('srv-9', 'srv', 'h.example.com', 22, 'ssh', 'u', '{}', '\"Tcp\"', '{}', '{}', 1, 1)",
                [],
            )
            .expect("seed profile row");
        s.set(
            Scope::Server,
            ScopeKey::Profile("srv-9".into()),
            "connections.connect_timeout_ms",
            &json!({"t":"int","v":9000}),
        )
        .expect("server set");
        let base = TimeoutConfig::default();
        let eff = effective_timeouts(&s, Some("srv-9"), Some("ssh"), &base).expect("effective");
        assert_eq!(eff.timeouts.connect_ms, 9000, "server > global");
        // Another profile still sees the global value.
        let other = effective_timeouts(&s, Some("srv-8"), Some("ssh"), &base).expect("effective");
        assert_eq!(other.timeouts.connect_ms, 1000);
    }

    #[test]
    fn corrupt_stored_value_falls_back_to_profile() {
        let s = engine();
        set(&s, "connections.connect_timeout_ms", 1000);
        // Corrupt the stored row directly (outside engine validation).
        let db = s.db_ref();
        db.lock()
            .execute(
                "UPDATE app_settings SET value = 'garbage' WHERE setting_id = 'connections.connect_timeout_ms'",
                [],
            )
            .expect("corrupt");
        let base = TimeoutConfig::default();
        let eff = effective_timeouts(&s, None, Some("ssh"), &base).expect("effective");
        assert_eq!(
            eff.timeouts.connect_ms, base.connect_ms,
            "corrupt row ignored, profile value kept"
        );
    }

    #[test]
    fn handshake_budget_is_returned_separately() {
        let s = engine();
        set(&s, "connections.handshake_timeout_ms", 8000);
        let eff =
            effective_timeouts(&s, None, Some("ssh"), &TimeoutConfig::default()).expect("eff");
        assert_eq!(eff.handshake_ms, Some(8000));
        assert_eq!(eff.timeouts.connect_ms, TimeoutConfig::default().connect_ms);
    }
}
