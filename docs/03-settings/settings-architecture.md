# Settings Architecture — Remote Studio

Crate: `settings-engine` (P1-02). Settings is a first-class subsystem (spec §14), not scattered UI prefs.

## Elements
Every setting:
- Stable id (reverse-dotted, e.g. `terminal.font.size`)
- Typed value (`Bool|Int{i64 range}|Float|String{len,regex}|Enum{variants}|Path|SecretRef|Duration|Bytes`)
- Default, current value, validator, scope, description (i18n-ready), persistence policy, migration policy, runtime application hook, reset behavior, security classification (public|sensitive|internal).

## Scopes & precedence (spec §14.1, binding)

```
server override  >  protocol profile  >  global default
```

- Effective value = first scope that defines it. Overrides never written when global settings change (server rows untouched).
- Protocol profiles: SSH, SFTP, VNC, RDP, WebSocket, Mosh, Telnet, Serial.
- Reads are cheap (cached definitions + values); writes transactional through app-db; changes emit `SettingsEvent::Changed{id, scope, effective_value}`.

## Application behavior (spec §14.17, binding)
Each setting declares its application point:
- Immediate-observable (e.g. font size → renderer event)
- New-connection (e.g. timeouts, proxy)
- Reconfigure-explicit (e.g. proxy for live sessions)
- Security-critical (e.g. cert policy — applied at next auth and cannot weaken below default policy)
The engine enforces that no setting is decorative: a definition without an application hook is rejected at registration (compile-time registry test).

## UX contract (Phase 8 for full UI)
Searchable across categories (index over ids/descriptions/keywords), favorites, recently changed, reset single/category/all, import/export (excluding secrets unless explicitly encrypted export), per-setting description, unsupported features visibly disabled with explanation.

## Persistence
- `app_settings` (global), `server_settings` (per profile+setting), `protocol_profiles` rows — see database-design.md.
- Versioned definitions registry in code (source of truth for schema of values), DB stores values keyed by id — new settings require no migration, type changes require explicit migration.
