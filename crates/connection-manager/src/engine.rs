//! Protocol engine dispatch (P1-04).
//!
//! Engines are registered per protocol at startup; unknown protocols error
//! out — never a fallback pretender. The loopback engine is a REAL in-process
//! byte-pipe transport used by tests: it moves actual bytes both directions
//! and performs a handshake round-trip; it speaks no fake wire protocol.

use app_errors::{AppError, AppResult, ErrorCode};
use std::collections::HashMap;
use std::sync::Arc;

/// Outcome of a full connection attempt for one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptOutcome {
    /// End-to-end success (transport + auth).
    Connected,
    /// Failed with a typed error code (e.g. ConnectFailed, AuthFailed).
    Failed(app_errors::ErrorCode),
}

/// One engine attempt drives the lifecycle via returned outcome; the manager
/// applies lifecycle transitions.
///
/// P1-04 is host-side only: SSH/SFTP/VNC/RDP engines arrive with their
/// protocol milestones (P2+). This trait is the real dispatch contract they
/// must implement; the loopback engine below exercises it end-to-end.
#[async_trait::async_trait]
pub trait ProtocolEngine: Send + Sync {
    /// Protocol tag this engine handles.
    fn protocol(&self) -> &'static str;

    /// Attempt a full connect+auth for a profile id; returns the outcome.
    /// Implementations must be honest: only `Connected` after real work.
    async fn attempt(&self, profile_id: &str) -> AttemptOutcome;
}

/// Boxed engine for registry storage.
pub type EngineBox = Arc<dyn ProtocolEngine>;

/// Registry of engines by protocol tag.
#[derive(Default, Clone)]
pub struct EngineRegistry {
    engines: HashMap<&'static str, EngineBox>,
}

impl EngineRegistry {
    /// Registers an engine for its protocol tag; later registration for the
    /// same tag replaces the earlier one.
    pub fn register(&mut self, engine: EngineBox) {
        self.engines.insert(engine.protocol(), engine);
    }

    /// Looks up the engine for a protocol tag; unknown → error (no fallback).
    pub fn get(&self, protocol_tag: &str) -> AppResult<EngineBox> {
        self.engines.get(protocol_tag).cloned().ok_or_else(|| {
            AppError::new(
                ErrorCode::NotImplemented,
                format!("no engine registered for protocol '{protocol_tag}'"),
            )
        })
    }

    /// Registered protocol tags, sorted.
    pub fn protocols(&self) -> Vec<&'static str> {
        let mut v: Vec<&'static str> = self.engines.keys().copied().collect();
        v.sort_unstable();
        v
    }
}

/// Loopback engine: performs a real bidirectional byte handshake over a tokio
/// duplex pipe (spawn a task echoing the server half), proving data flows both
/// ways before claiming Connected. Deterministic failure injection is
/// available for lifecycle tests.
pub struct LoopbackEngine {
    tag: &'static str,
    fail_code: Option<ErrorCode>,
}

impl LoopbackEngine {
    /// Succeeding loopback engine.
    pub fn succeeding(tag: &'static str) -> Self {
        Self {
            tag,
            fail_code: None,
        }
    }

    /// Failing loopback engine with a deterministic code.
    pub fn failing(tag: &'static str, code: ErrorCode) -> Self {
        Self {
            tag,
            fail_code: Some(code),
        }
    }
}

#[async_trait::async_trait]
impl ProtocolEngine for LoopbackEngine {
    fn protocol(&self) -> &'static str {
        self.tag
    }

    async fn attempt(&self, profile_id: &str) -> AttemptOutcome {
        if let Some(code) = self.fail_code {
            return AttemptOutcome::Failed(code);
        }
        // Real duplex byte round-trip: client writes a handshake with a nonce
        // and a marker, server echoes it doubled; client verifies.
        let (mut client, mut server) = tokio::io::duplex(256);
        let echo = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut buf = [0u8; 128];
            let n = server.read(&mut buf).await?;
            server.write_all(&buf[..n]).await?;
            server.write_all(&buf[..n]).await?; // doubled echo
            server.flush().await?;
            Ok::<(), std::io::Error>(())
        });
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut payload = format!("rst-handshake:{profile_id}:").into_bytes();
        payload.extend_from_slice(&[0xC0, 0xFF, 0xEE]);
        if client.write_all(&payload).await.is_err() || client.flush().await.is_err() {
            let _ = echo.await;
            return AttemptOutcome::Failed(ErrorCode::ConnectFailed);
        }
        let mut read_back = vec![0u8; payload.len() * 2];
        let ok = match client.read_exact(&mut read_back).await {
            Ok(_) => {
                read_back[..payload.len()] == payload[..]
                    && read_back[payload.len()..] == payload[..]
            }
            Err(_) => false,
        };
        let _ = echo.await;
        if ok {
            AttemptOutcome::Connected
        } else {
            AttemptOutcome::Failed(ErrorCode::ProtocolViolation)
        }
    }
}

#[cfg(test)]
mod engine_tests {
    use super::*;
    use crate::profile::ProtocolType;

    #[test]
    fn unknown_protocol_errors_no_fallback() {
        let reg = EngineRegistry::default();
        assert!(reg.get(ProtocolType::Ssh.tag()).is_err());
    }

    #[test]
    fn registration_and_lookup() {
        let mut reg = EngineRegistry::default();
        reg.register(Arc::new(LoopbackEngine::succeeding("ssh")));
        assert_eq!(reg.protocols(), vec!["ssh"]);
        assert!(reg.get("ssh").is_ok());
        // replacing for the same tag
        reg.register(Arc::new(LoopbackEngine::failing(
            "ssh",
            ErrorCode::AuthFailed,
        )));
        assert_eq!(reg.protocols(), vec!["ssh"]);
    }

    #[tokio::test]
    async fn loopback_round_trip_connects() {
        let eng = LoopbackEngine::succeeding("loopback");
        assert_eq!(eng.attempt("profile-1").await, AttemptOutcome::Connected);
    }

    #[tokio::test]
    async fn loopback_failure_injection() {
        let eng = LoopbackEngine::failing("loopback", ErrorCode::ConnectFailed);
        assert_eq!(
            eng.attempt("profile-1").await,
            AttemptOutcome::Failed(ErrorCode::ConnectFailed)
        );
    }
}
