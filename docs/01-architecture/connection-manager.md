# Connection Manager — Remote Studio

Central authority for connection lifecycle (spec §6). Crate: `connection-manager` (P1-04).

## Connection model (typed, validated)

```rust
pub struct ConnectionProfile {
    pub id: ProfileId,
    pub name: String,                  // 1..=100 chars, trimmed
    pub host: HostSpec,                // DNS name / IPv4 / IPv6 (parsed)
    pub port: u16,
    pub protocol: ProtocolType,        // Ssh | Sftp | Vnc | Rdp | Mosh | Telnet | Serial
    pub auth: AuthConfig,              // None | Password(SecretId) | Key{..} | Agent | KeyboardInteractive
    pub transport: TransportConfig,    // Tcp | WebSocket{url,path,tls} | SshTunnel{..}
    pub security: SecurityConfig,      // host-key policy, cert pinning, allowed security types
    pub timeouts: TimeoutConfig,       // connect/read/write/keepalive, all ranges-validated
}
```

Validation: `ConnectionProfile::validate()` returns per-field errors; profiles are persisted via app-db; secrets referenced by vault `SecretId`, never embedded.

## Lifecycle state machine

```
Disconnected → Connecting → Authenticating → Connected
                   │             │                │
                   ▼             ▼                ▼
                Failed       Failed         Reconnecting ⇄ Connected
                   │             │                │
                   └─────────────┴───────► Closed ◄── (any state via user close)
```

Rules:
- Illegal transitions rejected (tested): e.g. `Disconnected → Connected`, `Closed → anything`.
- Reconnecting uses settings-driven policy (retry count, exponential backoff with jitter, caps).
- Health: engines emit `SessionStatus` (watch channel); staleness tracked with timestamps; UI distinguishes Actual/Estimated/Unavailable/Stale (monitoring requirement applies to status too).

## Session registry

- `SessionId` per live session; registry enforces max concurrent sessions (settings), tracks start time, protocol, profile, last activity.
- Cleanup: on close, engine tasks joined, channels drained with timeout, resources dropped; registry emits `SessionEnded` event.

## Engine dispatch

- `ProtocolEngine` implementations registered per `ProtocolType` at startup (registry map); unknown protocol → error, never a fallback pretender.
- Transport selection: profile `TransportConfig` decides TCP vs WS/WSS vs tunnel; VNC over WS must reassemble byte stream before RFB parsing (protocol-architecture invariant).

## Reconnection semantics

- User-initiated disconnect → no auto-reconnect.
- Failure reconnect: only when policy enabled; backoff sequence tested (unit) and capped; reconnection resets auth context from vault (re-derive, no cached plaintext).
