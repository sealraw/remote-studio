# Threat Model — Remote Studio

Method: STRIDE-lite per asset. Every threat gets a mitigation or an explicit residual risk.

## Assets
A1 credentials (passwords, keys, tokens) · A2 connection profiles · A3 session data streams · A4 known-hosts/trust store · A5 settings/config · A6 logs/audit · A7 vault keys · A8 clipboard.

## Threats & mitigations

| # | Threat | Class | Mitigation | Residual |
|---|---|---|---|---|
| T1 | Stolen device, unlocked app | Spoofing/info disclosure | Auto-lock (settings), vault locked in memory-locked state; on Android, Keystore-bound master key + biometric gate where enabled | Attacker with unlocked screen has session access (documented) |
| T2 | Stolen device, app storage | Info disclosure | All secrets AES-256-GCM encrypted; master key Keystore-wrapped (device) — offline extraction infeasible without key | Passphrase mode weaker than Keystore mode (user-informed choice) |
| T3 | MITM on SSH first connect | Spoofing | Host-key TOFU with explicit fingerprint confirmation; mismatch = hard fail; strict_known mode available | First-connect trust decision rests on user verifying fingerprint |
| T4 | MITM on TLS (WSS/RDP) | Spoofing | rustls webpki validation default; pinning per profile; exceptions require explicit UI trust event, persisted, revocable | — |
| T5 | Malicious proxy/gateway | Info disclosure | Proxy config per-profile, credentials vault-held; WS/WSS validation identical to direct | Traffic visible to proxy (inherent) |
| T6 | Compromised remote server | Tampering | Terminal output rendered only (no shell interp); downloads never auto-executed; clipboard sync opt-in; monitoring commands read-only | Session data itself is exposed by nature of use |
| T7 | Credential leakage via logs | Info disclosure | Redaction layer: SecretString never Display/Debug-logged; tracing filters; log tests assert absence | — |
| T8 | Credential leakage via bridge/memory | Info disclosure | zeroize on drop; secrets passed across JNI as char[] with explicit wipe; no secrets in JSON events | GC copies on Android side (documented, Keystore mode limits exposure window) |
| T9 | Malicious imported config | Tampering | Import validation; unknown ids skipped-with-report; security settings cannot be weakened; OpenSSH ProxyCommand never executed | — |
| T10 | Malicious plugin (future) | Elevation | Plugin system DEFERRED; when designed: restricted permissions, no default vault access (spec §14.15) | — |
| T11 | Session hijack locally | Spoofing | SessionIds internal; bridge surface requires app identity (same UID); auto-lock locks bridge calls | Rooted-device scenarios out of scope (documented) |
| T12 | Log leakage to diagnostics export | Info disclosure | Export excludes vault categories; redaction at write-time | — |
| T13 | Unsafe automation | Tampering/DoS | Dangerous flag + per-run confirmation; sudo interactive; bounded output | User-approved destructive commands are user-responsibility |
| T14 | DB tampering | Tampering | integrity_check on open; backups; audit events for sensitive ops | Physical attacker with unlocked device can modify app data (documented) |
| T15 | Clipboard eavesdrop | Info disclosure | auto-clear timer (default off, user opt-in), clipboard redaction from logs | Other apps can read clipboard on older Android (platform limitation, documented) |

## Security policies (summary — security-policies.md details)
- Defaults safe: no bypass flags exposed; exceptions are explicit, recorded, revocable.
- No custom crypto (RustCrypto/audited only).
- Android permissions minimized; foreground service only with active sessions (Phase 7).
