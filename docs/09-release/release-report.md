# Release Report — Remote Studio v0.10.0 (2026-12-02)

First signed release. Every claim below was executed this session; commands and observations recorded verbatim. Commit at close-out: see PROJECT-STATUS M38–M39.

## Deliverable

| Item | Value |
|---|---|
| Artifact | `remote-studio-release` CI artifact — `app-release.apk` 40 674 283 B |
| Source run | [Android CI run 46864062340](https://github.com/sealraw/remote-studio/actions/runs/46864062340), commit `2e80473`, job `release` green 8m34s |
| Version | versionCode 1, versionName **0.10.0** (aapt2 badging: `package: name='dev.remotestudio.app' versionCode='1' versionName='0.10.0'`), minSdk 26 / targetSdk 36 (D-010) |
| ABIs | `lib/arm64-v8a/libremote_studio_core.so` + `lib/x86_64/libremote_studio_core.so` inside the APK (unzip listing) |
| Signature | v2/v3 `apksigner verify --print-certs` → `CN=Remote Studio, OU=Engineering, O=sealraw, C=US`, **SHA-256 `6804e26d0d8061db5a1262e4362145c7f509937bce5537d4d96f0d4ed7adbc09`** — byte-identical to the local keystore's cert (signingReport SHA-256 `68:04:E2:6D:…`); verified on BOTH the CI log and the downloaded artifact locally |
| Keystore | PKCS12, RSA 2048, CN=Remote Studio, validity 10 950 d, generated 2026-12-02; git-ignored; credentials only in GitHub Secrets (`ANDROID_KEYSTORE_*` ×4) + local `keystore.properties` (also ignored) |
| CI integrity | The release job downloaded keystore from Secrets at build time; no secret material in any committed file (`git log -p` audited; `apps/android/.gitignore` added in ab0d5a2) |

## Performance baseline (Phase 9 final numbers, release build, serial)

| Metric | Value (this VM, 2 CPU) | vs Phase 9 record |
|---|---|---|
| `Runtime::init` cold (n=10) | p50 118.6 ms / p95 154.6 ms | M33 recorded 115.2 ms — noise-level (Argon2id ≈105 ms is spec-mandated) |
| SSH fresh dial+auth vs real sshd (n=5) | p50 106.3 ms / p95 107.8 ms | M32–M33 recorded 121 / 102 ms — consistent |
| RSS base → +runtime.init → +ssh+sftp session | 4540 → +3936 KiB → +2628 KiB | matches M32 (+3.9/+2.6 MiB) |
| SQLite WAL migrations / DDL commit | 2.4 ms / 1.5 ms | M33 after synchronous=NORMAL (D-051) |

No regression found at release head; no further optimization warranted on data (M36). On-device startup includes dexed Kotlin + Activity init which this environment cannot measure (no device — recorded below).

## Checklist evidence map

| Checklist item | Evidence |
|---|---|
| FEATURE-MATRIX rows TESTED or explicit gap | audited 2026-12-02: stale Phase-3 rows 16–19 (PLANNED) corrected to TESTED with suite names; rows 7/15/49/50/52/53 remain honest PLANNED/PARTIAL/DEFERRED with reasons |
| fmt / clippy / test green | local `cargo fmt --all --check` clean + `cargo clippy --workspace --all-targets -D warnings` clean; `cargo test --workspace` on CI run 46864062340 build job: **431 passed / 0 failed** across 49 binaries (3 `#[ignore]`d perf tests untouched) |
| cargo-ndk release both ABIs | CI release job "Build native libs (release)" step green (cargo ndk arm64-v8a + x86_64); .so present in the artifact (unzip listing) |
| assembleRelease signed APK minSdk 26 | CI + local: `aapt2 dump badging` → minSdkVersion 26; `apksigner verify` cert match above |
| Security review vs threat-model | security-test-plan.md re-executed row-by-row 2026-12-02 (statuses + evidence per row); honest gaps: dedicated log-redaction test (mitigation exists via secrecy), audit-trail feature, proptest/fuzz harness |
| Performance baseline vs Phase 9 targets | table above (M36) |
| License report generated | docs/09-release/license-report.md — 438 transitive packages, 0 missing SPDX (fixed 3 crates to inherit workspace Apache-2.0) |
| Known limitations written | known-limitations.md refreshed 2026-12-02 (device-unverified items explicit) |
| Build guide validated | build-guide.md release-signing section matches the exact executed commands; gradle config validated via `gradlew help`/`signingReport` (local, VM runs no full APK build by project constraint) |
| User/developer docs synced | CHANGELOG + PROJECT-STATUS + FEATURE-MATRIX + security-test-plan updated in the same commits |

## Open items (honest)

1. **On-device runtime verification** — no Android device/emulator in this environment. Everything short of `System.loadLibrary` on a live device is verified (symbol tables, packaging, signature, 431 host tests incl. real-sshd protocol suites). Device-dependent rows stay VERIFIED-blocked in FEATURE-MATRIX (rows 38/39).
2. **RDP real-session evidence** — needs a Windows host (rows 27–30: engine/wiring TESTED, sessions Unverified).
3. **Serial console (D-038)** — no USB-serial hardware.
4. **Log-redaction scan test + audit-log trail** — recorded gaps in security-test-plan (mitigations exist; tests/features do not).
5. **Property-based/fuzz harness** for protocol parsers — truncation cases pinned by targeted tests; no proptest harness.
