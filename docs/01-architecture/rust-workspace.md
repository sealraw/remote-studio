# Rust Workspace — Remote Studio

Workspace root `Cargo.toml` (created at P1-01):

- edition 2021 (D-001), resolver 2.
- Members created per phase (D-012); list below reflects plan, marked when created.

## Members

| Crate | Phase | Purpose |
|---|---|---|
| app-errors | P1-01 | shared error taxonomy (`thiserror`) |
| app-events | P1-01 | typed events + bounded bus |
| app-db | P1-02 | rusqlite bundled, migrations, repos |
| settings-engine | P1-02 | catalog, precedence, application |
| credential-vault | P1-03 | AES-256-GCM envelope vault |
| connection-manager | P1-04 | profiles, lifecycle state machine, sessions, `ProtocolEngine` trait |
| remote-studio-core | P1-05 | cdylib, JNI bridge |
| ssh-engine / ssh-auth / ssh-terminal | P2 | russh integration, auth, PTY+emulator |
| sftp-engine / file-manager / transfer-engine | P3 | file management |
| rfb-protocol / vnc-engine / tcp-transport / websocket-transport / desktop-renderer / framebuffer | P4 | VNC stack |
| rdp-engine (IronRDP) | P5 | RDP stack (evaluation-gated) |
| tunnel-manager / proxy-engine / network-diagnostics | P6 | network tools |
| server-monitor / process-manager / automation-engine / scheduler / audit-engine / notification-engine | P7 | ops |
| terminal-renderer / input-engine / clipboard-engine | P2–P4 | shared rendering/input |

## Dependency policy

- Shared deps pinned at workspace level via `[workspace.dependencies]` (tokio, serde, thiserror, tracing, rusqlite…).
- No `**` wildcard features; every crate declares only the features it uses (audited, see dependency-audit).
- Public APIs documented (`missing_docs` enforced per-crate once stable).

## Build targets

- Host x86_64-unknown-linux-gnu (tests, CI).
- aarch64-linux-android + x86_64-linux-android via cargo-ndk (APK ABIs).
- i686-linux-android intentionally not targeted (32-bit x86 devices out of scope; revisit on demand).

## Quality gates

`cargo fmt --check` · `cargo clippy --workspace --all-targets -- -D warnings` · `cargo test --workspace` · cargo-ndk cross build (P1-05 onward).
