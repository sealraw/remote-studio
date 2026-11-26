# Migration Plan — Remote Studio

## Framework (app-db, P1-02)
- Embedded SQL migrations, ordered by version; applied in a transaction per migration; `schema_migrations` records version+name+time.
- Startup: open DB → integrity check → apply pending migrations → foreign_key_check (test builds only).
- A failed migration aborts startup with a typed error (no half-applied schema — transactional DDL).

## Test protocol
- Every migration ships with: forward test (fresh DB), upgrade test (previous-version fixture DB), and a data-preservation assertion.
- Fixture DBs are created by running prior migrations, then mutated with representative rows, then upgraded.

## Rollback strategy
Forward-only by policy. Recovery = restore from backup (settings §14.13: automatic backups + manual restore, encrypted export). Rationale: reverse migrations silently destroy newer-schema data.

## Schedule
- v1: Phase 1 baseline (tables in database-design.md).
- v2+: authored at each phase that owns new tables (e.g. Phase 3 adds transfer history; Phase 7 adds automation_jobs, notification_rules).
- Each addition updates schema-reference.md in the same commit.
