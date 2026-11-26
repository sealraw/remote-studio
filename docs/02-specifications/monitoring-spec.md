# Monitoring Spec — Remote Studio (Phase 7 target)

Status: PLANNED.

## Principle (spec §11, binding)
Metrics come only from authorized connections. Each metric carries a provenance class: **Measured** (parsed from actual command output), **Estimated** (derived, e.g. rate deltas), **Unavailable** (command missing/failed), **Stale** (last good age exceeds threshold). UI must render the class; fabricated values are forbidden.

## Collectors (Linux, over SSH channel)
- Single composite command per poll (minimize round-trips), structured parsing with tolerances:
  - CPU: `/proc/stat` deltas (per-core + aggregate)
  - Memory/Swap: `/proc/meminfo`
  - Load/uptime: `/proc/loadavg`, `uptime`
  - Disk: `df -P -k` (parsing tolerance for odd device names)
  - Network: `/proc/net/dev` deltas (per-iface)
  - Processes: `ps` with explicit format (`ps -eo pid,ppid,user,pcpu,pmem,comm`) on demand
  - OS info: `/etc/os-release`, `uname -r`
- Polling: configurable interval (default 5s), pause when UI hidden (battery-aware), jitter to avoid thundering herd across servers.
- Windows (optional, Phase 7 decision): only via a verified mechanism; otherwise Unavailable — never guessed.

## Alerts (Phase 7)
Threshold rules (CPU/RAM/disk/network) evaluated per poll; alert events through app-events → notifications; per-server preferences (settings §14.12); hysteresis to avoid flapping (two consecutive breaches).

## Testing
Parser unit tests against recorded real outputs of BusyBox/procps/GNU variants (fixtures collected from real systems — no invented formats); staleness/unavailable classification tests; back-to-back poll suppression tests.
