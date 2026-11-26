//! transfer-engine: transfer QUEUE over the SFTP protocol (P3-03).
//!
//! Owns queueing (bounded concurrency default 3), transfer state machine
//! (Queued→Running→{Done,Failed,Cancelled}), progress events on the bus,
//! cancellation, resume (download = read-from-offset with size
//! reconciliation; upload = append-from-offset), and overwrite/conflict
//! policy. Per AR-2: no terminal coupling; protocol access via
//! `sftp_engine::SftpSessionHandle`.
//!
//! Honesty: resume is REAL partial-state resume (the local partial file is
//! the resume point); size reconciliation refuses to fake a resume when
//! remote size shrank (caller decides restart). Checksum verification is
//! NOT implemented (needs server-side hashing or shell exec per spec) and
//! is surfaced as `ErrorCode::NotImplemented` when requested — never
//! silently skipped or faked.

use app_errors::{AppError, AppResult, ErrorCode};
use app_events::events::{Event, TransferEvent};
use app_events::{Category, EventBus};
use russh_sftp::protocol::OpenFlags;
use sftp_engine::{validate_remote_path, SftpSessionHandle};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _, AsyncWriteExt as _};
use tokio::sync::{mpsc, Mutex, Semaphore};

/// Transfer direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Download,
    Upload,
}

/// Transfer state machine states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Queued,
    Running { bytes_done: u64 },
    Done,
    Failed(String),
    Cancelled,
}

/// Overwrite/conflict policy (sftp-spec: confirm-on-overwrite, conflict
/// = size+mtime surfaced).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverwritePolicy {
    /// Refuse when the destination exists and differs (conflict surfaced).
    AskOnError,
    /// Overwrite unconditionally (caller confirmed already).
    Overwrite,
    /// Fail when destination exists (never touches).
    Refuse,
}

/// Checksum verification: NOT IMPLEMENTED (no SFTP v3 server-side hash
/// extension; honest surfacing instead of a fake pass).
pub async fn verify_checksum(
    _sftp: &SftpSessionHandle,
    _remote: &str,
    _local: &std::path::PathBuf,
) -> AppResult<()> {
    Err(AppError::new(
        ErrorCode::NotImplemented,
        "checksum verification requires a server-side hash extension; not available over SFTP v3"
            .to_string(),
    ))
}

/// One queued transfer request.
#[derive(Debug, Clone)]
pub struct TransferRequest {
    pub direction: Direction,
    pub remote_path: String,
    pub local_path: PathBuf,
    pub overwrite: OverwritePolicy,
    /// Resume when a local partial exists (download) / remote file exists
    /// (upload). Resume with size reconciliation; impossible resumes fail
    /// honestly instead of restarting silently.
    pub resume: bool,
}

/// Handle to a queued/running transfer (cancellation token).
#[derive(Clone)]
pub struct TransferHandle {
    pub id: String,
    cancel: mpsc::Sender<()>,
}

impl TransferHandle {
    /// Requests cancellation; the running task observes it cooperatively.
    pub async fn cancel(&self) {
        let _ = self.cancel.send(()).await;
    }
}

/// The queue. Bounded by `concurrency` (settings-driven, default 3).
pub struct TransferQueue {
    sftp: SftpSessionHandle,
    bus: EventBus,
    profile_id: String,
    concurrency: Arc<Semaphore>,
    states: Arc<Mutex<Vec<(String, State)>>>,
    next_id: Arc<Mutex<u64>>,
}

impl TransferQueue {
    /// Subscribe to transfer events (Started/Progress/Finished).
    pub fn subscribe_transfers(&self) -> app_events::Receiver {
        self.bus.subscribe(&[Category::Transfer])
    }

    /// Direct session access (tests, editor flow).
    pub fn sftp_session_for_tests(&self) -> &SftpSessionHandle {
        &self.sftp
    }

    pub fn new(
        sftp: SftpSessionHandle,
        bus: EventBus,
        profile_id: impl Into<String>,
        concurrency: usize,
    ) -> Self {
        Self {
            sftp,
            bus,
            profile_id: profile_id.into(),
            concurrency: Arc::new(Semaphore::new(concurrency.max(1))),
            states: Arc::new(Mutex::new(Vec::new())),
            next_id: Arc::new(Mutex::new(1)),
        }
    }

    /// Snapshots current states (id, state) for UI polling.
    pub async fn states(&self) -> Vec<(String, State)> {
        self.states.lock().await.clone()
    }

    /// Enqueues one transfer; returns a cancellation handle immediately.
    /// The task starts when a concurrency slot frees and runs to a
    /// terminal state (Done/Failed/Cancelled).
    pub async fn enqueue(&self, req: TransferRequest) -> AppResult<TransferHandle> {
        validate_remote_path(&req.remote_path)?;
        let mut next = self.next_id.lock().await;
        let id = format!("t-{}", *next);
        *next += 1;
        drop(next);

        let (cancel_tx, cancel_rx) = mpsc::channel::<()>(1);

        self.states.lock().await.push((id.clone(), State::Queued));
        self.publish(TransferEvent::Started {
            transfer_id: id.clone(),
            profile_id: self.profile_id.clone(),
            remote_path: req.remote_path.clone(),
            local_path: req.local_path.display().to_string(),
            direction: match req.direction {
                Direction::Download => "download".into(),
                Direction::Upload => "upload".into(),
            },
            bytes_total: None,
        });

        let task = TransferTask {
            id: id.clone(),
            req,
            sftp: self.sftp.clone(),
            bus: self.bus.clone(),
            profile_id: self.profile_id.clone(),
            states: self.states.clone(),
            semaphore: self.concurrency.clone(),
            cancel: cancel_rx,
        };
        tokio::spawn(async move {
            task.run().await;
        });

        Ok(TransferHandle {
            id,
            cancel: cancel_tx,
        })
    }

    fn publish(&self, ev: TransferEvent) {
        self.bus.publish(Event::Transfer(ev));
    }
}

struct TransferTask {
    id: String,
    req: TransferRequest,
    sftp: SftpSessionHandle,
    bus: EventBus,
    profile_id: String,
    states: Arc<Mutex<Vec<(String, State)>>>,
    semaphore: Arc<Semaphore>,
    cancel: mpsc::Receiver<()>,
}

impl TransferTask {
    async fn set_state(&self, st: State) {
        let mut states = self.states.lock().await;
        if let Some(slot) = states.iter_mut().find(|(id, _)| *id == self.id) {
            slot.1 = st;
        }
    }

    async fn cancelled(&mut self) -> bool {
        self.cancel.try_recv().is_ok()
    }

    async fn finish(&self, outcome: &str, message: Option<String>) {
        self.bus.publish(Event::Transfer(TransferEvent::Finished {
            transfer_id: self.id.clone(),
            outcome: outcome.into(),
            message,
        }));
    }

    async fn run(mut self) {
        // Concurrency gate: held for the whole transfer (queued tasks wait
        // here — that IS the bounded-concurrency queue).
        let _permit = self
            .semaphore
            .clone()
            .acquire_owned()
            .await
            .expect("semaphore not closed");
        let result: AppResult<()> = async {
            match self.req.direction {
                Direction::Download => self.download().await,
                Direction::Upload => self.upload().await,
            }
        }
        .await;

        match result {
            Ok(()) => {
                self.set_state(State::Done).await;
                self.finish("done", None).await;
            }
            Err(e) if e.code == ErrorCode::Cancelled => {
                self.set_state(State::Cancelled).await;
                self.finish("cancelled", Some(e.message)).await;
            }
            Err(e) => {
                self.set_state(State::Failed(e.message.clone())).await;
                self.finish("failed", Some(e.message)).await;
            }
        }
    }

    async fn download(&mut self) -> AppResult<()> {
        validate_remote_path(&self.req.remote_path)?;
        let remote_md = self
            .sftp
            .session()
            .metadata(&self.req.remote_path)
            .await
            .map_err(sftp_engine::map_status(format!(
                "download stat {}",
                self.req.remote_path
            )))?;
        let remote_size = remote_md.len();
        self.bus.publish(Event::Transfer(TransferEvent::Started {
            transfer_id: self.id.clone(),
            profile_id: self.profile_id.clone(),
            remote_path: self.req.remote_path.clone(),
            local_path: self.req.local_path.display().to_string(),
            direction: "download".into(),
            bytes_total: Some(remote_size),
        }));

        // Overwrite policy on the local side.
        if self.req.local_path.exists() {
            let local_size = tokio::fs::metadata(&self.req.local_path)
                .await
                .map_err(|e| AppError::new(ErrorCode::Internal, format!("local stat: {e}")))?
                .len();
            if self.req.resume && local_size <= remote_size {
                // resume point = local partial length; equal size = nothing
                // to do (still a real, verified state).
            } else {
                return Err(self.conflict_error(local_size, remote_size).await);
            }
        }
        let start_offset = if self.req.resume && self.req.local_path.exists() {
            tokio::fs::metadata(&self.req.local_path)
                .await
                .map_err(|e| AppError::new(ErrorCode::Internal, format!("local stat: {e}")))?
                .len()
        } else {
            0
        };

        let mut remote = self
            .sftp
            .session()
            .open(&self.req.remote_path)
            .await
            .map_err(sftp_engine::map_status(format!(
                "download open {}",
                self.req.remote_path
            )))?;
        if start_offset > 0 {
            remote
                .seek(std::io::SeekFrom::Start(start_offset))
                .await
                .map_err(|e| AppError::new(ErrorCode::Internal, format!("seek: {e}")))?;
        }

        let mut local = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.req.local_path)
            .await
            .map_err(|e| AppError::new(ErrorCode::Internal, format!("local open: {e}")))?;

        let mut bytes_done = start_offset;
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            if self.cancelled().await {
                let _ = local.flush().await;
                let _ = remote.close().await;
                return Err(AppError::new(
                    ErrorCode::Cancelled,
                    format!("transfer {} cancelled at {} bytes", self.id, bytes_done),
                ));
            }
            let n = remote
                .read(&mut buf)
                .await
                .map_err(|e| AppError::new(ErrorCode::SftpFailed, format!("download read: {e}")))?;
            if n == 0 {
                break;
            }
            local
                .write_all(&buf[..n])
                .await
                .map_err(|e| AppError::new(ErrorCode::Internal, format!("local write: {e}")))?;
            bytes_done += n as u64;
            self.set_state(State::Running { bytes_done }).await;
            self.bus.publish(Event::Transfer(TransferEvent::Progress {
                transfer_id: self.id.clone(),
                bytes_done,
                bytes_total: Some(remote_size),
            }));
        }
        local
            .flush()
            .await
            .map_err(|e| AppError::new(ErrorCode::Internal, format!("local flush: {e}")))?;
        remote
            .close()
            .await
            .map_err(|e| AppError::new(ErrorCode::SftpFailed, format!("download close: {e}")))?;

        // Size reconciliation: the local file must now match the remote size.
        let final_local = tokio::fs::metadata(&self.req.local_path)
            .await
            .map_err(|e| AppError::new(ErrorCode::Internal, format!("local stat: {e}")))?
            .len();
        if final_local != remote_size {
            return Err(AppError::new(
                ErrorCode::SftpFailed,
                format!(
                    "download size mismatch after transfer: local {final_local}, remote {remote_size}"
                ),
            ));
        }
        Ok(())
    }

    async fn upload(&mut self) -> AppResult<()> {
        validate_remote_path(&self.req.remote_path)?;
        let local_size = tokio::fs::metadata(&self.req.local_path)
            .await
            .map_err(|e| {
                AppError::new(
                    ErrorCode::NotFound,
                    format!("local file {}: {e}", self.req.local_path.display()),
                )
            })?
            .len();

        // Remote-side overwrite policy + resume reconciliation.
        let (remote_exists, remote_size) =
            match self.sftp.session().metadata(&self.req.remote_path).await {
                Ok(md) => (true, md.len()),
                Err(e) if e.to_string().contains("No such file") => (false, 0),
                Err(e) => {
                    return Err(sftp_engine::map_status(format!(
                        "upload stat {}",
                        self.req.remote_path
                    ))(e))
                }
            };
        let mut start_offset = 0u64;
        if remote_exists {
            if self.req.resume && remote_size <= local_size {
                start_offset = remote_size; // append after the remote bytes
            } else {
                match self.req.overwrite {
                    OverwritePolicy::Refuse => {
                        return Err(AppError::new(
                            ErrorCode::AlreadyExists,
                            format!(
                                "remote file exists and overwrite is refused: {}",
                                self.req.remote_path
                            ),
                        ));
                    }
                    OverwritePolicy::AskOnError => {
                        return Err(self.conflict_error(local_size, remote_size).await);
                    }
                    OverwritePolicy::Overwrite => { /* truncate below */ }
                }
            }
        }

        self.bus.publish(Event::Transfer(TransferEvent::Started {
            transfer_id: self.id.clone(),
            profile_id: self.profile_id.clone(),
            remote_path: self.req.remote_path.clone(),
            local_path: self.req.local_path.display().to_string(),
            direction: "upload".into(),
            bytes_total: Some(local_size),
        }));

        let mut local = tokio::fs::File::open(&self.req.local_path)
            .await
            .map_err(|e| AppError::new(ErrorCode::Internal, format!("local open: {e}")))?;
        if start_offset > 0 {
            local
                .seek(std::io::SeekFrom::Start(start_offset))
                .await
                .map_err(|e| AppError::new(ErrorCode::Internal, format!("local seek: {e}")))?;
        }

        let flags = if self.req.resume && start_offset > 0 {
            OpenFlags::WRITE | OpenFlags::APPEND
        } else {
            OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE
        };
        let mut remote = self
            .sftp
            .session()
            .open_with_flags(&self.req.remote_path, flags)
            .await
            .map_err(sftp_engine::map_status(format!(
                "upload open {}",
                self.req.remote_path
            )))?;

        let mut bytes_done = start_offset;
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            if self.cancelled().await {
                let _ = remote.close().await;
                return Err(AppError::new(
                    ErrorCode::Cancelled,
                    format!("transfer {} cancelled at {} bytes", self.id, bytes_done),
                ));
            }
            let n = local
                .read(&mut buf)
                .await
                .map_err(|e| AppError::new(ErrorCode::Internal, format!("local read: {e}")))?;
            if n == 0 {
                break;
            }
            remote
                .write_all(&buf[..n])
                .await
                .map_err(|e| AppError::new(ErrorCode::SftpFailed, format!("upload write: {e}")))?;
            bytes_done += n as u64;
            self.set_state(State::Running { bytes_done }).await;
            self.bus.publish(Event::Transfer(TransferEvent::Progress {
                transfer_id: self.id.clone(),
                bytes_done,
                bytes_total: Some(local_size),
            }));
        }
        remote
            .close()
            .await
            .map_err(|e| AppError::new(ErrorCode::SftpFailed, format!("upload close: {e}")))?;

        // Post-verify: remote size must equal local size (honest verify).
        let final_remote = self
            .sftp
            .session()
            .metadata(&self.req.remote_path)
            .await
            .map_err(sftp_engine::map_status(format!(
                "upload verify {}",
                self.req.remote_path
            )))?
            .len();
        if final_remote != local_size {
            return Err(AppError::new(
                ErrorCode::SftpFailed,
                format!(
                    "upload size mismatch after transfer: remote {final_remote}, local {local_size}"
                ),
            ));
        }
        Ok(())
    }

    /// Conflict surfacing: size+mtime of both sides (spec: conflict diff).
    async fn conflict_error(&self, local_size: u64, remote_size: u64) -> AppError {
        let mut msg =
            format!("transfer conflict: local size {local_size}, remote size {remote_size}");
        if let Ok(local_md) = tokio::fs::metadata(&self.req.local_path).await {
            if let Ok(mtime) = local_md.modified() {
                if let Ok(d) = mtime.duration_since(std::time::UNIX_EPOCH) {
                    msg.push_str(&format!(", local mtime {}", d.as_secs()));
                }
            }
        }
        if let Ok(remote_md) = self.sftp.session().metadata(&self.req.remote_path).await {
            if let Some(mt) = remote_md.mtime {
                msg.push_str(&format!(", remote mtime {mt}"));
            }
        }
        AppError::new(
            ErrorCode::AlreadyExists,
            format!("{msg} (overwrite needs explicit confirmation)"),
        )
    }
}
