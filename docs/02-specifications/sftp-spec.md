# SFTP Spec — Remote Studio (Phase 3 target)

Status: **DONE** (P3-01…P3-05). Crates: `sftp-engine` (protocol) + `file-manager` (operations + editor flow) + `transfer-engine` (queue/resume). Separation per AR-2: file logic never couples to terminal logic.

## Operations contract
- list(dir, {show_hidden, sort, follow_symlinks}) → entries with metadata (size, perms octal, owner/group when resolvable, mtime, type incl. symlink target).
- mkdir / create_file / rename / copy / move / delete (recursive with confirmation count), chmod/chown where server permits.
- Path safety: all paths validated (no `..` traversal beyond root — though SFTP is server-rooted, UI-level sandboxing optional per profile).
- Errors: map server status codes (permission denied, no such file, failure) to typed errors with server message preserved.

## Transfers
- Queue: bounded concurrency (settings, default 3), per-transfer state (Queued→Running→{Done,Failed,Cancelled}), progress events (bytes/total, rate), cancellation token.
- Resume: SFTP does not natively resume; implemented via append-from-offset on upload and read-from-offset on download with size reconciliation; server capability checked, unsupported → explicit restart-transfer user choice.
- Checksum verification (optional per settings): SHA-256 client-side both ends when server exposes hashing via shell fallback — only with authorized command execution; otherwise disabled and surfaced as Unavailable (never fake).
- Overwrite policy: confirm-on-overwrite (settings), conflict diff (size+mtime) surfaced.

## Remote editor flow (spec §10)
1. Download temp copy; record remote metadata (size, mtime, permissions).
2. Edit locally.
3. Save: re-stat remote; if mtime/size changed → conflict prompt (overwrite / re-download / cancel).
4. Upload to temp + atomic rename where server supports (posix-rename extension detected; else documented fallback non-atomic).
5. Post-verify: stat size matches; permissions restored.

## Testing (evidence gates)
- Against real sshd SFTP subsystem on loopback: all operations incl. permission-denied paths, symlinks, hidden files, resume (kill mid-transfer), queue concurrency limits, editor conflict detection.
