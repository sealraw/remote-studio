//! Session registry: live-session bookkeeping, limits, cleanup (P1-04).

use app_errors::{AppError, AppResult, ErrorCode};
use app_events::events::{Event, SessionEvent};
use app_events::EventBus;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Identity of a live session.
pub type SessionId = String;

/// Generates a fresh session id (UUID-shaped via vault RNG helper).
pub fn new_session_id() -> SessionId {
    let mut b = [0u8; 16];
    if crate::random_bytes(&mut b).is_err() {
        b = [0u8; 16];
        b[15] = 1; // deterministic fallback only if OS entropy unavailable
    }
    let hex = |bytes: &[u8]| -> String { bytes.iter().map(|x| format!("{x:02x}")).collect() };
    format!(
        "{}-{}-{}-{}-{}",
        hex(&b[0..4]),
        hex(&b[4..6]),
        hex(&b[6..8]),
        hex(&b[8..10]),
        hex(&b[10..16])
    )
}
#[derive(Debug, Clone)]
pub struct SessionEntry {
    pub session_id: SessionId,
    pub profile_id: String,
    pub protocol_tag: String,
    pub started_at_ms: i64,
    pub last_activity_ms: i64,
    pub state_tag: String,
}

#[derive(Debug, Default)]
struct RegistryInner {
    sessions: HashMap<SessionId, SessionEntry>,
    max_sessions: usize,
}

/// Thread-safe registry of live sessions.
#[derive(Debug, Clone)]
pub struct SessionRegistry {
    inner: Arc<Mutex<RegistryInner>>,
    bus: EventBus,
}

impl SessionRegistry {
    /// Creates a registry with a max-sessions limit (limit 0 = unlimited).
    pub fn new(bus: EventBus, max_sessions: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(RegistryInner {
                sessions: HashMap::new(),
                max_sessions,
            })),
            bus,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RegistryInner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Registers a session; rejects when the limit is reached.
    pub fn register(
        &self,
        session_id: SessionId,
        profile_id: String,
        protocol_tag: String,
        now_ms: i64,
    ) -> AppResult<()> {
        let mut g = self.lock();
        if g.max_sessions > 0 && g.sessions.len() >= g.max_sessions {
            return Err(AppError::new(
                ErrorCode::SessionLimit,
                format!("session limit reached ({})", g.max_sessions),
            ));
        }
        if g.sessions.contains_key(&session_id) {
            return Err(AppError::new(
                ErrorCode::AlreadyExists,
                "session id already registered",
            ));
        }
        g.sessions.insert(
            session_id.clone(),
            SessionEntry {
                session_id: session_id.clone(),
                profile_id: profile_id.clone(),
                protocol_tag: protocol_tag.clone(),
                started_at_ms: now_ms,
                last_activity_ms: now_ms,
                state_tag: "connecting".into(),
            },
        );
        self.bus.publish(Event::Session(SessionEvent::Started {
            session_id: 0, // numeric wire id arrives with P2 transports
            profile_id,
            protocol: protocol_tag,
        }));
        Ok(())
    }

    /// Updates the lifecycle state tag of a session.
    pub fn set_state(&self, session_id: &str, state_tag: &str, now_ms: i64) -> AppResult<()> {
        let mut g = self.lock();
        let entry = g
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "unknown session"))?;
        entry.state_tag = state_tag.into();
        entry.last_activity_ms = now_ms;
        Ok(())
    }

    /// Marks activity (keeps staleness clock fresh).
    pub fn touch(&self, session_id: &str, now_ms: i64) -> AppResult<()> {
        let mut g = self.lock();
        let entry = g
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "unknown session"))?;
        entry.last_activity_ms = now_ms;
        Ok(())
    }

    /// Removes a session and emits SessionEnded.
    pub fn remove(&self, session_id: &str) -> AppResult<SessionEntry> {
        let mut g = self.lock();
        let entry = g
            .sessions
            .remove(session_id)
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "unknown session"))?;
        self.bus.publish(Event::Session(SessionEvent::Ended {
            session_id: 0, // numeric wire id arrives with P2 transports
            reason: "closed".into(),
        }));
        Ok(entry)
    }

    /// Snapshot of live sessions.
    pub fn list(&self) -> Vec<SessionEntry> {
        self.lock().sessions.values().cloned().collect()
    }

    /// Current live count.
    pub fn count(&self) -> usize {
        self.lock().sessions.len()
    }

    /// Sessions idle longer than `idle_for` relative to `now_ms`.
    pub fn stale_sessions(&self, now_ms: i64, idle_for: Duration) -> Vec<SessionId> {
        let cutoff = now_ms - idle_for.as_millis() as i64;
        self.lock()
            .sessions
            .values()
            .filter(|s| s.last_activity_ms < cutoff)
            .map(|s| s.session_id.clone())
            .collect()
    }
}

/// Monotonic instant helper for tests.
pub fn instant_now() -> Instant {
    Instant::now()
}

#[cfg(test)]
mod registry_tests {
    use super::*;
    use app_events::Category;

    fn bus_with_rx() -> (EventBus, app_events::Receiver) {
        let bus = EventBus::new();
        let rx = bus.subscribe(&[Category::Session]);
        (bus, rx)
    }

    #[test]
    fn register_limit_enforced() {
        let (bus, _rx) = bus_with_rx();
        let reg = SessionRegistry::new(bus, 2);
        reg.register("s1".into(), "p1".into(), "ssh".into(), 100)
            .unwrap();
        reg.register("s2".into(), "p1".into(), "vnc".into(), 100)
            .unwrap();
        let err = reg
            .register("s3".into(), "p1".into(), "ssh".into(), 100)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::SessionLimit);
        assert_eq!(reg.count(), 2);
    }

    #[test]
    fn duplicate_registration_rejected() {
        let (bus, _rx) = bus_with_rx();
        let reg = SessionRegistry::new(bus, 0);
        reg.register("s1".into(), "p1".into(), "ssh".into(), 100)
            .unwrap();
        assert_eq!(
            reg.register("s1".into(), "p1".into(), "ssh".into(), 100)
                .unwrap_err()
                .code,
            ErrorCode::AlreadyExists
        );
    }

    #[test]
    fn lifecycle_events_emitted() {
        let (bus, mut rx) = bus_with_rx();
        let reg = SessionRegistry::new(bus, 0);
        reg.register("s1".into(), "p1".into(), "ssh".into(), 100)
            .unwrap();
        reg.set_state("s1", "connected", 200).unwrap();
        reg.remove("s1").unwrap();
        let mut saw_started = false;
        let mut saw_ended = false;
        while let Some(Ok(ev)) = rx.try_recv() {
            match ev {
                Event::Session(SessionEvent::Started { .. }) => saw_started = true,
                Event::Session(SessionEvent::Ended { .. }) => saw_ended = true,
                _ => {}
            }
        }
        assert!(saw_started && saw_ended);
        assert_eq!(reg.count(), 0);
    }

    #[test]
    fn staleness_tracking() {
        let (bus, _rx) = bus_with_rx();
        let reg = SessionRegistry::new(bus, 0);
        reg.register("a".into(), "p".into(), "ssh".into(), 1_000)
            .unwrap();
        reg.register("b".into(), "p".into(), "ssh".into(), 1_000)
            .unwrap();
        reg.touch("b", 5_000).unwrap();
        let stale = reg.stale_sessions(6_000, Duration::from_secs(4));
        assert_eq!(stale, vec!["a".to_string()]);
    }

    #[test]
    fn unknown_session_ops_fail() {
        let (bus, _rx) = bus_with_rx();
        let reg = SessionRegistry::new(bus, 0);
        assert_eq!(
            reg.set_state("nope", "connected", 1).unwrap_err().code,
            ErrorCode::NotFound
        );
        assert_eq!(reg.remove("nope").unwrap_err().code, ErrorCode::NotFound);
    }
}
