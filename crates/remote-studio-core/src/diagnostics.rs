//! Diagnostics subsystem (P8-02): persistent bus subscriber persisting raised
//! application errors (`Event::Error(ErrorEvent::Raised)`) into a bounded
//! app-db log, plus query/clear APIs for the UI.
//!
//! Design decisions (D-047):
//! - The subscriber runs on its own OS thread with a standard channel, NOT a
//!   tokio task: the service must survive the tokio runtime's lifecycle and
//!   persist errors even while no session machinery runs. The bus Receiver is
//!   async; a dedicated single-threaded tokio runtime (small, parked) drives
//!   `recv()` on that thread. Capacity is enforced by the DB cap (trim to
//!   `CAP` rows after every insert) — the bus's own 512-cap drop-oldest policy
//!   still bounds in-memory backlog.
//! - `logging.level` (Global enum, default `warn`) is read at capture time:
//!   only `Raised` errors whose code severity is >= the configured level are
//!   persisted. Severity mapping: error > warn > info > debug. Errors from
//!   codes that have no severity mapping (Database, Internal, ...) count as
//!   `error` (persist always unless level is above error, which is not
//!   representable).
//! - Never re-publishes; never called from retry loops (publish sites are the
//!   bridge error wrappers only, see `bridge::error_event`).

use app_db::repo::diagnostics::{DiagnosticsRepo, LogFilter};
use app_db::repo::WithDb;
use app_events::{Category, ErrorEvent, Event, EventBus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Maximum persisted rows. Insert path trims to this after every append.
pub const CAP: u32 = 2_000;

/// Severity rank for the storage filter (higher = more severe), keyed on the
/// wire tag (`bridge::error_code_tag` output).
fn severity_rank(tag: &str) -> u8 {
    match tag {
        // User-actionable input/config issues: informational.
        "InvalidInput" | "AlreadyExists" | "ProfileInvalid" | "PermissionDenied" => 1,
        // Expected operational outcomes: warn.
        "NotFound" | "Timeout" | "Cancelled" | "SessionLimit" | "ResourceLimit" => 2,
        // Everything else (ConnectFailed, AuthFailed, VaultLocked, Database,
        // Internal, ConnectionLost, …) is a real malfunction.
        _ => 3,
    }
}

fn level_rank(level: &str) -> u8 {
    match level {
        "debug" => 0,
        "info" => 1,
        "warn" => 2,
        // Unknown/`error` values store everything.
        _ => 3,
    }
}

/// Persisted diagnostics service. One per runtime; `spawn()` attaches the
/// background subscriber thread.
pub struct DiagnosticsService {
    db: app_db::Db,
    settings: Mutex<Option<settings_engine::SettingsEngine>>,
    running: AtomicBool,
}

impl DiagnosticsService {
    pub fn new(db: app_db::Db) -> Self {
        Self {
            db,
            settings: Mutex::new(None),
            running: AtomicBool::new(false),
        }
    }

    /// Attaches the settings engine for the `logging.level` filter. Optional:
    /// without it every `Raised` error is persisted (default policy).
    pub fn with_settings(self, settings: settings_engine::SettingsEngine) -> Self {
        *self.settings.lock().expect("settings lock") = Some(settings);
        self
    }

    fn level(&self) -> u8 {
        match &*self.settings.lock().expect("settings lock") {
            Some(s) => s
                .get_effective(None, None, "logging.level")
                .ok()
                .and_then(|eff| match &eff.value {
                    serde_json::Value::Object(m) => match m.get("v") {
                        Some(serde_json::Value::String(v)) => Some(level_rank(v)),
                        _ => None,
                    },
                    _ => None,
                })
                .unwrap_or_else(|| level_rank("warn")),
            None => level_rank("warn"),
        }
    }

    /// Persists one error synchronously (called by the subscriber thread).
    /// Returns whether the row was stored (level filter may skip).
    fn capture(
        &self,
        code: &str,
        message: &str,
        profile_id: Option<&str>,
        session_id: Option<u64>,
        ts_ms: i64,
    ) -> bool {
        // The wire carries the code TAG (e.g. `ConnectFailed`); severity is
        // keyed on that tag.
        if severity_rank(code) < self.level() {
            return false;
        }
        let repo = DiagnosticsRepo::new(self.db.clone());
        if repo
            .insert(
                ts_ms,
                "error",
                code,
                message,
                profile_id,
                session_id.map(|s| s as i64),
            )
            .is_err()
        {
            return false;
        }
        // Cap enforcement (best-effort; a failed trim never drops the row).
        let _ = repo.trim_to(CAP);
        true
    }

    /// Starts the background subscriber on `bus` (`Category::Error`). Idempotent.
    /// Blocks until the subscriber thread is subscribed, so a publish issued
    /// immediately after `spawn` is guaranteed to be observed.
    pub fn spawn(self: &Arc<Self>, bus: EventBus) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let svc = Arc::clone(self);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("diagnostics-subscriber".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("diagnostics subscriber runtime");
                rt.block_on(async move {
                    let mut event_rx = bus.subscribe(&[Category::Error]);
                    // Subscribed: release the caller.
                    let _ = tx.send(());
                    loop {
                        match event_rx.recv().await {
                            Ok(Event::Error(ErrorEvent::Raised {
                                code,
                                message,
                                profile_id,
                                session_id,
                            })) => {
                                let ts_ms = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_millis() as i64)
                                    .unwrap_or(0);
                                svc.capture(
                                    &code,
                                    &message,
                                    profile_id.as_deref(),
                                    session_id,
                                    ts_ms,
                                );
                            }
                            Ok(_) => continue,
                            // Bus closed (runtime teardown): stop.
                            Err(_) => break,
                        }
                    }
                });
            })
            .expect("spawn diagnostics subscriber");
        // Handshake (bounded; thread panic would hang without the timeout).
        let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
    }

    /// Query rows newest-first.
    pub fn logs(
        &self,
        filter: &LogFilter,
        limit: u32,
    ) -> app_errors::AppResult<Vec<app_db::repo::diagnostics::DiagnosticRow>> {
        DiagnosticsRepo::new(self.db.clone()).logs(filter, limit)
    }

    /// Deletes all rows.
    pub fn clear(&self) -> app_errors::AppResult<usize> {
        DiagnosticsRepo::new(self.db.clone()).clear()
    }
}

impl Drop for DiagnosticsService {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        // The subscriber thread ends when the bus is dropped (sender count 0
        // → recv returns Closed → Err → break).
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_db::Db;
    use app_events::EventBus;
    use settings_engine::{Scope, ScopeKey, SettingsEngine};
    use std::time::{Duration, Instant};

    fn svc() -> Arc<DiagnosticsService> {
        Arc::new(DiagnosticsService::new(Db::open_in_memory().expect("db")))
    }

    fn svc_with_level(db: app_db::Db, level: &str) -> DiagnosticsService {
        let bus = EventBus::new();
        let engine = SettingsEngine::new(db.clone(), bus, crate::settings_defs::builtin_defs())
            .expect("engine");
        engine
            .set(
                Scope::Global,
                ScopeKey::Profile(String::new()),
                "logging.level",
                &serde_json::json!({"t":"enum","v":level}),
            )
            .expect("set level");
        DiagnosticsService::new(db).with_settings(engine)
    }

    #[test]
    fn capture_persists_and_trims_to_cap() {
        let s = svc();
        for i in 0..50u64 {
            assert!(s.capture("Timeout", &format!("m{i}"), None, Some(i), 1_000 + i as i64));
        }
        let rows = s.logs(&Default::default(), 100).expect("logs");
        assert_eq!(rows.len(), 50);
        assert_eq!(rows[0].message, "m49"); // newest first
        assert_eq!(rows[0].code, "Timeout");
    }

    #[test]
    fn level_filter_matches_severity_matrix() {
        let db = Db::open_in_memory().expect("db");
        let s = svc_with_level(db, "warn");
        // info-class tag skipped at warn.
        assert!(!s.capture("InvalidInput", "no", None, None, 1));
        // warn-class stored.
        assert!(s.capture("Timeout", "yes", None, None, 2));
        // error-class stored.
        assert!(s.capture("ConnectFailed", "yes", None, None, 3));
        let rows = s.logs(&Default::default(), 10).expect("logs");
        assert_eq!(rows.len(), 2);

        // At info, everything down to info-class is stored.
        let db = Db::open_in_memory().expect("db");
        let s = svc_with_level(db, "info");
        assert!(s.capture("InvalidInput", "yes", None, None, 1));
        assert!(s.capture("Cancelled", "yes", None, None, 2));
        assert_eq!(s.logs(&Default::default(), 10).expect("logs").len(), 2);

        // At error, only error-class is stored.
        let db = Db::open_in_memory().expect("db");
        let s = svc_with_level(db, "error");
        assert!(!s.capture("InvalidInput", "no", None, None, 1));
        assert!(!s.capture("Timeout", "no", None, None, 2));
        assert!(s.capture("Database", "yes", None, None, 3));
        assert_eq!(s.logs(&Default::default(), 10).expect("logs").len(), 1);
    }

    #[test]
    fn clear_removes_all_rows() {
        let s = svc();
        s.capture("Internal", "a", None, None, 1);
        s.capture("Internal", "b", None, None, 2);
        assert_eq!(s.logs(&Default::default(), 10).expect("logs").len(), 2);
        assert_eq!(s.clear().expect("clear"), 2);
        assert!(s.logs(&Default::default(), 10).expect("logs").is_empty());
    }

    #[test]
    fn spawn_subscriber_persists_published_errors() {
        let s = svc();
        let bus = EventBus::new();
        s.spawn(bus.clone());
        bus.publish(app_events::Event::Error(app_events::ErrorEvent::Raised {
            code: "ConnectFailed".into(),
            message: "tcp refused".into(),
            profile_id: Some("p1".into()),
            session_id: Some(7),
        }));
        // Subscriber is async; poll with bounded retries.
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let n = s.logs(&Default::default(), 10).expect("logs").len();
            if n >= 1 || Instant::now() > deadline {
                assert_eq!(n, 1, "subscriber did not persist published error");
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let row = &s.logs(&Default::default(), 10).expect("logs")[0];
        assert_eq!(row.code, "ConnectFailed");
        assert_eq!(row.profile_id.as_deref(), Some("p1"));
        assert_eq!(row.session_id, Some(7));
        assert!(row.ts_ms > 0);
    }
}
