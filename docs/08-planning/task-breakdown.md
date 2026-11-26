# Task Breakdown — Remote Studio

Authoritative per-phase task lists with IDs/status live in IMPLEMENTATION-PLAN.md (P0-x, P1-x, P2-x…). This file maps tasks → code units → tests for the current phase.

## Phase 1 mapping
| Task | Code units | Tests |
|---|---|---|
| P1-01 | workspace root; `crates/app-errors`; `crates/app-events` | unit: bus ordering/lag/capacity/filter; fmt+clippy gates |
| P1-02 | `crates/app-db` (migrations, repos); `crates/settings-engine` | migration v1→v2, repo round-trips, precedence, hook enforcement |
| P1-03 | `crates/credential-vault` | crypto acceptance list (credential-vault.md) |
| P1-04 | `crates/connection-manager` | state machine table-test, registry concurrency, loopback engine |
| P1-05 | `apps/android`, `crates/remote-studio-core` | cargo-ndk builds; gradle assembleDebug; bridge smoke via unit (host-side JVM test where feasible) |
| P1-06 | control files/docs sync | verification-report entry |

Further phases get their mapping rows when entered.
