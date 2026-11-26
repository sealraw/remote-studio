# Configuration Precedence — Remote Studio

Normative summary (details: settings-schema.md).

```
                ┌────────────────────────┐
                │  registry defaults     │  code-defined, validated
                └───────────┬────────────┘
        overridden by       ▼
                ┌────────────────────────┐
                │  protocol profiles     │  per-protocol rows
                └───────────┬────────────┘
        overridden by       ▼
                ┌────────────────────────┐
                │  server overrides      │  per-profile rows
                └───────────┬────────────┘
                    effective value
```

- Resolution is per-setting; partial overrides mix (server may override only `terminal.font.size` and inherit the rest).
- Server rows are written only by explicit server-scope edits; global/protocol writes never modify them.
- Security-classified settings (`security.*`, `vault.*`) cannot be weakened below default policy by import; import of weaker values is rejected with report.
- Effective-value reads are used by consumers; consumers never read raw scopes directly (enforced by API design: scope access is pub(crate)).
