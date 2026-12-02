# Known Limitations — Remote Studio

Living file; refreshed at Phase 10 release close-out (2026-12-02).

## Current (project level)

- **No Android device/emulator in this environment** — runtime behavior (Activity launch, touch, IME, notifications on-device, Keystore provider, biometrics, `System.loadLibrary` on a live JVM) is explicitly NOT claimed. Everything short of a device is verified: JNI symbol sets match Kotlin externs (78/78 nm-verified per ABI), APK packaging + signature (v2/v3 apksigner, cert SHA-256 `6804e26d…`), 431 workspace tests incl. real-sshd/real-telnetd/RFB-fixture protocol suites. FEATURE-MATRIX rows 38/39 stay BLOCKED/PARTIAL until hardware exists.
- **RDP real-session evidence needs a Windows host** — engine, compositor, input, cliprdr codec, bridge and TOFU are all tested (P5-01…P5-04); live NLA exchange + framebuffer against a real server stays Unverified (FEATURE-MATRIX rows 27–30).
- **Serial console deferred (D-038, re-probed P8-03)** — bionic pty chain links clean (7/7 symbols API 24–33), but no `/dev/ttyUSB*`/`/dev/ttyACM*` and no physical device exists here; no end-to-end path testable.
- **No dedicated log-redaction test** — redaction exists by construction (`secrecy::SecretBox` Debug-redacted, zeroized, no Display; diagnostics stores typed error strings only), but a scan-the-logs-for-secrets test was never written (security-test-plan T7 row).
- **No audit-log trail** — auth failures/host-key decisions/vault ops surface via typed errors + persisted diagnostics (P8-02), but the decision-grade audit-log feature (row 49) was not built.
- **No property-based/fuzz harness** — protocol parsers (RFB, terminal, telnet, RDP PDUs) pin truncation/split-chunk/malformed cases with targeted tests; no proptest/fuzz campaign exists.
- **VNC verified against the real RFB fixture only** — interop with third-party servers (TigerVNC etc.) pending.
- **Mosh, plugin system, cloud sync: deferred** (FEATURE-MATRIX rows 31/50/52). Profile edit/delete + key-auth UI remain open (row 53).

These rows will be superseded by concrete verified results when the dependencies become available.
