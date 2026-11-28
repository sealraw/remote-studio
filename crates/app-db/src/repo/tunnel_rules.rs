//! Tunnel rules persistence (P6-02, migration 0004).

use app_errors::AppResult;
use rusqlite::{params, Connection, OptionalExtension};

use crate::{db_err, Db};

/// Forwarding rule kind, mirroring the OpenSSH flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RuleKind {
    /// Local listener → `direct-tcpip` per accept (`-L`).
    Local,
    /// Remote `tcpip-forward` listener → local target per accept (`-R`).
    Remote,
    /// Local SOCKS5 listener (`-D`).
    Dynamic,
}

impl RuleKind {
    fn tag(self) -> &'static str {
        match self {
            RuleKind::Local => "local",
            RuleKind::Remote => "remote",
            RuleKind::Dynamic => "dynamic",
        }
    }

    fn from_tag(tag: &str) -> Option<Self> {
        match tag {
            "local" => Some(RuleKind::Local),
            "remote" => Some(RuleKind::Remote),
            "dynamic" => Some(RuleKind::Dynamic),
            _ => None,
        }
    }
}

/// One configured forwarding rule.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TunnelRule {
    /// Row id; `None` before the first save.
    pub id: Option<i64>,
    /// Owning profile id.
    pub profile_id: String,
    /// Forwarding kind.
    pub kind: RuleKind,
    /// Local bind address (`127.0.0.1` default; remote kinds: the address
    /// the SSH server binds).
    pub bind_address: String,
    /// Local bind port; 0 = resolve at open time (autosave persists the
    /// resolved value).
    pub bind_port: u16,
    /// Target host as seen from the SSH server (local kind; remote pump).
    pub target_host: String,
    /// Target port as seen from the SSH server (local kind; remote pump).
    pub target_port: u16,
    /// Disabled rules are skipped by the tunnel manager's open path.
    pub enabled: bool,
}

/// Tunnel rules repository over `tunnel_rules`.
#[derive(Clone)]
pub struct TunnelRulesRepo {
    db: Db,
}

impl super::WithDb for TunnelRulesRepo {
    fn new(db: Db) -> Self {
        Self { db }
    }
}

impl TunnelRulesRepo {
    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock()
    }

    /// Inserts or updates (by `id`); returns the row id.
    pub fn save(&self, rule: &TunnelRule) -> AppResult<i64> {
        let conn = self.conn();
        let kind = rule.kind.tag();
        match rule.id {
            Some(id) => {
                conn.execute(
                    "UPDATE tunnel_rules SET profile_id=?1, kind=?2, bind_address=?3,
                     bind_port=?4, target_host=?5, target_port=?6, enabled=?7 WHERE id=?8",
                    params![
                        rule.profile_id,
                        kind,
                        rule.bind_address,
                        rule.bind_port as i64,
                        rule.target_host,
                        rule.target_port as i64,
                        rule.enabled as i64,
                        id,
                    ],
                )
                .map_err(|e| db_err("tunnel_rules.save(update)", e))?;
                Ok(id)
            }
            None => {
                conn.execute(
                    "INSERT INTO tunnel_rules (profile_id, kind, bind_address, bind_port,
                     target_host, target_port, enabled) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                    params![
                        rule.profile_id,
                        kind,
                        rule.bind_address,
                        rule.bind_port as i64,
                        rule.target_host,
                        rule.target_port as i64,
                        rule.enabled as i64,
                    ],
                )
                .map_err(|e| db_err("tunnel_rules.save(insert)", e))?;
                Ok(conn.last_insert_rowid())
            }
        }
    }

    /// All rules for a profile, in creation order.
    pub fn list_for_profile(&self, profile_id: &str) -> AppResult<Vec<TunnelRule>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, profile_id, kind, bind_address, bind_port, target_host,
                 target_port, enabled FROM tunnel_rules WHERE profile_id=?1 ORDER BY id",
            )
            .map_err(|e| db_err("tunnel_rules.list prepare", e))?;
        let rows = stmt
            .query_map(params![profile_id], row_to_rule)
            .map_err(|e| db_err("tunnel_rules.list query", e))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| db_err("tunnel_rules.list collect", e))
    }

    /// One rule by id.
    pub fn get(&self, id: i64) -> AppResult<Option<TunnelRule>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT id, profile_id, kind, bind_address, bind_port, target_host,
             target_port, enabled FROM tunnel_rules WHERE id=?1",
            params![id],
            row_to_rule,
        )
        .optional()
        .map_err(|e| db_err("tunnel_rules.get", e))
    }

    /// Deletes a rule by id; returns whether a row was removed.
    pub fn delete(&self, id: i64) -> AppResult<bool> {
        let conn = self.conn();
        conn.execute("DELETE FROM tunnel_rules WHERE id=?1", params![id])
            .map(|n| n > 0)
            .map_err(|e| db_err("tunnel_rules.delete", e))
    }
}

fn row_to_rule(row: &rusqlite::Row<'_>) -> rusqlite::Result<TunnelRule> {
    let kind_tag: String = row.get(2)?;
    Ok(TunnelRule {
        id: Some(row.get(0)?),
        profile_id: row.get(1)?,
        kind: RuleKind::from_tag(&kind_tag).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                format!("unknown rule kind '{kind_tag}'").into(),
            )
        })?,
        bind_address: row.get(3)?,
        bind_port: row.get::<_, i64>(4)? as u16,
        target_host: row.get(5)?,
        target_port: row.get::<_, i64>(6)? as u16,
        enabled: row.get::<_, i64>(7)? != 0,
    })
}

#[cfg(test)]
mod tests {

    use super::super::WithDb;
    use super::*;
    #[test]
    fn rule_roundtrip_all_kinds() {
        let db = Db::open_in_memory().unwrap();
        let repo = TunnelRulesRepo::new(db.clone());
        for (kind, target) in [
            (RuleKind::Local, ("127.0.0.1", 8080)),
            (RuleKind::Remote, ("", 0)),
            (RuleKind::Dynamic, ("", 0)),
        ] {
            let rule = TunnelRule {
                id: None,
                profile_id: "p-x".into(),
                kind,
                bind_address: "127.0.0.1".into(),
                bind_port: 0,
                target_host: target.0.into(),
                target_port: target.1,
                enabled: true,
            };
            let id = repo.save(&rule).unwrap();
            let row = repo.get(id).unwrap().unwrap();
            assert_eq!(row.kind, kind);
        }
        assert_eq!(repo.list_for_profile("p-x").unwrap().len(), 3);
    }

    #[test]
    fn update_and_delete() {
        let db = Db::open_in_memory().unwrap();
        let repo = TunnelRulesRepo::new(db.clone());
        let mut rule = TunnelRule {
            id: None,
            profile_id: "p-x".into(),
            kind: RuleKind::Local,
            bind_address: "127.0.0.1".into(),
            bind_port: 0,
            target_host: "h".into(),
            target_port: 1,
            enabled: true,
        };
        rule.id = Some(repo.save(&rule).unwrap());
        rule.bind_port = 2222;
        rule.enabled = false;
        repo.save(&rule).unwrap();
        let row = repo.get(rule.id.unwrap()).unwrap().unwrap();
        assert_eq!(row.bind_port, 2222);
        assert!(!row.enabled);
        assert!(repo.delete(rule.id.unwrap()).unwrap());
        assert!(repo.get(rule.id.unwrap()).unwrap().is_none());
    }
}
