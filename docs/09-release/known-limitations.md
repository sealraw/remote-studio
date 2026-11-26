# Known Limitations — Remote Studio

Living file; updated whenever a capability gap is confirmed.

## Current (project level)
- Android runtime behavior (touch, IME, notifications, Keystore, lifecycle) unverifiable in this environment — device testing pending; related features never marked VERIFIED. P1-05 verified everything short of a device: cross-compiled .so + exported JNI symbols (`nm -D`) + APK packaging (`unzip -l`); `System.loadLibrary`/Activity flow on a live system is explicitly NOT claimed.
- JNI event delivery is pull-based in P1 (`eventPump(): String?`, ≤64 events/call, debug-format payloads — D-014); callback push + typed JSON payloads arrive with P2 transports. Profile/connect JNI surface lands with P2 (P1 exposes none of it).
- Settings writes through the bridge are global-scope only in P1; per-protocol/per-server scope UI arrives with the P2 settings screens.
- No external Windows host → RDP limited to library-gated evaluation; advanced RDP capabilities remain Unsupported/Unverified until tested.
- No real external VNC server available → VNC verified against real RFB fixture (protocol peer) + code-level conformance; interop with e.g. TigerVNC pending.
- Mosh/Telnet/Serial, plugin system, cloud sync: deferred (FEATURE-MATRIX).

These rows will be superseded by concrete verified results when dependencies become available.
