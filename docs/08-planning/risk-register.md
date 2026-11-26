# Risk Register — Remote Studio

| # | Risk | Likelihood | Impact | Mitigation | Status |
|---|---|---|---|---|---|
| R1 | aws-lc-rs (russh default) fails to cross-compile for Android NDK | Med | High (P2 blocked) | Early P2 gate build; fallback `ring` feature; worst case vendored aws-lc-lab via cargo-ndk flags | OPEN — gate scheduled P2 entry |
| R2 | IronRDP Android build/API gaps | Med | High (P5) | Compile gate at P5 entry (D-005); RDP remains honestly Unsupported if gate fails | OPEN |
| R3 | No device/emulator → runtime claims impossible | Certain (now) | Med | APK + cross-build verification only; runtime items stay unverified; documented | OPEN (external) |
| R4 | 2-core/8GB host slows heavy builds (bundled SQLite, aws-lc-rs) | Med | Low | Incremental builds, shared target dir, no duplicate ABIs per iteration | OPEN |
| R5 | Android background-kill breaks long sessions | High (platform) | Med | Foreground service (P7), reconnect policy, honest UX; no false continuity promises | PLANNED |
| R6 | Keystore provider untestable on host | Certain | Low | Trait boundary + Soft/Passphrase providers tested; device test checklist prepared | OPEN (external) |
| R7 | Scope creep vs 45-crate spec | Med | Med | D-012 growth discipline; crates only at phase entry | OPEN |
| R8 | WS-RFB subtle reassembly bugs | Med | High | Contract tests at arbitrary split offsets; property tests | PLANNED P4 |
| R9 | Emulator (terminal) correctness vs real apps | Med | Med | Real vim/top over sshd test; ANSI suite; fix-on-failure | PLANNED P2 |
