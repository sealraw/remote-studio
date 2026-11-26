//! Host-key verification policies (P2-01).
//!
//! Two real policies (spec §security): TOFU — record the key on first use,
//! reject on silent change (a changed key is a hard stop, never auto-accept);
//! strict — the profile's pinned fingerprint must match exactly.

use app_db::repo::known_hosts::{KnownHostRow, KnownHostsRepo};
use app_db::repo::WithDb;
use app_errors::{AppError, AppResult, ErrorCode};
use connection_manager::profile::HostKeyPolicy;
use russh::keys::ssh_key::public::KeyData;
use russh::keys::{HashAlg, PublicKey};

/// Fingerprint of a server key in OpenSSH format (`SHA256:<b64>` without pad).
pub fn openssh_fingerprint(key: &PublicKey) -> String {
    fingerprint_of(key.key_data())
}

fn fingerprint_of(key: &KeyData) -> String {
    let fp = russh::keys::ssh_key::Fingerprint::new(HashAlg::Sha256, key);
    let bytes = match fp {
        russh::keys::ssh_key::Fingerprint::Sha256(d) => d,
        _ => unreachable!("sha256 requested"),
    };
    let b64 = credential_vault::repo::b64_encode(&bytes);
    format!("SHA256:{}", b64.trim_end_matches('='))
}

/// Decision returned by a verifier after checking a server key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyDecision {
    /// Key matches known/pinned state; proceed.
    Accept,
    /// First sighting under TOFU; caller records + accepts.
    AcceptAndRecord { fingerprint: String },
    /// Key differs from the recorded one (TOFU violation) or strict pin
    /// mismatch; connection must be rejected.
    Reject { reason: String },
}

/// Maps a [`HostKeyDecision`] to the engine's error contract. Returns the
/// (possibly newly recorded) fingerprint on accept paths.
pub fn decision_to_result(decision: HostKeyDecision) -> AppResult<String> {
    match decision {
        HostKeyDecision::Accept => Ok(String::new()),
        HostKeyDecision::AcceptAndRecord { fingerprint } => Ok(fingerprint),
        HostKeyDecision::Reject { reason } => {
            Err(AppError::new(ErrorCode::HostKeyRejected, reason))
        }
    }
}

/// Verifies a server host key against the profile policy.
#[async_trait::async_trait]
pub trait HostKeyVerifier: Send + Sync {
    /// Returns the decision for `key` presented by `host:port`.
    async fn verify(
        &self,
        profile_id: &str,
        host: &str,
        port: u16,
        key: &PublicKey,
    ) -> AppResult<HostKeyDecision>;
}

/// Verifier factory matching [`HostKeyPolicy`].
pub fn verifier_for(
    policy: HostKeyPolicy,
    pinned: Option<&str>,
    db: app_db::Db,
) -> AppResult<Box<dyn HostKeyVerifier>> {
    match policy {
        HostKeyPolicy::Tofu => Ok(Box::new(TofuVerifier::new(db))),
        HostKeyPolicy::Strict => Ok(Box::new(StrictVerifier::new(pinned.ok_or_else(|| {
            AppError::new(
                ErrorCode::InvalidInput,
                "strict policy requires a pinned fingerprint",
            )
        })?))),
    }
}

/// TOFU verifier backed by the app-db `known_hosts` repo (real persistence).
pub struct TofuVerifier {
    repo: KnownHostsRepo,
}

impl TofuVerifier {
    /// Builds a verifier over the shared DB.
    pub fn new(db: app_db::Db) -> Self {
        Self {
            repo: WithDb::new(db),
        }
    }

    fn record(
        &self,
        host: &str,
        port: u16,
        key_type: &str,
        fingerprint: &str,
        key: &KeyData,
    ) -> AppResult<()> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let blob = russh::keys::ssh_encoding::Encode::encode_vec(key)
            .map_err(|e| AppError::new(ErrorCode::Internal, format!("key blob encode: {e}")))?;
        self.repo.record(&KnownHostRow {
            id: None,
            host: host.to_string(),
            port,
            key_type: key_type.to_string(),
            fingerprint: fingerprint.to_string(),
            public_key_blob: blob,
            first_seen_at: now_ms,
            confirmed_at: Some(now_ms),
        })
    }
}

#[async_trait::async_trait]
impl HostKeyVerifier for TofuVerifier {
    async fn verify(
        &self,
        _profile_id: &str,
        host: &str,
        port: u16,
        key: &PublicKey,
    ) -> AppResult<HostKeyDecision> {
        let key_type = key.algorithm().to_string();
        let fingerprint = openssh_fingerprint(key);
        let existing = self.repo.find(host, port, &key_type)?;

        match existing {
            None => {
                // First use: record now (TOFU accept at connect time; the UI
                // prompt flow in P2-05 shows the fingerprint from this row).
                self.record(host, port, &key_type, &fingerprint, key.key_data())?;
                Ok(HostKeyDecision::AcceptAndRecord { fingerprint })
            }
            Some(row) if row.fingerprint == fingerprint => Ok(HostKeyDecision::Accept),
            Some(row) => {
                // Silent key change = MITM alarm; fail closed.
                Ok(HostKeyDecision::Reject {
                    reason: format!(
                        "host key changed: recorded {}, presented {}",
                        row.fingerprint, fingerprint
                    ),
                })
            }
        }
    }
}

/// Strict verifier: the pinned fingerprint must match; no persistence.
pub struct StrictVerifier {
    pinned: String,
}

impl StrictVerifier {
    /// Builds the verifier with the profile's pinned fingerprint.
    pub fn new(pinned: &str) -> Self {
        Self {
            pinned: pinned.trim().to_string(),
        }
    }
}

#[async_trait::async_trait]
impl HostKeyVerifier for StrictVerifier {
    async fn verify(
        &self,
        _profile_id: &str,
        _host: &str,
        _port: u16,
        key: &PublicKey,
    ) -> AppResult<HostKeyDecision> {
        let fp = openssh_fingerprint(key);
        if fp == self.pinned {
            Ok(HostKeyDecision::Accept)
        } else {
            Ok(HostKeyDecision::Reject {
                reason: format!("pinned {} != presented {}", self.pinned, fp),
            })
        }
    }
}

#[cfg(test)]
mod hostkey_tests {
    use super::*;

    fn ed25519_key() -> russh::keys::PrivateKey {
        use getrandom::rand_core::UnwrapErr;
        let mut rng = UnwrapErr(getrandom::SysRng);
        russh::keys::ssh_key::PrivateKey::random(&mut rng, russh::keys::Algorithm::Ed25519)
            .expect("keygen")
    }

    #[tokio::test]
    async fn tofu_records_then_accepts_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let db = app_db::Db::open(dir.path().join("t.db")).unwrap();
        let verifier = TofuVerifier::new(db);
        let key = ed25519_key().public_key().clone();

        let d1 = verifier.verify("p", "127.0.0.1", 22, &key).await.unwrap();
        let fp = match d1 {
            HostKeyDecision::AcceptAndRecord { fingerprint } => fingerprint,
            other => panic!("expected record, got {other:?}"),
        };
        assert!(fp.starts_with("SHA256:"));

        // Same key now plain-accepts (row exists).
        let d2 = verifier.verify("p", "127.0.0.1", 22, &key).await.unwrap();
        assert_eq!(d2, HostKeyDecision::Accept);

        // Different key on same host: TOFU violation.
        let other = ed25519_key().public_key().clone();
        let d3 = verifier.verify("p", "127.0.0.1", 22, &other).await.unwrap();
        assert!(matches!(d3, HostKeyDecision::Reject { .. }));
    }

    #[tokio::test]
    async fn strict_matches_and_mismatches() {
        let key = ed25519_key().public_key().clone();
        let fp = openssh_fingerprint(&key);

        let ok = StrictVerifier::new(&fp)
            .verify("p", "h", 22, &key)
            .await
            .unwrap();
        assert_eq!(ok, HostKeyDecision::Accept);

        let bad = StrictVerifier::new("SHA256:deadbeef")
            .verify("p", "h", 22, &key)
            .await
            .unwrap();
        assert!(matches!(bad, HostKeyDecision::Reject { .. }));
    }

    #[tokio::test]
    async fn factory_maps_policies() {
        let dir = tempfile::tempdir().unwrap();
        let db = app_db::Db::open(dir.path().join("t.db")).unwrap();
        assert!(verifier_for(HostKeyPolicy::Tofu, None, db.clone()).is_ok());
        assert!(verifier_for(HostKeyPolicy::Strict, None, db).is_err());
    }
}
