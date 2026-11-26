# Dependency Map — Remote Studio

Build-order graph (arrows = "depends on"):

```mermaid
flowchart LR
    ERR[app-errors] --> EV[app-events]
    ERR --> DB[app-db]
    DB --> SE[settings-engine]
    DB --> VA[credential-vault]
    ERR --> VA
    SE --> CM[connection-manager]
    EV --> CM
    VA --> CM
    DB --> CM
    CM --> CORE[remote-studio-core bridge]
    SE --> CORE
    VA --> CORE
    CM --> SSH[ssh-engine P2]
    SSH --> SFTP[sftp-engine P3]
    CM --> VNC[vnc stack P4]
    CM --> RDP[rdp stack P5]
    CM --> NET[network tools P6]
    SSH --> MON[monitoring P7]
    CM --> AUTO[automation P7]
```

Critical path: app-errors → app-db → settings-engine → connection-manager → remote-studio-core (bridge) — P1 order chosen accordingly (P1-01 errors/events first, P1-02 db+settings, P1-03 vault, P1-04 manager, P1-05 shell).

Parallelizable: credential-vault ∥ settings-engine (after app-db); UI shell scaffolding ∥ P1-04.
