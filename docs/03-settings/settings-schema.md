# Settings Schema & Configuration Precedence — Remote Studio

## Storage (DB tables involved)

```sql
-- values
app_settings(setting_id TEXT PRIMARY KEY, value_type TEXT NOT NULL, value TEXT NOT NULL, updated_at INTEGER NOT NULL);
protocol_profiles(profile TEXT PRIMARY KEY, settings_json TEXT NOT NULL);      -- per-protocol overrides
server_settings(profile_id TEXT NOT NULL, setting_id TEXT NOT NULL, value_type TEXT, value TEXT NOT NULL,
                PRIMARY KEY(profile_id, setting_id));
-- definitions are code-registered; the table below records overrides of descriptions/keywords only
setting_definitions(setting_id TEXT PRIMARY KEY, keywords TEXT, description_key TEXT);
```

- Typed values: value serialized as `{"t":"int","v":42}`-style tagged JSON; engine validates against the definition on every read/write (bad type → error, not silent coercion).
- `value_type` stored to detect definition drift across upgrades (migration checks types match registry; mismatch → migrate-or-error, never coerce).

## Precedence resolution (normative)

1. `server_settings[profile_id][setting_id]` — if present
2. `protocol_profiles[protocol][setting_id]` — if present
3. registry default

API:
```rust
settings.get_effective(profile_id: Option<ProfileId>, protocol: Option<Protocol>, id) -> Result<SettingValue>
settings.set(scope: Scope, id, value)  // validates + persists + emits Changed
settings.reset(scope, id | category | all)
```

- `set` on a server scope writes only that server row (global changes never touch server rows — spec §14.1).
- Writes are transactional; partial updates impossible.

## Migration & versioning
- Definitions registry version = code version; DB `schema_migrations` tracks SQL migrations (app-db framework, tested).
- Setting type change requires an explicit migration converting stored values (fail-closed otherwise).

## Import/export
- Export: JSON of global + protocol + (optionally, user-consented) server settings; SecretRef values exported only in encrypted export flow (credential-vault doc).
- Import: full validation pass against current registry; unknown ids → skipped-with-report (not silently dropped); type mismatches → rejected per-item.
