# Build Guide — Remote Studio

## Prerequisites (verified versions in this environment)
- Rust 1.99 (targets: x86_64-unknown-linux-gnu + android cross targets), cargo-ndk
- Android SDK (platforms; android-36, build-tools 36.1.0) + NDK 27.2.12479018, JDK 21
- Env: `ANDROID_HOME=~/android-sdk`, `ANDROID_NDK_HOME=~/android-sdk/ndk/27.2.12479018`

## Host checks
```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Android build (P1-05+)
```bash
scripts/build-android.sh            # cargo ndk → jniLibs → gradlew assembleDebug
# or manually:
ANDROID_NDK_HOME=~/android-sdk/ndk/27.2.12479018 \
  cargo ndk -t arm64-v8a -t x86_64 -o apps/android/app/src/main/jniLibs \
  build --release -p remote-studio-core
cd apps/android && ./gradlew assembleDebug   # APK: app/build/outputs/apk/debug/app-debug.apk
```
Library artifact: `libremote_studio_core.so` (crate `remote-studio-core`, cdylib name `remote_studio_core`; loaded via `System.loadLibrary("remote_studio_core")`).
Verified P1-05: release .so for both ABIs (ELF machine types correct), 8 JNI exports via `nm -D`, assembleDebug BUILD SUCCESSFUL, APK contains `lib/{arm64-v8a,x86_64}/libremote_studio_core.so`.
Wrapper uses cached Gradle 8.14.3; AGP 8.13.0 + Kotlin 2.0.21 + Compose BOM 2024.12.01 resolved from google/mavenCentral.

## Release signing (Phase 10)

Keystore material never lives in the repository (`apps/android/.gitignore` blocks `*.keystore`, `*.jks`, `keystore.properties`).

### One-time generation (done 2026-12-02)
```bash
PASS=$(openssl rand -base64 24 | tr -d '\n')
printf 'storeFile=remote-studio-release.keystore\nstorePassword=%s\nkeyAlias=remote-studio\nkeyPassword=%s\n' "$PASS" "$PASS" > apps/android/keystore.properties
keytool -genkeypair -v -keystore apps/android/remote-studio-release.keystore -storetype PKCS12 \
  -alias remote-studio -keyalg RSA -keysize 2048 -validity 10950 \
  -storepass "$PASS" -keypass "$PASS" -dname "CN=Remote Studio, OU=Engineering, O=sealraw, C=US"
base64 -w0 apps/android/remote-studio-release.keystore   # value for ANDROID_KEYSTORE_BASE64
```
Validity 10 950 days (~30 y). Certificate SHA-256: `68:04:E2:6D:0D:80:61:DB:5A:12:62:E4:36:21:45:C7:F5:09:93:7B:CE:55:37:D4:D9:6F:0D:4E:D7:AD:BC:09`.

### GitHub Secrets (repo sealraw/remote-studio, set 2026-12-02 via `gh secret set`)
| Secret | Value |
|---|---|
| `ANDROID_KEYSTORE_BASE64` | base64 of the PKCS12 keystore |
| `ANDROID_KEYSTORE_PASSWORD` | store password (random 32-char, also the key password) |
| `ANDROID_KEY_ALIAS` | `remote-studio` |
| `ANDROID_KEY_PASSWORD` | key password |

Backup the keystore + passwords outside this VM — loss means every future release needs a NEW key (install-update breaks).

### How signing resolves (`apps/android/app/build.gradle.kts`)
1. All four `ANDROID_KEYSTORE_*` env vars set → keystore decoded from base64 into the gradle root, release buildType signs with it (CI path).
2. Else `apps/android/keystore.properties` present → signs from it (local path).
3. Else release stays unsigned (explicit fallback, never fake-signed).
Partial env (some vars set) fails configuration on purpose.

### Local release build
```bash
cd apps/android && ./gradlew assembleRelease   # app/build/outputs/apk/release/app-release.apk
```

## Reproducibility
- Workspace pins shared deps in `[workspace.dependencies]`.
- Rust/NDK versions recorded here; migrations are embedded SQL (no external tool needed).
