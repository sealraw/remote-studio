# Compatibility Matrix — Remote Studio

## Build targets
| Target | Purpose | Status |
|---|---|---|
| x86_64-unknown-linux-gnu | dev/test host | VERIFIED (toolchain probe) |
| aarch64-linux-android | device ABI | PLANNED P1-05 (cross-build gate) |
| x86_64-linux-android | emulator ABI | PLANNED P1-05 |

## External systems
| System | Version | Test basis | Status |
|---|---|---|---|
| OpenSSH server | 9.6p1 (local) | loopback integration | PLANNED P2 |
| RFB/VNC server | fixture + real (TigerVNC class) | protocol | BLOCKED for real server (none available) |
| Windows RDP host | — | real NLA/TLS tests | BLOCKED (no host) |
| Android runtime | 8.0+ (minSdk 26) | device/emulator | BLOCKED (no device) |

Compatibility claims are added only with evidence rows.
