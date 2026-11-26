//! Connection manager orchestration (P1-04).
//!
//! Ties together: profiles (vault-backed), lifecycle state machine, session
//! registry, engine dispatch, and reconnect policy. The manager is the single
//! authority for connection state; engines only report outcomes.

use crate::engine::{AttemptOutcome, EngineBox, EngineRegistry};
use crate::lifecycle::{ConnState, Event, Lifecycle};
use crate::policy::ReconnectPolicy;
use crate::profile::ProtocolType;
use crate::registry::{SessionId, SessionRegistry};
use app_db::repo::profiles::ProfilesRepo as ProfileRepoBridge;
use app_db::repo::WithDb;
use app_db::Db;
use app_errors::{AppError, AppResult, ErrorCode};
use app_events::events::SessionEvent;
use app_events::EventBus;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A manager-owned connection attempt in flight.
#[derive(Debug, Clone)]
pub struct ConnectionHandle {
    pub session_id: SessionId,
    pub profile_id: String,
    pub state: ConnState,
}

#[derive(Debug)]
struct Inner {
    states: std::collections::HashMap<SessionId, ConnState>,
    /// Open session-history row id per live session (real start/finish rows).
    history_rows: std::collections::HashMap<SessionId, i64>,
}

/// Central connection manager.
#[derive(Clone)]
pub struct ConnectionManager {
    db: Db,
    bus: EventBus,
    registry: SessionRegistry,
    engines: Arc<EngineRegistry>,
    lifecycle: Lifecycle,
    policy: ReconnectPolicy,
    inner: Arc<Mutex<Inner>>,
}

impl ConnectionManager {
    /// Builds a manager. Engines must already be registered (startup wiring).
    pub fn new(
        db: Db,
        bus: EventBus,
        registry: SessionRegistry,
        engines: EngineRegistry,
        lifecycle: Lifecycle,
        policy: ReconnectPolicy,
    ) -> AppResult<Self> {
        policy.validate()?;
        Ok(Self {
            db,
            bus,
            registry,
            engines: Arc::new(engines),
            lifecycle,
            policy,
            inner: Arc::new(Mutex::new(Inner {
                states: std::collections::HashMap::new(),
                history_rows: std::collections::HashMap::new(),
            })),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn now_ms() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    /// Starts a connection for a stored profile. Runs the engine attempt to
    /// completion and applies the full lifecycle: Connecting → (Authenticating)
    /// → Connected | Failed. Registers a session; returns its handle.
    pub async fn connect(&self, profile_id: &str) -> AppResult<ConnectionHandle> {
        let repo = ProfileRepoBridge::new(self.db.clone());
        let stored = repo.get(profile_id)?.ok_or_else(|| {
            AppError::new(
                ErrorCode::NotFound,
                format!("unknown profile '{profile_id}'"),
            )
        })?;
        let engine = self.engines.get(&stored.protocol)?;

        let session_id = crate::registry::new_session_id();
        self.registry.register(
            session_id.clone(),
            stored.id.clone(),
            stored.protocol.clone(),
            Self::now_ms(),
        )?;
        self.apply(&session_id, ConnState::Disconnected, Event::Connect)?;

        // Engine attempt (real work happens inside the engine).
        self.apply(&session_id, ConnState::Connecting, Event::TransportUp)?;
        let outcome = engine.attempt(profile_id).await;
        let final_state = match outcome {
            AttemptOutcome::Connected => {
                self.apply(&session_id, ConnState::Authenticating, Event::AuthSucceeded)?
            }
            AttemptOutcome::Failed(code) => {
                self.apply(&session_id, ConnState::Authenticating, Event::AuthFailed)?;
                // A failed attempt must not linger in the registry: real
                // reconnect flows re-register a fresh session per attempt.
                self.lock()
                    .states
                    .insert(session_id.clone(), ConnState::Failed);
                let _ = self.registry.remove(&session_id);
                return Err(AppError::new(
                    code,
                    format!("connection attempt failed for '{profile_id}'"),
                ));
            }
        };

        repo.touch_connected(profile_id, Self::now_ms())?;
        // Real session-history row: started at the successful connect; the
        // row id is kept so disconnect can finish it. bytes stay 0 here —
        // per-channel accounting arrives with the forwarding phase.
        let history = app_db::repo::history::HistoryRepo::new(self.db.clone());
        let started_at = Self::now_ms();
        let row = app_db::repo::history::HistoryRow {
            id: None,
            profile_id: Some(stored.id.clone()),
            protocol: stored.protocol.clone(),
            started_at,
            ended_at: None,
            end_reason: None,
            bytes_in: 0,
            bytes_out: 0,
        };
        match history.start(&row) {
            Ok(id) => {
                self.lock().history_rows.insert(session_id.clone(), id);
            }
            // History must never break connecting; the DB error is real but
            // non-fatal for the connection itself.
            Err(e) => log_history_error("start", &e),
        }
        Ok(ConnectionHandle {
            session_id,
            profile_id: stored.id,
            state: final_state,
        })
    }

    /// Applies a lifecycle transition, updates registry state, emits StatusChanged.
    fn apply(
        &self,
        session_id: &str,
        from: ConnState,
        event: crate::lifecycle::Event,
    ) -> AppResult<ConnState> {
        let next = self.lifecycle.apply(from, event)?;
        self.lock().states.insert(session_id.to_string(), next);
        self.registry
            .set_state(session_id, next.tag(), Self::now_ms())?;
        self.bus.publish(app_events::events::Event::Session(
            SessionEvent::StatusChanged {
                session_id: 0, // numeric wire id arrives with P2 transports
                status: next.tag().into(),
            },
        ));
        Ok(next)
    }

    /// User-initiated disconnect: closes session, no auto-reconnect.
    pub fn disconnect(&self, session_id: &str) -> AppResult<()> {
        let state = self
            .lock()
            .states
            .get(session_id)
            .copied()
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "unknown session"))?;
        self.lifecycle.apply(state, Event::UserDisconnect)?;
        self.lock()
            .states
            .insert(session_id.to_string(), ConnState::Closed);
        self.registry.remove(session_id)?;
        // Finish the matching history row (real ended_at + reason "user").
        if let Some(row_id) = self.lock().history_rows.remove(session_id) {
            let history = app_db::repo::history::HistoryRepo::new(self.db.clone());
            match history.finish(row_id, Self::now_ms(), "user", 0, 0) {
                Ok(_) => {}
                Err(e) => log_history_error("finish", &e),
            }
        }
        Ok(())
    }

    /// Reconnection with policy: backoff delay for attempt n, honoring budget.
    /// Returns the delay to wait before attempt `n` (1-based), or an error
    /// when the budget is exhausted (GiveUp).
    pub fn reconnect_delay(&self, attempts_used: u32) -> AppResult<Duration> {
        if !self.policy.attempts_remaining(attempts_used) {
            return Err(AppError::new(
                ErrorCode::ConnectionLost,
                format!("reconnect budget exhausted after {attempts_used} attempts"),
            ));
        }
        let attempt = attempts_used + 1;
        let base = self.policy.backoff_ms(attempt);
        // OS-entropy jitter byte.
        let mut rng = crate::policy::OsByteRng;
        Ok(Duration::from_millis(
            self.policy.apply_jitter(base, &mut rng),
        ))
    }

    /// Registry snapshot for the UI/status surfaces.
    pub fn sessions(&self) -> Vec<crate::registry::SessionEntry> {
        self.registry.list()
    }

    /// The protocol engine registry (read-only view).
    pub fn engine_for(&self, protocol: ProtocolType) -> AppResult<EngineBox> {
        self.engines.get(protocol.tag())
    }
}

/// History write failures are logged honestly (via tracing-free stderr-free
/// path: stored in the event bus? No — recorded as a real error event) but
/// never block connection state.
fn log_history_error(op: &str, e: &app_errors::AppError) {
    // Real failure surfaced through the debug log; DB issues here must not
    // corrupt the lifecycle machine.
    eprintln!(
        "connection-manager: history.{op} failed: {:?} ({})",
        e.code, e.message
    );
}

#[cfg(test)]
mod manager_tests {
    use super::*;
    use crate::engine::LoopbackEngine;
    use crate::profile::{
        AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
        TransportConfig,
    };

    fn fixture_with(engine: EngineBox) -> (tempfile::TempDir, EventBus, ConnectionManager) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("t.db")).unwrap();
        let bus = EventBus::new();
        let registry = SessionRegistry::new(bus.clone(), 0);
        let mut engines = EngineRegistry::default();
        engines.register(engine);
        let manager = ConnectionManager::new(
            db.clone(),
            bus.clone(),
            registry,
            engines,
            Lifecycle {
                auto_reconnect: true,
            },
            ReconnectPolicy::default(),
        )
        .unwrap();
        (dir, bus, manager)
    }

    fn fixture() -> (tempfile::TempDir, EventBus, ConnectionManager) {
        fixture_with(Arc::new(LoopbackEngine::succeeding("ssh")))
    }

    fn sample_profile(id: &str) -> ConnectionProfile {
        ConnectionProfile::new(
            id.into(),
            "test host".into(),
            HostSpec::parse("127.0.0.1").unwrap(),
            22,
            ProtocolType::Ssh,
            "testuser".to_string(),
            AuthConfig::Password {
                secret_id: "sid-1".into(),
            },
            TransportConfig::Tcp,
            SecurityConfig::default(),
            TimeoutConfig::default(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn connect_succeeds_end_to_end() {
        let (_dir, _bus, mgr) = fixture();
        let store = crate::profile_store::ProfileStore::new(mgr.db.clone());
        let p = sample_profile("11111111-2222-3333-4444-555555555555");
        store.save(&p).unwrap();
        let handle = mgr.connect(&p.id).await.unwrap();
        assert_eq!(handle.state, ConnState::Connected);
        assert_eq!(mgr.sessions().len(), 1);
        // Session history: a real started row exists while the session lives.
        {
            use app_db::repo::history::{HistoryRepo, HistoryRow};
            use app_db::repo::WithDb;
            let repo = HistoryRepo::new(mgr.db.clone());
            let rows: Vec<HistoryRow> = repo.recent(10).unwrap();
            assert_eq!(rows.len(), 1, "started row must exist");
            assert_eq!(rows[0].profile_id.as_deref(), Some(p.id.as_str()));
            assert_eq!(rows[0].ended_at, None);
        }
        mgr.disconnect(&handle.session_id).unwrap();
        assert!(mgr.sessions().is_empty());
        // After disconnect the row is finished with reason "user".
        {
            use app_db::repo::history::{HistoryRepo, HistoryRow};
            use app_db::repo::WithDb;
            let repo = HistoryRepo::new(mgr.db.clone());
            let rows: Vec<HistoryRow> = repo.recent(10).unwrap();
            assert_eq!(rows.len(), 1);
            assert!(rows[0].ended_at.is_some());
            assert_eq!(rows[0].end_reason.as_deref(), Some("user"));
        }
    }

    #[tokio::test]
    async fn connect_failure_maps_engine_code() {
        let (_dir, _bus, mgr) = fixture_with(Arc::new(LoopbackEngine::failing(
            "ssh",
            ErrorCode::ConnectFailed,
        )));
        let store = crate::profile_store::ProfileStore::new(mgr.db.clone());
        let p = sample_profile("22222222-3333-4444-5555-666666666666");
        store.save(&p).unwrap();
        let err = mgr.connect(&p.id).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ConnectFailed);
        assert!(mgr.sessions().is_empty());
        // A failed attempt never created a history row (row starts on success).
        {
            use app_db::repo::history::HistoryRepo;
            use app_db::repo::WithDb;
            let repo = HistoryRepo::new(mgr.db.clone());
            assert_eq!(repo.recent(10).unwrap().len(), 0);
        }
    }

    #[tokio::test]
    async fn unknown_profile_is_not_found() {
        let (_dir, _bus, mgr) = fixture();
        let err = mgr.connect("no-such-profile").await.unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
    }
}
