//! file-manager: remote file OPERATIONS over the SFTP protocol (P3-02).
//!
//! Owns listing/metadata semantics, path safety, recursive deletes with a
//! caller-supplied confirmation count, copy/move, chmod/chown. Per AR-2
//! this crate never touches terminal logic or transfer queues; it speaks
//! only through `sftp_engine::SftpSessionHandle`.

pub mod editor;

use app_errors::{AppError, AppResult, ErrorCode};
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags};
use sftp_engine::{validate_remote_path, SftpSessionHandle};

/// One directory entry as surfaced to UI/bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryInfo {
    /// File name (no path components).
    pub name: String,
    /// Full remote path (parent + name).
    pub path: String,
    /// Entry type.
    pub kind: EntryKind,
    /// Size in bytes (0 for dirs).
    pub size: u64,
    /// Permissions as octal digits, e.g. "0644" (server-reported).
    pub perms_octal: String,
    /// Owner user name when the server resolves it.
    pub owner: Option<String>,
    /// Owner group name when the server resolves it.
    pub group: Option<String>,
    /// Modification time (unix seconds).
    pub mtime: Option<u32>,
    /// Resolved symlink target (only for `EntryKind::Symlink`).
    pub symlink_target: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Dir,
    File,
    Symlink,
    Other,
}

/// list() options per sftp-spec.
#[derive(Debug, Clone)]
pub struct ListOptions {
    /// Include dot-files (server readdir usually reports them; we filter).
    pub show_hidden: bool,
    /// Dirs first, then name-ascending (case-sensitive) within each group.
    pub sort_dirs_first: bool,
}

impl Default for ListOptions {
    fn default() -> Self {
        Self {
            show_hidden: false,
            sort_dirs_first: true,
        }
    }
}

/// FileManager bound to one open SFTP session.
pub struct FileManager {
    sftp: SftpSessionHandle,
}

impl FileManager {
    pub fn new(sftp: SftpSessionHandle) -> Self {
        Self { sftp }
    }

    /// The underlying session (transfer-engine needs raw file I/O).
    pub fn session(&self) -> &SftpSessionHandle {
        &self.sftp
    }

    /// Path-safety gate for every operation: absolute, no `..`.
    fn check(path: &str) -> AppResult<()> {
        validate_remote_path(path)
    }

    /// Lists `dir` per options. Symlink entries carry their resolved
    /// target; type comes from lstat semantics (readdir attrs), never
    /// following links implicitly.
    pub async fn list(&self, dir: &str, opts: &ListOptions) -> AppResult<Vec<EntryInfo>> {
        Self::check(dir)?;
        let mut entries = Vec::new();
        let rd = self
            .sftp
            .session()
            .read_dir(dir)
            .await
            .map_err(sftp_engine::map_status(format!("list {dir}")))?;
        for entry in rd {
            let name = entry.file_name();
            if !opts.show_hidden && name.starts_with('.') {
                continue;
            }
            let md = entry.metadata();
            let kind = kind_of(md.file_type());
            let symlink_target = if md.is_symlink() {
                Some(
                    self.sftp
                        .session()
                        .read_link(entry.path())
                        .await
                        .unwrap_or_default(),
                )
            } else {
                None
            };
            entries.push(EntryInfo {
                path: entry.path(),
                kind,
                size: md.len(),
                perms_octal: {
                    let p = md.permissions();
                    // Explicit parens: cast-then-multiply (clippy precedence).
                    let b = |v: bool, bit: u32| if v { bit } else { 0 };
                    let mode = b(p.owner_read, 0o400)
                        | b(p.owner_write, 0o200)
                        | b(p.owner_exec, 0o100)
                        | b(p.group_read, 0o040)
                        | b(p.group_write, 0o020)
                        | b(p.group_exec, 0o010)
                        | b(p.other_read, 0o004)
                        | b(p.other_write, 0o002)
                        | b(p.other_exec, 0o001);
                    format!("{mode:04o}")
                },
                owner: md.user.clone(),
                group: md.group.clone(),
                mtime: md.mtime,
                name,
                symlink_target,
            });
        }
        if opts.sort_dirs_first {
            entries.sort_by(|a, b| {
                let da = matches!(a.kind, EntryKind::Dir);
                let db = matches!(b.kind, EntryKind::Dir);
                db.cmp(&da).then_with(|| a.name.cmp(&b.name))
            });
        } else {
            entries.sort_by(|a, b| a.name.cmp(&b.name));
        }
        Ok(entries)
    }

    /// stat (follows symlinks).
    pub async fn stat(&self, path: &str) -> AppResult<FileAttributes> {
        Self::check(path)?;
        self.sftp
            .session()
            .metadata(path)
            .await
            .map_err(sftp_engine::map_status(format!("stat {path}")))
    }

    /// lstat (symlinks stay symlinks).
    pub async fn symlink_stat(&self, path: &str) -> AppResult<FileAttributes> {
        Self::check(path)?;
        self.sftp
            .session()
            .symlink_metadata(path)
            .await
            .map_err(sftp_engine::map_status(format!("lstat {path}")))
    }

    pub async fn mkdir(&self, path: &str) -> AppResult<()> {
        Self::check(path)?;
        self.sftp
            .session()
            .create_dir(path)
            .await
            .map_err(sftp_engine::map_status(format!("mkdir {path}")))
    }

    /// Renames within the server (SFTP rename = atomic on POSIX servers).
    pub async fn rename(&self, from: &str, to: &str) -> AppResult<()> {
        Self::check(from)?;
        Self::check(to)?;
        self.sftp
            .session()
            .rename(from, to)
            .await
            .map_err(sftp_engine::map_status(format!("rename {from} -> {to}")))
    }

    /// move = rename (server-side, no byte copy).
    pub async fn move_path(&self, from: &str, to: &str) -> AppResult<()> {
        self.rename(from, to).await
    }

    /// Server-side copy: streams file bytes through this client (SFTP v3
    /// has no server-side copy; sshd offers no copy extension) — read from
    /// source, write chunks to the destination. Honest: a real byte copy.
    pub async fn copy_file(&self, from: &str, to: &str) -> AppResult<u64> {
        Self::check(from)?;
        Self::check(to)?;
        let src_md = self
            .sftp
            .session()
            .metadata(from)
            .await
            .map_err(sftp_engine::map_status(format!("copy stat {from}")))?;
        if src_md.is_dir() {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                format!("copy of a directory is not supported: {from}"),
            ));
        }
        let mut src = self
            .sftp
            .session()
            .open(from)
            .await
            .map_err(sftp_engine::map_status(format!("copy open {from}")))?;
        let mut dst = self
            .sftp
            .session()
            .open_with_flags(
                to,
                OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
            )
            .await
            .map_err(sftp_engine::map_status(format!("copy create {to}")))?;
        let n = tokio::io::copy(&mut src, &mut dst)
            .await
            .map_err(|e| AppError::new(ErrorCode::SftpFailed, format!("copy stream: {e}")))?;
        src.close()
            .await
            .map_err(|e| AppError::new(ErrorCode::SftpFailed, format!("copy close src: {e}")))?;
        dst.close()
            .await
            .map_err(|e| AppError::new(ErrorCode::SftpFailed, format!("copy close dst: {e}")))?;
        Ok(n)
    }

    /// Deletes a file or EMPTY directory. Recursive delete goes through
    /// `delete_recursive` and REQUIRES `confirmed_count` to equal the
    /// number of entries about to be deleted (caller shows the count to
    /// the user first — spec: "recursive with confirmation count").
    pub async fn delete(&self, path: &str) -> AppResult<()> {
        Self::check(path)?;
        let session = self.sftp.session();
        // Try file first, then empty dir (honest error from the other).
        match session.remove_file(path).await {
            Ok(()) => Ok(()),
            Err(file_err) => match session.remove_dir(path).await {
                Ok(()) => Ok(()),
                Err(dir_err) => Err(sftp_engine::map_status(format!("delete {path}"))(
                    if file_err.to_string().contains("No such file") {
                        file_err
                    } else {
                        dir_err
                    },
                )),
            },
        }
    }

    /// Counts entries (files+dirs+symlinks) under `path` (inclusive of the
    /// root path itself, excluding `.`/`..`).
    pub fn count_tree<'a>(
        &'a self,
        path: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = AppResult<u64>> + Send + 'a>> {
        Box::pin(async move {
            Self::check(path)?;
            let md = self.symlink_stat(path).await?;
            if !md.is_dir() {
                return Ok(1);
            }
            let mut total = 1u64;
            let entries = self.list(path, &ListOptions::default()).await?;
            for e in &entries {
                if matches!(e.kind, EntryKind::Dir) && e.symlink_target.is_none() {
                    total += self.count_tree(&e.path).await?;
                } else {
                    total += 1;
                }
            }
            Ok(total)
        })
    }

    /// Recursive delete: wipes depth-first, then the root dir. Fails
    /// unless `confirmed_count` matches the real entry count exactly.
    pub async fn delete_recursive(&self, path: &str, confirmed_count: u64) -> AppResult<()> {
        Self::check(path)?;
        let real = self.count_tree(path).await?;
        if real != confirmed_count {
            return Err(AppError::new(
                ErrorCode::ResourceLimit,
                format!(
                    "recursive delete confirmation mismatch: {} entries on server, {confirmed_count} confirmed",
                    real
                ),
            ));
        }
        let md = self.symlink_stat(path).await?;
        if !md.is_dir() {
            return self.delete(path).await;
        }
        // Depth-first: children first (symlinks are leaves — delete as files).
        let entries = self.list(path, &ListOptions::default()).await?;
        for e in entries {
            if matches!(e.kind, EntryKind::Dir) && e.symlink_target.is_none() {
                // Children already counted+confirmed via the root check.
                self.delete_child_tree(&e.path).await?;
            } else {
                self.delete(&e.path).await?;
            }
        }
        self.sftp
            .session()
            .remove_dir(path)
            .await
            .map_err(sftp_engine::map_status(format!("delete dir {path}")))
    }

    /// Internal depth-first delete WITHOUT re-counting (the root call
    /// already verified the whole tree count).
    fn delete_child_tree<'a>(
        &'a self,
        path: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = AppResult<()>> + Send + 'a>> {
        Box::pin(async move {
            let md = self.symlink_stat(path).await?;
            if md.is_dir() {
                let entries = self.list(path, &ListOptions::default()).await?;
                for e in entries {
                    if matches!(e.kind, EntryKind::Dir) && e.symlink_target.is_none() {
                        self.delete_child_tree(&e.path).await?;
                    } else {
                        self.delete(&e.path).await?;
                    }
                }
                self.sftp
                    .session()
                    .remove_dir(path)
                    .await
                    .map_err(sftp_engine::map_status(format!("delete dir {path}")))
            } else {
                self.delete(path).await
            }
        })
    }

    /// chmod (permissions only; uid/gid/mtime untouched).
    pub async fn chmod(&self, path: &str, mode_octal: u32) -> AppResult<()> {
        Self::check(path)?;
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(mode_octal);
        self.sftp
            .session()
            .set_metadata(path, attrs)
            .await
            .map_err(sftp_engine::map_status(format!(
                "chmod {path} {mode_octal:o}"
            )))
    }

    /// chown: setstat with uid/gid. Servers commonly restrict this to
    /// root; failures surface the server's own message (honest).
    pub async fn chown(&self, path: &str, uid: u32, gid: u32) -> AppResult<()> {
        Self::check(path)?;
        let mut attrs = FileAttributes::empty();
        attrs.uid = Some(uid);
        attrs.gid = Some(gid);
        self.sftp
            .session()
            .set_metadata(path, attrs)
            .await
            .map_err(sftp_engine::map_status(format!("chown {path} {uid}:{gid}")))
    }
}

fn kind_of(ft: FileType) -> EntryKind {
    match ft {
        FileType::Dir => EntryKind::Dir,
        FileType::File => EntryKind::File,
        FileType::Symlink => EntryKind::Symlink,
        FileType::Other => EntryKind::Other,
    }
}
