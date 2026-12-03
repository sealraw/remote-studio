//! Vault auto-lock service (M29 advanced settings): the REAL consumer of
//! `security.lock.auto_lock_s`. Locks the runtime vault after N seconds of
//! vault inactivity (0 = off). Activity = vault secret mutations
//! (`VaultEvent::SecretChanged`/`SecretRemoved`) and explicit
//! `Runtime::note_vault_activity()` calls from the UI layer. Lock itself
//! emits `LockStateChanged`, which is deliberately NOT activity — a lock
//! must not keep the vault open.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use app_events::{Category, Event, EventBus};

pub struct VaultAutoLock {
    vault: std::sync::Arc<credential_vault::Vault>,
    settings: settings_engine::SettingsEngine,
    last_activity_ms: AtomicU64,
    spawned: AtomicBool,
    /// Test seam: when true the background ticker skips its tick so
    /// timing assertions run deterministically via manual `tick()` calls.
    ticker_paused: AtomicBool,
    observing: AtomicBool,
}

impl VaultAutoLock {
    pub fn new(
        vault: Arc<credential_vault::Vault>,
        settings: settings_engine::SettingsEngine,
    ) -> Self {
        Self {
            vault,
            settings,
            last_activity_ms: AtomicU64::new(now_ms()),
            spawned: AtomicBool::new(false),
            ticker_paused: AtomicBool::new(false),
            observing: AtomicBool::new(false),
        }
    }

    /// UI-triggered activity (copy secret, open vault screen): reset idle.
    pub fn note_activity(&self) {
        self.last_activity_ms
            .store(now_ms(), std::sync::atomic::Ordering::Relaxed);
    }

    /// Test seam: pauses/resumes the background ticker. While paused the
    /// spawned thread still runs but skips `tick()`, so wall-clock assertions
    /// never race the ticker; tests drive the deadline via exposed `tick()`.
    /// Symmetric with `force_idle_for` (same seam class). Manual `tick()`
    /// calls are unaffected.
    pub fn set_ticker_paused(&self, paused: bool) {
        self.ticker_paused
            .store(paused, std::sync::atomic::Ordering::SeqCst);
    }

    /// Starts the 1 s ticker. Idempotent: a second call is a no-op.
    pub fn spawn(self: &std::sync::Arc<Self>) {
        if self.spawned.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        std::thread::Builder::new()
            .name("vault-auto-lock".into())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_secs(1));
                if !me.ticker_paused.load(Ordering::SeqCst) {
                    me.tick();
                }
            })
            .expect("spawn vault auto-lock thread");
    }

    /// Subscribes to `Category::Vault` so secret mutations
    /// (`SecretChanged`/`SecretRemoved`) count as activity — the same bus the
    /// vault publishes on. `LockStateChanged` is deliberately ignored: a lock
    /// must not keep the vault open. Idempotent via `observing`.
    pub fn observe(self: &Arc<Self>, bus: EventBus) {
        if self.observing.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = Arc::clone(self);
        std::thread::Builder::new()
            .name("vault-auto-lock-events".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("vault auto-lock event runtime");
                rt.block_on(async move {
                    let mut rx = bus.subscribe(&[Category::Vault]);
                    while let Ok(ev) = rx.recv().await {
                        if let Event::Vault(
                            app_events::events::VaultEvent::SecretChanged { .. }
                            | app_events::events::VaultEvent::SecretRemoved { .. },
                        ) = ev
                        {
                            me.note_activity();
                        }
                    }
                });
            })
            .expect("spawn vault auto-lock event thread");
    }

    /// One deadline check. Exposed for tests: no sleeps needed beyond the
    /// settings-under-test idiom.
    pub fn tick(&self) {
        // Uninitialized or already locked → nothing to enforce.
        if self.vault.status() != credential_vault::VaultStatus::Unlocked {
            return;
        }
        let secs = self
            .settings
            .get_effective(None, None, "security.lock.auto_lock_s")
            .ok()
            .and_then(|eff| eff.value.get("v").and_then(serde_json::Value::as_i64))
            // Def default 300 s; corrupt row → fail closed (keep default).
            .unwrap_or(300);
        if secs <= 0 {
            return; // 0 = off
        }
        let last = self.last_activity_ms.load(Ordering::Relaxed);
        let idle_ms = now_ms().saturating_sub(last);
        if idle_ms >= (secs as u64) * 1000 {
            self.vault.lock();
        }
    }

    /// Test hook: age the idle clock without sleeping for real seconds.
    pub fn force_idle_for(&self, secs: u64) {
        let back = now_ms()
            .saturating_sub(secs.saturating_mul(1000))
            .saturating_sub(1);
        self.last_activity_ms.store(back, Ordering::Relaxed);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::from_secs(0))
        .as_millis() as u64
}

#[cfg(test)]
mod auto_lock_tests {
    use super::*;
    use crate::settings_defs::builtin_defs;
    use app_events::EventBus;

    fn service(vault: std::sync::Arc<credential_vault::Vault>) -> VaultAutoLock {
        let db = app_db::Db::open_in_memory().expect("db");
        let engine = settings_engine::SettingsEngine::new(db, EventBus::new(), builtin_defs())
            .expect("engine");
        VaultAutoLock::new(vault, engine)
    }

    fn provider_with(p: &str) -> credential_vault::provider::PassphraseKeyProvider {
        credential_vault::provider::PassphraseKeyProvider::new(secrecy::SecretString::from(
            p.to_owned(),
        ))
        .expect("provider")
    }

    fn unlocked_vault() -> std::sync::Arc<credential_vault::Vault> {
        let db = app_db::Db::open_in_memory().expect("db");
        let vault = std::sync::Arc::new(credential_vault::Vault::new(db.clone(), EventBus::new()));
        vault.create(&provider_with("pw")).expect("create");
        // Unlock re-derives with the STORED salt (fresh provider salt would
        // fail the key check — see D-0xx key-check semantics).
        use app_db::repo::WithDb;
        let header = credential_vault::repo::VaultRepo::new(db)
            .load_header()
            .expect("header")
            .expect("header present");
        let salt: [u8; 16] = credential_vault::repo::b64_decode(&header.kdf.salt_b64)
            .expect("salt")
            .try_into()
            .expect("salt len");
        vault
            .open(
                &credential_vault::provider::PassphraseKeyProvider::with_salt(
                    secrecy::SecretString::from("pw".to_owned()),
                    salt,
                ),
            )
            .expect("open");
        vault
    }

    #[test]
    fn locks_after_configured_idle() {
        let vault = unlocked_vault();
        let s = service(vault.clone());
        s.settings
            .set(
                settings_engine::Scope::Global,
                settings_engine::ScopeKey::Profile(String::new()),
                "security.lock.auto_lock_s",
                &serde_json::json!({"t":"int","v":2}),
            )
            .expect("set");
        s.force_idle_for(3);
        s.tick();
        assert_eq!(vault.status(), credential_vault::VaultStatus::Locked);
    }

    #[test]
    fn fresh_activity_prevents_lock() {
        let vault = unlocked_vault();
        let s = service(vault.clone());
        s.settings
            .set(
                settings_engine::Scope::Global,
                settings_engine::ScopeKey::Profile(String::new()),
                "security.lock.auto_lock_s",
                &serde_json::json!({"t":"int","v":2}),
            )
            .expect("set");
        s.note_activity(); // just now
        s.tick();
        assert_eq!(vault.status(), credential_vault::VaultStatus::Unlocked);
    }

    #[test]
    fn zero_disables_locking() {
        let vault = unlocked_vault();
        let s = service(vault.clone());
        s.settings
            .set(
                settings_engine::Scope::Global,
                settings_engine::ScopeKey::Profile(String::new()),
                "security.lock.auto_lock_s",
                &serde_json::json!({"t":"int","v":0}),
            )
            .expect("set");
        s.force_idle_for(3600);
        s.tick();
        assert_eq!(vault.status(), credential_vault::VaultStatus::Unlocked);
    }

    #[test]
    fn locked_vault_is_left_alone() {
        let vault = unlocked_vault();
        let s = service(vault.clone());
        s.settings
            .set(
                settings_engine::Scope::Global,
                settings_engine::ScopeKey::Profile(String::new()),
                "security.lock.auto_lock_s",
                &serde_json::json!({"t":"int","v":2}),
            )
            .expect("set");
        vault.lock();
        s.force_idle_for(3600);
        s.tick(); // must not panic or emit a second lock event
        assert_eq!(vault.status(), credential_vault::VaultStatus::Locked);
    }

    #[test]
    fn uninitialized_vault_is_inert() {
        let db = app_db::Db::open_in_memory().expect("db");
        let vault = std::sync::Arc::new(credential_vault::Vault::new(db, EventBus::new()));
        let s = service(vault.clone());
        s.settings
            .set(
                settings_engine::Scope::Global,
                settings_engine::ScopeKey::Profile(String::new()),
                "security.lock.auto_lock_s",
                &serde_json::json!({"t":"int","v":2}),
            )
            .expect("set");
        s.force_idle_for(3600);
        s.tick();
        assert_eq!(vault.status(), credential_vault::VaultStatus::Uninitialized);
    }
}
