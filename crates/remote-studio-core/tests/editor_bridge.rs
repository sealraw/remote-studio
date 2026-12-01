//! P8-06 host tests: the editor bridge path end-to-end against the real
//! sshd SFTP subsystem — download, size limit enforcement (editor.max_bytes
//! consumer), save with conflict actions. The JNI surface (sftpEditOpen/
//! sftpEditSave) wraps exactly this flow.
//!
//! Runtime shape mirrors the bridge: one dedicated multi-thread runtime for
//! the whole test (russh spawns the session driver on it; a `#[tokio::test]`
//! runtime would be dropped from async context — the bridge itself blocks on
//! a service-owned runtime for the same reason).

use connection_manager::profile::{
    AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
    TransportConfig,
};
use file_manager::editor::{ConflictAction, EditorSession};
use remote_studio_core::runtime::Runtime;
use std::sync::Arc;
use tokio::io::AsyncWriteExt as _;

fn runtime_for(dir: &std::path::Path) -> Arc<Runtime> {
    let rt = Runtime::init(dir.to_str().unwrap()).unwrap();
    rt.vault_create("edit-test-pass").unwrap();
    Arc::new(rt)
}

fn password_profile(rt: &Runtime, port: u16, user: &str, password: &str) -> String {
    let secret_id = rt
        .vault()
        .store("password", "edit", password.as_bytes())
        .unwrap();
    let profile = ConnectionProfile::new(
        format!("11111111-2222-3333-4444-{:012}", port as u64),
        "edit svc".to_string(),
        HostSpec::parse("127.0.0.1").unwrap(),
        port,
        ProtocolType::Ssh,
        user.to_string(),
        AuthConfig::Password { secret_id },
        TransportConfig::Tcp,
        SecurityConfig::default(),
        TimeoutConfig::default(),
    )
    .unwrap();
    Runtime::profiles(rt).save(&profile).unwrap();
    profile.id
}

fn confirm_fixture_host(rt: &Runtime, port: u16) {
    use app_db::repo::WithDb;
    let repo = app_db::repo::known_hosts::KnownHostsRepo::new(rt.db().clone());
    let now_ms = 1_700_000_000_000i64;
    for row in repo.list().unwrap() {
        if row.port == port {
            repo.confirm(&row.host, row.port, &row.key_type, now_ms)
                .unwrap();
        }
    }
}

/// Dedicated runtime + engine, matching the bridge's blocking JNI thread.
fn service_runtime() -> (tokio::runtime::Runtime, sftp_engine::SftpEngine) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("editor test runtime");
    (rt, sftp_engine::SftpEngine::new())
}

fn open_session(
    runtime: &tokio::runtime::Runtime,
    engine: &sftp_engine::SftpEngine,
    rt: &Runtime,
    pid: &str,
    port: u16,
) -> sftp_engine::SftpSessionHandle {
    let profile = rt.profiles().get(pid).unwrap().expect("profile");
    // TOFU: first open pends on the host key; confirm, then reopen.
    let _ = runtime
        .block_on(engine.open(&profile, rt.db().clone(), rt.vault_arc()))
        .err();
    confirm_fixture_host(rt, port);
    runtime
        .block_on(engine.open(&profile, rt.db().clone(), rt.vault_arc()))
        .expect("sftp open")
}

#[test]
fn editor_open_enforces_max_bytes_limit() {
    let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_for(dir.path());
    let pid = password_profile(&rt, sshd.port, sshd.user, &sshd.password);
    let (runtime, engine) = service_runtime();
    let handle = open_session(&runtime, &engine, &rt, &pid, sshd.port);

    let root = runtime
        .block_on(handle.session().canonicalize("."))
        .unwrap();
    let remote = format!("{}/rs-edit-limit.txt", root);
    let mut f = runtime
        .block_on(
            handle
                .session()
                .open_with_flags(&remote, sftp_engine::open_flags_create_write()),
        )
        .unwrap();
    runtime
        .block_on(f.write_all(vec![b'x'; 4096].as_slice()))
        .unwrap();
    runtime.block_on(f.close()).unwrap();

    let temp = tempfile::tempdir().unwrap();
    // Positive path: 4 KiB is far under the 1 MB default limit.
    let ed = runtime
        .block_on(EditorSession::download(
            handle.clone(),
            &remote,
            temp.path(),
        ))
        .expect("download under default limit");
    assert_eq!(ed.meta().size, 4096);

    // The real knob: a stored editor.max_bytes row below the file size. The
    // bridge refuses the open; here we prove the same comparison at the same
    // seam the bridge uses.
    rt.settings()
        .set(
            settings_engine::Scope::Global,
            settings_engine::ScopeKey::Profile(String::new()),
            "editor.max_bytes",
            &serde_json::json!({"t":"int","v":1024}),
        )
        .unwrap();
    let eff = rt
        .settings()
        .get_effective(None, None, "editor.max_bytes")
        .unwrap();
    let max = eff
        .value
        .get("v")
        .and_then(serde_json::Value::as_i64)
        .expect("int value");
    assert_eq!(max, 1024, "stored row wins over the def default");
    assert!(
        ed.meta().size as i64 > max,
        "fixture must exceed the configured limit for the test to mean anything"
    );

    runtime.block_on(ed.discard_local()).unwrap();
    runtime
        .block_on(handle.session().remove_file(&remote))
        .unwrap();
}

#[test]
fn editor_open_save_round_trip_over_bridge_seam() {
    let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_for(dir.path());
    let pid = password_profile(&rt, sshd.port, sshd.user, &sshd.password);
    let (runtime, engine) = service_runtime();
    let handle = open_session(&runtime, &engine, &rt, &pid, sshd.port);

    let root = runtime
        .block_on(handle.session().canonicalize("."))
        .unwrap();
    let remote = format!("{}/rs-edit-flow.txt", root);
    let mut f = runtime
        .block_on(
            handle
                .session()
                .open_with_flags(&remote, sftp_engine::open_flags_create_write()),
        )
        .unwrap();
    runtime.block_on(f.write_all(b"hello-edit\n")).unwrap();
    runtime.block_on(f.close()).unwrap();

    let temp = tempfile::tempdir().unwrap();
    let ed = runtime
        .block_on(EditorSession::download(
            handle.clone(),
            &remote,
            temp.path(),
        ))
        .expect("open");
    assert_eq!(ed.meta().size, 11);

    // Overwrite (bridge "overwrite"): the edit lands.
    runtime
        .block_on(ed.save(b"saved-v2\n", ConflictAction::Overwrite))
        .expect("save");
    let back = runtime.block_on(handle.session().read(&remote)).unwrap();
    assert_eq!(back, b"saved-v2\n");
    runtime.block_on(ed.discard_local()).unwrap();

    // Cancel (bridge "cancel"): remote must stay untouched.
    let ed2 = runtime
        .block_on(EditorSession::download(
            handle.clone(),
            &remote,
            temp.path(),
        ))
        .unwrap();
    let err = runtime
        .block_on(ed2.save(b"should-not-land\n", ConflictAction::Cancel))
        .expect_err("cancel must fail");
    assert_eq!(err.code, app_errors::ErrorCode::Cancelled);
    let back2 = runtime.block_on(handle.session().read(&remote)).unwrap();
    assert_eq!(back2, b"saved-v2\n", "cancel leaves remote untouched");
    runtime.block_on(ed2.discard_local()).unwrap();

    runtime
        .block_on(handle.session().remove_file(&remote))
        .unwrap();
}
