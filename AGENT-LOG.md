# AGENT-LOG — Remote Studio

Work log of the autonomous execution agent. Commands, evidence, problems, remaining work.

---
## A-36 — 2026-11-30 — P7-05 independent review: 7 fixes applied, 1 finding rejected with evidence

**Trigger:** reviewer subagent (job P7Review, ~63 min) audited commit `9490bd0`.

**Fixed (7):**
1. **BLOCKER** `bridge::monitor_service()` never attached the bus — `.with_bus(rt.bus())` added; shipped app now emits alerts (tests passed only because they wired their own bus).
2. **MAJOR** `nativeClose` stale globals — now resets `RUNTIME`, `PUMP_RX`, `MONITOR`, `AUTOMATION`; closes the "eventPump returns `[]` forever after activity recreation" hole (dead-bus receiver `try_recv` → `Err(Closed)` → pump break).
3. **MAJOR** `substitute()` Latin-1 re-encoding — UTF-8 passthrough (lead + continuation bytes copied verbatim); test `substitute_passes_utf8_through` pins `“café” → ✓ путь`.
4. **MINOR→real** scheduler timeout `MIN_TIMEOUT_MS.max(1_000)` tautology — scheduled runs now read `automation.timeout_ms` via `AutomationService::with_settings` (plain value; `SettingsEngine` clone is Arc-backed); default 30 000 when settings absent; test `scheduled_run_uses_timeout_from_settings` (real sshd, `sleep 2` completes under a 5 000 ms setting).
5. **MINOR** disk alerting evaluated only the worst `disk_rows` row — now every mount is its own FSM key (D-045); test `every_mount_evaluates_and_closes_independently` (`/` opens/closes/reopens while `/data` is the worst row throughout).
6. **MINOR** wire fields `startedAtMs/finishedAtMs/lastRunAtMs/nextRunAtMs` carried unix SECONDS — renamed `*AtS` (matches `intervalS`); Kotlin `startedAtMs / 1000` display removed (was rendering 1970-era timestamps); zero `*AtMs` remain (grep).
7. **NIT** duplicated doc line on `MonitorService::new`; `with_interval` doc restored.

**Rejected as FALSE POSITIVE (finding 6):** reviewer claimed task ids were `"task-{now_ms}…{snippet_id}"` built via `Value` interpolation. Exhaustive search — `git log -S`, `git show` grep across all 5 commits (`521e8ed`, `9eba62a`, `d041c79`, `9d8dfff`, `577f626`, `9490bd0`), working tree — found no such code. The only task-id generator is `new_task_id()` = `format!("task-{:016x}", urandom)` (`crates/app-db/src/repo/automation.rs:424-429`); snippet ids are uuid-v4-shaped urandom (same file:128-139). No change made.

**Gates:** fmt clean; clippy `-D warnings` clean; workspace **391 passed / 0 FAILED across 67 suites** (378 + 3 new regression tests); `assembleDebug` + `build-android.sh` exit 0 (APK 73,908,256 B); `nm -D`: 68 `Core_*` exports on arm64-v8a + x86_64.

## A-35 — 2026-11-29 — P7-05: alert thresholds + hysteresis + notifications (and the eventPump dropped-events defect)

**Delivered:**
- `monitor.rs`: `AlertThresholds` (90/90/95 defaults), private 4-state FSM (`Idle/Breached1/Open/OpenClear1`) + pure `alert_transition(phase, breaching) -> (phase, Option<bool>)` — `Some(true)` fires `AlertOpened` only from `Breached1+breach` (second consecutive), `Some(false)` fires `AlertClosed` only from `OpenClear1+below`; alternating arms return same phase + None (flapping impossible by construction).
- `MonitorService::evaluate_alerts(profile_id, snap, th) -> Vec<Event>`: candidates cpu/mem + per-disk-row `disk:<mount>` keys (every mount ≥ threshold breaches — each mount is its own FSM key); `None` metrics skipped before the FSM (never fabricated — spec §11); state in `alert_phases: Mutex<HashMap<String, AlertPhase>>` keyed `profile|metric`; publishes to `bus` when attached AND returns events (tests assert both). `new_db_only()` (in-memory `Db::open_in_memory` + `Vault::new(db, bus)`) and `with_bus()` test constructors; `new`/`with_interval` refactored through private `build()`.
- `app-events`: `MonitorEvent` enum + `Event::Monitor` + `Category::Monitor` arm + crate-root `pub use events::{Event, MonitorEvent}` (was module-private, broke cross-crate tests).
- Settings: 3 defs `monitoring.alert.{cpu,mem,disk}_pct` (Int 1..100, 90/90/95, Global+Server, Immediate).
- `bridge.rs`: `alert_thresholds_for(profile_id)` (per-profile effective, `.value.get("v").as_f64`, default on error); `monitorPoll` calls `svc.evaluate_alerts` after every successful poll; **eventPump rewritten** — `static PUMP_RX: Mutex<Option<Receiver>>` persists ONE receiver per runtime (old code re-subscribed per call: everything published between calls was dropped — real defect found while wiring P7-05), drain bounded 64, `serde_json::to_value(&ev)` typed JSON (Debug strings gone).
- Kotlin `MainActivity.kt`: manifest `POST_NOTIFICATIONS`; `createMonitorChannel()` ("monitoring", IMPORTANCE_DEFAULT) + SDK≥33 runtime permission request in `onCreate`; `AppRoot` `LaunchedEffect` 250 ms pump → `MonitorAlerts.handleBatch(json, activity)` — `AlertOpened` posts via `Notification.Builder(ctx, "monitoring")` (id = `"$profileId|$metric".hashCode()`, autoCancel), `AlertClosed` cancels same id.

**Verification:** monitor_service 8/8 (4 old + 4 new alert tests), app-events 8/8 (incl. new JSON round-trip pinning `type/kind` shape), clippy workspace `-D warnings` clean after removing one explicit `.into_iter()`, fmt clean, `compileDebugKotlin` clean; full workspace + assembleDebug + build-android.sh + nm counts in the gate run recorded below.

**Defect note (eventPump):** the P1 "callback-based pump needs P2" comment was stale — the real bug was receiver churn, not missing callbacks; a persistent-receiver pull pump is the correct architecture for a foreground app polling every 250 ms.

## A-34 — 2026-11-29 — P7-04: interval scheduler (engine + JNI + Schedules tab)

**Delivered:**
- `crates/automation-engine/src/scheduler.rs`: `Scheduler::spawn(service, tick_seconds)` — ticker on the automation runtime, `TICK_SECONDS=5`, `MissedTickBehavior::Skip`, immediate first tick consumed (fresh scheduler must not insta-run pre-existing due tasks); `AutomationService::tick()` runs every `tasks_due(now)` through the SAME run path as a one-tap run.
- Catch-up policy: reschedule FIRST, anchored on the DUE boundary — `next_run_at = due + interval·(missed/interval + 1)`, run-once, never stacked (600 s overdue on 60 s interval → exactly 1 run; next tick 0).
- Dangerous gate: without `allow_scheduled_dangerous` the attempt records a real `skipped_confirmation` history row (exit_code NULL, empty output) and the schedule still advances; with the flag it executes. Variables-snippets record the same skipped row (a schedule cannot prompt; substitution errors are caller errors and `run()` records nothing).
- Honest Doze wording in the module header: timers best-effort while the process lives; App Standby/Doze may defer wakes; catch-up reconciles on resume; no foreground-service claim.
- Reaping root-cause: `scheduled_tasks.snippet_id` is `ON DELETE CASCADE` — a probe through real `app_db::Db` proved snippet_delete already removes tasks (my first "reaper consumes the dead task" test was RED because the task was gone before tick(); rewrote the test to verify the cascade + defensive tick() reaper stays for stray rows).
- `start_scheduler` idempotent (`Mutex<Option<SchedulerHandle>>`, second call returns the existing handle); `automationTaskSave` starts it (spawn failure never fails the save).
- JNI: `Core_automationTasks/automationTaskSave/automationTaskDelete` — nm-verified 8 automation exports on arm64-v8a AND x86_64; TaskSave wire `{id?, snippetId, profileId, intervalS≥1, enabled, allowScheduledDangerous}` (lastRunAtMs/nextRunAtMs engine-owned; new-task first boundary = now + interval).
- Kotlin: `Core.kt` TaskRow + parseAutomationTasks; `AutomationScreen` third tab "Schedules" (⏱/⏸ state, interval, next/last @epoch, ⚠ auto-dangerous badge, Remove confirm) + `ScheduleDialog` (interval ≥1 s enforced UI+repo, dangerous snippets require explicit unattended toggle).
**Evidence:** automation-engine 17/17 (12 old + 5 new sshd-fixture tests); workspace 383/0 across 67 suites (suite-sum audited: 35 nonzero suites sum to 383 exactly; M22's recorded 390 was a tally artifact — its own log sums to 383, HEAD-equivalent would be 378 + 5 new); clippy `-D warnings` clean; fmt clean; assembleDebug green; `scripts/build-android.sh` green. One flake (`Connection refused` in `oversized_output_is_truncated`) observed only in a run contaminated by a stash race, not in the authoritative runs.
**Next:** P7-05 alert thresholds + hysteresis → `Event::Monitor` → Kotlin eventPump + notifications; then P7-close.

## A-33 — 2026-11-29 — P7-03: automation snippets + one-tap run (engine + JNI + Kotlin)

**Delivered:**
- New crate `crates/automation-engine`: `AutomationService` (snippet CRUD, `run()` with `${var}` substitution → fresh D-021 dial → `exec_raw` capped at 256 KiB → history rows); `run_sync` wraps the async `run()` in a 2-worker owned tokio runtime for the sync JNI bridge.
- Migration `0005_automation.sql`; `AutomationRepo` in `crates/app-db/src/repo/automation.rs` (snippet_save/snippets/snippet_get/snippet_delete, runs_recent, task_* for P7-04); migration assert bumped to v5.
- Facade: `remote_studio_core::automation` re-exports (AutomationService, RunResult, Snippet, RunRow, Outcome).
- JNI: `Core_automationSnippets/SnippetSave/SnippetDelete/Run/History` — nm-verified exactly 5 exports on arm64-v8a AND x86_64.
- Kotlin: `Core.kt` externs + `SnippetRow`/`RunRowK` parsers; `MainActivity.kt` `Screen.Automation` route, `ProfilesScreen` "Run…" button per SSH profile, `AutomationScreen` (snippets tab + history tab, create/edit dialog with auto `${var}` extraction, dangerous ⚠ confirm, per-run variable prompt, output dialog with truncated marker, ManageBar edit/delete).

**Evidence:**
- `cargo test -p automation-engine`: 12 passed / 0 failed (7.4 s), incl. 4 REAL-sshd integration tests (dangerous+confirm executes, timeout → TimedOut with NULL exit_code, history recording, oversized-output truncated flag).
- Full workspace: 390 passed / 0 FAILED; `cargo fmt --all` clean; `cargo clippy --workspace --all-targets -- -D warnings` exit 0; `./gradlew assembleDebug` exit 0; host + aarch64-linux-android `cargo check` clean.

**Problems found & fixed (root causes, not symptoms):**
1. *Fixture presented the SYSTEM host key* (`SHA256:7m3zYnUm…`) instead of the fixture key: `SshdFixture::Drop` removed the tempdir holding the host key, but sshd re-execs per connection and re-loads keys from disk → load failure → silent fallback to `/etc/ssh/ssh_host_ed25519_key` → Strict-pin mismatch. Proven by keyscan before/after `rm -rf`. Fix: `std::mem::forget(sshd)` pins the fixture (D-041); leaked listeners reaped by the sudo-kill helper between runs.
2. *Truncation off-by-equal*: `exec_raw` capped stdout at exactly `max_bytes` but `total > MAX` reported `truncated=false` for exactly-256 KiB output — the final chunk was silently dropped. `ExecOutcome` now carries explicit `truncated_stdout/stderr` flags set when bytes are actually discarded (D-043).
3. History honesty: rejected confirmations / substitution errors record NO row; every executed attempt does (Timeout→TimedOut `exit_code NULL`, transport→ConnectFailed, success→Completed).

**Remaining:** P7-04 scheduler (task_* repo methods ready), P7-05 alerts + hysteresis + notifications.

---
## A-32 — 2026-11-29 — P7-01: monitoring dashboard wiring (MonitorService + JNI + Kotlin sparklines)

**Delivered:**
- `remote_studio_core::monitor::MonitorService` (new `src/monitor.rs`): ONE parked russh `Handle` per profile (tokio-Mutex `HashMap<String, MonitorState>`; fresh dial on first use, `ConnectFailed` drops state for re-dial, dial failure returns before caching); `poll()` = one `composite_command()` round trip with back-to-back suppression (results INCLUDING errors cached for `min_interval`); `MonitorState::apply_deltas` — CPU tick + net counter deltas vs the previous sample (first successful poll → honest `Unavailable` CPU, later → `Estimated`), staleness via `Snapshot::classify`; `snapshot_json()` for JNI with a `prov` tag on every metric field.
- `ssh_terminal::exec_raw` — non-PTY exec primitive over the parked handle (fresh session channel, verbatim stdout/stderr capped 1 MiB, real `ExitStatus`; EOF does not end the wait, Close/None does). The P2-03 PTY-grid exec renders 80-col-wrapped output and cannot serve parsers.
- ssh-engine fix (D-039): `read_ms=0` → `inactivity_timeout: None` — the old `max(read_ms, 5 s)` coerced the profile default into a 5 s idle teardown that killed parked handles ~35 s into idle (russh only resets the timer while `!keepalive_elapsed`); keepalive still guards liveness.
- D-040: `Runtime::monitor()` returns the SAME Arc every call (ptr-eq asserted in `init_wires_all_services` + `monitoring.poll_interval_s` default check); setting def Int 2–600 default 5 Global+Server Immediate.
- JNI `monitorPoll` + Kotlin `Core.kt` parser (`Metric`/`DiskRow`/`MonitorSnapshot`) + `MonitorScreen` (CPU/Memory/Net-RX Canvas sparklines, 40-sample ring buffers, prov badges, disk table, 5 s LaunchedEffect loop honoring `monitoring.poll_interval_s`) + ProfilesScreen "Monitor…" route.

**Tests (RED → GREEN):** `tests/monitor_service.rs` 4/4 vs the REAL sshd fixture — real composite poll with provenance assertions, back-to-back suppression, unknown-profile → NotFound, staleness flip; TOFU pend→confirm on first dial (D-021). RED was proven (missing `MonitorService` symbols) before implementation. Workspace 363 passed / 0 FAILED.

**Problems hit & fixed:**
- Parked-handle death (above) — root-caused via sshd logs + keepalive/inactivity timing, not guessed.
- `mv`-to-HEAD of `monitor-engine/src/lib.rs` for the split commit: `composite_command_for` (P7-02) lives in `/tmp/moneng_full.rs` and returns after `feat(p7-01)`.

**Gates:** fmt clean; clippy `--workspace --all-targets -- -D warnings` exit 0; `cargo test --workspace --jobs 1` EXIT=0 363 passed 0 FAILED; `assembleDebug` green; `nm -D` → `Core_monitorPoll` present on arm64-v8a AND x86_64 packaged `.so`.

## A-31 — 2026-11-29 — M20: Phase 6 close-out

- Full gates rerun on the close-out tree: `cargo test --workspace --jobs 1` EXIT=0 (62× `test result: ok`, 0 FAILED), `cargo fmt --all` clean, `cargo clippy --workspace --all-targets -- -D warnings` exit 0.
- Docs synchronized: FEATURE-MATRIX row 34 (monitoring parsers TESTED; wiring PLANNED→P7) + rows renumbered 1–66 sequential; PROJECT-STATUS phase-6 row **DONE** + M19 entry + close-out banner; CHANGELOG P6-05; DECISIONS D-038 (M18).
- Phase 6 state: P6-01 forwarding, P6-02 tunnel-manager, P6-03 net-diagnostics, P6-04 telnet (serial D-038 deferred→P7), P6-05 monitor-engine. Next phase: 7 (monitoring wiring, automation, notifications).

## A-30 — 2026-11-29 — P6-05: monitor-engine (monitoring-spec §11 provenance parsers + composite poll command)

**Delivered:**
- `crates/monitor-engine` (new crate; deps `app-errors`, `serde`, `tokio`). Spec §11 binding principle — Measured/Estimated/Unavailable/Stale on every metric, fabricated values forbidden — encoded as `Provenance` (with `tag()` for UI) and `Classified<T>`.
- Parsers (tolerances per spec): `CpuSample` (`/proc/stat`, aggregate+per-core, name validated — `cpufreq` noise excluded; `usage_percent_vs` → Estimated, clamp 0–100, non-positive delta → 0.0), `MemSample` (`/proc/meminfo` KiB; absent `MemAvailable` → honest 0 + classic fallback), `LoadSample` (GNU + BusyBox; garbage → None = Unavailable), `parse_uptime` (days/H:MM/H:MM:SS/mixed), `DiskRow::parse_df` (`df -P -k` right-anchored on the `%` column — space-laden device AND mount both survive; header-only → empty), `NetSample` (`/proc/net/dev` per-iface; `rate_vs` → Estimated, backwards counter → 0.0), `ProcRow::parse_ps` (`ps -eo` whitespace-token parse for GNU multi-space alignment, comm = joined tail), `parse_os_release`, `parse_uname_r`.
- `Snapshot::classify` (staleness flip retains last-good values), `Poller` (back-to-back suppression caches result incl. errors), `composite_command` (ONE line, `RS-MON-BEGIN/END:<k>` markers) + `split_composite`.
- 11 tests `tests/monitor_parse.rs` vs RECORDED REAL outputs (fixtures/ captured live: procps/GNU/BusyBox — spec forbids invented formats). RED first: 8 compile errors proven before implementation.
- Scope decision: SSH-channel wiring + JNI/Kotlin sparkline = Phase 7 (spec `Status: PLANNED`), consistent with M18 telnet crate-only.

**Problems hit & fixed:**
- `DiskRow::parse_df` first draft skipped every exact-6-column row (`fs_end==0` → empty fs) and mis-split space-laden rows with a fixed last-6 window — rewrote right-anchored on the `%` field (numbers before it, total before those, fs = head, mount = joined tail); probe-replicated in a throwaway rustc program before committing to the shape.
- `ProcRow::parse_ps` draft `splitn(6, ' ')` wrong for GNU multi-space column alignment (predicted in handoff) — `split_whitespace` + comm = `parts[5..].join(" ")`, per-row failure skips the row instead of `?`-aborting the table.
- First-poll Poller bug: `?` before caching meant an Err result was never suppressed — cache `AppResult<Snapshot>` (including errors) so two immediate polls = one execution.
- Test-side: tuple accessors (`pct.0/.1`) instead of `.value/.provenance` field sugar; meminfo bound corrected to the real recorded host total (7806876 KiB < 8 GiB).
- Workspace gate hit disk-100% `ld: Bus error` mid-link — pruned stale test binaries in `target/debug/deps` (5 GB), reran clean (62× `test result: ok`, EXIT=0).

**Gates:** fmt clean; clippy `--workspace --all-targets -- -D warnings` exit 0; `cargo test --workspace --jobs 1` EXIT=0, 62× ok (incl. monitor-engine 11/11), 0 FAILED.

## A-29 — 2026-11-29 — P6-04: telnet-engine (RFC 854/855 honest NVT client) + serial decision gate (D-038)

**Delivered:**
- `crates/telnet-engine` (new crate; deps `app-errors`, `connection-manager` [session ids], `terminal-renderer`, `tokio`). Real protocol state machine, no mocks — all wire behavior proven against genuine peers.
- `src/lib.rs`:
  - `NvtParser` (pure FSM, unit-testable): states Data/AfterIac/AfterCmd(opt)/InSb/InSbIac; `IAC IAC` → literal 0xFF both directions; every DO/WILL answered with the exact 3-byte `IAC cmd opt` reply (default WONT/DONT; DO for SGA 3, NAWS 31, TTYPE 24; peer WILL ECHO → DONT 1 — rendering is local, a real pty echoes); SB…SE buffered whole and dropped from the data stream; unterminated SB never leaks; `naws_bytes(w,h)` builds `IAC SB NAWS 0 w 0 h IAC SE` with 0xFF-doubled size bytes; `ttype_bytes` for the TTYPE IS reply.
  - `NvtSession`: `connect(addr, timeout)` → typed `ConnectFailed` on refuse/timeout; pump task `select` loop; commands `Input` (wire-escaped), `Resize` (NAWS when negotiated), `Close`; events `Data(Vec<u8>)`/`Closed`; rendered text via `terminal-renderer::Screen` + `text_lines()` (SSH-terminal snapshot shape); `naws_supported()` reflects real negotiation.
- `tests/telnet_wire.rs`: 6 wire tests vs REAL busybox `telnetd -l /bin/sh -p <ephemeral> -b 127.0.0.1 -F` fixture (kill-on-drop) + hand-driven RFC 854 TCP peers: full negotiation + real shell command roundtrip; `cat -A` shows `M-^?` proving client-doubled IAC arrives as ONE 0xFF at the peer; exact reply bytes for DO 1/WILL 3/WILL 31; exact NAWS subneg bytes for Resize(120,40); refused dial → ConnectFailed; peer EOF → `Closed`; A/0xFF/B + SB(99)+C+SE + D → `AB`+0xFF rendered, C withheld, D renders.

**Evidence:**
- `cargo test -p telnet-engine --jobs 1` → **6 passed; 0 failed** (3 consecutive runs, stable).
- Android pty probe (serial gate): `openpty` → `undefined symbol` link error on aarch64-linux-android; `posix_openpt(O_RDWR|O_NOCTTY)`+`grantpt`+`unlockpt`+`ptsname_r`(extern "C" decl)+`tcgetattr`+`cfsetispeed/cfsetospeed(B115200)`+`tcsetattr` → links clean, all `U …@LIBC` in the ELF (D-038).
- Host serial reality: `/dev/ttyS0` `root:dialout 660`, app user not in dialout → open = EACCES (honest); `lsusb` shows no USB-serial device → end-to-end serial impossible in Phase 6 (D-038 defers to Phase 7).

**Problems:**
- telnetd binds port 0 as a literal port (no ephemeral support) → fixture binds ephemeral itself, drops the listener, then spawns telnetd on that port with a ≤5 s connect poll.
- First draft refused peer WILL NAWS (DONT 31) which made `Resize` send NAWS before the peer enabled it — root-caused via the reply-byte test (got `[255,254,31]`), fixed to accept WILL SGA/NAWS; remote ECHO stays refused by design.

---

## A-28 — 2026-11-29 — P6-03: net-diagnostics (ICMP/mDNS/scan/DNS/TLS) + JNI + DiagnosticsScreen

**Delivered:**
- `crates/net-diagnostics` (new crate; modules `icmp`, `mdns`, `scan`, `dns`, `tls`, `echo`; `libc` + `rustls`/`tokio-rustls` deps). Every probe is a REAL syscall/DNS/TLS exchange; no fake peers.
- `icmp.rs`: `RawIcmpSocket` over `SOCK_DGRAM`+`IPPROTO_ICMP`; id from `bind(("0.0.0.0",0))` + `getsockname` (D-036); `ping(host,count,timeout)` collects `{from,rttMs,seq,size}`; `traceroute(host,max_hops,timeout)` sets `IP_TTL` per hop and classifies Time Exceeded (11) / Dest Unreach (3, code preserved) / Echo Reply, extracting the embedded echo header at offset 8 of the ICMP error payload. Without the capability: `AppError::PermissionDenied` (+ `WithRemediation` hint).
- `mdns.rs`: DNS-SD query builder + response parser (label walk with `0xC0` compression pointers), binds `5353` and falls back to an ephemeral port when avahi owns it; PTR entries record the OWNER name per DNS-SD; TXT decodes `key=value` strings.
- `scan.rs`: `MAX_PORTS = 1024`, `MAX_CONCURRENCY = 64`, per-port connect timeout; returns every port in ascending order with `open` + IANA `service` guess (protects against "only open ports" sampling lies).
- `dns.rs`: `resolve` via `tokio::net::lookup_host`; `reverse` via `libc::getnameinfo(NI_NAMEREQD)` inside `spawn_blocking` (tokio has no `lookup_addr`; ABI split — see Problems).
- `tls.rs`: `TrustFirstVerifier` (TOFU) + `Strict` roots path; `supported_verify_schemes` explicitly lists RSA PKCS#1/PSS, Ed25519, ECDSA P-256/P-384 (without it every server answered `HandshakeFailure`); own ASN.1 walk for subject/issuer CN, validity (UTCTime/GeneralizedTime), SPKI extraction; SHA-256 implemented from FIPS 180-4 (NIST vectors in tests); fingerprint formatted `SHA256:<base64>`.

**Evidence:**
- `cargo test -p net-diagnostics` → **33 passed; 0 failed** (+0 doc-tests).
- ICMP e2e (D-036): `sudo -n sysctl -w net.ipv4.ping_group_range="0 2147483647"` → `cargo test -p net-diagnostics icmp::` 7/7 (ping 3/3 loopback replies; traceroute 1 hop reached) → restored `1 0` (re-read confirmed `1 0`).
- Android: `ANDROID_NDK_HOME=$HOME/android-sdk/ndk/27.2.12479018 cargo ndk -t arm64-v8a -t x86_64 -o $PWD/apps/android/app/src/main/jniLibs build --release -p remote-studio-core` → Finished (arm64 15.7 MB, x86_64 16.0 MB).
- `nm -D apps/android/app/src/main/jniLibs/arm64-v8a/libremote_studio_core.so | grep Core_net` → netDns, netMdns, netPing, netScan, netTls, netTrace (6/6); same set in x86_64.
- Kotlin: `Core.kt` +6 externs; `DiagnosticsScreen` (host field, Ping/Trace/DNS/mDNS/Scan 1-1024/TLS :443, `org.json` rendering); `./gradlew clean assembleDebug` → BUILD SUCCESSFUL (38 tasks executed, APK 40.5 MB).
- Gates: `cargo fmt --all` clean; `cargo clippy --workspace --all-targets -- -D warnings` exit 0; `cargo test --workspace --jobs 1` green (details in the commit message).

**Problems + root causes:**
- ICMP id: kernel overwrites the dgram-ICMP echo id with the socket port → pid-based id got 0/3 replies. Fixed by deriving the id from `getsockname` after `bind(0)` (D-036).
- `echo.rs` probe read into a zero-length `Vec` → banner always empty; fixed with a stack buffer + `extend_from_slice(&buf[..n])`.
- `mdns.rs` bind used an illegal `.or_else(|e| … .await)` on a future chain; rewritten as `match UdpSocket::bind(...).await { … }`.
- mDNS PTR stored rdata instead of the owner name (broke DNS-SD instance naming) — fixed; fixture ancount/TXT/compression offsets corrected against the real byte layout.
- `tls.rs`: rustls `supported_verify_schemes` defaulted too narrowly (server `HandshakeFailure`) — widened; rcgen 0.14 `generate_simple_self_signed` sets CN to "rcgen self signed cert", so the fixture builds `CertificateParams` with an explicit `DnType::CommonName`; ASN.1 walk needed TBS-unwrap + tag-0x31 SET handling + `hdr_len`-aware version skip.
- `tokio::net::lookup_addr` does not exist → `getnameinfo` in `spawn_blocking`; libc types differ per libc: glibc takes `socklen_t` for ALL lengths, bionic takes `size_t` for the buffer lengths — resolved with `#[cfg(target_os = "android")]` arms (both targets compile; host tests green).
- `bridge.rs` has no `AppResult` import → `tunnel_spawn_blocking` uses fully-qualified `app_errors::AppResult` / `app_errors::AppError`.
- `runtime.rs` `#[allow(unsafe_code)]` on a `pub use` was a clippy `useless_attribute`; moved onto the `pub mod net_diag` declaration.

**Remaining:** on-device UI verification (no device); M18 telnet+serial, M19 monitor-engine, M20 close-out.

## A-27 — 2026-11-28 — P6-02: tunnel-manager (per-profile rules + lifecycle + JNI + Kotlin screen)

**Delivered:**
- `crates/tunnel-manager` (new crate, lifecycle ONLY): `TunnelManager {db, live: Mutex<Vec<LiveTunnel>>}` — `open_for_handle(profile_id, handle)` consumes the by-value russh `Handle` (NOT Clone — private `UnboundedReceiver<Reply>`, verified in russh 0.65.4 client/mod.rs) for the first enabled local/dynamic rule; remote rules skip (fresh dial per D-033) and go through `open_remote_for_profile(profile_id, vault)` (`ProfileStore::new(db).get()` → `open_remote_forward` → `spawn_pump` only when target host+port set). `LiveTunnel {rule_id, bound_port, forward: Arc<ForwardCell>}` — manager tracking and the returned Vec share the SAME `Arc`, so `close_all` (`take()` + stop) is idempotent.
- Autosave (D-035): rule with `bind_port = 0` gets the engine-reported port written back via `record_resolution` after a successful open.
- app-db: migration `0004_tunnel_rules.sql` + `repo/tunnel_rules.rs` (`RuleKind` Local/Remote/Dynamic tag round-trip, `TunnelRulesRepo`: save insert/update, list_for_profile ORDER BY id, get, delete→bool). `assert_eq!(v, 4)` bumped in migrate.rs + lib.rs embedded list.
- remote-studio-core: `Runtime.tunnel_manager` field + `tunnels()` getter; bridge 5 JNI exports `tunnelRules/RuleSave/RuleDelete/Open/CloseAll` (tunnelOpen: parked session via `take_session_for_profile` → `open_for_handle`; remote via `vault_arc()`; async on a dedicated 1-worker tokio runtime, D-019 sftp_bridge pattern).
- Kotlin: `Core` externs ×5; `TunnelsScreen` (list + Edit/Delete, kind selector, bind/target fields, enable Switch, Save/Cancel, Open now → bound-port list, Close all) + `Screen.Tunnels` route (SSH profiles only, from ProfilesScreen).

**Test evidence:**
- `cargo test -p tunnel-manager --test rules`: **5 passed / 0 failed** vs REAL sshd fixture (D-016): rule_kind_validation; rule_persists_through_migration_0004; failed_connect_leaves_rule_unresolved; successful_connect_autosaves_resolved_rule; open_profile_rules_starts_local_listener (TOFU pend→confirm→Connected, echo round-trip byte-through-tunnel, close_all → connect refused).
- `cargo test -p app-db`: **18 passed** (2 new tunnel_rules tests). fmt clean; clippy `-D warnings` exit 0.
- `cargo ndk -t arm64-v8a/-t x86_64 build --release`: both .so rebuilt, `nm -D` → 5 `Core_tunnel*` exports each; `./gradlew assembleDebug` BUILD SUCCESSFUL (APK 46.2 MB, both native libs packaged).

**Problems hit:**
1. Disk exhaustion twice (50 GB root at 100%): root-owned `target/debug/incremental` dirs from an earlier `sudo cargo` run + duplicated 200 MB+ debug test binaries (vnc_service/rdp_service/terminal_service/remote_studio_core) + `/root/.npm` 1.5 G cleared. Linker "Bus error" (SIGBUS) on ld was the low-disk symptom. gradle daemon needed `-Djava.io.tmpdir` fallback once `/tmp` filled.
2. `RuleKind::tag/from_tag` are private to app-db (no cross-crate re-export) — the bridge matches on the enum instead of calling tag(); Kotlin parses the JSON strings directly.
3. First tunnel-manager test run failed `VaultLocked` — the sshd-fixture test created a Vault but never `create()`d a provider; fixed with the standard unlock pattern (PassphraseKeyProvider + `vault.create`) before `store`.

## A-26 — 2026-11-28 — P6-01: extended forwarding (dynamic SOCKS5 `-D`, remote `-R`, jump chain `-J`)

**Delivered (crates/ssh-engine):**
- `src/forward.rs` (+399): `open_dynamic_forward` — RFC 1928 SOCKS5 (NO_AUTH + CONNECT; BIND/UDP → 0x07; bad version → silent close; ATYP v4/domain/v6); `socks5_serve` per-accept tasks; `open_remote_forward` — fresh `dial_for_profile_with_queue` + real `tcpip-forward`; `RemoteForward { bound_address, bound_port, accepted, handle }` + `stop()` (real `cancel-tcpip-forward`) + `spawn_pump(&mut self)` (receiver split via `std::mem::replace`, fresh local TCP per channel — tokio `TcpStream` has no `try_clone`).
- `src/engine.rs`: `SshHandler.forwarded: Option<UnboundedSender<Channel>>` + `server_channel_open_forwarded_tcpip` override (accept + queue; D-033 — russh 0.65.4 has NO forward-polling API, encrypted.rs:947 default accepts-and-drops); `dial_for_profile_with_queue` arms before connect; auth factored to `authenticate()`; `client_config` pub(crate).
- `src/jump.rs` (new): `connect_via_chain(db, vault, target, hops)` — hop-1 plain TCP, hop N+1 `channel_open_direct_tcpip` through previous handle + `connect_stream`; per-hop verifier+auth (D-034/D-021); `check_ssh` guard.

**Test evidence (real sshd fixtures, D-016):**
- `cargo test -p ssh-engine --test sshd_forwarding`: **4 passed / 0 failed** (6.5s): SOCKS5 HTTP GET roundtrip; SOCKS5 rejects (0xFF no-auth-match / 0x07 BIND / v4 silent close — fresh connection per RFC 1928 close semantics); `-R` roundtrip (sshd binds :0, reports real port, GET crosses tunnel, `stop()` → connect refused); 2-hop jump chain (hop-2 TOFU pend → confirm → rerun accept).
- `sshd_integration`: **12 passed / 0 failed** (unchanged); `cargo test --workspace`: **all 43 suites 0 failed** (~202 assertions incl. doc-tests); fmt clean; clippy `-D warnings` exit 0.

**Defects found & fixed during this milestone:**
1. RFC 1928 requires the server to CLOSE after `0xFF` no-acceptable-methods — the reject test initially reused the same socket for a second greeting (`early eof` panic): engine behavior correct, test split scenario (b) onto a fresh connection.
2. `-R` test initially dialed fresh without TOFU confirm → `HostKeyRejected trust-pending`; test now confirms + retries (same accept mechanism as direct dial). Second session reuses the shared confirmed known_hosts (plain dial connects first attempt — `connect_parked`'s pend assert would be wrong there).

**Gotchas:** fixture sshd leaks accumulate when test runs time out (killed 806 stale + 16 fresh leaked fixtures; `rm -rf /tmp/.tmp*`); fixture calls `sudo -n sshd` internally so the TEST binary itself runs fine unprivileged.

## A-01 — 2026-11-26 — Environment inspection (P0-01)

**Commands executed (real):**
- `rustc --version` → rustc 1.99.0 (b940084d7 2026-09-28); `cargo --version` → cargo 1.99.0
- `rustup target list --installed` → aarch64-linux-android, x86_64-linux-android, x86_64-unknown-linux-gnu
- `ls ~/android-sdk` → build-tools (35.0.0, 36.1.0), cmdline-tools/latest, licenses, ndk/27.2.12479018, platform-tools, platforms/android-36
- `which cargo-ndk` → /home/agentuser/.cargo/bin/cargo-ndk (present)
- `java -version` → OpenJDK 21.0.12 (Ubuntu 24.04)
- `df -h .` → 8.0 GB free; `nproc` → 2; memory 7 GB total
- `curl -sI https://crates.io/api/v1/crates/russh` → 403 by anti-bot but **registry functional**: `cargo search serde` OK (26,400 crates), `cargo info` OK
- `dpkg -l openssh-server` → 1:9.6p1-3ubuntu13.15 installed; `sshd`, `ssh-keygen`, `openssl` present
- Gradle: wrapper dist **gradle-8.14.3** already cached in `~/.gradle/wrapper/dists`; `~/.gradle/caches/modules-2` contains androidx artifacts (network for maven confirmed working)
- Git: repo had zero commits; `user.name/email` unset → configured agent identity, empty root commit created (441f893)

**Conclusions:** Rust-first + cargo-ndk path fully supported; Android toolchain present (android-36, NDK r27c); gradle buildable offline-ish; local sshd enables real SSH integration tests (D-011); 8 GB disk → keep `bundled` SQLite + avoid duplicate target trees where possible; 2 CPU cores → build times modest, prefer incremental.

**Problems:** crates.io website/API blocks curl (403) — irrelevant; cargo index works.

---

## A-02 — 2026-11-26 — Dependency audit (P0-02)

Verified via `cargo info` (registry data, not memory):

| Crate | Version | License | MSRV | Notes |
|---|---|---|---|---|
| russh | 0.65.4 | Apache-2.0 | 1.89 | defaults: aws-lc-rs, flate2, rsa; warp-tech maintained |
| russh-keys | 0.50.0-beta.7 | — | — | beta/legacy → NOT adopted (russh re-exports key handling) |
| ironrdp (meta) | 0.17.0 | MIT OR Apache-2.0 | 1.89 | defaults: core, pdu only; session/graphics opt-in |
| ironrdp-tokio | 0.12.0 | — | 1.94 | OK on 1.99 |
| tokio-tungstenite | 0.30.0 | MIT | 1.85 | TLS via rustls features |
| rusqlite | 0.43.0 | MIT | 1.89 | `bundled` feature verified available |
| tokio | 1.54.1 | — | — | defaults verified: rt-multi-thread, macros, net, io-util, sync, time, fs, signal, process |
| thiserror | 2.0.21 | — | — | — |
| serde/serde_json | 1.0.229 / 1.0.154 | — | — | derive feature |
| argon2 | 0.6.0 | — | — | defaults: rand_core, zeroize |
| aes-gcm | 0.11.1 | — | — | — |
| secrecy | 0.10.3 | — | — | SecretString |
| zeroize | 1.9.2 | — | — | — |
| rand | 0.10.4 | — | — | — |
| hex | 0.4.3 | — | — | — |

Resolution dry-runs (`cargo add --dry-run`) executed for every selected crate — all resolve from crates.io. Decisions recorded in DECISIONS.md D-001…D-012.

**Remaining for later phases:** verify aws-lc-rs cross-compiles for aarch64-android (early Phase 2 gate); IronRDP compile gate at Phase 5 entry.

---

## A-03 — 2026-11-26 — Phase 0 documentation & control files (P0-03, P0-04)

Created: PROJECT-STATUS.md, IMPLEMENTATION-PLAN.md, FEATURE-MATRIX.md, DECISIONS.md, CHANGELOG.md, AGENT-LOG.md (this file), docs tree per directive §4 (00-overview … 09-release), seeded with real decisions only.

**Problems:** none. **Remaining:** Phase 1 implementation (P1-01…P1-06).

---

## A-04 — 2026-11-26 — P1-02: app-db + settings-engine

**Built:**
- `crates/app-db`: `Db` (WAL, FK ON, integrity_check on open, mutex single-connection per D-003); embedded forward-only migrations (`include_str!` from `migrations/`), transactional per migration with rollback-proof test (failed v2 leaves version at 1 and rolls back DDL); repos: `SettingsRepo` (global/protocol/server), `ProfilesRepo`, `KnownHostsRepo`, `HistoryRepo`.
- `crates/settings-engine`: `SettingDef` (8 value types, range/enum validators, allowed scopes, `ApplicationPoint`), `Registry` (rejects duplicates + invalid shapes), `SettingsEngine` (precedence server > protocol > global; scope-permission enforcement; write validation; type-drift fail-closed read; `SettingsEvent::Changed`/`Reset` via EventBus; file-backed persistence proven across engine restart).

**Schema fixes during work (real bugs):**
- `server_settings.updated_at` column missing from baseline v1 → INSERT failed; added to 0001 (pre-release schema, no shipped DBs exist).
- v2 previously re-added `app_settings.category` via ALTER while baseline gained it → v2 reduced to `backup_jobs` only (category lives in v1 baseline).
- `app_settings.category` is NOT NULL → engine derives category from setting id's first segment on global writes; tests updated accordingly.

**Evidence (real runs):**
- `cargo test -p app-db` → 16 passed / 0 failed (incl. FK enforcement, migration rollback, cascade, protocol-map roundtrip, category column).
- `cargo test -p settings-engine` → 19 passed / 0 failed (incl. full precedence chain 30→45→60, scope-permission rejection, out-of-range rejection + no-persist, unknown-id NotFound, Changed-event delivery, type-drift fail-closed, restart persistence on tempdir DB).
- `cargo fmt --all --check` → clean. `cargo clippy --workspace --all-targets -- -D warnings` → clean (fixed: unused `OptionalExtension` import, unused-result `upsert` in test, redundant closure).
- `cargo test --workspace` → 45 passed / 0 failed across 8 suites.

**Problems:** none open. **Remaining:** P1-03 vault, P1-04 connection-manager, P1-05 android shell+bridge, P1-06 close-out.

---

## A-05 — 2026-11-26 — P1-03: credential-vault

**Built (`crates/credential-vault`):**
- `provider.rs`: `KeyProvider` trait (sync `master_key() -> SecretBox<[u8]>`, D-013 — spec sketched async; sync chosen for P1 host simplicity, AndroidKeystore boundary unaffected, revisit on device integration); `PassphraseKeyProvider` (Argon2id m=64MiB t=3 p=1 → 32B key, 16B random salt); `SoftKeyProvider` (cfg-gated `test`+`test-soft-provider` feature, `#[doc(hidden)]`, cannot ship enabled); `AndroidKeystoreProvider` returns honest `NotImplemented` until P1-05 JNI delivers key material (NOT a fake key).
- `header.rs`: `VaultHeader` v1 {version, provider_id, kdf params, key_check_b64}; key check = GCM(constant, master_key) with random nonce prefix, constant-time compare; rejects 16-byte keys; serde round-trip tested.
- `repo.rs`: `VaultRepo` (WithDb pattern) — header single-row store, metadata CRUD, blob CRUD, `list_secret_blobs` migration scan, `touch_used`, cascade delete via FK, UUID v4 secret ids, base64 codec, `raw_db_bytes` for plaintext scans.
- `lib.rs`: `Vault` — create/open/status/store/retrieve/delete/lock/unlock/change_provider (full re-wrap migration); AES-256-GCM envelope with random 96-bit nonce per secret; **AAD = secret_id ∥ 0x00 ∥ kind** (blob↔metadata swap fails auth); zeroize on lock/drop; typed errors: `VaultLocked`, `VaultIntegrity` (tamper), `VaultKeyCheckFailed` (wrong passphrase, generic message); `VaultEvent::{LockStateChanged, SecretChanged, SecretRemoved}` emitted to EventBus.
- Schema: `vault_headers` table added to baseline v1 (pre-release edit, no shipped DBs).

**API notes (secrecy 0.10.3):** `SecretVec` does not exist — used `SecretBox<[u8]>` + `ExposeSecret`/`ExposeSecretMut`; `SecretBox<S>` exposes `expose_secret_mut()` (not `expose_mut`). rand 0.10 has no `OsRng`/`TryRngCore` — OS randomness via `getrandom 0.4` `fill()`. aes-gcm 0.11 nonces are `Array<u8, U12>` (typenum via `aead::array::typenum`), constructed with `try_from` not deprecated `from_slice`.

**Test evidence (23 tests, all green):**
- Round-trip store/retrieve + lock/unlock lifecycle (incl. same-provider reopen).
- Wrong-passphrase open → `VaultKeyCheckFailed`; correct header key-check verify + negative case.
- Tamper: ciphertext-mid flip, GCM-tag flip, nonce flip → `VaultIntegrity` each.
- Swap attack: blob↔blob exchange between two secrets (different kinds) → both fail via AAD binding.
- Raw-DB plaintext-absence scan on file-backed DB: plaintext marker absent from full DB bytes; in-memory blob scan likewise.
- Provider migration re-wrap (soft→passphrase): 1 secret migrated, old provider rejected after, new provider decrypts.
- Create-twice rejected (`AlreadyExists`); delete cascades blob; vault events (LockStateChanged, SecretRemoved) delivered; zeroize-on-drop probe (Zeroize must run inside SecretBox drop); constant-time-eq basics.

**Gates:** fmt clean; clippy `-D warnings` clean; `cargo test --workspace` → **68 passed / 0 failed** (app-errors 3, app-events 7, app-db 16, settings-engine 19, credential-vault 23).

**Problems:** none open. **Remaining:** P1-04, P1-05, P1-06.

## A-06 — 2026-11-26 — P1-04: connection-manager

**Scope:** `crates/connection-manager` — profile model+validation, lifecycle state machine, reconnect policy, session registry, engine dispatch, ConnectionManager orchestration, profile store persistence; 3 new ErrorCode variants (SessionLimit, IllegalTransition, SettingsInvalid) in app-errors.

**Test evidence (33 tests, all green):**
- Profiles: HostSpec (IPv4 octet-strict, leading-zero + `256.x` malformed-quad rejection — DNS fall-through bug caught by test and fixed; IPv6 normalize; RFC 1123 DNS), name/port/timeout/secret-id bounds, strict-policy pin requirement, WebSocket path check, DB-JSON round-trip via ProfileStore (row re-validated on read).
- Lifecycle: happy path, failure paths, illegal transitions (Closed+Connect, Connected+Connect → `IllegalTransition`), auto-reconnect routing (ConnectionLost → Reconnecting iff enabled), user disconnect wins.
- Policy: backoff sequence 1s→2s→…→30s cap, budget enforcement, deterministic ±jitter bounds, validation ranges.
- Registry: duplicate registration rejected, SessionLimit enforcement, stale detection, EventBus Started/StatusChanged/Ended delivered (numeric wire session_id deferred to P2, payload 0 documented in code).
- Engine: unknown protocol → honest NotImplemented (no fallback); replace-by-tag; LoopbackEngine real duplex byte round-trip (echo-doubled handshake verified byte-exact over tokio::io::duplex).
- Manager end-to-end (`#[tokio::test]`, file-backed DB): connect succeeds (real LoopbackEngine handshake, session registered, disconnect cleans up); engine failure maps verbatim code + failed session removed from registry; unknown profile → NotFound.

**Gates:** fmt clean; clippy `-D warnings` clean; `cargo test --workspace` → **101 passed / 0 failed** (app-errors 3, app-events 7, app-db 16, settings-engine 19, credential-vault 23, connection-manager 33).

**Notes:** getrandom 0.4.3 direct dep in connection-manager (vault's fill_random is pub(crate)); `LoopbackEngine` is a test transport exercising the engine trait, not a stand-in for real protocols.

**Problems:** none open. **Remaining:** P1-05, P1-06.

## A-07 — 2026-11-26 — P1-05: android shell + JNI bridge

**Scope:** `crates/remote-studio-core` (cdylib+rlib; runtime wiring + 5 real settings defs + JNI bridge), `crates/credential-vault` (KDF-salt persistence fix), `apps/android` (Kotlin Compose shell, minSdk 26 per D-010), `scripts/build-android.sh`.

**Test evidence:**
- Host: `cargo test -p remote-studio-core` → 3 passed (runtime wiring, vault lifecycle over runtime incl. unlock with salt read back from the stored header, event-stream delivery). Vault suite 23/23 after the `kdf_salt` trait addition. Workspace gates: fmt clean, clippy `-D warnings` clean.
- Cross: `cargo ndk -t arm64-v8a -t x86_64 -o jniLibs build --release -p remote-studio-core` → both ELF .so built; `nm -D` shows all 8 `Java_dev_remotestudio_core_CoreCore_*` exports (nativeInit/nativeClose/coreVersion/settingsGet/settingsSet/vaultStatus/vaultUnlock/eventPump).
- APK: `./gradlew assembleDebug` → BUILD SUCCESSFUL (37 tasks, gradle 8.14.3 wrapper, AGP 8.13.0); app-debug.apk 15.0 MB packages `lib/arm64-v8a/libremote_studio_core.so` + `lib/x86_64/libremote_studio_core.so` (verified via `unzip -l`).
- Real bug fixed en route: vault header never persisted the Argon2id salt (`algorithm:"none"`, empty salt) → cross-restart unlock impossible. Fix: `KeyProvider::kdf_salt()` (D-015) + `Vault::create` writes `kdf_params_from(salt)`; runtime unlock re-derives salt from the header. Proven by the runtime vault-lifecycle test (create → reopen DB → unlock).

**Honest caveats:** runtime-on-device verification blocked (no device/emulator in this environment) — JNI symbol presence and APK packaging are verified, but loadLibrary/Activity flow on a live Android system is NOT claimed. eventPump is pull-based (max 64/call, debug-format payloads) per D-014; typed JSON event payloads and callback push are P2. settingsSet writes global scope; per-scope UI plumbing lands with P2 settings screens.

**Problems:** none open. **Remaining:** P1-06 close-out (verification report + docs sync).

## A-08 — 2026-11-26 — P1-06: Phase-1 close-out

**Scope:** verification-report.md (new, docs/09-release), docs sync, control-file final state, milestone commit.

**Done:**
- `docs/09-release/verification-report.md`: full Phase-1 evidence table (commands + observed results), explicit NOT-VERIFIED list (no device: loadLibrary/Activity/on-device runtime), defects-found-and-fixed list (HostSpec malformed-quad, vault salt persistence).
- `docs/01-architecture/android-integration.md`: bridge table now matches the 8 implemented symbols; callback/async + profile/connect surface marked PLANNED P2 (D-014 reference).
- `docs/09-release/known-limitations.md` + `build-guide.md`: P1-05 realities (pull eventPump, global-scope settings writes, correct library name `libremote_studio_core.so`, verified pipeline steps).
- Control files final: IMPLEMENTATION-PLAN P1-05+P1-06 DONE; FEATURE-MATRIX rows 49/50 DONE with evidence; PROJECT-STATUS 104/104 tests, Phase-1 done-pending-close-out flipped to complete; DECISIONS D-014/D-015.

**Gates at close-out:** `cargo fmt --all --check` clean; clippy `-D warnings` clean; `cargo test --workspace` → **104 passed / 0 failed** (re-run for this report).

**Phase 1 exit:** complete. Next: Phase 2 — SSH (P2-01 ssh-engine core against local sshd per D-011).

## A-09 — 2026-11-26 — P2-01: ssh-engine core

**Scope:** new crate `ssh-engine` (russh 0.65): connect/host-key/auth pipeline as a real `ProtocolEngine`, integration-tested against a real local sshd (D-011).

**Done:**
- `crates/ssh-engine`: `SshEngine` (tag "ssh") implements `ProtocolEngine::attempt`: ProfileStore load → policy verifier (TOFU into app-db known_hosts / strict pinned fingerprint) → `russh::client::connect` with connect-timeout → auth per AuthConfig (None/password-vault/key-vault(+passphrase)) → `AttemptOutcome::Connected` only on real success; typed failure codes (ConnectFailed/HostKeyRejected/AuthFailed/Timeout/NotFound). Connected handles park in an engine-side session map (`take_session` for P2-03).
- `hostkey.rs`: `HostKeyVerifier` trait, `TofuVerifier` (records `SHA256:<b64>` OpenSSH-format fingerprint + raw blob via ssh-encoding; fail-closed reject on change), `StrictVerifier`, `verifier_for` factory. 3 unit tests.
- `sshd_fixture.rs` (D-011/D-016): spawns real `/usr/sbin/sshd` standalone on 127.0.0.1 with dedicated per-fixture ed25519 host key, tempdir authorized_keys + pid file, OS-assigned port (std bind :0 probe), per-run random `rstest` password (sudo chpasswd via stdin), child killed on drop. Root run required — non-root sshd cannot read /etc/shadow (strace-verified EACCES) → D-016.
- Integration tests `tests/sshd_integration.rs` (6): password success + TOFU row verified in DB (fingerprint/blob/confirmed_at), wrong password → AuthFailed, missing secret → NotFound before any auth, changed host key (pre-seeded foreign fingerprint) → HostKeyRejected, strict wrong pin → HostKeyRejected, dial refused → ConnectFailed.
- Runtime wiring: `Runtime::init` registers `SshEngine` in `EngineRegistry`; vault field now `Arc<Vault>`.
- IMPLEMENTATION-PLAN P2-01 detailed tasks authored at phase entry.

**Test evidence:**
- `cargo test -p ssh-engine`: 3 hostkey unit + 6 sshd integration = 9 passed, 0 failed (integration runtime 8.42s incl. sshd spawn).
- Workspace gates: `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean; `cargo test --workspace` → **113 passed / 0 failed** (104 prior + 9 ssh-engine).

**Honest caveats:** public-key auth path is implemented and compiles but its sshd end-to-end test lands with P2-02 (key management); Agent/KeyboardInteractive honestly return InvalidInput until P2-02. aws-lc-rs Android cross-compile check still pending (host build OK; D-004 fallback `ring` documented).

**Problems:** none open. **Next:** P2-02 ssh-auth (agent, keyboard-interactive, key management).

## A-10 — 2026-11-26 — P2-02: ssh-auth (agent, keyboard-interactive, key management, profile username)

**Scope:** username becomes a real profile column (D-017); engine authenticates with profile.username; real russh agent + keyboard-interactive paths; key management module; honest failures only.

**Done:**
- Migration 0003 `migrations/0003_profiles_username.sql` (`ALTER TABLE connection_profiles ADD COLUMN username TEXT NOT NULL DEFAULT ''`) registered in app-db migrate.rs; ProfileRow.username wired through upsert/get/list/row_to_profile. Legacy rows with `''` fail validation on load (honest, no fabricated backfill).
- `ConnectionProfile.username` (1..=64 after trim; constructor + validate rule + tests); profile_store round-trip; test fixtures updated across app-db/connection-manager/settings-engine.
- engine.rs: `auth_username()` hardcode deleted; `AuthConfig::KeyboardInteractive` reshaped to struct variant `{ password_secret_id: String }` (password answered from vault); agent arm: `AgentClient::connect_env()` → InvalidInput if unreachable → `request_identities()` → honest AuthFailed on empty identities → per-identity `authenticate_publickey_with` until Success; kbd-int driver `authenticate_kbd_interactive` (start → ≤8 InfoRequest rounds; echo prompts answered empty, non-echo with vault password; MethodSet::empty() for remaining_methods — no Default impl in russh 0.65).
- `ssh-engine/keys.rs` + `keys_err.rs`: ed25519 generation (SysRng), OpenSSH PEM import/export, `to_encrypted_pem`/`decrypt_pem` (bcrypt KDF via ssh-key 0.7 encrypt), public authorized_keys line export, SHA256 fingerprint, vault helpers `generate_and_store`/`load_from_vault`; engine Key arm refactored onto `load_from_vault` (single code path).
- 4 new sshd integration tests (10 total): `pubkey_auth_success_end_to_end`, `keyboard_interactive_auth_success_end_to_end`, `agent_auth_fails_honestly_without_agent` (asserts InvalidInput OR AuthFailed — env may host a live agent with zero identities), `wrong_username_fails_honestly`.
- 9 keys unit tests incl. cross-check vs `ssh-keygen -y` output (skipped honestly if binary absent).

**Defects found & fixed during this milestone:**
1. **sshd "Permission denied" on authorized_keys**: `$TMPDIR=/home/agentuser/.hermes/cache/scratch` is 0700 agentuser; sshd (StrictModes=no notwithstanding) reads authorized_keys **as the target user** (uid 1003) — DEBUG3 log: "Could not open user 'rstest' authorized keys ...: Permission denied". Fix: `TempDir::new_in("/tmp")` (world-traversable). Root cause found via `sshd -oLogLevel=DEBUG3` + `sudo -u rstest cat` probe; russh vs OpenSSH clients both failed identically (probe ruled out russh encoding).
2. **kbd-int dead without PAM**: `sshd -oUsePAM=no -oKbdInteractiveAuthentication=yes` → `kbdint_alloc: devices ''` (OpenSSH 9.6 has no internal kbd-int device; password device is PAM-only on Ubuntu). Fix: fixture sshd now `-oUsePAM=yes`; kbd-int e2e then succeeded (accepted as keyboard-interactive/pam).
3. russh 0.65 API notes: `PrivateKey::to_openssh(LineEnding)` (ssh-key 0.7-rc), `PrivateKey::encrypt(&mut rng, pass)`, `MethodSet::empty()` not Default, `PublicKey::key_data()` accessor (field private).

**Test evidence:**
- `cargo test -p ssh-engine --test sshd_integration`: **10 passed / 0 failed** (16.5s, real sshd per test).
- `cargo test -p ssh-engine --lib`: keys 9/9 green.
- Workspace gates: fmt clean; clippy `-D warnings` clean (fixed 2 needless_borrow, 1 redundant_field_names); `cargo test --workspace` result recorded in PROJECT-STATUS.

**Honest caveats:** agent-success path (live agent holding a key authorized by the server) is not covered by CI tests — only honest-failure paths are deterministic; `public_key_data_line` renders empty comment. Android cross-compile of aws-lc-rs still pending.

**Next:** P2-03 ssh-terminal engine (PTY over take_session, terminal-renderer crate).

## A-11 — 2026-11-26 — P2-03: ssh-terminal engine + terminal-renderer

**Scope:** PTY session engine over parked russh sessions + a real ANSI/UTF-8 state machine rendering to a cell grid. No simulated streams.

**Done:**
- New crate `terminal-renderer` (vte 0.13 `Perform` over a cell grid): SGR — 16/256-indexed and 24-bit RGB fg+bg, bold/italic/underline, resets; CSI — CUP/HVP/CUF/CUB/CUU/CUD/CNL/CPL/CHA/VPA/ED/EL/ICH/DCH/ECH/IL/DL/DECSC(s)/DECRC(u); C0 — \r, \n/\v/\f, \t (8-col stops), BS; DECAWM right-edge wrap; LF at bottom scrolls top line into a scrollback ring; `resize` preserves content and clamps the cursor. `Emulator` wraps Screen + a **persistent** `vte::Parser` — a fresh parser per chunk drops split escape sequences (proven by test).
- New crate `ssh-terminal`: `TerminalSession::open` consumes `SshEngine::take_session` handle → `channel_open_session` → `request_pty("xterm-256color", cols/rows/pix/modes)` → `request_shell`; pump task selects channel messages vs UI commands: Data/ExtendedData → render + `Rendered` event; Eof/Close/channel-closed → `Closed` event; `Input` → `channel.data_bytes(Bytes)`, `Resize` → `window_change(cols, rows, pix_w, pix_h)` (also resizes the local grid), `Close` → `eof` + `close`. Honest errors: channel/pty/shell failures → ConnectFailed, send-after-dead → ConnectFailed "terminal session closed".
- russh 0.65 API notes: `ChannelMsg` is exported from the crate root (not `russh::channels`/`russh::client` — those paths are private); `data_bytes(impl Into<Bytes>)` needs an explicit `bytes::Bytes`; `request_pty(want_reply, term, cols, rows, pix_w, pix_h, modes)`.

**Test evidence:**
- terminal-renderer: **15/15** unit tests (incl. split-chunk Emulator test, RGB/256 SGR, IL/DL/ICH/DCH, scrollback, resize, UTF-8 multibyte).
- ssh-terminal: **3/3** tests vs real sshd fixture: `pty_session_renders_remote_output` (connect → take_session → PTY open → real shell output rendered → `echo rs-pty-$((2+3))` round-trip → "rs-pty-5" visible in rendered text), `resize_updates_remote_window` (window_change accepted), `pty_size_default_is_80x24`.

**Honest caveats:** DECSTBM scroll regions not tracked (full-screen scroll model) — shells that only scroll within regions will render at full-screen granularity; alt-screen, bracketed paste, mouse reporting, OSC 8 hyperlinks are not implemented (P2-04+ scope). Agent-forwarding channels unaffected.

**Problems found & fixed:** test expectation "worldo" was wrong (CR+overwrite leaves unwritten col blank); scroll_up wrongly moved the cursor up instead of keeping it on the bottom row; fresh-parser-per-feed loses split escape sequences → Emulator introduced.

## A-12 — 2026-11-27 — P2-04: terminal UI over bridge + session tabs (+ JNI naming defect fix)

**Scope:** Rust TerminalService + bridge surface (profiles/vaultCreate/terminal*) + Kotlin UI (vault flow, profile CRUD, terminal with tabs). Defect fix required for any on-device use.

**Defect found & fixed (JNI class mangling):** P1-05 exported `Java_dev_remotestudio_core_CoreCore_*` but Kotlin `object Core` in package `dev.remotestudio.core` compiles to JVM class `dev.remotestudio.core.Core` — the correct prefix is `Java_dev_remotestudio_core_Core_`. Every P1-05 "verified export" was unloadable on device (UnsatisfiedLinkError); `nm -D` checks proved existence, not bindability. All 8 old exports renamed + 9 new ones added with the correct prefix; verified in the packaged APK .so: 17 `Java_dev_remotestudio_core_Core_*` exports, 0 `CoreCore`.

**Rust:**
- `SshEngine::attempt` now parks the russh handle under the **profile id** (was a private random session id invisible to callers — `ConnectionManager::connect` keys registry/lifecycle/UI by profile, so the terminal service can claim `take_session_for_profile`). `session_ids()` semantics updated; `take_session_for_profile` alias added.
- `remote-studio-core/src/terminal.rs`: `TerminalService` owns a private multi-thread tokio runtime (JNI calls are synchronous; core had no runtime before). `connect(profile_id, manager)` = real `manager.connect` (registry + lifecycle + events) → claim parked handle → `TerminalSession::open(80x24)`; `input/resize/snapshot/close/list/remove`; `ScreenSnapshot` = real renderer state (cols/rows/cursor/scrollback/text_lines + drained Rendered/Closed counts). SSH engine handle exposed from `Runtime::ssh_engine()`.
- Bridge (all pull-based JSON per D-014): `vaultCreate`, `profileList` (no secrets), `profileCreate` (password → real vault secret → `AuthConfig::Password`; honest `[VaultLocked] …` / `[ProfileInvalid] …` error tags), `terminalConnect/Input/Resize/Screen/Close/Sessions`.

**Kotlin (`dev.remotestudio.*`):**
- `Core.kt`: 9 new external bindings + typed `profiles()`/`screen()` wrappers over the JSON.
- `MainActivity.kt` (3 real screens, no fakes): vault unlock/create → host list + create form (name/host/port/username/password) → terminal view: live session from `terminalConnect`, 100 ms poll of `terminalScreen`, monospace grid render with block cursor at the real renderer cursor position, IME Send appends `\r`, Close → `terminalClose`. `kotlinx-coroutines-android` added for the poll dispatcher.

**Test evidence:**
- remote-studio-core integration: **3/3** `terminal_service` tests vs the real sshd fixture — connect→output rendered, echo round-trip `echo svc-$((6*7))` → "svc-42" through the service, resize 120x40 accepted, unknown profile → `NotFound`, input-after-close → `NotFound`.
- ssh-engine regression after parking change: 12 lib + 10 sshd integration green.
- Workspace: **147/147**; fmt clean; clippy `-D warnings` clean.
- Android: `scripts/build-android.sh debug` → cargo-ndk (arm64-v8a + x86_64) + gradle assembleDebug exit 0; APK 29.7 MB; javap shows all 15 native methods on `dev.remotestudio.core.Core`; packaged .so exports match the Kotlin class prefix.

**Honest caveats:** terminal UI renders glyphs/geometry only (SGR colors exist in the grid but are not yet painted in Compose); snapshot poll is pull (no push pump); key-auth profile creation, known-hosts TOFU prompt UI, and foreground-service keepalive are P2-05+ scope; scroll regions/alt-screen caveats from A-11 still stand.

## A-13 — 2026-11-27 — P2-05: known-hosts trust flow (explicit confirm, fingerprint surfacing)

**Scope:** Closed the P2-01 security gap: `TofuVerifier` auto-accepted + auto-confirmed on first sight, while spec `docs/02-specifications/ssh-spec.md` §3 and threat-model T3 require an **explicit user accept**. Store already had `confirmed_at` for exactly this; the engine now honors it.

**Rust:**
- `TofuVerifier` (ssh-engine/hostkey.rs): first sighting recorded with `confirmed_at: None` and the connect **fails** with `trust-pending: new host key fingerprint <fp>`; unconfirmed row on reconnect keeps pending (never trusted silently); confirmed row + same key → `Accept`; confirmed row + different key → `key-changed: …` hard reject (unchanged).
- `KnownHostsRepo::list()` added (app-db): all rows newest-first; key blobs stay in the store.
- New `remote-studio-core/src/trust.rs` `KnownHostsService`: `list/confirm(host,port)/forget(host,port)/lookup(host,port)`; confirm/forget apply to every key type recorded for the host:port (matches the single-key reality of the UI prompt); unknown confirm → honest `NotFound`. Unit test covers pend→confirm→accept→forget round trip.
- Bridge (android): `knownHosts()` → JSON rows (host/port/key_type/fingerprint/first_seen/confirmed_at), `knownHostConfirm(host, port)`, `knownHostForget(host, port)` with range checks; JNI prefix `Java_dev_remotestudio_core_Core_` (single `Core`).

**Kotlin:**
- `Core.kt`: 3 new natives + `TrustRow` data class + `knownHostRows()` typed wrapper (`confirmed` computed).
- `MainActivity.kt`: trust prompt dialog on `HostKeyRejected` with `trust-pending` in the message — shows host:port + SHA-256 fingerprint + key type, Accept&connect (confirm → reconnect = the real accept), Reject&forget (`knownHostForget`); new Known Hosts management screen (trusted/pending chip per row, Forget).

**Test evidence (real behavior, not re-pinned):**
- hostkey unit: `tofu_pends_then_confirms_then_accepts` — first verify rejects with recorded fp, row unconfirmed, `confirm()` → Accept, different key → `key-changed` reject. Replaced the old auto-accept test.
- sshd integration: `password_auth_success_and_tofu_record` proves the full flow against the real server — attempt 1 `Failed(HostKeyRejected)` + row `confirmed_at: None`, `confirm_host()` (UI-equivalent), attempt 2 `Connected` + row confirmed. All other dial-based tests (pubkey, kbd-interactive, wrong password, wrong username, missing secret, agent) updated for the honest ordering: TOFU pend fires before auth-stage errors; each asserts the new first outcome then the original expected error after confirm. `changed_host_key_rejected_by_tofu` still ends in `HostKeyRejected` (now with a confirmed foreign row pre-seeded).
- terminal_service host tests: first `connect` pends, confirm, reconnect renders + echoes `svc-42`; ssh-terminal PTY/resize tests same pend→confirm→reconnect flow.
- Workspace: **148/148** (147 + 1 new trust service test); fmt clean; clippy `-D warnings` exit 0.
- Android: `scripts/build-android.sh debug` exit 0 (compileDebugKotlin + packageDebug ran, not up-to-date); packaged APK .so `nm -D`: **20** `Java_dev_remotestudio_core_Core_*` exports including `Core_knownHosts/Confirm/Forget`, 0 `CoreCore`.

**Honest caveats:** the accept is confirm-then-reconnect (russh's `check_server_key` is a synchronous bool callback — a mid-handshake interactive prompt would need a callback redesign, recorded as a non-goal in the plan); fingerprint is shown but not out-of-band verified by the app (the user must compare); per-key-type confirm granularity not exposed (host:port granularity).

## A-14 — 2026-11-27 — P2-06: shell exec + exit status, keepalive e2e, forwarding smoke, session history wiring

**Scope:** Closed the last open evidence items of ssh-spec §35. Phase 2 (SSH) is now complete: password/key/kbd-interactive/wrong-password/mismatch/TOFU/PTY resize/shell exec + exit code/keepalive under idle/forwarding smoke — all proven against the real sshd fixture.

**Root causes found while implementing exec (both verified with a standalone russh probe before fixing):**
1. A session channel can carry only one startup: once `request_shell(true)` succeeds, OpenSSH **silently ignores** a later `exec` request (the command bytes land in the shell's stdin). The first `open_exec` attempt (pty+shell then queue an Exec command) therefore never ran the command.
2. OpenSSH sends `ChannelMsg::Eof` **before** `ChannelMsg::ExitStatus`. The pump broke on Eof and lost the exit status.

**Rust:**
- `ssh-terminal`: `Startup` enum (`Shell(PtySize)` | `Exec(String)`); `open()` = Shell, `open_exec()` = Exec (no PTY, no shell). Pump: Eof no longer closes — drains until Close; `ChannelMsg::ExitStatus` → `TerminalEvent::Exited { code }`. Output still renders through the vte emulator.
- `remote-studio-core`: `ScreenSnapshot.exit_code: Option<u32>` (drained in `snapshot()`), bridge JSON + Kotlin `Screen.exitCode` follow.
- `ssh-engine/src/forward.rs` (new): `open_forward(handle, local_port, target_host, target_port)` — `TcpListener` on 127.0.0.1, one `direct-tcpip` channel per accept (originator = real client addr), bidirectional pump, `stop()` aborts. Remote -R / dynamic -D stay Phase 6 (spec §24).
- `connection-manager`: `Inner.history_rows: HashMap<SessionId, i64>`; connect success → `HistoryRepo::start` (real profile/protocol/started_at), disconnect → `finish(ended_at, "user")`; failed attempts create no row; history DB errors log but never break the lifecycle.
- tokio features for ssh-engine: net + io-util added (forward listener/pump).

**Tests (4 new, all vs real sshd or real DB):**
- `exec_session_reports_exit_status_and_output` — echo → Exited(0), stdout "rs-exec-42" rendered, then Closed.
- `exec_session_propagates_nonzero_exit_code` — `exit 7` → Exited(7).
- `keepalive_keeps_idle_session_alive` — `keepalive_interval_s: 1`, idle >3 s, handle open, new channel opens fine after.
- `local_forward_smoke_http_roundtrip` — in-test HTTP server, forward through real sshd, HTTP GET returns 200 with the expected body.
- Manager tests extended: history row exists while connected (ended_at None), finished with "user" after disconnect, absent after failed attempt.

**Gotchas fixed along the way:** tokio probe needed `PublicKeyOrCertificate` (not `PublicKey`) for `check_server_key` in 0.65; non-root sshd cannot do password auth (unix_chkpwd needs /etc/shadow → fixture uses sudo, D-016, re-confirmed); `$TMPDIR` 0700 trap re-confirmed for any fixture tempdir.

**Evidence:** /tmp/rsdbg/term_exec4.out (5/5 ssh-terminal), forward.out (1/1), keepalive.out (1/1), ws_p206c.out (152/152), clippy_p206d.out (exit 0), gradle_p206b.out (BUILD SUCCESSFUL, compileDebugKotlin+packageDebug ran), so_p206.so nm: 20 `Core_`, 0 `CoreCore`.

## A-15 — 2026-11-27 — P3-01..P3-03: sftp-engine, file-manager, transfer-engine (Phase 3 core)

**P3-01 sftp-engine (cf9bf5c):** `SftpEngine::open` dials a FRESH connection per open via new `SshEngine::dial_for_profile(profile, db, vault)` (extracted from `run_attempt`, public, no parking — AR-2 honored: no terminal channel is touched), requests subsystem `sftp`, wraps `russh_sftp::client::SftpSession`. `map_status` maps server status codes to typed ErrorCode with the server message verbatim; `validate_remote_path` rejects relative paths and `..` before any server round-trip. Real-sshd tests: TOFU pend → confirm → handshake + canonicalize + create/read/stat/remove round-trip byte-exact (incl. UTF-8 checkmark); permission-denied on /root/.bash_history → PermissionDenied.

**P3-02 file-manager (833683f):** `FileManager` over `SftpSessionHandle`: list (hidden filter, dirs-first sort, symlink targets resolved via read_link, octal perms, mtime, owner/group when the server resolves them — OpenSSH readdir gives numeric uid/gid, names legitimately None), stat/symlink_stat, mkdir, rename/move, copy_file as a real streamed byte copy (sshd has no copy extension — honest bytes-through-client), delete, `count_tree` + `delete_recursive(path, confirmed_count)` (mismatch → ResourceLimit; correct count → depth-first wipe), chmod/chown via setstat. Every op path-safety gated. Tests 3/3 vs real sshd.

**P3-03 transfer-engine (f41e94e):** `TransferQueue` — bounded concurrency via semaphore (settings-driven, default 3 at wiring time), Queued→Running{bytes_done}→{Done,Failed,Cancelled}, cooperative cancel tokens, Started/Progress/Finished events on the bus (new app-events `Transfer` category + `TransferEvent`). Resume is REAL: download seeks the remote to the local partial length and reads to end; upload opens APPEND after the remote size; both sides post-verify size (mismatch → honest SftpFailed); shrunken remote vs partial → conflict surfaced, never a silent restart. Overwrite policies Refuse / AskOnError (conflict carries size+mtime both sides) / Overwrite. `verify_checksum` → NotImplemented surfaced honestly. Tests 5/5 vs real sshd (600 KiB round-trip + monotonic progress, cancel mid-transfer, partial+resume byte-exact, cap observed, conflict/overwrite/NotImplemented).

**Gates:** fmt clean; clippy `-D warnings` exit 0; `cargo test --workspace` **163 passed, 0 failed** (31 suites).

**Gotchas fixed:** russh-sftp `write()` opens WRITE-only → NoSuchFile on new files (create = CREATE|TRUNCATE|WRITE); tokio `AsyncSeekExt::seek` instead of raw start_seek/poll_complete on the SFTP File; async recursion → `Pin<Box<dyn Future>>` (count_tree/delete_child_tree); clippy `precedence` lint on bool-as-u32 bit math → helper closure; `useless_format` in test.

**Evidence:** /tmp/rsdbg/sftp3.out (2/2), fm5.out (3/3), te5.out (5/5), ws_p3c.out (163/0), clippy_p3c.out (exit 0).

**Gotchas fixed along the way:** (carried from A-14) non-root sshd password auth via sudo fixture; `$TMPDIR` 0700 trap.

## A-16 — 2026-11-27 — P3-04: remote editor flow

**file-manager::editor::EditorSession (60f30b5):** download → local temp with recorded RemoteMeta (size/mtime/perms); `remote_changed()` re-stats vs the snapshot; `save(content, ConflictAction)` — Cancel → Cancelled (remote byte-identical, proven), ReDownload → Cancelled + guidance, Overwrite → remote temp file + rename over target. SFTP v3 plain rename FAILS on existing targets (real Failure from sshd; russh-sftp 2.4.0 exposes no posix-rename@openssh.com) → remove-then-rename fallback implemented and documented as non-atomic (D-023). Post-verify: size == written bytes; perms restored to the download snapshot (rename replaces the inode — restore is itself re-verified).

**Test vs real sshd:** 12 B file @0604 — clean save lands content + perms restored; mid-edit server-side modification detected by re-stat; cancel leaves remote bytes; overwrite wins + 0604 restored. 4/4 green (ed2.out).

**Evidence:** /tmp/rsdbg/ed2.out (4/4). Gates: fmt clean.

## A-17 — 2026-11-27 — P3-05: settings + JNI bridge + Kotlin surface

**Settings (2599926):** `transfer.concurrency` (int 1-8, default 3), `transfer.overwrite.confirm` (bool, default true) in `builtin_defs()`; bridge reads concurrency from the settings engine on every queue open.

**sftp_bridge (Android-only module, same pattern as bridge.rs):** 8 JNI exports — sftpOpen (opens the parked SFTP session), sftpList (JSON entries: name/path/kind/size/perms/owner/group/mtime/symlinkTarget), sftpMkdir/sftpDelete/sftpRename (FileManager), sftpChmod, sftpEnqueueTransfer (direction upload|download, overwrite refuse|ask|overwrite, resume; registers a cancel handle, returns {"id":"t-N"}), sftpCancelTransfer (takes the registered handle and cancels). Dedicated 2-worker tokio runtime static (D-019-style isolation; JNI callbacks are synchronous); profile loading via ProfileStore::get (validated), session opens via SftpEngine (dials fresh per profile).

**Kotlin Core:** 8 external funs + Entry data class + sftpEntries() (List<Entry>) + sftpTransfer() (returns id).

**Gotchas fixed:** profile store returns Option<ConnectionProfile> directly (no into_connection_profile); ScopeKey not needed for get_effective(None, None, id); Effective.value is the tagged JSON → `.get("v")`; enqueue's cancel handles live in a bridge-side registry keyed (profile, id); Kotlin object brace placement.

**Evidence:** gradle_p305h.out (BUILD SUCCESSFUL, compileDebugKotlin+packageDebug fresh), APK nm: 28 `Core_` (20 old + 8 sftp), 0 `CoreCore`; clippy_p305b.out exit 0; ws_p305b.out 164/164.

## A-18 — 2026-11-27 — P4-01: rfb-protocol crate (RFB handshake, security, framebuffer codec, ZRLE)

**Crate (workspace member `crates/rfb-protocol`, deps: app-errors, des 0.9, flate2 1.1 rust_backend, tokio io-util):** version greeting 12-byte parse/serialize (3.3/3.7/3.8 ordering), PixelFormat 16-byte wire + rgba8888/server_default + pixel_to_rgba (shift/max/endian-aware), client-message encoders (client_init, set_pixel_format, set_encodings, framebuffer_update_request, key_event, pointer_event, client_cut_text), server-message parser (FramebufferUpdate rects: Raw=0/CopyRect=1/ZRLE=16 + pseudo-encodings DesktopResize -223 / cursor -239 converted to RGBA; Bell; ServerCutText with 3-byte pad + latin-1 fallback; unknown encoding → ProtocolViolation, RFB has no skip-length), ServerInit (24-byte head), keysym map (ASCII==cp, Latin-1 → 0x0100+(cp−0xA0), named keys), VNC auth (password truncated to 8, per-byte BIT-reversal, DES-ECB ×2 — convention PROVEN against sniffed reference vector "browsers"→44 ee fc 48 …; unit test pins the vector), ZRLE codec (64×64 tiles, solid/packed-palette/plain-RLE paths; encode = per-tile zlib streams per RFC 6143 §7.7.4).

**RFB fixture (protocol peer, not a client-mock):** full state machine accept() — version check, 3.7/3.8 security-type list vs 3.3 unilateral type, VNC auth with deterministic challenge (i^0x5a), ClientInit→ServerInit; serve_update (Raw/ZRLE of the deterministic pattern), send_cut_text, send_resize, pump_client_messages records all client message types (incl. SetPixelFormat, FBUR type 3 — NOT 0; ClientCutText has 3 pad bytes; KeyEvent down/pad/keysym offsets).

**Tests: 49 new (40 unit + 8 session integration + 1 python independence).** Integration over tokio duplex: 3.8 handshake VncAuth round-trip (both halves), wrong-password → AuthFailed on BOTH sides, security-None path incl. 3.8 SecurityResult-after-None, Raw update pixel-exact vs pattern_frame (307200 px), ZRLE update decodes == pattern, input echo (Key/Pointer/CutText/Encodings), server cut-text + DesktopResize flow, second-frame delta. Independence: tests/zrle_python.rs pipes our ZRLE stream to python3 zlib (stdlib inflate + hand-written RFC 6143 §7.7.4 grammar parse + pixel equality) — PYTHON-DECODE-OK.

**Wire-format bugs found by the fixture peer (both sides corrected):** FBUR is type 3 (not 0), SetPixelFormat = 20 bytes, ClientCutText/ServerCutText carry 3 pad bytes after type, FramebufferUpdate header = 4 bytes (type+pad+u16 count), ServerInit head = 24 bytes, ZRLE = one zlib stream PER TILE (single-stream worked only by accident of decoder symmetry), run-length writer chain semantics (b=255 continues, len = Σ(b_i+1)).

**Evidence:** ws_p401.out — 35 suites exit=0, **213 passed / 0 failed** (164 prior + 49); clippy_p401e.out exit=0 (`-D warnings`, workspace all-targets); fmt --check clean.

## A-19 — 2026-11-27 — P4-02: vnc-engine crate (session over AsyncRead+AsyncWrite)

**Crate (`crates/vnc-engine`, workspace member; deps: app-errors, rfb-protocol, tokio io-util):** `VncSession::connect(stream, password: Option<&str>, preferred_format: Option<PixelFormat>)` — transport-agnostic (AR-2): runs the fixture-proven client handshake (version → security → init; VNC-auth when password present, None otherwise), optional SetPixelFormat before the update loop, keeps the negotiated format for decode. State: RGBA framebuffer (w×h×4) + ServerInit clone.

**Update loop:** `request_update(incremental)` → FBUR full-screen (type 3 wire); `poll_event()` reads ONE server message and folds it in: Raw/CopyRect/ZRLE rects composited (pixel_to_rgba at negotiated bpp; CopyRect blitted via temp buffer for overlap safety; bounds-clamped composite never panics on truncated rects), DesktopResize rebuilds the framebuffer, Cursor pseudo-encoding held for P4-04 rendering, ServerCutText/Bell/SetColourMapEntries surfaced as `VncEvent::{FrameUpdate{dirty}, ServerCutText, Resized}` / None. Rect::Unsupported → ProtocolViolation (verbatim encoding number).

**Input:** send_key (KeyEvent), send_pointer (button mask + abs pos), send_cut_text (ClientCutText) — all flushed; io errors map to ConnectionLost, wrong/empty password → AuthFailed (validate at connect before any wire write), read_timeout helper maps deadline → Timeout.

**Tests (10, tests/session.rs) vs the real fixture peer:** full duplex session Raw pixel-exact vs pattern_frame; ZRLE pixel-exact over duplex; identical ZRLE session over REAL TCP loopback (TcpListener/TcpStream); input round-trip records exactly Key/Key/Pointer/CutText; server cut-text + resize events (framebuffer rebuilt 640×480); incremental request proven incremental=false on second full request via fixture records; wrong-password → AuthFailed (fixture side also errors); empty password rejected; preferred-format SetPixelFormat recorded by fixture; read_timeout maps deadline.

**Test-structure lesson (from rfb-protocol P4-01):** fixture peers park in `pump_client_messages(1000)` after serving, so the client drives timing; asserting after `drop(client)` + join gives deterministic event counts (no mid-stream unwrap races).

**Evidence:** ws_p402.out — **223 passed / 0 failed** (213 + 10) exit=0; clippy_p402e.out exit=0 `-D warnings`; fmt clean. Commit `feat(p4-02)`.

## A-20 — 2026-11-27 — P4-03: transports (tcp-transport + websocket-transport)

**tcp-transport (4 tests):** dial with timeout (Timeout on unreachable TEST-NET), addr validation (missing/invalid port → InvalidInput), nodelay set, echo + clean close, read_deadline → Timeout (server socket parked so EOF can't fake the result).

**websocket-transport (9 tests):** tokio-tungstenite 0.30 + rustls (webpki roots). `WsStream: AsyncRead+AsyncWrite` — binary frames reassembled to an ordered byte stream (message boundary ≠ RFB boundary, proven by 1..3-byte artificial splits mid-header/mid-payload); writes chunked to max_frame with a BOUNDED 32-command queue (try_reserve → Pending = real backpressure, asserted by a never-reading server); text frame on binary channel = ProtocolViolation verbatim ("text frame on binary channel") and CLOSES the transport; close frame → clean EOF; pump task auto-pongs peer pings; client heartbeat pings on interval and declares death on pong timeout (both directions tested: answered pings keep a zero-traffic session alive 600 ms @30 ms cadence; silent transport dies at 120 ms). Full VNC session over WS vs the real fixture peer gives byte-identical framebuffer to TCP. WSS: self-signed rcgen cert — TlsMode::Validate fails hard ("certificate" surfaced); TlsMode::PinExact with the true SPKI SHA-256 (x509-parser ASN.1 extract) runs the full session; wrong pin → verbatim "server SPKI pin mismatch". Never a silent bypass (spec §TLS).

**Wire bug found+fixed (read side):** reassembly kept `cursor = pending.len()` after appending a frame — marking fresh bytes consumed before any read; the stream parked Pending with unconsumed bytes in `pending` (first read returned 0 bytes forever). Correct: after dropping the consumed prefix, cursor restarts at 0 (leftover unread + new frame). Found by a standalone wsprobe repro (0-byte hang), fixed, then the full test suite verified.

**Heartbeat timer:** heartbeat arm used a fresh sleep each select! iteration (never firing); replaced with `sleep_until(next_heartbeat)` + re-arm.

**Evidence:** ws_p403.out — **236 passed / 0 failed** (223 + 4 tcp + 9 ws) exit=0; clippy_p403d.out exit=0 `-D warnings`; fmt clean. Commit `feat(p4-03)`.

## A-21 — 2026-11-27 — P4-04: desktop rendering + input modes

**desktop-renderer crate (14 unit tests + 4 fixture integration):**
- `Viewport`: local pinch-zoom (focal-point-stationary, scale clamp [1,8], pan clamp to fb bounds) — LOCAL transform, never sent to server; screen→framebuffer mapping.
- `TouchMode::Direct`: finger = absolute pointer; press/release sequences clamp into fb coords.
- `TouchMode::Trackpad`: state machine — relative drag with sensitivity, tap = left press+release, two-finger tap = right click, two-finger vertical scroll = wheel button 8/16 press+release pairs (RFC 6143 §7.5.6); `held` mask invariant (no stuck buttons).
- `keysym_for_key`: named-key table (arrows/F1-12/modifiers/nav via rfb-protocol `keysym::named`) + single-char ASCII (complete) + Latin-1 supplement (complete, 0x0100+n) fallback; multi-char unknown → None.

**Acceptance (fixture echo):** direct tap, trackpad drag+tap+scroll, and keysym streams (ASCII `h`, Latin-1 `é`, Return, F5, Control_L) were driven through `VncSession::send_pointer`/`send_key` against the REAL rfb-protocol fixture peer; RecordedEvents match expected wire sequences exactly. Dirty-rect consumer: FBUpdateRequest → FrameUpdate dirty union non-empty, top+bottom rows of every dirty rect pixel-identical to `pattern_frame`.

**Test-harness lesson:** `FixtureSession::accept(...).await` inside the test body deadlocks (fixture awaits client version; client created after). Must be spawned like vnc-engine tests. Also `poll_event()` is async/blocking — bound with `tokio::time::timeout`; one full-frame update per test then break.

**Evidence:** ws_p404.out — **254 passed / 0 failed** (236 + 18 desktop-renderer) exit=0; clippy_p404c.out exit=0 `-D warnings`; fmt clean. Commit `feat(p4-04)`.


## A-22 — 2026-11-27 — P4-05: VNC bridge + Kotlin viewer (JNI vnc* surface)

**Goal:** real VNC connect/frame/input/close path from Android: engine registered in the manager, bridge exports, Compose viewer.

**Architecture decision (D-026):** `VncEngine implements ProtocolEngine` (mirrors SshEngine): `manager.connect(profile_id)` drives the lifecycle; the engine `attempt()` performs the real TCP dial + VNC handshake (vault password via `AuthConfig::Password{secret_id}` → `vault.retrieve` + `expose_secret`) and parks the `LiveVncHandle` in `VncService.pending` keyed by profile id. `VncService::connect` claims the parked handle (sole owner → stamps the real registry session id via `Arc::get_mut` BEFORE any clone), inserts into `vncs` as `vnc-{profile}-{conn_sid}`, spawns the pump task (JoinHandle stored on the handle; `close()` aborts + publishes `SessionEvent::Ended`, session_id 0 per registry convention). Runtime scoped per connect (`RuntimeScope` guard set→run→clear) so the engine reads the caller's `SharedRuntime` without a global binding. Bridge `vnc_service()` = `shared_service()` singleton built at `Runtime::init` — engine and bridge share ONE service.

**pump:** loop `request_update(incremental=true)` → `poll_event` under 30 s timeout; FrameUpdate→frames++, ServerCutText→bus StatusChanged "cut-text N bytes", Resized→width/height + "resized WxH"; errors set `ended`/`last_error`.

**Bridge:** 8 `#[cfg(target_os = "android")]` exports (`vncConnect` → session id JSON; `vncFrame` → jbyteArray RGBA direct; `vncSize` JSON {w,h}; `vncPointer`/`vncKey`/`vncCut` (base64 payload) → ok; `vncClose` → ok; `vncSessions` → JSON). `JByteArray::from_raw(null)` needs an `unsafe` block (it is an unsafe fn).

**Kotlin:** `VncViewer` (connect/renderFrame Bitmap ARGB_8888 + copyPixelsFromBuffer, pinch focal-point clamp 1..8, pan, directTap, trackpadDrag, named keysym map + Latin-1 fallback), `VncScreen` composable route (LaunchedEffect connect on Dispatchers.IO, 100 ms frame pump, DisposableEffect close), Profiles row opens VNC for vnc profiles. Import lesson: `asImageBitmap` is the extension `androidx.compose.ui.graphics.asImageBitmap`, not top-level.

**Test harness lessons:** (1) fixture server must `set_nonblocking(true)` on the std listener before `TcpListener::from_std` (tokio panics otherwise); (2) fixture serve loop must pump ONE client message per `serve_update` — `pump_client_messages(1000)` blocks forever waiting for the next message while the client waits for its update (deadlock); (3) tests must use `shared_service()` — the runtime's engine dispatches to the runtime-built service, not a locally-constructed `VncService::new()` (symptom: `last_attempt_error: None`, "vnc runtime not set"); (4) non-RFB probes (ssh greeting) must be tolerated per-connection (`let Ok(sess) = ... else { return }`), not crash the server thread; (5) ssh profile against a VNC port honestly yields ConnectFailed (ssh engine dial), not InvalidInput.

**Evidence:** `cargo test -p remote-studio-core --test vnc_service` 2 passed (connect→pixel-exact pattern frame 320×240→pointer/key/cut→close→frame-errs; dispatch/honest-failure gates). Workspace gates: fmt clean; clippy `-D warnings` exit 0 (clippy_p405.out); `cargo test --workspace` **256 passed / 0 failed** exit 0 (ws_p405.out). NDK rebuild exit 0 (ndk_p405e.out), manual `cp` of the .so into jniLibs (cargo ndk does not overwrite), gradle assembleDebug exit 0 (gradle_p405e.out): APK `nm -D` = 36 `Core_` symbols (8 `Core_vnc`), classes4.dex contains VncViewer.

## A-23 — 2026-11-27 — P5-01: rdp-engine crate (IronRDP connect sequence)

**New crate `crates/rdp-engine`** (workspace member #21): the IronRDP 0.17 connection sequence, real protocol state machines via the library, no simulation.

- **negotiation.rs:** typed `NegoOutcome` over the real X.224 codecs (`ironrdp_pdu::nego`): `parse_confirm` decodes `ConnectionConfirm::{Response,Failure}` verbatim (failure codes preserved, never swallowed); `requested_protocols()` = `SecurityProtocol::HYBRID` only (NLA-only, no legacy-SSL downgrade bit); `is_confirmed_acceptable` rejects any downgrade. 5 tests incl. wire roundtrip proving HYBRID-only bits (`0b10`) and per-code failure parsing.
- **tls.rs:** `TlsPolicy::{Validate, Tofu, Strict{pin}}` over tokio-rustls (ring). `Validate` = webpki roots; `Tofu` = known-hosts SPKI SHA-256 via a `tofu::TofuStore` trait (app-db stays OUT of the engine; the P5-03 core service implements the store, SSH-style explicit-confirm); `Strict` = exact SPKI pin. TLS resumption **disabled** (CredSSP ms-cssp §5.1 requirement). `extract_spki` returns the CredSSP `server_public_key` bytes; `spki_sha256_hex` fingerprints via x509-parser. Verifiers are REAL `ServerCertVerifier` impls (ring signature verify; no silent bypass). Trust failures surface as typed `HostKeyRejected` (`trust-pending:`/`key-changed:` prefixes, SSH-parity wording).
- **config.rs:** `ConnectorConfig::from_profile(&ConnectionProfile, &Vault)` — protocol gate (`InvalidInput` on non-Rdp), `DOMAIN\user` split (UPN stays whole; degenerate `\user` never silently dropped), `AuthConfig::Password{secret_id}` → vault retrieve (plaintext lives only in the call frame), `None` → empty, other auth kinds → typed `InvalidInput`. Tests use a REAL vault (in-memory Db + test-only SoftKeyProvider via the existing `test-soft-provider` feature) — no unreachable stubs.
- **error.rs:** `map_connector_error` — Negotiation→ConnectFailed, AccessDenied→AuthFailed, Credssp(sspi::Error)→`credssp_code` (LogonDenied/NoAuthenticatingAuthority/WrongPrincipalName/TargetUnknown/UnknownCredentials/NoCredentials/WrongCredentialHandle/BadPackageId→AuthFailed; else ConnectFailed), Decode/Encode→ProtocolViolation, `#[non_exhaustive]` catch-all→ConnectFailed; messages verbatim prefixed `rdp: `.
- **session.rs:** `connect()` end-to-end: `tcp_transport::connect` stream → `TokioFramed` → `connect_begin` → TLS upgrade under policy → `mark_as_upgraded` → `connect_finalize(connector, framed, NoKdcNetworkClient, ServerName, server_public_key, None)` → `into_connected()` (Redirected = typed ConnectFailed, not followed). `NoKdcNetworkClient` rejects any KDC/HTTP fetch (NTLM-only NLA: a hang is impossible, a Kerberos attempt is a typed error). `RdpConnected{result, framed, spki_sha256_hex}` feeds P5-02.
- **russh conflict fix:** `picky =7.0.0-rc.26` (via ironrdp-connector) pins `pkcs1 =0.8.0-rc.4`; russh 0.65.4's default `rsa` feature pulls `pkcs1 ^0.8` (0.8.0) → resolver conflict. Project keys are Ed25519-only (`Algorithm::Ed25519` everywhere; sshd fixture generates ed25519) → russh set `default-features = false, features = ["ring", "flate2"]` in ssh-engine/sftp-engine/ssh-terminal. Zero code changes needed; full SSH test suite stayed green.

**VNC test race found + fixed (A-22 lesson corrected):** `vnc_service_connect_frame_input_close` was flaky (~50%): both tests in the file call `Runtime::init`, which REPLACES the process-static `VNC_SHARED` (`set_shared_service`); a test that grabbed `shared_service()` between the other test's init and its own use holds a service whose `app_rt` is never set by the scope guard of the OTHER test's engine instance → `engine_attempt` fails "vnc runtime not set" nondeterministically. Fix: `Runtime` now owns its `vnc_service: Arc<VncService>` + exposes `vnc_service()`; tests use `rt.vnc_service()` (bridge-only singleton unchanged for JNI). 6/6 consecutive green runs.

**Gates:** fmt clean; clippy `-D warnings` exit 0; `cargo test --workspace` **268 passed / 0 failed** (256 + 12 rdp-engine); aarch64-android cross-build `cargo ndk -t arm64-v8a build -p rdp-engine --release` exit 0 (0 warnings; sspi/ironrdp artifacts real `ar` archives with CGU object files).

## A-26 — 2026-11-27 — P5-04: RDP clipboard (cliprdr text exchange, D-032)

**Goal:** real CLIPRDR static-channel text exchange over IronRDP 0.9: engine backend + state machine, opt-in attach, pump-driven non-reentrant PDU emission, core ops + JNI + Kotlin surface. No fake clipboard server — evidence is codec-level against the real `ironrdp_cliprdr` state machine (Windows host stays the recorded blocker for live e2e).

- **All IronRDP APIs verified by source read first** (registry checkout): `CliprdrBackend` lives in `ironrdp_cliprdr::backend` (NOT the crate root — root only re-exports PDU types), `Cliprdr::process` is the `SvcProcessor` trait method (`use ironrdp_svc::SvcProcessor as _` in tests), PDU decode is `ironrdp_core::decode`, `Cliprdr::new` always ORs `USE_LONG_FORMAT_NAMES` into the caps, `handle_monitor_ready` returns NO PDU (the synthetic first copy is OUR responsibility), `handle_format_list_response(Ok)` flips Initialization→Ready, `submit_format_data`/`initiate_paste` are `require_ready`.
- **Engine (`crates/rdp-engine/src/cliprdr.rs`, ~470 lines):** `ClipTextState` (atomics + `Mutex<String>`; flags `advertise/submit` popped by drain via `swap`, `paste_done` consumed via `take_paste_result`) shared as one `Arc` between backend, `SessionStage` (`clip_state()`), and core's `ClipTextHandle`; `ClipTextBackend` impl `CliprdrBackend` + `impl_as_any!`; decode path shared with tests via `decode_utf16_payload` (UTF-16LE + NUL-trim + CRLF→LF, U+FFFD on invalid units); `MAX_CLIP_TEXT_BYTES` 1 MiB (D-032).
- **Wire-up:** `ConnectorConfig.cliprdr: Option<ClipTextHandle>` (Clone = Arc copy); `session.rs` attaches `CliprdrClient::new(Box::new(ClipTextBackend::new(state)))` via `attach_static_channel` BEFORE `connect_begin` (GCC advertises it; inbound SVC frames already auto-route through `x224::Processor` → `Cliprdr::process` → inline responses written by the existing pump). `SessionStage` gains `clip: Option<Arc<ClipTextState>>` (`new_with_clip`; `new` keeps None for old callers) + 6 clipboard methods encoding through `process_svc_processor_messages::<CliprdrClient>`; explicit initiate/submit errors map to `ProtocolViolation`, encode-path failures degrade to a log note (clipboard never kills the session pump).
- **Core (`rdp.rs`):** pump step `self_clipboard_drain` (infallible wrapper — extra frames appended to the batch after frame processing); `clip_set` (snapshot local text → initiate_copy → write responses) and `clip_get` (initiate_paste → poll `take_paste_result` WITHOUT the stage lock — the pump needs it for the inbound response — 20 ms sleep, bounded by the JNI timeout; session-ended check via `try_lock`).
- **Bridge/Kotlin:** JNI `rdpClipSet`/`rdpClipGet` (rdpCut pattern; null on timeout, `[Code] message` throws); `Core.kt` externs, `RdpViewer.copyLocalToRemote/pasteRemoteClipboard(3000 ms)`, `RdpScreen` `Clip→`/`→Clip` buttons (Android `ClipboardManager`; paste runs in `rememberCoroutineScope` — never blocks the UI thread).
- **Evidence:** 8/8 engine cliprdr tests green (handshake sets advertise flag; init batch = Capabilities+TempDir+FormatList roundtripping to exactly CF_UNICODETEXT; remote FormatList → inline Ok + seq bump; paste response records UTF-16 text incl. `héllo\nworld` CRLF normalization; error response → paste_failed; submit roundtrip `périphérique`; oversize reject; CF_UNICODETEXT=13); fmt 0, clippy `-D warnings` clean; workspace tests green (see ws4 audit).
- **Truth-in-status:** live session clipboard (real Windows host) remains **Unverified** — codec-level only, same recorded blocker; FEATURE-MATRIX row 29 split accordingly.

## A-25 — 2026-11-27 — P5-03: RDP bridge + Kotlin viewer (JNI rdp* surface, service dispatch, TOFU over known_hosts)

**Goal:** wire the P5-01/P5-02 RDP engine into the app surface — `RdpService` behind the connection-manager engine registry, 8 JNI exports, Kotlin viewer — with the TLS trust flow recorded honestly (TOFU over `known_hosts`, explicit confirm, SSH parity). No fake RDP server: integration evidence is negotiation/TLS level until a Windows host exists (recorded blocker).

- **rdp.rs** (~560 lines, core): `RdpService` mirrors `VncService` (D-019 dedicated 2-worker runtime, D-026 engine dispatch, D-029 Runtime-owned getter `Runtime::rdp_service()` + bridge-only `shared_rdp_service()` static). `RdpEngine impl ProtocolEngine` ("rdp"): `engine_attempt` → protocol gate (`InvalidInput` on non-rdp), `ConnectorConfig::from_profile` (vault-only creds), dial via tcp-transport, then `run_connect` → `rdp_engine::rdp_connect` (X.224 nego → TLS upgrade under policy → IronRDP finalize). Pump task per session: `read_pdu` loop → `Action::FastPath` → `process_frame` / `Action::X224` → `process_slow_path`, compositor responses written back through `ironrdp_async::FramedWrite` (frame/responses counters, EOF → `ended` + bus `Ended` event). Input: `pointer(mask,x,y)` (bit 0x01/0x02/0x04 → Left/Right/Middle press-or-release around `MouseMove`), `key(keycode,pressed)` via `rdp_engine::input::operations_for_key` (unmapped keycode = zero wire ops, honest absence), `unicode_text` (per-char Unicode press/release). `connect` claim path stamps `rdp-{profile}-{conn}` session ids; failed attempts store the VERBATIM engine error in `last_attempt_error` (manager wraps its own message, A-22 pattern).
- **TOFU (`RdpTofuStore` impl `rdp_engine::tls::tofu::TofuStore`):** engine-level verifier is read-only; the SERVICE records the first sighting — on `HostKeyRejected` with the verbatim `trust-pending: new RDP host certificate fingerprint {hex}` message, the hex is parsed out and an UNCONFIRMED `known_hosts` row (`key_type = rdp-tls-spki`) is written, then the error propagates (reconnect after UI confirm is the accept mechanism, SSH parity). `lookup` resolves across ALL ports for the host (custom-port hosts must still find their confirmed sighting — the engine hands us host without port). Strict+pin → `TlsPolicy::Strict{pin}`; Strict without pin → Tofu fallback.
- **ironrdp-async fact proven:** X.224 confirm reads can over-read into TLS bytes (server pipelining) — `into_inner_no_leftover` debug-asserts; session.rs now carries the leftover into `TokioFramed::new_with_leftover` after `mark_as_upgraded` (real-world fix, hit by the test's rustls server).
- **bridge.rs:** 8 `#[cfg(target_os = "android")]` exports `Java_dev_remotestudio_core_Core_rdp*` (Connect/Frame/Size/Pointer/Key/Cut/Close/Sessions) — same shapes as the VNC set (RGBA jbyteArray direct, JSON size `{"w":N,"h":M}`, error throws tagged `[Code] message`).
- **Kotlin:** `Core.kt` 8 externs; new `RdpViewer.kt` (VncViewer shell: Bitmap/pinch/pan/direct+trackpad; keys by ANDROID keycode table — NAMED map mirrors KeyEvent.KEYCODE_* constants; single chars and text go through `rdpCut` Unicode path, never keysym guessing); `MainActivity.kt` `Screen.Rdp` route + `ProfilesScreen(p.protocol == "rdp")` dispatch + `RdpScreen` composable (100 ms frame pump, direct tap, key row).
- **Test design (no fake RDP server, rdp-spec gate):** host tests prove what is provable without Windows — manager dispatch honesty (unknown profile/session → NotFound; refused dial → manager `ConnectionLost` wrapper + verbatim `tcp transport:` in `last_attempt_error`; ssh profile NEVER reaches the rdp engine), TOFU first-sighting END-TO-END against a REAL rustls TLS server (reads the X.224 request, answers a codec-encoded HYBRID `ConnectionConfirm`, upgrades TLS with a self-signed cert → client rejects → unconfirmed row persisted with the exact SPKI fingerprint), unmapped keycodes → 0 ops.

**Evidence:** `cargo test -p remote-studio-core --test rdp_service` 3/3 green; `-p remote-studio-core` 12 passed / 0 failed; `-p rdp-engine` 31/31 (P5-02 facts intact); fmt clean, clippy `-p remote-studio-core` + `-p rdp-engine` `-D warnings` exit 0. NDK release build + assembleDebug green; APK verified `nm -D`: **44 `Core_` JNI symbols, 8 `Core_rdp`** (was 36); `RdpViewer` present in classes3/classes4 dex.

## A-24 — 2026-11-27 — P5-02: compositor (ActiveStage wrapper) + Android keycode→XT scancode input

**compositor.rs** (`SessionStage`, 692 lines): thin wrapper over IronRDP `ActiveStage + DecodedImage` — one source of truth for the framebuffer, no second compositor. Built from `ConnectionResult` BY VALUE (`StaticChannelSet` is not `Clone`; connector hands the result over once). Surface: `process_frame` (fast-path), `process_slow_path` (X.224), `process_input` (ops → `ironrdp_input::Database` → `ActiveStage::process_fastpath_input`, software pointer repaint included), `encode_raw_events` (no-Database raw batch), `frame_rgba/frame_size/stride/rect_rgba/damage_regions/mouse_position`, `take_bitmap_recovery_request`, `frames_from` (filters `ResponseFrame` outputs), `session_error` mapping (Pdu/Encode/Decode→ProtocolViolation; FastPathBulkDecompression/InvalidBitmapSourceLength→ConnectFailed; `#[non_exhaustive]` catch-all→ConnectFailed; messages verbatim `rdp: `).

**input.rs** (~700 lines): `scancode_for_keycode(Android keycode) -> Option<u16>` — explicit XT table verified against NDK `keycodes.h` + JetBrains AndroidKeyCodes.kt. Letters are NOT contiguous in XT (Q..P=0x10..0x1D, A..L=0x1E..0x26, Z..M=0x2C..0x32 — the arithmetic-contiguous draft was wrong). Extended keys 0xE000-form (F11=0xE057, SYSRQ=0xE037, CTRL_R=0xE01D, numpad ÷/Enter=0xE035/0xE01C…). `operations_for_key` → press/release operations; unmapped keycodes (HOME=3, POWER, STAR/POUND/AT, SEARCH, FUNCTION…) → None honestly. Unicode path for IME text: `UnicodeKeyPressed/Released(char)` (UTF-16 code units on the wire, ironrdp-input lib.rs:324-348) — consumed by the P5-03 bridge.

**IronRDP facts proven by tests (compile-time verified, do NOT re-research):** `ActiveStage::process` CLEARS `damage_regions` then pushes only `UpdateKind::Region`; fast-path bitmap updates DO yield a Region (fast_path.rs process_bitmap_update unions applied rectangles) and always exactly one `ResponseFrame` (the WriteBuf) per frame. `bitmap_destination` requires the PDU rectangle dims to EQUAL the declared width/height (a shrunken rect with stale w/h is dropped → recovery request). `Database::apply`: KeyReleased on a fresh Database emits NOTHING (release-only round-trip must press first); `WheelRotations` emits `MouseEvent` (NOT MouseEventEx) with VERTICAL/HORIZONTAL|WHEEL_NEGATIVE + clamped units; `FastPathInput::new` enforces 1..=255 events. 16 bpp quantization: r/b `(c*527+23)>>6`, g `(c*259+33)>>6` — test values [0,4,33] / [8,0,33] not the raw wire bytes. RDP6 planar 32bpp: wire rows are BOTTOM-UP before `BitmapStreamEncoder`; the PDU MUST carry `BITMAP_COMPRESSION|NO_BITMAP_COMPRESSION_HDR` (no CompressedDataHeader on planar streams — Windows behavior); the decoder preserves row order and `apply_rgb24(flip=true)` reverses into the top-down framebuffer.

**Tests:** 31 rdp-engine tests (19 compositor + 12 P5-01) — framebuffer init to desktop size, pixel-exact 24/32 bpp (bottom-up orientation proven), 16 bpp quantized values, RLE 16 bpp, RDP6 planar 32 bpp, out-of-bounds → drop + recovery request (not fatal), truncated source → recovery request, decode error → ProtocolViolation, damage/rect_rgba slice agreement (raw `data_for_rect` slice = first-row width + (h-1)×stride, NOT packed), input through Database to wire (MOVE+DOWN batch = 1 frame 2 events; Q scancode 0x10 tail bytes 0x00,0x10; extended CTRL_R = header 0x02 + 0x1D), letter/modifier/extended/unmapped tables, wire round-trip incl. batch + wheel + sync flags (CAPS and all-4).

**Gates:** fmt clean; clippy `-D warnings` exit 0; `cargo test --workspace` **287 passed / 0 failed** (49 test binaries, all result lines ok; 256 pre-P5-01 + 12 rdp-engine P5-01 + 19 compositor). Total grew 268→287 (+19).

## A-27 — 2026-12-02 — Phase 10: release v0.10.0 (keystore via GitHub Secrets, CI release job, checklist executed)

**P10-01/P10-02:** PKCS12 keystore generated locally (`keytool -genkeypair`, RSA 2048, validity 10950 d, CN=Remote Studio); random 32-char password (also key password); local creds in git-ignored `apps/android/keystore.properties`; new `apps/android/.gitignore` blocks `*.keystore`/`*.jks`/`keystore.properties`. Four GitHub Secrets set via `gh secret set`: ANDROID_KEYSTORE_BASE64 / ANDROID_KEYSTORE_PASSWORD / ANDROID_KEY_ALIAS / ANDROID_KEY_PASSWORD — secret material never touches the repo. Gradle `signingConfigs.release` resolution: all-4 env vars → decode base64 into gradle root + sign (CI); else keystore.properties (local); else unsigned fallback; partial env = configuration failure by design. `gradlew signingReport`: Variant release → Store=apps/android/remote-studio-release.keystore, cert SHA-256 `68:04:E2:6D:0D:80:61:DB:5A:12:62:E4:36:21:45:C7:F5:09:93:7B:CE:55:37:D4:D9:6F:0D:4E:D7:AD:BC:09`. versionName 0.1.0→0.10.0. Commit `ab0d5a2`.

**P10-03:** release job appended to build-android.yml (checkout→java→licenses→rust with android targets→rust-cache→gradle→cargo-ndk release→assembleRelease with 4 secret envs→apksigner verify→upload-artifact `remote-studio-release`). YAML validated locally. Run 46864062340 GREEN (release 8m34s, build 8m33s). CI log verify output: Signer #1 certificate DN CN=Remote Studio, SHA-256 digest 6804e26d0d8061db5a1262e4362145c7f509937bce5537d4d96f0d4ed7adbc09 (= keystore cert). Artifact downloaded locally (40,674,283 B) and re-verified with local apksigner + aapt2: same cert, `versionCode='1' versionName='0.10.0' minSdkVersion:'26' targetSdkVersion:'36'`, lib/arm64-v8a + lib/x86_64 libremote_studio_core.so inside. Workspace suite on CI: 431 passed / 0 failed (3 perf tests #[ignore]d). Commit `2e80473`.

**P10-04:** checklist executed item-by-item with evidence (release-checklist.md rewritten with 10/10 checked + proof lines); release-report.md authored (deliverable table, perf baseline, evidence map, open items); license-report.md generated offline via cargo metadata traversal — 438 transitive packages, distribution MIT 270 / Apache-2.0 103 / Unicode-3.0 18 / MIT|Apache 16 / …, 0 missing SPDX after fixing 3 crates (monitor-engine, telnet-engine: added `license.workspace = true`; remote-studio-core: explicit `license = "Apache-2.0"`); security-test-plan re-audited row-by-row (DONE: vault T2/T7/T8/T14, TOFU T3, TLS T4, import-gate T9, automation-gate T13, auto-lock T1 engine; PARTIAL/NOT-IMPLEMENTED recorded honestly: dedicated redaction scan test — mitigation exists via secrecy::SecretBox, audit-log trail, proptest/fuzz harness); FEATURE-MATRIX rows 16–19 corrected PLANNED→TESTED (Phase 3 evidence was sitting there all along), row 51 → DONE. Commit `062c150`.

**M36 (Phase 9 remainder):** perf harness re-run at release head 1453f28 (release, --test-threads=1): runtime.init cold p50 118.6 ms / p95 154.6 ms (M33: 115.2 — noise), ssh dial+auth p50 106.3 / p95 107.8 ms (M32–M33: 121/102), RSS 4540 → +3936 → +2628 KiB. No regression → no optimization; WAL tuning win already banked (M33/D-051).

**M39 close-out:** PROJECT-STATUS phase table row 10 DONE + Next-milestone rewritten; CHANGELOG entry; known-limitations refreshed (no-device, no-Windows-host, no-serial-hardware, redaction-test/audit-trail/proptest gaps explicit). Gates local: cargo fmt --all --check clean; cargo clippy --workspace --all-targets -D warnings clean; cargo check --workspace green after manifest edits.
