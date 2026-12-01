//! P2-04 host tests: TerminalService end-to-end over the real sshd fixture.

use connection_manager::profile::{
    AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
    TransportConfig,
};
use remote_studio_core::terminal::TerminalService;
use std::sync::Arc;

fn runtime_for(dir: &std::path::Path) -> Arc<remote_studio_core::runtime::Runtime> {
    let rt = remote_studio_core::runtime::Runtime::init(dir.to_str().unwrap()).unwrap();
    rt.vault_create("service-test-pass").unwrap();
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
        format!("11111111-2222-3333-4444-{:012}", port as u64),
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

/// Explicit TOFU accept for the fixture host: confirms all recorded rows.
fn confirm_fixture_host(rt: &remote_studio_core::runtime::Runtime) {
    use app_db::repo::WithDb;
    let repo = app_db::repo::known_hosts::KnownHostsRepo::new(rt.db().clone());
    let now_ms = 1_700_000_000_000i64;
    for row in repo.list().unwrap() {
        repo.confirm(&row.host, row.port, &row.key_type, now_ms)
            .unwrap();
    }
}

#[test]
fn terminal_service_connects_renders_and_echoes() {
    let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_for(dir.path());
    let pid = password_profile(
        &rt,
        "svc test",
        "127.0.0.1",
        sshd.port,
        sshd.user,
        &sshd.password,
    );

    let svc = TerminalService::new(rt.ssh_engine().clone());
    // Explicit-confirm TOFU (P2-05): first connect pends on the host key.
    let pending = svc.connect(&pid, rt.manager(), &rt);
    assert!(
        matches!(&pending, Err(e) if e.code == app_errors::ErrorCode::HostKeyRejected),
        "first connect must pend on the host key, got {pending:?}"
    );
    // User accepts the fingerprint, then reconnects (the real accept flow).
    confirm_fixture_host(&rt);
    let sid = svc
        .connect(&pid, rt.manager(), &rt)
        .expect("terminal connect");
    assert!(!sid.is_empty());

    // Real shell banner/prompt arrives through the PTY within ~5s.
    let mut saw_output = false;
    for _ in 0..50 {
        let snap = svc.snapshot(&sid).unwrap();
        if !snap.lines.iter().all(|l| l.is_empty()) {
            saw_output = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(saw_output, "remote output must arrive through the service");

    // Echo round-trip through the real PTY.
    svc.input(&sid, b"echo svc-$((6*7))\r".to_vec()).unwrap();
    let mut matched = false;
    for _ in 0..50 {
        let snap = svc.snapshot(&sid).unwrap();
        if snap.lines.iter().any(|l| l.contains("svc-42")) {
            matched = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(matched, "echo must round-trip through TerminalService");

    // Resize is accepted end to end (window_change + local grid).
    svc.resize(&sid, 120, 40).unwrap();
    let snap = svc.snapshot(&sid).unwrap();
    assert_eq!((snap.cols, snap.rows), (120, 40));

    // List + close.
    assert!(svc.list().contains(&sid));
    svc.close(&sid).unwrap();
    svc.remove(&sid);
}

#[test]
fn terminal_service_unknown_profile_fails_honestly() {
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_for(dir.path());
    let svc = TerminalService::new(rt.ssh_engine().clone());
    let err = svc
        .connect("no-such-profile", rt.manager(), &rt)
        .unwrap_err();
    assert_eq!(err.code, app_errors::ErrorCode::NotFound);
}

#[test]
fn terminal_service_bad_input_fails_after_close() {
    let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_for(dir.path());
    let pid = password_profile(
        &rt,
        "svc close",
        "127.0.0.1",
        sshd.port,
        sshd.user,
        &sshd.password,
    );
    let svc = TerminalService::new(rt.ssh_engine().clone());
    // TOFU pends on first sight; confirm, then reconnect to get a session.
    let pending = svc.connect(&pid, rt.manager(), &rt);
    assert!(pending.is_err(), "first connect must pend on the host key");
    confirm_fixture_host(&rt);
    let sid = svc.connect(&pid, rt.manager(), &rt).unwrap();
    svc.close(&sid).unwrap();
    svc.remove(&sid);
    let err = svc.input(&sid, b"x".to_vec()).unwrap_err();
    assert_eq!(err.code, app_errors::ErrorCode::NotFound);
}
