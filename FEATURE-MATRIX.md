# FEATURE-MATRIX — Remote Studio

Statuses: NOT STARTED / PLANNED / IN PROGRESS / IMPLEMENTED / TESTED / VERIFIED / BLOCKED / DEFERRED.
Rule: VERIFIED requires runtime evidence recorded in AGENT-LOG; TESTED requires passing tests listed by name. IMPLEMENTED ≠ TESTED ≠ VERIFIED.

| # | Feature | Status | Evidence / Notes |
|---|---|---|---|
| 1 | SSH connection (connect, auth, host-key) | TESTED | P2-01: russh 0.65 engine; 6 sshd integration tests (password success/TOFU record, wrong password, changed-key reject, strict pin reject, dial-refused) green |
| 2 | SSH password auth | TESTED | P2-01: vault secret → authenticate_password; success + AuthFailed vs real sshd |
| 3 | SSH public-key auth | TESTED | P2-01 engine path + P2-02: `pubkey_auth_success_end_to_end` green vs real sshd (fixture authorized_keys match, vault-stored PEM); username from profile (D-017) |
| 4 | SSH keyboard-interactive auth | TESTED | P2-02: real russh kbd-int driver (start/respond, ≤8 rounds, echo prompts get empty answers); `keyboard_interactive_auth_success_end_to_end` green vs sshd with KbdInteractiveAuthentication + UsePAM=yes (PAM required: no internal kbd-int device without it) |
| 5 | SSH agent integration | TESTED | P2-02: connect_env → request_identities → authenticate_publickey_with loop; env-with-agent path fails honestly (AuthFailed on refusal / no identities), env-without-agent → InvalidInput (`agent_auth_fails_honestly_without_agent` green; no fake success possible) |
| 6 | Host key verification + known hosts | TESTED | P2-01 record+reject; **P2-05 explicit-confirm TOFU**: first sighting stored unconfirmed and connect pends with fingerprint (spec §3), user accept via bridge `knownHostConfirm`, forget + list screens; changed-key hard reject |
| 7 | OpenSSH config import | PLANNED | Phase 2 |
| 8 | Key management (gen/import/export/passphrase) | TESTED | P2-02: ssh-engine/keys.rs — ed25519 gen, OpenSSH PEM import, public authorized_keys line, encrypted PEM (bcrypt KDF) + decrypt, vault round-trip (`generate_and_store`/`load_from_vault`); 9 unit tests green incl. ssh-keygen -y cross-check |
| 9 | Interactive PTY terminal | TESTED | P2-03 ssh-terminal: `TerminalSession` over russh session channel — request_pty(xterm-256color) + request_shell; PTY echo e2e vs real sshd green (`pty_session_renders_remote_output`); resize → window_change e2e green |
| 10 | ANSI/UTF-8 terminal rendering | TESTED | P2-03 terminal-renderer: vte 0.13 state machine → cell grid; SGR (16/256/RGB), cursor ops, ED/EL/ICH/DCH/ECH/IL/DL, C0 controls, wrap, UTF-8; 15 unit tests green; Emulator holds parser state across chunked reads (tested) |
| 11 | Scrollback / alt-screen / colors | PARTIAL | P2-03: scrollback ring (scroll into ring on LF at bottom, tested) + colors DONE; alt-screen NOT STARTED (P2-04+ follow-up, listed in plan non-goals) |
| 12 | Local/remote/dynamic port forwarding | PLANNED | Phase 6 |
| 13 | SOCKS5 over SSH | PLANNED | Phase 6 |
| 14 | Jump hosts / ProxyJump | PLANNED | Phase 6 |
| 15 | Keepalive, compression, cipher prefs | PLANNED | Phase 2 (settings-backed) |
| 16 | SFTP file browsing | PLANNED | Phase 3 |
| 17 | SFTP upload/download | PLANNED | Phase 3 |
| 18 | Transfer queue, resume, progress, cancel | PLANNED | Phase 3 |
| 19 | File ops (rename/copy/move/delete/mkdir/perms) | PLANNED | Phase 3 |
| 20 | Remote file editor with conflict detection | PLANNED | Phase 3 |
| 21 | RFB protocol engine (VNC) | TESTED | P4-01: `rfb-protocol` — 3.3/3.7/3.8 handshake, VNC-auth DES (D-024, reference-vector-pinned), ServerInit, full client-encoder set, update parser (Raw/CopyRect/ZRLE + DesktopResize/cursor pseudo), keysym, ZRLE codec (D-025); 49 tests incl. python3-zlib independence check |
| 22 | VNC session engine (transport-agnostic) | TESTED | P4-02: `vnc-engine` — VncSession over AsyncRead+AsyncWrite: handshake/auth, RGBA framebuffer + dirty rects, Raw/CopyRect/ZRLE composite, resize rebuild, input+cut-text send, events; 10 tests incl. real TCP loopback |
| 23 | VNC WebSocket transport (WS) | TESTED | P4-03: `websocket-transport` — WsStream AsyncRead+AsyncWrite, binary reassembly (1..3-byte splits), chunked writes + bounded backpressure, text-frame rejection, heartbeat/auto-pong, full VNC session byte-identical to TCP |
| 24 | VNC Secure WebSocket (WSS) | TESTED | P4-03: rustls webpki roots validate ON by default; PinExact SPKI SHA-256 (x509-parser) trust path for self-signed; pin mismatch + untrusted-cert fail hard, never silent bypass |
| 25 | VNC input (keyboard/pointer) + clipboard | TESTED | P4-05: VncService pump — pointer/key/cut-text through VncSession against the real rfb-protocol fixture peer (recorded events verified); Kotlin direct-tap/trackpad/tap-key row |
| 26 | Desktop rendering + gestures (pinch/pan/touch modes) | TESTED | P4-04+P4-05: desktop-renderer viewport (pinch/pan clamped) unit-tested; Android `VncViewer` renders RGBA→Bitmap (copyPixelsFromBuffer), pinch focal-point 1..8, pan, direct tap, named keysym row (Esc/Tab/Enter/nav/F-keys) |
| 27 | RDP engine (IronRDP) | **Unverified** (P5-01+P5-02+P5-03 wiring) | rdp-spec gates real-host evidence; engine wired over ironrdp 0.17/ironrdp-tokio 0.12 (D-027 cross-compile gate): X.224 nego (typed, HYBRID-only, verbatim failures), TLS policy (Validate/Tofu/Strict, resumption off), `ConnectorConfig::from_profile` (vault-only creds), typed error map, async connect to `into_connected`; 12 tests; P5-02 `SessionStage` compositor over ActiveStage+DecodedImage with 19 pixel-exact tests (24/32/16 bpp + RLE + RDP6 planar), recovery-request paths, Database→wire input batches |
| 28 | RDP NLA/CredSSP | **Unverified** (P5-01) | CredSSP enabled in connector config, NTLM-only (NoKdcNetworkClient rejects KDC fetches typed); sspi error taxonomy mapped to AuthFailed/ConnectFailed; REAL Windows NLA exchange requires a Windows host (blocker noted) |
| 29 | RDP clipboard (cliprdr text) | TESTED (codec), **Unverified** (real session) | P5-04: `ClipTextBackend` (engine) implements the real `ironrdp_cliprdr` backend over a shared `ClipTextState` (atomics/Mutex, no stage lock on state access); attach via `ConnectorConfig.cliprdr` → `with_static_channel(CliprdrClient)` before `connect_begin` (GCC advertises cliprdr); pump drain (non-reentrant flags: MonitorReady → synthetic copy, data request → FormatDataResponse); `ClipTextHandle` ops in core (`clip_set`/`clip_get` with stage-lock-free paste polling, 1 MiB cap D-032); JNI `rdpClipGet`/`rdpClipSet` + Kotlin buttons; 8 codec-level tests (handshake, 3-PDU init batch, format-list ack, paste/submit roundtrips UTF-16 CRLF/NUL, error/oversize). Dynamic resolution + gateway remain out of scope; real-session evidence needs a Windows host (blocker) |
| 30 | RDP bridge + Kotlin viewer | TESTED (bridge), **Unverified** (real session) | P5-03: `RdpService` dispatch (engine registry + dedicated 2-worker runtime, D-019/D-029), `RdpTofuStore` over KnownHostsRepo (key_type `rdp-tls-spki`, unconfirmed first sighting + explicit confirm reconnect, SSH parity); 8 JNI exports rdpConnect/Frame/Size/Pointer/Key/Cut/Close/Sessions verified in APK (nm 44 `Core_`, 8 `Core_rdp`); Kotlin `RdpViewer` + `RdpScreen` route, Android keycodes (D-030), Unicode text path; host tests: honest failures (NotFound/ConnectionLost/protocol dispatch), TOFU TLS rejection against real rustls endpoint records unconfirmed row, unmapped keycodes → 0 ops |
| 30 | Mosh | DEFERRED | Post-core protocols; evaluated at Phase 6 entry |
| 31 | Telnet | DEFERRED | Phase 6 |
| 32 | Serial console | DEFERRED | Requires USB host plumbing; Phase 6 decision |
| 33 | Settings Center (3-scope precedence) | PARTIAL | Engine DONE (settings-engine 0.1, 19 tests: precedence/validation/events); UI Phase 8 |
| 34 | Settings search / favorites / reset | PLANNED | Phase 8 |
| 35 | Credential vault (AES-256-GCM envelope) | DONE | credential-vault 0.1; 23 tests (tamper, swap-attack, plaintext scan, re-wrap) |
| 36 | Android Keystore integration | BLOCKED | Provider boundary DONE (honest NotImplemented); on-device verification needs device |
| 37 | Master password / biometric unlock | PARTIAL | Passphrase unlock DONE (Argon2id); biometric needs device verification |
| 38 | Unified connection manager (lifecycle, reconnection, health) | DONE | connection-manager 0.1; state machine, policy backoff+jitter, engine dispatch; 33 tests (crate total) |
| 39 | Session manager (registry, limits, cleanup) | DONE | SessionRegistry: limits (`SessionLimit`), stale detection, EventBus lifecycle events; manager end-to-end tests |
| 40 | Event system (typed, bounded, observable) | DONE | app-events 0.1; 7 bus tests |
| 41 | SQLite database + migrations | DONE | app-db 0.1; embedded forward-only migrations, repos; 16 tests |
| 49 | Android app shell (Compose UI) | DONE | apps/android (Kotlin 2.0.21, Compose via BOM 2024.12.01, minSdk 26/targetSdk 36); P2-04: vault unlock/create screens, host list + create form, terminal view (100 ms snapshot poll, monospace grid, real cursor block, session tabs); debug APK 29.7 MB both ABIs |
| 50 | Rust/Android JNI bridge | DONE | remote-studio-core cdylib: P1 8 exports + P2-04 9 exports (vaultCreate, profileList/Create, terminalConnect/Input/Resize/Screen/Close/Sessions), pull-based JSON (D-014); **defect fixed P2-04**: class mangling `CoreCore`→`Core` (old exports could never bind on device); packaged-APK .so: 17 correct exports, 0 CoreCore; runtime-on-device verification still blocked (no device) |
| 44 | Network tools (ping/dns/port/traceroute/TLS inspect) | PLANNED | Phase 6 |
| 45 | Automation (snippets, batch, schedule, approval) | PLANNED | Phase 7 |
| 46 | Notification engine (Android notifications) | PLANNED | Phase 7 |
| 47 | Audit log | PLANNED | Phase 7 |
| 48 | Plugin system | DEFERRED | Post-release extension; explicit decision needed first |
| 51 | Release APK (signed) | PLANNED | Phase 10 |
| 52 | Cloud sync | DEFERRED | Spec: optional, never mandatory |
| 53 | Profile management UI (create/list) | PARTIAL | P2-04: list + password-auth create over bridge (host/name/port/username/password → vault secret); key-auth UI + edit/delete P2-05+ |
| 54 | Terminal screen + session tabs | TESTED | P2-04: TerminalService (owned tokio rt) — connect per profile, input, resize, close; snapshot = true renderer grid (cursor/scrollback/text); 100 ms poll UI, monospace grid + cursor block, tabs; 3 host tests vs real sshd (echo round-trip through service) |
| 55 | Known-hosts trust management UI | TESTED | P2-05: trust prompt dialog (fingerprint shown, Accept&connect / Reject&forget) + Known Hosts screen (list trusted/pending, forget); bridge knownHosts/Confirm/Forget with JNI exports verified in APK |
| 56 | Shell exec + exit status | TESTED | P2-06: `TerminalSession::open_exec` (session channel, `exec` request, no PTY — a shell request makes OpenSSH silently ignore exec); pump drains past Eof (OpenSSH order: EOF before EXIT_STATUS) and emits `TerminalEvent::Exited`; stdout renders into the grid; snapshot exposes `exit_code` (bridge JSON + Kotlin `Screen.exitCode`); host tests vs real sshd: echo→Exited(0)+stdout "rs-exec-42", `exit 7`→Exited(7) |
| 57 | Local port forward (`-L`) | TESTED | P2-06: `ssh_engine::forward::open_forward` — local listener, one `direct-tcpip` channel per accept, bidirectional byte pump; smoke test completes a real HTTP GET through the tunnel to an in-test HTTP server (spec §35) |
| 58 | Session history (real rows) | TESTED | P2-06: `ConnectionManager` writes `HistoryRepo` rows — start on successful connect, finish(`end_reason="user"`) on disconnect; failed attempts write nothing; manager tests assert row presence/absence |
| 59 | Keepalive under idle | TESTED | P2-06: e2e vs real sshd — parked handle with `keepalive_interval_s: 1` stays alive >3 s fully idle and still opens a channel afterwards |
| 60 | SFTP engine (protocol client) | TESTED | P3-01: `SftpEngine::open` fresh dial (`dial_for_profile`, AR-2) + sftp subsystem + `SftpSession`; TOFU pend→confirm→handshake+canonicalize+create/read/stat/remove round-trip byte-exact; typed status mapping proven via real permission-denied (/root/.bash_history) |
| 61 | File operations (list/mkdir/rename/move/delete/chmod/chown) | TESTED | P3-02: `FileManager` — list (hidden filter, dirs-first, symlink target resolved, octal perms, mtime), stat/lstat, mkdir, rename/move, streamed copy byte-exact, count-gated recursive delete (mismatch→ResourceLimit), chmod round-trip, chown refusal honest, `..` traversal refused before any server round-trip |
| 62 | Transfers (queue/resume/cancel/conflict) | TESTED | P3-03: `TransferQueue` bounded concurrency (cap observed), Queued→Running→Done/Failed/Cancelled, live progress events, real partial resume (byte-exact after 100 KiB partial), shrunken remote → conflict surfaced, overwrite policies (Refuse/AskOnError+size+mtime/Overwrite), checksum → NotImplemented honest |
| 63 | Remote editor flow | TESTED | P3-04: download-temp with recorded size/mtime/perms, re-stat conflict detection (real mid-edit server change), save = temp+rename (remove+rename fallback — SFTP v3 rename fails on existing target), post-verify size + perms restored (0604), cancel leaves remote intact |
| 64 | Transfer settings | TESTED | P3-05: `transfer.concurrency` (int 1-8, default 3) + `transfer.overwrite.confirm` (bool, default true) in builtin_defs, engine-validated; bridge reads concurrency from settings on every queue open |
| 66 | VNC viewer UI (Android) | TESTED | P4-05: `VncScreen` route (Profiles → vnc profile opens viewer); LaunchedEffect connect on Dispatchers.IO, 100 ms frame pump, DisposableEffect close; vncFrame jbyteArray RGBA direct (no base64); 8 vnc JNI exports verified in APK (nm 36 `Core_`, 8 `Core_vnc`) + classes4.dex VncViewer |
| 65 | SFTP bridge surface (JNI + Kotlin) | TESTED | P3-05: 8 JNI exports (sftpOpen/List/Mkdir/Delete/Rename/Chmod/EnqueueTransfer/CancelTransfer) on a dedicated 2-worker tokio runtime; verified in APK (nm 28 `Core_`, 0 `CoreCore`); Kotlin Core externs + Entry data class + sftpEntries/sftpTransfer |
