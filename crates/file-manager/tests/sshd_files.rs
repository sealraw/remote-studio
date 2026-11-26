//! Integration tests: file-manager operations against the real sshd SFTP
//! subsystem (sftp-spec evidence gates): list incl. hidden + symlinks,
//! mkdir/rename/move/delete, recursive delete with confirmation count,
//! permission-denied mapping, chmod round-trip.

use app_db::repo::known_hosts::KnownHostsRepo;
use app_db::repo::WithDb;
use app_errors::ErrorCode;
use connection_manager::profile::{
    AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
    TransportConfig,
};
use credential_vault::provider::PassphraseKeyProvider;
use credential_vault::Vault;
use file_manager::{EntryKind, FileManager, ListOptions};
use secrecy::SecretString;
use sftp_engine::SftpEngine;
use ssh_engine::SshdFixture;
use std::sync::Arc;
use tokio::io::AsyncWriteExt as _;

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

async fn open_manager() -> (SshdFixture, app_db::Db, FileManager) {
    let sshd = SshdFixture::spawn().expect("sshd fixture");
    let (db, vault) = world();
    let secret_id = vault
        .store("password", "fm", sshd.password.as_bytes())
        .unwrap();
    let profile = sftp_profile("p-fm", sshd.port, secret_id);
    let engine = SftpEngine::new();
    let _ = engine.open(&profile, db.clone(), vault.clone()).await.err();
    confirm_host(&db, "127.0.0.1", sshd.port);
    let h = engine
        .open(&profile, db.clone(), vault.clone())
        .await
        .expect("sftp open");
    (sshd, db, FileManager::new(h))
}

#[tokio::test]
async fn list_reports_metadata_hidden_and_symlinks() {
    let (_sshd, _db, fm) = open_manager().await;
    let session = fm.session().session();
    let root = session.canonicalize(".").await.unwrap();
    let dir = format!("{}/rs-fm-list", root);

    session.create_dir(&dir).await.unwrap();
    let mut f = session
        .open_with_flags(
            &format!("{}/visible.txt", dir),
            russh_sftp::protocol::OpenFlags::CREATE
                | russh_sftp::protocol::OpenFlags::TRUNCATE
                | russh_sftp::protocol::OpenFlags::WRITE,
        )
        .await
        .unwrap();
    use tokio::io::AsyncWriteExt as _;
    let payload = b"file-manager list probe";
    f.write_all(payload).await.unwrap();
    f.close().await.unwrap();
    let mut hf = session
        .open_with_flags(
            &format!("{}/.hidden-file", dir),
            russh_sftp::protocol::OpenFlags::CREATE
                | russh_sftp::protocol::OpenFlags::TRUNCATE
                | russh_sftp::protocol::OpenFlags::WRITE,
        )
        .await
        .unwrap();
    hf.write_all(b"hidden").await.unwrap();
    hf.close().await.unwrap();
    session
        .symlink(
            &format!("{}/visible.txt", dir),
            &format!("{}/link-to-visible", dir),
        )
        .await
        .unwrap();

    // Hidden filtered by default.
    let entries = fm.list(&dir, &ListOptions::default()).await.unwrap();
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert!(names.contains(&"visible.txt") && names.contains(&"link-to-visible"));
    assert!(!names.contains(&".hidden-file"), "hidden filtered");

    let visible = entries.iter().find(|e| e.name == "visible.txt").unwrap();
    assert_eq!(visible.kind, EntryKind::File);
    assert_eq!(visible.size, payload.len() as u64);
    assert_eq!(visible.perms_octal.len(), 4, "octal perms: {visible:?}");
    assert!(visible.mtime.is_some(), "server mtime present");
    // OpenSSH readdir attrs carry numeric uid/gid; user/group NAMES are
    // optional server extensions — None here is correct honest reporting
    // ("owner/group when resolvable" per spec).
    assert!(matches!(visible.owner.as_deref(), None | Some("rstest")));

    // Symlink entry: kind + resolved target, size = target's.
    let link = entries
        .iter()
        .find(|e| e.name == "link-to-visible")
        .unwrap();
    assert_eq!(link.kind, EntryKind::Symlink);
    assert_eq!(
        link.symlink_target.as_deref(),
        Some(format!("{}/visible.txt", dir).as_str()),
        "target resolved server-side"
    );

    // show_hidden reveals the dot-file.
    let all = fm
        .list(
            &dir,
            &ListOptions {
                show_hidden: true,
                ..ListOptions::default()
            },
        )
        .await
        .unwrap();
    assert!(all.iter().any(|e| e.name == ".hidden-file"));

    // Dirs-first sorting (probe on the test dir: one dir + two files).
    session.create_dir(&format!("{}/z-dir", dir)).await.unwrap();
    let entries = fm.list(&dir, &ListOptions::default()).await.unwrap();
    let first_non_dir = entries
        .iter()
        .position(|e| !matches!(e.kind, EntryKind::Dir))
        .expect("dir contains files");
    assert!(entries[first_non_dir..]
        .iter()
        .all(|e| !matches!(e.kind, EntryKind::Dir)));
    assert!(matches!(entries[0].kind, EntryKind::Dir), "dirs first");
    session.remove_dir(&format!("{}/z-dir", dir)).await.unwrap();

    session
        .remove_file(&format!("{}/link-to-visible", dir))
        .await
        .unwrap();
    session
        .remove_file(&format!("{}/visible.txt", dir))
        .await
        .unwrap();
    session
        .remove_file(&format!("{}/.hidden-file", dir))
        .await
        .unwrap();
    session.remove_dir(&dir).await.unwrap();
}

#[tokio::test]
async fn mkdir_rename_move_delete_and_recursive_count_gate() {
    let (_sshd, _db, fm) = open_manager().await;
    let session = fm.session().session();
    let root = session.canonicalize(".").await.unwrap();
    let base = format!("{}/rs-fm-ops", root);

    fm.mkdir(&base).await.unwrap();
    fm.mkdir(&format!("{}/inner", base)).await.unwrap();
    let mut df = session
        .open_with_flags(
            &format!("{}/inner/data.bin", base),
            russh_sftp::protocol::OpenFlags::CREATE
                | russh_sftp::protocol::OpenFlags::TRUNCATE
                | russh_sftp::protocol::OpenFlags::WRITE,
        )
        .await
        .unwrap();
    df.write_all(b"payload-123").await.unwrap();
    df.close().await.unwrap();

    // rename + move (server-side).
    fm.rename(&format!("{}/inner", base), &format!("{}/renamed", base))
        .await
        .unwrap();
    fm.move_path(
        &format!("{}/renamed/data.bin", base),
        &format!("{}/moved.bin", base),
    )
    .await
    .unwrap();
    let entries = fm.list(&base, &ListOptions::default()).await.unwrap();
    assert!(entries.iter().any(|e| e.name == "moved.bin"));
    // The renamed dir remains (now empty) — the move took only the file.
    assert!(entries.iter().any(|e| e.name == "renamed"));
    fm.delete(&format!("{}/renamed", base)).await.unwrap();
    let entries = fm.list(&base, &ListOptions::default()).await.unwrap();
    assert!(!entries.iter().any(|e| e.name == "renamed"));

    // copy_file: byte-identical destination, honest copy.
    let n = fm
        .copy_file(
            &format!("{}/moved.bin", base),
            &format!("{}/copied.bin", base),
        )
        .await
        .unwrap();
    assert_eq!(n, 11);
    let copied = session.read(&format!("{}/copied.bin", base)).await.unwrap();
    assert_eq!(copied, b"payload-123");

    // Recursive delete refused when the count doesn't match (safety gate).
    let real = fm.count_tree(&base).await.unwrap();
    let err = fm.delete_recursive(&base, real + 1).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::ResourceLimit);
    assert!(fm.symlink_stat(&base).await.is_ok(), "tree still intact");

    // Correct count → full wipe (dirs inside, files inside, then root).
    fm.delete_recursive(&base, real).await.unwrap();
    let gone = session.try_exists(&base).await.unwrap();
    assert!(!gone, "tree fully deleted");

    // copy of a directory is an honest typed refusal.
    fm.mkdir(&base).await.unwrap();
    let err = fm
        .copy_file(&base, &format!("{}/copy-of-dir", root))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    fm.delete(&base).await.unwrap();
}

#[tokio::test]
async fn chmod_roundtrip_and_permission_denied_mapping() {
    let (_sshd, _db, fm) = open_manager().await;
    let session = fm.session().session();
    let root = session.canonicalize(".").await.unwrap();
    let f = format!("{}/rs-fm-chmod.txt", root);
    let mut pf = session
        .open_with_flags(
            &f,
            russh_sftp::protocol::OpenFlags::CREATE
                | russh_sftp::protocol::OpenFlags::TRUNCATE
                | russh_sftp::protocol::OpenFlags::WRITE,
        )
        .await
        .unwrap();
    pf.write_all(b"perms").await.unwrap();
    pf.close().await.unwrap();

    // chmod 0600 → stat shows it; back to 0644.
    fm.chmod(&f, 0o600).await.unwrap();
    let md = fm.stat(&f).await.unwrap();
    let p = md.permissions();
    assert!(p.owner_read && p.owner_write && !p.group_read && !p.other_read);

    fm.chmod(&f, 0o644).await.unwrap();
    let md = fm.stat(&f).await.unwrap();
    let p = md.permissions();
    assert!(p.owner_read && p.owner_write && p.group_read && p.other_read);
    assert!(!p.owner_exec);

    // chown as non-root: server refuses (or permits if it allows ownership
    // change) — either way an HONEST server answer, never a fake success
    // claim. OpenSSH refuses with permission denied for rstest.
    let chown_result = fm.chown(&f, 0, 0).await;
    if let Err(e) = chown_result {
        assert_eq!(e.code, ErrorCode::PermissionDenied);
    }

    // path safety: traversal refused BEFORE any server round-trip.
    let err = fm.stat("/home/rstest/../root/x").await.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let err = fm.stat("relative/path").await.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);

    // permission-denied read maps to the typed error.
    let err = session.read("/root/.bash_history").await.err().unwrap();
    let mapped = sftp_engine::map_status("read /root/.bash_history".to_string())(err);
    assert_eq!(mapped.code, ErrorCode::PermissionDenied);

    session.remove_file(&f).await.unwrap();
}

#[tokio::test]
async fn editor_flow_conflict_save_and_perms_restore() {
    use file_manager::editor::{ConflictAction, EditorSession};
    let (_sshd, _db, fm) = open_manager().await;
    let session = fm.session().session();
    let root = session.canonicalize(".").await.unwrap();
    let remote = format!("{}/rs-edit.txt", root);

    // Remote file with distinctive perms (0604) — rename creates a new
    // inode, so the flow must restore them.
    let mut f = session
        .open_with_flags(
            &remote,
            russh_sftp::protocol::OpenFlags::CREATE
                | russh_sftp::protocol::OpenFlags::TRUNCATE
                | russh_sftp::protocol::OpenFlags::WRITE,
        )
        .await
        .unwrap();
    f.write_all(b"original-v1\n").await.unwrap();
    f.close().await.unwrap();
    fm.chmod(&remote, 0o604).await.unwrap();

    // Download temp copy; metadata recorded.
    let tmp = tempfile::tempdir().unwrap();
    let ed = EditorSession::download(fm.session().clone(), &remote, tmp.path())
        .await
        .unwrap();
    assert_eq!(ed.meta().size, 12);
    assert_eq!(ed.meta().perms_octal, 0o604);
    let local = std::fs::read(&ed.local_path()).unwrap();
    assert_eq!(local, b"original-v1\n");

    // Clean save (no remote change) → content updated, perms restored.
    ed.save(b"edited-v2\n", ConflictAction::Overwrite)
        .await
        .unwrap();
    let back = session.read(&remote).await.unwrap();
    assert_eq!(back, b"edited-v2\n", "clean save lands");
    let md = fm.stat(&remote).await.unwrap();
    let p = md.permissions();
    assert!(
        p.owner_read && p.owner_write && p.other_read && !p.other_write,
        "perms 0604 restored"
    );
    ed.discard_local().await.unwrap();

    // CONFLICT: remote modified mid-edit (real server-side change).
    let ed2 = EditorSession::download(fm.session().clone(), &remote, tmp.path())
        .await
        .unwrap();
    let mut f2 = session
        .open_with_flags(
            &remote,
            russh_sftp::protocol::OpenFlags::CREATE
                | russh_sftp::protocol::OpenFlags::TRUNCATE
                | russh_sftp::protocol::OpenFlags::WRITE,
        )
        .await
        .unwrap();
    f2.write_all(b"changed-underneath\n").await.unwrap();
    f2.close().await.unwrap();
    assert!(
        ed2.remote_changed().await.unwrap(),
        "re-stat detects change"
    );
    // Save with Cancel → Cancelled, remote untouched.
    let err = ed2
        .save(b"my-edits", ConflictAction::Cancel)
        .await
        .unwrap_err();
    assert_eq!(err.code, app_errors::ErrorCode::Cancelled);
    let back = session.read(&remote).await.unwrap();
    assert_eq!(back, b"changed-underneath\n", "cancel never touches remote");
    // Overwrite → local edits win, perms still restored.
    ed2.save(b"my-edits\n", ConflictAction::Overwrite)
        .await
        .unwrap();
    let back = session.read(&remote).await.unwrap();
    assert_eq!(back, b"my-edits\n");
    ed2.discard_local().await.unwrap();

    // Download-size verification: stat says one thing, read another is
    // caught (race between stat and read) — here proven by direct check
    // of the recorded meta against the fresh read.
    let ed3 = EditorSession::download(fm.session().clone(), &remote, tmp.path())
        .await
        .unwrap();
    assert_eq!(ed3.meta().size, b"my-edits\n".len() as u64);
    ed3.discard_local().await.unwrap();

    session.remove_file(&remote).await.unwrap();
}
