# CHANGELOG — Remote Studio

## 2026-11-26 — Phase 0: discovery, architecture, control files
- Repository initialized (root commit).
- Environment inspected: Rust 1.99, NDK 27.2.12479018, android-36, cargo-ndk, targets aarch64/x86_64-android, OpenJDK 21, gradle 8.14.3 cached, openssh-server 9.6p1 available.
- Dependency audit executed (cargo info / dry-run resolution): russh 0.65, IronRDP 0.17, tokio-tungstenite 0.30, rusqlite 0.43 bundled, Tokio 1.54, RustCrypto (argon2 0.6, aes-gcm 0.11, secrecy, zeroize).
- Architectural decisions recorded (DECISIONS.md D-001…D-012): edition 2021, Tokio, rusqlite+bundled, russh, IronRDP evaluation-gated, native Compose UI + Rust core over JNI, AES-256-GCM vault, minSdk 26, local sshd test fixture.
- Full docs tree created (docs/00…09) describing real decisions only.
- Control files created: PROJECT-STATUS, IMPLEMENTATION-PLAN, FEATURE-MATRIX, DECISIONS, CHANGELOG, AGENT-LOG.
