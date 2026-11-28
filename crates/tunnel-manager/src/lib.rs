//! Tunnel rules + lifecycle (P6-02).
//!
//! Persistence lives in `app_db::repo::tunnel_rules` (migration 0004); this
//! crate is the LIFECYCLE: open every enabled rule of a profile over a LIVE
//! SSH session handle, surface the actually-bound ports, persist resolved
//! ports back (autosave on connect), and close everything on demand.
//!
//! Real forwarding primitives live in `ssh-engine::forward` — no second
//! forward implementation here.

use app_db::repo::tunnel_rules::{RuleKind, TunnelRule, TunnelRulesRepo};
use app_db::repo::WithDb as _;
use app_db::Db;
use app_errors::{AppError, AppResult, ErrorCode};
use ssh_engine::forward;

/// The engine-reported resolution of one rule (autosave input).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedRule {
    /// Rule that was opened.
    pub rule_id: i64,
    /// Port actually bound by the engine.
    pub bound_port: u16,
}

/// One live tunnel the manager opened. The forward lives in a shared cell:
/// the manager tracks it (so `close_all` stops everything) while the caller
/// holds `LiveTunnel` handles returned from `open_*`.
pub struct LiveTunnel {
    /// Rule that produced this tunnel.
    pub rule_id: i64,
    /// Port actually bound locally (for `-R`: the server-reported port).
    pub bound_port: u16,
    forward: std::sync::Arc<ForwardCell>,
}

/// Shared forward slot: filled once at open, taken at close.
pub struct ForwardCell(std::sync::Mutex<Option<Forward>>);

impl ForwardCell {
    fn fill(fwd: Forward) -> Self {
        Self(std::sync::Mutex::new(Some(fwd)))
    }

    /// Takes the forward out (idempotent; `None` after a close).
    fn take(&self) -> Option<Forward> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

enum Forward {
    /// `-L`/`-D`: `LocalForward::stop` aborts accept + pumps.
    Local(forward::LocalForward),
    /// `-R`: the `RemoteForward` owns the cancel handle + accept queue.
    Remote(forward::RemoteForward),
}

/// Tunnel lifecycle manager: opens/closes a profile's rules over live SSH
/// sessions; persists resolved ports (autosave on connect).
pub struct TunnelManager {
    db: Db,
    live: std::sync::Mutex<Vec<LiveTunnel>>,
}

// TunnelManager must be reachable from the JNI thread that owns the runtime
// handle; the interior Mutex is the only shared state.
unsafe impl Send for TunnelManager {}
unsafe impl Sync for TunnelManager {}

impl TunnelManager {
    /// Builds the manager over the shared DB.
    pub fn new(db: Db) -> Self {
        Self {
            db,
            live: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// All rules for a profile.
    pub fn rules_for_profile(&self, profile_id: &str) -> AppResult<Vec<TunnelRule>> {
        TunnelRulesRepo::new(self.db.clone()).list_for_profile(profile_id)
    }

    /// Persists a resolved bind port back into the rule row (autosave).
    pub fn record_resolution(&self, resolved: ResolvedRule) -> AppResult<()> {
        let repo = TunnelRulesRepo::new(self.db.clone());
        let mut rule = repo
            .get(resolved.rule_id)?
            .ok_or_else(|| missing_rule(resolved.rule_id))?;
        rule.bind_port = resolved.bound_port;
        repo.save(&rule)?;
        Ok(())
    }

    /// Opens every enabled local/dynamic rule of `profile_id` over a live
    /// SSH handle. Rules with `bind_port = 0` open on an OS-assigned port
    /// and the resolved port is persisted back (autosave on connect).
    pub async fn open_for_handle(
        &self,
        profile_id: &str,
        handle: russh::client::Handle<ssh_engine::SshHandler>,
    ) -> AppResult<Vec<LiveTunnel>> {
        let rules = self.rules_for_profile(profile_id)?;
        let mut handle_slot = Some(handle);
        let mut opened = Vec::new();
        for rule in rules.iter().filter(|r| r.enabled) {
            // each open CONSUMES the handle: the first enabled local/dynamic
            // rule gets it; additional rules need their own session (the
            // engine parks one handle per connect — see Runtime::tunnels_open).
            let fwd = match rule.kind {
                RuleKind::Local => {
                    forward::open_forward(
                        take_handle(&mut handle_slot),
                        rule.bind_port,
                        rule.target_host.clone(),
                        rule.target_port,
                    )
                    .await?
                }
                RuleKind::Dynamic => {
                    forward::open_dynamic_forward(take_handle(&mut handle_slot), rule.bind_port)
                        .await?
                }
                // Remote rules need a FRESH dial per D-033 (the queue must
                // be armed before connect); use `open_remote_for_profile`.
                RuleKind::Remote => continue,
            };
            let bound_port = fwd.local_addr.port();
            let cell = std::sync::Arc::new(ForwardCell::fill(Forward::Local(fwd)));
            opened.push(LiveTunnel {
                rule_id: rule.id.unwrap_or_default(),
                bound_port,
                forward: cell.clone(),
            });
        }
        // Autosave: persist resolved ports for rules that were 0.
        for t in &opened {
            if let Some(rule) = TunnelRulesRepo::new(self.db.clone()).get(t.rule_id)? {
                if rule.bind_port == 0 {
                    self.record_resolution(ResolvedRule {
                        rule_id: t.rule_id,
                        bound_port: t.bound_port,
                    })?;
                }
            }
        }
        self.lock().extend(opened.iter().map(|t| LiveTunnel {
            rule_id: t.rule_id,
            bound_port: t.bound_port,
            forward: t.forward.clone(),
        }));
        Ok(opened)
    }

    /// Opens every enabled remote (`-R`) rule of `profile_id`; each gets a
    /// fresh dial (D-033: the forwarded-tcpip queue must be armed before
    /// connect, which only a fresh session guarantees).
    pub async fn open_remote_for_profile(
        &self,
        profile_id: &str,
        vault: std::sync::Arc<credential_vault::Vault>,
    ) -> AppResult<Vec<LiveTunnel>> {
        let rules = self.rules_for_profile(profile_id)?;
        let mut opened = Vec::new();
        for rule in rules
            .iter()
            .filter(|r| r.enabled && r.kind == RuleKind::Remote)
        {
            let profile = connection_manager::profile_store::ProfileStore::new(self.db.clone())
                .get(profile_id)?
                .ok_or_else(|| missing_profile(profile_id))?;
            let mut fwd = forward::open_remote_forward(
                &profile,
                self.db.clone(),
                vault.clone(),
                &rule.bind_address,
                rule.bind_port,
            )
            .await?;
            let bound_port = fwd.bound_port;
            if !rule.target_host.is_empty() && rule.target_port > 0 {
                fwd.spawn_pump(rule.target_host.clone(), rule.target_port);
            }
            let cell = std::sync::Arc::new(ForwardCell::fill(Forward::Remote(fwd)));
            opened.push(LiveTunnel {
                rule_id: rule.id.unwrap_or_default(),
                bound_port,
                forward: cell.clone(),
            });
        }
        for t in &opened {
            if let Some(rule) = TunnelRulesRepo::new(self.db.clone()).get(t.rule_id)? {
                if rule.bind_port == 0 {
                    self.record_resolution(ResolvedRule {
                        rule_id: t.rule_id,
                        bound_port: t.bound_port,
                    })?;
                }
            }
        }
        self.lock().extend(opened.iter().map(|t| LiveTunnel {
            rule_id: t.rule_id,
            bound_port: t.bound_port,
            forward: t.forward.clone(),
        }));
        Ok(opened)
    }

    /// Closes every tunnel the manager opened and releases the ports.
    pub async fn close_all(&self) {
        let live = std::mem::take(&mut *self.lock());
        for t in live {
            match t.forward.take() {
                Some(Forward::Local(f)) => f.stop(),
                Some(Forward::Remote(f)) => f.stop().await,
                None => {}
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<LiveTunnel>> {
        self.live.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn missing_rule(id: i64) -> AppError {
    AppError::new(ErrorCode::NotFound, format!("unknown tunnel rule {id}"))
}

fn missing_profile(id: &str) -> AppError {
    AppError::new(ErrorCode::NotFound, format!("unknown profile '{id}'"))
}

/// Pops the parked session handle (the manager owns it once handed over).
fn take_handle(
    slot: &mut Option<russh::client::Handle<ssh_engine::SshHandler>>,
) -> russh::client::Handle<ssh_engine::SshHandler> {
    slot.take()
        .expect("session handle already consumed by an earlier rule")
}
