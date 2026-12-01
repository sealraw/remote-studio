//! Automation engine (P7-03): snippet runs with `${var}` substitution,
//! dangerous-gate, bounded output, timeout, and history. All SQL lives in
//! app-db (`repo::automation`); this crate owns lifecycle/business logic.

pub mod scheduler;
use app_db::repo::automation::{AutomationRepo, Outcome, RunRow, Snippet};
use app_errors::{AppError, ErrorCode};

/// Output capture cap: 256 KiB per run (plan §P7-03).
pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;

/// Hard per-run timeout bounds (`automation.timeout_ms` setting: 1000..600000).
pub const MIN_TIMEOUT_MS: u64 = 1000;
pub const MAX_TIMEOUT_MS: u64 = 600_000;

/// Substitutes `${var}` occurrences from `vars`. Unresolved references are
/// a hard error (InvalidInput) — never silent, per automation-spec: an
/// injection attempt must surface, not run half a command.
pub fn substitute(
    template: &str,
    vars: &std::collections::HashMap<String, String>,
) -> app_errors::AppResult<String> {
    let mut out = String::with_capacity(template.len());
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            let name_start = i + 2;
            let mut j = name_start;
            while j < bytes.len() && bytes[j] != b'}' {
                j += 1;
            }
            if j == bytes.len() {
                // Unterminated `${name` — literal text, not a reference.
                out.push_str(&template[i..]);
                break;
            }
            let name = &template[name_start..j];
            if name.is_empty() {
                // `${}` — literal, not a variable reference.
                out.push_str("${}");
                i = j + 1;
                continue;
            }
            match vars.get(name) {
                Some(v) => out.push_str(v),
                None => {
                    return Err(AppError::new(
                        ErrorCode::InvalidInput,
                        format!("unresolved variable ${{{name}}}"),
                    ))
                }
            }
            i = j + 1;
        } else {
            // UTF-8 passthrough: copy the WHOLE character (lead byte plus
            // its continuation bytes) verbatim — `bytes[i] as char` would
            // Latin-1 re-encode multi-byte characters into mojibake.
            let ch_start = i;
            i += 1;
            while i < bytes.len() && (bytes[i] & 0xC0) == 0x80 {
                i += 1;
            }
            out.push_str(&template[ch_start..i]);
        }
    }
    Ok(out)
}

/// Heuristic dangerous-command gate: catches the classics (`rm -rf`, disk
/// nukes, fork bombs, raw device writes) beyond the user-set flag. A
/// dangerous snippet ALWAYS needs `confirm`, heuristic-or-flag.
pub fn looks_dangerous(command: &str) -> bool {
    let c = command.trim_start();
    // Fork bomb: :(){ :|:& };:
    if c.contains(":(){") || c.contains(":(){ :|:& };:") {
        return true;
    }
    for pat in [
        "rm -rf",
        "mkfs",
        "dd if=",
        "of=/dev/",
        "> /dev/sd",
        "chmod -R 000 /",
    ] {
        if c.contains(pat) {
            return true;
        }
    }
    false
}

/// Result of one snippet execution attempt.
#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    /// Combined stdout+stderr, bounded to `MAX_OUTPUT_BYTES`.
    pub output: String,
    pub truncated: bool,
    pub exit_code: Option<u32>,
    pub outcome: Outcome,
}

pub struct AutomationService {
    repo: AutomationRepo,
    db: app_db::Db,
    vault: std::sync::Arc<credential_vault::Vault>,
    /// Dedicated multi-thread runtime so sync callers (JNI) can `block_on`.
    rt: tokio::runtime::Runtime,
    /// Interval scheduler (P7-04). `None` until [`Self::start_scheduler`].
    scheduler: std::sync::Mutex<Option<scheduler::SchedulerHandle>>,
    /// Settings engine when the embedder supplies one (bridge wiring does);
    /// the scheduler reads `automation.timeout_ms` through it. `None` in
    /// bare tests → scheduled runs fall back to the 30 s default.
    settings: Option<settings_engine::SettingsEngine>,
}

impl AutomationService {
    pub fn new(db: app_db::Db, vault: std::sync::Arc<credential_vault::Vault>) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("automation runtime");
        Self {
            repo: <AutomationRepo as app_db::repo::WithDb>::new(db.clone()),
            db,
            vault,
            rt,
            scheduler: std::sync::Mutex::new(None),
            settings: None,
        }
    }

    /// Supplies the settings engine (bridge wiring); the scheduler reads
    /// `automation.timeout_ms` through it at tick time.
    pub fn with_settings(mut self, settings: settings_engine::SettingsEngine) -> Self {
        self.settings = Some(settings);
        self
    }

    pub fn repo(&self) -> &AutomationRepo {
        &self.repo
    }

    /// Configured per-run timeout (`automation.timeout_ms`, default 30 s,
    /// clamped to the hard bounds). The engine reads the setting itself so
    /// scheduled runs honor user config without a caller-supplied value.
    pub fn timeout_from_settings(&self, settings: &settings_engine::SettingsEngine) -> u64 {
        settings
            .get_effective(None, None, "automation.timeout_ms")
            .ok()
            .and_then(|eff| eff.value.get("v").and_then(serde_json::Value::as_u64))
            .unwrap_or(30_000)
            .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS)
    }

    /// Starts the interval scheduler on the automation runtime (P7-04).
    /// Idempotent: a second call returns the existing handle.
    pub fn start_scheduler(self: &std::sync::Arc<Self>) -> scheduler::SchedulerHandle {
        let mut guard = self.scheduler.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(h) = guard.as_ref() {
            return h.clone();
        }
        let h = self.rt.block_on(scheduler::Scheduler::spawn(
            self.clone(),
            scheduler::TICK_SECONDS,
        ));
        *guard = Some(h.clone());
        h
    }

    /// Blocking wrapper over [`Self::run`] for sync callers (JNI bridge).
    pub fn run_sync(
        &self,
        profile_id: &str,
        snippet: &Snippet,
        vars: &std::collections::HashMap<String, String>,
        timeout_ms: u64,
        confirm_dangerous: bool,
    ) -> app_errors::AppResult<RunResult> {
        self.rt
            .block_on(self.run(profile_id, snippet, vars, timeout_ms, confirm_dangerous))
    }

    /// Runs `snippet` with `vars` on the profile. Records a history row for
    /// EVERY outcome (including ConfirmationRequired rejections? — no: a
    /// rejected run never reached the remote, only confirmations and
    /// executed attempts are recorded; `substitute` failures are caller
    /// errors).
    pub async fn run(
        &self,
        profile_id: &str,
        snippet: &Snippet,
        vars: &std::collections::HashMap<String, String>,
        timeout_ms: u64,
        confirm_dangerous: bool,
    ) -> app_errors::AppResult<RunResult> {
        let timeout_ms = timeout_ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
        // History rows reference the snippet; unsaved snippets would make
        // the run INSERT fail on the FK — surface that as InvalidInput
        // instead of a raw database error.
        let snippet_id = snippet
            .id
            .clone()
            .filter(|id| self.repo.snippet_get(id).is_ok_and(|s| s.is_some()))
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::InvalidInput,
                    "snippet must be saved before running (missing or unknown id)",
                )
            })?;
        let command = substitute(&snippet.command, vars)?;
        if (snippet.dangerous || looks_dangerous(&command)) && !confirm_dangerous {
            return Err(AppError::new(
                ErrorCode::PermissionDenied,
                "dangerous command requires explicit confirmation",
            )
            .with_remediation("Pass confirm=true after user confirmation"));
        }
        let started_at = now_unix();
        let res = exec_on_profile(
            &self.db,
            &self.vault,
            self.settings.as_ref(),
            profile_id,
            &command,
            std::time::Duration::from_millis(timeout_ms),
        )
        .await;
        let finished_at = now_unix();
        let row = match &res {
            Ok(r) => RunRow {
                id: 0,
                snippet_id: Some(snippet_id.clone()),
                profile_id: profile_id.to_string(),
                started_at,
                finished_at: Some(finished_at),
                exit_code: r.exit_code.map(|c| c as i32),
                output: r.output.clone(),
                truncated: r.truncated,
                outcome: r.outcome,
            },
            Err(e) => RunRow {
                id: 0,
                snippet_id: Some(snippet_id.clone()),
                profile_id: profile_id.to_string(),
                started_at,
                finished_at: Some(finished_at),
                exit_code: None,
                output: String::new(),
                truncated: false,
                outcome: if matches!(e.code, ErrorCode::Timeout) {
                    Outcome::TimedOut
                } else {
                    Outcome::ConnectFailed
                },
            },
        };
        self.repo.run_insert(&row)?;
        res
    }
}

/// Fresh dial + non-PTY exec with timeout. Errors map: dial/exec transport
/// → ConnectFailed; deadline exceeded → Timeout (honest: we do not know
/// whether the remote process finished).
async fn exec_on_profile(
    db: &app_db::Db,
    vault: &std::sync::Arc<credential_vault::Vault>,
    settings: Option<&settings_engine::SettingsEngine>,
    profile_id: &str,
    command: &str,
    timeout: std::time::Duration,
) -> app_errors::AppResult<RunResult> {
    let mut profile = load_profile(db, profile_id)?;
    // M28 session defaults: stored `connections.*` rows override the
    // profile's timeout fields; no rows → profile values.
    let timeouts = match settings {
        Some(s) => {
            settings_engine::session_defaults::effective_timeouts(
                s,
                Some(profile_id),
                Some("ssh"),
                &profile.timeouts,
            )?
            .timeouts
        }
        None => profile.timeouts.clone(),
    };
    profile.timeouts = timeouts;
    let handle = tokio::time::timeout(
        timeout,
        ssh_engine::SshEngine::dial_for_profile(&profile, db.clone(), vault.clone()),
    )
    .await
    .map_err(|_| AppError::new(ErrorCode::Timeout, "dial timed out"))??;
    let mut handle = handle;
    let exec = ssh_terminal::exec_raw(&mut handle, command, MAX_OUTPUT_BYTES);
    let outcome = tokio::time::timeout(timeout, exec)
        .await
        .map_err(|_| AppError::new(ErrorCode::Timeout, "command timed out"))??;
    let mut stdout = outcome.stdout;
    let stderr = outcome.stderr;
    let mut truncated = outcome.truncated_stdout || outcome.truncated_stderr;
    stdout.extend_from_slice(&stderr);
    if stdout.len() > MAX_OUTPUT_BYTES {
        stdout.truncate(MAX_OUTPUT_BYTES);
        truncated = true;
    }
    let output = String::from_utf8_lossy(&stdout).into_owned();
    Ok(RunResult {
        output,
        truncated,
        exit_code: outcome.code,
        outcome: Outcome::Completed,
    })
}

fn load_profile(
    db: &app_db::Db,
    profile_id: &str,
) -> app_errors::AppResult<connection_manager::profile::ConnectionProfile> {
    let store = connection_manager::profile_store::ProfileStore::new(db.clone());
    store.get(profile_id)?.ok_or_else(|| {
        AppError::new(
            ErrorCode::NotFound,
            format!("profile {profile_id} not found"),
        )
    })
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
