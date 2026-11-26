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
    /// Reserved for policy modes that trust on record (unused by the
    /// explicit-confirm TOFU verifier since P2-05).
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
///
/// P2-05 semantics (spec `docs/02-specifications/ssh-spec.md` §3 and threat
/// model T3): a first sighting is stored **unconfirmed** and the connect
/// fails with a `trust-pending` prompt; the user must explicitly accept via
/// `KnownHostsService::confirm` before the key is trusted. A confirmed key
/// that changes is a hard reject.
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
        // Explicit-confirm TOFU: first sighting stays UNCONFIRMED. The key
        // becomes trusted only when the user accepts the fingerprint prompt.
        self.repo.record(&KnownHostRow {
            id: None,
            host: host.to_string(),
            port,
            key_type: key_type.to_string(),
            fingerprint: fingerprint.to_string(),
            public_key_blob: blob,
            first_seen_at: now_ms,
            confirmed_at: None,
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
                // First use: record unconfirmed and fail the connect with the
                // prompt data; the UI accept flow calls confirm() then
                // reconnects — the reconnect is the real accept mechanism.
                self.record(host, port, &key_type, &fingerprint, key.key_data())?;
                Ok(HostKeyDecision::Reject {
                    reason: format!("trust-pending: new host key fingerprint {fingerprint}"),
                })
            }
            // Same key as recorded…
            Some(row) if row.fingerprint == fingerprint => {
                if row.confirmed_at.is_some() {
                    // …and explicitly confirmed: proceed.
                    Ok(HostKeyDecision::Accept)
                } else {
                    // …but still pending user confirmation: keep prompting.
                    Ok(HostKeyDecision::Reject {
                        reason: format!("trust-pending: new host key fingerprint {fingerprint}"),
                    })
                }
            }
            Some(row) => {
                // Key change = MITM alarm; fail closed (regardless of the old
                // row's confirmation state).
                Ok(HostKeyDecision::Reject {
                    reason: format!(
                        "key-changed: host key changed: recorded {}, presented {}",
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
    async fn tofu_pends_then_confirms_then_accepts() {
        let dir = tempfile::tempdir().unwrap();
        let db = app_db::Db::open(dir.path().join("t.db")).unwrap();
        let verifier = TofuVerifier::new(db.clone());
        let key = ed25519_key().public_key().clone();

        // First sighting: recorded UNCONFIRMED and the connect must fail with
        // the prompt data (explicit user accept per spec §3).
        let d1 = verifier.verify("p", "127.0.0.1", 22, &key).await.unwrap();
        let fp = match &d1 {
            HostKeyDecision::Reject { reason } if reason.starts_with("trust-pending") => reason
                .trim_start_matches("trust-pending: new host key fingerprint ")
                .to_string(),
            other => panic!("expected trust-pending, got {other:?}"),
        };
        assert!(fp.starts_with("SHA256:"));

        // Still pending on reconnect: NOT trusted.
        let d2 = verifier.verify("p", "127.0.0.1", 22, &key).await.unwrap();
        assert!(
            matches!(&d2, HostKeyDecision::Reject { reason } if reason.starts_with("trust-pending"))
        );

        // Same key now plain-accepts after explicit confirmation.
        let repo = KnownHostsRepo::new(db.clone());
        let row = repo.find("127.0.0.1", 22, "ssh-ed25519").unwrap().unwrap();
        assert!(row.confirmed_at.is_none());
        repo.confirm("127.0.0.1", 22, "ssh-ed25519", 12345).unwrap();
        let d3 = verifier.verify("p", "127.0.0.1", 22, &key).await.unwrap();
        assert_eq!(d3, HostKeyDecision::Accept);

        // Different key on a confirmed host: TOFU violation (hard reject).
        let other = ed25519_key().public_key().clone();
        let d4 = verifier.verify("p", "127.0.0.1", 22, &other).await.unwrap();
        assert!(
            matches!(&d4, HostKeyDecision::Reject { reason } if reason.starts_with("key-changed"))
        );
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
