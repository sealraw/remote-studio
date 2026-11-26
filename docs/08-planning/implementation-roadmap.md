# Implementation Roadmap — Remote Studio

Phases per MASTER-PROMPT §23; task detail lives in IMPLEMENTATION-PLAN.md.

| Phase | Scope | Gate to exit |
|---|---|---|
| 0 Discovery/Architecture | docs, audits, decisions | control files + docs synced; decisions D-001…D-012 recorded |
| 1 Foundation | workspace, errors, events, db, settings, vault, connection/session manager, Android shell + bridge, cross-build | all P1 tasks green incl. cross-compile + APK assemble |
| 2 SSH | russh engine, auth, host keys, terminal emulator+UI | real sshd integration suite green |
| 3 SFTP | engine, file manager, transfers, editor | real sshd SFTP suite green |
| 4 VNC | RFB, TCP, WS/WSS, framebuffer, input | RFB fixture + WS reassembly suites green |
| 5 RDP | IronRDP evaluation gate → integration | gate decision recorded; supported matrix only |
| 6 Network | tunnels, SOCKS5, jump hosts, diagnostics, mosh/telnet/serial decisions | per-feature tests |
| 7 Monitoring/Automation | collectors, alerts, snippets, scheduler | parser + execution suites green |
| 8 Advanced Settings | full catalog UX, profiles, import/export, backup | settings application tests green |
| 9 Optimization | perf/memory/battery/lifecycle hardening | benchmarks vs baseline |
| 10 Release | APK, reports, docs | release-checklist complete |

External dependencies that gate specific phases: device/emulator (runtime verification, any phase), Windows host (P5 full), real VNC server (P4 stronger gate). Work continues around them per directive §12.
