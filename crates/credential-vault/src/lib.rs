//! AES-256-GCM envelope vault with pluggable key providers (D-009).
//!
//! Design (docs/05-security/credential-vault.md):
//! - Master key from a `KeyProvider`; the vault header stores provider id,
//!   KDF params, and a key-check value (GCM over a constant) to verify unlock
//!   without exposing secrets.
//! - Each secret: random 96-bit nonce; AES-256-GCM over the plaintext with
//!   AAD = `secret_id + kind` (binds blob to metadata — blob/metadata swap
//!   attacks fail authentication).
//! - Plaintext only ever exists as `secrecy` guarded buffers; zeroized on drop.
//! - Locked retrieve → `VaultLocked`; tamper → `VaultIntegrity`; wrong
//!   key material → `VaultKeyCheckFailed`. No degraded reads, ever.

pub mod header;
pub mod provider;
pub mod repo;

use std::sync::Arc;

use aes_gcm::aead::array::typenum::U12;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use app_db::{repo::WithDb, Db};
use app_errors::{AppError, AppResult, ErrorCode};
use app_events::events::{Event, VaultEvent};
use app_events::EventBus;
use secrecy::{ExposeSecret, ExposeSecretMut, SecretBox};
use zeroize::Zeroize;

use crate::header::VaultHeader;
use crate::provider::KeyProvider;
use crate::repo::{CredentialMetadataRow, VaultRepo};

/// Vault state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultStatus {
    /// No vault exists yet on this database.
    Uninitialized,
    /// Vault exists and provider produced a valid master key.
    Unlocked,
    /// Vault exists; master key not yet provided/verified.
    Locked,
}

/// Handle to the credential vault.
#[derive(Clone)]
pub struct Vault {
    db: Db,
    bus: EventBus,
    inner: Arc<std::sync::Mutex<VaultState>>,
}

#[derive(Debug, Default)]
struct VaultState {
    header: Option<VaultHeader>,
    /// Master key material while unlocked; zeroized on lock/drop.
    key: Option<SecretBox<[u8]>>,
}

impl Vault {
    /// Creates a vault handle over `db`, emitting lifecycle events to `bus`.
    pub fn new(db: Db, bus: EventBus) -> Self {
        Self {
            db,
            bus,
            inner: Arc::new(std::sync::Mutex::new(VaultState::default())),
        }
    }

    /// Current status (persisted header presence + in-memory unlock state).
    pub fn status(&self) -> VaultStatus {
        let repo = VaultRepo::new(self.db.clone());
        let header = match repo.load_header() {
            Ok(Some(h)) => h,
            Ok(None) => return VaultStatus::Uninitialized,
            Err(e) => {
                eprintln!("PQ status load_header ERR class={:?} msg={}", e.code, e);
                return VaultStatus::Locked;
            }
        };
        let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if state.key.is_some() && state.header.as_ref() == Some(&header) {
            VaultStatus::Unlocked
        } else {
            VaultStatus::Locked
        }
    }

    /// Creates a fresh vault with `provider`. Fails if a vault already exists
    /// (use `change_provider` for migration instead).
    pub fn create(&self, provider: &dyn KeyProvider) -> AppResult<()> {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let repo = VaultRepo::new(self.db.clone());
        if repo.load_header()?.is_some() {
            return Err(AppError::new(
                ErrorCode::AlreadyExists,
                "vault already exists; use change_provider to migrate",
            ));
        }
        let key = provider.master_key()?;
        let header = VaultHeader::new(provider.id(), key.expose_secret())?;
        // Persist the KDF params the provider used (Argon2id salt) so unlock
        // can re-derive the same key without out-of-band salt exchange.
        let mut header = header;
        if let Some(salt) = provider.kdf_salt() {
            header.kdf = crate::header::kdf_params_from(&salt);
        }
        repo.store_header(&header)?;
        state.header = Some(header);
        state.key = Some(key);
        self.emit(VaultEvent::LockStateChanged { locked: false });
        Ok(())
    }

    /// Unlocks an existing vault with `provider`. Wrong key material fails
    /// with `VaultKeyCheckFailed` (generic message).
    pub fn open(&self, provider: &dyn KeyProvider) -> AppResult<()> {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let repo = VaultRepo::new(self.db.clone());
        let header = repo
            .load_header()?
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "no vault exists"))?;
        let key = provider.master_key()?;
        if !header.verify_key_check(key.expose_secret())? {
            return Err(
                AppError::new(ErrorCode::VaultKeyCheckFailed, "vault key check failed")
                    .with_remediation(
                        "re-enter credentials; repeated failure may mean wrong vault",
                    ),
            );
        }
        state.header = Some(header);
        state.key = Some(key);
        self.emit(VaultEvent::LockStateChanged { locked: false });
        Ok(())
    }

    /// Locks: drops master key from memory (zeroized). Secrets stay encrypted.
    pub fn lock(&self) {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(mut k) = state.key.take() {
            k.expose_secret_mut().zeroize();
        }
        state.header = None;
        self.emit(VaultEvent::LockStateChanged { locked: true });
    }

    /// Stores a secret (encrypt + metadata row); requires unlocked vault.
    /// Returns the generated secret id.
    pub fn store(&self, kind: &str, label: &str, plaintext: &[u8]) -> AppResult<String> {
        let state = self.state_unlocked()?;
        let key = state
            .key
            .as_ref()
            .expect("checked unlocked")
            .expose_secret();
        let secret_id = crate::repo::new_secret_id();
        let nonce = crate::crypto::random_nonce();
        let ciphertext =
            crate::crypto::encrypt(key, nonce.as_slice(), plaintext, &secret_id, kind)?;
        let now_ms = now_ms();
        let repo = VaultRepo::new(self.db.clone());
        repo.insert_metadata(&CredentialMetadataRow {
            secret_id: secret_id.clone(),
            kind: kind.into(),
            label: label.into(),
            key_provider: state
                .header
                .as_ref()
                .expect("header present")
                .provider_id
                .clone(),
            created_at: now_ms,
            last_used_at: None,
        })?;
        repo.insert_secret(&secret_id, &nonce, &ciphertext)?;
        self.emit(VaultEvent::SecretChanged {
            secret_id: secret_id.clone(),
            kind: kind.into(),
        });
        Ok(secret_id)
    }

    /// Retrieves a secret (decrypt); requires unlocked vault. Fails closed on
    /// tamper with `VaultIntegrity`.
    pub fn retrieve(&self, secret_id: &str) -> AppResult<SecretBox<[u8]>> {
        let state = self.state_unlocked()?;
        let key = state
            .key
            .as_ref()
            .expect("checked unlocked")
            .expose_secret();
        let repo = VaultRepo::new(self.db.clone());
        let meta = repo
            .get_metadata(secret_id)?
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "unknown secret id"))?;
        let (nonce, ciphertext) = repo
            .get_secret(secret_id)?
            .ok_or_else(|| AppError::new(ErrorCode::VaultIntegrity, "secret blob missing"))?;
        let plaintext = crate::crypto::decrypt(key, &nonce, &ciphertext, secret_id, &meta.kind)?;
        repo.touch_used(secret_id, now_ms())?;
        self.emit(VaultEvent::SecretChanged {
            secret_id: secret_id.into(),
            kind: meta.kind,
        });
        Ok(SecretBox::new(plaintext.into_boxed_slice()))
    }

    /// Deletes a secret (metadata row cascades the blob).
    pub fn delete(&self, secret_id: &str) -> AppResult<bool> {
        let _state = self.state_unlocked()?;
        let repo = VaultRepo::new(self.db.clone());
        let kind = repo.get_metadata(secret_id)?.map(|m| m.kind);
        let removed = repo.delete_metadata(secret_id)?;
        if kind.is_some() {
            self.emit(VaultEvent::SecretRemoved {
                secret_id: secret_id.into(),
            });
        }
        Ok(removed)
    }

    /// Migrates the vault to a new provider: decrypts with the old key,
    /// re-encrypts blobs under the new master key, rewrites the header.
    pub fn change_provider(
        &self,
        old: &dyn KeyProvider,
        new: &dyn KeyProvider,
    ) -> AppResult<usize> {
        let mut state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let repo = VaultRepo::new(self.db.clone());
        let header = repo
            .load_header()?
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "no vault exists"))?;
        let old_key = old.master_key()?;
        if !header.verify_key_check(old_key.expose_secret())? {
            return Err(AppError::new(
                ErrorCode::VaultKeyCheckFailed,
                "vault key check failed",
            ));
        }
        let new_key = new.master_key()?;
        let rows = repo.list_secret_blobs()?;
        let mut migrated = 0usize;
        for (secret_id, kind, nonce, ciphertext) in rows {
            let plain = crate::crypto::decrypt(
                old_key.expose_secret(),
                &nonce,
                &ciphertext,
                &secret_id,
                &kind,
            )?;
            let new_nonce = crate::crypto::random_nonce();
            let new_ct = crate::crypto::encrypt(
                new_key.expose_secret(),
                &new_nonce,
                &plain,
                &secret_id,
                &kind,
            )?;
            repo.update_secret_blob(&secret_id, &new_nonce, &new_ct)?;
            repo.set_metadata_provider(&secret_id, new.id())?;
            migrated += 1;
        }
        let new_header = VaultHeader::new(new.id(), new_key.expose_secret())?;
        repo.store_header(&new_header)?;
        state.header = Some(new_header);
        state.key = Some(new_key);
        Ok(migrated)
    }

    fn state_unlocked(&self) -> AppResult<std::sync::MutexGuard<'_, VaultState>> {
        let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if state.key.is_none() {
            return Err(AppError::new(ErrorCode::VaultLocked, "vault is locked"));
        }
        Ok(state)
    }

    fn emit(&self, event: VaultEvent) {
        self.bus.publish(Event::Vault(event));
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) mod crypto {
    //! AES-256-GCM primitives with AAD binding (secret_id + kind).

    use super::*;

    pub fn random_nonce() -> Nonce<U12> {
        let mut n = Nonce::<U12>::default();
        crate::provider::fill_random(&mut n);
        n
    }

    pub fn encrypt(
        key: &[u8],
        nonce: &[u8],
        plaintext: &[u8],
        secret_id: &str,
        kind: &str,
    ) -> AppResult<Vec<u8>> {
        let cipher =
            Aes256Gcm::new_from_slice(key).map_err(|_| key_error("master key must be 32 bytes"))?;
        let aad = aad_bytes(secret_id, kind);
        let nonce = nonce_from(nonce)?;
        cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| AppError::new(ErrorCode::Internal, "encryption failed"))
    }

    /// GCM without AAD (used for the header key-check value).
    pub fn encrypt_no_aad(key: &[u8], nonce: &[u8], plaintext: &[u8]) -> AppResult<Vec<u8>> {
        let cipher =
            Aes256Gcm::new_from_slice(key).map_err(|_| key_error("master key must be 32 bytes"))?;
        let nonce = nonce_from(nonce)?;
        cipher
            .encrypt(&nonce, plaintext)
            .map_err(|_| AppError::new(ErrorCode::Internal, "encryption failed"))
    }

    pub fn decrypt(
        key: &[u8],
        nonce: &[u8],
        ciphertext: &[u8],
        secret_id: &str,
        kind: &str,
    ) -> AppResult<Vec<u8>> {
        let cipher =
            Aes256Gcm::new_from_slice(key).map_err(|_| key_error("master key must be 32 bytes"))?;
        let aad = aad_bytes(secret_id, kind);
        let nonce = nonce_from(nonce)?;
        cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| {
                AppError::new(
                    ErrorCode::VaultIntegrity,
                    "ciphertext authentication failed (tamper or corruption)",
                )
                .with_remediation("delete and re-create this credential")
            })
    }

    fn nonce_from(bytes: &[u8]) -> AppResult<Nonce<U12>> {
        Nonce::<U12>::try_from(bytes)
            .map_err(|_| AppError::new(ErrorCode::InvalidInput, "nonce must be 12 bytes"))
    }

    fn aad_bytes(secret_id: &str, kind: &str) -> Vec<u8> {
        let mut v = Vec::with_capacity(secret_id.len() + kind.len() + 1);
        v.extend_from_slice(secret_id.as_bytes());
        v.push(0);
        v.extend_from_slice(kind.as_bytes());
        v
    }

    fn key_error(msg: &str) -> AppError {
        AppError::new(ErrorCode::InvalidInput, msg)
    }
}

#[cfg(test)]
mod tests;
