# Credential Vault — Remote Studio

Crate: `credential-vault` (P1-03). Decisions: D-009.

## Crypto design
- **Master key**: 32 bytes, provided by a `KeyProvider`:
  - `AndroidKeystoreProvider` (device): master key generated inside Android Keystore (StrongBox where available), non-exportable; vault unlock = Keystore op (biometric gate optional). *Boundary implemented in Phase 1; on-device behavior UNVERIFIED until device testing (tracked blocked).*
  - `PassphraseKeyProvider`: Argon2id (m=64MiB, t=3, p=1 — adjusted per device memory) over user passphrase + random 16B salt stored in vault header.
  - `SoftKeyProvider`: random key persisted beside DB **for tests only**; constructor marked `#[doc(hidden)]` + test-gated; it must never ship enabled.
- **Envelope**: vault header {version, kdf params/salt, provider id, key check value (AES-GCM of a constant with the master key — verifies unlock without exposing data)}.
- **Secret record**: per-secret random 96-bit nonce; AES-256-GCM(nonce, master_key, plaintext) → ciphertext+tag stored in `vault_secrets`; associated data = secret_id + kind (binds blob to metadata — swap attacks fail auth).
- Plaintext handled as `secrecy::SecretString`/`SecretVec`; zeroized on drop; never serialized into events/logs (T7/T8).

## API surface (Phase 1)
```rust
pub trait KeyProvider: Send + Sync {
    fn master_key(&self) -> Result<SecretBox<[u8]>, AppError>;  // sync (D-013)
    fn id(&self) -> &'static str;
}
impl Vault {
    fn new(db: Db, bus: EventBus)
    fn create(provider) / open(provider) / status() -> VaultStatus
    fn store(kind, label, plaintext) -> AppResult<SecretId>
    fn retrieve(secret_id) -> AppResult<SecretBox<[u8]>>   // fails VaultLocked if locked
    fn delete(secret_id) -> AppResult<bool>
    fn lock(); fn change_provider(old, new) -> AppResult<usize>   // re-wrap migration
}
```
Header persisted as JSON in `vault_headers` (baseline v1); AAD = `secret_id || 0x00 || kind`.

## Failure semantics
- Locked retrieve → typed `VaultLocked` error (UI prompts unlock; never auto-fallback).
- Tampered blob → GCM auth failure → typed error + audit event; **no** degraded read.
- Wrong passphrase → key check value mismatch → typed error (generic message to avoid user-enumeration style hints in logs).

## Backup/export
- Export only with explicit user action + encrypted payload (derived key from user-supplied export passphrase, Argon2id); plaintext export does not exist.

## Testing (acceptance, P1-03)
- Round-trip store/retrieve per kind; wrong-passphrase rejection; tamper (bit-flip nonce/ciphertext/tag) rejection; swap-attack (blob↔metadata) rejection via AAD; zeroize-on-drop (probe memory via test hook); lock/unlock lifecycle; raw-DB-bytes plaintext-absence scan; header key-check flow; provider migration re-wrap.
