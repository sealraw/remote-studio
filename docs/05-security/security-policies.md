# Security Policies — Remote Studio

Binding defaults (deviations only via explicit, recorded user decisions):

1. **Host identity**: SSH host-key verification mandatory; unknown key → explicit confirm (TOFU) or reject per policy; mismatch → fail. TLS validation on; pinning supported; no "trust-all" option exists.
2. **Secrets**: only vault storage; no plaintext paths; export only encrypted + explicit; auto-lock defaults on (background); clipboard auto-clear opt-in; log/audit redaction at write time.
3. **Network**: TLS 1.2+ (rustls defaults); SSH algorithm preferences follow library defaults (no weakened cipher enablement); proxy auth credentials vault-held.
4. **Automation**: dangerous flag + confirmation; no auto-execution of downloads; no silent sudo.
5. **Plugins**: deferred; when introduced — least privilege, no implicit vault access.
6. **Android**: minimal permissions; foreground service only with active user-visible sessions; notification permission requested contextually.
7. **Logging**: default level info; secrets never logged (redaction layer + tests); diagnostics export excludes vault/audit-sensitive categories.

## Security test plan pointer
security-test-plan.md enumerates executable checks mapped to threats T1–T15.
