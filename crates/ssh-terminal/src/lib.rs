//! ssh-terminal: PTY session engine over russh channels (P2-03).
//!
//! Takes a parked russh `Handle` from `SshEngine::take_session`, opens a
//! real session channel, requests a PTY, starts a shell, and pumps bytes
//! both ways: server output → `terminal_renderer::Screen`, user input →
//! channel data, resize → window-change requests. No simulated streams.

use app_errors::{AppError, AppResult, ErrorCode};
use bytes::Bytes as BytesBuf;
use connection_manager::profile::TimeoutConfig;
use russh::client::Handle;
use russh::ChannelMsg;
use ssh_engine::SshHandler;
use std::sync::Arc;
use terminal_renderer::{feed, Screen};
use tokio::sync::{mpsc, Mutex};

/// PTY geometry: character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    pub cols: u32,
    pub rows: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
}

impl Default for PtySize {
    fn default() -> Self {
        PtySize {
            cols: 80,
            rows: 24,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}

/// Commands the UI layer sends to a live terminal session.
#[derive(Debug)]
pub enum TerminalCommand {
    /// Raw UTF-8 bytes (keystrokes, paste) → PTY stdin.
    Input(Vec<u8>),
    /// Terminal was resized.
    Resize(PtySize),
    /// Close the PTY session.
    Close,
}

/// Events the terminal session produces for the UI layer.
#[derive(Debug)]
pub enum TerminalEvent {
    /// New output bytes were rendered into the screen (screen changed).
    Rendered,
    /// The remote side closed the channel.
    Closed,
    /// The remote command/shell exited with a status (sent before Close).
    Exited { code: u32 },
}

/// Session-channel startup: interactive PTY+shell vs one-shot exec.
/// A channel can run only one of these; requesting a shell first makes
/// the server silently ignore a later `exec` (verified against
/// OpenSSH 9.6 — the exec bytes land in the shell's stdin instead).
#[derive(Debug, Clone)]
pub enum Startup {
    /// PTY + interactive shell (normal terminal).
    Shell(PtySize),
    /// `exec` request without a PTY (no terminal, exit status reported).
    Exec(String),
}

/// Result of a raw exec: exit status (verbatim, never clamped) + the
/// collected stdout/stderr bytes. Used by parsers (monitor, automation) —
/// PTY-grid exec would wrap 80-col output and corrupt tabular data.
/// `truncated_*` is true when that stream hit `max_bytes` and further
/// bytes were dropped (a caller cannot infer this from the capped len).
pub struct ExecOutcome {
    pub code: Option<u32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub truncated_stdout: bool,
    pub truncated_stderr: bool,
}

/// Runs `command` over a fresh non-PTY session channel on the parked
/// `handle`, collecting stdout/stderr verbatim (bounded `max_bytes` each;
/// excess is dropped, the cap is surfaced by the caller when it matters).
/// Waits for the real `ExitStatus`; Eof can precede it on the wire
/// (OpenSSH order: data, EOF, EXIT_STATUS, CLOSE) so EOF does NOT end the
/// wait. The handle is only borrowed — the caller keeps it for reuse.
pub async fn exec_raw(
    handle: &mut Handle<SshHandler>,
    command: &str,
    max_bytes: usize,
) -> AppResult<ExecOutcome> {
    let mut channel = handle.channel_open_session().await.map_err(|e| {
        AppError::new(
            ErrorCode::ConnectFailed,
            format!("exec channel open failed: {e}"),
        )
    })?;
    channel
        .exec(false, command.as_bytes().to_vec())
        .await
        .map_err(|e| {
            AppError::new(
                ErrorCode::ConnectFailed,
                format!("exec request failed: {e}"),
            )
        })?;

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut code = None;
    let mut stdout_capped = false;
    let mut stderr_capped = false;
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Data { data }) => {
                if stdout.len() < max_bytes {
                    let take = (max_bytes - stdout.len()).min(data.len());
                    stdout.extend_from_slice(&data[..take]);
                    stdout_capped = take < data.len() || stdout.len() == max_bytes;
                } else {
                    stdout_capped = true;
                }
            }
            Some(ChannelMsg::ExtendedData { data, .. }) => {
                if stderr.len() < max_bytes {
                    let take = (max_bytes - stderr.len()).min(data.len());
                    stderr.extend_from_slice(&data[..take]);
                    stderr_capped = take < data.len() || stderr.len() == max_bytes;
                } else {
                    stderr_capped = true;
                }
            }
            Some(ChannelMsg::ExitStatus { exit_status }) => {
                code = Some(exit_status);
            }
            // EOF = no more data; the exit status may still follow.
            Some(ChannelMsg::Eof) => {}
            Some(ChannelMsg::Close) | None => break,
            _ => {}
        }
    }
    Ok(ExecOutcome {
        code,
        stdout,
        stderr,
        truncated_stdout: stdout_capped,
        truncated_stderr: stderr_capped,
    })
}

/// A live PTY terminal session bound to one SSH session id.
pub struct TerminalSession {
    pub session_id: String,
    pub screen: Arc<Mutex<Screen>>,
    cmd_tx: mpsc::Sender<TerminalCommand>,
    pub events: mpsc::Receiver<TerminalEvent>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl TerminalSession {
    /// Opens a PTY on the parked SSH session and starts the pump task.
    /// `handle` is consumed (moved out of the engine session map).
    pub async fn open(
        session_id: String,
        handle: Handle<SshHandler>,
        initial: PtySize,
        timeouts: &TimeoutConfig,
    ) -> AppResult<Self> {
        Self::start(session_id, handle, Startup::Shell(initial), timeouts).await
    }

    /// Opens a NON-PTY session channel and runs `command` (`exec` request,
    /// no shell, no terminal). Output still renders into the screen grid;
    /// completion arrives as `TerminalEvent::Exited` then `Closed`.
    /// `handle` is consumed (moved out of the engine session map).
    pub async fn open_exec(
        session_id: String,
        handle: Handle<SshHandler>,
        command: String,
        timeouts: &TimeoutConfig,
    ) -> AppResult<Self> {
        Self::start(session_id, handle, Startup::Exec(command), timeouts).await
    }

    async fn start(
        session_id: String,
        handle: Handle<SshHandler>,
        startup: Startup,
        timeouts: &TimeoutConfig,
    ) -> AppResult<Self> {
        let mut channel = handle.channel_open_session().await.map_err(|e| {
            AppError::new(
                ErrorCode::ConnectFailed,
                format!("channel open failed: {e}"),
            )
        })?;

        let read_ms = timeouts.read_ms.max(500) as u64;
        match &startup {
            Startup::Shell(sz) => {
                channel
                    .request_pty(
                        true,
                        "xterm-256color",
                        sz.cols,
                        sz.rows,
                        sz.pixel_width,
                        sz.pixel_height,
                        &[],
                    )
                    .await
                    .map_err(|e| {
                        AppError::new(ErrorCode::ConnectFailed, format!("pty request failed: {e}"))
                    })?;
                channel.request_shell(true).await.map_err(|e| {
                    AppError::new(
                        ErrorCode::ConnectFailed,
                        format!("shell request failed: {e}"),
                    )
                })?;
            }
            Startup::Exec(command) => {
                channel
                    .exec(true, command.clone().into_bytes())
                    .await
                    .map_err(|e| {
                        AppError::new(
                            ErrorCode::ConnectFailed,
                            format!("exec request failed: {e}"),
                        )
                    })?;
            }
        }

        let (cmd_tx, mut cmd_rx) = mpsc::channel::<TerminalCommand>(64);
        let (event_tx, events) = mpsc::channel::<TerminalEvent>(64);
        let size = match &startup {
            Startup::Shell(sz) => *sz,
            Startup::Exec(_) => PtySize::default(),
        };
        let screen = Arc::new(Mutex::new(Screen::new(
            size.cols as usize,
            size.rows as usize,
        )));
        let screen_for_task = screen.clone();

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(TerminalCommand::Input(bytes)) => {
                                if channel.data_bytes(BytesBuf::from(bytes)).await.is_err() {
                                    let _ = event_tx.send(TerminalEvent::Closed).await;
                                    break;
                                }
                            }
                            Some(TerminalCommand::Resize(size)) => {
                                if channel
                                    .window_change(
                                        size.cols,
                                        size.rows,
                                        size.pixel_width,
                                        size.pixel_height,
                                    )
                                    .await
                                    .is_err()
                                {
                                    let _ = event_tx.send(TerminalEvent::Closed).await;
                                    break;
                                }
                            }
                            Some(TerminalCommand::Close) | None => {
                                let _ = channel.eof().await;
                                let _ = channel.close().await;
                                break;
                            }
                        }
                    }
                    msg = channel.wait() => {
                        match msg {
                            Some(ChannelMsg::Data { data }) => {
                                // Render into the real screen state machine.
                                {
                                    let mut s = screen_for_task.lock().await;
                                    feed(&mut s, &data);
                                }
                                let _ = event_tx.send(TerminalEvent::Rendered).await;
                            }
                            Some(ChannelMsg::ExtendedData { data, .. }) => {
                                {
                                    let mut s = screen_for_task.lock().await;
                                    feed(&mut s, &data);
                                }
                                let _ = event_tx.send(TerminalEvent::Rendered).await;
                            }
                            Some(ChannelMsg::ExitStatus { exit_status }) => {
                                let _ = event_tx
                                    .send(TerminalEvent::Exited { code: exit_status })
                                    .await;
                            }
                            // Eof can precede ExitStatus on the wire
                            // (OpenSSH order: WINDOW_ADJUST, data, EOF,
                            // EXIT_STATUS, CLOSE) — closing the pump on Eof
                            // would lose the exit status. Keep draining
                            // until Close/None; EOF just means no more data.
                            Some(ChannelMsg::Eof) => {}
                            Some(ChannelMsg::Close) | None => {
                                let _ = event_tx.send(TerminalEvent::Closed).await;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
            let _ = read_ms; // inactivity is handled by the engine's client config
        });

        Ok(TerminalSession {
            session_id,
            screen,
            cmd_tx,
            events,
            task: Mutex::new(Some(task)),
        })
    }

    /// Sends a command to the pump task.
    pub async fn send(&self, cmd: TerminalCommand) -> AppResult<()> {
        self.cmd_tx
            .send(cmd)
            .await
            .map_err(|_| AppError::new(ErrorCode::ConnectFailed, "terminal session closed"))
    }

    /// Takes a rendered plain-text snapshot (attributes dropped).
    pub async fn text(&self) -> Vec<String> {
        self.screen.lock().await.text_lines()
    }

    /// Local resize: updates the renderer grid and tells the server.
    pub async fn resize(&self, size: PtySize) -> AppResult<()> {
        {
            let mut s = self.screen.lock().await;
            s.resize(size.cols as usize, size.rows as usize);
        }
        self.send(TerminalCommand::Resize(size)).await
    }

    /// Waits for the pump task to finish (after Close or remote close).
    pub async fn join(&self) {
        if let Some(t) = self.task.lock().await.take() {
            let _ = t.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real end-to-end over the sshd fixture: open PTY, receive the shell
    /// banner/prompt output through the renderer, echo text via the PTY.
    /// Uses `SshdFixture` (real sshd, D-011) like the ssh-engine tests.
    #[tokio::test]
    async fn pty_session_renders_remote_output() {
        let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
        let dir = tempfile::tempdir().unwrap();
        let db = app_db::Db::open(dir.path().join("ws.db")).unwrap();
        let vault = std::sync::Arc::new(credential_vault::Vault::new(
            db.clone(),
            app_events::EventBus::new(),
        ));
        let provider = credential_vault::provider::PassphraseKeyProvider::new(
            secrecy::SecretString::from("pty-test-passphrase"),
        )
        .unwrap();
        vault.create(&provider).unwrap();
        std::mem::forget(dir);

        // Connect + authenticate with password through the engine.
        use connection_manager::profile::{
            AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
            TransportConfig,
        };
        let secret_id = vault
            .store("password", "pty", sshd.password.as_bytes())
            .unwrap();
        let profile = ConnectionProfile::new(
            "p-pty".into(),
            "pty target".into(),
            HostSpec::parse("127.0.0.1").unwrap(),
            sshd.port,
            ProtocolType::Ssh,
            sshd.user.to_string(),
            AuthConfig::Password {
                secret_id: secret_id.clone(),
            },
            TransportConfig::Tcp,
            SecurityConfig::default(),
            TimeoutConfig::default(),
        )
        .unwrap();
        connection_manager::profile_store::ProfileStore::new(db.clone())
            .save(&profile)
            .unwrap();

        let engine = ssh_engine::SshEngine::new(db.clone(), vault);
        use connection_manager::engine::{AttemptOutcome, ProtocolEngine};
        // Explicit-confirm TOFU (P2-05): first attempt pends on the host key;
        // confirm the recorded row, then reconnect for the parked handle.
        assert_eq!(
            engine.attempt("p-pty").await,
            AttemptOutcome::Failed(app_errors::ErrorCode::HostKeyRejected)
        );
        {
            use app_db::repo::WithDb;
            let repo = app_db::repo::known_hosts::KnownHostsRepo::new(db.clone());
            let now_ms = 1_700_000_000_000i64;
            for row in repo.list().unwrap() {
                repo.confirm(&row.host, row.port, &row.key_type, now_ms)
                    .unwrap();
            }
        }
        assert_eq!(engine.attempt("p-pty").await, AttemptOutcome::Connected);
        let sessions = engine.session_ids().await;
        assert_eq!(sessions.len(), 1);
        let handle = engine
            .take_session(&sessions[0])
            .await
            .expect("parked session handle");

        // Open a real PTY session.
        let mut session = TerminalSession::open(
            sessions[0].clone(),
            handle,
            PtySize::default(),
            &TimeoutConfig::default(),
        )
        .await
        .unwrap();

        // The remote shell prints a prompt/banner — wait for real output.
        let mut saw_output = false;
        for _ in 0..50 {
            if session.events.try_recv().is_ok() {
                saw_output = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(saw_output, "PTY must deliver remote output within 5s");

        // Echo round-trip: send a real command through the PTY.
        session
            .send(TerminalCommand::Input(b"echo rs-pty-$((2+3))\r".to_vec()))
            .await
            .unwrap();
        let mut matched = false;
        for _ in 0..50 {
            let text = session.text().await.join("\n");
            if text.contains("rs-pty-5") {
                matched = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(matched, "PTY echo must render the command result");
        session.send(TerminalCommand::Close).await.unwrap();
        session.join().await;
    }

    #[tokio::test]
    async fn resize_updates_remote_window() {
        // Exercises the window_change path; success = no error.
        let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
        let dir = tempfile::tempdir().unwrap();
        let db = app_db::Db::open(dir.path().join("ws.db")).unwrap();
        let vault = std::sync::Arc::new(credential_vault::Vault::new(
            db.clone(),
            app_events::EventBus::new(),
        ));
        let provider = credential_vault::provider::PassphraseKeyProvider::new(
            secrecy::SecretString::from("pty-resize-pass"),
        )
        .unwrap();
        vault.create(&provider).unwrap();
        std::mem::forget(dir);

        use connection_manager::profile::{
            AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
            TransportConfig,
        };
        let secret_id = vault
            .store("password", "pty-resize", sshd.password.as_bytes())
            .unwrap();
        let profile = ConnectionProfile::new(
            "p-pty-rs".into(),
            "pty resize".into(),
            HostSpec::parse("127.0.0.1").unwrap(),
            sshd.port,
            ProtocolType::Ssh,
            sshd.user.to_string(),
            AuthConfig::Password { secret_id },
            TransportConfig::Tcp,
            SecurityConfig::default(),
            TimeoutConfig::default(),
        )
        .unwrap();
        connection_manager::profile_store::ProfileStore::new(db.clone())
            .save(&profile)
            .unwrap();

        let engine = ssh_engine::SshEngine::new(db.clone(), vault);
        use connection_manager::engine::{AttemptOutcome, ProtocolEngine};
        // Explicit-confirm TOFU (P2-05): pend, confirm, reconnect.
        assert_eq!(
            engine.attempt("p-pty-rs").await,
            AttemptOutcome::Failed(app_errors::ErrorCode::HostKeyRejected)
        );
        {
            use app_db::repo::WithDb;
            let repo = app_db::repo::known_hosts::KnownHostsRepo::new(db.clone());
            let now_ms = 1_700_000_000_000i64;
            for row in repo.list().unwrap() {
                repo.confirm(&row.host, row.port, &row.key_type, now_ms)
                    .unwrap();
            }
        }
        assert_eq!(engine.attempt("p-pty-rs").await, AttemptOutcome::Connected);
        let sessions = engine.session_ids().await;
        let handle = engine.take_session(&sessions[0]).await.unwrap();
        let session = TerminalSession::open(
            sessions[0].clone(),
            handle,
            PtySize::default(),
            &TimeoutConfig::default(),
        )
        .await
        .unwrap();
        session
            .send(TerminalCommand::Resize(PtySize {
                cols: 120,
                rows: 40,
                pixel_width: 0,
                pixel_height: 0,
            }))
            .await
            .unwrap();
        session.send(TerminalCommand::Close).await.unwrap();
        session.join().await;
    }

    /// Shared exec-test scaffolding: fixture + vault + confirmed-TOFU
    /// password profile + parked engine handle. Returns the fixture and the
    /// parked handle keyed under `profile_id`.
    async fn parked_handle_for(
        profile_id: &str,
        vault_tag: &str,
    ) -> (ssh_engine::SshdFixture, Handle<SshHandler>) {
        let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
        let dir = tempfile::tempdir().unwrap();
        let db = app_db::Db::open(dir.path().join("ws.db")).unwrap();
        let vault = std::sync::Arc::new(credential_vault::Vault::new(
            db.clone(),
            app_events::EventBus::new(),
        ));
        let provider = credential_vault::provider::PassphraseKeyProvider::new(
            secrecy::SecretString::from(format!("{vault_tag}-passphrase")),
        )
        .unwrap();
        vault.create(&provider).unwrap();
        std::mem::forget(dir);

        use connection_manager::profile::{
            AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
            TransportConfig,
        };
        let secret_id = vault
            .store("password", vault_tag, sshd.password.as_bytes())
            .unwrap();
        let profile = ConnectionProfile::new(
            profile_id.to_string(),
            "exec target".into(),
            HostSpec::parse("127.0.0.1").unwrap(),
            sshd.port,
            ProtocolType::Ssh,
            sshd.user.to_string(),
            AuthConfig::Password {
                secret_id: secret_id.clone(),
            },
            TransportConfig::Tcp,
            SecurityConfig::default(),
            TimeoutConfig::default(),
        )
        .unwrap();
        connection_manager::profile_store::ProfileStore::new(db.clone())
            .save(&profile)
            .unwrap();

        let engine = ssh_engine::SshEngine::new(db.clone(), vault);
        use connection_manager::engine::{AttemptOutcome, ProtocolEngine};
        // Explicit-confirm TOFU (P2-05): pend, confirm, reconnect.
        assert_eq!(
            engine.attempt(profile_id).await,
            AttemptOutcome::Failed(app_errors::ErrorCode::HostKeyRejected)
        );
        {
            use app_db::repo::WithDb;
            let repo = app_db::repo::known_hosts::KnownHostsRepo::new(db.clone());
            let now_ms = 1_700_000_000_000i64;
            for row in repo.list().unwrap() {
                repo.confirm(&row.host, row.port, &row.key_type, now_ms)
                    .unwrap();
            }
        }
        assert_eq!(engine.attempt(profile_id).await, AttemptOutcome::Connected);
        let sessions = engine.session_ids().await;
        let handle = engine
            .take_session(&sessions[0])
            .await
            .expect("parked session handle");
        (sshd, handle)
    }

    /// Exec over a real session channel: stdout renders into the screen and
    /// the real exit status arrives as `TerminalEvent::Exited`.
    #[tokio::test]
    async fn exec_session_reports_exit_status_and_output() {
        let (_sshd, handle) = parked_handle_for("p-exec", "exec").await;
        let mut session = TerminalSession::open_exec(
            "p-exec".into(),
            handle,
            "echo rs-exec-$((6*7))".into(),
            &TimeoutConfig::default(),
        )
        .await
        .unwrap();

        // Real exit code of the remote command: `echo` exits 0 (the 42 is
        // its stdout, checked below); `exit 7` in the sibling test covers
        // non-zero propagation.
        let mut exit_code: Option<u32> = None;
        for _ in 0..50 {
            match session.events.try_recv() {
                Ok(TerminalEvent::Exited { code }) => {
                    exit_code = Some(code);
                    break;
                }
                Ok(_) => {}
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            }
        }
        assert_eq!(exit_code, Some(0), "remote exit status must arrive");

        // stdout actually rendered into the screen grid.
        let mut matched = false;
        for _ in 0..50 {
            if session.text().await.join("\n").contains("rs-exec-42") {
                matched = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(matched, "exec stdout must render into the screen");

        // The channel closes after the command finishes (Eof/Close → Closed).
        let mut closed = false;
        for _ in 0..50 {
            match session.events.try_recv() {
                Ok(TerminalEvent::Closed) => {
                    closed = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            }
        }
        assert!(closed, "exec channel must close after the command ends");
        session.join().await;
    }

    /// Non-zero exit codes propagate verbatim (no clamping, no faking).
    #[tokio::test]
    async fn exec_session_propagates_nonzero_exit_code() {
        let (_sshd, handle) = parked_handle_for("p-exec-nz", "exec-nz").await;
        let mut session = TerminalSession::open_exec(
            "p-exec-nz".into(),
            handle,
            "exit 7".into(),
            &TimeoutConfig::default(),
        )
        .await
        .unwrap();

        let mut exit_code: Option<u32> = None;
        for _ in 0..50 {
            match session.events.try_recv() {
                Ok(TerminalEvent::Exited { code }) => {
                    exit_code = Some(code);
                    break;
                }
                Ok(_) => {}
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            }
        }
        assert_eq!(exit_code, Some(7));
        session.join().await;
    }

    #[test]
    fn pty_size_default_is_80x24() {
        let s = PtySize::default();
        assert_eq!((s.cols, s.rows), (80, 24));
    }
}
