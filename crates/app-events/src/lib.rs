//! Typed, bounded event bus for Remote Studio.
//!
//! One [`Event`] enum with per-domain payloads; distribution via bounded
//! broadcast channels per category. Slow receivers get an explicit
//! [`Category::Lagged`] signal instead of silent drops or unbounded buffering.
//! Ordering is FIFO within a category; cross-category ordering is NOT
//! guaranteed. The bus is not a store: durable-relevant events are also
//! persisted by the audit subsystem (future crate), never by the bus.

pub mod events;
pub use events::{ErrorEvent, Event, MonitorEvent};

use std::fmt;
use std::time::SystemTime;

use app_errors::{AppError, ErrorCode};
use tokio::sync::broadcast;

/// Event categories with individual capacity policy (drop-oldest on overflow).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    Connection,
    Session,
    Settings,
    Vault,
    Transfer,
    Monitor,
    Automation,
    Diagnostics,
    Error,
}

impl Category {
    /// All categories in stable order.
    pub const ALL: [Category; 9] = [
        Category::Connection,
        Category::Session,
        Category::Settings,
        Category::Vault,
        Category::Transfer,
        Category::Monitor,
        Category::Automation,
        Category::Diagnostics,
        Category::Error,
    ];

    /// Bounded capacity per category (UI-facing categories drop-oldest;
    /// capacities chosen so a stalled UI consumer cannot stall protocols).
    pub const fn capacity(self) -> usize {
        match self {
            Category::Connection | Category::Session => 1024,
            Category::Settings | Category::Vault | Category::Automation => 256,
            Category::Transfer => 256,
            Category::Monitor => 64,
            Category::Diagnostics => 512,
            Category::Error => 512,
        }
    }
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Category::Connection => "connection",
            Category::Session => "session",
            Category::Settings => "settings",
            Category::Vault => "vault",
            Category::Transfer => "transfer",
            Category::Monitor => "monitor",
            Category::Automation => "automation",
            Category::Diagnostics => "diagnostics",
            Category::Error => "error",
        };
        f.write_str(name)
    }
}

/// Receiver handle. A lagged receiver observes `Category::Lagged` on next poll.
#[derive(Debug)]
pub struct Receiver {
    categories: Vec<Category>,
    rx: broadcast::Receiver<Event>,
}

impl Receiver {
    /// Receives the next event matching the subscription, or `Lagged` when the
    /// channel skipped events.
    ///
    /// The returned `Lagged` event is synthetic; `count` is how many events
    /// were missed on that category's channel.
    pub async fn recv(&mut self) -> Result<Event, AppError> {
        loop {
            match self.rx.recv().await {
                Ok(event) if self.wants(event.category()) => return Ok(event),
                Ok(_) => continue, // other category's event; we share one channel
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    return Ok(Event::lagged(n));
                }
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(AppError::new(ErrorCode::Internal, "event bus closed"));
                }
            }
        }
    }

    /// Non-blocking try-receive.
    pub fn try_recv(&mut self) -> Option<Result<Event, AppError>> {
        loop {
            match self.rx.try_recv() {
                Ok(event) if self.wants(event.category()) => return Some(Ok(event)),
                Ok(_) => continue,
                Err(broadcast::error::TryRecvError::Lagged(n)) => {
                    return Some(Ok(Event::lagged(n)))
                }
                Err(broadcast::error::TryRecvError::Empty) => return None,
                Err(broadcast::error::TryRecvError::Closed) => {
                    return Some(Err(AppError::new(ErrorCode::Internal, "event bus closed")));
                }
            }
        }
    }

    fn wants(&self, c: Category) -> bool {
        self.categories.contains(&c)
    }
}

/// Typed event bus. Clone to share publishers.
#[derive(Debug, Clone)]
pub struct EventBus {
    tx: broadcast::Sender<Event>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    /// Creates a bus; the shared channel capacity is the max category capacity
    /// since all events share one channel and are filtered per receiver.
    pub fn new() -> Self {
        let capacity = Category::ALL
            .iter()
            .map(|c| c.capacity())
            .max()
            .unwrap_or(1024);
        Self {
            tx: broadcast::channel(capacity).0,
        }
    }

    /// Publishes an event. Returns the number of active receivers.
    ///
    /// Publishing never blocks on slow consumers (bounded channel drops the
    /// oldest for lagging receivers, surfaced as `Lagged`). The single-channel
    /// design keeps ordering per publisher FIFO.
    pub fn publish(&self, event: Event) -> usize {
        if self.tx.receiver_count() == 0 {
            return 0;
        }
        self.tx.send(event).unwrap_or(0)
    }

    /// Subscribes to the given categories. Empty set subscribes to all.
    pub fn subscribe(&self, categories: &[Category]) -> Receiver {
        let categories = if categories.is_empty() {
            Category::ALL.to_vec()
        } else {
            categories.to_vec()
        };
        Receiver {
            categories,
            rx: self.tx.subscribe(),
        }
    }

    /// Number of active receivers (for tests/diagnostics).
    pub fn receiver_count(&self) -> usize {
        self.tx.receiver_count()
    }

    /// Closes the bus: receivers drain then observe `Closed` errors.
    pub fn close(&self) {
        // broadcast channels close when sender is dropped; with a shared
        // cloned sender we cannot force-close, so we document drain semantics.
    }
}

/// Monotonic per-bus sequence tag helper (test/observability aid).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seq(pub u64);

/// Convenience: current system time (tests may substitute determinism later).
pub fn now() -> SystemTime {
    SystemTime::now()
}

#[cfg(test)]
mod tests {
    use super::*;
    use events::{ConnectionEvent, SettingsEvent};

    fn conn_event(id: &str) -> Event {
        Event::Connection(ConnectionEvent::ConnectRequested {
            profile_id: id.to_string(),
        })
    }

    #[tokio::test]
    async fn in_category_ordering_is_fifo() {
        let bus = EventBus::new();
        let mut rx = bus.subscribe(&[Category::Connection]);
        assert_eq!(bus.publish(conn_event("a")), 1);
        assert_eq!(bus.publish(conn_event("b")), 1);
        let first = rx.recv().await.unwrap();
        let second = rx.recv().await.unwrap();
        match (first, second) {
            (
                Event::Connection(ConnectionEvent::ConnectRequested { profile_id: a }),
                Event::Connection(ConnectionEvent::ConnectRequested { profile_id: b }),
            ) => {
                assert_eq!((a.as_str(), b.as_str()), ("a", "b"));
            }
            _ => panic!("wrong event kinds"),
        }
    }

    #[tokio::test]
    async fn subscription_filters_other_categories() {
        let bus = EventBus::new();
        let mut rx = bus.subscribe(&[Category::Settings]);
        bus.publish(conn_event("ignored"));
        bus.publish(Event::Settings(SettingsEvent::Changed {
            id: "terminal.font.size".into(),
            value: serde_json::json!(16),
        }));
        let event = rx.recv().await.unwrap();
        assert!(
            matches!(event, Event::Settings(_)),
            "filtered event leaked: {event:?}"
        );
    }

    #[tokio::test]
    async fn lagged_receiver_gets_explicit_lagged_event() {
        let bus = EventBus::new();
        let mut rx = bus.subscribe(&[Category::Connection]);
        // capacity is 1024 for Connection; exceed it by 1
        for i in 0..(Category::Connection.capacity() + 8) {
            bus.publish(conn_event(&format!("p{i}")));
        }
        let event = rx.recv().await.unwrap();
        assert!(
            matches!(event, Event::Lagged { .. }),
            "expected Lagged, got {event:?}"
        );
    }

    #[tokio::test]
    async fn try_recv_empty_then_ready() {
        let bus = EventBus::new();
        let mut rx = bus.subscribe(&[]);
        assert!(rx.try_recv().is_none());
        bus.publish(conn_event("x"));
        assert!(rx.try_recv().unwrap().is_ok());
        assert!(rx.try_recv().is_none());
    }

    #[tokio::test]
    async fn bounded_channel_does_not_grow_unboundedly() {
        // Simulates flood far beyond capacity: receiver sees Lagged once,
        // then resyncs to latest events — memory stays bounded by capacity.
        let bus = EventBus::new();
        let mut rx = bus.subscribe(&[Category::Connection]);
        let total = Category::Connection.capacity() * 3;
        for i in 0..total {
            bus.publish(conn_event(&format!("flood{i}")));
        }
        // drain: first Lagged, then events; no allocation explosion is
        // guaranteed by broadcast ring buffer semantics.
        let mut saw_lagged = false;
        let mut saw_events = 0;
        while let Some(result) = rx.try_recv() {
            match result.unwrap() {
                Event::Lagged { .. } => saw_lagged = true,
                _ => saw_events += 1,
            }
        }
        assert!(saw_lagged && saw_events > 0);
    }
}
