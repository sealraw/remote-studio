//! Connection/session lifecycle state machine (P1-04).
//!
//! Illegal transitions are rejected — no silent "pretend connected".

use app_errors::{AppError, AppResult, ErrorCode};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Lifecycle state of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnState {
    Disconnected,
    Connecting,
    Authenticating,
    Connected,
    Reconnecting,
    Failed,
    Closed,
}

impl ConnState {
    /// Canonical snake_case tag.
    pub fn tag(self) -> &'static str {
        match self {
            ConnState::Disconnected => "disconnected",
            ConnState::Connecting => "connecting",
            ConnState::Authenticating => "authenticating",
            ConnState::Connected => "connected",
            ConnState::Reconnecting => "reconnecting",
            ConnState::Failed => "failed",
            ConnState::Closed => "closed",
        }
    }
}

impl fmt::Display for ConnState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// A state transition attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transition {
    pub from: ConnState,
    pub event: Event,
}

/// Lifecycle events driving the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Connect,       // user/initiator requests connection
    TransportUp,   // TCP/WS established
    AuthSucceeded, // protocol auth done
    AuthFailed,
    ConnectFailed,  // transport/handshake error
    ConnectionLost, // established session dropped
    ReconnectReady, // backoff elapsed, retry now
    HealthRestored, // reconnect succeeded end-to-end
    UserDisconnect, // user requested close
    GiveUp,         // reconnect budget exhausted
}

/// State machine: pure function over (state, event) → next state.
///
/// Legal transitions (docs/01-architecture/connection-manager.md):
/// - Disconnected + Connect          → Connecting
/// - Connecting + TransportUp        → Authenticating
/// - Connecting + ConnectFailed      → Failed
/// - Authenticating + AuthSucceeded  → Connected
/// - Authenticating + AuthFailed     → Failed
/// - Connected + ConnectionLost      → Reconnecting (if policy enables; else Failed)
/// - Reconnecting + ReconnectReady   → Connecting
/// - Reconnecting + HealthRestored   → Connected
/// - Reconnecting + GiveUp           → Failed
/// - any of {Disconnected, Connecting, Authenticating, Connected, Reconnecting, Failed} + UserDisconnect → Closed
#[derive(Debug, Clone, Copy, Default)]
pub struct Lifecycle {
    /// Whether automatic reconnection is enabled by policy.
    pub auto_reconnect: bool,
}

impl Lifecycle {
    /// Applies an event; rejects illegal transitions with `ProfileInvalid`-class
    /// typed error `IllegalTransition`.
    pub fn apply(&self, from: ConnState, event: Event) -> AppResult<ConnState> {
        let next = match (from, event) {
            (ConnState::Disconnected, Event::Connect) => ConnState::Connecting,
            (ConnState::Connecting, Event::TransportUp) => ConnState::Authenticating,
            (ConnState::Connecting, Event::ConnectFailed) => ConnState::Failed,
            (ConnState::Authenticating, Event::AuthSucceeded) => ConnState::Connected,
            (ConnState::Authenticating, Event::AuthFailed) => ConnState::Failed,
            (ConnState::Connected, Event::ConnectionLost) => {
                if self.auto_reconnect {
                    ConnState::Reconnecting
                } else {
                    ConnState::Failed
                }
            }
            (ConnState::Reconnecting, Event::ReconnectReady) => ConnState::Connecting,
            (ConnState::Reconnecting, Event::HealthRestored) => ConnState::Connected,
            (ConnState::Reconnecting, Event::GiveUp) => ConnState::Failed,
            (
                ConnState::Disconnected
                | ConnState::Connecting
                | ConnState::Authenticating
                | ConnState::Connected
                | ConnState::Reconnecting
                | ConnState::Failed,
                Event::UserDisconnect,
            ) => ConnState::Closed,
            (from, event) => {
                return Err(AppError::new(
                    ErrorCode::IllegalTransition,
                    format!("illegal transition: {from} + {event:?}"),
                ));
            }
        };
        Ok(next)
    }

    /// Whether the state represents a usable session.
    pub fn is_live(state: ConnState) -> bool {
        matches!(
            state,
            ConnState::Connecting
                | ConnState::Authenticating
                | ConnState::Connected
                | ConnState::Reconnecting
        )
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    fn l(auto: bool) -> Lifecycle {
        Lifecycle {
            auto_reconnect: auto,
        }
    }

    #[test]
    fn happy_path() {
        assert_eq!(
            l(true)
                .apply(ConnState::Disconnected, Event::Connect)
                .unwrap(),
            ConnState::Connecting
        );
        assert_eq!(
            l(true)
                .apply(ConnState::Connecting, Event::TransportUp)
                .unwrap(),
            ConnState::Authenticating
        );
        assert_eq!(
            l(true)
                .apply(ConnState::Authenticating, Event::AuthSucceeded)
                .unwrap(),
            ConnState::Connected
        );
    }

    #[test]
    fn failures_route_to_failed() {
        assert_eq!(
            l(true)
                .apply(ConnState::Connecting, Event::ConnectFailed)
                .unwrap(),
            ConnState::Failed
        );
        assert_eq!(
            l(true)
                .apply(ConnState::Authenticating, Event::AuthFailed)
                .unwrap(),
            ConnState::Failed
        );
    }

    #[test]
    fn illegal_transitions_rejected() {
        assert!(l(true)
            .apply(ConnState::Disconnected, Event::AuthSucceeded)
            .is_err());
        assert!(l(true)
            .apply(ConnState::Disconnected, Event::TransportUp)
            .is_err());
        assert!(l(true).apply(ConnState::Closed, Event::Connect).is_err());
        assert!(l(true)
            .apply(ConnState::Closed, Event::UserDisconnect)
            .is_err());
        assert!(l(true)
            .apply(ConnState::Failed, Event::TransportUp)
            .is_err());
        assert!(l(true).apply(ConnState::Connected, Event::Connect).is_err());
    }

    #[test]
    fn reconnect_policy_decides_lost_route() {
        assert_eq!(
            l(true)
                .apply(ConnState::Connected, Event::ConnectionLost)
                .unwrap(),
            ConnState::Reconnecting
        );
        assert_eq!(
            l(false)
                .apply(ConnState::Connected, Event::ConnectionLost)
                .unwrap(),
            ConnState::Failed
        );
        assert_eq!(
            l(true)
                .apply(ConnState::Reconnecting, Event::ReconnectReady)
                .unwrap(),
            ConnState::Connecting
        );
        assert_eq!(
            l(true)
                .apply(ConnState::Reconnecting, Event::HealthRestored)
                .unwrap(),
            ConnState::Connected
        );
        assert_eq!(
            l(true)
                .apply(ConnState::Reconnecting, Event::GiveUp)
                .unwrap(),
            ConnState::Failed
        );
    }

    #[test]
    fn user_close_always_wins_except_closed() {
        for from in [
            ConnState::Disconnected,
            ConnState::Connecting,
            ConnState::Authenticating,
            ConnState::Connected,
            ConnState::Reconnecting,
            ConnState::Failed,
        ] {
            assert_eq!(
                l(true).apply(from, Event::UserDisconnect).unwrap(),
                ConnState::Closed
            );
        }
    }
}
