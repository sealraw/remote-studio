-- P8-02: Diagnostics subsystem. Bounded persisted log of raised application
-- errors (Event::Error/ErrorEvent::Raised captured by DiagnosticsService) plus
-- a generic diagnostics view for the UI. SQLite AUTOINCREMENT keeps ids
-- strictly increasing so "newest-first" == "id DESC"; the service enforces the
-- row cap (oldest ids deleted first).
CREATE TABLE diagnostic_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts_ms INTEGER NOT NULL,
    category TEXT NOT NULL,
    code TEXT NOT NULL,
    message TEXT NOT NULL,
    profile_id TEXT,
    session_id INTEGER
);

CREATE INDEX idx_diagnostic_events_ts ON diagnostic_events(ts_ms DESC);
CREATE INDEX idx_diagnostic_events_code ON diagnostic_events(code);
