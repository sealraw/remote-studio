//! P7-02 RED: process viewer over the real sshd fixture.

use connection_manager::profile::{
    AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
    TransportConfig,
};
use remote_studio_core::monitor::MonitorService;
use std::sync::Arc;

fn runtime_for(dir: &std::path::Path) -> Arc<remote_studio_core::runtime::Runtime> {
    let rt = remote_studio_core::runtime::Runtime::init(dir.to_str().unwrap()).unwrap();
    rt.vault_create("monitor-test-pass").unwrap();
    Arc::new(rt)
}

fn password_profile(
    rt: &remote_studio_core::runtime::Runtime,
    name: &str,
    host: &str,
    port: u16,
    user: &str,
    password: &str,
) -> String {
    let secret_id = rt
        .vault()
        .store("password", name, password.as_bytes())
        .unwrap();
    let profile = ConnectionProfile::new(
        format!("77777777-8888-9999-aaaa-{:012}", port as u64),
        name.to_string(),
        HostSpec::parse(host).unwrap(),
        port,
        ProtocolType::Ssh,
        user.to_string(),
        AuthConfig::Password { secret_id },
        TransportConfig::Tcp,
        SecurityConfig::default(),
        TimeoutConfig::default(),
    )
    .unwrap();
    remote_studio_core::runtime::Runtime::profiles(rt)
        .save(&profile)
        .unwrap();
    profile.id
}

/// Explicit TOFU accept for the fixture host (same flow as P2-05).
fn confirm_fixture_host(rt: &remote_studio_core::runtime::Runtime) {
    use app_db::repo::WithDb;
    let repo = app_db::repo::known_hosts::KnownHostsRepo::new(rt.db().clone());
    let now_ms = 1_700_000_000_000i64;
    for row in repo.list().unwrap() {
        repo.confirm(&row.host, row.port, &row.key_type, now_ms)
            .unwrap();
    }
}

/// Processes listing returns parsed `ps` rows from a real host; the fixture
/// sshd appears in the list (measured provenance).
#[test]
fn monitor_processes_lists_real_rows() {
    let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_for(dir.path());
    let pid = password_profile(
        &rt,
        "monitor procs",
        "127.0.0.1",
        sshd.port,
        sshd.user,
        &sshd.password,
    );
    let svc = MonitorService::new(rt.db().clone(), rt.vault_arc());
    let pending = svc.poll(&pid, &TimeoutConfig::default());
    assert!(
        matches!(&pending, Err(e) if e.code == app_errors::ErrorCode::HostKeyRejected),
        "first poll must pend on the host key, got {pending:?}"
    );
    confirm_fixture_host(&rt);
    let procs = svc
        .processes(&pid, &TimeoutConfig::default())
        .expect("process listing");
    assert!(!procs.is_empty(), "a live sshd host has processes");
    assert!(
        procs
            .iter()
            .all(|p| p.provenance == monitor_engine::Provenance::Measured),
        "ps rows are measured, not derived"
    );
    assert!(
        procs.iter().any(|p| p.comm.contains("sshd")),
        "fixture sshd must be visible"
    );
}

/// Killing a nonexistent pid fails honestly (remote `kill` exit code 1),
/// surfaced as a typed error — never a fabricated success or panic.
#[test]
fn monitor_kill_unknown_pid_is_honest_error() {
    let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_for(dir.path());
    let pid = password_profile(
        &rt,
        "monitor kill unknown",
        "127.0.0.1",
        sshd.port,
        sshd.user,
        &sshd.password,
    );
    let svc = MonitorService::new(rt.db().clone(), rt.vault_arc());
    let pending = svc.poll(&pid, &TimeoutConfig::default());
    assert!(
        matches!(&pending, Err(e) if e.code == app_errors::ErrorCode::HostKeyRejected),
        "first poll must pend on the host key, got {pending:?}"
    );
    confirm_fixture_host(&rt);
    svc.poll(&pid, &TimeoutConfig::default())
        .expect("warm poll");
    // pid_max ceiling: never a live pid on the fixture.
    let killed = svc.kill_process(&pid, 2147483647, &TimeoutConfig::default());
    let err = killed.expect_err("kill of nonexistent pid must fail");
    assert_ne!(
        err.code,
        app_errors::ErrorCode::Internal,
        "honest typed error required, got {err:?}"
    );
}

/// `kill_process` TERMs a real spawned child; the pid then disappears from
/// the process table. The child is spawned via a raw exec on a directly
/// dialed handle (the monitor service exposes no arbitrary-command exec);
/// that handle lives in the test's own tokio runtime so the channel stays
/// open across execs.
#[test]
fn monitor_kill_terms_spawned_child() {
    let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_for(dir.path());
    let pid = password_profile(
        &rt,
        "monitor kill child",
        "127.0.0.1",
        sshd.port,
        sshd.user,
        &sshd.password,
    );
    // TOFU pend → confirm → warm poll parks the service handle.
    let svc = MonitorService::new(rt.db().clone(), rt.vault_arc());
    let pending = svc.poll(&pid, &TimeoutConfig::default());
    assert!(
        matches!(&pending, Err(e) if e.code == app_errors::ErrorCode::HostKeyRejected),
        "first poll must pend on the host key, got {pending:?}"
    );
    confirm_fixture_host(&rt);
    svc.poll(&pid, &TimeoutConfig::default())
        .expect("warm poll");

    let profile = remote_studio_core::runtime::Runtime::profiles(&rt)
        .get(&pid)
        .unwrap()
        .expect("profile");
    let t = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut h = t
        .block_on(ssh_engine::SshEngine::dial_for_profile(
            &profile,
            rt.db().clone(),
            rt.vault_arc(),
        ))
        .expect("direct dial for spawn");

    // child keeps running under the fixture sshd. A pre-exec on THIS
    // handle mirrors the svc's warm poll (channel reuse after a completed
    // exec must work before the listing runs).
    let pre: ssh_terminal::ExecOutcome = t
        .block_on(ssh_terminal::exec_raw(&mut h, "echo pre", 4096))
        .expect("pre exec");
    assert_eq!(pre.code, Some(0), "pre exec must succeed");
    let spawn: ssh_terminal::ExecOutcome = t
        .block_on(ssh_terminal::exec_raw(
            &mut h,
            // nohup: sshd's session teardown SIGHUPs the channel's process
            // group when the exec shell exits; the victim must outlive it.
            "nohup sleep 60 >/dev/null 2>&1 & echo $!",
            4096,
        ))
        .expect("spawn exec");
    assert_eq!(spawn.code, Some(0), "spawn exec must succeed");
    let child_pid: u32 = String::from_utf8_lossy(&spawn.stdout)
        .trim()
        .parse()
        .expect("spawned pid echoed");

    // The victim is visible in the table (its comm is `sleep`).
    let procs = svc.processes(&pid, &TimeoutConfig::default()).unwrap();
    assert!(
        procs.iter().any(|p| p.pid == child_pid),
        "spawned sleep {child_pid} must be listed"
    );

    svc.kill_process(&pid, child_pid, &TimeoutConfig::default())
        .expect("TERM of live pid must succeed");

    // The pid disappears within a grace window (TERM is async remotely).
    let mut gone = false;
    for _ in 0..20 {
        let procs = svc.processes(&pid, &TimeoutConfig::default()).unwrap();
        if !procs.iter().any(|p| p.pid == child_pid) {
            gone = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    assert!(gone, "killed pid {child_pid} must leave the process table");
}
