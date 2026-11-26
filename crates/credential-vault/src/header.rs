//! Vault header: provider id, KDF params, and key check value.
//!
//! The header is stored as JSON in the `vault_headers` single-row table
//! (added to baseline v1). The key check value is AES-GCM(constant,
//! master_key) — proves the provider produced the right key without
//! decrypting any secret.

use app_errors::{AppError, AppResult, ErrorCode};
use serde::{Deserialize, Serialize};

/// Constant protected by the key-check envelope.
pub const KEY_CHECK_PLAINTEXT: &[u8; 16] = b"rst-kv1-keycheck";

/// KDF parameters recorded for passphrase-based providers (informational for
/// soft/keystore providers).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    /// Algorithm tag (`argon2id` or `none`).
    pub algorithm: String,
    /// Memory cost KiB.
    pub m_kib: u32,
    /// Time cost iterations.
    pub t: u32,
    /// Parallelism.
    pub p: u32,
    /// Base64 salt (16 bytes) for passphrase KDF.
    pub salt_b64: String,
}

/// Persisted vault header.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultHeader {
    /// Header format version.
    pub version: u32,
    /// Provider that supplied the master key (`soft`, `passphrase`, `android-keystore`).
    pub provider_id: String,
    /// KDF params (algorithm `none` for non-KDF providers).
    pub kdf: KdfParams,
    /// AES-GCM(key, KEY_CHECK_PLAINTEXT) with random nonce, prefixed.
    pub key_check_b64: String,
}

impl VaultHeader {
    /// Current header version.
    pub const VERSION: u32 = 1;

    /// Creates a header bound to `provider_id`, computing the key check value.
    pub fn new(provider_id: &str, master_key: &[u8]) -> AppResult<Self> {
        if master_key.len() != 32 {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                "master key must be 32 bytes",
            ));
        }
        let nonce = super::crypto::random_nonce();
        let ct = super::crypto::encrypt_no_aad(master_key, &nonce, KEY_CHECK_PLAINTEXT)?;
        let mut blob: Vec<u8> = Vec::with_capacity(nonce.len() + ct.len());
        blob.extend_from_slice(nonce.as_slice());
        blob.extend_from_slice(&ct);
        Ok(Self {
            version: Self::VERSION,
            provider_id: provider_id.to_string(),
            kdf: KdfParams {
                algorithm: "none".into(),
                m_kib: 0,
                t: 0,
                p: 0,
                salt_b64: String::new(),
            },
            key_check_b64: crate::repo::b64_encode(&blob),
        })
    }

    /// Verifies the master key against the stored check value.
    pub fn verify_key_check(&self, master_key: &[u8]) -> AppResult<bool> {
        let blob = crate::repo::b64_decode(&self.key_check_b64)?;
        if blob.len() < 13 {
            return Err(AppError::new(
                ErrorCode::VaultIntegrity,
                "key check blob corrupt",
            ));
        }
        let (nonce, ct) = blob.split_at(12);
        let expected = super::crypto::encrypt_no_aad(master_key, nonce, KEY_CHECK_PLAINTEXT)?;
        Ok(constant_time_eq(&expected, ct))
    }
}

/// Constant-time equality for tag comparisons.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Expose helper for passphrase providers to record their KDF params.
#[allow(dead_code)]
pub fn kdf_params_from(provider_salt: &[u8]) -> KdfParams {
    KdfParams {
        algorithm: "argon2id".into(),
        m_kib: 64,
        t: 3,
        p: 1,
        salt_b64: crate::repo::b64_encode(provider_salt),
    }
}

#[cfg(test)]
mod header_tests {
    use super::*;
    use secrecy::ExposeSecret;

    #[test]
    fn header_roundtrip_and_key_check() {
        let key = crate::provider::argon2id_key("pass", &[1u8; 16]).unwrap();
        let h = VaultHeader::new("passphrase", key.expose_secret()).unwrap();
        assert_eq!(h.version, VaultHeader::VERSION);
        assert!(h.verify_key_check(key.expose_secret()).unwrap());
        let wrong = crate::provider::argon2id_key("other", &[1u8; 16]).unwrap();
        assert!(!h.verify_key_check(wrong.expose_secret()).unwrap());
    }

    #[test]
    fn header_rejects_short_key() {
        let err = VaultHeader::new("soft", &[0u8; 16]).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }

    #[test]
    fn header_serde_roundtrip() {
        let key = crate::provider::argon2id_key("pass", &[2u8; 16]).unwrap();
        let h = VaultHeader::new("passphrase", key.expose_secret()).unwrap();
        let json = serde_json::to_string(&h).unwrap();
        let back: VaultHeader = serde_json::from_str(&json).unwrap();
        assert_eq!(h, back);
        assert!(back.verify_key_check(key.expose_secret()).unwrap());
    }
}
