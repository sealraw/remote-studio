# WebSocket Transport Spec — Remote Studio

Crate: `websocket-transport` (Phase 4). Library: tokio-tungstenite 0.30 (D-006). Status: DONE (P4-03, 9 tests; tcp-transport dial/read deadlines in `tcp-transport`).

## Purpose
Transport for RFB (and future protocols) over WS/WSS — e.g. noVNC-style gateways.

## Requirements (from MASTER-PROMPT §8.2, binding)
- WS and WSS (rustls, webpki roots; system CA option on Android via bridged store where needed).
- Binary messages; fragmentation handling; **ordered byte-stream reassembly** to the protocol parser — the transport layer exposes `AsyncRead + AsyncWrite` semantics so RFB code is transport-agnostic.
- Backpressure: bounded internal buffers; slow consumer applies backpressure to socket read (no unbounded queue).
- Ping/pong: client-level heartbeat with timeout; pong failure → transport dead → Reconnecting per policy.
- Connection timeout (settings), reconnect policy (settings).
- TLS certificate validation ON by default; per-profile pinning (SPKI SHA-256); explicit user trust decision recorded for exceptions — never silent bypass.
- Configurable endpoint path (e.g. `/websockify`), query params; custom headers only where appropriate/safe (Authorization header supported, stored in vault, never logged).
- Subprotocol: none required for websockify-style binary pipes (documented when a target needs one).

## Stream semantics contract
```
WS frames (binary) ──► reassembly buffer ──► byte stream ──► RFB parser
RFB output bytes   ──► frame writer (size-capped, chunks large writes)
```
- Text frames received on a binary channel → protocol error (typed), connection closed (not ignored).
- Close frames mapped to clean disconnect; abrupt TCP close mapped to transport failure.

## Testing gates
- Unit: frame split at arbitrary byte offsets (including mid-RFB-header), multi-frame fragmentation, interleaved ping/pong, text-frame rejection, backpressure under flood (bounded memory asserted), TLS failure with invalid cert, pinning match/mismatch.
- Integration: local WS server fixture (tokio-tungstenite server mode) piping to the RFB test fixture; WSS with self-signed cert + explicit trust decision path.
