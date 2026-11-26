# Integration Tests — Remote Studio

Concretely planned/implemented suites (updated as they land).

| Suite | Target | Status |
|---|---|---|
| `app-events` bus semantics | — | PLANNED P1 |
| `app-db` migrations + repos | SQLite file | PLANNED P1 |
| `settings-engine` precedence + application hooks | tempdir DB | PLANNED P1 |
| `credential-vault` crypto suite | tempdir DB | PLANNED P1 |
| `connection-manager` lifecycle w/ loopback engine trait impl | in-process | PLANNED P1 |
| SSH auth + host-key + PTY | local sshd | P2 |
| SFTP ops + resume + queue | local sshd | P3 |
| RFB handshake/encodings vs fixture | local RFB fixture | P4 |
| WS/WSS stream reassembly vs WS server fixture | local | P4 |
| RDP negotiation/TLS level | IronRDP assets | P5 |

Each suite = `tests/*.rs` in owning crate or top-level `tests/` for cross-crate.
