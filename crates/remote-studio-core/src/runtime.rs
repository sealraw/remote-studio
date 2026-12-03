//! Plain-Rust runtime wired from the P1 crates. The JNI bridge is a thin
//! orchestrator over this; everything here is host-testable without Android.

use app_db::Db;
use app_errors::{AppError, AppResult};
use app_events::{EventBus, Receiver};
use connection_manager::profile_store::ProfileStore;
use connection_manager::{ConnectionManager, EngineRegistry, Lifecycle, ReconnectPolicy};
use credential_vault::{Vault, VaultStatus};
use settings_engine::SettingsEngine;
use std::sync::Arc;
use std::time::Instant;

/// Handle id for the singleton runtime across the JNI boundary.
pub type RuntimeHandle = u64;

/// Runtime: owns DB, bus, settings, vault, connection manager.
pub struct Runtime {
    db: Db,
    bus: EventBus,
    settings: SettingsEngine,
    vault: Arc<Vault>,
    manager: ConnectionManager,
    engine: Arc<ssh_engine::SshEngine>,
    tunnel_manager: Arc<tunnel_manager::TunnelManager>,
    vnc_service: Arc<crate::vnc::VncService>,
    rdp_service: Arc<crate::rdp::RdpService>,
    monitor: Arc<crate::monitor::MonitorService>,
    diagnostics: Arc<crate::diagnostics::DiagnosticsService>,
    vault_auto_lock: Arc<crate::vault_lock::VaultAutoLock>,
}

impl Runtime {
    /// Opens (or creates) the app database under `data_dir` and wires services.
    pub fn init(data_dir: &str) -> AppResult<Self> {
        // v0.10.3: verbose init tracing to <data_dir>/init.log (plain
        // std::fs, independent of db/bus health) — each substep logs ok/ERR
        // with the error's Debug format so an on-device failure names the
        // exact component instead of a bare "core init failed".
        crate::init_trace::begin(data_dir);
        let t0 = Instant::now();
        let r = std::fs::create_dir_all(data_dir).map_err(|e| {
            AppError::new(app_errors::ErrorCode::Internal, format!("data dir: {e:?}"))
        });
        crate::init_trace::step(
            "create_dir_all",
            &r.as_ref().map(|_| ()).map_err(|e| format!("{e:?}")),
            t0.elapsed(),
        );
        r?;
        let t1 = Instant::now();
        let db = Db::open(std::path::Path::new(data_dir).join("remote-studio.db"));
        crate::init_trace::step(
            "db open (pragmas WAL/FK/sync + integrity + migrations)",
            &db.as_ref().map(|_| ()).map_err(|e| format!("{e:?}")),
            t1.elapsed(),
        );
        let db = db?;
        let bus = EventBus::new();
        let t2 = Instant::now();
        let settings = SettingsEngine::new(
            db.clone(),
            bus.clone(),
            crate::settings_defs::builtin_defs(),
        );
        crate::init_trace::step(
            "settings engine",
            &settings.as_ref().map(|_| ()).map_err(|e| format!("{e:?}")),
            t2.elapsed(),
        );
        let settings = settings?;
        let vault = Arc::new(Vault::new(db.clone(), bus.clone()));
        // Real engines register here at startup; ssh-engine is the first
        // (P2-01). Additional protocols register as their milestones land.
        let ssh_engine_handle = Arc::new(ssh_engine::SshEngine::new(db.clone(), vault.clone()));
        let mut engines = EngineRegistry::default();
        engines.register(ssh_engine_handle.clone());
        // VNC engine (P4-05): the service owns its own runtime; the engine
        // wires through the shared registry. Bound to the app runtime at the
        // first vncConnect (real runtime input).
        let vnc_service = Arc::new(crate::vnc::VncService::new());
        engines.register(Arc::new(crate::vnc::VncEngine {
            service: vnc_service.clone(),
        }));
        crate::vnc::set_shared_service(vnc_service.clone());
        // RDP engine (P5-03): same wiring as VNC — service owns a runtime,
        // engine dispatches rdp profiles, shared static is bridge-only.
        let rdp_service = Arc::new(crate::rdp::RdpService::new());
        engines.register(Arc::new(crate::rdp::RdpEngine {
            service: rdp_service.clone(),
        }));
        crate::rdp::set_shared_rdp_service(rdp_service.clone());
        let registry = connection_manager::SessionRegistry::new(bus.clone(), 0);
        let t3 = Instant::now();
        let manager = ConnectionManager::new(
            db.clone(),
            bus.clone(),
            registry,
            engines,
            Lifecycle {
                auto_reconnect: true,
            },
            ReconnectPolicy::default(),
        );
        crate::init_trace::step(
            "connection manager",
            &manager.as_ref().map(|_| ()).map_err(|e| format!("{e:?}")),
            t3.elapsed(),
        );
        let manager = manager?;
        let tunnel_manager = Arc::new(tunnel_manager::TunnelManager::new(db.clone()));
        // Monitor service (P7-01). ONE service per runtime: it owns the
        // parked per-profile SSH handles, so rebuilding it per getter call
        // would drop every parked handle and force a full re-dial per poll.
        // The `monitoring.poll_interval_s` setting remains a UI poll-cadence
        // knob (Kotlin LaunchedEffect); suppression uses the service's own
        // min_interval (default 5 s).
        let monitor = Arc::new(
            crate::monitor::MonitorService::new(db.clone(), vault.clone())
                .with_bus(bus.clone())
                .with_settings(settings.clone()),
        );
        // Diagnostics (P8-02): persistent `Category::Error` subscriber writing
        // a bounded, level-filtered log to app-db. `spawn` handshakes so the
        // subscriber is live before init returns.
        let diagnostics = Arc::new(
            crate::diagnostics::DiagnosticsService::new(db.clone()).with_settings(settings.clone()),
        );
        diagnostics.spawn(bus.clone());
        // Vault auto-lock (M29): locks an unlocked vault after
        // `security.lock.auto_lock_s` seconds of inactivity (0 = off).
        let vault_auto_lock = Arc::new(crate::vault_lock::VaultAutoLock::new(
            vault.clone(),
            settings.clone(),
        ));
        vault_auto_lock.observe(bus.clone());
        vault_auto_lock.spawn();
        // v0.10.3 on-device probe: prove the db can WRITE (two real
        // transactions: set + reset of `general.theme` at its own default —
        // state unchanged). The real on-device risk is WAL/-shm mmap on
        // app-writable storage; this fails loudly here.
        let t4 = Instant::now();
        let probe = settings
            .set(
                settings_engine::Scope::Global,
                settings_engine::ScopeKey::Profile(String::new()),
                "general.theme",
                &serde_json::json!({"t":"enum","v":"system"}),
            )
            .and_then(|_| {
                settings
                    .reset(
                        settings_engine::Scope::Global,
                        settings_engine::ScopeKey::Profile(String::new()),
                        "general.theme",
                    )
                    .map(|_| ())
            });
        crate::init_trace::step(
            "db write probe (set+reset general.theme)",
            &probe.map_err(|e| format!("{e:?}")),
            t4.elapsed(),
        );
        crate::init_trace::ok("init end", t0.elapsed());
        Ok(Self {
            db,
            bus,
            settings,
            vault,
            manager,
            engine: ssh_engine_handle,
            tunnel_manager,
            vnc_service,
            rdp_service,
            monitor,
            diagnostics,
            vault_auto_lock,
        })
    }

    /// Vault auto-lock service (M29): real consumer of
    /// `security.lock.auto_lock_s`.
    pub fn vault_auto_lock(&self) -> Arc<crate::vault_lock::VaultAutoLock> {
        self.vault_auto_lock.clone()
    }

    /// UI-reported vault activity (copy-to-clipboard, vault screen open):
    /// resets the auto-lock idle deadline.
    pub fn note_vault_activity(&self) {
        self.vault_auto_lock.note_activity();
    }
    /// Diagnostics service (P8-02): bounded persisted error log.
    pub fn diagnostics(&self) -> Arc<crate::diagnostics::DiagnosticsService> {
        self.diagnostics.clone()
    }
    /// Monitor service (P7-01): snapshot polling with provenance. The same
    /// instance is returned every call — its parked handles must survive
    /// across polls (a fresh service would re-dial per poll).
    pub fn monitor(&self) -> Arc<crate::monitor::MonitorService> {
        self.monitor.clone()
    }

    /// Database handle (for repos that need direct access).
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// Event bus.
    pub fn bus(&self) -> &EventBus {
        &self.bus
    }

    /// Settings engine.
    pub fn settings(&self) -> &SettingsEngine {
        &self.settings
    }

    /// Credential vault.
    /// This runtime's VNC service (the engine's instance; test/bridge parity
    /// with `shared_service()` without the process-static race).
    pub fn vnc_service(&self) -> Arc<crate::vnc::VncService> {
        self.vnc_service.clone()
    }

    /// This runtime's RDP service (D-029 parity: tests use this, not the
    /// process-static `shared_rdp_service()`).
    pub fn rdp_service(&self) -> Arc<crate::rdp::RdpService> {
        self.rdp_service.clone()
    }

    /// Arc-cloned vault (for engines that need owned handles).
    pub fn vault_arc(&self) -> Arc<Vault> {
        self.vault.clone()
    }

    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    /// Connection manager.
    /// The SSH engine (P2-04 terminal service construction).
    pub fn ssh_engine(&self) -> &Arc<ssh_engine::SshEngine> {
        &self.engine
    }

    pub fn manager(&self) -> &ConnectionManager {
        &self.manager
    }

    /// Profile store over the runtime DB.
    pub fn profiles(&self) -> ProfileStore {
        ProfileStore::new(self.db.clone())
    }

    /// Tunnel manager (P6-02): rule CRUD + live forward tracking.
    pub fn tunnels(&self) -> Arc<tunnel_manager::TunnelManager> {
        self.tunnel_manager.clone()
    }

    /// Vault status as a stable int for the JNI surface:
    /// 0 = uninitialized, 1 = unlocked, 2 = locked.
    pub fn vault_status_code(&self) -> i32 {
        match self.vault.status() {
            VaultStatus::Uninitialized => 0,
            VaultStatus::Unlocked => 1,
            VaultStatus::Locked => 2,
        }
    }

    /// Unlocks the vault with a passphrase. The stored header carries the
    /// KDF salt; unlock re-derives the key with it and verifies the check.
    pub fn vault_unlock(&self, passphrase: &str) -> AppResult<()> {
        let secret = secrecy_passphrase(passphrase);
        let header = {
            use app_db::repo::WithDb;
            credential_vault::repo::VaultRepo::new(self.db.clone())
                .load_header()?
                .ok_or_else(|| AppError::new(app_errors::ErrorCode::NotFound, "no vault exists"))?
        };
        let salt: [u8; 16] = credential_vault::repo::b64_decode(&header.kdf.salt_b64)?
            .try_into()
            .map_err(|_| AppError::new(app_errors::ErrorCode::VaultIntegrity, "bad stored salt"))?;
        let provider = credential_vault::provider::PassphraseKeyProvider::with_salt(secret, salt);
        self.vault.open(&provider)?;
        // Unlocking IS vault activity: start the auto-lock idle window
        // here. Without this, the idle clock still carries the pre-lock
        // timestamp, so the first ≤1 s tick re-locks a just-unlocked vault
        // (auto-lock fired while backgrounded → user returns, unlocks →
        // locked again within a second). Caught as CI flake in
        // vault_auto_lock::activity_resets_idle_deadline.
        self.vault_auto_lock.note_activity();
        Ok(())
    }

    /// Creates the vault with a passphrase. Fails if one already exists.
    pub fn vault_create(&self, passphrase: &str) -> AppResult<()> {
        let provider =
            credential_vault::provider::PassphraseKeyProvider::new(secrecy_passphrase(passphrase))?;
        self.vault.create(&provider)?;
        // Creating the vault unlocks it: same idle-window reset as unlock.
        self.vault_auto_lock.note_activity();
        Ok(())
    }

    /// Subscribes to all event categories (single stream for the UI eventPump).
    pub fn subscribe_all(&self) -> Receiver {
        use app_events::Category;
        self.bus.subscribe(&[
            Category::Connection,
            Category::Session,
            Category::Settings,
            Category::Vault,
            Category::Transfer,
            Category::Monitor,
            Category::Automation,
            Category::Diagnostics,
            Category::Error,
        ])
    }
}

/// Net diagnostics (P6-03/M17): stateless module functions — no runtime
/// handle needed. Exposed here as the single import point for the bridge.
#[allow(unsafe_code)]
pub mod net_diag {
    pub use net_diagnostics::icmp;
    pub use net_diagnostics::{dns, echo, mdns, scan, tls};
}
fn secrecy_passphrase(p: &str) -> secrecy::SecretBox<str> {
    use secrecy::SecretBox;
    SecretBox::new(p.to_string().into_boxed_str())
}

/// Crate version for `coreVersion()`.
pub fn core_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Shared convenience: an `Arc`-ed runtime pointer for the JNI layer.
pub type SharedRuntime = Arc<Runtime>;

#[cfg(test)]
mod runtime_tests {
    use super::*;

    #[test]
    fn init_wires_all_services() {
        let dir = tempfile::tempdir().unwrap();
        let rt = Runtime::init(dir.path().to_str().unwrap()).unwrap();
        assert_eq!(rt.vault_status_code(), 0, "uninitialized vault");
        assert_eq!(core_version(), "0.1.0");
        // Settings defs are registered and readable with defaults.
        let eff = rt
            .settings()
            .get_effective(None, None, "terminal.font.size")
            .unwrap();
        assert_eq!(eff.value, serde_json::json!({"t":"int","v":14}));
        // P7-01: the monitor getter returns the SAME service every call —
        // its parked per-profile handles must survive across polls.
        let m1 = rt.monitor();
        let m2 = rt.monitor();
        assert!(
            Arc::ptr_eq(&m1, &m2),
            "monitor() must not rebuild the service (would drop parked handles)"
        );
        // The poll-interval setting def exists with its 5 s default.
        let poll = rt
            .settings()
            .get_effective(None, None, "monitoring.poll_interval_s")
            .unwrap();
        assert_eq!(poll.value, serde_json::json!({"t":"int","v":5}));
    }

    #[test]
    fn vault_lifecycle_over_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let rt = Runtime::init(dir.path().to_str().unwrap()).unwrap();
        assert!(rt.vault_unlock("pass").is_err(), "no vault yet");
        rt.vault_create("hunter2").unwrap();
        assert_eq!(rt.vault_status_code(), 1);
        rt.vault().lock();
        assert_eq!(rt.vault_status_code(), 2);
        rt.vault_unlock("hunter2").unwrap();
        assert_eq!(rt.vault_status_code(), 1);
        assert!(rt.vault_unlock("wrong").is_err());
    }

    #[test]
    fn event_stream_delivers_after_publish() {
        let dir = tempfile::tempdir().unwrap();
        let rt = Runtime::init(dir.path().to_str().unwrap()).unwrap();
        let mut rx = rt.subscribe_all();
        rt.bus().publish(app_events::events::Event::Vault(
            app_events::events::VaultEvent::LockStateChanged { locked: true },
        ));
        let got = rx.try_recv().unwrap().unwrap();
        match got {
            app_events::events::Event::Vault(
                app_events::events::VaultEvent::LockStateChanged { locked },
            ) => {
                assert!(locked);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
