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

## Reproducibility
- Workspace pins shared deps in `[workspace.dependencies]`.
- Rust/NDK versions recorded here; migrations are embedded SQL (no external tool needed).

Release signing/keystore instructions: added at Phase 10 (no fake placeholders).
