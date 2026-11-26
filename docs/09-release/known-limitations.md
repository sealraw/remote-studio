# Known Limitations — Remote Studio

Living file; updated whenever a capability gap is confirmed.

## Current (project level)
- Android runtime behavior (touch, IME, notifications, Keystore, lifecycle) unverifiable in this environment — device testing pending; related features never marked VERIFIED.
- No external Windows host → RDP limited to library-gated evaluation; advanced RDP capabilities remain Unsupported/Unverified until tested.
- No real external VNC server available → VNC verified against real RFB fixture (protocol peer) + code-level conformance; interop with e.g. TigerVNC pending.
- Mosh/Telnet/Serial, plugin system, cloud sync: deferred (FEATURE-MATRIX).

These rows will be superseded by concrete verified results when dependencies become available.
