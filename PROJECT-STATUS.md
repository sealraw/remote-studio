# PROJECT-STATUS — Remote Studio

_Last updated: 2026-11-26. This file is synchronized with actual repository state; statuses without evidence are marked accordingly._

## Overall

| Phase | Status |
|---|---|
| 0 — Discovery & Architecture | DONE (control files + full docs tree, evidence in AGENT-LOG A-01…A-03) |
| 1 — Foundation | IN PROGRESS (P1-01 DONE, P1-02 DONE; P1-03…P1-06 next) |
| 2 — SSH | PLANNED |
| 3 — SFTP | PLANNED |
| 4 — VNC | PLANNED |
| 5 — RDP | PLANNED (evaluation-gated, D-005) |
| 6 — Network tools | PLANNED |
| 7 — Monitoring & Automation | PLANNED |
| 8 — Advanced Settings | PLANNED |
| 9 — Optimization | PLANNED |
| 10 — Release | PLANNED |

**Current milestone: M2 — Phase 1 foundation.** Done: P1-01…P1-03. Next: P1-04 connection-manager → P1-05 android shell + bridge → P1-06 close-out.

## Completed modules
| Module | Evidence |
|---|---|
| app-errors 0.1 (P1-01) | commit f56de06; 3 tests |
| app-events 0.1 (P1-01) | commit f56de06; 7 tests (bus, lag, filter) |
| app-db 0.1 (P1-02) | 16 tests: migrations+rollback, FK enforcement, cascade, repos |
| settings-engine 0.1 (P1-02) | 19 tests: precedence, scope permission, validation, events, restart persistence |
| credential-vault 0.1 (P1-03) | 23 tests: round-trip, tamper×3, swap-attack AAD, raw-DB plaintext scan, re-wrap, zeroize probe |
| connection-manager 0.1 (P1-04) | 33 tests: profiles (HostSpec/DNS/IPv4), lifecycle incl. illegal-transition rejection, policy backoff+jitter, registry limits/concurrency, engine dispatch, store round-trip, manager end-to-end over file-backed DB |

## In-progress modules
None.

## Blocked modules
| Item | Blocker | Workaround / status |
|---|---|---|
| Android runtime verification (emulator/device) | No Android device or emulator available in environment | APK build + Rust cross-compile verification achievable; runtime tests deferred and documented. All independent work continues. |
| Real RDP server tests | No Windows host | IronRDP evaluation is compile/protocol-level until a Windows target is available. Documented in FEATURE-MATRIX. |
| Real VNC server tests | No VNC server available locally | A minimal **real** RFB test server will be implemented as a test fixture (serving a genuine framebuffer) when Phase 4 starts — it is a protocol peer, not a mock of our client code. |

## Failed tests
None (101/101 passing after P1-04).

## Known defects
None known.

## Next milestone
M4 — P1-05 android application shell + JNI bridge (`apps/android`, `remote-studio-core` cdylib), then P1-06 Phase-1 close-out.
