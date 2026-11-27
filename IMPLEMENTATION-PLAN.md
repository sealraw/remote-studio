# IMPLEMENTATION-PLAN — Remote Studio

Statuses: NOT STARTED / IN PROGRESS / DONE / BLOCKED. Every task lists dependencies, expected output, acceptance criteria, test requirements. Task IDs are stable.

## Phase 0 — Discovery & Architecture

### P0-01 Environment inspection — DONE (evidence in AGENT-LOG)
- Deps: none. Output: environment table (AGENT-LOG A-01). Acceptance: toolchain, SDK, NDK, targets, network, disk, java all probed with real commands. Tests: n/a (probe).

### P0-02 Dependency audit — DONE (DECISIONS.md D-001…D-012)
- Deps: P0-01. Output: evaluated crates (russh, IronRDP, tokio-tungstenite, rusqlite, tokio, RustCrypto stack) with versions/MSRV/license/features verified via `cargo info`/`cargo add --dry-run`. Acceptance: every critical protocol dependency has a written decision. Tests: resolution dry-runs executed.

### P0-03 Control files — IN PROGRESS
- PROJECT-STATUS.md, IMPLEMENTATION-PLAN.md, FEATURE-MATRIX.md, DECISIONS.md, CHANGELOG.md, AGENT-LOG.md. Acceptance: present, accurate, synchronized.

### P0-04 Architecture & spec docs — IN PROGRESS
- docs/00-overview (product requirements, feature matrix pointer), 01-architecture (system, rust-workspace, android-integration, protocol-architecture, connection-manager, event-system), 02-specifications (ssh, sftp, vnc, websocket, rdp, terminal, monitoring, automation), 03-settings (architecture, catalog, schema, precedence), 04-database (database-design, schema-reference, migration-plan), 05-security (threat-model, credential-vault, security-policies, security-test-plan), 06-ui-ux (design-system, navigation-map, screen-specifications, interaction-guidelines), 07-testing (testing-strategy, integration-tests, compatibility-matrix, verification-report), 08-planning (implementation-roadmap, task-breakdown, dependency-map, risk-register), 09-release (build-guide, release-checklist, known-limitations).
- Acceptance: documents state real decisions; no invented capabilities; each file written when its content is actually decided (not filler).

## Phase 1 — Foundation

### P1-01 Cargo workspace + app-errors + app-events
- Deps: P0-03, P0-04.
- Output: workspace with `crates/app-errors` (thiserror-based error taxonomy) and `crates/app-events` (typed event bus: broadcast channels, bounded queues, subscription filtering).
- Acceptance: `cargo build` + `cargo clippy -- -D warnings` + `cargo fmt --check` clean; unit tests for event bus (ordering, backpressure policy, lagged-receiver behavior) pass.
- Status: DONE (commit f56de06; bus tests 7 pass)

### P1-02 app-db + settings-engine
- Deps: P1-01.
- Output: `crates/app-db` (rusqlite bundled, migrations framework, integrity check, transactional updates), `crates/settings-engine` (setting definitions with id/type/default/validator/scope, three-scope precedence: server override > protocol profile > global, observable changes).
- Acceptance: migration test v1→v2 on representative schema; precedence tests; persistence round-trip tests; all green.
- Status: DONE (45 workspace tests green: 16 app-db, 19 settings-engine; fmt+clippy clean)

### P1-03 credential-vault
- Deps: P1-02.
- Output: `crates/credential-vault` (AES-256-GCM envelope, Argon2id passphrase KDF, KeyProvider trait + Soft/Passphrase providers; AndroidKeystore provider stubbed to provider-trait boundary until device verification possible — clearly marked UNVERIFIED-ON-DEVICE, not fake).
- Acceptance: round-trip, wrong-passphrase rejection, tamper detection (auth-tag failure), zeroize-on-drop tests pass; no plaintext secret ever hits disk (test asserts DB bytes contain no secret).
- Status: DONE (23 vault tests incl. tamper/swap/plaintext-scan/re-wrap; 68 workspace green)

### P1-04 connection-manager (+ session manager core)
- Deps: P1-01, P1-02, P1-03.
- Output: `crates/connection-manager` — ConnectionProfile model (typed, validated), ProtocolType, TransportConfig, lifecycle state machine (Disconnected→Connecting→Authenticating→Connected→Reconnecting→Closed), session registry with limits, health/checks, stats plumbing via app-events.
- Acceptance: state-machine transition tests (including illegal transitions rejected), profile validation tests, registry concurrency tests pass; protocol engines registered via `ProtocolEngine` trait (no engine yet — trait exercised with a loopback test transport).
- Status: DONE (33 connection-manager tests incl. illegal-transition rejection, registry concurrency/limits, manager end-to-end over file-backed DB; loopback test transport does a real duplex byte round-trip; 101 workspace green)

### P1-05 Android application shell + JNI bridge
- Deps: P1-01 (bridge needs cdylib), P1-02…P1-04 for real bindings where available.
- Output: `apps/android` (Kotlin, Compose, minSdk 26 per D-010), `remote-studio-core` cdylib with `bridge` module (JNI surface: coreVersion, settings get/set, vault status), cargo-ndk cross-compile of aarch64/x86_64-android verified.
- Acceptance: `cargo ndk -t arm64-v8a -t x86_64 build --release` succeeds; `./gradlew assembleDebug` produces APK (gradle 8.14.3 cached, AGP via network). Instrumented/runtime verification blocked (no device) — documented, not claimed.
- Status: DONE (bridge module with 8 JNI exports verified via `nm -D` on both ABIs; `cargo ndk` arm64-v8a + x86_64 release .so built; gradle 8.14.3 wrapper + AGP 8.13.0 assembleDebug run — result and runtime caveats recorded in FEATURE-MATRIX/PROJECT-STATUS)

### P1-06 Phase-1 close-out
- Update all control files + docs to actual state; CHANGELOG + AGENT-LOG entries; milestone commit.
- Status: DONE (verification-report.md written; android-integration.md bridge table synced to implemented symbols; known-limitations + build-guide updated; all control files reflect actual state — 104 tests green, 7 commits)

## Phase 2 — SSH (outline; tasks detailed at phase entry)
- P2-01 ssh-engine core (russh integration, connect/host-key/auth pipeline) — acceptance: real connection + auth against local sshd (D-011). **DONE** (config inlined into engine.rs; 3 hostkey unit + 6 sshd integration tests green; workspace 113/113; AGENT-LOG A-09).
  - Deps: P1-04 (engine trait), D-004 (russh 0.65 defaults = aws-lc-rs).
  - Output: `crates/ssh-engine` — `SshEngine` implementing `ProtocolEngine::attempt(profile_id)`; loads the profile via ProfileStore, dials TCP, verifies the host key through a `HostKeyVerifier` (TOFU record into app-db known_hosts on first use; strict requires pinned fingerprint match), authenticates per AuthConfig (password from credential-vault secret id), registers the resulting russh client handle in an engine-side session map keyed by session id, returns AttemptOutcome.
  - Tasks: (a) crate skeleton + russh 0.65 dep, verify aws-lc-rs builds on host; (b) config.rs — russh client config from TimeoutConfig/keepalive; (c) hostkey.rs — HostKeyVerifier trait + TofuVerifier backed by known_hosts repo + strict pinned-fingerprint path; (d) engine.rs — attempt() dial→key-check→auth→Connected with honest error mapping (ConnectFailed on dial, HostKeyRejected, AuthFailed, Timeout); (e) testsupport — SshdFixture spawning a real sshd on 127.0.0.1 with dedicated host key, port from an OS-assigned listen socket, a test user's authorized_keys + password (D-011); (f) integration tests: password auth success, wrong password → AuthFailed, unknown host key + TOFU accept, strict mismatch → HostKeyRejected, dial refused → ConnectFailed.
  - Non-goals: PTY/channel I/O (P2-03), agent auth + keyboard-interactive (P2-02), Android cross-check of aws-lc-rs (follow-up task once sshd tests are green; fallback = `ring` feature per D-004).
  - Acceptance: all above integration tests green against real sshd; `cargo test --workspace` green; gates clean.
- P2-02 ssh-auth (password/key/keyboard-interactive, agent), key management. **DONE** (migration 0003 `profiles_username` + username on ProfileRow/ConnectionProfile w/ 1..=64 validation (D-017); engine auth from profile.username; real russh agent path (connect_env → request_identities → authenticate_publickey_with loop) and kbd-int driver (start/respond ≤8 rounds, echo prompts answered empty); ssh-engine/keys.rs — ed25519 gen, PEM import/export, encrypted PEM bcrypt KDF, vault round-trip helpers; 10 sshd integration tests green incl. new pubkey/kbd-int e2e + honest agent-failure + wrong-username; keys 9 unit tests; fixture fix: tempdir moved to /tmp because sshd reads authorized_keys as uid 1003 and $TMPDIR is 0700 (A-10); fixture sshd uses UsePAM=yes — OpenSSH 9.6 has NO internal kbd-int device without PAM; AGENT-LOG A-10).
  - Deps: P2-01 (SshEngine + SshdFixture), P1-03 (vault), P1-04 (profile model).
  - Output: username on ConnectionProfile (real column, migration 0003 `profiles_username` — NOT auth_json, because username is not a secret and Strict/TOFU UIs need it readable without unlocking the vault; D-017); engine auth uses profile.username (replaces P2-01 test-only `auth_username()`); SSH agent auth (russh `agent` client: connect `$SSH_AUTH_SOCK`/platform socket, list identities, authenticate_publickey_with); keyboard-interactive (authenticate_keyboard_interactive_start/respond feeding a password prompt reply — real interactive flow, exercised via sshd `KbdInteractiveAuthentication` + PAM-less `KeyboardInteractiveAuthentication` config on the fixture); key management module `ssh-engine/keys.rs`: generate ed25519 (ssh-key random), import OpenSSH PEM, export public key in authorized_keys format, store private key + optional passphrase via vault (SecretKind extension) — no plaintext persistence.
  - Tasks: (a) migration 0003 + ProfileRow/ConnectionProfile.username + validation (1..=64 after trim) + store round-trip tests; (b) engine: username from profile + pubkey e2e test vs SshdFixture authorized_keys; (c) agent auth path + unit-testable identity listing (skip when no agent: honest NotImplemented/Skip error, never fake success); (d) keyboard-interactive: server prompts → single password response via vault secret; e2e with sshd kbd-int enabled; (e) keys.rs generate/import/export + vault storage tests; (f) FEATURE-MATRIX rows 4/5/8 + docs sync.
  - Non-goals: agent forwarding, FIDO2/hardware keys, certificate auth, UI.
  - Acceptance: pubkey + kbd-int auth succeed against the real fixture sshd; agent path degrades honestly without a live agent; workspace gates green; commit `feat(p2-02)`.
- P2-03 ssh-terminal engine (PTY, resize, ANSI/UTF-8 state machine `terminal-renderer` core). **DONE**
  - Deps: P2-01/P2-02 (SshEngine parked sessions), D-011 fixture.
  - Output: new crate `terminal-renderer` (vte 0.13 parser → cell grid): SGR (16/256/RGB fg+bg, bold/italic/underline/reset), CUP/CUF/CUB/CUU/CUD/CNL/CPL/CHA/VPA/ED/EL/ICH/DCH/ECH/IL/DL/DECSC/DECRC, C0 (
 
 	 BS), right-edge wrap, scroll-to-scrollback, resize with content preservation + cursor clamp, `Emulator` = persistent parser for chunked reads (bare vte Parser must be reused or split escape sequences lose state). No I/O — pure state machine.
  - Output: new crate `ssh-terminal`: `TerminalSession::open` takes `SshEngine::take_session` handle → `channel_open_session` → `request_pty(xterm-256color)` → `request_shell`; pump task `select!`s channel msgs (Data/ExtendedData → render → Rendered event; Eof/Close → Closed event) against UI commands (Input → `channel.data_bytes`, Resize → `window_change` + local grid resize, Close → eof+close); honest ConnectFailed error mapping; 15 renderer unit tests + 3 ssh-terminal tests (PTY echo e2e `echo rs-pty-$((2+3))` → rendered "rs-pty-5" through the real sshd, resize window_change e2e, PtySize default) — all against the real fixture.
  - Non-goals: DECSTBM scroll regions (full-screen model; logged), alt-screen/buffer swap, bracketed paste, mouse reporting, UI surface (P2-04).
  - Acceptance: renderer unit tests green; PTY e2e vs real sshd green; gates clean; commit `feat(p2-03)`.
- P2-04 UI: terminal screen over bridge, session tabs. **DONE**
  - Deps: P2-03 (TerminalSession), P1-05 (JNI bridge), D-014 (pull event pump).
  - Output: `SshEngine::take_session_for_profile(profile_id)` — engine parks handles under per-profile index so the terminal service can claim the parked handle after `manager.connect` (the registry session id and the engine's internal id are independent).
  - Output: `remote-studio-core/terminal.rs` `TerminalService`: owned tokio multi-thread runtime; `connect(profile_id)` = ProfileStore load → manager.connect (lifecycle + events + registry) → take_session_for_profile → `TerminalSession::open(80x24)`; `input/resize/snapshot/close/list`; snapshot = real grid text_lines + geometry + scrollback length from the P2-03 state machine. Host tests vs real sshd fixture (D-011): connect→prompt rendered, echo round-trip through the service, resize, close.
  - Output: bridge additions (JNI, pull-based JSON like P1): `vaultCreate`, `profileList`, `profileCreate` (name/host/port/username/password → vault secret → AuthConfig::Password, honest VaultLocked), `terminalConnect`, `terminalInput` (UTF-8 → PTY bytes), `terminalResize`, `terminalScreen` (JSON snapshot), `terminalClose`, `terminalSessions`. **Defect fixed:** all JNI exports renamed `CoreCore`→`Core` — Kotlin `object Core` compiles to class `dev.remotestudio.core.Core`, so the P1-05 `Java_dev_remotestudio_core_CoreCore_*` exports could never bind (UnsatisfiedLinkError on device; nm -D only proved the exports existed).
  - Output: Kotlin — `Core.kt` new bindings; MainActivity three real screens: vault unlock/create flow, profile list + create form (password auth), terminal view with session tabs (LazyRow chips), 100 ms poll of `terminalScreen`, monospace text-grid render with cursor highlight, IME send appends \r.
  - Non-goals: colors in the UI renderer (grid attributes exist; Compose color spans later), key-auth profile UI, callback push pump (still pull per D-014), foreground service.
  - Acceptance: service host tests green vs real sshd; cargo gates clean; gradle assembleDebug compiles; commit `feat(p2-04)`.
- P2-05 known-hosts store + TOFU security flow. **DONE**
  - Deps: P2-01 (TofuVerifier auto-records), P2-04 (bridge + TerminalService pattern), spec `docs/02-specifications/ssh-spec.md` §3 ("Unknown + TOFU allowed → surface fingerprint to UI, explicit user accept, persist").
  - Gap closed: P2-01's TofuVerifier auto-accepted and **confirmed** on first sight — the spec and threat model T3 require an **explicit user accept**. The store already had `confirmed_at` for exactly this; the engine never honored the distinction.
  - Output: `TofuVerifier` now records first sightings with `confirmed_at: None` (PendingTrust) and rejects the connect with the recorded fingerprint, host, key type — the UI surfaces it. `KnownHostsService::confirm(host, port)` sets `confirmed_at` and returns the trust row; `forget(host, port)` removes entries; `list()` returns all rows (no key blobs over the bridge). Subsequent connects: unconfirmed row → PendingTrust again (still not trusted); confirmed row + same fingerprint → Accept; confirmed row + different key → Reject (TOFU violation, unchanged).
  - Output: bridge — `knownHosts()` (JSON list), `knownHostConfirm(host, port)`, `knownHostForget(host, port)`; terminal connect error carries `[HostKeyRejected] trust-pending|key-changed|…` so Kotlin can branch honestly (no invented mid-connect callback; reconnect after confirm is the real accept mechanism).
  - Output: Kotlin — trust prompt dialog on `HostKeyRejected` (shows host/fingerprint, Confirm = `knownHostConfirm` + auto-retry connect, Cancel = forget), Known Hosts management screen (list + forget).
  - Non-goals: key-type pinning UI, OpenSSH known_hosts file import/export (separate milestone), mid-handshake interactive prompt (needs callback bridge redesign).
  - Acceptance: hostkey unit tests updated to new semantics (pending → confirm → accept; changed-key reject); sshd integration: first connect → PendingTrust error + unconfirmed row; confirm → second connect succeeds (pubkey + terminal e2e unchanged); gates clean; assembleDebug; commit `feat(p2-05)`.

- P2-06 SSH polish: shell exec + exit status, keepalive e2e, session-history wiring, local-forward smoke. Closes the remaining ssh-spec §35 evidence items. **DONE**
  - Deps: P2-03 (TerminalSession pump), P2-04 (TerminalService), P2-05 (explicit TOFU in every dial), spec ssh-spec §35 test matrix.
  - Output: `ssh-terminal` — `TerminalCommand::Exec(String)` handled in the pump (`channel.exec(true, cmd)` before data flows); `TerminalEvent::Exited { code: u32 }` emitted on `ChannelMsg::ExitStatus` (and `Closed` on Eof/Close unchanged); `TerminalService::exec(profile_id, command) -> AppResult<ExitOutcome{session_id, code}>` opens a NON-PTY channel through a fresh parked handle (engine `take_session_for_profile` → `channel_open_session` → `exec`), collects stdout/stderr into a bounded buffer, exits when ExitStatus arrives; honest `ConnectFailed`/`Timeout` mapping unchanged.
  - Output: session history — `HistoryRepo` (app-db, exists since P0, currently unused) wired into `ConnectionManager`: `connect` inserts a started row on success, `disconnect` finishes it (`end_reason = "user"`, registry epoch time); bytes counters stay 0 (per-channel accounting belongs to the forwarding phase, noted in the plan as a follow-up).
  - Output: keepalive e2e — integration test asserts an idle session with `keepalive_interval_s: 1` + short `read_ms` stays alive over 3 s while a control connection with dead-peer timeout dies (real timing, no fake sleep assertions beyond the fixture's tolerance).
  - Output: local-forward smoke — `SshEngine::open_forward(handle_key, listen_addr, target)` = `channel_open_direct_tcpip` per accepted connection, bytes pumped both ways via `channel.make_reader/make_writer`; test: local TCP listener → forward to fixture sshd port → HTTP GET round-trip against a tiny in-test server.
  - Non-goals: remote `-R` and dynamic SOCKS5 (Phase 6 tunnel-manager per spec), per-channel byte accounting, signal forwarding.
  - Acceptance: exec returns the real exit code of `expr` commands vs the fixture; history rows visible via `HistoryRepo::recent` after manager flows; forward test completes an HTTP request through the SSH tunnel; workspace gates green; assembleDebug; commit `feat(p2-06)`.

## Phases 3–10
## Phase 4 — VNC/RFB (vnc-spec.md; websocket-spec.md for transport)

- P4-01 rfb-protocol crate: pure RFB protocol types + codec, no I/O.
  - Output: protocol-version parse/write ("RFB 003.008\n" style, 3.3/3.7/3.8), security-type enums (None=1, VncAuth=2), VNC-auth challenge/response (DES-ECB, password bytes bit-reversed per byte — convention PROVEN against a sniffed reference vector: password "browsers" + challenge 0c fd 6b 8c … → 44 ee fc 48 …; probe /tmp/rsdbg/probe4), ClientInit/ServerInit (width/height/pixel-format/name), SetPixelFormat/SetEncodings/FramebufferUpdateRequest/KeyEvent/PointerEvent/ClientCutText encoders, framebuffer-update parser (rects: Raw + CopyRect + ZRLE; pseudo-encoding DesktopResize -223, cursor), pixel-format struct (bpp/depth/shift/big-endian + color map), reader that pulls exactly N bytes from a byte stream (split-frame tolerant).
  - ZRLE: zlib (flate2 rust_backend) — 64×64 tiles, run-length + palette subencoding; verify via round-trip against our own encoder + independent python zlib decode.
  - Fixture: real RFB protocol-peer server (RfbFixture) in rfb-protocol tests: serves deterministic framebuffer pattern (e.g. gradient + moving block), real protocol state machine (version→security→init→update loop), VNC-auth with known password, input-echo (records KeyEvent/PointerEvent), ServerCutText, DesktopResize on request; NOT a mock of our client.
  - Acceptance: fixture + client integration tests — handshake 3.8 VncAuth round-trip, pixel-format negotiation, Raw update byte-exact vs fixture pattern, ZRLE update decodes to same pixels, input echo received, split-frame reads (feed fixture bytes in 1..3-byte chunks) — cargo test green, gates clean; commit feat(p4-01).
- P4-02 vnc-engine crate: session over generic AsyncRead+AsyncWrite (transport-agnostic, AR-2).
  - Output: VncSession::handshake(stream, auth, preferred-format) → ServerInit; request_update(incremental), poll_update → rects composited into Framebuffer (Vec<u8> RGBA) + dirty list; send_key/pointer/cut_text; server-cut-text events; DesktopResize handling rebuilds framebuffer; typed errors (ProtocolViolation on malformed, Timeout, AuthFailed, InvalidInput) with verbatim messages.
  - Acceptance: over tokio duplex + real TCP loopback vs fixture: full session (auth→init→update→input→cut-text→resize); incremental request only dirty rects; workspace gates green; commit feat(p4-02).
- P4-03 transports: tcp-transport (TcpStream, port 5900 default) + websocket-transport (tokio-tungstenite WS+WSS, binary frames, fragmentation reassembled to a byte stream exposed as AsyncRead+AsyncWrite so RFB code is transport-agnostic; message boundary ≠ RFB boundary tested with artificially split frames; ping/pong; TLS rustls with TOFU/pinned decision from known_hosts trust store reuse).
  - Acceptance: WS fixture pipes to RFB fixture; full session over WS identical result to TCP; WSS self-signed with explicit trust + pinned fingerprint match/mismatch tests; commit feat(p4-03).
- P4-04 desktop rendering + input modes: framebuffer → dirty-rect consumer; touch modes direct (absolute pointer) / trackpad (relative+scroll, settings); pinch-zoom local viewport only; keysym table (ASCII full, Latin-1 sample, arrows/F1-12/modifiers).
  - Acceptance: keysym unit tests; modes produce correct PointerEvent streams (recorded via fixture echo); commit feat(p4-04).
- P4-05 bridge + Kotlin viewer **DONE**: `VncEngine` ProtocolEngine dispatch (dial+handshake+park under profile id; manager lifecycle), `VncService` singleton (engine+bridge share one instance), per-connect runtime scope, pump task (JoinHandle stored, abort on close); 8 JNI exports (vncConnect/Frame/Size/Pointer/Key/Cut/Close/Sessions) — APK nm 36 `Core_`/8 `Core_vnc`; Kotlin `VncViewer` (Bitmap RGBA, pinch/pan/direct-tap/trackpad, keysym table) + `VncScreen` route; 2 vnc_service tests; workspace 256 passed, clippy/fmt clean, assembleDebug green (A-22, D-026).

## Phase 3 — SFTP (sftp-spec.md)

- P3-01 sftp-engine (DONE, commit cf9bf5c): SFTP protocol client over the SSH engine. New crate `sftp-engine` (protocol only, AR-2). Opens a dedicated `channel_open_session` + `request_subsystem("sftp")` on the parked `russh::client::Handle` (NOT a terminal channel), wraps `russh_sftp::client::SftpSession::new(channel.into_stream())`.
  - Output: `SftpEngine { db, vault }` with `open(profile_id) -> SftpSessionHandle` (parks `SftpSession` per profile, one SFTP session per profile; terminal sessions stay independent); `is_open`, `close`.
  - Typed error mapping: russh-sftp `StatusCode` → app ErrorCode (`NoSuchFile`→NotFound, `PermissionDenied`→PermissionDenied, `Failure`→SftpFailed, timeout→Timeout) with server message preserved verbatim in `AppError.message`.
  - Non-goals: no UI, no queue, no transfer logic, no terminal coupling.
  - Acceptance (PROVEN): real sshd loopback — TOFU pend→confirm→handshake + canonicalize + create/write/read/stat/remove round-trip byte-exact incl. UTF-8; /root/.bash_history → typed PermissionDenied with server message verbatim (tests/sshd_sftp.rs 2/2).
- P3-02 file-manager (DONE, commit 833683f): operations layer over `sftp-engine`. New crate `file-manager`.
  - Output: `list(dir, ListOptions{show_hidden, sort, follow_symlinks})` → `DirEntryVec` with size/perms octal/owner/group/mtime/type/symlink-target (from `read_dir` + `symlink_metadata`/`read_link`); `mkdir`/`create_file`/`rename`/`move`/`delete` (recursive delete counts entries before deleting — caller passes confirmation count); `chmod`/`chown` via set_metadata where server permits; `stat`/`symlink_stat`.
  - Path safety: absolute-path normalization; `..` components rejected (SFTP is server-rooted; UI sandbox optional per profile — out of scope P3); symlink targets reported, never followed implicitly for delete.
  - Acceptance (PROVEN): real sshd — list incl. hidden + symlink resolved target + dirs-first, mkdir/rename/move/copy byte-exact, count-gated recursive delete (mismatch→ResourceLimit, correct count→wipe), chmod 0600↔0644 round-trip, chown refusal surfaced honestly, traversal refused pre-server (tests/sshd_files.rs 3/3).
- P3-03 transfer-engine (DONE, commit f41e94e): queue + resume + overwrite policy. New crate `transfer-engine`.
  - Output: `TransferQueue` — bounded concurrency (default 3, settings `transfer.concurrency`), states Queued→Running→{Done,Failed,Cancelled}, progress events (bytes/total/rate) on EventBus, cancellation; download = read-from-offset resume (`open_with_flags(READ)`, `start_seek(offset)`, size reconciliation vs remote stat), upload = append-from-offset (`APPEND|WRITE|CREATE`), unsupported/size-mismatch → explicit restart choice surfaced (never silently restart, never fake resume); overwrite policy confirm-on-overwrite with size+mtime conflict surfacing.
  - Non-goals: checksum verification (server-side hashing needs shell exec — deferred; surfaced Unavailable when requested), no editor UI.
  - Acceptance (PROVEN): real sshd — 600 KiB byte-exact round-trip + monotonic progress events observed live, cancel mid-transfer leaves partial state, 100 KiB partial + resume → byte-exact identical bytes, shrunken remote → conflict surfaced (never fake resume), queue cap observed (1 Running + 1 Queued under concurrency 1), AskOnError conflict (size+mtime) vs Overwrite vs Refuse, checksum → NotImplemented (tests/sshd_transfers.rs 5/5).
- P3-04 remote editor flow (DONE, commit 60f30b5): download-temp/edit/save with conflict detection per sftp-spec §10 (re-stat remote; mtime/size change → conflict {overwrite|re-download|cancel}; temp+atomic rename via posix-rename extension when detected, documented non-atomic fallback otherwise; post-verify stat size + perms restored). Bridge + Kotlin follow in the same milestone.
  - Acceptance (PROVEN): conflict detected via real remote modification mid-edit (re-stat); SFTP v3 plain rename fails on existing target (no posix-rename in russh-sftp 2.4.0) → documented remove+rename fallback, non-atomic window acknowledged (D-023); post-verify size + perms restored (0604 after rename) + cancel leaves remote bytes intact. Tests 4/4.
- P3-05 UI file browser + bridge surface (DONE, commit 2599926): JNI sftpOpen/List/Mkdir/Delete/Rename/Chmod/EnqueueTransfer/CancelTransfer on a dedicated 2-worker tokio runtime (D-019-style isolation); Kotlin Core externs + Entry/sftpEntries/sftpTransfer; settings `transfer.concurrency` (1-8, default 3) + `transfer.overwrite.confirm` in builtin_defs. Evidence: assembleDebug green, APK nm 28 `Core_` / 0 `CoreCore`, clippy clean, 164/164.

Further phase breakdowns are authored at each phase entry (kept out of this file until their interfaces are established — directive §5/§23 forbids speculative filler).

## Phase 5 — RDP (rdp-spec.md; gate D-027 PASSED)

- P5-01 rdp-engine crate **DONE**: X.224 negotiation + TLS + CredSSP(NLA) over ironrdp-tokio 0.12 / ironrdp 0.17 — real protocol state machines via the library (connect sequence through `into_connected`; capabilities/ClientInfo/license arrive inside the finalized connection stream, consumed in P5-02), typed error mapping (negotiation failure vs auth failure vs TLS cert mismatch vs protocol violation, messages verbatim `rdp: `-prefixed), credentials from vault only; rustls server-cert validation with TOFU/pinning via the engine-level `tofu::TofuStore` trait (app-db stays out of the engine; P5-03 core implements it over KnownHostsRepo — same policy as WSS: never silent bypass).
  - Note: russh default `rsa` feature (pkcs1 ^0.8) conflicted with picky's pinned pkcs1 0.8.0-rc.4 → Ed25519-only russh features (D-028). VNC test race fixed via Runtime-owned vnc_service getter (D-029).
  - Acceptance met: 12 protocol-level tests (nego wire roundtrips incl. failure codes + truncated-body typed error, SPKI extraction/fingerprint vs openssl-generated cert, connector-config from real profiles + REAL in-memory vault); aarch64-android cross-build of the crate exit 0; NO fake server tests (spec forbids); workspace gates green 268 passed; commit feat(p5-01) (A-23).
- P5-02 framebuffer + input **DONE**: `SessionStage` compositor = thin wrapper over IronRDP `ActiveStage + DecodedImage` (single framebuffer source of truth; built by-value from `ConnectionResult` — `StaticChannelSet` not Clone). Fast/slow-path frame processing, input ops through the real `ironrdp_input::Database` (press/release dedupe, wheel clamp), software-pointer repaint, typed error mapping (Pdu/Encode/Decode→ProtocolViolation; decompression/bitmap-source→ConnectFailed; `#[non_exhaustive]`→ConnectFailed), `take_bitmap_recovery_request` surfaced. Input: explicit Android-keycode→XT table (NDK keycodes.h verified; letters NOT XT-contiguous; 0xE000 extended; honest None unmapped) + Unicode UTF-16 text path for IME. cliprdr text stays P5-03+ (only where IronRDP behavior is verified — not yet).
  - Acceptance (PROVEN): 19 compositor tests pixel-exact (24/32 bpp bottom-up orientation, 16 bpp quantization r/b `(c*527+23)>>6` g `(c*259+33)>>6`, RLE 16 bpp, RDP6 planar 32 bpp bottom-up + `BITMAP_COMPRESSION|NO_BITMAP_COMPRESSION_HDR`), out-of-bounds/truncation → recovery request not fatal, damage/rect agreement, Database→wire batches (MOVE+DOWN = 1 frame 2 events; extended-flag header bits); input encoder 7 tests; commit feat(p5-02) (A-24).
- P5-03 bridge + Kotlin surface: rdpConnect/Frame/Size/Pointer/Key/Cut/Close/Sessions JNI exports (same shape as P4-05, D-019 runtime isolation); RdpViewer reusing the VncViewer Bitmap/pinch/pan shell; capability matrix updated with explicit statuses (Unverified without Windows host).
  - Acceptance: assembleDebug green, APK nm counts updated, gates green; commit feat(p5-03).

## Commit discipline
Every DONE task group = git commit with conventional message; control files updated in the same commit.
