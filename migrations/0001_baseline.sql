-- Remote Studio schema v1 (baseline) — see docs/04-database/database-design.md
CREATE TABLE app_settings (
  setting_id TEXT PRIMARY KEY,
  value_type TEXT NOT NULL,
  value TEXT NOT NULL,
  updated_at INTEGER NOT NULL,
  category TEXT NOT NULL DEFAULT 'general'
);

CREATE TABLE protocol_profiles (
  protocol TEXT PRIMARY KEY,
  settings_json TEXT NOT NULL
);

CREATE TABLE connection_profiles (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  host TEXT NOT NULL,
  port INTEGER NOT NULL,
  protocol TEXT NOT NULL,
  auth_json TEXT NOT NULL,
  transport_json TEXT NOT NULL,
  security_json TEXT NOT NULL,
  timeouts_json TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  last_connected_at INTEGER
);

CREATE TABLE server_settings (
  profile_id TEXT NOT NULL REFERENCES connection_profiles(id) ON DELETE CASCADE,
  setting_id TEXT NOT NULL,
  value_type TEXT NOT NULL,
  value TEXT NOT NULL,
  updated_at INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (profile_id, setting_id)
);

CREATE TABLE setting_definitions (
  setting_id TEXT PRIMARY KEY,
  keywords TEXT,
  description_key TEXT
);

CREATE TABLE credential_metadata (
  secret_id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  label TEXT NOT NULL,
  key_provider TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  last_used_at INTEGER
);

CREATE TABLE vault_secrets (
  secret_id TEXT PRIMARY KEY REFERENCES credential_metadata(secret_id) ON DELETE CASCADE,
  nonce BLOB NOT NULL,
  ciphertext BLOB NOT NULL
);

CREATE TABLE vault_headers (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  header_json TEXT NOT NULL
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

CREATE TABLE audit_events (
  id INTEGER PRIMARY KEY,
  ts INTEGER NOT NULL,
  category TEXT NOT NULL,
  detail_json TEXT NOT NULL
);
