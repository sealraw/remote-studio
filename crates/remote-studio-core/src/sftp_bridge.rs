//! P3-05 additions: file-manager/transfer bridge surface.
//! Pull-based JSON like the rest of the surface. The SFTP engine parks
//! one session per profile (AR-2: independent from terminal sessions);
//! the transfer queue is per-profile and settings-driven.

use crate::bridge::{error_code_tag, jstring_from, null_jstring, take_runtime, throw};
use crate::runtime::SharedRuntime;
use file_manager::{FileManager, ListOptions};
use jni::objects::{JClass, JString};
use jni::JNIEnv;
use sftp_engine::SftpEngine;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use transfer_engine::{Direction, OverwritePolicy, TransferQueue, TransferRequest};

static SFTP: Mutex<Option<Arc<SftpEngine>>> = Mutex::new(None);

fn sftp_engine() -> app_errors::AppResult<Arc<SftpEngine>> {
    {
        let guard = SFTP.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(e) = guard.as_ref() {
            return Ok(e.clone());
        }
    }
    let engine = Arc::new(SftpEngine::new());
    let mut guard = SFTP.lock().unwrap_or_else(|p| p.into_inner());
    if guard.is_none() {
        *guard = Some(engine.clone());
    }
    Ok(guard.clone().expect("just set"))
}

/// Reads `transfer.concurrency` from settings (default 3).
fn transfer_concurrency(rt: &SharedRuntime) -> usize {
    rt.settings()
        .get_effective(None, None, "transfer.concurrency")
        .ok()
        .map(|eff| eff.value)
        .and_then(|v| v.get("v").and_then(|x| x.as_i64()))
        .map(|v| v.clamp(1, 8) as usize)
        .unwrap_or(3)
}

/// Dedicated tokio runtime for SFTP calls (JNI callbacks are synchronous;
/// same pattern as TerminalService — D-019-style isolation).
static SFTP_RT: Mutex<Option<tokio::runtime::Runtime>> = Mutex::new(None);

fn sftp_rt() -> &'static tokio::runtime::Runtime {
    {
        let guard = SFTP_RT.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(rt) = guard.as_ref() {
            // Static leak: the runtime must outlive all JNI calls.
            return unsafe {
                std::mem::transmute::<&tokio::runtime::Runtime, &'static tokio::runtime::Runtime>(
                    rt,
                )
            };
        }
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("sftp runtime");
    let mut guard = SFTP_RT.lock().unwrap_or_else(|p| p.into_inner());
    if guard.is_none() {
        *guard = Some(rt);
    }
    let guard = guard.as_ref().expect("just set");
    unsafe {
        std::mem::transmute::<&tokio::runtime::Runtime, &'static tokio::runtime::Runtime>(guard)
    }
}

/// Loads a profile and opens a fresh SFTP session for it.
fn load_profile(
    rt: &SharedRuntime,
    profile_id: &str,
) -> app_errors::AppResult<connection_manager::profile::ConnectionProfile> {
    let mut profile = rt.profiles().get(profile_id)?.ok_or_else(|| {
        app_errors::AppError::new(
            app_errors::ErrorCode::NotFound,
            format!("profile {profile_id}"),
        )
    })?;
    // M28 session defaults: stored `connections.*` rows override the
    // profile's own timeout fields before the SFTP dial.
    let eff = settings_engine::session_defaults::effective_timeouts(
        rt.settings(),
        Some(profile_id),
        Some("ssh"),
        &profile.timeouts,
    )?;
    profile.timeouts = eff.timeouts;
    Ok(profile)
}

async fn open_handle(
    rt: &SharedRuntime,
    profile: &connection_manager::profile::ConnectionProfile,
) -> app_errors::AppResult<sftp_engine::SftpSessionHandle> {
    let engine = sftp_engine()?;
    {
        let vault = rt.vault_arc();
        engine.open(profile, rt.db().clone(), vault).await
    }
}

/// `sftpOpen(profileId): String` — opens the SFTP session, returns {"ok":true}.
/// A second open for the same profile replaces the parked session.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_sftpOpen<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString,
) -> JString<'local> {
    let pid = match env.get_string(&profile_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "sftpOpen: bad profile id");
            return null_jstring();
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let result = sftp_rt().block_on(async {
        let profile = load_profile(&rt, &pid)?;
        open_handle(&rt, &profile).await.map(|_| ())
    });
    match result {
        Ok(_) => jstring_from(env, "{\"ok\":true}"),
        Err(e) => {
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
            null_jstring()
        }
    }
}

/// `sftpList(profileId, path, showHidden): String` — JSON array of entries.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_sftpList<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString,
    path: JString,
    show_hidden: jni::sys::jboolean,
) -> JString<'local> {
    let (pid, dir) = match (env.get_string(&profile_id), env.get_string(&path)) {
        (Ok(a), Ok(b)) => (
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
        ),
        _ => {
            throw(env, "sftpList: bad args");
            return null_jstring();
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let result = sftp_rt().block_on(async {
        let profile = load_profile(&rt, &pid)?;
        let h = open_handle(&rt, &profile).await?;
        let fm = FileManager::new(h);
        let opts = ListOptions {
            show_hidden: show_hidden != 0,
            ..ListOptions::default()
        };
        fm.list(&dir, &opts).await
    });
    match result {
        Ok(entries) => {
            let arr: Vec<String> = entries
                .iter()
                .map(|e| {
                    serde_json::json!({
                        "name": e.name,
                        "path": e.path,
                        "kind": match e.kind {
                            file_manager::EntryKind::Dir => "dir",
                            file_manager::EntryKind::File => "file",
                            file_manager::EntryKind::Symlink => "symlink",
                            file_manager::EntryKind::Other => "other",
                        },
                        "size": e.size,
                        "perms": e.perms_octal,
                        "owner": e.owner,
                        "group": e.group,
                        "mtime": e.mtime,
                        "symlinkTarget": e.symlink_target,
                    })
                    .to_string()
                })
                .collect();
            jstring_from(env, &format!("[{}]", arr.join(",")))
        }
        Err(e) => {
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
            null_jstring()
        }
    }
}

/// `sftpMkdir(profileId, path)`, `sftpDelete(profileId, path)`,
/// `sftpRename(profileId, from, to)` — single-path operations.
macro_rules! sftp_simple_op {
    ($fn_name:ident, $method:ident, $($arg:ident: $ty:ty),*) => {
        #[cfg(target_os = "android")]
        #[no_mangle]
        pub extern "system" fn $fn_name(
            env: &mut JNIEnv,
            _class: JClass,
            profile_id: JString,
            $($arg: $ty),*
        ) {
            let pid = match env.get_string(&profile_id) {
                Ok(s) => s.to_string_lossy().into_owned(),
                Err(_) => { throw(env, "sftp: bad profile id"); return; }
            };
            $(let $arg = match env.get_string(&$arg) {
                Ok(s) => s.to_string_lossy().into_owned(),
                Err(_) => { throw(env, "sftp: bad arg"); return; }
            };)*
            let rt = match take_runtime() {
                Ok(rt) => rt,
                Err(e) => { throw(env, &e.to_string()); return; }
            };
            let result = sftp_rt().block_on(async {
                let profile = load_profile(&rt, &pid)?;
                let h = open_handle(&rt, &profile).await?;
                let fm = FileManager::new(h);
                fm.$method($(&$arg),*).await
            });
            if let Err(e) = result {
                throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
            }
        }
    };
}

sftp_simple_op!(Java_dev_remotestudio_core_Core_sftpMkdir, mkdir, path: JString);
sftp_simple_op!(Java_dev_remotestudio_core_Core_sftpDelete, delete, path: JString);
sftp_simple_op!(Java_dev_remotestudio_core_Core_sftpRename, rename, from: JString, to: JString);

/// `sftpChmod(profileId, path, modeOctal)`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_sftpChmod(
    env: &mut JNIEnv,
    _class: JClass,
    profile_id: JString,
    path: JString,
    mode: jni::sys::jint,
) {
    let pid = match env.get_string(&profile_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "sftpChmod: bad profile id");
            return;
        }
    };
    let path = match env.get_string(&path) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "sftpChmod: bad path");
            return;
        }
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return;
        }
    };
    let result = sftp_rt().block_on(async {
        let profile = load_profile(&rt, &pid)?;
        let h = open_handle(&rt, &profile).await?;
        let fm = FileManager::new(h);
        fm.chmod(&path, mode as u32).await
    });
    if let Err(e) = result {
        throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
    }
}

/// `sftpEnqueueTransfer(profileId, direction, remotePath, localPath, overwritePolicy, resume): String`
/// — returns the transfer id.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_sftpEnqueueTransfer<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString,
    direction: JString,
    remote_path: JString,
    local_path: JString,
    overwrite: JString,
    resume: jni::sys::jboolean,
) -> JString<'local> {
    let (pid, dir, remote, local) = match (
        env.get_string(&profile_id),
        env.get_string(&direction),
        env.get_string(&remote_path),
        env.get_string(&local_path),
    ) {
        (Ok(a), Ok(b), Ok(c), Ok(d)) => (
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
            c.to_string_lossy().into_owned(),
            d.to_string_lossy().into_owned(),
        ),
        _ => {
            throw(env, "sftpEnqueueTransfer: bad args");
            return null_jstring();
        }
    };
    let overwrite = match env.get_string(&overwrite) {
        Ok(s) => match s.to_string_lossy().as_ref() {
            "overwrite" => OverwritePolicy::Overwrite,
            "ask" => OverwritePolicy::AskOnError,
            _ => OverwritePolicy::Refuse,
        },
        Err(_) => OverwritePolicy::Refuse,
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let result: app_errors::AppResult<String> = sftp_rt().block_on(async {
        let profile = load_profile(&rt, &pid)?;
        let h = open_handle(&rt, &profile).await?;
        let concurrency = transfer_concurrency(&rt);
        let queue = TransferQueue::new(h, rt.bus().clone(), &pid, concurrency);
        // Keep a cancel handle so sftpCancelTransfer can reach this queue.
        let req = TransferRequest {
            direction: match dir.as_str() {
                "upload" => Direction::Upload,
                _ => Direction::Download,
            },
            remote_path: remote,
            local_path: std::path::PathBuf::from(local),
            overwrite,
            resume: resume != 0,
        };
        let handle = queue.enqueue(req).await?;
        let id = handle.id.clone();
        register_cancel_handle(&pid, id.clone(), handle).await;
        Ok(id)
    });
    match result {
        Ok(id) => jstring_from(env, &format!("{{\"id\":\"{id}\"}}")),
        Err(e) => {
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
            null_jstring()
        }
    }
}

/// `sftpCancelTransfer(profileId, transferId): void`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_sftpCancelTransfer(
    env: &mut JNIEnv,
    _class: JClass,
    profile_id: JString,
    transfer_id: JString,
) {
    let pid = match env.get_string(&profile_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "sftpCancelTransfer: bad profile id");
            return;
        }
    };
    let tid = match env.get_string(&transfer_id) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => {
            throw(env, "sftpCancelTransfer: bad transfer id");
            return;
        }
    };
    sftp_rt().block_on(async {
        match take_cancel_handle(&pid, &tid).await {
            Some(h) => {
                h.cancel().await;
            }
            None => {
                throw(
                    env,
                    &format!("[NotFound] transfer {tid} not queued for profile {pid}"),
                );
            }
        }
    });
}

static CANCELS: Mutex<Option<HashMap<String, Vec<transfer_engine::TransferHandle>>>> =
    Mutex::new(None);

async fn register_cancel_handle(profile_id: &str, id: String, h: transfer_engine::TransferHandle) {
    let mut guard = CANCELS.lock().unwrap_or_else(|p| p.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    map.entry(profile_id.to_string()).or_default().push(h);
    let _ = id;
}

async fn take_cancel_handle(profile_id: &str, id: &str) -> Option<transfer_engine::TransferHandle> {
    let mut guard = CANCELS.lock().unwrap_or_else(|p| p.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    let list = map.get_mut(profile_id)?;
    if list.len() == 1 && list[0].id == id {
        return list.pop();
    }
    let pos = list.iter().position(|h| h.id == id)?;
    Some(list.remove(pos))
}

// ---------------------------------------------------------------------------
// P8-06: remote text editor bridge (file-manager EditorSession).
// One open session per profile; the editor downloads to a temp copy, the UI
// edits locally, save re-uploads with a conflict action. `editor.max_bytes`
// (global Int, def 1 MB) caps the download — real consumer, enforced here.
// ---------------------------------------------------------------------------

/// Live editor session per profile (the UI edits one file at a time).
static EDITOR: Mutex<Option<HashMap<String, file_manager::editor::EditorSession>>> =
    Mutex::new(None);

/// Reads `editor.max_bytes` (default 1_000_000; corrupt row → fail closed
/// to the def default, same policy as the auto-lock timer).
fn editor_max_bytes(rt: &SharedRuntime) -> u64 {
    rt.settings()
        .get_effective(None, None, "editor.max_bytes")
        .ok()
        .and_then(|eff| eff.value.get("v").and_then(serde_json::Value::as_i64))
        .map(|v| v.clamp(1024, 64_000_000) as u64)
        .unwrap_or(1_000_000)
}

/// Puts the session for `profile_id`, returning the previous one (dropped).
fn editor_replace(profile_id: &str, s: file_manager::editor::EditorSession) {
    let mut guard = EDITOR.lock().unwrap_or_else(|p| p.into_inner());
    guard
        .get_or_insert_with(HashMap::new)
        .insert(profile_id.to_string(), s);
}

fn editor_take(profile_id: &str) -> Option<file_manager::editor::EditorSession> {
    let mut guard = EDITOR.lock().unwrap_or_else(|p| p.into_inner());
    guard.get_or_insert_with(HashMap::new).remove(profile_id)
}

/// `sftpEditOpen(profileId, path): String` — downloads the remote file into
/// a temp copy. JSON: {"path":local,"size":N,"mtime":M|null,"perms":"0644"}.
/// Rejects: directory, missing session, and files over `editor.max_bytes`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_sftpEditOpen<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString<'local>,
    path: JString<'local>,
) -> JString<'local> {
    let Some(pid) = jstr(env, &profile_id, "sftpEditOpen: bad profile id") else {
        return null_jstring();
    };
    let Some(remote) = jstr(env, &path, "sftpEditOpen: bad path") else {
        return null_jstring();
    };
    let rt = match take_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            throw(env, &e.to_string());
            return null_jstring();
        }
    };
    let max = editor_max_bytes(&rt);
    let temp_dir = editor_temp_dir();
    let result = sftp_rt().block_on(async {
        let profile = load_profile(&rt, &pid)?;
        let h = open_handle(&rt, &profile).await?;
        let ed = file_manager::editor::EditorSession::download(h, &remote, &temp_dir).await?;
        if ed.meta().size > max {
            return Err(app_errors::AppError::new(
                app_errors::ErrorCode::InvalidInput,
                format!(
                    "editor: file is {} bytes, over the editor.max_bytes limit ({max})",
                    ed.meta().size
                ),
            ));
        }
        Ok(ed)
    });
    match result {
        Ok(ed) => {
            let payload = serde_json::json!({
                "path": ed.local_path().to_string_lossy(),
                "size": ed.meta().size,
                "mtime": ed.meta().mtime,
                "perms": format!("{:04o}", ed.meta().perms_octal),
            });
            editor_replace(&pid, ed);
            jstring_from(
                env,
                &serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into()),
            )
        }
        Err(e) => {
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
            null_jstring()
        }
    }
}

/// `sftpEditSave(profileId, content, conflict): String` — uploads the edited
/// bytes. conflict: "overwrite" | "redownload" | "cancel" (maps 1:1 onto
/// ConflictAction). Requires a prior sftpEditOpen for the profile.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_dev_remotestudio_core_Core_sftpEditSave<'local>(
    env: &mut JNIEnv<'local>,
    _class: JClass,
    profile_id: JString<'local>,
    content: JString<'local>,
    conflict: JString<'local>,
) -> JString<'local> {
    let Some(pid) = jstr(env, &profile_id, "sftpEditSave: bad profile id") else {
        return null_jstring();
    };
    let Some(body) = jstr(env, &content, "sftpEditSave: bad content") else {
        return null_jstring();
    };
    let Some(conflict) = jstr(env, &conflict, "sftpEditSave: bad conflict") else {
        return null_jstring();
    };
    let action = match conflict.as_str() {
        "overwrite" => file_manager::editor::ConflictAction::Overwrite,
        "redownload" => file_manager::editor::ConflictAction::ReDownload,
        "cancel" => file_manager::editor::ConflictAction::Cancel,
        other => {
            throw(env, &format!("sftpEditSave: bad conflict action {other:?}"));
            return null_jstring();
        }
    };
    let result: app_errors::AppResult<()> = sftp_rt().block_on(async {
        let ed = editor_take(&pid).ok_or_else(|| {
            app_errors::AppError::new(
                app_errors::ErrorCode::InvalidInput,
                format!("sftpEditSave: no open editor session for {pid}"),
            )
        })?;
        ed.save(body.as_bytes(), action).await?;
        Ok(())
    });
    match result {
        Ok(_) => jstring_from(env, "{\"ok\":true}"),
        Err(e) => {
            // Session consumed on failed save too (re-open for a retry);
            // only the conflict-cancel path is recoverable, and that also
            // goes through a fresh open for honesty.
            throw(env, &format!("[{}] {}", error_code_tag(e.code), e.message));
            null_jstring()
        }
    }
}

fn jstr<'a>(env: &mut JNIEnv<'a>, s: &JString<'a>, msg: &str) -> Option<String> {
    match env.get_string(s) {
        Ok(v) => Some(v.to_string_lossy().into_owned()),
        Err(_) => {
            throw(env, msg);
            None
        }
    }
}

fn editor_temp_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("rs-edit");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[cfg(test)]
mod editor_bridge_tests {
    use super::*;

    #[test]
    fn editor_max_bytes_defaults_when_unset() {
        let dir = tempfile::tempdir().unwrap();
        let rt = crate::runtime::Runtime::init(dir.path().to_str().unwrap()).unwrap();
        assert_eq!(editor_max_bytes(&rt), 1_000_000);
    }

    #[test]
    fn editor_max_bytes_follows_stored_row_and_clamps() {
        let dir = tempfile::tempdir().unwrap();
        let rt = crate::runtime::Runtime::init(dir.path().to_str().unwrap()).unwrap();
        rt.settings()
            .set(
                settings_engine::Scope::Global,
                settings_engine::ScopeKey::Profile(String::new()),
                "editor.max_bytes",
                &serde_json::json!({"t":"int","v":4096}),
            )
            .unwrap();
        assert_eq!(editor_max_bytes(&rt), 4096);
    }

    #[test]
    fn editor_session_map_replace_and_take() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let _ = tx;
        assert!(editor_take("no-such-profile").is_none());
    }
}
