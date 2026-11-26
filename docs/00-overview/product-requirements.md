# Product Requirements — Remote Studio

Extracted from MASTER-PROMPT.md (authoritative), classified, with traceability anchor. Every requirement carries an ID used by FEATURE-MATRIX.md and phase tasks.

## Product requirements (PR)
- PR-1 One Android app unifying SSH terminal, SFTP, VNC (RFB), RDP, monitoring, network tools, automation.
- PR-2 Operates directly device↔server (no mandatory cloud); cloud sync optional future extension (DEFERRED).
- PR-3 Unified server manager: profiles, groups, favorites, statuses.

## Architecture requirements (AR)
- AR-1 Rust-first: business logic, protocols, networking, config, security in Rust. Minimal Kotlin bridge only.
- AR-2 Modular: protocol engines independent; SSH not coupled to RDP; VNC independent of SSH; SFTP reuses SSH transport without coupling file logic to terminal logic.
- AR-3 Centralized: settings engine, credential storage, connection lifecycle, event system, error system.
- AR-4 Typed configuration; all fields validated.
- AR-5 No empty filler crates; each crate = documented responsibility + interfaces.

## Protocol requirements (PR-x)
- SSH: password/key/keyboard-interactive/agent auth, host-key verification + known hosts, PTY terminal (ANSI/UTF-8/scrollback/alt-screen), resize, forwarding (local/remote/dynamic/SOCKS5), jump hosts, keepalive, compression, OpenSSH config import.
- SFTP: browse, up/down, rename/copy/move/delete/mkdir, perms/ownership, symlinks, transfer queue, resume, parallel, checksum, progress/cancel, editor with conflict detection.
- VNC/RFB: version negotiation, security types, auth, framebuffer updates, pixel-format/encoding negotiation (Raw + common compressed), cursor, keyboard/pointer events, desktop resize where supported, clipboard.
- WS/WSS transport for VNC: binary messages, fragmentation reassembly to an ordered byte stream (message boundary ≠ RFB packet boundary), backpressure, ping/pong, TLS validation, endpoint path config.
- RDP: X.224/MCS/security negotiation, TLS, NLA/CredSSP where supported, bitmap updates, input, clipboard; advanced capabilities individually statused (Implemented/Partial/Experimental/Unsupported).
- Legacy: Mosh/Telnet/Serial — DEFERRED to Phase 6 decision (FEATURE-MATRIX #30–32).

## UI/UX requirements
- Premium, dark-first, high-contrast, restrained accents; light theme fully supported.
- Navigation: Home, Servers, Terminal, Remote Desktop, Files, Monitor, Tools, Settings (adaptive to screen size).
- Dashboard with real data only; server detail page; remote desktop floating toolbar; multi-tab terminal.
- Settings searchable across categories; changing a setting must have a real runtime effect.

## Security requirements
- No plaintext secrets; Android Keystore where appropriate; no default certificate/host-key bypass; no secrets in logs; no auto-executing downloaded scripts; explicit user trust decisions for certificates/fingerprints; session lock; clipboard hygiene.

## Database requirements
- Versioned SQLite schema; migrations tested; typed values; secrets separated from preferences; transactional updates; integrity checks; backup/restore.

## Performance requirements
- Async networking (Tokio), bounded queues, backpressure, cancellation, resource limits, dirty-region rendering, battery-aware behavior; no unbounded tasks/queues.

## Android requirements
- minSdk 26 (D-010); handle rotation/backgrounding/process death/network changes; foreground service only where justified; permission management.

## Testing requirements
- Unit tests per module; protocol integration tests against real servers/fixtures (local sshd now, local real-RFB fixture later, Windows host for RDP when available); security tests; no mocks as evidence of protocol compatibility; performance measurement once baselines exist.

## Release requirements
- Signed release APK; license report; security/test reports; known limitations explicit; build guide reproducible.

## Traceability
Requirement IDs map to FEATURE-MATRIX entries (#1–52), IMPLEMENTATION-PLAN task IDs (P0-x/P1-x/P2-x…), and evidence records in AGENT-LOG. Feature statuses live only in FEATURE-MATRIX.md.
