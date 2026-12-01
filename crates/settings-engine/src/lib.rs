//! Settings engine: registry + precedence resolution + persistence + events.
//!
//! Precedence (normative, spec §14.1): server override > protocol profile >
//! global default. Server rows are written only by explicit server-scope sets.
//! Writes are validated against the registry, persisted via app-db, and emit
//! `SettingsEvent::Changed`.

pub mod def;
pub mod registry;
pub mod session_defaults;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use app_db::repo::settings::{SettingsRepo, StoredSetting};
use app_db::{repo::WithDb, Db};
use app_errors::{AppError, AppResult, ErrorCode, FieldError};
use app_events::events::{Event, SettingsEvent};
use app_events::EventBus;
pub use def::{ApplicationPoint, Effective, Range, Scope, SettingDef, ValueType};
use registry::Registry;
use serde_json::Value as Json;

/// Scope key for protocol/server writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeKey {
    /// Profile id for `Scope::Server`.
    Profile(String),
    /// Protocol tag for `Scope::Protocol`.
    Protocol(String),
}

/// Engine handle. Clone cheaply.
#[derive(Clone)]
pub struct SettingsEngine {
    db: Db,
    registry: Registry,
    bus: EventBus,
    cache: Arc<Mutex<HashMap<String, Json>>>,
}

impl SettingsEngine {
    /// Creates an engine over `db`, publishing change events to `bus`.
    /// Registers `defs` (validated; duplicates and invalid shapes are errors).
    pub fn new(db: Db, bus: EventBus, defs: Vec<SettingDef>) -> AppResult<Self> {
        let registry = Registry::new(defs)?;
        Ok(Self {
            db,
            registry,
            bus,
            cache: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    fn repo(&self) -> SettingsRepo {
        SettingsRepo::new(self.db.clone())
    }

    fn ui_repo(&self) -> app_db::repo::settings_ui::SettingsUiRepo {
        app_db::repo::settings_ui::SettingsUiRepo::new(self.db.clone())
    }

    /// Registry-backed definition lookup.
    pub fn def(&self, id: &str) -> AppResult<&SettingDef> {
        self.registry.def(id)
    }

    /// Whether ANY stored row (server, protocol, or global) exists for `id`.
    /// Consumers that must distinguish "explicit user override" from the
    /// definition default (e.g. session defaults applied over a profile's
    /// own `TimeoutConfig`) probe this before applying a value.
    pub fn has_any_override(&self, id: &str) -> AppResult<bool> {
        self.registry.def(id)?;
        let repo = self.repo();
        if !repo.list_global()?.iter().any(|s| s.id == id) {
            let server_hit = repo.list_server()?.iter().any(|(_, s)| s.id == id);
            if !server_hit {
                let proto_hit = repo.list_protocol_maps()?.iter().any(|(_, map)| {
                    serde_json::from_str::<HashMap<String, Json>>(map)
                        .map(|m| m.contains_key(id))
                        .unwrap_or(false)
                });
                if !proto_hit {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Resolves the effective value for a setting, honoring scope precedence:
    /// server > protocol > global (stored or definition default).
    pub fn get_effective(
        &self,
        profile_id: Option<&str>,
        protocol: Option<&str>,
        id: &str,
    ) -> AppResult<Effective> {
        self.registry.def(id)?; // unknown id -> NotFound
        let repo = self.repo();
        // 1. server override (only rows explicitly written for this profile)
        if let Some(pid) = profile_id {
            if let Some(stored) = repo.get_server(pid, id)? {
                let value = self.checked_value(id, &stored)?;
                return Ok(Effective {
                    id: id.into(),
                    value,
                    from: Scope::Server,
                });
            }
        }
        // 2. protocol profile map
        if let Some(proto) = protocol {
            if let Some(map_json) = repo.get_protocol_map(proto)? {
                let map: HashMap<String, Json> =
                    serde_json::from_str(&map_json).map_err(corrupt_map)?;
                if let Some(v) = map.get(id) {
                    let raw_stored = StoredSetting {
                        id: id.into(),
                        value_type: self.registry.def(id)?.value_type.tag().into(),
                        value: serde_json::to_string(v).expect("json serialize"),
                        updated_at: 0,
                        category: None,
                    };
                    let value = self.checked_value(id, &raw_stored)?;
                    return Ok(Effective {
                        id: id.into(),
                        value,
                        from: Scope::Protocol,
                    });
                }
            }
        }
        // 3. global stored value
        if let Some(stored) = repo.get_global(id)? {
            let value = self.checked_value(id, &stored)?;
            return Ok(Effective {
                id: id.into(),
                value,
                from: Scope::Global,
            });
        }
        // 4. definition default
        Ok(Effective {
            id: id.into(),
            value: self.registry.def(id)?.default.clone(),
            from: Scope::Global,
        })
    }

    /// Reads every registered setting's effective value (defaults included).
    pub fn get_all_effective(
        &self,
        profile_id: Option<&str>,
        protocol: Option<&str>,
    ) -> AppResult<Vec<Effective>> {
        self.registry
            .ids()
            .into_iter()
            .map(|id| self.get_effective(profile_id, protocol, &id))
            .collect()
    }

    /// Writes a value at `scope`. Validation against the registry is mandatory;
    /// scope permission is enforced. Server writes touch only that server row
    /// (global writes never modify server rows — spec §14.1).
    pub fn set(&self, scope: Scope, key: ScopeKey, id: &str, value: &Json) -> AppResult<()> {
        let def = self.registry.def(id)?;
        if !def.allowed_scopes.contains(&scope) {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                format!(
                    "setting {id} does not allow {} scope overrides",
                    scope.tag()
                ),
            ));
        }
        let normalized = def.validate_value(value)?;
        let repo = self.repo();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let stored = StoredSetting {
            id: id.into(),
            value_type: def.value_type.tag().into(),
            value: serde_json::to_string(&normalized).expect("json serialize"),
            updated_at: now_ms,
            // app_settings.category is NOT NULL; derive it from the setting's
            // first id segment (terminal.font.size -> "terminal").
            category: Some(category_of(id)),
        };
        match (scope, &key) {
            (Scope::Global, _) => {
                repo.set_global(&stored)?;
            }
            (Scope::Server, ScopeKey::Profile(pid)) => {
                repo.set_server(pid, &stored)?;
            }
            (Scope::Server, _) => return Err(scope_key_error("server")),
            (Scope::Protocol, ScopeKey::Protocol(proto)) => {
                let mut map: HashMap<String, Json> = repo
                    .get_protocol_map(proto)?
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default();
                map.insert(id.into(), normalized.clone());
                repo.set_protocol_map(
                    proto,
                    &serde_json::to_string(&map).expect("json serialize"),
                )?;
            }
            (Scope::Protocol, _) => return Err(scope_key_error("protocol")),
        }
        self.cache_invalidate(id);
        self.emit_changed(id, &normalized);
        // UI recent-changes tracking (Global scope only — the Settings
        // Center list is global-scope; server rows keep their own path).
        if scope == Scope::Global {
            self.ui_repo().recent_record(id, now_ms)?;
        }
        Ok(())
    }

    pub fn reset(&self, scope: Scope, key: ScopeKey, id: &str) -> AppResult<bool> {
        self.registry.def(id)?;
        let repo = self.repo();
        let removed = match (scope, &key) {
            (Scope::Global, _) => repo.delete_global(id)?,
            (Scope::Server, ScopeKey::Profile(pid)) => repo.delete_server(pid, id)?,
            (Scope::Server, _) => return Err(scope_key_error("server")),
            (Scope::Protocol, ScopeKey::Protocol(proto)) => {
                let mut map: HashMap<String, Json> = repo
                    .get_protocol_map(proto)?
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default();
                let existed = map.remove(id).is_some();
                repo.set_protocol_map(
                    proto,
                    &serde_json::to_string(&map).expect("json serialize"),
                )?;
                existed
            }
            (Scope::Protocol, _) => return Err(scope_key_error("protocol")),
        };
        if removed {
            self.cache_invalidate(id);
            // Emit the now-effective value so Immediate consumers re-read.
            let eff = self.get_effective(None, None, id)?;
            self.emit_changed(id, &eff.value);
            if scope == Scope::Global {
                self.ui_repo().recent_remove(id)?;
            }
        }
        Ok(removed)
    }

    /// Resets every stored global value (server rows untouched).
    pub fn reset_all_global(&self) -> AppResult<usize> {
        let n = self.repo().delete_all_global()?;
        {
            let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            cache.clear();
        }
        if n > 0 {
            self.bus.publish(Event::Settings(SettingsEvent::Reset {
                scope: Scope::Global.tag().into(),
            }));
            let ui = self.ui_repo();
            for id in self.registry.ids() {
                let _ = ui.recent_remove(&id);
            }
        }
        Ok(n)
    }

    /// Where a setting's changes take effect (spec §14.17).
    pub fn application_point(&self, id: &str) -> AppResult<ApplicationPoint> {
        Ok(self.registry.def(id)?.applies)
    }

    /// Settings Center search (UX contract docs/03-settings/settings-architecture.md):
    /// scores every registered definition over id, description and keywords.
    /// Ranking: id prefix > id substring > keyword hit > description hit;
    /// ties keep registry order. Empty query returns everything.
    pub fn search(&self, query: &str) -> AppResult<Vec<SearchHit>> {
        let q = query.trim().to_lowercase();
        let mut hits: Vec<SearchHit> = Vec::new();
        for (idx, id) in self.registry.ids().into_iter().enumerate() {
            let def = self.registry.def(&id)?;
            // Empty query matches everything at best score; an id prefix hit
            // also scores 0.
            let score = if q.is_empty() || def.id.to_lowercase().starts_with(&q) {
                0
            } else if def.id.to_lowercase().contains(&q) {
                1
            } else if def.keywords.iter().any(|k| k.to_lowercase().contains(&q)) {
                2
            } else if def.description.to_lowercase().contains(&q) {
                3
            } else {
                continue;
            };
            hits.push(SearchHit {
                id: id.clone(),
                score: (score, idx),
            });
        }
        hits.sort_by_key(|h| h.score);
        Ok(hits)
    }

    /// Resets every stored GLOBAL value whose id is under `prefix.` (e.g.
    /// `"terminal"` resets `terminal.*`). Server rows are never touched
    /// (spec §14.1). Returns the number of rows removed.
    pub fn reset_category(&self, prefix: &str) -> AppResult<usize> {
        if prefix.is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                "category prefix must not be empty",
            ));
        }
        let with_dot = format!("{prefix}.");
        let targets: Vec<String> = self
            .registry
            .ids()
            .into_iter()
            .filter(|id| id == prefix || id.starts_with(&with_dot))
            .collect();
        if targets.is_empty() {
            return Err(AppError::new(
                ErrorCode::NotFound,
                format!("no settings under category {prefix}"),
            ));
        }
        let repo = self.repo();
        let mut removed = 0;
        for id in &targets {
            if repo.delete_global(id)? {
                removed += 1;
                self.cache_invalidate(id);
                let eff = self.get_effective(None, None, id)?;
                self.emit_changed(id, &eff.value);
            }
        }
        if removed > 0 {
            self.bus.publish(Event::Settings(SettingsEvent::Reset {
                scope: Scope::Global.tag().into(),
            }));
        }
        Ok(removed)
    }

    /// Export: every explicitly-set value (global + per-profile rows) as
    /// portable JSON. SecretRef-typed settings are EXCLUDED entirely — an
    /// export never carries secret references, so an unencrypted file cannot
    /// leak secret identity/shape.
    pub fn export(&self) -> AppResult<serde_json::Value> {
        let repo = self.repo();
        let mut globals = serde_json::Map::new();
        for stored in repo.list_global()? {
            if self.registry.def(&stored.id)?.value_type == ValueType::SecretRef {
                continue;
            }
            let raw: Json =
                serde_json::from_str(&stored.value).map_err(|_| corrupt_export(&stored.id))?;
            globals.insert(stored.id.clone(), raw);
        }
        let mut servers = serde_json::Map::new();
        for (profile_id, stored) in repo.list_server()? {
            if self.registry.def(&stored.id)?.value_type == ValueType::SecretRef {
                continue;
            }
            let raw: Json =
                serde_json::from_str(&stored.value).map_err(|_| corrupt_export(&stored.id))?;
            servers
                .entry(profile_id)
                .or_insert_with(|| Json::Object(serde_json::Map::new()))
                .as_object_mut()
                .expect("object")
                .insert(stored.id.clone(), raw);
        }
        Ok(serde_json::json!({
            "format": 1,
            "globals": globals,
            "servers": servers,
        }))
    }

    /// Import: validates EVERY entry against the registry before applying
    /// anything (transactional semantics at the engine layer: an invalid
    /// entry aborts with a typed error naming the first offender and no
    /// partial application). Global rows are written through the normal
    /// `set` path (validation + events); per-profile rows only when the
    /// profile exists.
    pub fn import(&self, doc: &Json) -> AppResult<usize> {
        let obj = doc.as_object().ok_or_else(|| {
            AppError::new(ErrorCode::InvalidInput, "settings import: not an object")
        })?;
        if obj.get("format").and_then(Json::as_i64) != Some(1) {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                "settings import: unsupported format (expected 1)",
            ));
        }
        let mut entries: Vec<(Scope, Option<String>, String, Json)> = Vec::new();
        let globals = obj.get("globals").and_then(Json::as_object);
        if let Some(map) = globals {
            for (id, raw) in map {
                let def = self.registry.def(id).map_err(|_| bad_entry(id))?;
                if def.value_type == ValueType::SecretRef {
                    return Err(AppError::new(
                        ErrorCode::InvalidInput,
                        format!("settings import refuses SecretRef entry: {id}"),
                    ));
                }
                def.validate_value(raw).map_err(|_e| bad_entry(id))?;
                entries.push((Scope::Global, None, id.clone(), raw.clone()));
            }
        }
        let servers = obj.get("servers").and_then(Json::as_object);
        if let Some(map) = servers {
            for (profile_id, inner) in map {
                let inner = inner.as_object().ok_or_else(|| bad_entry(profile_id))?;
                for (id, raw) in inner {
                    let def = self.registry.def(id).map_err(|_| bad_entry(id))?;
                    if def.value_type == ValueType::SecretRef {
                        return Err(AppError::new(
                            ErrorCode::InvalidInput,
                            format!("settings import refuses SecretRef entry: {id}"),
                        ));
                    }
                    def.validate_value(raw).map_err(|_| bad_entry(id))?;
                    entries.push((
                        Scope::Server,
                        Some(profile_id.clone()),
                        id.clone(),
                        raw.clone(),
                    ));
                }
            }
        }
        // Profiles must exist for server rows (first offender aborts).
        for (_, pid, id, _) in entries.iter().filter(|(s, _, _, _)| *s == Scope::Server) {
            let pid = pid.as_deref().expect("server entry carries profile id");
            if !self.repo().profile_exists(pid)? {
                return Err(AppError::new(
                    ErrorCode::NotFound,
                    format!("settings import: profile {pid} missing (setting {id})"),
                ));
            }
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let _ = now_ms;
        let mut applied = 0;
        for (scope, pid, id, raw) in entries {
            match (scope, pid) {
                (Scope::Global, _) => {
                    self.set(Scope::Global, ScopeKey::Profile(String::new()), &id, &raw)?;
                }
                (Scope::Server, Some(pid)) => {
                    self.set(Scope::Server, ScopeKey::Profile(pid), &id, &raw)?;
                }
                _ => unreachable!("only global/server entries are staged"),
            }
            applied += 1;
        }
        Ok(applied)
    }

    /// Read-only DB reference (tests, diagnostics).
    pub fn db_ref(&self) -> &Db {
        &self.db
    }
    /// All registered definitions (registry order) — UI view layer.
    pub fn defs(&self) -> Vec<SettingDef> {
        self.registry
            .ids()
            .into_iter()
            .filter_map(|id| self.registry.def(&id).ok())
            .cloned()
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub id: String,
    pub(crate) score: (u8, usize),
}

fn bad_entry(id: &str) -> AppError {
    AppError::new(
        ErrorCode::InvalidInput,
        format!("settings import: invalid entry {id}"),
    )
}

fn corrupt_export(id: &str) -> AppError {
    AppError::new(ErrorCode::Database, format!("stored value corrupt: {id}"))
}

impl SettingsEngine {
    fn checked_value(&self, id: &str, stored: &StoredSetting) -> AppResult<Json> {
        let raw: Json = serde_json::from_str(&stored.value).map_err(|e| {
            AppError::new(ErrorCode::Database, format!("stored value corrupt: {id}")).with_fields(
                vec![FieldError {
                    field: "value".into(),
                    problem: e.to_string(),
                }],
            )
        })?;
        let def = self.registry.def(id)?;
        // Drift check: stored type tag must match registry type (fail closed).
        let stored_tag = ValueType::from_tag(&stored.value_type);
        if stored_tag != Some(def.value_type) {
            return Err(
                AppError::new(ErrorCode::Database, format!("stored type drift for {id}"))
                    .with_remediation("run settings migration"),
            );
        }
        // Re-validate range/variants: guards against values written by older
        // versions with looser rules; never coerces.
        def.validate_value(&raw)
    }

    fn emit_changed(&self, id: &str, value: &Json) {
        self.bus.publish(Event::Settings(SettingsEvent::Changed {
            id: id.into(),
            value: value.clone(),
        }));
    }

    fn cache_invalidate(&self, id: &str) {
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        cache.remove(id);
    }
}

fn scope_key_error(scope: &str) -> AppError {
    AppError::new(
        ErrorCode::InvalidInput,
        format!("{scope} scope requires its matching scope key"),
    )
}

/// Derives the settings-UI category from a setting id's first segment.
fn category_of(id: &str) -> String {
    id.split('.').next().unwrap_or("general").to_string()
}

fn corrupt_map(e: serde_json::Error) -> AppError {
    AppError::new(
        ErrorCode::Database,
        "protocol profile map corrupt".to_string(),
    )
    .with_fields(vec![FieldError {
        field: "protocol_map".into(),
        problem: e.to_string(),
    }])
}

#[cfg(test)]
mod tests;
