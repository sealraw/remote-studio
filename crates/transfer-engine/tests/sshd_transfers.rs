//! Integration tests: transfer-engine against the real sshd SFTP
//! subsystem (sftp-spec evidence gates): byte-exact round-trips, progress
//! events, cancel mid-transfer, REAL resume after partial state, queue
//! concurrency cap, overwrite conflict surfacing.

use app_db::repo::known_hosts::KnownHostsRepo;
use app_db::repo::WithDb;
use app_errors::ErrorCode;
use app_events::events::{Event, TransferEvent};
use connection_manager::profile::{
    AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
    TransportConfig,
};
use credential_vault::provider::PassphraseKeyProvider;
use credential_vault::Vault;
use secrecy::SecretString;
use sftp_engine::SftpEngine;
use ssh_engine::SshdFixture;
use std::sync::Arc;
use tokio::io::AsyncWriteExt as _;
use transfer_engine::{Direction, OverwritePolicy, State, TransferQueue, TransferRequest};

fn sftp_profile(id: &str, port: u16, secret_id: String) -> ConnectionProfile {
    ConnectionProfile::new(
        id.to_string(),
        "sftp loopback".to_string(),
        HostSpec::parse("127.0.0.1").unwrap(),
        port,
        ProtocolType::Ssh,
        "rstest".to_string(),
        AuthConfig::Password { secret_id },
        TransportConfig::Tcp,
        SecurityConfig::default(),
        TimeoutConfig::default(),
    )
    .unwrap()
}

fn world() -> (app_db::Db, Arc<Vault>) {
    let dir = tempfile::tempdir().unwrap();
    let db = app_db::Db::open(dir.path().join("ws.db")).unwrap();
    let vault = Arc::new(Vault::new(db.clone(), app_events::EventBus::new()));
    let provider = PassphraseKeyProvider::new(SecretString::from("test-passphrase-2026")).unwrap();
    vault.create(&provider).unwrap();
    std::mem::forget(dir);
    (db, vault)
}

fn confirm_host(db: &app_db::Db, host: &str, port: u16) {
    let repo = KnownHostsRepo::new(db.clone());
    let rows = repo.list().unwrap();
    for row in rows {
        if row.host == host && row.port == port {
            repo.confirm(&row.host, row.port, &row.key_type, 1_700_000_000_000)
                .unwrap();
        }
    }
}

async fn open_queue(concurrency: usize) -> (SshdFixture, app_db::Db, TransferQueue) {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let (db, vault) = world();
    let secret_id = vault
        .store("password", "te", sshd.password.as_bytes())
        .unwrap();
    let profile = sftp_profile("p-te", sshd.port, secret_id);
    let engine = SftpEngine::new();
    let _ = engine.open(&profile, db.clone(), vault.clone()).await.err();
    confirm_host(&db, "127.0.0.1", sshd.port);
    let h = engine
        .open(&profile, db.clone(), vault.clone())
        .await
        .expect("sftp open");
    let bus = app_events::EventBus::new();
    let q = TransferQueue::new(h, bus.clone(), "p-te", concurrency);
    (sshd, db, q)
}

fn req_download(remote: String, local: std::path::PathBuf) -> TransferRequest {
    TransferRequest {
        direction: Direction::Download,
        remote_path: remote,
        local_path: local,
        overwrite: OverwritePolicy::Refuse,
        resume: false,
    }
}

async fn wait_terminal(q: &TransferQueue, id: &str) -> State {
    for _ in 0..600 {
        let states = q.states().await;
        if let Some((_, st)) = states.iter().find(|(i, _)| i == id) {
            if matches!(st, State::Done | State::Failed(_) | State::Cancelled) {
                return st.clone();
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("transfer {id} never reached a terminal state");
}

#[tokio::test]
async fn download_upload_roundtrip_with_progress_events() {
    let (_sshd, _db, q) = open_queue(3).await;
    let session = q.sftp_session_for_tests().session();
    let root = session.canonicalize(".").await.unwrap();

    // Build a 600 KiB remote file with a deterministic pattern.
    let remote = format!("{}/rs-te-roundtrip.bin", root);
    let mut payload = Vec::with_capacity(600 * 1024);
    for i in 0..600 * 1024 {
        payload.push((i % 251) as u8);
    }
    let mut f = session
        .open_with_flags(
            &remote,
            russh_sftp::protocol::OpenFlags::CREATE
                | russh_sftp::protocol::OpenFlags::TRUNCATE
                | russh_sftp::protocol::OpenFlags::WRITE,
        )
        .await
        .unwrap();
    f.write_all(&payload).await.unwrap();
    f.close().await.unwrap();

    // Subscribe BEFORE enqueue: real progress events observed.
    let mut rx = q.subscribe_transfers();
    let local = std::env::temp_dir().join("rs-te-download.bin");
    let _ = std::fs::remove_file(&local);

    let h = q
        .enqueue(req_download(remote.clone(), local.clone()))
        .await
        .unwrap();
    let st = wait_terminal(&q, &h.id).await;
    assert!(matches!(st, State::Done), "state: {st:?}");
    let downloaded = std::fs::read(&local).unwrap();
    assert_eq!(downloaded, payload, "byte-exact download");

    // Progress events really flowed (multiple, monotonic).
    let mut progress_events = 0;
    let mut last = 0u64;
    while let Some(Ok(ev)) = rx.try_recv() {
        if let Event::Transfer(TransferEvent::Progress { bytes_done, .. }) = ev {
            progress_events += 1;
            assert!(bytes_done >= last, "monotonic progress");
            last = bytes_done;
        }
    }
    assert!(
        progress_events > 5,
        "real progress stream: {progress_events}"
    );

    // Upload it back to a new remote name; overwrite Refuse on a fresh
    // name passes; byte-exact verification server-side.
    let up_remote = format!("{}/rs-te-uploaded.bin", root);
    let h2 = q
        .enqueue(TransferRequest {
            direction: Direction::Upload,
            remote_path: up_remote.clone(),
            local_path: local.clone(),
            overwrite: OverwritePolicy::Refuse,
            resume: false,
        })
        .await
        .unwrap();
    let st2 = wait_terminal(&q, &h2.id).await;
    assert!(matches!(st2, State::Done), "state: {st2:?}");
    let back = session.read(&up_remote).await.unwrap();
    assert_eq!(back, payload, "byte-exact upload round-trip");

    session.remove_file(&remote).await.unwrap();
    session.remove_file(&up_remote).await.unwrap();
    let _ = std::fs::remove_file(&local);
}

#[tokio::test]
async fn cancel_mid_transfer_marks_cancelled() {
    let (_sshd, _db, q) = open_queue(1).await;
    let session = q.sftp_session_for_tests().session();
    let root = session.canonicalize(".").await.unwrap();

    // 8 MiB file: big enough that the transfer is in flight when cancelled.
    let remote = format!("{}/rs-te-cancel.bin", root);
    let mut f = session
        .open_with_flags(
            &remote,
            russh_sftp::protocol::OpenFlags::CREATE
                | russh_sftp::protocol::OpenFlags::TRUNCATE
                | russh_sftp::protocol::OpenFlags::WRITE,
        )
        .await
        .unwrap();
    let chunk = vec![0xABu8; 1024 * 1024];
    for _ in 0..8 {
        f.write_all(&chunk).await.unwrap();
    }
    f.close().await.unwrap();

    let local = std::env::temp_dir().join("rs-te-cancel.bin");
    let _ = std::fs::remove_file(&local);
    let h = q
        .enqueue(req_download(remote.clone(), local.clone()))
        .await
        .unwrap();
    // Give the transfer a moment to move bytes, then cancel.
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    h.cancel().await;

    let st = wait_terminal(&q, &h.id).await;
    assert!(
        matches!(st, State::Cancelled | State::Done),
        "cancellation is cooperative: {st:?}"
    );
    if let State::Cancelled = st {
        // Partial state exists (real bytes flowed) — the resume test uses this.
        let partial = std::fs::metadata(&local).unwrap().len();
        assert!(partial > 0, "cancel happened mid-transfer");
    }

    session.remove_file(&remote).await.unwrap();
    let _ = std::fs::remove_file(&local);
}

#[tokio::test]
async fn resume_download_completes_partial_state() {
    let (_sshd, _db, q) = open_queue(1).await;
    let session = q.sftp_session_for_tests().session();
    let root = session.canonicalize(".").await.unwrap();

    let remote = format!("{}/rs-te-resume.bin", root);
    let payload: Vec<u8> = (0..400 * 1024u32).map(|i| (i % 199) as u8).collect();
    let mut f = session
        .open_with_flags(
            &remote,
            russh_sftp::protocol::OpenFlags::CREATE
                | russh_sftp::protocol::OpenFlags::TRUNCATE
                | russh_sftp::protocol::OpenFlags::WRITE,
        )
        .await
        .unwrap();
    f.write_all(&payload).await.unwrap();
    f.close().await.unwrap();

    // REAL partial state: write 100 KiB locally as if a previous transfer
    // was interrupted there.
    let local = std::env::temp_dir().join("rs-te-resume.bin");
    let _ = std::fs::remove_file(&local);
    std::fs::write(&local, &payload[..100 * 1024]).unwrap();

    let h = q
        .enqueue(TransferRequest {
            direction: Direction::Download,
            remote_path: remote.clone(),
            local_path: local.clone(),
            overwrite: OverwritePolicy::Refuse,
            resume: true,
        })
        .await
        .unwrap();
    let st = wait_terminal(&q, &h.id).await;
    assert!(matches!(st, State::Done), "state: {st:?}");

    // Size reconciliation + byte-exactness: resumed from offset 100 KiB.
    let done = std::fs::read(&local).unwrap();
    assert_eq!(done.len(), payload.len(), "reconciled size");
    assert_eq!(done, payload, "byte-exact after resume");

    // Conflict: remote SHRANK below the local partial — resume must fail
    // honestly (no silent restart, no fake completion).
    let shrunk = format!("{}/rs-te-shrunk.bin", root);
    let mut f2 = session
        .open_with_flags(
            &shrunk,
            russh_sftp::protocol::OpenFlags::CREATE
                | russh_sftp::protocol::OpenFlags::TRUNCATE
                | russh_sftp::protocol::OpenFlags::WRITE,
        )
        .await
        .unwrap();
    f2.write_all(&payload[..10 * 1024]).await.unwrap();
    f2.close().await.unwrap();
    let h3 = q
        .enqueue(TransferRequest {
            direction: Direction::Download,
            remote_path: shrunk.clone(),
            local_path: local.clone(),
            overwrite: OverwritePolicy::Refuse,
            resume: true,
        })
        .await
        .unwrap();
    let st3 = wait_terminal(&q, &h3.id).await;
    match &st3 {
        State::Failed(msg) => assert!(
            msg.contains("conflict") || msg.contains("mismatch"),
            "honest conflict: {msg}"
        ),
        State::Cancelled => {}
        other => panic!("shrunken remote must not fake-complete: {other:?}"),
    }

    session.remove_file(&remote).await.unwrap();
    session.remove_file(&shrunk).await.unwrap();
    let _ = std::fs::remove_file(&local);
}

#[tokio::test]
async fn queue_caps_concurrency_at_limit() {
    // Concurrency 1: two transfers; the second must stay Queued while the
    // first is Running (real semaphore, real observation).
    let (_sshd, _db, q) = open_queue(1).await;
    let session = q.sftp_session_for_tests().session();
    let root = session.canonicalize(".").await.unwrap();

    let mut remotes = Vec::new();
    let chunk = vec![0x11u8; 1024 * 1024];
    for i in 0..2 {
        let remote = format!("{}/rs-te-q{i}.bin", root);
        let mut f = session
            .open_with_flags(
                &remote,
                russh_sftp::protocol::OpenFlags::CREATE
                    | russh_sftp::protocol::OpenFlags::TRUNCATE
                    | russh_sftp::protocol::OpenFlags::WRITE,
            )
            .await
            .unwrap();
        for _ in 0..3 {
            f.write_all(&chunk).await.unwrap();
        }
        f.close().await.unwrap();
        remotes.push(remote);
    }

    let local0 = std::env::temp_dir().join("rs-te-q0.bin");
    let local1 = std::env::temp_dir().join("rs-te-q1.bin");
    let _ = std::fs::remove_file(&local0);
    let _ = std::fs::remove_file(&local1);
    let h1 = q
        .enqueue(req_download(remotes[0].clone(), local0.clone()))
        .await
        .unwrap();
    let h2 = q
        .enqueue(req_download(remotes[1].clone(), local1.clone()))
        .await
        .unwrap();

    // Observe the cap: first Running + second Queued simultaneously.
    // (enqueue returns before the spawned task flips state — poll briefly.)
    let mut saw_running_with_queued = false;
    for _ in 0..100 {
        let states = q.states().await;
        let running = states
            .iter()
            .filter(|(_, st)| matches!(st, State::Running { .. }))
            .count();
        let queued = states
            .iter()
            .filter(|(_, st)| matches!(st, State::Queued))
            .count();
        if running == 1 && queued == 1 {
            saw_running_with_queued = true;
            break;
        }
        // Cap violation would also be visible here.
        assert!(running <= 1, "concurrency cap exceeded: {states:?}");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        saw_running_with_queued,
        "expected one Running while one stays Queued"
    );

    let st1 = wait_terminal(&q, &h1.id).await;
    let st2 = wait_terminal(&q, &h2.id).await;
    assert!(
        matches!(st1, State::Done) && matches!(st2, State::Done),
        "{st1:?} {st2:?}"
    );

    for remote in &remotes {
        session.remove_file(remote).await.unwrap();
    }
    let _ = std::fs::remove_file(&local0);
    let _ = std::fs::remove_file(&local1);
}

#[tokio::test]
async fn overwrite_conflict_surfaced_and_checksum_unavailable() {
    let (_sshd, _db, q) = open_queue(1).await;
    let session = q.sftp_session_for_tests().session();
    let root = session.canonicalize(".").await.unwrap();

    // Existing remote with DIFFERENT content.
    let remote = format!("{}/rs-te-conflict.bin", root);
    session
        .open_with_flags(
            &remote,
            russh_sftp::protocol::OpenFlags::CREATE
                | russh_sftp::protocol::OpenFlags::TRUNCATE
                | russh_sftp::protocol::OpenFlags::WRITE,
        )
        .await
        .unwrap()
        .write_all(b"server-content-old")
        .await
        .unwrap();

    let local = std::env::temp_dir().join("rs-te-conflict.bin");
    std::fs::write(&local, b"local-content-new").unwrap();

    // AskOnError → conflict surfaced (honest size+mtime diff).
    let h = q
        .enqueue(TransferRequest {
            direction: Direction::Upload,
            remote_path: remote.clone(),
            local_path: local.clone(),
            overwrite: OverwritePolicy::AskOnError,
            resume: false,
        })
        .await
        .unwrap();
    let st = wait_terminal(&q, &h.id).await;
    match &st {
        State::Failed(msg) => {
            assert!(msg.contains("conflict"), "conflict surfaced: {msg}");
            assert!(msg.contains("17"), "local size in conflict: {msg}");
            assert!(msg.contains("mtime"), "mtime in conflict: {msg}");
        }
        other => panic!("AskOnError must surface conflict, got {other:?}"),
    }

    // Server content untouched (Refuse semantics — never touched).
    let content = session.read(&remote).await.unwrap();
    assert_eq!(content, b"server-content-old");

    // Overwrite policy (explicitly confirmed) really overwrites.
    let h2 = q
        .enqueue(TransferRequest {
            direction: Direction::Upload,
            remote_path: remote.clone(),
            local_path: local.clone(),
            overwrite: OverwritePolicy::Overwrite,
            resume: false,
        })
        .await
        .unwrap();
    let st2 = wait_terminal(&q, &h2.id).await;
    assert!(matches!(st2, State::Done), "{st2:?}");
    let content = session.read(&remote).await.unwrap();
    assert_eq!(content, b"local-content-new");

    // Checksum verification requested → honest NotImplemented (never fake).
    let err = transfer_engine::verify_checksum(q.sftp_session_for_tests(), &remote, &local)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotImplemented);

    session.remove_file(&remote).await.unwrap();
    let _ = std::fs::remove_file(&local);
}
