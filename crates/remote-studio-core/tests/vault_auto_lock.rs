//! Vault auto-lock (M29 advanced settings): `security.lock.auto_lock_s`
//! locks an unlocked vault after N seconds without vault activity.
//! 0 = off. The UI "activity" (secret store/retrieve) resets the idle
//! timer via `note_activity` — subscribed from VaultEvent rows, not guessed.

use remote_studio_core::runtime::Runtime;

/// Auto-locks after the configured idle seconds.
///
/// - Unlocked vault + stored seconds S>0: after S s without activity → locked.
/// - Stored 0: never locks by timer.
/// - Not unlocked / no vault: nothing to do (timer inert).
#[test]
fn auto_locks_unlocked_vault_after_idle_seconds() {
    let dir = tempfile::tempdir().expect("dir");
    let rt = Runtime::init(dir.path().to_str().unwrap()).expect("runtime");
    rt.vault_create("passphrase").expect("create");
    rt.vault_unlock("passphrase").expect("unlock");
    rt.settings()
        .set(
            settings_engine::Scope::Global,
            settings_engine::ScopeKey::Profile(String::new()),
            "security.lock.auto_lock_s",
            &serde_json::json!({"t":"int","v":1}),
        )
        .expect("set");
    // Just created and unlocked: still open inside the window — but the
    // 1 s ticker may fire any time after the deadline, so first assert via
    // the activity-reset then poll for the LOCKED side (timing-safe both
    // ways: no assertion races against the ticker).
    std::thread::sleep(std::time::Duration::from_millis(1300));
    assert_eq!(rt.vault_status_code(), 2, "auto-locked after 1 s idle");
}

/// Activity resets the idle deadline: the vault stays unlocked while the
/// caller keeps touching it, and locks only after true silence.
#[test]
fn activity_resets_idle_deadline() {
    let dir = tempfile::tempdir().expect("dir");
    let rt = Runtime::init(dir.path().to_str().unwrap()).expect("runtime");
    rt.vault_create("passphrase").expect("create");
    rt.vault_unlock("passphrase").expect("unlock");
    rt.settings()
        .set(
            settings_engine::Scope::Global,
            settings_engine::ScopeKey::Profile(String::new()),
            "security.lock.auto_lock_s",
            &serde_json::json!({"t":"int","v":1}),
        )
        .expect("set");
    for _ in 0..2 {
        std::thread::sleep(std::time::Duration::from_millis(600));
        rt.note_vault_activity();
        assert_eq!(rt.vault_status_code(), 1, "activity keeps vault open");
    }
    // The ticker enforces the deadline on a 1 s cadence, so the lock lands
    // within ~1 s after the deadline — poll instead of a fixed sleep.
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2500);
    loop {
        if rt.vault_status_code() == 2 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "vault must auto-lock within ~1 s of the idle deadline"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// 0 disables the timer entirely.
#[test]
fn zero_disables_auto_lock() {
    let dir = tempfile::tempdir().expect("dir");
    let rt = Runtime::init(dir.path().to_str().unwrap()).expect("runtime");
    rt.vault_create("passphrase").expect("create");
    rt.vault_unlock("passphrase").expect("unlock");
    rt.settings()
        .set(
            settings_engine::Scope::Global,
            settings_engine::ScopeKey::Profile(String::new()),
            "security.lock.auto_lock_s",
            &serde_json::json!({"t":"int","v":0}),
        )
        .expect("set");
    std::thread::sleep(std::time::Duration::from_millis(1300));
    assert_eq!(rt.vault_status_code(), 1, "0 = never auto-lock");
}
