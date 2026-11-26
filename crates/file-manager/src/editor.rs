//! Remote editor flow (P3-04, sftp-spec §10): download-temp / edit / save
//! with conflict detection against the REAL remote state.
//!
//! Honesty: conflict = re-stat before save; mtime/size changed since the
//! download → the caller decides {overwrite | re-download | cancel}.
//! Save writes a remote temp file and renames it over the target (SFTP
//! v3 plain rename — POSIX-atomic on OpenSSH for same-dir renames,
//! documented non-atomic fallback elsewhere), then post-verifies size
//! and restores permissions.

use app_errors::{AppError, AppResult, ErrorCode};
use russh_sftp::protocol::OpenFlags;
use sftp_engine::{validate_remote_path, SftpSessionHandle};
use std::path::PathBuf;
use tokio::io::AsyncWriteExt as _;

/// Snapshot of the remote file taken at download time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMeta {
    pub size: u64,
    pub mtime: Option<u32>,
    pub perms_octal: u32,
}

/// What to do when the remote changed under the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictAction {
    /// Save anyway over the changed remote.
    Overwrite,
    /// Discard local edits, re-fetch the remote state.
    ReDownload,
    /// Keep both: abort the save.
    Cancel,
}

/// Editor session for ONE remote file.
pub struct EditorSession {
    sftp: SftpSessionHandle,
    remote_path: String,
    meta: RemoteMeta,
    local_path: PathBuf,
}

impl EditorSession {
    /// Downloads the remote file to a local temp copy and records its
    /// metadata (size, mtime, permissions).
    pub async fn download(
        sftp: SftpSessionHandle,
        remote_path: &str,
        temp_dir: &std::path::Path,
    ) -> AppResult<EditorSession> {
        validate_remote_path(remote_path)?;
        let md = sftp
            .session()
            .metadata(remote_path)
            .await
            .map_err(sftp_engine::map_status(format!(
                "editor stat {remote_path}"
            )))?;
        if md.is_dir() {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                format!("editor cannot open a directory: {remote_path}"),
            ));
        }
        let meta = RemoteMeta {
            size: md.len(),
            mtime: md.mtime,
            perms_octal: perms_of(&md),
        };
        let fname = remote_path.rsplit('/').next().unwrap_or("file").to_string();
        let local_path = temp_dir.join(format!("rs-edit-{fname}"));
        let bytes = sftp
            .session()
            .read(remote_path)
            .await
            .map_err(sftp_engine::map_status(format!(
                "editor read {remote_path}"
            )))?;
        if bytes.len() as u64 != meta.size {
            return Err(AppError::new(
                ErrorCode::SftpFailed,
                format!(
                    "editor download size mismatch: got {} bytes, stat said {}",
                    bytes.len(),
                    meta.size
                ),
            ));
        }
        tokio::fs::write(&local_path, &bytes)
            .await
            .map_err(|e| AppError::new(ErrorCode::Internal, format!("temp write: {e}")))?;
        Ok(Self {
            sftp,
            remote_path: remote_path.to_string(),
            meta,
            local_path,
        })
    }

    /// Recorded metadata (UI compares/conflict-diffs against re-stat).
    pub fn meta(&self) -> &RemoteMeta {
        &self.meta
    }

    /// Local temp copy path.
    pub fn local_path(&self) -> &std::path::Path {
        &self.local_path
    }

    /// Re-stats the remote and reports whether it changed since download.
    pub async fn remote_changed(&self) -> AppResult<bool> {
        let md = self
            .sftp
            .session()
            .metadata(&self.remote_path)
            .await
            .map_err(sftp_engine::map_status(format!(
                "editor restat {}",
                self.remote_path
            )))?;
        Ok(md.len() != self.meta.size || md.mtime != self.meta.mtime)
    }

    /// Saves `content` with the selected conflict action.
    /// - `Cancel` → Cancelled, remote untouched.
    /// - `ReDownload` → Cancelled with guidance (caller re-opens the session).
    /// - `Overwrite` → save proceeds (temp + rename + post-verify + perms).
    pub async fn save(&self, content: &[u8], conflict: ConflictAction) -> AppResult<()> {
        match conflict {
            ConflictAction::Cancel => {
                return Err(AppError::new(
                    ErrorCode::Cancelled,
                    "editor save cancelled by user".to_string(),
                ));
            }
            ConflictAction::ReDownload => {
                return Err(AppError::new(
                    ErrorCode::Cancelled,
                    "remote changed under the editor: re-download requested".to_string(),
                ));
            }
            ConflictAction::Overwrite => {}
        }

        // Temp remote file in the SAME directory (rename stays on one fs).
        let dir = self
            .remote_path
            .rsplit_once('/')
            .map(|(d, _)| d.to_string())
            .unwrap_or_else(|| "/".to_string());
        let fname = self
            .remote_path
            .rsplit('/')
            .next()
            .unwrap_or("file")
            .to_string();
        let temp_path = format!("{dir}/.rs-edit-tmp-{fname}");

        let mut f = self
            .sftp
            .session()
            .open_with_flags(
                &temp_path,
                OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
            )
            .await
            .map_err(sftp_engine::map_status(format!("editor temp {temp_path}")))?;
        f.write_all(content)
            .await
            .map_err(|e| AppError::new(ErrorCode::SftpFailed, format!("editor write: {e}")))?;
        f.close()
            .await
            .map_err(|e| AppError::new(ErrorCode::SftpFailed, format!("editor close: {e}")))?;

        // SFTP v3 plain rename FAILS when the target exists (Failure, not
        // posix-rename@openssh.com — not exposed by russh-sftp 2.4.0).
        // Documented fallback: remove target + rename. Non-atomic window
        // is real and acknowledged; we never claim atomicity we can't
        // prove (D-023).
        let _ = self.sftp.session().remove_file(&self.remote_path).await;
        self.sftp
            .session()
            .rename(&temp_path, &self.remote_path)
            .await
            .map_err(sftp_engine::map_status(format!(
                "editor rename {temp_path} -> {}",
                self.remote_path
            )))?;

        // Post-verify: size matches; permissions restored.
        let md = self
            .sftp
            .session()
            .metadata(&self.remote_path)
            .await
            .map_err(sftp_engine::map_status(format!(
                "editor verify {}",
                self.remote_path
            )))?;
        if md.len() != content.len() as u64 {
            return Err(AppError::new(
                ErrorCode::SftpFailed,
                format!(
                    "editor post-verify size mismatch: remote {}, wrote {}",
                    md.len(),
                    content.len()
                ),
            ));
        }
        // Rename replaced the target (new inode) — restore recorded perms.
        if perms_of(&md) != self.meta.perms_octal {
            let mut attrs = russh_sftp::protocol::FileAttributes::empty();
            attrs.permissions = Some(self.meta.perms_octal);
            self.sftp
                .session()
                .set_metadata(&self.remote_path, attrs)
                .await
                .map_err(sftp_engine::map_status(format!(
                    "editor chmod restore {} {:o}",
                    self.remote_path, self.meta.perms_octal
                )))?;
            // Verify the restore really happened.
            let md2 = self
                .sftp
                .session()
                .metadata(&self.remote_path)
                .await
                .map_err(sftp_engine::map_status(format!(
                    "editor verify perms {}",
                    self.remote_path
                )))?;
            if perms_of(&md2) != self.meta.perms_octal {
                return Err(AppError::new(
                    ErrorCode::SftpFailed,
                    format!(
                        "editor post-verify perms mismatch: remote {:o}, expected {:o}",
                        perms_of(&md2),
                        self.meta.perms_octal
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Deletes the local temp copy.
    pub async fn discard_local(&self) -> AppResult<()> {
        tokio::fs::remove_file(&self.local_path)
            .await
            .map_err(|e| AppError::new(ErrorCode::Internal, format!("temp remove: {e}")))
    }
}

fn perms_of(md: &russh_sftp::protocol::FileAttributes) -> u32 {
    let p = md.permissions();
    let b = |v: bool, bit: u32| if v { bit } else { 0 };
    b(p.owner_read, 0o400)
        | b(p.owner_write, 0o200)
        | b(p.owner_exec, 0o100)
        | b(p.group_read, 0o040)
        | b(p.group_write, 0o020)
        | b(p.group_exec, 0o010)
        | b(p.other_read, 0o004)
        | b(p.other_write, 0o002)
        | b(p.other_exec, 0o001)
}
