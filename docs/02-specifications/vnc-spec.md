# VNC / RFB Spec — Remote Studio (Phase 4 target)

Status: P4-01 DONE (`rfb-protocol`, 49 tests) + P4-02 DONE (`vnc-engine`, 10 tests). Remaining: transports (P4-03) + rendering/input (P4-04).

## Handshake
1. Version negotiation (3.3 / 3.7 / 3.8; server-older fallback down to 3.3).
2. Security handshake per version: None, VNC Auth (challenge-DES with vault password), and TLS types only where a tested path exists (status recorded; no untested security type enabled by default).
3. ClientInit (exclusive/shared per setting) → ServerInit: width/height/pixel format/name.
4. SetPixelFormat / SetEncodings; pixel format negotiation prefers native RGBA8888 when server permits, else server format → convert in framebuffer crate.

## Frame updates
- FramebufferUpdateRequest (incremental + full on connect/resize); handle Rectangle encodings per matrix (protocol-architecture.md): Raw, CopyRect, Hextile, Tight, ZRLE.
- Dirty-region tracking: only changed rects composited; renderer consumes dirty list.
- DesktopResize (pseudo-encoding) where server supports.

## Input
- KeyEvent: UTF-8 → X keysym mapping table (tested: ASCII full, Latin-1 sample, arrows/F-keys/modifiers).
- PointerEvent: touch modes (direct/trackpad/mouse), scroll gestures, right-click via long-press, pinch-zoom local (viewport) vs remote gestures per settings.

## Clipboard
- ServerCutText ⇄ Android clipboard, with security policy: clipboard sync off by default for untrusted profiles (settings), clear-on-session-end optional (clipboard hygiene requirement).

## Transports
- tcp-transport: direct TCP (default port 5900).
- websocket-transport: WS/WSS (tokio-tungstenite). Invariants: binary frames only after upgrade; fragmentation reassembled into byte stream; message boundary ≠ RFB boundary (tested with artificially split frames); ping/pong; custom path; TLS validation with pinning option.

## Test fixture policy
A **real** minimal RFB server fixture (in `tests/` or a dev crate) will serve an actual framebuffer (generated image, deterministic pattern) and exercise: version/security negotiation, Raw + Hextile + ZRLE encode paths, input events echo, clipboard, resize. It is a protocol peer — it does not mock Remote Studio client code. Interop with an external real VNC server (TigerVNC et al.) remains the stronger VERIFIED gate; not available in this environment (documented blocker).

## Statuses (will move to FEATURE-MATRIX at Phase 4)
Every item above: PLANNED. Nothing IMPLEMENTED yet.
