//! P7-03 acceptance tests: substitution, dangerous gate, timeout, output
//! cap, history round-trip, repo CRUD — plus REAL-sshd run tests.

use app_db::repo::automation::{AutomationRepo, Outcome, RunRow, ScheduledTask, Snippet};
use app_db::repo::WithDb;
use app_errors::ErrorCode;
use automation_engine::{looks_dangerous, substitute, AutomationService, MAX_OUTPUT_BYTES};
use connection_manager::profile::{
    AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
    TransportConfig,
};
use credential_vault::provider::PassphraseKeyProvider;
use credential_vault::Vault;
use secrecy::SecretString;
use ssh_engine::SshdFixture;
use std::collections::HashMap;
use std::sync::Arc;

fn mem_db() -> app_db::Db {
    app_db::Db::open_in_memory().unwrap()
}

fn snippet(id: &str, cmd: &str, dangerous: bool) -> Snippet {
    Snippet {
        id: Some(id.into()),
        name: format!("snippet-{id}"),
        command: cmd.into(),
        variables: vec![],
        tags: vec!["test".into()],
        dangerous,
        created_at: 0,
        updated_at: 0,
    }
}

// ---------- substitution ----------

#[test]
fn substitute_resolves_variables() {
    let mut vars = HashMap::new();
    vars.insert("host".to_string(), "example.org".to_string());
    vars.insert("port".to_string(), "22".to_string());
    let out = substitute("ping -c1 ${host}; nc -z ${host} ${port}", &vars).unwrap();
    assert_eq!(out, "ping -c1 example.org; nc -z example.org 22");
}

#[test]
fn substitute_missing_variable_is_error_not_silent() {
    let vars = HashMap::new();
    let err = substitute("echo ${missing}", &vars).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("${missing}"), "names the offender");
}

#[test]
fn substitute_literal_braces_survive() {
    let vars = HashMap::new();
    // `${}` and unterminated `${x` are NOT references.
    assert_eq!(substitute("echo ${}", &vars).unwrap(), "echo ${}");
    assert_eq!(substitute("echo ${x", &vars).unwrap(), "echo ${x");
}

// ---------- dangerous gate ----------

#[test]
fn dangerous_requires_confirmation() {
    let db = mem_db();
    let vault = Arc::new(Vault::new(db.clone(), app_events::EventBus::new()));
    let svc = AutomationService::new(db.clone(), vault);
    let snip = snippet("d1", "rm -rf /tmp/scratch", false);
    AutomationRepo::new(db.clone()).snippet_save(&snip).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let err = rt
        .block_on(svc.run("p", &snip, &HashMap::new(), 5000, false))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::PermissionDenied);
    assert!(err.message.contains("confirmation"));
    // Rejected before any dial: no history row (nothing reached the remote).
    assert_eq!(svc.repo().runs_recent(10).unwrap().len(), 0);
}

#[test]
fn heuristic_catches_classics_beyond_flag() {
    assert!(looks_dangerous("dd if=/dev/zero of=/dev/sda"));
    assert!(looks_dangerous("mkfs.ext4 /dev/sdb1"));
    assert!(looks_dangerous(":(){ :|:& };:"));
    assert!(!looks_dangerous("ls -la /tmp"));
}

// ---------- honest failures ----------

#[test]
fn unknown_profile_is_not_found() {
    let db = mem_db();
    let vault = Arc::new(Vault::new(db.clone(), app_events::EventBus::new()));
    let svc = AutomationService::new(db.clone(), vault);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let snip = snippet("u1", "echo hi", false);
    AutomationRepo::new(db.clone()).snippet_save(&snip).unwrap();
    let _err = rt
        .block_on(svc.run("nope", &snip, &HashMap::new(), 5000, false))
        .unwrap_err();
    // The failed attempt IS recorded (connect_failed) — history is honest.
    let runs = svc.repo().runs_recent(10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].outcome, Outcome::ConnectFailed);
}

// ---------- REAL sshd: run + history + cap + timeout ----------

struct Fixture {
    db: app_db::Db,
    vault: Arc<Vault>,
    profile_id: String,
}

/// Real sshd + pinned host key. The sshd child and its key dir MUST stay
/// alive for the whole test: per-connection sshd children re-exec and
/// reload the host key from disk — if the dir is dropped they fall back to
/// /etc/ssh keys (and Drop would kill the listener mid-run anyway). The
/// fixture (and its tempdir) are intentionally forgotten: the test process
/// is short-lived; leaked listeners are reaped by the sudo-kill helper.
fn sshd_fixture() -> Fixture {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let port = sshd.port;
    let user = sshd.user;
    let password = sshd.password.clone();
    let host_key_path = sshd.host_key_path.clone();
    std::mem::forget(sshd);
    let dir = tempfile::tempdir().unwrap();
    let db = app_db::Db::open(dir.path().join("a.db")).unwrap();
    let vault = Arc::new(Vault::new(db.clone(), app_events::EventBus::new()));
    let provider = PassphraseKeyProvider::new(SecretString::from("auto-test-pass-2026")).unwrap();
    vault.create(&provider).unwrap();
    // Pinned STRICT policy: the fixture's freshly generated host key is
    // fingerprinted locally (ssh-keygen -lf) and pinned. This avoids the
    // known_hosts TOFU dance entirely (its `key-changed` alarm fires whenever
    // two fixture sshds share the (host, port) space; ports are recycled).
    let secret_id = vault
        .store("password", "auto", password.as_bytes())
        .unwrap();
    let pub_key = host_key_path.with_extension("pub");
    let kg = std::process::Command::new("ssh-keygen")
        .args(["-lf", &pub_key.to_string_lossy()])
        .output()
        .expect("ssh-keygen -lf");
    let stdout = String::from_utf8_lossy(&kg.stdout);
    let fp = stdout
        .split_whitespace()
        .find(|t| t.starts_with("SHA256:"))
        .expect("fingerprint in ssh-keygen output")
        .to_string();
    let security = SecurityConfig {
        host_key_policy: connection_manager::profile::HostKeyPolicy::Strict,
        pinned_fingerprint: Some(fp),
        ..Default::default()
    };
    let profile = ConnectionProfile::new(
        "auto-profile-1".into(),
        "automation fixture".into(),
        HostSpec::parse("127.0.0.1").unwrap(),
        port,
        ProtocolType::Ssh,
        user.to_string(),
        AuthConfig::Password { secret_id },
        TransportConfig::Tcp,
        security,
        TimeoutConfig::default(),
    )
    .unwrap();
    connection_manager::profile_store::ProfileStore::new(db.clone())
        .save(&profile)
        .unwrap();
    Fixture {
        db,
        vault,
        profile_id: profile.id,
    }
}

#[test]
fn dangerous_with_confirm_runs() {
    let f = sshd_fixture();
    let svc = AutomationService::new(f.db.clone(), f.vault.clone());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let snip = snippet("d2", "echo boom", true);
    AutomationRepo::new(f.db.clone())
        .snippet_save(&snip)
        .unwrap();
    let res = rt
        .block_on(svc.run(&f.profile_id, &snip, &HashMap::new(), 15000, true))
        .expect("confirmed dangerous runs");
    assert_eq!(res.exit_code, Some(0));
    assert!(res.output.contains("boom"), "got: {:?}", res.output);
}

#[test]
fn timeout_maps_to_timeout_outcome() {
    let f = sshd_fixture();
    let svc = AutomationService::new(f.db.clone(), f.vault.clone());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let snip = snippet("t1", "sleep 5", false);
    AutomationRepo::new(f.db.clone())
        .snippet_save(&snip)
        .unwrap();
    let err = rt
        .block_on(svc.run(&f.profile_id, &snip, &HashMap::new(), 1000, false))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Timeout);
    // History row recorded as timed_out with NO exit code (honest: unknown).
    let runs = svc.repo().runs_recent(10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].outcome, Outcome::TimedOut);
    assert!(runs[0].exit_code.is_none());
}

#[test]
fn run_records_history_round_trip() {
    let f = sshd_fixture();
    let svc = AutomationService::new(f.db.clone(), f.vault.clone());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut vars = HashMap::new();
    vars.insert("name".to_string(), "rs-auto".to_string());
    let snip = snippet("h1", "echo hello-${name}", false);
    AutomationRepo::new(f.db.clone())
        .snippet_save(&snip)
        .unwrap();
    let res = rt
        .block_on(svc.run(&f.profile_id, &snip, &vars, 15000, false))
        .expect("real run");
    assert_eq!(res.exit_code, Some(0));
    let runs = svc.repo().runs_recent(10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].outcome, Outcome::Completed);
    assert_eq!(runs[0].exit_code, Some(0));
    assert_eq!(runs[0].snippet_id.as_deref(), Some("h1"));
    assert!(runs[0].output.contains("hello-rs-auto"));
}

#[test]
fn oversized_output_is_truncated() {
    let f = sshd_fixture();
    let svc = AutomationService::new(f.db.clone(), f.vault.clone());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // > 256 KiB of output; the cap must cut it and set the marker.
    let snip = snippet("big", "head -c 300000 /dev/zero | tr '\\0' 'a'", false);
    AutomationRepo::new(f.db.clone())
        .snippet_save(&snip)
        .unwrap();
    let res = rt
        .block_on(svc.run(&f.profile_id, &snip, &HashMap::new(), 30000, false))
        .expect("big run");
    assert!(res.truncated, "marker set");
    assert!(res.output.len() <= MAX_OUTPUT_BYTES);
    let runs = svc.repo().runs_recent(5).unwrap();
    assert!(runs[0].truncated);
}

// ---------- repo CRUD ----------

#[test]
fn snippet_crud_round_trip() {
    let db = mem_db();
    let repo = AutomationRepo::new(db.clone());
    let mut snip = snippet("c1", "uptime", false);
    snip.variables = vec!["x".into()];
    let id = repo.snippet_save(&snip).unwrap();
    assert_eq!(id, "c1");
    let got = repo.snippet_get("c1").unwrap().unwrap();
    assert_eq!(got.command, "uptime");
    assert_eq!(got.variables, vec!["x"]);
    let updated = Snippet {
        command: "w".into(),
        updated_at: 5,
        ..got.clone()
    };
    repo.snippet_save(&updated).unwrap();
    assert_eq!(repo.snippet_get("c1").unwrap().unwrap().command, "w");
    assert_eq!(repo.snippets().unwrap().len(), 1);
    repo.snippet_delete("c1").unwrap();
    assert!(repo.snippet_get("c1").unwrap().is_none());
}

#[test]
fn run_rows_survive_snippet_deletion_set_null() {
    let db = mem_db();
    let repo = AutomationRepo::new(db.clone());
    repo.snippet_save(&snippet("s1", "true", false)).unwrap();
    let row = RunRow {
        id: 0,
        snippet_id: Some("s1".into()),
        profile_id: "p1".into(),
        started_at: 1,
        finished_at: Some(2),
        exit_code: Some(0),
        output: "ok".into(),
        truncated: false,
        outcome: Outcome::Completed,
    };
    repo.run_insert(&row).unwrap();
    repo.snippet_delete("s1").unwrap();
    let runs = repo.runs_recent(5).unwrap();
    assert_eq!(runs.len(), 1, "history survives snippet deletion");
    assert!(runs[0].snippet_id.is_none(), "ON DELETE SET NULL");
}
// ---------- P7-04: scheduler ----------

fn task(
    snippet_id: &str,
    interval_s: i64,
    next_run_at: i64,
    allow_dangerous: bool,
) -> ScheduledTask {
    ScheduledTask {
        id: None,
        snippet_id: snippet_id.into(),
        profile_id: "auto-profile-1".into(),
        interval_s,
        enabled: true,
        allow_scheduled_dangerous: allow_dangerous,
        last_run_at: None,
        next_run_at,
    }
}

fn block_tick(svc: &AutomationService) -> usize {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(svc.tick())
        .unwrap()
}

#[test]
fn tick_runs_due_task_once_and_reschedules_with_catchup() {
    let f = sshd_fixture();
    let svc = AutomationService::new(f.db.clone(), f.vault.clone());
    let repo = AutomationRepo::new(f.db.clone());
    repo.snippet_save(&snippet("sch1", "echo tick-run", false))
        .unwrap();
    // Due 10 minutes ago on a 60 s interval: catch-up must run it ONCE and
    // land the next boundary in the future (no stacking).
    let now = now_unix_test();
    let due = now - 600;
    let saved = repo.task_save(&task("sch1", 60, due, false)).unwrap();
    let ran = block_tick(&svc);
    assert_eq!(ran, 1, "exactly one run despite 10 missed intervals");
    let runs = repo.runs_recent(10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].outcome, Outcome::Completed);
    assert!(runs[0].output.contains("tick-run"));
    let tasks = repo.tasks().unwrap();
    assert_eq!(tasks.len(), 1);
    let t = &tasks[0];
    assert_eq!(t.id.as_deref(), Some(saved.as_str()));
    assert_eq!(t.last_run_at, Some(now), "last_run_at = tick now");
    // next boundary anchored on the DUE time, not on completion:
    let expected_next = due + 60 * ((now - due) / 60 + 1);
    assert_eq!(t.next_run_at, expected_next);
    assert!(t.next_run_at > now, "next boundary is in the future");
    // Second tick right away: nothing due → no extra runs (no stacking).
    assert_eq!(block_tick(&svc), 0);
    assert_eq!(repo.runs_recent(10).unwrap().len(), 1);
}

#[test]
fn tick_skips_disabled_tasks() {
    let f = sshd_fixture();
    let svc = AutomationService::new(f.db.clone(), f.vault.clone());
    let repo = AutomationRepo::new(f.db.clone());
    repo.snippet_save(&snippet("dis1", "echo nope", false))
        .unwrap();
    let mut t = task("dis1", 5, now_unix_test() - 100, false);
    t.enabled = false;
    repo.task_save(&t).unwrap();
    assert_eq!(block_tick(&svc), 0, "disabled tasks never fire");
    assert!(repo.runs_recent(5).unwrap().is_empty());
}

#[test]
fn dangerous_without_allow_records_skipped_row() {
    let f = sshd_fixture();
    let svc = AutomationService::new(f.db.clone(), f.vault.clone());
    let repo = AutomationRepo::new(f.db.clone());
    repo.snippet_save(&snippet("dng1", "echo boom", true))
        .unwrap();
    repo.task_save(&task("dng1", 60, now_unix_test() - 10, false))
        .unwrap();
    assert_eq!(block_tick(&svc), 1, "attempt counted");
    let runs = repo.runs_recent(10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].outcome, Outcome::SkippedConfirmation);
    assert_eq!(runs[0].exit_code, None);
    assert!(runs[0].output.is_empty(), "nothing executed");
    // Schedule still advanced.
    assert!(repo.tasks().unwrap()[0].last_run_at.is_some());
}

#[test]
fn dangerous_with_allow_executes_on_schedule() {
    let f = sshd_fixture();
    let svc = AutomationService::new(f.db.clone(), f.vault.clone());
    let repo = AutomationRepo::new(f.db.clone());
    repo.snippet_save(&snippet("dng2", "echo scheduled-boom", true))
        .unwrap();
    repo.task_save(&task("dng2", 60, now_unix_test() - 10, true))
        .unwrap();
    assert_eq!(block_tick(&svc), 1);
    let runs = repo.runs_recent(10).unwrap();
    assert_eq!(runs[0].outcome, Outcome::Completed);
    assert!(runs[0].output.contains("scheduled-boom"), "ran for real");
}

#[test]
fn task_with_deleted_snippet_cascades_away() {
    // Schema-level honesty (migration 0005): scheduled_tasks.snippet_id is
    // `ON DELETE CASCADE`, so deleting a snippet removes its tasks — the
    // scheduler can never loop on a dangling reference. The tick() reaper
    // (`task_delete` on a missing snippet) stays as belt-and-braces for any
    // row that predates the FK or lands via a non-cascading write path.
    let f = sshd_fixture();
    let svc = AutomationService::new(f.db.clone(), f.vault.clone());
    let repo = AutomationRepo::new(f.db.clone());
    repo.snippet_save(&snippet("gone1", "true", false)).unwrap();
    let tid = repo
        .task_save(&task("gone1", 60, now_unix_test() - 10, false))
        .unwrap();
    repo.snippet_delete("gone1").unwrap();
    assert!(repo.task_get(&tid).unwrap().is_none(), "task cascaded away");
    assert!(repo.tasks().unwrap().is_empty());
    assert_eq!(block_tick(&svc), 0, "nothing due → nothing runs");
    assert!(repo.runs_recent(5).unwrap().is_empty());
}

fn now_unix_test() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

// ---------- P7-05 review fixes: settings-driven scheduled timeout, UTF-8 ----------

fn test_settings(db: app_db::Db) -> settings_engine::SettingsEngine {
    settings_engine::SettingsEngine::new(
        db,
        app_events::EventBus::new(),
        remote_studio_core::settings_defs::builtin_defs(),
    )
    .unwrap()
}

/// The scheduler must honor `automation.timeout_ms` (review P2: the old
/// hardcoded `MIN_TIMEOUT_MS.max(1_000)` ceiling turned every real scheduled
/// job into TimedOut while the identical manual run honored the setting).
#[test]
fn scheduled_run_uses_timeout_from_settings() {
    let f = sshd_fixture();
    let db = f.db.clone();
    let settings = test_settings(db.clone());
    // Global scope ignores the key; the engine reads the Global tier.
    settings
        .set(
            settings_engine::Scope::Global,
            settings_engine::ScopeKey::Profile(String::new()),
            "automation.timeout_ms",
            &serde_json::json!({"t":"int","v":5000}),
        )
        .unwrap();
    let svc = AutomationService::new(f.db.clone(), f.vault.clone()).with_settings(settings);
    let repo = AutomationRepo::new(f.db.clone());
    repo.snippet_save(&snippet("slp1", "sleep 2; echo done-slow", false))
        .unwrap();
    repo.task_save(&task("slp1", 60, now_unix_test() - 10, false))
        .unwrap();
    assert_eq!(block_tick(&svc), 1);
    let runs = repo.runs_recent(10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(
        runs[0].outcome,
        Outcome::Completed,
        "2 s job completes under the 5 s setting (TimedOut under the old hardcoded 1 s)"
    );
    assert!(runs[0].output.contains("done-slow"));
}

/// Multi-byte UTF-8 outside `${…}` must pass through byte-exact (review P1:
/// `bytes[i] as char` Latin-1 re-encoded every non-ASCII character).
#[test]
fn substitute_passes_utf8_through() {
    let vars: HashMap<String, String> = HashMap::new();
    let out = substitute("echo “café” → ✓ && grep 'путь'", &vars).unwrap();
    assert_eq!(out, "echo “café” → ✓ && grep 'путь'");
    // With a variable between two multi-byte literals.
    let mut vars = HashMap::new();
    vars.insert("dir".to_string(), "/data".to_string());
    let out = substitute("ls “${dir}/café”", &vars).unwrap();
    assert_eq!(out, "ls “/data/café”");
}
