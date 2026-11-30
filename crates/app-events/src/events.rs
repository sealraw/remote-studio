//! Event payloads for Remote Studio. Plain data (serde) so the JNI bridge can
//! serialize; ids correlate events without ambient context.

use serde::{Deserialize, Serialize};

use crate::Category;

/// Metadata attached to every event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventMeta {
    /// Wall-clock timestamp (ms epoch). Diagnostics may add monotonic stamps.
    pub ts_ms: u64,
    /// Correlation: profile id if event is profile-scoped.
    pub profile_id: Option<String>,
    /// Correlation: session id if event is session-scoped.
    pub session_id: Option<u64>,
}

impl EventMeta {
    /// Creates meta with current time and optional correlation ids.
    pub fn now(profile_id: Option<String>, session_id: Option<u64>) -> Self {
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Self {
            ts_ms,
            profile_id,
            session_id,
        }
    }
}

/// Connection lifecycle events (category `Connection`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data")]
pub enum ConnectionEvent {
    /// A connect was requested for the profile.
    ConnectRequested { profile_id: String },
    /// Transport established; entering authentication.
    TransportUp { profile_id: String },
    /// Authentication succeeded.
    Authenticated { profile_id: String },
    /// Connection fully established.
    Connected { profile_id: String },
    /// Reconnection attempt scheduled (attempt is 1-based).
    ReconnectScheduled {
        profile_id: String,
        attempt: u32,
        delay_ms: u64,
    },
    /// Connection failed; message is user-safe.
    Failed { profile_id: String, message: String },
    /// Connection closed deliberately.
    Closed { profile_id: String },
}

/// Session events (category `Session`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data")]
pub enum SessionEvent {
    /// Session registered.
    Started {
        session_id: u64,
        profile_id: String,
        protocol: String,
    },
    /// Session status changed.
    StatusChanged { session_id: u64, status: String },
    /// Session ended; reason is user-safe.
    Ended { session_id: u64, reason: String },
}

/// Settings events (category `Settings`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data")]
pub enum SettingsEvent {
    /// A setting's effective value changed.
    Changed {
        id: String,
        value: serde_json::Value,
    },
    /// A scope was reset.
    Reset { scope: String },
}

/// Transfer events (category `Transfer`): progress/cancel surface for the
/// transfer-engine queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data")]
pub enum TransferEvent {
    /// Transfer started (bytes_total when the size is known upfront).
    Started {
        transfer_id: String,
        profile_id: String,
        remote_path: String,
        local_path: String,
        direction: String, // "upload" | "download"
        bytes_total: Option<u64>,
    },
    /// Bytes progressed (monotonic counter, emitted per chunk).
    Progress {
        transfer_id: String,
        bytes_done: u64,
        bytes_total: Option<u64>,
    },
    /// Terminal state.
    Finished {
        transfer_id: String,
        outcome: String, // "done" | "failed" | "cancelled"
        message: Option<String>,
    },
}

/// Vault events (category `Vault`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data")]
pub enum VaultEvent {
    /// Vault state changed (locked/unlocked).
    LockStateChanged { locked: bool },
    /// Secret stored/updated (metadata only — never content).
    SecretChanged { secret_id: String, kind: String },
    /// Secret removed.
    SecretRemoved { secret_id: String },
}

/// A single terminal/desktop data frame for a session (category `Session`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data")]
pub enum DataFrame {
    /// Terminal output bytes (base64 in JSON).
    Terminal { session_id: u64, bytes_b64: String },
    /// Desktop framebuffer region update (opaque codec-specific blob).
    DesktopRegion {
        session_id: u64,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        data_b64: String,
    },
}

/// Monitoring alert lifecycle events (category `Monitor`). Published by the
/// monitor service's hysteresis evaluator — open on the SECOND consecutive
/// breach, closed when the metric is below threshold twice; alternating
/// values never flip the state (no flapping, no repeated notifications).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data")]
pub enum MonitorEvent {
    /// A metric crossed its threshold for the second consecutive poll.
    AlertOpened {
        profile_id: String,
        /// Metric key: `cpu` | `mem` | `disk:<mount>`.
        metric: String,
        /// Observed percentage (0.0–100.0).
        value_pct: f64,
        /// Configured threshold that was crossed.
        threshold_pct: f64,
    },
    /// A previously open alert returned below threshold twice.
    AlertClosed {
        profile_id: String,
        metric: String,
        /// Last observed percentage before the close.
        value_pct: f64,
        threshold_pct: f64,
    },
}

/// Raised application errors (category `Error`). Published at the centralized
/// bridge error-conversion points and service boundaries — never inside retry
/// loops. The DiagnosticsService persists these into a bounded store (P8-02).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data")]
pub enum ErrorEvent {
    /// An `AppError` crossed a wired boundary (bridge export / service call).
    Raised {
        /// Stable machine-readable error code TAG (e.g. `ConnectFailed`) — `bridge::error_code_tag` output.
        code: String,
        /// Human-readable message (safe to display; never contains secrets).
        message: String,
        /// Profile the error is correlated to, when known.
        profile_id: Option<String>,
        /// Session the error is correlated to, when known.
        session_id: Option<u64>,
    },
}

/// The bus-wide event enum. `Lagged` is synthetic (bus informs consumer).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload")]
pub enum Event {
    Connection(ConnectionEvent),
    Session(SessionEvent),
    Settings(SettingsEvent),
    Transfer(TransferEvent),
    /// Monitoring alert lifecycle (P7-05 hysteresis evaluator).
    Monitor(MonitorEvent),
    /// Raised application errors (P8-02 diagnostics persist these).
    Error(ErrorEvent),
    Vault(VaultEvent),
    /// Explicit notification that a receiver missed events.
    Lagged {
        count: u64,
    },
}

impl Event {
    /// Creates synthetic lagged event.
    pub fn lagged(count: u64) -> Self {
        Event::Lagged { count }
    }
    pub fn category(&self) -> Category {
        match self {
            Event::Connection(_) => Category::Connection,
            Event::Session(_) => Category::Session,
            Event::Settings(_) => Category::Settings,
            Event::Vault(_) => Category::Vault,
            Event::Transfer(_) => Category::Transfer,
            Event::Monitor(_) => Category::Monitor,
            Event::Error(_) => Category::Error,
            Event::Lagged { .. } => Category::Diagnostics,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_json_shape_is_stable() {
        let e = Event::Connection(ConnectionEvent::Connected {
            profile_id: "p1".into(),
        });
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains("\"type\":\"Connection\""), "json: {json}");
        let back: Event = serde_json::from_str(&json).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn categories_map_correctly() {
        assert_eq!(Event::lagged(3).category(), Category::Diagnostics);
        assert_eq!(
            Event::Vault(VaultEvent::LockStateChanged { locked: true }).category(),
            Category::Vault
        );
    }

    #[test]
    fn monitor_event_json_round_trips_and_maps_category() {
        let open = Event::Monitor(MonitorEvent::AlertOpened {
            profile_id: "p1".into(),
            metric: "cpu".into(),
            value_pct: 96.5,
            threshold_pct: 90.0,
        });
        assert_eq!(open.category(), Category::Monitor);
        let json = serde_json::to_string(&open).unwrap();
        assert!(json.contains("\"type\":\"Monitor\""), "json: {json}");
        assert!(json.contains("\"kind\":\"AlertOpened\""), "json: {json}");
        let back: Event = serde_json::from_str(&json).unwrap();
        assert_eq!(back, open);
    }

    #[test]
    fn error_event_json_round_trips_and_maps_category() {
        let e = Event::Error(ErrorEvent::Raised {
            code: "ConnectFailed".into(),
            message: "dial refused".into(),
            profile_id: Some("p1".into()),
            session_id: None,
        });
        assert_eq!(e.category(), Category::Error);
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains("\"type\":\"Error\""), "json: {json}");
        assert!(json.contains("\"kind\":\"Raised\""), "json: {json}");
        let back: Event = serde_json::from_str(&json).unwrap();
        assert_eq!(back, e);
    }
}
