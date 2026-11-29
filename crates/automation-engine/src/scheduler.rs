//! Interval scheduler (P7-04): local scheduled runs of enabled snippets.
//!
//! Owns a ticker task on the automation runtime. Each tick queries
//! `tasks_due(now)` and runs each due task through the SAME run path as a
//! one-tap run (`AutomationService::run`), then reschedules via
//! `AutomationRepo::task_reschedule`.
//!
//! Missed-run policy (documented, honest): run-once catch-up, no stacking.
//! After a tick, `next_run_at = last_due + interval_s * ceil(missed /
//! interval_s)` — a task that was due 10 minutes ago with a 60 s interval
//! runs exactly ONCE and lands on the next future boundary, never 10
//! stacked executions.
//!
//! Android honesty: this scheduler runs while the app process is alive.
//! Android Doze / App Standby may defer `tokio::time::interval` wakeups
//! when the device is idle and the app is backgrounded; network access to
//! the profile host can also be withheld in deep Doze. We do NOT claim
//! foreground-service semantics in P7 — timers are best-effort while the
//! process lives, and the catch-up policy above reconciles the schedule
//! when the process resumes (missed period runs once, never stacked).

use crate::now_unix;
use crate::AutomationService;
use app_db::repo::automation::{Outcome, RunRow, ScheduledTask};

/// How often the ticker wakes to check for due tasks. 5 s granularity
/// bounds lateness to ≤5 s for any interval ≥1 s without busy-polling.
pub const TICK_SECONDS: u64 = 5;

/// Live handle to the spawned ticker; dropping it does NOT stop the task
/// (it runs until the runtime shuts down with the service).
#[derive(Clone)]
pub struct SchedulerHandle {
    _private: (),
}

/// Interval scheduler over `scheduled_tasks`.
pub struct Scheduler;

impl Scheduler {
    /// Spawns the ticker on the current runtime. Call from within the
    /// automation runtime (`AutomationService::start_scheduler` does).
    pub async fn spawn(
        service: std::sync::Arc<AutomationService>,
        tick_seconds: u64,
    ) -> SchedulerHandle {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(tick_seconds));
        // The first tick fires immediately; skip it so a fresh spawn does
        // not insta-run everything already due before the UI saved it.
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval.tick().await; // consume the immediate tick
        tokio::spawn(async move {
            loop {
                interval.tick().await;
                // A tick failure must not kill the scheduler; the next tick
                // retries. DB errors are transient (locked file etc.).
                let _ = service.tick().await;
            }
        });
        SchedulerHandle { _private: () }
    }
}

impl AutomationService {
    /// One scheduler pass: run every due task once, reschedule, record.
    ///
    /// Dangerous tasks run ONLY with `allow_scheduled_dangerous`; without
    /// it the attempt is recorded as `skipped_confirmation` (a real,
    /// auditable history row — the schedule position still advances).
    pub async fn tick(&self) -> app_errors::AppResult<usize> {
        let now = now_unix();
        let due = self.repo.tasks_due(now)?;
        let mut ran = 0usize;
        for task in due {
            self.run_task(&task, now).await;
            ran += 1;
        }
        Ok(ran)
    }

    /// Executes one scheduled task attempt and advances its schedule.
    async fn run_task(&self, task: &ScheduledTask, now: i64) {
        // Reschedule FIRST, relative to the moment the task WAS due — the
        // catch-up anchor is the due boundary, not the completion time, so
        // slow runs do not drift the schedule.
        let missed = (now - task.next_run_at).max(0);
        let steps = (missed / task.interval_s) + 1;
        let next_run_at = task.next_run_at + task.interval_s * steps;
        let _ = self.repo.task_reschedule(task_id(task), next_run_at, now);

        let Some(snippet) = self.repo.snippet_get(&task.snippet_id).ok().flatten() else {
            // Snippet deleted: the task is dead weight. Remove it rather
            // than looping forever on a dangling reference.
            let _ = self.repo.task_delete(task_id(task));
            return;
        };

        let dangerous = snippet.dangerous || crate::looks_dangerous(&snippet.command);
        if dangerous && !task.allow_scheduled_dangerous {
            self.repo
                .run_insert(&RunRow {
                    id: 0,
                    snippet_id: Some(task.snippet_id.clone()),
                    profile_id: task.profile_id.clone(),
                    started_at: now,
                    finished_at: Some(now),
                    exit_code: None,
                    output: String::new(),
                    truncated: false,
                    outcome: Outcome::SkippedConfirmation,
                })
                .ok();
            return;
        }

        // Scheduled runs carry NO user variables: a schedule cannot prompt.
        // Snippets with variables therefore fail substitution here (the
        // error surfaces in the history row only if execution was reached —
        // substitution errors are caller errors and record nothing, so we
        // record an explicit skipped row to keep the schedule auditable).
        let vars = std::collections::HashMap::new();
        // Scheduled runs honor the user's `automation.timeout_ms` through
        // the engine's settings (30 s default when the embedder supplied
        // none) — a schedule cannot prompt, but it must not hardcode a
        // 1 s ceiling that turns every real job into TimedOut.
        let timeout = match self.settings.as_ref() {
            Some(s) => self.timeout_from_settings(s),
            None => 30_000,
        };
        if let Err(e) = self
            .run(&task.profile_id, &snippet, &vars, timeout, dangerous)
            .await
        {
            // Substitution failure (variables on a scheduled snippet) is a
            // caller-config error: record honestly, no silent skip.
            if matches!(e.code, app_errors::ErrorCode::InvalidInput) {
                self.repo
                    .run_insert(&RunRow {
                        id: 0,
                        snippet_id: Some(task.snippet_id.clone()),
                        profile_id: task.profile_id.clone(),
                        started_at: now,
                        finished_at: Some(now),
                        exit_code: None,
                        output: e.message.clone(),
                        truncated: false,
                        outcome: Outcome::SkippedConfirmation,
                    })
                    .ok();
            }
            // Transport errors already recorded a row inside run().
        }
    }
}

fn task_id(task: &ScheduledTask) -> &str {
    task.id
        .as_deref()
        .expect("scheduled tasks loaded from db always have ids")
}
