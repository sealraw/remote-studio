# Testing Strategy — Remote Studio

## Pyramid
1. **Unit** (every crate): validators, state machines, parsers, precedence, crypto round-trips. Fast, hermetic.
2. **Integration** (cross-crate + real peers):
   - SSH/SFTP: local sshd (D-011) with fixture scripts (dedicated port, test key, per-test user config where needed).
   - WS: local tokio-tungstenite server fixture; WSS with generated self-signed cert.
   - VNC: real RFB server fixture (protocol peer) — Phase 4.
   - RDP: IronRDP asset-level tests; real Windows host when available (external blocker documented).
3. **System**: Android cross-build per milestone; APK assembly; (runtime on device — blocked, documented).
4. **Security**: security-test-plan.md mapping.
5. **Performance**: Criterion benchmarks for emulator/encoding hot loops (Phase 2+ baselines before optimization — no premature tuning).

## Rules (binding)
- No mocks as protocol-compat evidence; fixtures are real protocol peers.
- Failing-before/passing-after for bug fixes; regression tests kept.
- `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace` gates per commit milestone.
- Deterministic tests: no wall-clock sleeps where avoidable (tokio time); unique ports via port-pool helper to avoid conflicts.
- Known-gaps recorded per milestone in verification-report.md.

## CI-style loop (local)
`scripts/check.sh` (added with workspace): fmt → clippy → test; called before every milestone commit.
