# Database Design — Remote Studio

Engine: SQLite via rusqlite `bundled` (D-003), serialized through `app-db` handle; WAL mode; foreign keys ON.

## Principles
- Schema versioned via `schema_migrations(id, version, name, applied_at)`; migrations are SQL files mirrored in `migrations/`; each migration tested forward; rollback strategy = documented restore-from-backup (SQLite forward migrations only — rollback migrations are a trap for data loss; export/backup provides recovery).
- Secrets never stored as plaintext or in ordinary preference tables (vault ciphertext blobs + metadata only).
- All writes transactional; readers use WAL snapshots.
- Integrity: `PRAGMA integrity_check` on open (result surfaced in diagnostics), `PRAGMA foreign_key_check` in test suite.

## Phase-1 schema (v1)

```sql
-- migrated framework + base tables
CREATE TABLE schema_migrations (
  version INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  applied_at INTEGER NOT NULL
);

CREATE TABLE app_settings (
  setting_id TEXT PRIMARY KEY,
  value_type TEXT NOT NULL,
  value TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE protocol_profiles (
  protocol TEXT PRIMARY KEY,
  settings_json TEXT NOT NULL
);

CREATE TABLE server_settings (
  profile_id TEXT NOT NULL REFERENCES connection_profiles(id) ON DELETE CASCADE,
  setting_id TEXT NOT NULL,
  value_type TEXT NOT NULL,
  value TEXT NOT NULL,
  PRIMARY KEY (profile_id, setting_id)
);

CREATE TABLE setting_definitions (
  setting_id TEXT PRIMARY KEY,
  keywords TEXT,
  description_key TEXT
);

CREATE TABLE connection_profiles (
  id TEXT PRIMARY KEY,              -- uuid v4
  name TEXT NOT NULL,
  host TEXT NOT NULL,
  port INTEGER NOT NULL,
  protocol TEXT NOT NULL,
  auth_json TEXT NOT NULL,          -- references vault secret ids, no secrets inline
  transport_json TEXT NOT NULL,
  security_json TEXT NOT NULL,
  timeouts_json TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  last_connected_at INTEGER
);

CREATE TABLE credential_metadata (
  secret_id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,               -- password | ssh_key | certificate | token
  label TEXT NOT NULL,
  key_provider TEXT NOT NULL,       -- which KeyProvider wrapped it
  created_at INTEGER NOT NULL,
  last_used_at INTEGER,
  -- ciphertext lives in vault_secrets
);

CREATE TABLE vault_secrets (
  secret_id TEXT PRIMARY KEY REFERENCES credential_metadata(secret_id) ON DELETE CASCADE,
  nonce BLOB NOT NULL,
  ciphertext BLOB NOT NULL
);

CREATE TABLE known_hosts (
  id INTEGER PRIMARY KEY,
  host TEXT NOT NULL,
  port INTEGER NOT NULL,
  key_type TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  public_key_blob BLOB NOT NULL,
  first_seen_at INTEGER NOT NULL,
  confirmed_at INTEGER,
  UNIQUE (host, port, key_type)
);

CREATE TABLE session_history (
  id INTEGER PRIMARY KEY,
  profile_id TEXT REFERENCES connection_profiles(id) ON DELETE SET NULL,
  protocol TEXT NOT NULL,
  started_at INTEGER NOT NULL,
  ended_at INTEGER,
  end_reason TEXT,
  bytes_in INTEGER DEFAULT 0,
  bytes_out INTEGER DEFAULT 0
);

CREATE TABLE audit_events (          -- populated from Phase 7; schema now for migration stability
  id INTEGER PRIMARY KEY,
  ts INTEGER NOT NULL,
  category TEXT NOT NULL,
  detail_json TEXT NOT NULL
);
```

Later-phase tables (notification_rules, automation_jobs, backup_jobs, plugin_registry, certificate_store, diagnostic_settings, ui_preferences) are added by migrations in their phases — never created empty now.

## Repository layer
`app-db` exposes typed repositories (SettingsRepo, ProfilesRepo, KnownHostsRepo, SecretsRepo, HistoryRepo, AuditRepo). No SQL outside app-db. rusqlite handle shared via `&self` with a Mutex-free approach: one connection guarded by a std Mutex (SQLite fast enough; avoids cross-thread complexity) — revisit with connection pool only if profiling demands.

## Testing
- Migration v1→v2 fixture test (create v1 db, apply v2, assert data preserved).
- FK enforcement, transactional rollback on constraint violation, integrity check happy/corrupt-file path (corrupt fixture bytes).
- No-secret-on-disk test: after storing a credential, scan raw DB bytes for the plaintext (must be absent).
