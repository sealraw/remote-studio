-- P7-03: automation. Snippets are stored command templates with ${var}
-- substitution (variables documented per snippet); runs record the outcome
-- of every execution (bounded output, truncation flagged); scheduled_tasks
-- powers the P7-04 interval scheduler.
CREATE TABLE automation_snippets (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    command TEXT NOT NULL,
    variables_json TEXT NOT NULL DEFAULT '[]',
    tags_json TEXT NOT NULL DEFAULT '[]',
    dangerous INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE automation_runs (
    id INTEGER PRIMARY KEY,
    snippet_id TEXT REFERENCES automation_snippets(id) ON DELETE SET NULL,
    profile_id TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    exit_code INTEGER,
    output TEXT NOT NULL DEFAULT '',
    truncated INTEGER NOT NULL DEFAULT 0,
    outcome TEXT NOT NULL
);
CREATE INDEX idx_automation_runs_snippet ON automation_runs (snippet_id);
CREATE INDEX idx_automation_runs_started ON automation_runs (started_at);

CREATE TABLE scheduled_tasks (
    id TEXT PRIMARY KEY,
    snippet_id TEXT NOT NULL REFERENCES automation_snippets(id) ON DELETE CASCADE,
    profile_id TEXT NOT NULL,
    interval_s INTEGER NOT NULL CHECK (interval_s >= 1),
    enabled INTEGER NOT NULL DEFAULT 1,
    allow_scheduled_dangerous INTEGER NOT NULL DEFAULT 0,
    last_run_at INTEGER,
    next_run_at INTEGER NOT NULL
);
