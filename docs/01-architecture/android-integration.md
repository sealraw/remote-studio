# Android Integration — Remote Studio

## Topology
- `apps/android`: Kotlin, Compose, minSdk 26 / compileSdk 36 (D-010), AGP + Gradle 8.14.3 (wrapper cached).
- `crates/remote-studio-core`: `cdylib "remotestudio_core"` per ABI via cargo-ndk; JNI `bridge` module.

## Bridge surface (P1-05 implemented; rest planned)

JNI conventions:
- Package: `dev.remotestudio.core`; Kotlin binding object `Core` (`System.loadLibrary("remote_studio_core")`), failures thrown as `Core.CoreException` carrying the `AppError` message.
- Long-lived: core initialized once (`nativeInit(dataDir)`), returns a handle; `nativeClose` on process teardown.

**Implemented in P1-05** (8 `#[no_mangle]` exports verified via `nm -D` on both release .so):

| JNI symbol | Direction | Purpose |
|---|---|---|
| `nativeInit(dataDir): Long` | K→R | start runtime, open DB |
| `nativeClose()` | K→R | release runtime |
| `coreVersion(): String` | K→R | build info |
| `settingsGet(id): String?` / `settingsSet(id, json)` | K→R | settings via JSON envelope (validated in Rust; global scope writes) |
| `vaultStatus(): Int` / `vaultUnlock(passphrase)` | K→R | vault lifecycle (salt re-derived from stored header, D-015) |
| `eventPump(): String?` | K→R pull | drain ≤64 pending events per call as JSON array (D-014) |

**Planned (P2+, callback/async per original design):**
`settingsObserve(cb)` (settings change events), `profileCreate/update/delete/list`, `connect(profileId): Long` / `disconnect(sessionId)`, callback-based `eventPump(cb)` push. P1's `eventPump` is deliberately pull-based: no engine traffic yet and no JVM-attached pump thread before the runtime exists.

Rules: no business logic in Kotlin; no Rust type leaks across the bridge (JSON or primitive types only); every bridge fn must be pure orchestration of core services.

## Rendering
- Terminal: Rust emulator state machine produces a glyph grid → shared buffer → Compose `Canvas`/`SurfaceView` renderer (Phase 2). Scrollback rendered from grid history; IME input via bridge.
- Desktop (VNC/RDP): Rust framebuffer compositor writes into an Android `Surface` (via `SurfaceView` + JNI `ANativeWindow`), dirty-region updates; input gestures translated in Kotlin → bridge input events (Phase 4).

## Lifecycle
- Process death: DB is the source of truth; sessions are recoverable state (reconnect policy), UI restores from DB on relaunch.
- Backgrounding: connections continue within Android limits; a foreground service (notification) is used for active sessions where justified (Phase 7); documented limits — no promise of uninterrupted background connectivity.
- Rotation: Compose handles config; core holds no Activity references (application context only).

## Build pipeline
```
scripts/build-android.sh   (added P1-05)
  cargo ndk -t arm64-v8a -t x86_64 build --release -p remote-studio-core
  → copy .so into apps/android/app/src/main/jniLibs/<abi>/
  ./gradlew assembleDebug / assembleRelease
```

## Verification status (honest, post-P1-05)
- DONE: cargo-ndk cross builds (arm64-v8a + x86_64 release ELF, correct machine types); 8 JNI exports present via `nm -D`; `./gradlew assembleDebug` BUILD SUCCESSFUL; APK packages both `libremote_studio_core.so` (verified via `unzip -l`); 104 host tests green workspace-wide.
- NOT VERIFIED (no device/emulator): `System.loadLibrary` on a live Android system, Activity lifecycle flow, on-device runtime (touch, IME, notifications, Keystore). Tracked as blocked in PROJECT-STATUS; never marked VERIFIED without a device report.
