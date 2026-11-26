//! Vault persistence: header, credential metadata, secret blobs.

use app_db::repo::WithDb;
use app_db::Db;
use app_errors::{AppError, AppResult, ErrorCode};
use rusqlite::{params, Connection, OptionalExtension};

use crate::header::VaultHeader;

/// Credential metadata row (no secrets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialMetadataRow {
    /// Vault-internal secret id (UUID v4 formatted).
    pub secret_id: String,
    /// Kind tag (e.g. `password`, `ssh-key`, `token`).
    pub kind: String,
    /// User label.
    pub label: String,
    /// Provider id that encrypted the blob.
    pub key_provider: String,
    /// Created (ms epoch).
    pub created_at: i64,
    /// Last used (ms epoch).
    pub last_used_at: Option<i64>,
}

/// (secret_id, kind, nonce, ciphertext) — migration scan row.
pub type SecretBlobRow = (String, String, Vec<u8>, Vec<u8>);

/// Vault storage repository.
#[derive(Clone)]
pub struct VaultRepo {
    db: Db,
}

impl WithDb for VaultRepo {
    fn new(db: Db) -> Self {
        Self { db }
    }
}

impl VaultRepo {
    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock()
    }

    /// Loads the persisted vault header (single row).
    pub fn load_header(&self) -> AppResult<Option<VaultHeader>> {
        let conn = self.conn();
        let json: Option<String> = conn
            .query_row(
                "SELECT header_json FROM vault_headers WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| map_db("vault.load_header", e))?;
        json.map(|j| serde_json::from_str(&j))
            .transpose()
            .map_err(|e| corrupt("vault header", e))
    }

    /// Writes (or replaces) the vault header.
    pub fn store_header(&self, header: &VaultHeader) -> AppResult<()> {
        let json =
            serde_json::to_string(header).map_err(|e| corrupt("vault header serialize", e))?;
        let conn = self.conn();
        conn.execute(
            "INSERT INTO vault_headers (id, header_json) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET header_json=excluded.header_json",
            params![json],
        )
        .map_err(|e| map_db("vault.store_header", e))?;
        Ok(())
    }

    /// Inserts credential metadata.
    pub fn insert_metadata(&self, row: &CredentialMetadataRow) -> AppResult<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO credential_metadata
             (secret_id, kind, label, key_provider, created_at, last_used_at)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                row.secret_id,
                row.kind,
                row.label,
                row.key_provider,
                row.created_at,
                row.last_used_at
            ],
        )
        .map_err(|e| map_db("vault.insert_metadata", e))?;
        Ok(())
    }

    /// Fetches metadata for a secret id.
    pub fn get_metadata(&self, secret_id: &str) -> AppResult<Option<CredentialMetadataRow>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT secret_id, kind, label, key_provider, created_at, last_used_at
             FROM credential_metadata WHERE secret_id = ?1",
            params![secret_id],
            |r| {
                Ok(CredentialMetadataRow {
                    secret_id: r.get(0)?,
                    kind: r.get(1)?,
                    label: r.get(2)?,
                    key_provider: r.get(3)?,
                    created_at: r.get(4)?,
                    last_used_at: r.get(5)?,
                })
            },
        )
        .optional()
        .map_err(|e| map_db("vault.get_metadata", e))
    }

    /// Lists all metadata rows.
    pub fn list_metadata(&self) -> AppResult<Vec<CredentialMetadataRow>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT secret_id, kind, label, key_provider, created_at, last_used_at
                 FROM credential_metadata ORDER BY created_at",
            )
            .map_err(|e| map_db("vault.list_metadata prepare", e))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(CredentialMetadataRow {
                    secret_id: r.get(0)?,
                    kind: r.get(1)?,
                    label: r.get(2)?,
                    key_provider: r.get(3)?,
                    created_at: r.get(4)?,
                    last_used_at: r.get(5)?,
                })
            })
            .map_err(|e| map_db("vault.list_metadata query", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_db("vault.list_metadata collect", e))?;
        Ok(rows)
    }

    /// Updates provider after re-wrap migration.
    pub fn set_metadata_provider(&self, secret_id: &str, provider: &str) -> AppResult<()> {
        let conn = self.conn();
        conn.execute(
            "UPDATE credential_metadata SET key_provider = ?2 WHERE secret_id = ?1",
            params![secret_id, provider],
        )
        .map_err(|e| map_db("vault.set_provider", e))?;
        Ok(())
    }

    /// Stores an encrypted blob (insert or replace).
    pub fn insert_secret(&self, secret_id: &str, nonce: &[u8], ciphertext: &[u8]) -> AppResult<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO vault_secrets (secret_id, nonce, ciphertext) VALUES (?1, ?2, ?3)
             ON CONFLICT(secret_id) DO UPDATE SET nonce=excluded.nonce, ciphertext=excluded.ciphertext",
            params![secret_id, nonce, ciphertext],
        )
        .map_err(|e| map_db("vault.insert_secret", e))?;
        Ok(())
    }

    /// Updates an existing blob (re-wrap migration).
    pub fn update_secret_blob(
        &self,
        secret_id: &str,
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> AppResult<()> {
        let conn = self.conn();
        conn.execute(
            "UPDATE vault_secrets SET nonce = ?2, ciphertext = ?3 WHERE secret_id = ?1",
            params![secret_id, nonce, ciphertext],
        )
        .map_err(|e| map_db("vault.update_secret", e))?;
        Ok(())
    }

    /// Fetches (nonce, ciphertext) for a secret.
    pub fn get_secret(&self, secret_id: &str) -> AppResult<Option<(Vec<u8>, Vec<u8>)>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT nonce, ciphertext FROM vault_secrets WHERE secret_id = ?1",
            params![secret_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| map_db("vault.get_secret", e))
    }

    /// Lists all blobs (migration scan).
    pub fn list_secret_blobs(&self) -> AppResult<Vec<SecretBlobRow>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT m.secret_id, m.kind, s.nonce, s.ciphertext
                 FROM credential_metadata m JOIN vault_secrets s USING (secret_id)",
            )
            .map_err(|e| map_db("vault.list_blobs prepare", e))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .map_err(|e| map_db("vault.list_blobs query", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| map_db("vault.list_blobs collect", e))?;
        Ok(rows)
    }

    /// Deletes metadata (blob cascades via FK ON DELETE CASCADE).
    pub fn delete_metadata(&self, secret_id: &str) -> AppResult<bool> {
        let conn = self.conn();
        let n = conn
            .execute(
                "DELETE FROM credential_metadata WHERE secret_id = ?1",
                params![secret_id],
            )
            .map_err(|e| map_db("vault.delete_metadata", e))?;
        Ok(n > 0)
    }

    /// Touches last_used_at.
    pub fn touch_used(&self, secret_id: &str, ts_ms: i64) -> AppResult<()> {
        let conn = self.conn();
        conn.execute(
            "UPDATE credential_metadata SET last_used_at = ?2 WHERE secret_id = ?1",
            params![secret_id, ts_ms],
        )
        .map_err(|e| map_db("vault.touch_used", e))?;
        Ok(())
    }

    /// Raw DB file bytes (plaintext-absence scans in tests).
    pub fn raw_db_bytes(&self) -> AppResult<Vec<u8>> {
        let path = {
            let conn = self.conn();
            conn.path().map(std::path::PathBuf::from)
        };
        match path {
            Some(p) => std::fs::read(p)
                .map_err(|e| AppError::new(ErrorCode::Internal, format!("db read: {e}"))),
            None => Ok(Vec::new()), // in-memory DB: no file to scan
        }
    }
}

/// Generates a fresh secret id (UUID-shaped, from OS RNG).
pub fn new_secret_id() -> String {
    let mut b = [0u8; 16];
    crate::provider::fill_random(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40; // v4
    b[8] = (b[8] & 0x3f) | 0x80; // variant
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

pub fn b64_encode(data: &[u8]) -> String {
    // Minimal standard base64 (no external dep; small, audited table).
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

pub fn b64_decode(s: &str) -> AppResult<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a' + 26) as u32,
            b'0'..=b'9' => (c - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' => continue,
            _ => {
                return Err(AppError::new(ErrorCode::InvalidInput, "invalid base64"));
            }
        };
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

fn map_db(ctx: &str, e: rusqlite::Error) -> app_errors::AppError {
    tracing::debug!(ctx, error = %e, "vault db error");
    app_errors::AppError::new(ErrorCode::Database, format!("vault db error ({ctx})"))
}

fn corrupt(ctx: &str, e: serde_json::Error) -> app_errors::AppError {
    app_errors::AppError::new(ErrorCode::VaultIntegrity, format!("{ctx} corrupt")).with_fields(
        vec![app_errors::FieldError {
            field: "json".into(),
            problem: e.to_string(),
        }],
    )
}
