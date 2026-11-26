# Remote Studio — Project Overview

Universal remote management platform for Android: SSH terminal, SFTP file management, VNC desktop (RFB over TCP/WS/WSS), RDP desktop, server monitoring, network tools, automation — unified around one Rust core with one connection architecture, one credential vault, and one Settings Center.

## Architecture at a glance

```mermaid
flowchart TB
    subgraph Android["Android app (Kotlin, Compose)"]
        UI[UI screens]
        BRIDGE[JNI bridge surface]
    end
    subgraph Core["Rust core (this workspace)"]
        CM[connection-manager]
        SM[session registry]
        SE[settings-engine]
        VA[credential-vault]
        DB[(app-db SQLite)]
        EV[app-events]
        ENGINES["protocol engines (ssh / sftp / vnc / rdp)"]
    end
    UI --> BRIDGE --> CM
    BRIDGE --> SE
    BRIDGE --> VA
    CM --> SM
    CM --> ENGINES
    ENGINES --> EV
    SE --> DB
    VA --> DB
    CM --> DB
    EV --> BRIDGE
```

- **Kotlin** owns only platform concerns: lifecycle, navigation, IME, notifications, rendering surfaces (`SurfaceView` for terminal/desktop frames).
- **Rust** owns all business logic: protocols, sessions, settings, secrets, storage.
- **Bridge** is a narrow, documented JNI surface (D-008).

Key documents: [system-architecture](../01-architecture/system-architecture.md) · [rust-workspace](../01-architecture/rust-workspace.md) · [feature matrix](../../FEATURE-MATRIX.md) · [decisions](../../DECISIONS.md).

## Status
See PROJECT-STATUS.md. Nothing is claimed VERIFIED without recorded evidence.
