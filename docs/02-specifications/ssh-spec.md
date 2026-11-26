# SSH Spec — Remote Studio (Phase 2 target)

Engine: `ssh-engine` on russh 0.65 (D-004). Status: PLANNED — nothing here is implemented yet; this is the contract Phase 2 must satisfy.

## Connection & auth pipeline

1. Resolve host (respect IP-version preference settings), open transport (TCP; optional SSH-over-proxy in Phase 6).
2. Version exchange; algorithm negotiation (cipher/KEX/MAC preference lists from settings, server-limited intersection; never disabling host-key verification).
3. Host key: fingerprint computed (SHA-256 base64); policy:
   - `KnownHosts` match → proceed.
   - Unknown + TOFU allowed → surface fingerprint to UI, explicit user accept, persist (DB `known_hosts`).
   - Mismatch → hard fail with remediation UI (never silent).
4. Auth sequence per profile: preferred method first, then fallback order (configurable): public-key (vault-stored key, passphrase via vault), password (vault), keyboard-interactive (interactive UI flow), agent (on-device agent integration evaluated at P2).
5. Auth timeout enforced; failures produce specific error codes (auth_failed vs host_key_rejected vs timeout).

## Terminal session

- Channel `session` + PTY request (`term: xterm-256color`, size from UI, `pty-req` on resize events).
- Shell exec flow; exit status capture; signal forwarding where supported.
- Data path: server→engine→`SessionData` events (bounded broadcast); client keystrokes→engine channel→server. UTF-8 passthrough (emulator owns decoding).
- Keepalive: interval-based ignore packets (settings); dead-peer detection → Reconnecting.

## Forwarding (Phase 6)
- Local `-L`, remote `-R`, dynamic SOCKS5 (`-D`) as tunnel-manager modules over established SSH sessions; jump hosts via ProxyJump-style nested connections (connection-manager orchestrates, engine exposes `open_forward` API).

## Key management
- Formats: OpenSSH private key format (Ed25519, RSA, ECDSA P-256/384/521 where russh supports), encrypted keys (passphrase via vault prompt flow).
- Generate (Ed25519 default; RSA 3072+ option), import (file + clipboard guardrails), export **only** on explicit user action with confirmation, fingerprint + metadata (type, bits, created, last used).
- Storage: private keys are vault secrets (encrypted blobs + metadata rows).

## OpenSSH config import (Phase 2 stretch → P6 if heavy)
- Parse `Host/HostName/Port/User/IdentityFile/ProxyJump` subset; import creates profiles; unresolved IdentityFile paths surfaced; malicious directives (e.g. `ProxyCommand` binaries) imported as explicit "unsupported" markers, never executed.

## Testing (evidence gates)
- Real sshd on loopback (D-011): password auth, key auth, kbd-interactive (sshd config), wrong-password failure code, host-key mismatch rejection, TOFU accept/persist, PTY resize, shell exec + exit code, keepalive under idle, forwarding smoke (local forward to a local HTTP server in test).
- Emulator: ANSI/UTF-8 suite (alt-screen, colors, cursor, wide chars), scrollback boundaries.
