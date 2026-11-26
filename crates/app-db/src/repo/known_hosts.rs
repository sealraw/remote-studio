//! Known-hosts persistence (SSH host identity trust store).

use app_errors::AppResult;
use rusqlite::{params, Connection, OptionalExtension};

use crate::{db_err, Db};

/// A known host key record.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct KnownHostRow {
    /// Row id.
    pub id: Option<i64>,
    /// Host (hostname/IP as entered).
    pub host: String,
    /// Port.
    pub port: u16,
    /// Key type (e.g. `ssh-ed25519`).
    pub key_type: String,
    /// SHA-256 base64 fingerprint.
    pub fingerprint: String,
    /// Raw public key blob.
    pub public_key_blob: Vec<u8>,
    /// First seen (ms epoch).
    pub first_seen_at: i64,
    /// Explicitly confirmed (TOFU accept) time; None = seen but not confirmed.
    pub confirmed_at: Option<i64>,
}

/// Known-hosts repository.
#[derive(Clone)]
pub struct KnownHostsRepo {
    db: Db,
}

impl super::WithDb for KnownHostsRepo {
    fn new(db: Db) -> Self {
        Self { db }
    }
}

impl KnownHostsRepo {
    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock()
    }

    /// Looks up a host key by (host, port, key_type).
    pub fn find(&self, host: &str, port: u16, key_type: &str) -> AppResult<Option<KnownHostRow>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT id, host, port, key_type, fingerprint, public_key_blob,
                    first_seen_at, confirmed_at
             FROM known_hosts WHERE host = ?1 AND port = ?2 AND key_type = ?3",
            params![host, port as i64, key_type],
            row_to_host,
        )
        .optional()
        .map_err(|e| db_err("known_hosts.find", e))
    }

    /// Records a first sighting (unconfirmed) or updates fingerprint when the
    /// key blob changed for the same (host, port, key_type) — caller decides
    /// policy; store is dumb and precise.
    pub fn record(&self, row: &KnownHostRow) -> AppResult<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO known_hosts
             (host, port, key_type, fingerprint, public_key_blob, first_seen_at, confirmed_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(host, port, key_type) DO UPDATE SET
               fingerprint=excluded.fingerprint,
               public_key_blob=excluded.public_key_blob,
               first_seen_at=excluded.first_seen_at,
               confirmed_at=excluded.confirmed_at",
            params![
                row.host,
                row.port as i64,
                row.key_type,
                row.fingerprint,
                row.public_key_blob,
                row.first_seen_at,
                row.confirmed_at
            ],
        )
        .map_err(|e| db_err("known_hosts.record", e))?;
        Ok(())
    }

    /// Confirms a host key (TOFU accept): sets confirmed_at.
    pub fn confirm(&self, host: &str, port: u16, key_type: &str, ts_ms: i64) -> AppResult<bool> {
        let conn = self.conn();
        let n = conn
            .execute(
                "UPDATE known_hosts SET confirmed_at = ?4
                 WHERE host = ?1 AND port = ?2 AND key_type = ?3",
                params![host, port as i64, key_type, ts_ms],
            )
            .map_err(|e| db_err("known_hosts.confirm", e))?;
        Ok(n > 0)
    }

    /// Removes a host key entry (user-initiated forget).
    pub fn remove(&self, host: &str, port: u16, key_type: &str) -> AppResult<bool> {
        let conn = self.conn();
        let n = conn
            .execute(
                "DELETE FROM known_hosts WHERE host = ?1 AND port = ?2 AND key_type = ?3",
                params![host, port as i64, key_type],
            )
            .map_err(|e| db_err("known_hosts.remove", e))?;
        Ok(n > 0)
    }

    /// Lists all known-host rows (all hosts, newest first).
    pub fn list(&self) -> AppResult<Vec<KnownHostRow>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, host, port, key_type, fingerprint, public_key_blob,
                        first_seen_at, confirmed_at
                 FROM known_hosts ORDER BY first_seen_at DESC, host ASC",
            )
            .map_err(|e| db_err("known_hosts.list prepare", e))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(KnownHostRow {
                    id: Some(r.get(0)?),
                    host: r.get(1)?,
                    port: r.get::<_, i64>(2)? as u16,
                    key_type: r.get(3)?,
                    fingerprint: r.get(4)?,
                    public_key_blob: r.get(5)?,
                    first_seen_at: r.get(6)?,
                    confirmed_at: r.get(7)?,
                })
            })
            .map_err(|e| db_err("known_hosts.list query", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("known_hosts.list collect", e))?;
        Ok(rows)
    }
}

fn row_to_host(r: &rusqlite::Row<'_>) -> rusqlite::Result<KnownHostRow> {
    Ok(KnownHostRow {
        id: Some(r.get(0)?),
        host: r.get(1)?,
        port: u16::try_from(r.get::<_, i64>(2)?).map_err(|_| {
            rusqlite::Error::InvalidColumnType(2, "port".into(), rusqlite::types::Type::Integer)
        })?,
        key_type: r.get(3)?,
        fingerprint: r.get(4)?,
        public_key_blob: r.get(5)?,
        first_seen_at: r.get(6)?,
        confirmed_at: r.get(7)?,
    })
}

#[cfg(test)]
mod tests {
    use super::super::WithDb;
    use super::*;

    #[test]
    fn record_find_confirm_remove() {
        let repo = KnownHostsRepo::new(Db::open_in_memory().unwrap());
        let row = KnownHostRow {
            id: None,
            host: "example.com".into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            fingerprint: "SHA256:abcdef".into(),
            public_key_blob: vec![1, 2, 3],
            first_seen_at: 10,
            confirmed_at: None,
        };
        repo.record(&row).unwrap();
        let found = repo
            .find("example.com", 22, "ssh-ed25519")
            .unwrap()
            .unwrap();
        assert_eq!(found.fingerprint, "SHA256:abcdef");
        assert!(found.confirmed_at.is_none());
        assert!(repo.confirm("example.com", 22, "ssh-ed25519", 20).unwrap());
        assert_eq!(
            repo.find("example.com", 22, "ssh-ed25519")
                .unwrap()
                .unwrap()
                .confirmed_at,
            Some(20)
        );
        assert!(repo.remove("example.com", 22, "ssh-ed25519").unwrap());
        assert!(repo
            .find("example.com", 22, "ssh-ed25519")
            .unwrap()
            .is_none());
    }

    #[test]
    fn same_host_different_key_types_coexist() {
        let repo = KnownHostsRepo::new(Db::open_in_memory().unwrap());
        for key_type in ["ssh-ed25519", "rsa-sha2-512"] {
            repo.record(&KnownHostRow {
                id: None,
                host: "h".into(),
                port: 22,
                key_type: key_type.into(),
                fingerprint: "SHA256:x".into(),
                public_key_blob: vec![9],
                first_seen_at: 1,
                confirmed_at: None,
            })
            .unwrap();
        }
        let conn = repo.db.lock();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM known_hosts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2);
    }
}
