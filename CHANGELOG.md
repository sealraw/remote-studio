# CHANGELOG — Remote Studio

## 2026-11-26 — P1-03: credential-vault
- AES-256-GCM envelope vault (D-009): random 96-bit nonce per secret, AAD = secret_id+kind binding (swap attacks fail authentication), key check value in vault header proves unlock without exposing secrets.
- Key providers: PassphraseKeyProvider (Argon2id m=64MiB t=3 p=1, 16B salt), SoftKeyProvider (test-only, feature-gated), AndroidKeystoreProvider boundary returning honest NotImplemented until the P1-05 JNI bridge (no fake keys).
- Vault lifecycle: create/open/status/store/retrieve/delete/lock/unlock/change_provider (full re-wrap migration); typed errors VaultLocked/VaultIntegrity/VaultKeyCheckFailed; zeroize-on-lock/drop; VaultEvent emissions.
- `vault_headers` table added to baseline v1 (pre-release schema edit).
- Gates: fmt clean, clippy `-D warnings` clean, 68 tests green (23 credential-vault: round-trip, tamper×3, swap-attack, raw-DB plaintext-absence scan, re-wrap migration, zeroize probe).

## 2026-11-26 — P1-02: app-db storage + settings engine
- `app-db`: SQLite layer (rusqlite 0.43 bundled) — WAL, FK ON, integrity check on open, single-connection mutex (D-003). Forward-only embedded migrations v1 (11 tables) + v2 (backup_jobs); transactional per-migration with rollback proof test.
- Repositories: settings (global/protocol/server with FK cascade + NOT NULL category), profiles (CRUD, touch, cascade), known_hosts (TOFU record/confirm/remove, multi-key coexistence), session history (start/finish/recent/prune).
- `settings-engine`: definitions registry (8 value types, ranges, enum variants, scopes) rejecting duplicates and invalid shapes; precedence server > protocol > global; scope-permission enforcement; write validation + type-drift fail-closed reads; `SettingsEvent::Changed`/`Reset` emission; engine persistence across restart proven over file-backed DB.
- Gates: fmt clean, clippy `-D warnings` clean, 45 tests passing (16 app-db, 19 settings-engine).

## 2026-11-26 — Phase 0: discovery, architecture, control files
- Repository initialized (root commit).
- Environment inspected: Rust 1.99, NDK 27.2.12479018, android-36, cargo-ndk, targets aarch64/x86_64-android, OpenJDK 21, gradle 8.14.3 cached, openssh-server 9.6p1 available.
- Dependency audit executed (cargo info / dry-run resolution): russh 0.65, IronRDP 0.17, tokio-tungstenite 0.30, rusqlite 0.43 bundled, Tokio 1.54, RustCrypto (argon2 0.6, aes-gcm 0.11, secrecy, zeroize).
- Architectural decisions recorded (DECISIONS.md D-001…D-012): edition 2021, Tokio, rusqlite+bundled, russh, IronRDP evaluation-gated, native Compose UI + Rust core over JNI, AES-256-GCM vault, minSdk 26, local sshd test fixture.
- Full docs tree created (docs/00…09) describing real decisions only.
- Control files created: PROJECT-STATUS, IMPLEMENTATION-PLAN, FEATURE-MATRIX, DECISIONS, CHANGELOG, AGENT-LOG.
