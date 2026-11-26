//! Known-hosts trust store service (P2-05): the Rust-side brain for the UI's
//! security screens. Thin, honest wrapper over `KnownHostsRepo` — no policy
//! of its own; the verifier owns policy.

use app_db::repo::known_hosts::KnownHostsRepo;
use app_db::repo::WithDb;
use app_db::Db;
use app_errors::{AppError, AppResult, ErrorCode};

/// One trust row for the bridge (no key blobs — hex-safe metadata only).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TrustRow {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint: String,
    pub first_seen_at: i64,
    /// None = seen but NOT yet user-confirmed (untrusted).
    pub confirmed_at: Option<i64>,
}

/// Known-hosts management over the shared DB.
pub struct KnownHostsService {
    repo: KnownHostsRepo,
}

impl KnownHostsService {
    /// Builds the service over `db`.
    pub fn new(db: Db) -> Self {
        Self {
            repo: WithDb::new(db),
        }
    }

    /// All trust rows (newest first). Key blobs never leave the store.
    pub fn list(&self) -> AppResult<Vec<TrustRow>> {
        Ok(self
            .repo
            .list()?
            .into_iter()
            .map(|r| TrustRow {
                host: r.host,
                port: r.port,
                key_type: r.key_type,
                fingerprint: r.fingerprint,
                first_seen_at: r.first_seen_at,
                confirmed_at: r.confirmed_at,
            })
            .collect())
    }

    /// Explicit TOFU accept: marks the (host, port) key confirmed.
    ///
    /// Note: confirms per host+port across all key types recorded for it —
    /// sshd typically offers one host key, so this matches the prompt the
    /// user actually saw.
    pub fn confirm(&self, host: &str, port: u16) -> AppResult<usize> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let rows = self.repo.list()?;
        let mut confirmed = 0usize;
        for row in &rows {
            if row.host == host
                && row.port == port
                && self
                    .repo
                    .confirm(&row.host, row.port, &row.key_type, now_ms)?
            {
                confirmed += 1;
            }
        }
        if confirmed == 0 {
            return Err(AppError::new(
                ErrorCode::NotFound,
                format!("no known-host entry for {host}:{port}"),
            ));
        }
        Ok(confirmed)
    }

    /// User-initiated forget: removes all keys for (host, port).
    pub fn forget(&self, host: &str, port: u16) -> AppResult<usize> {
        let rows = self.repo.list()?;
        let mut removed = 0usize;
        for row in &rows {
            if row.host == host
                && row.port == port
                && self.repo.remove(&row.host, row.port, &row.key_type)?
            {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Looks up a trust row for (host, port) regardless of key type.
    pub fn lookup(&self, host: &str, port: u16) -> AppResult<Vec<TrustRow>> {
        Ok(self
            .list()?
            .into_iter()
            .filter(|r| r.host == host && r.port == port)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_and_forget_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let db = app_db::Db::open(dir.path().join("t.db")).unwrap();
        let svc = KnownHostsService::new(db.clone());
        assert!(svc.list().unwrap().is_empty());

        // Seed one unconfirmed row via the repo (verifier's first-sighting shape).
        let repo = KnownHostsRepo::new(db);
        repo.record(&app_db::repo::known_hosts::KnownHostRow {
            id: None,
            host: "h1".into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            fingerprint: "SHA256:abc".into(),
            public_key_blob: vec![1, 2, 3],
            first_seen_at: 1,
            confirmed_at: None,
        })
        .unwrap();

        // Not confirmed yet.
        let rows = svc.lookup("h1", 22).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].confirmed_at.is_none());

        assert_eq!(svc.confirm("h1", 22).unwrap(), 1);
        let rows = svc.lookup("h1", 22).unwrap();
        assert!(rows[0].confirmed_at.is_some());

        // Unknown host: honest NotFound.
        assert_eq!(
            svc.confirm("nope", 22).unwrap_err().code,
            ErrorCode::NotFound
        );

        assert_eq!(svc.forget("h1", 22).unwrap(), 1);
        assert!(svc.lookup("h1", 22).unwrap().is_empty());
    }
}
