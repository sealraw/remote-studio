-- P6-02: tunnel rules. One row per configured forwarding rule, bound to a
-- connection profile. port 0 = "resolve at open time" (autosave-on-connect
-- writes the engine-reported bound port back into the row).
CREATE TABLE tunnel_rules (
    id INTEGER PRIMARY KEY,
    profile_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('local', 'remote', 'dynamic')),
    bind_address TEXT NOT NULL DEFAULT '127.0.0.1',
    bind_port INTEGER NOT NULL DEFAULT 0,
    target_host TEXT NOT NULL DEFAULT '',
    target_port INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX idx_tunnel_rules_profile ON tunnel_rules (profile_id);
