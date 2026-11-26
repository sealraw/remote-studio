# Automation Spec — Remote Studio (Phase 7 target)

Status: PLANNED.

## Model
- Snippet: named command/script template with variables (`${var}`), tags, per-snippet dangerous flag.
- Task: snippet(s) + target set (single server / multi-select / group) + execution mode (sequential | bounded parallel) + timeout + retry policy + approval requirement.
- Scheduler: local scheduled runs (persisted in DB; missed-run policy documented); no server-side cron assumption.

## Safety rules (spec §13, binding)
- Dangerous operations (flagged commands, patterns like rm/dd/mkfs as configurable heuristics + explicit user marking) require explicit confirmation per execution.
- No silent privileged destructive commands: sudo paths require interactive password flow (vault prompt), never injected silently.
- Downloaded scripts are never auto-executed.
- Output capture bounded (truncate with marker, never unbounded memory).

## Execution
- Multi-server: per-target results (exit code, duration, captured output), aggregate status; controlled parallel limit (settings).
- History: DB retention (settings), searchable; export as text.

## Testing
- Variable substitution tests (incl. injection attempts surfaced as errors); timeout kill path (against local sshd `sleep`); retry policy; parallel bounds; confirmation gate enforcement (execution blocked without approval event).
