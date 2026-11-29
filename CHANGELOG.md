# CHANGELOG — Remote Studio

## 2026-11-29 — Phase 7 P7-01: monitoring dashboard wiring (MonitorService + JNI monitorPoll + Kotlin sparklines)
- `remote_studio_core::monitor::MonitorService` — the P6-05 parsers are now LIVE over SSH: ONE parked russh `Handle` per profile in a tokio-Mutex state map (fresh dial on first use / after transport loss; dial failures return before any state is cached), `poll(profile_id)` = one `composite_command()` round trip with back-to-back suppression (results INCLUDING errors cached for `min_interval`), CPU tick + net counter deltas applied to the previous sample per profile (first successful poll → honest `Unavailable` CPU — one `/proc/stat` read is not a rate; later polls → `Estimated`), staleness via `Snapshot::classify`.
- `ssh_terminal::exec_raw(handle, command, max_bytes)` — new non-PTY exec primitive (fresh session channel on the parked handle, verbatim stdout/stderr up to the byte cap, real `ExitStatus`); the P2-03 PTY-grid exec renders through an 80-column screen and cannot serve parsers.
- **ssh-engine root-cause fix**: `client_config` coerced `read_ms=0` ("no read deadline" per profile defaults) into `inactivity_timeout = max(0, 5 s)`. russh 0.65 resets that timer only while `!keepalive_elapsed` (keepalive interval 30 s), so ANY parked handle was torn down ~35 s into idle — every monitor poll more than one interval apart raced a dead transport ("exec channel open failed: Channel send error"). Now `read_ms == 0` → `inactivity_timeout: None`; keepalive interval + `keepalive_max = 3` still detect dead peers.
- JNI `monitorPoll(profileId)` → snapshot JSON with a `prov` tag on every metric field (`measured`/`estimated`/`unavailable`/`stale`); transport/unknown-profile failures surface as typed error JSON, never fabricated values. `Core_monitorPoll` verified in the packaged `.so` on both ABIs.
- Kotlin: `Core.kt` `Metric`/`DiskRow`/`MonitorSnapshot` + `parseMonitorSnapshot`; `MonitorScreen` — CPU/Memory/Net-RX Canvas sparklines (40-sample ring buffers, provenance badge per card, "—" for null), disk table (fs/mount/size/used/avail), 5 s `LaunchedEffect` poll loop honoring `monitoring.poll_interval_s`; ProfilesScreen "Monitor…" entry.
- Settings: `monitoring.poll_interval_s` (Int, 2–600, default 5, Global+Server, Immediate) in `builtin_defs`; `Runtime::monitor()` returns the SAME `Arc<MonitorService>` every call — ptr-equality asserted in `init_wires_all_services` (an earlier draft rebuilt the service when the setting ≠ default, silently dropping all parked handles).
- Tests: 4 host tests vs the REAL sshd fixture (`tests/monitor_service.rs`: real composite poll with provenance assertions, suppression back-to-back, unknown-profile NotFound, staleness flip) — TOFU pend→confirm flow on first dial; workspace 363 passed / 0 FAILED, clippy `-D warnings` clean, fmt clean.

## 2026-11-29 — Phase 6 P6-05: monitor-engine (monitoring-spec §11 provenance parsers + composite poll command)
- New crate `crates/monitor-engine` — the spec §11 binding principle encoded as types: every metric is `Classified<T>` = value + `Provenance` (Measured / Estimated / Unavailable / Stale, each with a UI-renderable `tag()`); fabricated values are impossible by construction.
  - Parsers with tolerances: `/proc/stat` (aggregate + per-core, delta → Estimated with 0–100 clamp, non-positive delta → 0.0 — never a negative rate), `/proc/meminfo` (KiB; missing `MemAvailable` → honest 0 with the classic `total-(free+buffers+cached)` used-fallback), `/proc/loadavg` (GNU + BusyBox truncated; unparsable → `None` = Unavailable, not a fake 0.0), `uptime` (days / H:MM / H:MM:SS, mixed "3 days, 4:02"), `df -P -k` (right-anchored on the `%` column: space-laden device names AND mount paths both survive; exact-6-column GNU rows; header-only → empty), `/proc/net/dev` (per-iface byte counters; rate → Estimated; backwards counter clamps to 0.0), `ps -eo` explicit format (whitespace-token parse for GNU multi-space alignment; `comm` = joined token tail so spaces survive; per-row failure skips the row), `/etc/os-release` (quotes stripped), `uname -r`.
  - `Snapshot::classify(age, stale_after)`: staleness flips EVERY metric to Stale while retaining last-good values; `Unavailable` stays absent — no fabrication.
  - `Poller::new(min_interval, f)` + `poll_now`: back-to-back suppression — the second immediate poll returns the cached result (including transport errors), one round trip per interval.
  - `composite_command()`: ONE shell line per poll (spec: minimize round-trips) touching every collector, `RS-MON-BEGIN:<k>`/`RS-MON-END:<k>` markers + `split_composite` so a missing/failed source stays Unavailable instead of poisoning the next chunk.
- 11 tests (`tests/monitor_parse.rs`) against RECORDED REAL outputs captured on the live host (procps `ps`, GNU `df -P -k`, BusyBox `df -P -k`, real `/proc/stat|meminfo|loadavg|net/dev`, real `os-release`/`uname -r`/`uptime`) — the spec forbids invented formats; provenance semantics, staleness and suppression pinned.
- SSH-channel wiring (JNI/Kotlin sparkline) deferred to Phase 7 — the spec itself is `Status: PLANNED`; scope kept consistent with M18 (crate-only).

## 2026-11-29 — Phase 6 P6-04: telnet RFC 854/855 honest NVT client + serial decision gate (D-038)
- New crate `crates/telnet-engine` — REAL protocol implementation, no mocks:
  - `NvtParser`: pure RFC 854 FSM — data/IAC states, `IAC IAC`→literal 0xFF in both directions, WILL/WONT/DO/DONT answered explicitly (WONT/DONT default; DO for SGA(3)/NAWS(31)/TTYPE(24); peer WILL ECHO refused with DONT — we render locally), SB…SE buffered whole; an unterminated SB never leaks into the NVT stream; NAWS subnegotiation parsed (16-bit BE words, IAC-doubled).
  - `NvtSession`: tokio pump task (select over commands + reads), `Input` wire-escaped on send, `Resize(w,h)` → `IAC SB NAWS 0 w 0 h IAC SE` with 0xFF bytes doubled, `Close`, events `Data`/`Closed`; rendered view reuses `terminal-renderer::Screen::text_lines` (same snapshot shape as the SSH terminal).
  - Honest errors: refused dial/timeout → `ErrorCode::ConnectFailed`; peer close → `NvtEvent::Closed`.
- 6 wire tests (`tests/telnet_wire.rs`) against a REAL busybox `telnetd -l /bin/sh` fixture (protocol peer, same philosophy as the sshd fixture) plus hand-driven RFC 854 TCP peers: shell echo roundtrip, `cat -A` proves a doubled IAC arrives as ONE 0xFF at the peer (M-^?), exact 3-byte reply sequences, exact NAWS subneg bytes, typed ConnectFailed, Closed on EOF, SB-payload withholding.
- Serial console: decision D-038 — DEFERRED to Phase 7. Probed facts pinned: `libc::openpty` does not link on bionic; `posix_openpt`+`grantpt`+`unlockpt`+`ptsname_r`+termios(B115200) chain links clean on aarch64-linux-android (`ptsname_r` needs an `extern "C"` decl); host `/dev/ttyS0` honest EACCES (no dialout group), no USB-serial hardware → no end-to-end test possible in Phase 6.

## 2026-11-29 — Phase 6 P6-03: net-diagnostics — honest ICMP ping/traceroute, mDNS, bounded port scan, DNS + TLS inspect
- New crate `crates/net-diagnostics` (6 modules, all REAL probes — failures typed, never fabricated):
  - `icmp`: unprivileged SOCK_DGRAM ICMP (`ping_group_range`-gated). Kernel REWRITES the echo id with the socket's local port on dgram ICMP sockets, so the id is taken from `bind(("0.0.0.0",0))` + `getsockname` — a pid-based id sees 0 replies (root-caused live). Traceroute reuses the same socket with per-hop `IP_TTL`, classifying Time Exceeded (type 11), Destination Unreachable (type 3, code surfaced) and Echo Reply. No `ping_group_range` → `AppError::PermissionDenied` with the sysctl remediation hint; NO raw-socket or ping-binary fallback. E2E-verified live: `ping_group_range` widened → 3/3 loopback replies + 1-hop traceroute; restored to `1 0` after.
  - `mdns`: handcrafted DNS-SD querier (RFC 6762/6763) over multicast UDP 5353 — PTR/SRV/TXT/A query + response parse (name compression pointers), PTR stores the OWNER name (DNS-SD semantics); binds 5353 with ephemeral-port fallback when avahi holds the port.
  - `scan`: bounded TCP connect scan — MAX_PORTS=1024, MAX_CONCURRENCY=64, per-port timeout, FULL ascending result (open + closed), `service` from the IANA name table.
  - `dns`: A/AAAA via the system resolver (`lookup_host`); reverse PTR via `libc::getnameinfo(NI_NAMEREQD)` on a blocking thread (ABI-split: glibc takes `socklen_t` for all lengths, bionic takes `size_t` for the buffer lengths — both compile).
  - `tls`: rustls connect + certificate facts (subject/issuer CN via own ASN.1 parser, NotBefore/NotAfter UTCTime+GeneralizedTime, `SHA256:<b64>` SPKI fingerprint from a self-contained FIPS 180-4 implementation, NIST vectors tested). `TlsOptions::Strict` requires PEM roots (missing/failed → ConnectFailed); `TrustFirst` = TOFU with `verified:false` + full cert facts for the confirm UI.
  - `echo`: TCP reachability probe with optional banner read (used for port "service" hints).
- 33/33 host tests (`cargo test -p net-diagnostics`), ICMP suite skip-guarded via `icmp_available()` so default-sysctl machines still pass (honest PermissionDenied asserted instead).
- Core wiring: `runtime::net_diag` re-export module; bridge `net_rt()` (static 1-worker runtime, D-019 pattern) + `tunnel_spawn_blocking` (fully-qualified `app_errors::AppResult` — the type is not imported in bridge.rs) + 6 JNI exports `netPing(host,count,timeoutMs)`, `netTrace(host,maxHops,timeoutMs)`, `netMdns(serviceType,collectMs)`, `netScan(host,fromPort,toPort,timeoutMs)`, `netDns(name)`, `netTls(host,port,optsJson)` — `nm -D` shows all 6 `Core_net*` in BOTH ABI `.so`.
- Kotlin: `Core.kt` externs ×6; `DiagnosticsScreen` (route from Home) — host field + Ping / Trace / DNS / mDNS / Scan 1-1024 / TLS :443 buttons, JSON parsed with `org.json` into one-line results; `./gradlew clean assembleDebug` BUILD SUCCESSFUL.
- Gate: workspace `cargo test --jobs 1` green, `cargo fmt` clean, `cargo clippy --workspace --all-targets -D warnings` exit 0.

## 2026-11-28 — Phase 6 P6-02: tunnel-manager — per-profile tunnel rules + lifecycle
- New crate `crates/tunnel-manager` (lifecycle ONLY; all SQL lives in app-db per repo convention): `TunnelManager {db, live}` over `app_db::repo::tunnel_rules::TunnelRulesRepo` — `rules_for_profile`, `record_resolution`, `open_for_handle(profile_id, handle)` (local → `open_forward`, dynamic → `open_dynamic_forward`, remote skipped: needs a fresh dial per D-033), `open_remote_for_profile(profile_id, vault)` (fresh dial + `spawn_pump` only when target host+port set), `close_all` (idempotent via shared `Arc<ForwardCell>`; `take()` then stop).
- Autosave on connect: a rule stored with `bind_port = 0` ("resolve at open") has the engine-reported port written back after a successful open (`record_resolution`), so re-opening keeps a stable listener port.
- russh `Handle` is not Clone (private `UnboundedReceiver<Reply>`): `open_for_handle` consumes it by value and the FIRST enabled local/dynamic rule takes it — additional rules need their own session (documented in-code).
- app-db: migration `0004_tunnel_rules.sql` (`tunnel_rules`: profile_id, kind CHECK local/remote/dynamic, bind_address DEFAULT 127.0.0.1, bind_port DEFAULT 0, target_host/target_port, enabled; idx on profile) + `repo/tunnel_rules.rs` (`RuleKind` tag round-trip, save insert/update, list_for_profile ordered, get, delete→bool).
- Runtime: `Runtime.tunnel_manager` field + `tunnels()` getter (D-029 parity).
- Bridge: 5 JNI exports `tunnelRules(profileId)`, `tunnelRuleSave(body)`, `tunnelRuleDelete(id)`, `tunnelOpen(profileId)` (local/dynamic reuse the engine's parked session; remote fresh-dials via `vault_arc()`; JSON list of `{ruleId, boundPort}`), `tunnelCloseAll()`; async engine calls on a dedicated 1-worker runtime (D-019 pattern).
- Kotlin: `Core` externs ×5; `TunnelsScreen` (rule list with Edit/Delete, kind selector local/remote/dynamic, bind/target fields, enable Switch, Save/Cancel, Open now → live bound-port list, Close all) + `Screen.Tunnels` route from the Profiles screen (SSH profiles only).
- APK: arm64-v8a + x86_64 `libremote_studio_core.so` rebuilt (5 `Core_tunnel*` exports each via `nm -D`); `./gradlew assembleDebug` BUILD SUCCESSFUL.
- Tests: app-db `rule_kind_validation`/`rule_persists_through_migration_0004` (18/18 crate total); `tunnel-manager` tests/rules.rs 5/5 vs the REAL sshd fixture (D-016): CRUD persistence incl. migration-0004, failed connect leaves rule unresolved, successful connect autosaves the resolved port, local listener echo round-trip byte-through-tunnel, close_all → connect refused. fmt clean, clippy `-D warnings` exit 0.

## 2026-11-28 — Phase 6 P6-01: extended forwarding — dynamic SOCKS5 (`-D`), remote (`-R`), jump chain (`-J`)
- `ssh-engine/src/forward.rs`: `open_dynamic_forward(handle, local_port)` — RFC 1928 SOCKS5 server on a local listener: NO_AUTH + CONNECT only (BIND/UDP ASSOC → reply 0x07 CMD_NOT_SUPPORTED; wrong version → close with no reply; ATYP ipv4/domain/ipv6); each CONNECT resolves via the real `direct-tcpip` channel and pumps both directions.
- `open_remote_forward(profile, db, vault, bind_address, bind_port)` — fresh dial with the `forwarded-tcpip` queue armed from the start (D-033), real `tcpip-forward` global request, server-reported bound port surfaced; `RemoteForward::stop` sends the real `cancel-tcpip-forward`; `spawn_pump` dials a fresh local TCP per accepted channel and pumps both directions.
- `ssh-engine/src/jump.rs`: `connect_via_chain` — hop-1 plain TCP, hop N+1 via `channel_open_direct_tcpip` through the previous handle + `client::connect_stream`; per-hop verifier + auth from each hop's profile (D-034, D-021).
- Engine: `SshHandler` override `server_channel_open_forwarded_tcpip` (accept + queue), `dial_for_profile_with_queue`, shared `authenticate()`.
- Tests: `tests/sshd_forwarding.rs` (4 e2e tests vs REAL sshd, D-016 fixture): SOCKS5 HTTP GET roundtrip; SOCKS5 rejects username/password offer (0xFF), BIND (0x07), version-4 close; remote forward HTTP GET roundtrip + cancel-refuses-connect; two-hop jump chain with mid-test TOFU pend/confirm on hop 2. sshd_integration 12/12 unchanged; workspace green.

## 2026-11-27 — Phase 5 P5-04: RDP clipboard (cliprdr text exchange)
- `rdp-engine/src/cliprdr.rs`: `ClipTextBackend` implements the REAL `ironrdp_cliprdr` backend (temporary_directory/caps/on_ready/on_request_format_list/on_remote_copy/on_format_data_request/on_format_data_response + file/lock no-ops) over `ClipTextState` (atomics + `Mutex<String>` shared by `Arc` — D-032 non-reentrant flag-driven drain); `CF_UNICODETEXT`, 1 MiB cap, UTF-16LE+CRLF+NUL wire shape with LF normalization; 8 codec-level unit tests (MonitorReady handshake, 3-PDU init batch, format-list ack + sequence bump, paste response/error, submit roundtrip, oversize reject, constant id).
- Attach: `ConnectorConfig.cliprdr: Option<ClipTextHandle>` → `session.rs` attaches `CliprdrClient` via `attach_static_channel` BEFORE `connect_begin` (GCC advertises the channel); opt-in (absent = P5-03 behavior).
- Compositor: `SessionStage::clipboard_send_text/request_text/submit_text/submit_error/drain` encode PDUs through `ActiveStage::process_svc_processor_messages` (MCS routing + TPKT); drain runs as a PUMP STEP after frame processing (failures degrade to a log note, never session teardown).
- Core: pump drain hook; `RdpService::clip_set` (snapshot text + initiate_copy) and `clip_get` (initiate_paste + lock-free poll of `ClipTextHandle.take_paste_result`, bounded by JNI timeout).
- Bridge: JNI `rdpClipSet(sessionId, text)` / `rdpClipGet(sessionId, timeoutMs): String?` (null on timeout, tagged error throws); Kotlin `Core` externs + `RdpViewer.copyLocalToRemote/pasteRemoteClipboard` + RdpScreen `Clip→`/`→Clip` buttons (Android ClipboardManager).


## 2026-11-27 — Phase 5 P5-03: RDP bridge + Kotlin viewer
- `RdpService` in remote-studio-core: engine-registry dispatch ("rdp"), dedicated 2-worker runtime (D-019), Runtime-owned getter (D-029 parity); per-session pump (`read_pdu` → compositor → responses written via `ironrdp_async::FramedWrite`), pointer/key/Unicode input, verbatim `last_attempt_error` on failed attempts.
- TOFU over known_hosts: `RdpTofuStore` (key_type `rdp-tls-spki`) records the first sighting UNCONFIRMED by parsing the fingerprint from the verbatim `trust-pending:` rejection; UI confirm + reconnect is the accept mechanism (SSH parity); lookup is port-agnostic; Strict+pin → pinned policy.
- ironrdp-async leftover fix: X.224 confirm over-reads into TLS bytes on server pipelining — `session.rs` carries the leftover into `TokioFramed::new_with_leftover` (replaces `into_inner_no_leftover`).
- Bridge: 8 JNI exports `rdpConnect/Frame/Size/Pointer/Key/Cut/Close/Sessions`; Kotlin `Core` externs + `RdpViewer` (Android keycode table, Unicode text path) + `RdpScreen` route (rdp profiles open the viewer).
- APK: 44 `Core_` JNI symbols (8 `Core_rdp`); host tests prove dispatch honesty + TOFU first-sighting against a real rustls TLS endpoint; real-session evidence still requires a Windows host (recorded blocker).

## 2026-11-27 — Phase 5 P5-02: compositor + input mapping
- `SessionStage` in rdp-engine: thin wrapper over IronRDP `ActiveStage + DecodedImage` (single framebuffer source of truth), built by-value from `ConnectionResult`; fast-path/slow-path frame processing, input ops through the real `ironrdp_input::Database`, software-pointer repaint, typed error mapping (protocol violation vs connect failure, `rdp: `-prefixed verbatim), bitmap-recovery-request surfaced.
- Input: explicit Android-keycode→XT-scancode table (NDK keycodes.h verified; letters NOT XT-contiguous; 0xE000 extended forms; honest None for unmapped) + `operations_for_key` and Unicode (UTF-16) text path for IME.
- 19 new tests: pixel-exact 24/32/16 bpp + RLE 16 bpp + RDP6 planar 32 bpp (bottom-up wire + NO_BITMAP_COMPRESSION_HDR facts), out-of-bounds/truncation → recovery request, damage/rect slice agreement, Database→wire event batches (MOVE+DOWN 1 frame 2 events; extended-flag header bits), scancode tables, wire round-trip (press/release dedupe, wheel MouseEvent + WHEEL_NEGATIVE, sync flags).
- Workspace gates: fmt clean, clippy `-D warnings` exit 0, **287 passed / 0 failed**.


## 2026-11-27 — P3-05: settings + bridge + Kotlin surface for SFTP
- **Settings:** `transfer.concurrency` (1-8, default 3) and `transfer.overwrite.confirm` (default true) added to builtin definitions; the bridge reads concurrency from the settings engine on every queue open.
- **JNI bridge (Android):** sftpOpen, sftpList (JSON entries incl. symlink targets + octal perms), sftpMkdir/Delete/Rename/Chmod, sftpEnqueueTransfer (direction, overwrite policy, resume → transfer id), sftpCancelTransfer. Dedicated 2-worker tokio runtime isolates SFTP calls from the terminal service (D-019 pattern).
- **Kotlin:** 8 externs + Entry data class + sftpEntries()/sftpTransfer() helpers.
- Verified in the debug APK: 28 `Core_` JNI exports (20 previous + 8 new), 0 stale `CoreCore`; gradle assembleDebug green; workspace 164/164; clippy `-D warnings` clean.

## 2026-11-27 — P3-04: remote editor flow
- **EditorSession** (file-manager::editor): download-temp + recorded remote metadata (size/mtime/perms); conflict = re-stat before save (size OR mtime delta) with {Overwrite|ReDownload|Cancel}; save writes a remote temp file and renames over the target — SFTP v3 plain rename fails on existing targets (no posix-rename in russh-sftp 2.4.0), so remove+rename fallback is implemented and documented non-atomic (D-023); post-verify size and restore+verify permissions (rename replaces the inode).
- Test vs real sshd: clean save + perms 0604 restored, real mid-edit modification detected, cancel leaves remote untouched, overwrite wins, 4/4 green.

## 2026-11-27 — P3-01..P3-03: SFTP engine, file manager, transfer queue
- **sftp-engine** (P3-01): SFTP subsystem client over a fresh ssh-engine dial (`dial_for_profile` — no terminal handle sharing, AR-2); typed status-code mapping with server messages verbatim; path validation (absolute, no `..`). Tests vs real sshd: TOFU pend→confirm→handshake, byte-exact round-trip, real permission-denied mapping.
- **file-manager** (P3-02): list (hidden filter, dirs-first, symlink targets, octal perms, mtime, owner/group when resolvable), stat/lstat, mkdir, rename/move, streamed copy (sshd has no copy extension), count-gated recursive delete (`ResourceLimit` on confirmation mismatch), chmod/chown via setstat, path safety on every op. Tests vs real sshd cover listing metadata, byte-exact copy, count-gate refusal + wipe, chmod round-trip, honest chown refusal.
- **transfer-engine** (P3-03): bounded-concurrency queue (semaphore, default 3), state machine Queued→Running→Done/Failed/Cancelled, cooperative cancellation, bus events (`Transfer` category: Started/Progress/Finished). Real resume: download from local partial offset (remote seek), upload APPEND after remote size; post-transfer size reconciliation both directions; shrunken remote → conflict surfaced (no silent restart, no fake resume). Overwrite policies Refuse/AskOnError(size+mtime conflict)/Overwrite; checksum verification surfaced NotImplemented (no SFTP v3 hash extension). Tests vs real sshd: 600 KiB byte-exact round-trip with live monotonic progress, cancel mid-transfer, 100 KiB partial resume byte-exact, concurrency cap observed, conflict + overwrite + NotImplemented.
- 163/163 workspace tests green; fmt + clippy `-D warnings` clean.

## 2026-11-27 — P2-06: shell exec + exit status, keepalive e2e, forwarding smoke, session history wiring
- **Shell exec + exit status** (ssh-spec §35): new `TerminalSession::open_exec` — session channel with an `exec` request, NO PTY/shell (verified: once a shell is requested OpenSSH silently ignores a later exec; the bytes land in the shell's stdin). The pump now drains past `ChannelMsg::Eof` (OpenSSH sends EOF **before** EXIT_STATUS — closing on Eof loses the exit code) and emits `TerminalEvent::Exited { code }`; `ChannelMsg::Close` still closes. Output keeps rendering into the screen grid. Host tests vs real sshd: `echo rs-exec-$((6*7))` → `Exited(0)` + "rs-exec-42" on screen; `exit 7` → `Exited(7)`.
- `ScreenSnapshot` gained `exit_code: Option<u32>`; bridge JSON + Kotlin `Screen.exitCode` (nullable) surface it to the UI.
- **Local forward smoke** (spec §35): new `ssh_engine::forward::open_forward(handle, local_port, target_host, target_port)` — binds 127.0.0.1, opens one `direct-tcpip` channel per accepted connection, pumps bytes both ways (Eof→shutdown, Close→teardown). Test completes a real HTTP GET through the tunnel to an in-test HTTP server. Remote `-R`/SOCKS5 stay Phase 6 per spec.
- **Session history wired**: `HistoryRepo` (idle since P0) now fed by `ConnectionManager` — a real row starts on every successful connect (profile/protocol/started_at), finishes with `end_reason="user"` on disconnect; failed attempts write nothing. Bytes stay 0: per-channel accounting belongs to the forwarding phase. Manager tests assert row presence while connected, `ended_at`+reason after disconnect, zero rows after failed attempts.
- **Keepalive e2e** (spec §35): parked handle with `keepalive_interval_s: 1` stays alive fully idle >3 s and still opens a channel afterwards (real sshd, real timing).
- 152/152 tests green; fmt + clippy `-D warnings` clean; gradle assembleDebug green (compileDebugKotlin+packageDebug ran); APK .so: 20 `Core_` exports, 0 `CoreCore` (P2-06 adds no JNI surface — exec snapshot travels through `terminalScreen`).

## 2026-11-27 — P2-05: known-hosts trust flow (explicit confirm, fingerprint surfacing)
- Security gap closed: TOFU no longer auto-accepts first-sight host keys. The verifier records them **unconfirmed** and the connect fails with `trust-pending: new host key fingerprint <SHA256:…>`; only an explicit user accept (confirm) trusts the key — matching ssh-spec §3 and threat model T3.
- New `KnownHostsService` (remote-studio-core): list / confirm(host, port) / forget(host, port) / lookup; `KnownHostsRepo::list()` added in app-db.
- Bridge: `knownHosts()`, `knownHostConfirm(host, port)`, `knownHostForget(host, port)` (JNI `Core_` prefix; verified in packaged APK: 20 `Core_` exports).
- Kotlin: trust prompt dialog (fingerprint + key type shown; Accept&connect / Reject&forget) and a Known Hosts management screen (trusted/pending per row, Forget).
- Changed-key detection unchanged: confirmed key that changes = hard `HostKeyRejected` with both fingerprints.
- Tests: 148/148 (new trust-service unit test; hostkey/sshd-integration/terminal/PTY tests updated for the pend→confirm→reconnect flow).

## 2026-11-27 — P2-04: terminal UI over bridge + session tabs (JNI naming fix)
- New `TerminalService` in remote-studio-core: owned tokio runtime; real connect flow per profile, PTY sessions, input/resize/snapshot/close; snapshots are the true renderer grid state (cursor, scrollback, text lines).
- ssh-engine now parks connection handles under the profile id so services can claim them after `ConnectionManager::connect`.
- JNI defect fixed: all exports renamed `Java_dev_remotestudio_core_CoreCore_*` → `Java_dev_remotestudio_core_Core_*` (Kotlin `object Core` compiles to `dev.remotestudio.core.Core`; the old names could never bind on device). Verified in the packaged APK .so: 17 correct exports, 0 `CoreCore`.
- New bridge surface: `vaultCreate`, `profileList`, `profileCreate` (password → vault secret → AuthConfig::Password), `terminalConnect/Input/Resize/Screen/Close/Sessions` — pull-based JSON, honest error tags.
- Kotlin UI: vault unlock/create flow, host list + create form, terminal view with session tabs, 100 ms snapshot poll, monospace grid render with real cursor block, IME send appends \r.
- Tests: 3 new `terminal_service` host tests vs real sshd (echo round-trip through the service, resize, honest failures). Workspace 147/147; gradle assembleDebug green; AGENT-LOG A-12.

## 2026-11-26 — P2-03: ssh-terminal engine + terminal-renderer
- New crate `terminal-renderer`: genuine ANSI/UTF-8 state machine (vte 0.13) rendering into a cell grid — SGR colors (16/256/RGB fg+bg) + text styles, cursor movement, ED/EL/ICH/DCH/ECH/IL/DL, DECSC/DECRC, C0 controls, DECAWM wrap, LF scroll into a scrollback ring, resize with content preservation. `Emulator` keeps parser state across chunked reads (a fresh parser per chunk silently drops split escape sequences — tested).
- New crate `ssh-terminal`: `TerminalSession::open` takes the parked russh handle from `SshEngine::take_session`, opens a session channel, requests a real PTY (xterm-256color) + shell, and pumps: server output → renderer → `Rendered` events; user `Input` → channel data; `Resize` → `window_change` + local grid resize; `Close` → eof/close → `Closed` events. Honest failure mapping, no fallbacks.
- Tests: 15 renderer unit tests; 3 ssh-terminal integration tests against the real sshd fixture incl. a full PTY echo round-trip (`echo rs-pty-$((2+3))` → rendered "rs-pty-5").
- Known limits (AGENT-LOG A-11): DECSTBM scroll regions untracked (full-screen model), no alt-screen/bracketed-paste/mouse reporting yet (P2-04+).

## 2026-11-26 — P2-02: ssh-auth (agent, keyboard-interactive, key management, profile username)
- Username is now a real profile column (D-017): migration 0003 `profiles_username`, `ProfileRow.username`, `ConnectionProfile.username` (1..=64 after trim, honest validation error on legacy empty rows). Engine auth (all methods) uses profile.username; the P2-01 test-only `auth_username()` hardcode is gone.
- Real keyboard-interactive: `AuthConfig::KeyboardInteractive { password_secret_id }`; engine driver answers up to 8 info-request rounds (echo prompts → empty, non-echo → vault password). Fixture lesson: OpenSSH 9.6 needs `UsePAM=yes` for kbd-int (no internal device without PAM) — recorded in A-10.
- Real SSH agent: `connect_env` → identity listing → `authenticate_publickey_with` loop; unreachable agent → InvalidInput, empty identities / refusal / sign failure → honest AuthFailed. No fallback to other methods.
- Key management (`ssh-engine/keys.rs`): ed25519 generation (OS RNG), OpenSSH PEM import/export, passphrase-encrypted PEM (bcrypt KDF) + decrypt, authorized_keys public-line export, SHA256 fingerprints, vault round-trip (`generate_and_store`/`load_from_vault`); engine Key arm now uses the same loader.
- sshd_fixture: tempdir moved to /tmp — sshd reads authorized_keys as the target user, and a 0700 `$TMPDIR` breaks pubkey auth (root cause of the milestone's 3 failing tests, DEBUG3-verified).
- Tests: sshd integration 10/10 (new: pubkey e2e, kbd-int e2e, agent honest-failure, wrong-username); ssh-engine lib keys 9/9 (incl. `ssh-keygen -y` cross-check). Workspace gates green (fmt, clippy `-D warnings`, `cargo test --workspace`).

## 2026-11-26 — P2-01: ssh-engine core
- New crate `ssh-engine`: real SSH transport over russh 0.65 (D-004, aws-lc-rs). `SshEngine` implements `ProtocolEngine` for tag `ssh`: loads the profile, dials with a connect timeout, verifies the host key per policy, authenticates, parks the russh `Handle` for the P2-03 terminal engine, returns honest `AttemptOutcome` (Connected only after real key-check + auth success).
- Host-key policies: TOFU records first-use keys into app-db `known_hosts` (real rows: fingerprint `SHA256:<b64>`, OpenSSH-format; raw key blob via ssh-encoding), fail-closed reject on changed key; strict compares the profile's pinned fingerprint. Unit tests 3/3.
- Auth per AuthConfig: None → authenticate_none; Password → vault secret → authenticate_password; Key → vault PEM (+passphrase decrypt) → authenticate_publickey; Agent/KeyboardInteractive return honest InvalidInput until P2-02.
- Integration tests (D-011, D-016): `SshdFixture` spawns a real `/usr/sbin/sshd` (root, standalone flags, dedicated per-fixture ed25519 host key, OS-assigned port, random per-run `rstest` password via chpasswd stdin). 6 tests green: password success + TOFU row verified, wrong password → AuthFailed, missing secret → NotFound (no auth sent), changed host key → HostKeyRejected, strict wrong pin → HostKeyRejected, dial refused → ConnectFailed.
- Runtime wiring: `Runtime::init` registers `SshEngine` in the EngineRegistry (vault is now `Arc<Vault>` shared with the engine).
- Gates: fmt clean, clippy `-D warnings` clean, `cargo test --workspace` → 113 passed (104 prior + 3 hostkey + 6 sshd integration).

## 2026-11-26 — P1-05: android shell + JNI bridge
- `remote-studio-core` cdylib+rlib: `Runtime` wires Db + EventBus + SettingsEngine (5 real setting defs: font size, scrollback, cursor blink, keepalive interval, host-key policy) + Vault + EngineRegistry + SessionRegistry + ConnectionManager; host tests 3/3.
- JNI bridge (`dev.remotestudio.core.CoreCore`, cfg-gated to android): nativeInit/nativeClose, coreVersion, settingsGet/settingsSet, vaultStatus/vaultUnlock, eventPump (pull-drain ≤64 events/call, D-014). 8 exports verified via `nm -D` on both cross-compiled .so.
- cargo-ndk cross build verified: arm64-v8a + x86_64 release `libremote_studio_core.so` (ELF, correct machine types).
- `apps/android`: Kotlin 2.0.21 + Compose (BOM 2024.12.01), AGP 8.13.0, minSdk 26/targetSdk 36 (D-010); `Core.kt` external-fun binding layer (exact JNI symbol match, `System.loadLibrary("remote_studio_core")`); MainActivity Phase-1 shell reads real core version/settings/vault status via the bridge; gradle wrapper 8.14.3.
- `scripts/build-android.sh`: cargo ndk → jniLibs staging → gradlew assemble{Debug,Release}.
- Vault bug fix (D-015): created headers now persist the Argon2id salt (`KeyProvider::kdf_salt()` + `kdf_params_from`), making cross-restart passphrase unlock actually possible; runtime unlock re-derives the salt from the stored header.
- Gates: fmt clean, clippy `-D warnings` clean, `cargo test --workspace` → 104 passed (101 prior + 3 core). APK: assembleDebug SUCCESSFUL (15.0 MB, both ABIs in APK verified via `unzip -l`). On-device runtime NOT claimed (no device available).
## 2026-11-26 — P1-04: connection-manager
- Connection profiles: typed model (7 protocols, HostSpec IPv4 octet-strict w/o leading zeros + malformed-quad rejection, IPv6 normalize, RFC 1123 DNS), AuthConfig referencing vault SecretIds only, transport (Tcp/WebSocket/SshTunnel), security (TOFU/strict+pinned fingerprint), timeouts with validated ranges. Validation errors carry FieldError payloads.
- Lifecycle state machine: 7 states × 10 events, illegal transitions → `IllegalTransition` (fail-closed), auto-reconnect policy routing (ConnectionLost → Reconnecting when enabled), user disconnect wins over any auto path.
- Reconnect policy: exponential backoff 1s→30s cap (base 1s, ×2.0, max 30s default), deterministic ±jitter over OS-entropy bytes (`OsByteRng` via getrandom), reconnect budget enforcement.
- Session registry: thread-safe live-session map, session limit enforcement (`SessionLimit`), UUID-shaped ids from OS entropy, Started/StatusChanged/Ended events on the EventBus (numeric wire session_id deferred to P2 transports — payloads carry 0 until then, noted in code).
- Engine dispatch: `ProtocolEngine` trait + registry (unknown protocol → honest `NotImplemented`, no pretender fallback); `LoopbackEngine` performs a real duplex byte round-trip (echo-doubled handshake verified byte-exact) — used by manager integration tests.
- Manager: connect flow persists via ProfilesRepo (row re-validated on read — corrupt stored data errors, never falls back), applies full lifecycle, registers sessions, maps engine failure codes verbatim, cleans up failed sessions from the registry; disconnect closes cleanly; reconnect_delay honors budget+backoff+jitter.
- Gates: fmt clean, clippy `-D warnings` clean, 101 tests green (33 connection-manager: profile/host/policy/lifecycle/registry/engine/store + manager end-to-end over file-backed DB).
## 2026-11-26 — P1-03: credential-vault
- AES-256-GCM envelope vault (D-009): random 96-bit nonce per secret, AAD = secret_id+kind binding (swap attacks fail authentication), key check value in vault header proves unlock without exposing secrets.
- Key providers: PassphraseKeyProvider (Argon2id m=64MiB t=3 p=1, 16B salt), SoftKeyProvider (test-only, feature-gated), AndroidKeystoreProvider boundary returning honest NotImplemented until the P1-05 JNI bridge (no fake keys).
- Vault lifecycle: create/open/status/store/retrieve/delete/lock/unlock/change_provider (full re-wrap migration); typed errors VaultLocked/VaultIntegrity/VaultKeyCheckFailed; zeroize-on-lock/drop; VaultEvent emissions.
- `vault_headers` table added to baseline v1 (pre-release schema edit).
- Gates: fmt clean, clippy `-D warnings` clean, 68 tests green (23 credential-vault: round-trip, tamper×3, swap-attack, raw-DB plaintext-absence scan, re-wrap migration, zeroize probe).

## 2026-11-26 — P1-02: app-db storage + settings engine
- `app-db`: SQLite layer (rusqlite 0.43 bundled) — WAL, FK ON, integrity check on open, single-connection mutex (D-003). Forward-only embedded migrations v1 (11 tables) + v2 (backup_jobs); transactional per-migration with rollback proof test.
- Repositories: settings (global/protocol/server with FK cascade + NOT NULL category), profiles (CRUD, touch, cascade), known_hosts (TOFU record/confirm/remove, multi-key coexistence), session history (start/finish/recent/prune).
- `settings-engine`: definitions registry (8 value types, ranges, enum variants, scopes) rejecting duplicates and invalid shapes; precedence server > protocol > global; scope-permission enforcement; write validation + type-drift fail-closed reads; `SettingsEvent::Changed`/`Reset` emission; engine persistence across restart proven over file-backed DB.
- Gates: fmt clean, clippy `-D warnings` clean, 45 tests passing (16 app-db, 19 settings-engine).

## 2026-11-26 — Phase 0: discovery, architecture, control files
- Repository initialized (root commit).
- Environment inspected: Rust 1.99, NDK 27.2.12479018, android-36, cargo-ndk, targets aarch64/x86_64-android, OpenJDK 21, gradle 8.14.3 cached, openssh-server 9.6p1 available.
- Dependency audit executed (cargo info / dry-run resolution): russh 0.65, IronRDP 0.17, tokio-tungstenite 0.30, rusqlite 0.43 bundled, Tokio 1.54, RustCrypto (argon2 0.6, aes-gcm 0.11, secrecy, zeroize).
- Architectural decisions recorded (DECISIONS.md D-001…D-012): edition 2021, Tokio, rusqlite+bundled, russh, IronRDP evaluation-gated, native Compose UI + Rust core over JNI, AES-256-GCM vault, minSdk 26, local sshd test fixture.
- Full docs tree created (docs/00…09) describing real decisions only.
- Control files created: PROJECT-STATUS, IMPLEMENTATION-PLAN, FEATURE-MATRIX, DECISIONS, CHANGELOG, AGENT-LOG.

## 2026-11-27 — Phase 5 P5-01: rdp-engine crate
- New crate `rdp-engine` (workspace member): IronRDP 0.17 connection sequence over ironrdp-tokio 0.12 — X.224 negotiation (typed `NegoOutcome`, HYBRID-only request, verbatim failure codes, downgrade rejected), TLS upgrade under `TlsPolicy::{Validate,Tofu,Strict}` (real `ServerCertVerifier` impls, ring signature verify, SPKI SHA-256 fingerprints, resumption disabled per CredSSP ms-cssp §5.1), `ConnectorConfig::from_profile` (protocol gate, `DOMAIN\user` split, vault-only credentials), `map_connector_error` typed taxonomy (negotiation vs auth vs protocol violation, `#[non_exhaustive]` safe), async `connect()` = dial → connect_begin → TLS → mark_as_upgraded → connect_finalize (NoKdcNetworkClient: NTLM-only NLA, KDC fetches typed-rejected) → into_connected.
- 12 tests: negotiation wire roundtrips (HYBRID-only bits, per-failure-code parsing, truncated-body typed error), SPKI extraction + fingerprint determinism (real openssl cert), connector-config from real profiles + REAL vault (in-memory DB, test SoftKeyProvider).
- russh 0.65.4 `rsa` default feature (pkcs1 ^0.8) conflicted with picky's pinned `pkcs1 =0.8.0-rc.4` (via ironrdp-connector) — Ed25519-only usage confirmed → russh `default-features=false, features=["ring","flate2"]` on ssh-engine/sftp-engine/ssh-terminal; SSH suite unchanged-green.
- VNC test race fixed: `Runtime` owns + exposes `vnc_service()`; tests use the runtime's instance instead of the process-static `shared_service()` (parallel `Runtime::init` replaced it mid-connect → "vnc runtime not set"). 6/6 green runs.
- Workspace gates: fmt clean, clippy `-D warnings` exit 0, **268 passed / 0 failed**; aarch64-android cross-build of rdp-engine exit 0 (cargo ndk).

## 2026-11-27 — Phase 4 P4-01: rfb-protocol crate
- New crate `rfb-protocol` (workspace member): RFB 3.3/3.7/3.8 version negotiation, security handshake (None, VNC-auth DES with bit-reversed key — proven vs sniffed reference vector, D-024), ClientInit/ServerInit, all client message encoders, server update parser (Raw/CopyRect/ZRLE rects + DesktopResize/cursor pseudo-encodings, split-read tolerant), keysym mapping, ZRLE codec (solid/packed-palette/plain-RLE, per-tile zlib streams per RFC 6143, D-025).
- Real RFB protocol-peer fixture for tests (deterministic pattern framebuffer, VNC auth with known password, input echo, resize/cut-text) — not a mock of our client.
- 49 new tests: 40 unit, 8 session integration over tokio duplex (handshake/auth-wrong-password/None-path/Raw pixel-exact/ZRLE pixel-exact/input echo/cut-text+resize/second-frame delta), 1 python3-zlib independence cross-check of the ZRLE stream.
- Workspace gates: fmt clean, clippy `-D warnings` exit 0, cargo test 213 passed / 0 failed.

## 2026-11-27 — Phase 4 P4-02: vnc-engine crate
- New crate `vnc-engine`: `VncSession` over ANY AsyncRead+AsyncWrite (AR-2) — handshake (VNC-auth/None), optional SetPixelFormat, RGBA framebuffer + dirty-rect tracking, Raw/CopyRect/ZRLE compositing, DesktopResize rebuild, Cursor held for P4-04, ServerCutText events, send_key/pointer/cut_text, typed errors (ProtocolViolation/AuthFailed/Timeout/ConnectionLost).
- 10 integration tests vs the real RFB fixture: duplex Raw + ZRLE pixel-exact, real TCP loopback session, input round-trip (exactly 4 recorded), cut-text/resize events, incremental-vs-full FBUR proven via fixture records, auth failures both sides.
- Workspace gates: fmt clean, clippy `-D warnings` exit 0, cargo test 223 passed / 0 failed.

## 2026-11-27 — Phase 4 P4-03: transports
- New crate `tcp-transport`: dial+read deadlines (Timeout), addr validation (InvalidInput), nodelay, clean close; 4 tests.
- New crate `websocket-transport`: `WsStream` AsyncRead+AsyncWrite over WS/WSS (tokio-tungstenite 0.30 + rustls/webpki) — binary-only reassembly to a byte stream, size-capped chunked writes, bounded outbound queue (real backpressure), text-frame rejection closes transport, close → EOF, auto-pong + client heartbeat (pong timeout kills), TLS validate/pin-exact/pin-and-validate modes with SPKI SHA-256 (x509-parser); 9 tests incl. full VNC session over WS byte-identical to TCP and self-signed WSS trust/pin paths.
- Workspace gates: fmt clean, clippy `-D warnings` exit 0, cargo test 236 passed / 0 failed.

## 2026-11-27 — Phase 4 P4-05: VNC bridge + Kotlin viewer (Phase 4 complete)
- `VncEngine` registered in the EngineRegistry: real ProtocolEngine dispatch for vnc profiles (dial + handshake + park; manager lifecycle drives state/events); `VncService` singleton shared by bridge and engine; per-connect runtime scope.
- Pump task per session: incremental FBUR loop, 30 s event timeout, cut-text/resize bus events, JoinHandle stored + aborted on close.
- 8 JNI exports (`vncConnect/Frame/Size/Pointer/Key/Cut/Close/Sessions`); vncFrame returns raw RGBA jbyteArray; verified in APK (nm 36 `Core_`, 8 `Core_vnc`).
- Kotlin: `VncViewer` (Bitmap RGBA render, pinch/pan/direct-tap/trackpad, named keysyms + Latin-1 fallback), `VncScreen` route + Profiles integration; classes4.dex verified.
- 2 vnc_service integration tests (pixel-exact pattern frame over a real TCP fixture peer + dispatch/honest-failure gates). Workspace: **256 passed / 0 failed**, clippy `-D warnings`, fmt clean.

## 2026-11-27 — Phase 4 P4-04: desktop rendering + input
- New crate `desktop-renderer`: Viewport (local pinch-zoom/pan, focal-point-stationary, clamped), Direct/Trackpad touch modes (absolute pointer, relative drag, tap/right-tap, wheel scroll pairs), keysym_for_key (named table + complete ASCII + Latin-1); 14 unit tests.
- Fixture-echo acceptance: pointer/keysym streams through VncSession match wire bytes exactly; dirty-rect consumer proves FrameUpdate blits pattern pixels; 4 integration tests.
- Workspace gates: fmt clean, clippy `-D warnings` exit 0, tests 254 passed / 0 failed.