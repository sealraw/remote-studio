//! Automation persistence (P7-03, migration 0005): snippets, run history,
//! scheduled tasks. All SQL for the automation domain lives here — the
//! automation-engine crate holds lifecycle/business logic only (repo
//! convention, cf. tunnel-manager).

use app_errors::{AppError, AppResult, ErrorCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::{db_err, Db};

/// A stored command template with `${var}` placeholders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snippet {
    /// Stable id (client-generated uuid-ish text); `None` until saved.
    pub id: Option<String>,
    pub name: String,
    /// Command template; `${var}` occurrences are substituted at run time.
    pub command: String,
    /// Variable names the template references (documentation + UI prompt).
    pub variables: Vec<String>,
    /// Free-form tags for grouping in the UI.
    pub tags: Vec<String>,
    /// Dangerous snippets require explicit confirmation before every run.
    pub dangerous: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Outcome tags for a run row (also used by the P7-04 scheduler).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// Process ran and exited (code recorded, may be a failure code).
    Completed,
    /// The command exceeded `timeout_ms` and was abandoned.
    TimedOut,
    /// Dial/exec transport failure — no exit code observed.
    ConnectFailed,
    /// Dangerous scheduled task ran without `allow_scheduled_dangerous`.
    SkippedConfirmation,
}

impl Outcome {
    pub fn tag(self) -> &'static str {
        match self {
            Outcome::Completed => "completed",
            Outcome::TimedOut => "timed_out",
            Outcome::ConnectFailed => "connect_failed",
            Outcome::SkippedConfirmation => "skipped_confirmation",
        }
    }

    fn from_tag(tag: &str) -> Option<Self> {
        match tag {
            "completed" => Some(Outcome::Completed),
            "timed_out" => Some(Outcome::TimedOut),
            "connect_failed" => Some(Outcome::ConnectFailed),
            "skipped_confirmation" => Some(Outcome::SkippedConfirmation),
            _ => None,
        }
    }
}

/// One recorded execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunRow {
    pub id: i64,
    /// `None` when the snippet was deleted after the run (SET NULL).
    pub snippet_id: Option<String>,
    pub profile_id: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub exit_code: Option<i32>,
    /// Bounded captured output (combined stdout+stderr, cap enforced by the
    /// engine before insert).
    pub output: String,
    /// True when output exceeded the capture cap and was cut.
    pub truncated: bool,
    pub outcome: Outcome,
}

/// One P7-04 scheduled-run entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduledTask {
    pub id: Option<String>,
    pub snippet_id: String,
    pub profile_id: String,
    pub interval_s: i64,
    pub enabled: bool,
    /// Dangerous snippets only run on schedule when this is set.
    pub allow_scheduled_dangerous: bool,
    pub last_run_at: Option<i64>,
    pub next_run_at: i64,
}

pub struct AutomationRepo {
    db: Db,
}

impl super::WithDb for AutomationRepo {
    fn new(db: Db) -> Self {
        Self { db }
    }
}

impl AutomationRepo {
    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock()
    }

    // ----- snippets -----

    /// Inserts or updates a snippet. `id` `None` → new uuid-ish id assigned.
    /// Returns the stored id.
    pub fn snippet_save(&self, snip: &Snippet) -> AppResult<String> {
        if snip.name.trim().is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                "snippet name must not be empty",
            ));
        }
        if snip.command.trim().is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                "snippet command must not be empty",
            ));
        }
        let id = snip.id.clone().unwrap_or_else(|| {
            // uuid v4-shaped random id (OS RNG via /dev/urandom); a text PK
            // keeps the UI free to supply its own ids too.
            format!(
                "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
                rand_word(),
                (rand_word() >> 16) as u16,
                rand_word() & 0x0fff,
                (rand_word() >> 16) as u16 & 0xbfff | 0x8000,
                (rand_word() as u64) << 32 | rand_word() as u64,
            )
        });
        let now = now_unix();
        let vars = serde_json::to_string(&snip.variables).unwrap_or_else(|_| "[]".into());
        let tags = serde_json::to_string(&snip.tags).unwrap_or_else(|_| "[]".into());
        let conn = self.conn();
        conn.execute(
            "INSERT INTO automation_snippets
                 (id, name, command, variables_json, tags_json, dangerous, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name, command = excluded.command,
                 variables_json = excluded.variables_json, tags_json = excluded.tags_json,
                 dangerous = excluded.dangerous, updated_at = excluded.updated_at",
            params![
                id,
                snip.name,
                snip.command,
                vars,
                tags,
                snip.dangerous as i64,
                snip.id.as_ref().map(|_| snip.created_at).unwrap_or(now),
                now,
            ],
        )
        .map_err(|e| db_err("save automation snippet", e))?;
        Ok(id)
    }

    /// Lists all snippets, newest-updated first.
    pub fn snippets(&self) -> AppResult<Vec<Snippet>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, name, command, variables_json, tags_json, dangerous,
                        created_at, updated_at
                 FROM automation_snippets ORDER BY updated_at DESC",
            )
            .map_err(|e| db_err("list snippets", e))?;
        let rows = stmt
            .query_map([], row_snippet)
            .map_err(|e| db_err("query snippets", e))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("read snippet row", e))
    }

    pub fn snippet_get(&self, id: &str) -> AppResult<Option<Snippet>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT id, name, command, variables_json, tags_json, dangerous,
                    created_at, updated_at
             FROM automation_snippets WHERE id = ?1",
            params![id],
            row_snippet,
        )
        .optional()
        .map_err(|e| db_err("get snippet", e))
    }

    pub fn snippet_delete(&self, id: &str) -> AppResult<()> {
        let conn = self.conn();
        conn.execute("DELETE FROM automation_snippets WHERE id = ?1", params![id])
            .map_err(|e| db_err("delete snippet", e))?;
        Ok(())
    }

    // ----- runs -----

    /// Records a finished run. Output must already be bounded by the caller.
    pub fn run_insert(&self, run: &RunRow) -> AppResult<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO automation_runs
                 (snippet_id, profile_id, started_at, finished_at, exit_code,
                  output, truncated, outcome)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                run.snippet_id,
                run.profile_id,
                run.started_at,
                run.finished_at,
                run.exit_code,
                run.output,
                run.truncated as i64,
                run.outcome.tag(),
            ],
        )
        .map_err(|e| db_err("insert automation run", e))?;
        Ok(conn.last_insert_rowid())
    }

    /// Recent run history, newest first.
    pub fn runs_recent(&self, limit: u32) -> AppResult<Vec<RunRow>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, snippet_id, profile_id, started_at, finished_at,
                        exit_code, output, truncated, outcome
                 FROM automation_runs ORDER BY started_at DESC, id DESC LIMIT ?1",
            )
            .map_err(|e| db_err("list runs", e))?;
        let rows = stmt
            .query_map(params![limit], row_run)
            .map_err(|e| db_err("query runs", e))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("read run row", e))
    }

    // ----- scheduled tasks (P7-04 consumes these) -----

    pub fn task_save(&self, task: &ScheduledTask) -> AppResult<String> {
        if task.interval_s < 1 {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                "scheduled interval must be >= 1 second",
            ));
        }
        let id = task.id.clone().unwrap_or_else(new_task_id);
        let conn = self.conn();
        conn.execute(
            "INSERT INTO scheduled_tasks
                 (id, snippet_id, profile_id, interval_s, enabled,
                  allow_scheduled_dangerous, last_run_at, next_run_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                 snippet_id = excluded.snippet_id, profile_id = excluded.profile_id,
                 interval_s = excluded.interval_s, enabled = excluded.enabled,
                 allow_scheduled_dangerous = excluded.allow_scheduled_dangerous,
                 last_run_at = excluded.last_run_at, next_run_at = excluded.next_run_at",
            params![
                id,
                task.snippet_id,
                task.profile_id,
                task.interval_s,
                task.enabled as i64,
                task.allow_scheduled_dangerous as i64,
                task.last_run_at,
                task.next_run_at,
            ],
        )
        .map_err(|e| db_err("save scheduled task", e))?;
        Ok(id)
    }

    pub fn tasks(&self) -> AppResult<Vec<ScheduledTask>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, snippet_id, profile_id, interval_s, enabled,
                        allow_scheduled_dangerous, last_run_at, next_run_at
                 FROM scheduled_tasks ORDER BY next_run_at",
            )
            .map_err(|e| db_err("list scheduled tasks", e))?;
        let rows = stmt
            .query_map([], row_task)
            .map_err(|e| db_err("query scheduled tasks", e))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("read scheduled task row", e))
    }

    pub fn task_get(&self, id: &str) -> AppResult<Option<ScheduledTask>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, snippet_id, profile_id, interval_s, enabled,
                        allow_scheduled_dangerous, last_run_at, next_run_at
                 FROM scheduled_tasks WHERE id = ?1",
            )
            .map_err(|e| db_err("get scheduled task", e))?;
        let mut rows = stmt
            .query_map(params![id], row_task)
            .map_err(|e| db_err("query scheduled task", e))?;
        match rows.next() {
            Some(row) => row.map(Some).map_err(|e| db_err("read scheduled task", e)),
            None => Ok(None),
        }
    }

    /// Enabled tasks that are due (`next_run_at <= now`).
    pub fn tasks_due(&self, now: i64) -> AppResult<Vec<ScheduledTask>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, snippet_id, profile_id, interval_s, enabled,
                        allow_scheduled_dangerous, last_run_at, next_run_at
                 FROM scheduled_tasks
                 WHERE enabled = 1 AND next_run_at <= ?1
                 ORDER BY next_run_at",
            )
            .map_err(|e| db_err("query due tasks", e))?;
        let rows = stmt
            .query_map(params![now], row_task)
            .map_err(|e| db_err("query due tasks", e))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("read due task row", e))
    }

    /// Advances the schedule after a run attempt (missed-run policy:
    /// next_run_at = last_due + interval*ceil(missed/interval), run-once
    /// catch-up, no stacking).
    pub fn task_reschedule(&self, id: &str, next_run_at: i64, last_run_at: i64) -> AppResult<()> {
        let conn = self.conn();
        conn.execute(
            "UPDATE scheduled_tasks SET next_run_at = ?2, last_run_at = ?3 WHERE id = ?1",
            params![id, next_run_at, last_run_at],
        )
        .map_err(|e| db_err("reschedule task", e))?;
        Ok(())
    }

    pub fn task_delete(&self, id: &str) -> AppResult<()> {
        let conn = self.conn();
        conn.execute("DELETE FROM scheduled_tasks WHERE id = ?1", params![id])
            .map_err(|e| db_err("delete scheduled task", e))?;
        Ok(())
    }
}

fn row_snippet(r: &rusqlite::Row<'_>) -> rusqlite::Result<Snippet> {
    let vars: String = r.get(3)?;
    let tags: String = r.get(4)?;
    Ok(Snippet {
        id: Some(r.get(0)?),
        name: r.get(1)?,
        command: r.get(2)?,
        variables: serde_json::from_str(&vars).unwrap_or_default(),
        tags: serde_json::from_str(&tags).unwrap_or_default(),
        dangerous: r.get::<_, i64>(5)? != 0,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

fn row_run(r: &rusqlite::Row<'_>) -> rusqlite::Result<RunRow> {
    let outcome_tag: String = r.get(8)?;
    Ok(RunRow {
        id: r.get(0)?,
        snippet_id: r.get(1)?,
        profile_id: r.get(2)?,
        started_at: r.get(3)?,
        finished_at: r.get(4)?,
        exit_code: r.get(5)?,
        output: r.get(6)?,
        truncated: r.get::<_, i64>(7)? != 0,
        outcome: Outcome::from_tag(&outcome_tag).unwrap_or(Outcome::ConnectFailed),
    })
}

fn row_task(r: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduledTask> {
    Ok(ScheduledTask {
        id: Some(r.get(0)?),
        snippet_id: r.get(1)?,
        profile_id: r.get(2)?,
        interval_s: r.get(3)?,
        enabled: r.get::<_, i64>(4)? != 0,
        allow_scheduled_dangerous: r.get::<_, i64>(5)? != 0,
        last_run_at: r.get(6)?,
        next_run_at: r.get(7)?,
    })
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn rand_word() -> u32 {
    // getrandom via std is not stable; read /dev/urandom once per word.
    // Fallback to a time-seeded PRNG only if urandom is unreadable (never
    // observed on Linux/Android) — ids are unique keys, not secrets.
    use std::io::Read;
    let mut b = [0u8; 4];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        if f.read_exact(&mut b).is_ok() {
            return u32::from_le_bytes(b);
        }
    }
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    n.wrapping_mul(2654435761)
}

fn new_task_id() -> String {
    format!(
        "task-{:016x}",
        (rand_word() as u64) << 32 | rand_word() as u64
    )
}
