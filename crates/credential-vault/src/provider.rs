//! Key providers: where the master key comes from.
//!
//! - `PassphraseKeyProvider`: Argon2id (m=64MiB, t=3, p=1) over passphrase +
//!   random 16B salt (per-vault, stored in header).
//! - `SoftKeyProvider`: random key, **tests only** (doc-hidden, cfg-gated
//!   constructor so it can never ship enabled).
//! - `AndroidKeystoreProvider`: boundary implementation — generates/holds the
//!   master key reference for Android Keystore; actual Keystore ops are JNI
//!   calls delivered in P1-05. On-device behavior UNVERIFIED (tracked).

use app_errors::{AppError, AppResult, ErrorCode};
use secrecy::{ExposeSecret, SecretBox, SecretString};

/// Source of the vault master key.
pub trait KeyProvider: Send + Sync {
    /// Produces the 32-byte master key.
    fn master_key(&self) -> AppResult<SecretBox<[u8]>>;
    /// Stable provider id stored in the vault header.
    fn id(&self) -> &'static str;
    /// The KDF salt this provider used, if any (persisted in the header so
    /// unlock can re-derive the identical key). Default: none.
    fn kdf_salt(&self) -> Option<[u8; 16]> {
        None
    }
}

/// Derives the master key from a user passphrase with Argon2id.
pub struct PassphraseKeyProvider {
    passphrase: SecretString,
    salt: [u8; 16],
}

impl PassphraseKeyProvider {
    /// Creates a provider with a fresh random salt (vault creation).
    pub fn new(passphrase: SecretString) -> AppResult<Self> {
        Ok(Self {
            passphrase,
            salt: random_salt(),
        })
    }

    /// Creates a provider with a known salt (unlock/migration).
    pub fn with_salt(passphrase: SecretString, salt: [u8; 16]) -> Self {
        Self { passphrase, salt }
    }

    /// The provider's salt (to persist in the header).
    pub fn salt(&self) -> &[u8; 16] {
        &self.salt
    }
}

impl KeyProvider for PassphraseKeyProvider {
    fn master_key(&self) -> AppResult<SecretBox<[u8]>> {
        argon2id_key(self.passphrase.expose_secret(), &self.salt)
    }

    fn id(&self) -> &'static str {
        "passphrase"
    }

    fn kdf_salt(&self) -> Option<[u8; 16]> {
        Some(self.salt)
    }
}

/// Soft key: random bytes held in memory; test-only convenience.
pub struct SoftKeyProvider {
    key: SecretBox<[u8]>,
}

impl SoftKeyProvider {
    /// Test-only constructor. Compiled out of release builds.
    #[cfg(any(test, feature = "test-soft-provider"))]
    #[doc(hidden)]
    pub fn new_random() -> Self {
        let mut buf = vec![0u8; 32];
        fill_random(&mut buf);
        Self {
            key: SecretBox::new(buf.into_boxed_slice()),
        }
    }

    /// Test-only fixed-key constructor (deterministic tests).
    #[cfg(any(test, feature = "test-soft-provider"))]
    #[doc(hidden)]
    pub fn from_bytes(key: Vec<u8>) -> Self {
        assert_eq!(key.len(), 32, "master key is 32 bytes");
        Self {
            key: SecretBox::new(key.into_boxed_slice()),
        }
    }
}

impl KeyProvider for SoftKeyProvider {
    fn master_key(&self) -> AppResult<SecretBox<[u8]>> {
        Ok(SecretBox::new(
            self.key.expose_secret().to_vec().into_boxed_slice(),
        ))
    }

    fn id(&self) -> &'static str {
        "soft"
    }
}

/// Android Keystore boundary. The master key never leaves secure hardware in
/// production; this Phase-1 boundary returns the key via the JNI layer
/// implemented in P1-05. Until wired, construction fails honestly.
pub struct AndroidKeystoreProvider {
    _private: (),
}

impl AndroidKeystoreProvider {
    /// Constructs the provider boundary.
    pub fn new() -> Self {
        Self { _private: () }
    }
}

impl Default for AndroidKeystoreProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyProvider for AndroidKeystoreProvider {
    fn master_key(&self) -> AppResult<SecretBox<[u8]>> {
        // Honest unimplemented signal until the JNI bridge (P1-05) delivers
        // Keystore-backed key material. NOT a fake key.
        Err(AppError::new(
            ErrorCode::NotImplemented,
            "AndroidKeystore key delivery arrives with the P1-05 JNI bridge",
        )
        .with_remediation("use PassphraseKeyProvider on non-Android hosts"))
    }

    fn id(&self) -> &'static str {
        "android-keystore"
    }
}

/// Argon2id KDF: m=64MiB, t=3, p=1 over passphrase+salt → 32-byte key.
pub(crate) fn argon2id_key(passphrase: &str, salt: &[u8]) -> AppResult<SecretBox<[u8]>> {
    use argon2::{Algorithm, Argon2, Params, Version};
    let params = Params::new(64 * 1024, 3, 1, Some(32))
        .map_err(|e| AppError::new(ErrorCode::Internal, format!("argon2 params: {e}")))?;
    let a2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = vec![0u8; 32];
    a2.hash_password_into(passphrase.as_bytes(), salt, &mut out)
        .map_err(|e| AppError::new(ErrorCode::Internal, format!("argon2 failed: {e}")))?;
    Ok(SecretBox::new(out.into_boxed_slice()))
}

/// Fills `buf` with OS random bytes.
pub(crate) fn fill_random(buf: &mut [u8]) {
    getrandom::fill(buf).expect("OS RNG unavailable");
}

pub(crate) fn random_salt() -> [u8; 16] {
    let mut s = [0u8; 16];
    fill_random(&mut s);
    s
}

#[cfg(test)]
mod provider_tests {
    use super::*;

    #[test]
    fn passphrase_provider_deterministic_for_same_salt() {
        let p = SecretString::from("correct horse battery staple");
        let a = PassphraseKeyProvider::with_salt(p.clone(), [7u8; 16])
            .master_key()
            .unwrap();
        let b = PassphraseKeyProvider::with_salt(p, [7u8; 16])
            .master_key()
            .unwrap();
        assert_eq!(a.expose_secret(), b.expose_secret());
    }

    #[test]
    fn passphrase_provider_differs_across_salts() {
        let p = SecretString::from("same passphrase");
        let a = PassphraseKeyProvider::with_salt(p.clone(), [1u8; 16])
            .master_key()
            .unwrap();
        let b = PassphraseKeyProvider::with_salt(p, [2u8; 16])
            .master_key()
            .unwrap();
        assert_ne!(a.expose_secret(), b.expose_secret());
    }

    #[test]
    fn keystore_provider_fails_honestly() {
        let err = AndroidKeystoreProvider::new().master_key().unwrap_err();
        assert_eq!(err.code, ErrorCode::NotImplemented);
    }

    #[test]
    fn soft_provider_key_len() {
        let k = SoftKeyProvider::new_random().master_key().unwrap();
        assert_eq!(k.expose_secret().len(), 32);
    }
}
