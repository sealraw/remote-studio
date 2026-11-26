# Settings Catalog — initial registry (P1-02 seeds; grows per phase)


Only settings with a real application hook are listed (rule: no decorative settings). Status column reflects implementation.
Implemented in `settings-engine` test registry so far: `terminal.font.size` (Int 8..48, global+server, Immediate), `general.theme` (Enum, global, Immediate), `ssh.keepalive_interval_s` (Int 0..3600, all scopes, NewConnection). Full catalog lands with its consumers (P1-04+); every added definition must carry a real application hook and a test.

| Id | Type | Default | Scope tiers | Applies to | Status |
|---|---|---|---|---|---|
| general.theme | Enum(system\|light\|dark) | system | global | UI theme | PLANNED (UI Phase 1 shell) |
| general.ui.density | Enum(comfortable\|compact\|spacious) | comfortable | global | UI | PLANNED |
| connections.connect_timeout_ms | Int[1000..120000] | 15000 | all | connect ops | PLANNED |
| connections.handshake_timeout_ms | Int[1000..120000] | 20000 | all | handshakes | PLANNED |
| connections.read_timeout_ms | Int[0..3600000] (0=none) | 0 | all | engines | PLANNED |
| connections.keepalive_interval_s | Int[0..3600] (0=off) | 30 | all | engines | PLANNED |
| connections.reconnect.enabled | Bool | true | all | connection-manager | PLANNED |
| connections.reconnect.max_attempts | Int[0..20] | 5 | all | connection-manager | PLANNED |
| connections.reconnect.backoff_base_ms | Int[100..60000] | 1000 | all | connection-manager | PLANNED |
| connections.reconnect.backoff_max_ms | Int[1000..600000] | 30000 | all | connection-manager | PLANNED |
| network.ip_preference | Enum(any\|v4\|v6) | any | all | transports | PLANNED |
| network.proxy.mode | Enum(none\|http\|socks4\|socks5) | none | all+server | transports (new conns + explicit reconfigure) | PLANNED |
| network.metered_policy | Enum(allow\|wifi_only) | allow | global | new connections | PLANNED |
| ssh.host_key.policy | Enum(tofu_confirm\|strict_known) | tofu_confirm | proto+server | ssh-engine | PLANNED |
| ssh.keepalive_interval_s | Int | inherits connections.* | proto+server | ssh-engine | PLANNED |
| ssh.compression | Bool | false | proto+server | ssh-engine | PLANNED |
| terminal.font.size | Int[8..48] | 14 | global+server | terminal renderer (immediate) | PLANNED |
| terminal.scrollback_lines | Int[100..100000] | 10000 | global | terminal renderer | PLANNED |
| terminal.bell | Enum(none\|vibrate\|sound) | none | global | terminal UI | PLANNED |
| security.clipboard.auto_clear_s | Int[0..3600] | 0 (off) | global | clipboard engine | PLANNED |
| security.lock.auto_lock_s | Int[0..86400] | 300 | global | app lock | PLANNED |
| vault.auto_lock_on_background | Bool | true | global | vault lifecycle | PLANNED |
| logging.level | Enum(error\|warn\|info\|debug\|trace) | info | global | diagnostics | PLANNED |
| monitoring.poll_interval_s | Int[2..600] | 5 | proto+server | monitor collector | PLANNED |
| transfers.parallel_limit | Int[1..8] | 3 | global | transfer engine | PLANNED |
| notifications.transfers | Bool | true | global | notification engine | PLANNED |

Uncatalogued spec items (themes/custom palettes, fonts, plugins, etc.) are added as their subsystems land — each entry then carries a real hook. This file tracks the registry; FEATURE-MATRIX tracks feature-level status.
