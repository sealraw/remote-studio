-- Remote Studio schema v2 — settings categories + backup job bookkeeping.
-- v2 introduces the settings category column (used by the settings UI to group
-- entries) and the backup_jobs table consumed by Phase 8 export/import.
CREATE TABLE backup_jobs (
  id INTEGER PRIMARY KEY,
  created_at INTEGER NOT NULL,
  kind TEXT NOT NULL,              -- automatic | manual
  path TEXT NOT NULL,
  encrypted INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL             -- ok | failed | in_progress
);
