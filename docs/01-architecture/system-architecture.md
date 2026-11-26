# System Architecture — Remote Studio

## Layering

1. **Platform layer** (Kotlin): Activity/Compose, lifecycle, notifications, IME, permissions, `SurfaceView` hosts.
2. **Bridge layer**: JNI surface (cdylib `remote-studio-core`), callbacks into Kotlin via `JavaVM`; async results delivered on a dedicated JNI thread-pool; events marshaled to a Kotlin Flow.
3. **Services layer** (Rust): connection-manager, session registry, settings-engine, credential-vault, workspace persistence.
4. **Domain layer** (Rust): protocol engines (ssh/sftp/vnc/rdp), terminal emulator state machine, framebuffer composition, monitoring collectors, automation.
5. **Infrastructure layer** (Rust): app-db (SQLite+migrations), app-events (typed bus), app-errors, transport primitives (tcp/ws/wss).

## Concurrency model

- One Tokio runtime owned by the core, started at bridge init; engines are tasks on that runtime.
- Cross-boundary calls: Kotlin → JNI → Rust async fn, result returned via callback with a completion handle; long ops stream progress via events.
- Events flow Rust→Kotlin through a single event pump: `app-events` broadcast receiver on the Rust side serializes to a JNI callback; bounded queues drop-oldest with an explicit `Lagged` event (never silently unbounded).

## Data flow (example: terminal keystroke)

Kotlin IME → bridge `terminal_input(session_id, bytes)` → connection-manager routes to SSH engine channel → engine writes to PTY channel → server output → engine emits `SessionData` event → Kotlin renders into terminal surface.

## Module boundaries (Phase-1 crates)

| Crate | Responsibility | Depends on |
|---|---|---|
| app-errors | error taxonomy shared by all crates | — |
| app-events | typed event definitions + bus | app-errors |
| app-db | SQLite, migrations, repositories | — |
| settings-engine | definitions, precedence, application | app-db, app-events |
| credential-vault | envelope crypto, key providers | app-db (metadata), app-errors |
| connection-manager | profiles, lifecycle, sessions, engine trait | app-errors, app-events, app-db, credential-vault |
| remote-studio-core | cdylib + JNI bridge | all above |

Protocol crates (ssh-engine, sftp-engine, vnc-engine, rdp-engine, transports) join in their phases and implement `connection-manager::engine::ProtocolEngine`.

## Directory map (actual)

```
apps/android/            Kotlin app (Phase 1 P1-05)
crates/                  Rust workspace members (grows per phase)
docs/                    architecture/specs per directive §4
migrations/              SQL migration sources mirrored by app-db
scripts/                 build/test automation (added as needed)
tests/                   cross-crate integration tests (added per phase)
```

## Failure & error propagation

- `AppError` taxonomy (app-errors) with per-domain variants; engines map library errors into domain errors (never leak russh/tungstenite types across crate boundaries).
- User-visible errors carry a stable code + human message + remediation hint; `source()` chains preserved for diagnostics.
- Error events (`Event::ErrorRaised`) reach UI for surfacing; diagnostics subsystem (Phase 8) subscribes for logs.

## Security posture summary
Secrets only in credential-vault (encrypted blobs); settings/DB hold references (secret IDs), never material. See 05-security/threat-model.md.
