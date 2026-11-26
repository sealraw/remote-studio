# Protocol Architecture — Remote Studio

## Engine contract

All protocol engines implement one trait (owned by `connection-manager`, defined P1-04):

```rust
#[async_trait? no - native async fn in trait (edition 2021 via async-trait where needed)]
pub trait ProtocolEngine: Send + Sync {
    fn protocol(&self) -> ProtocolType;
    async fn connect(&self, ctx: ConnectContext) -> Result<EngineHandle, AppError>;
}

pub struct EngineHandle {
    /// control channel: input, resize, signals, close
    pub control: mpsc::Sender<EngineCommand>,
    /// data/output stream to renderer, bounded
    pub output: broadcast::Receiver<EngineEvent>,
    /// lifecycle/health updates
    pub status: watch::Receiver<SessionStatus>,
}
```

Invariants:
- Bounded channels everywhere; producers apply backpressure, never unbounded buffering.
- Cancellation: every engine task holds a cancellation token; `Close` must terminate all tasks deterministically.
- No engine spawns work outside its supervision subtree; connection-manager owns the JoinHandles.

## Transport abstraction

`Transport` trait: `async fn open(target) -> impl AsyncRead + AsyncWrite + TlsInfo`. Implementations: `TcpTransport`, `WebSocketTransport` (ws/wss, tokio-tungstenite; reassembles frames into an ordered byte stream — **WS message boundary is not a protocol packet boundary**), later `SshTunnelTransport`.

TLS: rustls with webpki roots; certificate validation on by default; fingerprint pinning per profile; user trust decisions recorded explicitly (no silent bypass).

## Protocol stacks (phase entry)

- **SSH** (P2): russh client; auth chain (password → key → keyboard-interactive), host-key verification via known-hosts store (TOFU with fingerprint confirmation), PTY channels, direct/reverse/dynamic forwarding as separate modules.
- **SFTP** (P3): subsystem over SSH transport; file-manager crate owns operations; transfer-engine owns queue/resume/checksum (respects AR-2 separation).
- **VNC/RFB** (P4): rfb-protocol (handshake/pixel formats/encodings/cursor/clipboard) + vnc-engine (session loop) over Transport; framebuffer crate composes updates (dirty regions).
- **RDP** (P5): IronRDP under an adapter implementing the same Engine contract; capability matrix maintained per feature; no capability claimed beyond verified.

## Encodings — VNC support matrix (planned, evidence-gated)

| Encoding | Status |
|---|---|
| Raw | PLANNED (baseline, always supported) |
| CopyRect | PLANNED |
| Hextile | PLANNED |
| Tight/JPEG | PLANNED (quality config) |
| ZRLE | PLANNED |
| Others | NOT IMPLEMENTED until tested |

Security types: None, VNC Authentication (DES-challenge — required for compat), TLS variants where a tested implementation exists. Statuses recorded at Phase 4 with test evidence.
