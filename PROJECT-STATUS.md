# PROJECT-STATUS — Remote Studio

_Last updated: 2026-11-26. This file is synchronized with actual repository state; statuses without evidence are marked accordingly._

## Overall

| Phase | Status |
|---|---|
| 0 — Discovery & Architecture | IN PROGRESS (control files + architecture docs written; feasibility evidence captured) |
| 1 — Foundation | NOT STARTED → begins immediately after Phase 0 commit |
| 2 — SSH | PLANNED |
| 3 — SFTP | PLANNED |
| 4 — VNC | PLANNED |
| 5 — RDP | PLANNED (evaluation-gated, D-005) |
| 6 — Network tools | PLANNED |
| 7 — Monitoring & Automation | PLANNED |
| 8 — Advanced Settings | PLANNED |
| 9 — Optimization | PLANNED |
| 10 — Release | PLANNED |

## Current milestone
**M1 — Phase 0 close-out + workspace foundation (app-errors, app-events).**

## Completed modules
None yet (repository initialized; docs created).

## In-progress modules
- Project documentation (Phase 0 deliverables).

## Blocked modules
| Item | Blocker | Workaround / status |
|---|---|---|
| Android runtime verification (emulator/device) | No Android device or emulator available in environment | APK build + Rust cross-compile verification achievable; runtime tests deferred and documented. All independent work continues. |
| Real RDP server tests | No Windows host | IronRDP evaluation is compile/protocol-level until a Windows target is available. Documented in FEATURE-MATRIX. |
| Real VNC server tests | No VNC server available locally | A minimal **real** RFB test server will be implemented as a test fixture (serving a genuine framebuffer) when Phase 4 starts — it is a protocol peer, not a mock of our client code. |

## Failed tests
None (no tests executed yet — none written yet).

## Known defects
None known.

## Next milestone
M2 — settings-engine + app-db (SQLite, migrations, precedence), then credential-vault.
