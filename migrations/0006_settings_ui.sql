-- P8-01: Settings Center UI state. Favorites pin settings to the top of the
-- list; recent_changes records the last user-set time per setting id so the
-- UI can show a "recently changed" section. Values themselves live in
-- app_settings/server_settings (settings-engine owns those); this migration
-- only adds the UI-state tables.
CREATE TABLE settings_favorites (
    id TEXT PRIMARY KEY
);

CREATE TABLE settings_recent_changes (
    id TEXT PRIMARY KEY,
    ts_ms INTEGER NOT NULL
);
