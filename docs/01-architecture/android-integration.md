# Android Integration — Remote Studio

## Topology
- `apps/android`: Kotlin, Compose, minSdk 26 / compileSdk 36 (D-010), AGP + Gradle 8.14.3 (wrapper cached).
- `crates/remote-studio-core`: `cdylib "remotestudio_core"` per ABI via cargo-ndk; JNI `bridge` module.

## Bridge surface (initial, P1-05)

JNI conventions:
- Package: `dev.remotestudio.core`.
- Long-lived: core initialized once (`nativeInit`), returns a handle; `nativeClose` on process teardown.
- Async: Rust fns take a callback object (global ref); results posted on a Rust-side JNI executor thread; exceptions converted to `CoreResult` sealed classes on the Kotlin side.

| JNI symbol | Direction | Purpose |
|---|---|---|
| `nativeInit(dataDir): Long` | K→R | start runtime, open DB |
| `coreVersion(): String` | K→R | build info |
| `settingsGet(id): String` / `settingsSet(id, json)` | K→R | typed settings via JSON envelope (validated in Rust) |
| `settingsObserve(cb)` | R→K | settings change events |
| `vaultStatus(): Int` / `vaultUnlock(passphrase)` | K→R | vault lifecycle |
| `profileCreate/update/delete/list` | K→R | connection profiles CRUD |
| `connect(profileId): Long` / `disconnect(sessionId)` | K→R | connection lifecycle |
| `eventPump(cb)` | R→K | serialized event stream (single callback, tagged union) |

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

## Verification status (honest)
- Host-side: cargo-ndk cross builds are verifiable in this environment.
- APK assembly verifiable (gradle + SDK present).
- On-device runtime (touch, IME, notifications, Keystore) — **not verifiable here**; tracked as blocked in PROJECT-STATUS; never marked VERIFIED without a device report.
