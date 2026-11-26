# Verification Report — Phase 1 close-out (P1-06)

Scope: every claim below was executed in this session against the real repo. Commands and observations are listed verbatim; anything not executable here is explicitly marked NOT VERIFIED with the reason.

## Environment
- Rust 1.99.0; targets aarch64-linux-android, x86_64-linux-android installed.
- NDK 27.2.12479018 (~/android-sdk/ndk), SDK platforms android-36, build-tools 36.1.0, JDK 21.
- Gradle 8.14.3 (wrapper, cached dist), AGP 8.13.0, Kotlin 2.0.21, Compose BOM 2024.12.01 (google maven + mavenCentral reachable).
- No Android device/emulator available.

## Rust workspace gates (all green, re-run at close-out)
| Gate | Command | Result |
|---|---|---|
| Format | `cargo fmt --all --check` | clean (exit 0) |
| Lint | `cargo clippy --workspace --all-targets -- -D warnings` | 0 errors |
| Tests | `cargo test --workspace` | **104 passed / 0 failed** (app-errors 3, app-events 7, app-db 16, settings-engine 19, credential-vault 23, connection-manager 33, remote-studio-core 3) |

## P1 module evidence
| Module | Claim | Evidence |
|---|---|---|
| app-errors / app-events / app-db / settings-engine (P1-01/02) | typed errors, bus, migrations, precedence | committed f56de06/4eb205a; test counts above |
| credential-vault (P1-03) | AES-256-GCM envelope, tamper/swap/plaintext-scan/re-wrap | 23 tests; **plus P1-05 fix (D-015)**: header now persists Argon2id salt via `KeyProvider::kdf_salt()`; cross-restart unlock proven by `runtime::vault_lifecycle_over_runtime` (create → reopen → unlock with salt read back from header) |
| connection-manager (P1-04) | lifecycle FSM, backoff+jitter, registry, engine dispatch | 33 tests incl. illegal-transition rejection, manager end-to-end over file-backed DB (commit ce810d6) |
| remote-studio-core (P1-05) | runtime wiring + 5 real setting defs + JNI bridge | 3 host tests; `pub mod bridge` behind `#[cfg(target_os = "android")]` |

## Android pipeline evidence (P1-05)
| Step | Command | Result |
|---|---|---|
| Cross compile | `cargo ndk -t arm64-v8a -t x86_64 -o … build --release -p remote-studio-core` | 2 ELF files; `file` → "ELF 64-bit LSB shared object, ARM aarch64" / "…, x86-64" |
| Symbol check | `nm -D libremote_studio_core.so` | 8 `Java_dev_remotestudio_core_CoreCore_*` exports: nativeInit, nativeClose, coreVersion, settingsGet, settingsSet, vaultStatus, vaultUnlock, eventPump |
| APK build | `./gradlew assembleDebug` | BUILD SUCCESSFUL in 1m 39s (37 tasks) |
| APK content | `unzip -l app-debug.apk` | `lib/arm64-v8a/libremote_studio_core.so` (3,210,448 B) + `lib/x86_64/libremote_studio_core.so` (3,130,400 B); APK 15,045,556 B |
| Kotlin/Compose | gradle compile tasks | Compose stack compiled against BOM 2024.12.01; Core.kt external fns match JNI symbols 1:1 |

## NOT VERIFIED (honest)
- `System.loadLibrary("remote_studio_core")` on a live Android system; Activity launch; JNI calls from a real JVM — **no device/emulator**. Everything short of this is verified above; symbol table + packaging checks are the closest observable proof available here.
- Signed release APK (Phase 10), on-device Keystore provider, notification paths.

## Defects found & fixed during Phase 1
1. HostSpec malformed-quad DNS fall-through (P1-04) — caught by test, fixed.
2. Vault header never persisted Argon2id salt (P1-05 wiring) — unlock across restart was impossible; fixed via `kdf_salt()` + `kdf_params_from` persistence (D-015), regression covered by runtime test.

## Phase-1 exit state
- Commits: f56de06, 4eb205a, a2073d0, ce810d6, d9948c7 (+fmt follow-up) on top of root 441f893.
- Working tree clean at close-out; control files + docs synced (FEATURE-MATRIX rows 49/50 DONE, android-integration.md bridge table matches implemented symbols, known-limitations updated).
- Next: Phase 2 — SSH (P2-01 ssh-engine core against local sshd, D-011).
