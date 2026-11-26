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
cargo ndk -t arm64-v8a -t x86_64 build --release -p remote-studio-core
# .so files copied into apps/android/app/src/main/jniLibs/{arm64-v8a,x86_64}/libremotestudio_core.so
cd apps/android && ./gradlew assembleDebug   # APK: app/build/outputs/apk/debug/
```
Wrapper uses cached Gradle 8.14.3; AGP/androidx fetched from maven (network verified available).

## Reproducibility
- Workspace pins shared deps in `[workspace.dependencies]`.
- Rust/NDK versions recorded here; migrations are embedded SQL (no external tool needed).

Release signing/keystore instructions: added at Phase 10 (no fake placeholders).
