//! v0.10.3: Runtime::init cross-architecture proof (plan item 4).
//!
//! Runs the REAL init path (dir creation → Db open with WAL/FK/synchronous
//! pragmas + integrity check + migrations → settings engine → engines →
//! services → db write probe) against a temp dir, asserting full success
//! stand-in for the on-device init that was failing; it pins the contract
//! that init either fully succeeds or names the failing component.

use remote_studio_core::runtime::Runtime;

#[test]
fn init_succeeds_on_tempdir_and_traces_all_substeps() {
    let dir = tempfile::tempdir().expect("temp dir");
    let data_dir = dir.path().join("data");
    let data_dir_str = data_dir.to_str().expect("utf8 path");

    let rt = Runtime::init(data_dir_str).expect("Runtime::init must succeed on a plain local dir");

    // The runtime is real: status is Locked (fresh header) or NoVault,
    // and the vault answers queries.
    let _status = rt.vault_status_code();

    // The substep trace exists at <data_dir>/init.log and records the full
    // sequence ending with "init end" — same file the Android error screen
    // renders (filesDir/init.log).
    let log = std::fs::read_to_string(data_dir.join("init.log")).expect("init.log written");
    for substep in [
        "create_dir_all",
        "db open (pragmas WAL/FK/sync + integrity + migrations)",
        "settings engine",
        "connection manager",
        "db write probe (set+reset general.theme)",
        "init end",
    ] {
        assert!(
            log.contains(&format!("[init] {substep} ok")),
            "init.log must record `{substep} ok`.\nLog:\n{log}"
        );
    }
    assert!(
        !log.contains("ERR"),
        "no substep may fail on a plain local dir.\nLog:\n{log}"
    );

    // Second init over the SAME dir (the recreate()-retry / second-launch
    // shape) must also succeed — kept in this one test because init.log's
    // path is process-global and tests run in parallel threads.
    drop(rt);
    let second = Runtime::init(data_dir_str).expect("second init over existing db");
    let _status2 = second.vault_status_code();
    let log2 = std::fs::read_to_string(data_dir.join("init.log")).expect("init.log rewritten");
    assert!(
        log2.contains("[init] db open (pragmas WAL/FK/sync + integrity + migrations) ok"),
        "second init over an existing db must succeed.\nLog:\n{log2}"
    );
    assert!(!log2.contains("ERR"), "no substep may fail.\nLog:\n{log2}");
}
