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
    // Deterministic: pause the background ticker (a starved test thread
    // can otherwise let the 1 s ticker sample a stale idle clock and lock
    // mid-assertion under parallel load), age the clock past the deadline,
    // and tick manually. The real-ticker path is covered by
    // `activity_resets_idle_deadline`'s final phase.
    rt.vault_auto_lock().set_ticker_paused(true);
    rt.vault_auto_lock().force_idle_for(2);
    rt.vault_auto_lock().tick();
    assert_eq!(rt.vault_status_code(), 2, "auto-locked after 1 s idle");
}

/// Activity resets the idle deadline: the vault stays unlocked while the
/// caller keeps touching it, and locks only after true silence.
///
/// Determinism: the background ticker is paused and every manual phase runs
/// with a 120 s setting while the clock is aged to 130 s via `force_idle_for`.
/// Idle is measured across scheduler stalls (probe-confirmed: a >1 s stall
/// between unlock's `note_activity` and the next `tick` legitimately locks a
/// v=1 vault), so every "stays open" margin must dwarf any CI starvation
/// window (worst observed: 3.8 s). The real-ticker phase polls only — no
/// sleep-based assertion anywhere.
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
            &serde_json::json!({"t":"int","v":120}),
        )
        .expect("set");
    rt.vault_auto_lock().set_ticker_paused(true);

    // Regression guard (CI run 47041470129): unlocking must reset the idle
    // clock. Age the clock far past the deadline BEFORE unlocking — if
    // unlock failed to reset it, the next tick would lock.
    rt.vault_auto_lock().force_idle_for(130);
    rt.vault_unlock("passphrase").expect("unlock");
    for _ in 0..3 {
        rt.vault_auto_lock().tick();
        assert_eq!(rt.vault_status_code(), 1, "unlock resets idle clock");
    }

    // Explicit activity resets the idle deadline.
    rt.vault_auto_lock().force_idle_for(130);
    rt.note_vault_activity();
    rt.vault_auto_lock().tick();
    assert_eq!(rt.vault_status_code(), 1, "activity keeps vault open");

    // True silence past the deadline locks; unlocking re-opens.
    rt.vault_auto_lock().force_idle_for(130);
    rt.vault_auto_lock().tick();
    assert_eq!(rt.vault_status_code(), 2, "silence locks");
    rt.vault_unlock("passphrase").expect("unlock");
    assert_eq!(rt.vault_status_code(), 1, "unlock after auto-lock opens");

    // Real-ticker side (production 1 s loop, unpaused): shrink the window to
    // 1 s, unlock (resetting the clock via the product rule), then
    // condition-wait for the auto-lock after true silence. Stalls can only
    // DELAY ticks, never lock an open vault early, so this poll cannot be
    // flipped by starvation; the 15 s cap is ~15× the 1 s cadence.
    rt.settings()
        .set(
            settings_engine::Scope::Global,
            settings_engine::ScopeKey::Profile(String::new()),
            "security.lock.auto_lock_s",
            &serde_json::json!({"t":"int","v":1}),
        )
        .expect("set");
    rt.vault_auto_lock().set_ticker_paused(false);
    rt.vault_unlock("passphrase").expect("unlock");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if rt.vault_status_code() == 2 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "silence after activity must still lock"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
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
    // Deterministic: pause the background ticker, age the clock far past
    // any real window, and tick manually — secs=0 makes `tick()` inert
    // (early return), so the vault stays open. No wall-clock sleep race.
    rt.vault_auto_lock().set_ticker_paused(true);
    rt.vault_auto_lock().force_idle_for(3600);
    rt.vault_auto_lock().tick();
    assert_eq!(rt.vault_status_code(), 1, "0 = never auto-lock");
}
