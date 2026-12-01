# DECISIONS — Remote Studio

Status legend: ACCEPTED / SUPERSEDED / REVISIT.

---

## D-001 — Rust edition 2021
- **Context:** Toolchain is Rust 1.99.0 (edition 2024 available).
- **Alternatives:** edition 2021; edition 2024.
- **Selected:** 2021.
- **Reasoning:** Boring/safe choice; all selected crates declare `rust-version` ≤ 1.89, so 2021 imposes no constraint we need 2024 for. Avoids churn while external crates still target 2021 idioms.
- **Consequences:** No 2024-only lint/behavior changes; revisit only if a needed crate requires it.
- **Date:** 2026-11-26.

## D-002 — Async runtime: Tokio
- **Context:** Spec recommends Tokio; all protocol crates (russh, tokio-tungstenite, ironrdp-tokio) integrate with it.
- **Selected:** Tokio 1.x, default features (rt-multi-thread, macros, net, io-util, sync, time, fs, signal, process verified as default-enabled).
- **Reasoning:** Ecosystem alignment; per-crate feature audit showed defaults already cover our needs.
- **Consequences:** One runtime everywhere; no cross-runtime bridging.
- **Date:** 2026-11-26.

## D-003 — Database: rusqlite 0.43 with `bundled` feature
- **Context:** Spec allows SQLx or rusqlite. Android needs a self-contained SQLite; system libsqlite3 on device varies by OEM/ABI.
- **Alternatives:** rusqlite+bundled; SQLx; unvendor rusqlite.
- **Selected:** rusqlite with `bundled` (static SQLite compiled into the cdylib).
- **Reasoning:** `bundled` removes the NDK system-sqlite linkage problem entirely; SQLx was rejected for Phase 1 because its async/compile-time-query machinery adds build complexity with no benefit for a local embedded DB (queries are dynamic, schema is ours). Access serialized through a small handle type on a dedicated worker; DB ops are sub-millisecond scale.
- **Consequences:** Larger .so (~1MB); no SQLx compile-time checking; migrations implemented by us (see docs/03-database/database-design.md).
- **Date:** 2026-11-26.

## D-004 — SSH engine: russh 0.65 (Phase 2)
- **Context:** Spec recommends russh; evaluated alternatives scarce (thrussh is its predecessor, dead-ish; libssh2-sys = C dependency).
- **Verified via `cargo info`:** russh 0.65.4, Apache-2.0, MSRV 1.89, maintained (warp-tech), default features `aws-lc-rs, flate2, rsa`; key handling re-exported by russh itself (russh-keys 0.50 is beta/legacy — not adopted).
- **Selected:** russh, defaults (`aws-lc-rs` crypto backend). Not integrated in Phase 1.
- **Consequences:** aws-lc-rs adds C sources to the Android build — must verify cargo-ndk cross-compile early in Phase 2; fallback documented: `ring` feature.
- **Date:** 2026-11-26.

## D-005 — RDP engine: IronRDP 0.17 (Phase 5, evaluation-gated)
- **Context:** Spec directs evaluation of IronRDP.
- **Verified:** ironrdp 0.17.0 meta-crate (MIT OR Apache-2.0, Devolutions, actively maintained), ironrdp-tokio 0.12 (MSRV 1.94 — fine on 1.99). Default features only pull `core`+`pdu`; session/graphics/input/rdpsnd are opt-in features.
- **Selected:** IronRDP for evaluation at Phase 5 entry; compile-check `ironrdp-tokio` for aarch64-android before committing. No RDP promise before that verification.
- **Consequences:** RDP status stays PLANNED until compile + protocol smoke evidence exists.
- **Date:** 2026-11-26.

## D-006 — WebSocket transport: tokio-tungstenite 0.30 (Phase 4)
- **Verified:** 0.30.0, MIT, MSRV 1.85, maintained. TLS via `rustls` features (no openssl on Android).
- **Selected:** tokio-tungstenite. WS/WSS transport must reassemble ordered byte stream to the RFB parser (message boundary ≠ packet boundary) — enforced in transport design, tested.
- **Date:** 2026-11-26.

## D-007 — UI framework: Native Android UI (Kotlin + Jetpack Compose) + Rust core over JNI
- **Context:** Spec requires evaluating Slint, egui/wgpu, native. Directive recommends native + Rust core.
- **Evaluation:**
  - egui/wgpu: no integrated Android IME (software keyboard, input-method events), no accessibility tree, wgpu on heterogeneous Android GPUs is a support burden. Rejected.
  - Slint: real Android backend, but terminal/desktop surfaces would still be custom rendering, and IME/accessibility again weaker than platform stack; adds a non-platform UI stack to maintain.
  - Native Compose: IME, accessibility, lifecycle, navigation, hardware keyboards all platform-managed; Rust keeps 100% of business logic/protocols via JNI bridge; terminal + remote desktop rendered into `SurfaceView` from Rust framebuffers.
- **Selected:** Native Android UI (Kotlin, Compose) with Rust core; minimal bridge. This is the directive's recommendation and survives the criteria matrix in docs/01-architecture/android-integration.md.
- **Consequences:** Kotlin UI code exists (kept thin); bridge discipline required (no business logic in Kotlin).
- **Date:** 2026-11-26.

## D-008 — Bridge: manual JNI (`jni` crate), not Uniffi (Phase 1)
- **Context:** Phase 1 bridge surface is small (core status, settings get/set, vault ops, profile CRUD).
- **Alternatives:** Uniffi codegen; manual JNI.
- **Selected:** Manual JNI via `jni` crate behind a thin `bridge` module in the cdylib.
- **Reasoning:** Uniffi adds a codegen/build pipeline into Gradle for a surface we expect to keep < 30 functions; manual JNI is transparent and debuggable. Revisit Uniffi if surface grows past that.
- **Consequences:** JNI boilerplate in one module; signatures documented in docs/01-architecture/android-integration.md.
- **Date:** 2026-11-26.

## D-009 — Credential vault crypto: RustCrypto AES-256-GCM + Argon2id, pluggable KeyProvider (Phase 1)
- **Context:** Secrets must never be plaintext; Android Keystore wrapping on device, passphrase mode on desktop.
- **Alternatives:** SQLCipher (whole-DB encryption); Android Keystore-only (not cross-platform, key material opaque); app-level envelope encryption.
- **Selected:** Envelope encryption: vault master key (32B) wraps per-secret AES-256-GCM; master key provided by `KeyProvider` trait — `AndroidKeystoreProvider` (device), `PassphraseKeyProvider` (Argon2id, salted), `SoftKeyProvider` (tests only, explicitly non-production).
- **Reasoning:** No SQLCipher NDK build burden; audited RustCrypto primitives; whole-DB encryption unnecessary because DB holds only non-secret config + ciphertext blobs (schema separates `credential_metadata` from secrets).
- **Consequences:** Key loss = vault loss (documented in threat model); export requires explicit user action + re-encryption.
- **Date:** 2026-11-26.

## D-010 — Android baseline: minSdk 26 (Android 8.0), targetSdk/compileSdk 36
- **Context:** SDK platforms: android-36 only; build-tools 35.0.0/36.1.0; NDK 27.2.12479018.
- **Selected:** minSdk 26.
- **Reasoning:** Compose is comfortable at 26; covers the overwhelming majority of active devices; avoids legacy multidex/support-library paths.
- **Consequences:** No pre-8.0 support — recorded in known limitations when release docs are written.
- **Date:** 2026-11-26.

## D-011 — Test infrastructure: local OpenSSH server as first real target
- **Context:** No external servers provided. Local machine has openssh-server 9.6p1.
- **Selected:** Integration tests run against a local sshd on loopback (spawned/test fixture with dedicated key + port), not mocks.
- **Consequences:** Real SSH evidence possible on host; Android runtime verification needs a device/emulator — **external blocker, documented**, other work continues.
- **Date:** 2026-11-26.

## D-012 — Workspace growth discipline
- **Context:** Spec lists ~45 crates; directive forbids creating all crates without interfaces.
- **Selected:** Create crates only when their milestone arrives, each with defined public interface + tests. Phase 1 creates: `app-errors`, `app-events`, `app-db`, `settings-engine`, `credential-vault`, `connection-manager` (includes session manager + engine trait), `remote-studio-core` (cdylib + bridge).
- **Date:** 2026-11-26.

## D-013 — KeyProvider trait is synchronous
- **Context:** docs/05-security/credential-vault.md sketched `async fn master_key`; P1-03 implementation found no async producer among Phase-1 providers (Argon2 derive is CPU-bound sync; soft key is memory; AndroidKeystore arrives via JNI in P1-05 and can bridge either way).
- **Selected:** `fn master_key(&self) -> AppResult<SecretBox<[u8]>>` — sync trait, sync Vault methods. If a future provider (e.g. biometric-prompted Keystore) needs async, wrap it in a provider adapter instead of forcing every caller async.
- **Consequences:** Simpler P1 code and tests; Android path still open; spec doc updated to match implementation.
- **Date:** 2026-11-26.

## D-014 — eventPump is pull-based in P1
- **Context:** The Compose UI needs core events. A JNI callback-based push requires a JVM-attached thread + callback registration; in P1 no engine emits events at high frequency, and a stray callback thread before the runtime exists would be a correctness hazard.
- **Selected:** `eventPump(): String` drains up to 64 pending events per call into a JSON array (debug-format payloads in P1; typed JSON payloads land with P2 transports). UI polls while resumed. Callback-based async push (JNI `AttachCurrentThread` + listener interface) moves to P2 when SSH engines produce real event traffic.
- **Consequences:** No background pumping, no missed-thread edge in P1; UI must poll; drain cap bounds JNI string size.
- **Date:** 2026-11-26.

## D-015 — Vault KDF salt is persisted via the provider, not out-of-band
- **Context:** P1-05 runtime unlock must re-derive the Argon2id key across restarts, but `VaultHeader::new` wrote `kdf.algorithm="none"` with an empty salt, making unlock impossible without the caller remembering the salt (a latent bug found while wiring the JNI bridge).
- **Selected:** `KeyProvider::kdf_salt()` (default `None`) + `PassphraseKeyProvider` override returning `Some(salt)`; `Vault::create` overwrites `header.kdf` with `kdf_params_from(salt)` before persisting. Unlock reads the salt back from the stored header (`VaultRepo::load_header` → base64 decode) — no side-channel salt storage.
- **Consequences:** Cross-restart passphrase unlock works; soft providers keep `algorithm="none"`; header format unchanged (fields already existed). 23 vault tests stay green plus a new runtime unlock-across-reopen test path.
- **Date:** 2026-11-26.

## D-016 — sshd test fixture runs as root for password auth
- **Context:** D-011 requires real sshd integration tests. Password auth reads /etc/shadow: a non-root sshd gets EACCES (strace-verified), so passwords can never validate when spawned as the unprivileged build user. Pubkey auth works unprivileged, but P2-01's AuthFailed test needs password rejection semantics.
- **Selected:** SshdFixture spawns `/usr/sbin/sshd` via sudo (root), standalone flags: dedicated ed25519 host key, AuthorizedKeysFile + PidFile in a tempdir, PasswordAuthentication=yes, UsePAM=no, StrictModes=no, ListenAddress=127.0.0.1, OS-assigned port (TcpListener bind :0 probe). Test user `rstest` (created once via sudo useradd+chpasswd, password randomized per run) exercises password auth; authorized_keys with a generated client key exercises pubkey auth (P2-02).
- **Consequences:** Tests need passwordless sudo (present in the build env); documented in build-guide. sshd child killed on drop; tempdir cleanup removes keys.
- **Date:** 2026-11-26.

## D-017 — Username is a real column on connection_profiles (migration 0003), not auth_json
- Rationale: username is required for every network protocol, is NOT a secret, and Strict/TOFU + connect UX need it without an unlocked vault. Storing it in auth_json (encrypted ref payload) would (a) couple plaintext reads to vault unlock and (b) keep it invisible to SQL-level tooling/backups. auth_json stays secret-references-only.
- Schema: `ALTER TABLE connection_profiles ADD COLUMN username TEXT NOT NULL DEFAULT ''` — legacy rows load with ''; model validation (1..=64 after trim) rejects empty at load time, so stale rows error honestly instead of silently dialing as the wrong user. No fabricated backfill.
- Engine: `SshEngine` uses `profile.username` for all auth methods; P2-01's test-only hardcoded `rstest` helper is removed.

## D-018 — ssh-engine parks connection handles under the profile id
- `SshEngine::attempt` inserts the russh handle keyed by the profile id the manager passed in, not by an engine-private random id. `ConnectionManager::connect` keys registry/lifecycle/UI state by profile, so downstream consumers (TerminalService P2-04) claim `take_session_for_profile` deterministically. One handle parked per profile (a new attempt replaces a stale one).
- Rejected: returning session ids through `AttemptOutcome` — would change the shared `ProtocolEngine` trait for every engine just for SSH.
- Date: 2026-11-27.

## D-019 — TerminalService owns a private tokio runtime
- The JNI thread is a synchronous foreign thread; the core crate previously had no async runtime. `TerminalService::new` builds a dedicated multi-thread runtime (2 workers); each public method `block_on`s it.
- Rejected: pushing a runtime handle out to Kotlin — JNI signatures are fixed and Kotlin must stay logic-free; cost is one small runtime per process, acceptable for a UI service.
- Date: 2026-11-27.

## D-020 — Screen snapshots are plain text + geometry; colors come later
- `ScreenSnapshot` carries `text_lines` (attribute-stripped), cursor, grid size, scrollback length, drained event counts. The renderer grid holds full SGR attributes (P2-03); the P2-04 Compose view paints glyphs only.
- Rejected: per-cell colors in every snapshot — would triple the JSON payload for the first UI milestone; tracked as explicit follow-up, not silently dropped.
- Date: 2026-11-27.
## D-021 — TOFU trust: confirm-then-reconnect instead of a mid-handshake prompt
- **Context:** ssh-spec §3 + threat model T3 require explicit user acceptance of unknown host keys; P2-01 auto-accepted. russh's `check_server_key` is a synchronous bool callback inside the handshake — it cannot await a UI answer without a bridging redesign.
- **Alternatives:** (i) unconfirmed record + fail with `trust-pending` + UI confirm + reconnect-as-accept; (ii) interactive accept via oneshot channel bridged from JNI into the callback.
- **Selected:** (i).
- **Reasoning:** Honest and simple: nothing is trusted before an explicit user action; the pend error carries the recorded fingerprint so the UI can show it from the store; reconnect is a real handshake with the now-confirmed key. (ii) needs JNI→async bridging, cancellation semantics, and a second handshake path for marginal UX gain at this stage.
- **Consequences:** First connect to a new host always fails once (cost: one retry, no hidden trust); granularity is host:port across key types recorded for it; mid-handshake prompt remains a possible future upgrade (recorded, not silently dropped).
- Date: 2026-11-27.
## D-022 — exec startup shape and Eof ordering; session history in the manager
- **Context:** P2-06 needed a one-shot exec path (ssh-spec §35 exit-status gate) and the first history wiring for `session_history`.
- **Facts established by probe + wire trace:** (i) a session channel carries ONE startup — after `request_shell`, OpenSSH silently ignores `exec` (bytes land in the shell's stdin); (ii) OpenSSH sends EOF **before** EXIT_STATUS, so a pump that closes on Eof loses the exit code.
- **Selected:** `Startup` enum (`Shell` | `Exec`) with mutually exclusive requests; pump drains past Eof until Close; `TerminalEvent::Exited { code }` + `ScreenSnapshot.exit_code`. Session history is written by `ConnectionManager` (it already owns `Db`): row starts on successful connect, finishes on disconnect with `end_reason="user"`; failed attempts write nothing; byte counters stay 0 until per-channel accounting exists.
- **Rejected:** exec-via-PTY (`exec` after shell is ignored); writing history in `SshEngine::attempt` (engine lacks lifecycle endpoints — a parked handle's disconnect would never close the row); faking bytes counters.
- **Consequences:** exec and terminal modes cannot be mixed on one channel (each `open_exec` opens a fresh channel — fine, engine parks per profile and terminal/exec are separate lifetimes); history rows close only via `manager.disconnect` today (reconnect/lost paths close their rows in Phase 2 reconnection work).
- Date: 2026-11-27.

## D-023 — SFTP v3 realities: create-then-write, streamed copy, count-gated recursion, honest resume
- **Context:** P3-01..P3-03 over russh-sftp 2.4.0 against real sshd; the spec gates (byte-exact, resume, conflict) must be proven with the protocol's actual capabilities.
- **Facts established from source + wire:** (i) `SftpSession::write()` opens WRITE-only — new files need CREATE|TRUNCATE|WRITE (real NoSuchFile otherwise); (ii) sshd offers no copy extension → copy = real streamed byte copy through the client; (iii) OpenSSH readdir attrs carry numeric uid/gid — user/group NAMES are legitimately None; (iv) no posix-rename exposed in 2.4.0 (`rename` = plain SSH_FXP_RENAME); (v) no server-side hashing → checksum verification cannot be honest over SFTP v3.
- **Selected:** create_file via CREATE|TRUNCATE|WRITE; copy = client-side stream with post-close size verification; recursive delete counts the tree first and REQUIRES an exact caller-confirmed count (mismatch → ResourceLimit, tree untouched); resume = real partial-state resume (download: remote seek to local length; upload: APPEND after remote size) with post-transfer size reconciliation both sides — shrunken remote → conflict surfaced, never a silent restart; checksum → NotImplemented surfaced when requested.
- **Rejected:** fake resume (restart and claim resumed); implicit restart on size mismatch; faking owner/group names or checksum results.
- **Consequences:** editor save (P3-04) uses plain rename (POSIX on OpenSSH v3, documented non-atomic fallback); concurrency default 3 wired from settings in P3-05.
- Date: 2026-11-27.

## D-024 — VNC DES key = per-byte bit-reversal (not byte-order reversal)
- **Context:** The classic VNC challenge/response is DES over the 16-byte challenge with a key derived from the password. Two conventions circulate in old code: reverse the password bytes' order, or reverse the BITS within each byte. Only one matches real clients/servers on the wire.
- **Evidence:** offline probe (/tmp/rsdbg/probe4) implementing both variants and checking against a sniffed exchange (catonmat.net capture "browsers" + challenge 0cfd6b8c5c04b3e50140b9de339e0ddb): bit-reversal reproduces the captured response 44eefc4883bb95f1c082c3e298c36a4a exactly; byte-order reversal does not. Pinned as a unit test in rfb-protocol (vnc_auth::tests::reference_vector_matches).
- **Selected:** truncate password to 8 bytes, bit-reverse each byte, DES-ECB per 8-byte challenge half. des 0.9 (RustCrypto BlockCipherEncrypt; no openssl dependency).
- **Date:** 2026-11-27.

## D-025 — ZRLE: one zlib stream per 64×64 tile, encode via per-tile ZlibEncoder flush
- **Context:** RFC 6143 §7.7.4 requires each ZRLE tile to carry its own zlib stream; decoders reset inflate state at tile boundaries. A single concatenated stream compresses better and still round-trips against a symmetric single-stream decoder — but silently violates the wire format and would fail against every real server/client.
- **Facts established:** round-tripping against our own decoder does NOT prove conformance (symmetric bugs cancel — the single-stream bug passed our round-trip and was caught only by the independent python3-zlib grammar check, which also verifies tile-boundary stream endings).
- **Selected:** encode_rect wraps each tile in its own ZlibEncoder and emits finish()ed streams back-to-back; decode_rect inflates per tile via ZlibDecoder::total_in() to advance the compressed offset and asserts each tile's inflated bytes are fully consumed (grammar check per tile). flate2 rust_backend (no C toolchain dependency for Android cross builds).
- **Rejected:** single-stream "optimization" (wire-incompatible); per-tile `SyncFence`/stream reuse tricks that break the spec.
- **Date:** 2026-11-27.

## D-026 — VNC engine dispatch: ProtocolEngine + parked-handle claim, single shared service
- **Context:** `manager.connect` drives the lifecycle and dispatches by profile protocol; the VNC path must produce real connections, registry session ids, and history rows like SSH — without a second lifecycle implementation.
- **Facts established:** `VncEngine` cannot hold the caller's `SharedRuntime` (built at `Runtime::init` before any runtime reference exists in tests); a per-connect scope (set→run→clear guard) is the minimal honest binding. A `VncService::new()` created outside `Runtime::init` never receives engine dispatch — the manager talks to the registered instance only.
- **Selected:** `VncEngine implements ProtocolEngine` (mirrors SshEngine): `attempt()` = real TCP dial + VNC handshake with the vault password, parks `Arc<LiveVncHandle>` in `pending` keyed by profile id; `VncService::connect` runs the manager lifecycle, claims the parked handle (stamps the real registry session id while sole owner via `Arc::get_mut` before any clone), spawns the pump (JoinHandle stored; close aborts + publishes `Ended`). One `VncService` built at `Runtime::init`, shared with the bridge via `shared_service()`.
- **Rejected:** free-floating `VncService::new()` in tests/bridge (engine never dispatches to it — the P4-05 debug odyssey); OnceLock runtime binding (breaks the second `Runtime::init` in one process); base64 frame transport to Kotlin (raw `jbyteArray` RGBA is direct and cheaper).
- **Date:** 2026-11-27.

## D-027 — Phase 5 entry gate PASSED: ironrdp-tokio 0.12 compiles for aarch64-linux-android
- **Context:** rdp-spec.md and D-005 gate Phase 5 on a real Android cross-compile of ironrdp-tokio 0.12 (throwaway crate: `ironrdp-tokio = "0.12.0"`, `ironrdp = "0.17.0"`, one binary referencing `FramedRead`).
- **Verified (2026-11-27):** host build OK (1m09s); `cargo build --target aarch64-linux-android --release` exit 0 → `ELF 64-bit LSB pie executable, ARM aarch64 … interpreter /system/bin/linker64`. Two environment notes: plain `cargo ndk`-style `cc` linking needs the NDK wrapper as linker (`aarch64-linux-android35-clang`) plus `-L …/lib/clang/18.0.3/lib/linux/aarch64` for `libunwind.a` (workspace already builds the core cdylib via cargo-ndk, which handles this); `sspi 0.23` (CredSSP dependency) pulls aws-lc-rs — builds fine but adds NDK compile time; disk pressure was the only transient failure (0 bytes free mid-build, cleaned and retried OK).
- **Selected:** proceed with IronRDP 0.17 stack for Phase 5 (protocol engine crate), keeping the capability-matrix policy: nothing is TESTED without a real Windows endpoint; negotiation/TLS-handshake-level evidence only until then.
- **Consequences:** new crate `rdp-engine` at P5-01; Android release builds of the core must keep the linker flags working via cargo-ndk (verified: the workspace .so already cross-builds with the same NDK).
- **Date:** 2026-11-27.

## D-028 — russh loses its default `rsa` feature: picky pins pkcs1 to a conflicting exact version
- **Context:** adding `rdp-engine` (ironrdp-connector 0.12 → picky =7.0.0-rc.26 → pkcs1 =0.8.0-rc.4, exact-pinned) broke the workspace build: russh 0.65.4's default `rsa` feature pulls `pkcs1 ^0.8` (0.8.0) — resolver conflict, not a duplicate-version warning.
- **Facts established:** every key path in the project is Ed25519 (`Algorithm::Ed25519` keygen/load, sshd fixture `ssh-keygen -t ed25519`); the RSA feature is dead weight for us.
- **Selected:** russh = `default-features = false, features = ["ring", "flate2"]` in ssh-engine, sftp-engine, ssh-terminal (manifest-only fix, no code changes; full SSH suite re-run green).
- **Rejected:** downgrading picky (ironrdp pins it), vendoring russh, keeping `rsa` with a patch (divergence risk on every update).
- **Date:** 2026-11-27.

## D-029 — Runtime owns and exposes its VncService; process-static shared_service() is bridge-only
- **Context:** `vnc_service_connect_frame_input_close` failed ~50% of runs (also on pre-P5-01 baseline). Diagnostic: the engine fails with "vnc runtime not set" while the test's `last_attempt_error` shows a different service instance than the engine's (`svc ptr` mismatch).
- **Root cause:** both tests in the file call `Runtime::init`, which REPLACES the process-static `VNC_SHARED` via `set_shared_service`; when test B reads `shared_service()` after test A's init (cargo runs tests in parallel threads), B holds A's service while B's engine is bound to B's service — B's `RuntimeScope` sets `app_rt` on A's instance, B's engine reads its own → None → attempt fails nondeterministically.
- **Selected:** `Runtime` stores `vnc_service: Arc<VncService>` (the exact instance registered in the EngineRegistry) and exposes `pub fn vnc_service()`. Tests (and any in-process multi-runtime consumer) use `rt.vnc_service()`; the static `shared_service()` remains ONLY for the Android JNI bridge (one Runtime per process there).
- **Consequence:** "single shared service" in D-026 still holds per-runtime; the shared *static* is a bridge convenience, not a test contract. 6/6 consecutive green runs after the fix.
- **Date:** 2026-11-27.

## D-030 — rdp-engine compositor is a thin wrapper over IronRDP ActiveStage, not a second framebuffer
- **Context:** P5-02 needed a compositor + input mapping; IronRDP already ships `ActiveStage` (fast/slow-path state machines) + `DecodedImage` (RGBA framebuffer) + `ironrdp-input Database`. Duplicating them would fork protocol behavior.
- **Selected:** `SessionStage` owns `ActiveStage + DecodedImage + Database`; built BY VALUE from `ConnectionResult` (`StaticChannelSet` is not Clone — the connector hands the result over exactly once). Error mapping: Pdu/Encode/Decode → ProtocolViolation; FastPathBulkDecompression / InvalidBitmapSourceLength → ConnectFailed; `#[non_exhaustive]` catch-all → ConnectFailed; messages verbatim `rdp: `-prefixed.
- **IronRDP facts pinned by tests (compile-time verified in this repo):** `damage_regions` is cleared per `process` call and receives a Region for fast-path bitmap updates; every fast-path frame yields exactly one `ResponseFrame`. `bitmap_destination` requires the PDU rectangle dims to equal the declared width/height (mismatch → drop + recovery request). RDP6 planar 32 bpp wires BOTTOM-UP rows and MUST carry `BITMAP_COMPRESSION|NO_BITMAP_COMPRESSION_HDR` (no CompressedDataHeader on planar streams); the decoder preserves row order and `apply_rgb24(flip=true)` flips into the top-down framebuffer. `Database::apply`: KeyReleased on a fresh Database emits nothing; `WheelRotations` → `MouseEvent` (not MouseEventEx) with VERTICAL/HORIZONTAL|WHEEL_NEGATIVE + clamped units. 16 bpp conversion: r/b `(c*527+23)>>6`, g `(c*259+33)>>6`. Android letters are NOT XT-contiguous (Q..P=0x10..0x1D, A..L=0x1E..0x26, Z..M=0x2C..0x32).
- **Consequence:** IronRDP upgrades keep flowing through with zero compositor divergence; tests pin the wire facts we depend on.
- **Date:** 2026-11-27.
## D-032 — cliprdr is TEXT-ONLY with a NON-REENTRANT flag-driven backend; clipboard state lives in engine, policy in core
- **Context:** IronRDP 0.9's `Cliprdr` calls backend callbacks from INSIDE `Cliprdr::process()` (pump task); emitting PDUs reentrantly from a callback would borrow `ActiveStage` twice and deadlock. Clipboard state must be readable from JNI threads without taking the stage lock (the pump holds it for every frame).
- **Selected:** `ClipTextBackend` (engine) only records into `ClipTextState` (atomics + `Mutex<String>`, shared via one `Arc` between the backend, `SessionStage`, and core's `ClipTextHandle`); PDUs are emitted by `SessionStage::clipboard_drain` AFTER `process()` returns (pump step): `advertise_pending` → synthetic first copy (Capabilities + TemporaryDirectory + FormatList, MS-RDPECLIP 3.2.5.1), `submit_pending` → FormatDataResponse. Text only: `CF_UNICODETEXT`, UTF-16LE + CRLF + NUL on the wire, LF normalized in state, `MAX_CLIP_TEXT_BYTES` 1 MiB cap on responses (channel chunking would stall the pump on multi-MB pastes); empty local text answers a data request with an error response (spec: never leave a request unanswered). `clip_get` polls `take_paste_result` on the handle WITHOUT the stage lock (20 ms, bounded by the JNI timeout) — the pump needs the lock to process the inbound response.
- **Rejected:** reentrant `initiate_copy` from `on_request_format_list` (double borrow of `ActiveStage`, unverifiable); file redirection (STREAM_FILECLIP — not in scope, no test evidence path); storing clipboard state in core only (engine backend would need an app-db/core dependency — D-027 layering violation).
- **Fact pinned by test:** `submit_format_data` returns `not in Ready state` unless the handshake reached Ready — the engine test drives caps + MonitorReady + synthetic copy + FormatListResponse::Ok before any data PDU.

## D-031 — RDP TOFU records the first sighting at the SERVICE level, parsing the fingerprint from the verbatim rejection
- **Context:** the engine-level `tofu::TofuStore` verifier is called inside the rustls custom verifier (read-only, cannot touch app-db per D-027 layering); a first connection must still leave a durable trace so the UI can offer an explicit confirm (SSH parity, ssh-spec §3).
- **Selected:** `RdpTofuStore` (core) implements the engine trait over `KnownHostsRepo`; the SERVICE treats `HostKeyRejected` with the verbatim `trust-pending: new RDP host certificate fingerprint {hex}` message as the record trigger: the hex is parsed from the message tail and an UNCONFIRMED `known_hosts` row (`key_type = rdp-tls-spki`) is written BEFORE the error propagates. Confirm (KnownHosts UI) + reconnect is the accept mechanism. `lookup` is port-agnostic (the engine hands us host without port; a custom-port host must still find its confirmed sighting).
- **Rejected:** plumbing a writable store + fingerprint through the verifier error as structured data — the typed message is already the single source of truth (tls.rs formats it), and a second channel would drift from it.
- **Fact pinned by test:** `into_inner_no_leftover` on the X.224 `TokioFramed` debug-asserts when the confirm read over-reads into TLS bytes (server pipelining); `session.rs` carries the leftover into `TokioFramed::new_with_leftover` after `mark_as_upgraded`.
- **Date:** 2026-11-27.

## D-033 — remote `-R` is served through a Handler `forwarded-tcpip` queue; russh 0.65 has no forward-polling API
- **Context:** after `tcpip-forward` is accepted, OpenSSH opens `forwarded-tcpip` channels back to the client. russh 0.65.4 delivers these ONLY via `Handler::server_channel_open_forwarded_tcpip` (client/encrypted.rs:947; default impl accepts-and-drops) — there is no `Handle::next_forwarded_channel` or channel iterator.
- **Selected:** `SshHandler` carries `forwarded: Option<UnboundedSender<Channel<Msg>>>`; the override accepts (reply ok) then queues. `dial_for_profile_with_queue(profile, db, vault, Some(tx))` arms the queue BEFORE connect (channels can arrive any time after auth); `open_remote_forward(profile, …)` does its own fresh dial with the queue armed, sends the real `tcpip-forward` global request, and returns `RemoteForward { bound_address, bound_port, accepted, handle }`. `stop(self)` sends the real `cancel-tcpip-forward` through the owning handle; `spawn_pump(&mut self)` swaps the receiver out (`std::mem::replace`) so the pump task owns the drain while the handle stays callable for stop, and dials a FRESH local TCP per accepted channel (tokio `TcpStream` has no `try_clone`).
- **Rejected:** keeping a single parked session's handle and polling for forwarded channels (API does not exist); a select-loop in the handler writing straight to targets (targets must be chosen by the caller, not baked into the handler).
- **Fact pinned by test:** `remote_forward_roundtrip_then_cancel_stops_accepting` — real sshd binds port 0, server reports the real port, HTTP GET crosses the tunnel to an in-test HTTP server, and after `stop()` new connections to the bound port are refused.
- **Date:** 2026-11-28.

## D-034 — jump chains apply D-021 PER HOP; a hop's first sighting through the tunnel pends the whole chain
- **Context:** `connect_via_chain(db, vault, target, hops)` dials hop-1 as plain TCP, then hop N+1 via `channel_open_direct_tcpip` through the previous hop's handle + `client::connect_stream`. Each hop is a distinct SSH server with its own host key.
- **Selected:** every hop verifies with ITS OWN profile's policy (D-021) against the host:port AS DIALED AT THAT HOP; the verifier/auth sequence is the shared `authenticate()` path. A hop-2 first sighting (key seen for the first time THROUGH the tunnel) produces `HostKeyRejected` for the chain — the caller confirms (known_hosts UI) and re-runs; the second run accepts. This matches OpenSSH `ProxyJump` behavior (each hop is a normal ssh connection with its own known_hosts entry) and keeps TOFU legible per hop.
- **Rejected:** a single chain-wide policy keyed on the target host (masks per-hop identity); skipping verification for in-tunnel hops (defeats TOFU exactly where MITM is easiest).
- **Fact pinned by test:** `jump_chain_reaches_target_through_two_hops` — two chained real sshd instances; hop-2 pend → confirm → rerun → end-to-end shell channel through the chain.
- **Date:** 2026-11-28.

## D-035 — tunnel rules autosave the engine-resolved bind port; `bind_port = 0` means "resolve at open"
- **Context:** a local listener on port 0 gets an OS-assigned port; the UI needs to show it and the next open should prefer the same port instead of reshuffling. Persistence lives in app-db (`tunnel_rules`), the manager owns lifecycle only (repo convention).
- **Selected:** rules are stored with `bind_port = 0` = resolve-at-open. `open_for_handle`/`open_remote_for_profile` call `record_resolution({rule_id, bound_port})` after a successful open, writing the engine-reported port back to the row. Opens reuse it when free; the OS assigns a fresh port on conflict (bind is best-effort, never a hard requirement). Remote rules store `bind_port = 0` the same way — the server reports the bound port after `tcpip-forward`.
- **Rejected:** storing the resolved port in a separate runtime table (second source of truth); refusing `bind_port = 0` (forced port collisions make rules brittle).
- **Constraint honored:** russh `Handle` is not Clone, so one parked session serves ONE local/dynamic rule; the first enabled rule takes the handle and later ones need their own session. Remote rules always fresh-dial (D-033 queue-arming).
- **Fact pinned by test:** `successful_connect_autosaves_resolved_rule` — rule with `bind_port = 0` opened against real sshd; row re-read shows the actual listener port.
- **Date:** 2026-11-28.

## D-036 — ICMP is dgram-only with the KERNEL-assigned echo id; no raw/binary fallback
- **Context:** unprivileged ICMP on Linux = `SOCK_DGRAM`+`IPPROTO_ICMP`, gated by `net.ipv4.ping_group_range`. The kernel REWRITES the echo request's identifier with the socket's ephemeral local port — a pid-derived id matches nothing and reads 0 replies (root-caused live: pid id → 0/3 replies; `bind(0)+getsockname` id → 3/3).
- **Selected:** `bind(("0.0.0.0",0))` then `getsockname` → `u16::from_be(sin_port)` IS the id, used for both ping and traceroute (per-hop `IP_TTL` on the same socket). Missing capability → `AppError::PermissionDenied` + remediation hint naming the sysctl. No raw-socket path (needs root), no `ping` binary shelling (env-dependent behavior = dishonest diagnostics).
- **Rejected:** pid-as-id (kernel overwrites it); raw sockets (privilege escalation); invoking the ping binary (output parsing is a mock-tier lie for a diagnostics tool).
- **Fact pinned by test:** live sysctl widen → `icmp::` 7/7 (3/3 loopback replies, traceroute hop 1); default sysctl → honest PermissionDenied asserted. Restore `1 0` verified after the run.
- **Date:** 2026-11-29.

## D-037 — TLS inspect is Strict-or-TOFU; TrustFirst reports `verified:false` with full certificate facts
- **Context:** a mobile client often meets self-signed/private-CA hosts. The diagnostics surface must show WHY a chain failed and WHAT the host presented, without silently accepting.
- **Selected:** `TlsOptions::Strict` (default) requires PEM roots; missing/invalid roots or a failing chain → `ConnectFailed` (no bypass). `TrustFirst` = TOFU: the handshake completes without web-PKI verification and the result reports `verified:false` + subject/issuer CN (own ASN.1 parser over the DER), NotBefore/NotAfter (UTCTime 2-digit + GeneralizedTime 4-digit), `SHA256:<base64>` SPKI fingerprint (self-contained FIPS 180-4, NIST vectors tested), chain length — exactly the data the host-key confirm UI needs.
- **Rejected:** accepting self-signed silently; reporting only a boolean (no evidence = guessing); trusting system trust store implicitly on Android (bundle varies by device).
- **Fact pinned by test:** real rustls server with a self-signed cert — Strict → ConnectFailed; TrustFirst → `verified:false` + correct CN/fingerprint/validity facts.
- **Date:** 2026-11-29.

## D-038 — Serial console is deferred to Phase 7; the pty/termios call chain is pinned now
- **Context:** Phase 6 roadmap lists "mosh/telnet/serial decisions". A real serial console needs (a) a pty/termios plumbing that links on bionic and (b) an actual device. Both halves were probed, not assumed.
- **Facts (probed):**
  - `libc::openpty` does NOT exist for the android target (link: `undefined symbol: openpty`, NDK r27 aarch64-linux-android). glibc host links it fine.
  - The `posix_openpt(O_RDWR|O_NOCTTY)` → `grantpt` → `unlockpt` → `ptsname_r` → `tcgetattr` → `cfsetispeed/cfsetospeed(B115200)` → `tcsetattr` chain COMPILES AND LINKS on aarch64-linux-android (all resolve to `U …@LIBC` in the ELF). `ptsname_r` must be declared `extern "C"` (absent from libc 0.2.191's linux/android bindings).
  - Host reality: `/dev/ttyS0` exists but is `root:dialout 660` and the app user has no dialout group → honest `EACCES`/`PermissionDenied`. No `/dev/ttyUSB*`/`/dev/ttyACM*` devices and no USB-serial hardware is attached to the test host.
- **Selected:** defer the serial console to Phase 7 (USB host plumbing is a prerequisite that Phase 6 cannot test end-to-end). The proven bionic call chain and the `extern "C"` `ptsname_r` declaration are recorded here so Phase 7 starts from facts, not a fresh probe.
- **Rejected:** shipping a serial feature that can only ever return PermissionDenied on every reachable device (dishonest "TESTED" matrix row); emulating a serial device over a pty and calling it serial (mock-tier lie).
- **Date:** 2026-11-29.

## D-039 — `read_ms = 0` means NO inactivity disconnect; keepalive guards liveness instead
- **Context:** P7-01 monitor polls kept failing with "exec channel open failed: Channel send error" ~one poll interval apart. `SshEngine::client_config` had `inactivity_timeout = max(read_ms, 5 s)` — with the profile default `read_ms = 0` ("no read deadline") that became a hard 5-second idle teardown. russh 0.65 only resets the inactivity timer while `!keepalive_elapsed` (keepalive interval 30 s), so a parked handle died ~35 s after its last traffic regardless of keepalives. Fast-polling tests (500 ms/1.2 s) never exposed it; only the on-demand process list did.
- **Selected:** `read_ms == 0` → `inactivity_timeout: None`. Liveness stays guarded by the keepalive (interval + `keepalive_max = 3`): a dead peer drops within ~3 missed keepalives. A nonzero `read_ms` still caps a single read, unchanged.
- **Rejected:** raising the floor (e.g. `max(read_ms, 120 s)`) — keeps a magic idle kill for parked handles (monitor, tunnels, automation) that must survive idle; disabling keepalive — would let dead peers linger forever.
- **Date:** 2026-11-29.

## D-040 — `Runtime::monitor()` returns the same `MonitorService` instance on every call; `monitoring.poll_interval_s` is a UI poll-cadence knob only
- **Context:** an early draft rebuilt `MonitorService` inside the getter whenever the setting ≠ 5 s. The service OWNS the parked per-profile russh handles; a rebuild silently dropped every one of them → full TCP+auth re-dial per poll, and the two poll paths (UI cadence vs service suppression) fought over which interval was "real".
- **Selected:** the getter clones a single `Arc` created at `Runtime::init` (ptr-equality asserted in `init_wires_all_services`). Service-level back-to-back suppression uses the service's own `min_interval` (default 5 s); `monitoring.poll_interval_s` tunes the Kotlin `LaunchedEffect` cadence — clamped 2–600 by the settings def, so stored junk cannot force a 0-second hammer.
- **Rejected:** making the setting live-resize the service's suppression window — requires swapping the interval under locked states or rebuilding the service (both reintroduce the handle-drop bug) for no observable gain, since suppression already guarantees ≤1 round trip per interval.
- **Date:** 2026-11-29.

## D-041 — Test sshd fixtures are pinned alive (`mem::forget`), because sshd re-exec reloads host keys per connection
- **Context:** automation integration tests failed with Strict host-key pin mismatches: keyscan served the fixture fingerprint, then the connection pinned against the SYSTEM key. `SshdFixture::Drop` deletes the tempdir holding the generated host key; OpenSSH re-executes sshd per connection and the child re-loads host keys from disk → load failure → silent fallback to `/etc/ssh/ssh_host_ed25519_key`. Proven with a standalone sshd: keyscan before/after `rm -rf` of the key dir serves fixture-fp then system-fp.
- **Selected:** capture port/user/password/host_key_path into locals, then `std::mem::forget(sshd)` — the fixture (and its tempdir) intentionally lives for the process lifetime; leaked listeners are reaped by the sudo-kill helper between test runs.
- **Rejected:** `Box::leak` (style rule `rs-box-leak` forbids it; same semantics anyway), TOFU flow instead of Strict+pin (kept hitting key-changed from the same mechanism), copying the host key elsewhere on Drop (still racy against concurrent re-execs).
- **Date:** 2026-11-29.

## D-042 — `AutomationService` owns a tokio runtime; JNI calls `run_sync` (`rt.block_on`)
- **Context:** the JNI bridge is synchronous (`extern "system"`), but the engine's `run()` is async (russh). `Handle::try_current` juggling in JNI is fragile (no ambient runtime exists on a binder thread), and spawning onto a lazily-created runtime races shutdown.
- **Selected:** the service struct holds a 2-worker multi-thread `Runtime` built in the ctor; `run_sync()` = `rt.block_on(run(...))`. Mirrors the proven `MonitorService` pattern (M21).
- **Rejected:** a global lazy runtime (uncontrolled teardown vs `Core.close()`), making `run()` blocking natively (would force every caller into `block_on` and lose composability for the P7-04 scheduler ticks).
- **Date:** 2026-11-29.

## D-043 — Truncation is a stream-observer fact, not a `>=` guess: `ExecOutcome` carries explicit `truncated_stdout/stderr`
- **Context:** `exec_raw` stops copying a stream once `max_bytes` is reached; `total == MAX` is a LEGITIMATE outcome (command printed exactly 256 KiB), so the old service-side `total > MAX` check both under-reported (exactly-MAX output lost its final chunk silently — off-by-equal) and had no access to the real drop events inside the read loop.
- **Selected:** `ExecOutcome` gained `truncated_stdout: bool` / `truncated_stderr: bool`, set inside the loop at the moment bytes are discarded (`take < data.len()`, or len == cap with more data pending). `AutomationService` ORs the flags into `RunResult.truncated`; monitor's parser ignores them (additive struct change).
- **Rejected:** comparing `>= MAX` at the service (cannot distinguish "exactly MAX, nothing dropped" from "more existed"), returning raw byte counts and letting callers guess (every caller re-derives the same bug).
- **Date:** 2026-11-29.
## D-044 — Scheduled runs run-once catch-up anchored on the DUE boundary, and carry no variables
- **Context:** P7-04 interval scheduler. Three coupled questions: (a) when a tick finds a task overdue by N intervals, run N times? (b) is `next_run_at` computed from the due time or the completion time? (c) what do scheduled runs pass as `${var}` values?
- **Selected:** run-once catch-up with NO stacking — `next_run_at = due + interval·(⌊missed/interval⌋ + 1)` where `missed = max(0, now − due)`, computed and persisted BEFORE execution, so schedule position advances even for skipped/failed attempts and slow runs never drift the schedule. Scheduled runs carry an EMPTY variable map: a schedule cannot prompt; snippets with `${var}` record an explicit `skipped_confirmation` row (substitution errors are caller errors — `run()` records nothing there, the scheduler adds the honest row; transport/timeout failures are already recorded inside `run()` and are NOT double-recorded).
- **Rejected:** stacked catch-up (N executions for N missed intervals — a 10-minute dead device would fire a 60 s heartbeat 10× on resume); completion-anchored rescheduling (`next = done + interval` — cumulative drift, defeats interval semantics); asking the user for variable values at schedule time (UI scope creep, secrets at rest in task rows).
- **Consequence:** Doze deferral is benign by construction — a missed window collapses to one run at the next boundary; Doze honesty documented in `scheduler.rs` header (best-effort while the process lives, no foreground-service claim). Dangerous snippets still gated by `allow_scheduled_dangerous` per task; skipped confirmations are auditable history rows (exit_code NULL, empty output).
- **Reaping fact:** `scheduled_tasks.snippet_id` is `ON DELETE CASCADE` (migration 0005) — deleting a snippet removes its tasks at the DB layer (probe-verified against real `app_db::Db`); tick() keeps a defensive `task_delete` reaper for rows written outside the FK path.
- **Date:** 2026-11-29.

## D-045 — Alert hysteresis is a pure 2-breach FSM keyed per profile+metric; the event pump keeps ONE persistent receiver
- **Context:** P7-05. Three coupled questions: when does an alert fire, what identity does a disk alert have, and how do bus events reach Android?
- **Selected:** (a) FSM `Idle→Breached1→Open→OpenClear1→Idle`, pure `alert_transition(phase, breaching) -> (phase, Option<bool>)`: OPEN only on the SECOND consecutive breach, CLOSE only after two consecutive below-threshold polls, alternating values leave the phase untouched (flapping and duplicate notifications are impossible by construction, not by debouncing timers). (b) Every mount is its own key `disk:<mount>` — an alert on `/` is independent of one on `/data`; the UI-facing "worst disk" summary stays a UI concern. (c) `Core_eventPump` holds ONE persistent receiver per runtime in a `static Mutex<Option<Receiver>>` created on first call, drains bounded 64 per call as typed JSON — the previous per-call `subscribe_all()` dropped every event published between two pump calls (real defect found while wiring P7-05), and Debug-string payloads could not be parsed.
- **Rejected:** single "worst disk" alert key (masks per-mount recovery, ambiguous close); time-based debounce (hides the state machine, still flappy at the boundary); JNI push callbacks (needs a scheduled JNI-attach executor; pull at 250 ms is correct for a foreground app and matches the P1 bridge architecture — the stale P1 comment claimed callbacks were pending, the actual bug was receiver churn).
- **Consequence:** thresholds are settings (`monitoring.alert.{cpu,mem,disk}_pct`, 90/90/95) read per-profile with Global fallback at each poll; settings errors fall back to defaults rather than failing the poll. `None` metrics never evaluate — an Unavailable metric cannot fabricate a breach (spec §11). Kotlin notification id = `"$profileId|$metric".hashCode()`: open never duplicates, close always clears.
- **Date:** 2026-11-29.
- **Amendment (2026-11-30, review):** shipped `9490bd0` violated (b) — `evaluate_alerts` evaluated only the WORST `disk_rows` row, freezing every other mount's FSM (`/` could never close while `/data` was high). Fixed: every row evaluated under its own `disk:<mount>` key; independence pinned by `every_mount_evaluates_and_closes_independently`. Also review-fixed in the same pass: `monitor_service()` bridge wiring now actually attaches the bus (BLOCKER), `nativeClose` resets all statics, scheduled-run timeout honors `automation.timeout_ms` via `with_settings`, automation wire timestamps renamed `*AtS` (they were always seconds). Reviewer's "task ids interpolate `now_ms`/`snippet_id`" finding rejected as nonexistent (A-36; generator is urandom `task-{:016x}`).

## D-038 amendment — serial console final status at Phase 7 close-out
- **Status:** still DEFERRED. The Phase 7 plan tasked P7-05 only with recording the final status here. Facts are unchanged from D-038 (probed): `libc::openpty` does not link on bionic (NDK r27), the `posix_openpt`→`tcsetattr` chain was pinned, host `/dev/ttyS0` is `root:dialout 660` (EACCES for the app user). No device with USB-host serial hardware was available in Phases 6–7 and no Android-side pty crate exists to reuse; shipping would have been an untestable stub.
- **Disposition:** Phase 8 candidate. Prerequisites when picked up: (1) openpty shim against bionic's `posix_openpt`+`grantpt`+`unlockpt`+`ptsname_r`, (2) USB-serial device enumeration (`/dev/ttyUSB*`/`/dev/ttyACM*`) + Android USB permission request, (3) a physical device to test against. Until then the feature stays out of the UI.
- **Date:** 2026-11-29.

## D-046 — Settings Center: UI state lives in app-db; export/import is validate-all-then-apply and never carries SecretRef
- **Context:** P8-01. Three coupled questions: where do favorites/recently-changed live, what does an export contain, and what does an import do when entry #7 is invalid?
- **Selected:** (a) `settings_favorites`/`settings_recent_changes` (migration 0006, `SettingsUiRepo`) — values stay owned by settings-engine tables; UI state is app state, so it follows the repo convention (all SQL in app-db). The engine records recent-changes itself inside `set()` (Global scope only) and drops them on `reset`/`reset_all_global`/`reset_category` — the UI cannot forget to track a write path. (b) Export is `{format:1, globals, servers}` where SecretRef-typed settings are EXCLUDED entirely (an unencrypted export file must not leak secret identity/shape). (c) Import validates EVERY entry against the registry before applying anything — unknown id, mis-typed value, SecretRef entry, or missing profile aborts with a typed error naming the first offender and ZERO rows applied (engine-level transactional semantics; a cross-call DB transaction would need a new app-db API and buys nothing for a UI-only flow).
- **Rejected:** engine-side favorites table (couples presentation into settings-engine's value contract); per-entry best-effort import with a partial-apply report (silent half-state is worse than an explicit abort; the user can fix the doc and retry); carrying secret ids in exports (even as opaque strings, they advertise vault contents).
- **Consequence:** JNI `settingsExport`/`settingsImport` round-trip values only; favorites/recent never leave the device. Per-server rows are exported/imported but the editing UI stays global-scope (honest gap, recorded in FEATURE-MATRIX row 36).
- **Date:** 2026-11-30.

## D-047 — Diagnostics: dedicated subscriber thread with a subscribe handshake; cap enforced in DB; severity keyed on the wire tag
- **Context:** P8-02. Where does the persisted error log get written from, who enforces the cap, and how are severities derived without an enum↔tag reverse map?
- **Selected:** (a) The subscriber is a dedicated OS thread running its own current-thread tokio runtime (NOT a task on the app runtime): it must persist errors regardless of session machinery lifecycle, and `spawn` HANDSHAKES back (mpsc ping after `bus.subscribe` returns) so a publish issued immediately after init is guaranteed observed — the test caught the subscribe race. (b) The cap (2 000 rows) is enforced in the DB (`trim_to` after every insert); the bus's own 512-drop-oldest cap only bounds in-memory backlog. (c) Severity is keyed on the wire tag string (`error_code_tag` output — `InvalidInput/AlreadyExists/ProfileInvalid/PermissionDenied` = info-class, `NotFound/Timeout/Cancelled/SessionLimit/ResourceLimit` = warn-class, everything else = error-class) instead of `ErrorCode`: the event carries the tag, and there is no `from_tag` reverse mapping (adding one would duplicate the tag table). `logging.level` (Global enum, default `warn`) filters at capture time: at `error` only error-class is stored, at `info` warn+error-class, at `debug` everything.
- **Rejected:** severity mapping on `ErrorCode` (no reverse map exists; mapping in the bridge would scatter policy); tokio task on the shared runtime (service dies with runtime teardown ordering); publishing from retry loops (would flood the log with transient failures — publish sites are the 47 bridge wrapper `throw_error` calls only). Profile/session attribution: the bridge boundary has no session registry, so `throw_error` rows carry `profile_id: None`/`session_id: None` — an honest gap; the columns and UI detail dialog are ready for future attribution.
- **Consequence:** JNI `diagnosticsLogs`/`diagnosticsClear` are the only UI access path; `logging.level` changes apply to NEW captures only (no back-rescoring); rows survive app restarts (app-db).
- **Date:** 2026-11-30.

## D-038 amendment (2) — serial console re-probe at Phase 8 (2026-11-30)
- **Status:** still DEFERRED — but the prior evidence was WRONG in one load-bearing claim, and the re-probe corrects it. P8-03 acceptance option (b) is satisfied with fresh probe evidence; no partial shipping.
- **Corrected fact (a):** the Phase 7 claim "no NDK in the dev VM" was false — `/home/agentuser/android-sdk/ndk/27.2.12479018` (NDK r27, clang 18.0.3) exists and was used for a REAL aarch64-linux-android gate probe this time: (1) the whole pinned chain `posix_openpt(O_RDWR|O_NOCTTY)`→`grantpt`→`unlockpt`→`ptsname_r`→`tcgetattr`/`cfsetspeed(B115200)`/`tcsetattr` cross-compiles and links against bionic with `-Wl,--fatal-warnings`, exit 0 (API 26 probe); (2) all 7 symbols are `T`-exported by bionic `libc.so` at API 24, 26, 30 AND 33 (`llvm-nm -D` per API sysroot); (3) `remote-studio-core` `cargo check`/`build --release --target aarch64-linux-android` exit 0 (with `CC_aarch64_linux_android`/linker env), producing `libremote_studio_core.so` with **78 `Java_dev_remotestudio_core_Core_*` exports exactly matching the 78 `external fun`s in `Core.kt`** (symbol-set diff empty) — the host↔JNI surface is now CI-build-provable, not just claimed. **The bionic-linkage claim in D-038 (that `libc::openpty` fails to link) was therefore never the real blocker either** — the chain links fine; what failed historically was only `libc`'s `openpty` convenience wrapper, which the pinned chain already avoids.
- **Confirmed fact (b):** the REAL blocker is unchanged and external to the code: no USB-serial device path exists anywhere in this environment — no `/dev/ttyUSB*`/`/dev/ttyACM*`, `lsusb` lists only root hubs (no USB-host serial hardware, no physical Android device with OTG serial). `/dev/ttyS0` remains `root:dialout 660` (EACCES for the app user). The feature cannot be exercised end-to-end: no real peer, no Android USB-permission flow, no on-device behavior.
- **Disposition:** serial console stays out of the UI. The engineering prerequisite list in the previous amendment is now REDUCED: item (1) is DONE-and-verified (the pinned chain is bionic-viable and the bridge surface compiles + exports 78/78 on aarch64), so the only remaining prerequisites are (2) USB-serial enumeration + Android USB-permission request and (3) a physical device with serial hardware to test against. When those exist, `serial-engine` can be built against the pty-backed host fixture without re-litigating the toolchain.
- **Date:** 2026-11-30.

## D-048 — Session defaults resolve with override-ONLY semantics (P8-04)
- **Decision:** `effective_timeouts` applies a `connections.*` value ONLY when a stored row exists for that id (checked via `has_any_override` per id); missing or corrupt rows fall back to the profile's own timeouts. `handshake_ms` is a dial-only `Option<u64>` on `TimeoutConfig` — never persisted, never round-tripped through profile storage.
- **Rationale:** a settings default must never silently override an explicit per-profile timeout the user configured; only a deliberate stored override does. Corrupt rows fail open to profile values (session still connects) instead of refusing dial.
- **Cleanup:** `connection.keepalive.interval` def deleted — duplicate of `connections.keepalive_interval_s`, no remaining consumer.

## D-049 — Vault auto-lock policy stays entirely with the timer (P8-05)
- **Decision:** one knob `security.lock.auto_lock_s` (0–3600, 0 = off). A 1 s ticker thread locks after idle ≥ threshold; idle resets only via `Runtime::note_vault_activity()` (secret CRUD + UI feed). `onStop` (backgrounding) counts as activity, NOT as a forced lock; `LockStateChanged` is not activity.
- **Rationale:** `vault.auto_lock_on_background` (spec placeholder) would be a duplicate knob racing the timer; corrupt settings fail closed to the 300 s default; the app already locks on the next activity check past the deadline.

## D-050 — Editor bridge refuses oversize opens instead of truncating or buffering (P8-06)
- **Decision:** `sftpEditOpen` downloads through `EditorSession::download` into `temp_dir()/rs-edit` and rejects with `InvalidInput` when the remote size exceeds the effective `editor.max_bytes`; bytes already transferred are discarded. One session per profile in a static map, replaced on re-open, consumed on save (retry = fresh open). Conflict strings map 1:1 onto `ConflictAction`.
- **Rationale:** enforcing after download keeps the check at the single choke point the engine already returns metadata from; the editor is for text files, so a 1 MB default with a hard 64 MB ceiling is honest headroom, not silent memory growth.
- **Date:** 2026-12-01.

## D-051 — WAL `synchronous=NORMAL` instead of FULL (P9-02)
- **Decision:** `app-db::Db::init_conn` sets `PRAGMA synchronous=NORMAL` after `journal_mode=WAL`. Vault KDF parameters stay at the spec values (Argon2id m=64 MiB, t=3, p=1) — the measurable init cost there is mandatory security work, not overhead to tune away.
- **Rationale:** in WAL mode NORMAL is fully consistent across application crashes/process kills; only an OS-level or power failure can lose the tail of the most recent commits, and every table holds reconstructible state (settings, session history, diagnostics, profiles) rather than ledger-grade records. FULL's per-commit fsync measured 2.7 ms per DDL commit and 11–16 ms for the 7 fresh migrations; NORMAL yields 2.4 ms and 1.5 ms respectively, and `Runtime::init` cold p50 126.2 → 115.2 ms (release, 2-CPU VM). A `verify_pragma` probe confirmed the connection reports `synchronous=1`.
- **Date:** 2026-12-01.
