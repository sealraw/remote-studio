# Event System — Remote Studio

Crate: `app-events` (P1-01). One typed bus, Rust→Rust and Rust→Kotlin.

## Design

- **Typed events**: one `Event` enum, variant per domain (Connection, Session, Settings, Vault, Transfer, Monitor, Automation, Diagnostics, Error). Payloads are plain data (serde), never trait objects — bridge serializes them.
- **Distribution**: `tokio::sync::broadcast` per subscriber category, capacities bounded per category (Connection 1024, Session 1024, Transfer 256, Monitor 64, Diagnostics 512). Publishers use `send`; a full channel → `Lagged` delivered to slow receivers (explicit, observable) — never unbounded growth.
- **Filtering**: subscription API takes a predicate/category set so UI subscribes narrowly (e.g. transfers only).
- **Ordering**: per-publisher FIFO; cross-category ordering is NOT guaranteed (documented; consumers must not rely on it).
- **Reliability classes**:
  - Durable-relevant events (auth failures, security events) also go to audit-engine (Phase 7, DB-backed) — the bus is not a store.
  - Transient frames/status go bus-only; late subscribers start at "now".

## Event contract

```rust
pub struct EventMeta { pub ts: SystemTime, pub session: Option<SessionId>, pub profile: Option<ProfileId> }
pub enum Event { Connection(ConnectionEvent), Session(SessionEvent), Settings(SettingsEvent), /* ... */ }
```

- Every event carries `EventMeta`; correlation by ids, no ambient context.
- Mapping to Kotlin: one JNI callback with `(category: Int, json: String)`; Kotlin maps to sealed classes; a dropped/lagged event is surfaced as `EventCategory.Lagged` (never silent).

## Backpressure policy (decision)

UI-facing categories drop-oldest on overflow (rendering consumer must not stall protocols); protocol-critical signals (Close/Cancel commands) use dedicated `mpsc` command channels with await — commands are never dropped by the bus.

## Testing requirements (P1-01)

- Ordering within category; lagged receiver gets `Lagged` and resyncs; capacity bounds enforced (no allocation growth under flood); filter correctness; meta timestamps monotonic per publisher.
