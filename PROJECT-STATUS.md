# PROJECT-STATUS — Remote Studio

_Last updated: 2026-11-29. This file is synchronized with actual repository state; statuses without evidence are marked accordingly._

## Overall

| Phase | Status |
|---|---|
| 0 — Discovery & Architecture | DONE (control files + full docs tree, evidence in AGENT-LOG A-01…A-03) |
| 1 — Foundation | DONE (P1-01…P1-06 complete; verification-report in docs/09-release) |
| 2 — SSH | **DONE** (P2-01…P2-06) |
| 3 — SFTP | **DONE** (P3-01…P3-05) |
| 4 — VNC | **DONE** (P4-01…P4-05) |
| 6 — Network tools + telnet + monitoring parsers | **DONE** (P6-01 extended forwarding; P6-02 tunnel-manager; P6-03 net-diagnostics; P6-04 telnet-engine + serial D-038 deferred→P7; P6-05 monitor-engine §11 parsers 11/11 — wiring P7) |
| 7 — Monitoring & Automation | PLANNED |
| 8 — Advanced Settings | PLANNED |
| 9 — Optimization | PLANNED |
| 10 — Release | PLANNED |

**Phase 1 complete (P1-01…P1-06).** Highlights: remote-studio-core cdylib + 8 JNI exports (`nm -D` verified, arm64-v8a/x86_64), apps/android Kotlin Compose shell, debug APK 15.0 MB with both native ABIs, vault salt-persistence fix (D-015). On-device runtime remains the only unverified axis (no device).
**Phase 2 complete (P2-01…P2-06): every ssh-spec §35 evidence item now proven against the real sshd fixture — password/key/kbd-interactive auth, wrong-password, host-key mismatch, explicit-confirm TOFU, PTY resize, shell exec + exit code, keepalive under idle, local-forward smoke.** ssh-engine over russh 0.65 registered in EngineRegistry; real local sshd integration (D-011/D-016); ssh-auth complete (profile username via migration 0003 D-017, real russh agent + keyboard-interactive paths, key management with vault round-trip); ssh-terminal complete (PTY sessions, ANSI/UTF-8 renderer); terminal UI over the bridge complete (TerminalService with owned tokio runtime, JNI surface fixed `CoreCore`→`Core` — the old exports could never bind on device — Kotlin vault/profile/terminal screens with session tabs). P2-05 closed the P2-01 security gap: explicit-confirm TOFU (first sighting stored unconfirmed, connect pends with fingerprint, UI trust prompt, confirm-then-reconnect per D-021), KnownHostsService + bridge knownHosts/Confirm/Forget + Kotlin trust dialog & management screen. 148/148 tests green; fmt + clippy clean; gradle assembleDebug green. Next: Phase 3 SFTP (sftp-spec: sftp-engine + file-manager + transfer-engine).

## Completed modules
| Module | Evidence |
|---|---|
| app-errors 0.1 (P1-01) | commit f56de06; 3 tests |
| app-events 0.1 (P1-01) | commit f56de06; 7 tests (bus, lag, filter) |
| app-db 0.1 (P1-02) | 16 tests: migrations+rollback, FK enforcement, cascade, repos |
| settings-engine 0.1 (P1-02) | 19 tests: precedence, scope permission, validation, events, restart persistence |
| credential-vault 0.1 (P1-03) | 23 tests: round-trip, tamper×3, swap-attack AAD, raw-DB plaintext scan, re-wrap, zeroize probe |
| connection-manager 0.1 (P1-04) | 33 tests: profiles (HostSpec/DNS/IPv4), lifecycle incl. illegal-transition rejection, policy backoff+jitter, registry limits/concurrency, engine dispatch, store round-trip, manager end-to-end over file-backed DB |
| ssh-engine 0.1 (P2-01) | 3 hostkey unit + 6 sshd integration tests: real password auth + TOFU record, wrong password → AuthFailed, changed key → HostKeyRejected, strict pin reject, dial refused → ConnectFailed (AGENT-LOG A-09) |
| ssh-engine P2-02 ssh-auth | 10 sshd integration tests (new: pubkey e2e, keyboard-interactive e2e via PAM, agent honest-failure, wrong-username) + 9 keys unit tests (gen/import/export/encrypted PEM/vault round-trip incl. ssh-keygen cross-check); profile username migration 0003 (AGENT-LOG A-10) |
| terminal-renderer 0.1 (P2-03) | 15 unit tests: SGR 16/256/RGB, cursor ops, ED/EL/ICH/DCH/ECH/IL/DL, C0, wrap, scrollback, resize, UTF-8, split-chunk Emulator (AGENT-LOG A-11) |
| ssh-terminal 0.1 (P2-03) | 3 tests vs real sshd: PTY echo e2e (`echo rs-pty-$((2+3))` → rendered "rs-pty-5"), window_change resize e2e, PtySize default (AGENT-LOG A-11) |
| remote-studio-core TerminalService + bridge (P2-04) | 3 host tests vs real sshd (echo round-trip through the service `echo svc-$((6*7))` → "svc-42", resize 120x40, honest NotFound failures); 9 new JNI exports; packaged-APK .so: 17 correct `Core` exports, 0 `CoreCore` (AGENT-LOG A-12) |
| Known-hosts trust flow (P2-05) | hostkey unit `tofu_pends_then_confirms_then_accepts`; sshd integration proves pend→confirm→reconnect vs the real server (row `confirmed_at: None` → `Connected` → `Some`); changed-key reject kept; terminal/PTY tests updated for pend flow; .so has 20 `Core_` exports incl. 3 knownHost* (AGENT-LOG A-13) |
| P2-06 polish (exec/exit, keepalive, forward, history) | host tests vs real sshd: echo→Exited(0)+"rs-exec-42" rendered, `exit 7`→Exited(7); keepalive idle >3 s stays alive; HTTP GET round-trips through a `direct-tcpip` forward to an in-test server; manager history rows asserted (started/finished/absent-on-fail) (AGENT-LOG A-14) |
| P3-01 sftp-engine | fresh dial (`dial_for_profile`) + sftp subsystem + SftpSession; TOFU pend→confirm→handshake; byte-exact round-trip; typed PermissionDenied via real /root/.bash_history (AGENT-LOG A-15, cf9bf5c) |
| P3-02 file-manager | list (hidden/dirs-first/symlink target/perms/mtime), mkdir/rename/move, streamed copy byte-exact, count-gated recursive delete (mismatch→ResourceLimit), chmod round-trip, honest chown refusal, traversal refused (833683f) |
| P3-03 transfer-engine | bounded queue (cap observed), progress events live, cancel mid-transfer, real partial resume byte-exact, shrunken remote → conflict surfaced, overwrite policies, checksum → NotImplemented (f41e94e) |
| P3-04 editor flow | download-temp + recorded meta, real mid-edit conflict detected by re-stat, save = temp+rename (remove+rename fallback, D-023), post-verify size + perms restored 0604, cancel leaves remote intact (60f30b5) |
| P3-05 bridge + settings | transfer.concurrency/overwrite.confirm in builtin_defs; 8 JNI exports verified in APK (28 Core_/0 CoreCore), Kotlin Entry/sftpEntries/sftpTransfer; gradle assembleDebug green (2599926) |

## In-progress modules
Phase 5 (RDP) — entry gate PASSED (D-027); P5-01 rdp-engine next.


## Blocked modules
| Item | Blocker | Workaround / status |
|---|---|---|
| Android runtime verification (emulator/device) | No Android device or emulator available in environment | APK build + Rust cross-compile verification achievable; runtime tests deferred and documented. All independent work continues. |
| Real RDP server tests | No Windows host | IronRDP evaluation is compile/protocol-level until a Windows target is available. Documented in FEATURE-MATRIX. |
| Real VNC server tests | No VNC server available locally | A minimal **real** RFB test server will be implemented as a test fixture (serving a genuine framebuffer) when Phase 4 starts — it is a protocol peer, not a mock of our client code. |

## Failed tests
None (287/287 passing after P5-02: 256 + 12 rdp-engine P5-01 + 19 compositor).

## Known defects
None known. (P1-05 found+fixed the vault salt-persistence bug, D-015.)


## Next milestone
**Phase 6 close-out DONE** (M20): P6-01 forwarding, P6-02 tunnel-manager, P6-03 net-diagnostics, P6-04 telnet + serial D-038, P6-05 monitor-engine. Next: Phase 7 (monitoring SSH-channel wiring + JNI/Kotlin sparkline, automation engine, notifications) per IMPLEMENTATION-PLAN; serial console D-038 facts pinned for P7 entry.

M12 — P5-02 framebuffer + input **DONE**: `SessionStage` (ActiveStage+DecodedImage wrapper) fast/slow-path compositor + real `ironrdp_input::Database` input + Android-keycode→XT table + Unicode IME path; 19 compositor tests pixel-exact (24/32/16 bpp, RLE, RDP6 planar), recovery-request paths, wire batches; workspace 287 passed (A-24).

M13 — P5-03 bridge + Kotlin RdpViewer **DONE**: `RdpService` dispatch (engine registry, D-019/D-029), `RdpTofuStore` over known_hosts (rdp-tls-spki, unconfirmed first sighting + explicit-confirm reconnect, D-031), 8 JNI exports rdpConnect/Frame/Size/Pointer/Key/Cut/Close/Sessions (APK nm 44 `Core_`, 8 `Core_rdp`), Kotlin `RdpViewer` + `RdpScreen` route (Android keycodes D-030, Unicode text path); host tests 3/3 (dispatch honesty, TOFU end-to-end vs real rustls TLS server, unmapped keycodes) (A-25).

M14 — Phase 5 close-out **NEXT**: real Windows host integration evidence remains the recorded blocker (capability matrix Unverified); P5-04 cliprdr text exchange DONE at codec level (8 engine tests, D-032); remaining scope: Phase 6 (network tools) planning per IMPLEMENTATION-PLAN.

M15 — P6-01 extended forwarding **DONE**: `ssh_engine::forward::open_dynamic_forward` (RFC 1928 SOCKS5: NO_AUTH + CONNECT only, BIND/UDP → 0x07, bad version closes, ATYP v4/domain/v6), `open_remote_forward` (fresh dial with `forwarded-tcpip` queue armed → real `tcpip_forward`; `RemoteForward::stop` sends real `cancel_tcpip_forward`; `spawn_pump` dials fresh local TCP per accepted channel), `jump::connect_via_chain` (hop N+1 via `channel_open_direct_tcpip` + `connect_stream`, per-hop D-021 TOFU, D-033/D-034); sshd suite 4/4 (sshd_integration 12/12 unchanged) (A-26).
M16 — P6-02 tunnel-manager **DONE**: new crate `crates/tunnel-manager` (lifecycle only; all SQL in app-db per repo convention) — `TunnelManager` over `TunnelRulesRepo` (migration 0004 `tunnel_rules`), `open_for_handle` consumes the engine's parked SSH session for local/dynamic rules (first enabled rule takes the by-value russh `Handle`, autosaves engine-reported bind port when rule stored `bind_port = 0`), `open_remote_for_profile` fresh-dials remote `-R` rules (D-033) with pump only when target host+port set, `close_all` idempotent via shared `Arc<ForwardCell>`; runtime wiring `Runtime::tunnels()`; 5 JNI exports `tunnelRules/RuleSave/RuleDelete/Open/CloseAll` (nm-verified 5 `Core_tunnel*` per ABI, arm64+armv7 packaged); Kotlin `TunnelsScreen` (rule list, add/edit with kind selector local/remote/dynamic + bind/target fields + enable switch, delete, Open now → bound-port list, Close all) + `Screen.Tunnels` route; tunnel-manager tests 5/5 vs real sshd fixture (CRUD persistence incl. migration, autosave-on-open, listener echo round-trip through the tunnel, failed connect leaves rule unresolved) (A-27).

M17 — P6-03 net-diagnostics **DONE**: new crate `crates/net-diagnostics` — ICMP ping/traceroute over an unprivileged DGRAM ICMP socket (kernel-assigned id via `bind(0)+getsockname`, NOT pid; honest `PermissionDenied` without `ping_group_range`, NO raw-socket/binary fallback; e2e-verified live with widened sysctl, restored after), mDNS/DNS-SD querier (RFC 6762/6763, PTR owner-name semantics, bind-5353-with-ephemeral-fallback), bounded TCP port scan (MAX_PORTS=1024/MAX_CONCURRENCY=64, full ascending result incl. closed, IANA service guess), DNS via system resolver (reverse = `getnameinfo(NI_NAMEREQD)`; ABI-split glibc socklen_t vs bionic size_t), TLS inspect (rustls `Strict`+PEM roots vs `TrustFirst` TOFU `verified:false`, SHA-256 SPKI fingerprint via self-contained FIPS 180-4 + own ASN.1 cert parser); 33/33 host tests. Wiring: `runtime::net_diag` re-export module + `net_rt()`/`tunnel_spawn_blocking` in bridge (D-019 static-runtime pattern), 6 JNI exports `netPing/Trace/Mdns/Scan/Dns/Tls` (nm-verified in both ABI `.so`), Kotlin `Core` externs ×6 + `DiagnosticsScreen` (Home route) — Ping/Trace/DNS/mDNS/Scan1-1024/TLS buttons, `org.json` rendering; `assembleDebug` clean (A-28, D-036/D-037).

M18 — P6-04 telnet + serial decision **DONE**: new crate `crates/telnet-engine` — honest RFC 854/855 NVT client (pure `NvtParser` FSM: `IAC IAC`→literal 0xFF both directions, explicit reply to every DO/WILL — WONT/DONT default, DO for SGA(3)/NAWS(31)/TTYPE(24), remote ECHO refused; SB…SE buffered whole, unterminated SB never leaks), `NvtSession` pump task (select loop, wire-escaped `Input`, `Resize`→NAWS with real size + 0xFF-doubled bytes, `Close`, `NvtEvent::{Data,Closed}`, renderer reuse via `terminal-renderer::Screen::text_lines`), typed `ConnectFailed` on refused dial; 6 wire tests vs REAL busybox `telnetd -l /bin/sh` fixture (echo roundtrip, `cat -A` proves doubled-IAC→one 0xFF at the peer) + hand-driven RFC 854 peers (reply bytes, NAWS subneg bytes, EOF). Serial: D-038 — deferred to Phase 7 with probed bionic facts pinned (`openpty` absent; `posix_openpt` chain links aarch64-linux-android; host `/dev/ttyS0` honest EACCES, no USB-serial hw). (A-29, D-038).

M19 — P6-05 monitor-engine **DONE**: new crate `crates/monitor-engine` — monitoring-spec §11 binding principle as types: `Provenance` 4-class enum (Measured/Estimated/Unavailable/Stale, UI-renderable `tag()`), every metric `Classified<T>`; parsers — `/proc/stat` (aggregate `cpu` + per-core `cpuN`, name validated vs `cpufreq` noise; `usage_percent_vs` delta → Estimated, clamp 0–100, backwards/identical → 0.0), `/proc/meminfo` (KiB semantics; MemAvailable absent on old kernels → honest 0 + `used = total-(free+buffers+cached)` fallback, never fabricated), `/proc/loadavg` (GNU full form + BusyBox truncated; garbage → None = Unavailable), `uptime` (days/H:MM/H:MM:SS, mixed forms), `df -P -k` (right-anchored on the `%` column — space-laden device names AND mount paths survive; exact-6-column GNU rows parse; header/garbage → empty), `/proc/net/dev` (per-iface counters, 2-char padding trimmed; `rate_vs` → Estimated, counter reset clamps to 0.0), `ps -eo pid,ppid,user,pcpu,pmem,comm` (split_whitespace — GNU multi-space alignment; comm = joined token tail, spaces survive; per-row failure skips the row), `/etc/os-release` (quotes stripped), `uname -r`; `Snapshot::classify(age, stale_after)` flips ALL metrics to Stale retaining last-good values, Unavailable survives; `Poller` back-to-back suppression (min_interval caches result incl. errors — one round trip per interval); `composite_command` = single shell line with `RS-MON-BEGIN/END:<k>` markers + `split_composite`; 11 tests vs RECORDED REAL outputs (fixtures from live host: procps/GNU/BusyBox — spec forbids invented formats); SSH-channel wiring + JNI/Kotlin sparkline = Phase 7 (spec is PLANNED; consistent with M18 telnet crate-only scope). Gates: workspace 62× ok EXIT=0, clippy -D warnings clean, fmt clean.

