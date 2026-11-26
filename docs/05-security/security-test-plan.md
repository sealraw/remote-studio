# Security Test Plan — Remote Studio

Executable checks (each maps to threat-model IDs). Status: NOT STARTED → grows per phase; this file records what exists.

| Test | Threat | Phase | Status |
|---|---|---|---|
| Vault round-trip + tamper + wrong-pass + swap-attack + zeroize + plaintext-absence scan | T2, T7, T8, T14 | P1 | PLANNED |
| Known-hosts mismatch hard-fail; TOFU accept persists; strict mode rejects unknown | T3 | P2 | PLANNED |
| TLS invalid-cert rejection (WS/WSS); pinning match/mismatch; explicit trust recorded | T4 | P4 | PLANNED |
| Log redaction: secrets absent from all emitted log lines (test scans captured logs) | T7 | P1 | PLANNED |
| Settings import cannot weaken security.* / vault.* below defaults | T9 | P1 | PLANNED |
| Automation confirmation gate blocks unapproved dangerous runs | T13 | P7 | PLANNED |
| Audit events written for auth failures, host-key decisions, vault ops | T14 | P7 | PLANNED |
| Oversized/malformed protocol data handling (RFB/terminal fuzz inputs, proptest) | T6 | P2/P4 | PLANNED |
| Auto-lock: vault locked after background (unit at engine level; device-level manual test later) | T1 | P1/P10 | PLANNED |

Evidence rules: a security test passes only with recorded command output; no simulated results.
