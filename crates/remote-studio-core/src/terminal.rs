//! Terminal service (P2-04): the Rust-side brain the bridge talks to.
//!
//! Owns a private multi-thread tokio runtime (the JNI thread is not async)
//! and drives the P2-03 `TerminalSession`s. Every call is honest: sessions
//! that died report it; nothing fakes a live terminal.

use app_errors::{AppError, AppResult, ErrorCode};
use connection_manager::ConnectionManager;
use ssh_engine::SshEngine;
use ssh_terminal::{TerminalCommand, TerminalEvent, TerminalSession};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::runtime::{Handle as TokioHandle, Runtime};
use tokio::sync::Mutex;

/// One live terminal (per session id) plus its event queue.
pub struct LiveTerminal {
    pub session: TerminalSession,
}

/// Snapshot returned to the bridge: real rendered state, no secrets.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ScreenSnapshot {
    pub session_id: String,
    pub cols: usize,
    pub rows: usize,
    /// Rendered plain-text lines (attributes dropped; trailing blanks trimmed).
    pub lines: Vec<String>,
    pub cursor_row: usize,
    pub cursor_col: usize,
    /// Scrollback line count currently retained by the renderer ring.
    pub scrollback_len: usize,
    /// Events observed since the last snapshot (bounded below).
    pub rendered_since_last: u64,
    pub closed: bool,
    /// Exit status of a non-interactive exec, once reported by the server.
    pub exit_code: Option<u32>,
}

/// Manages terminal sessions over the shared runtime.
pub struct TerminalService {
    rt: Arc<Runtime>,
    engine: Arc<SshEngine>,
    terminals: Arc<Mutex<HashMap<String, LiveTerminal>>>,
}

impl TerminalService {
    /// Builds the service over the engine registered in `Runtime::init`.
    pub fn new(engine: Arc<SshEngine>) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("terminal service runtime"); // no fallback: env is wrong
        Self {
            rt: Arc::new(rt),
            engine,
            terminals: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Runtime handle for the blocking JNI thread to drive this service.
    pub fn handle(&self) -> TokioHandle {
        self.rt.handle().clone()
    }

    /// Connects `profile_id` (real manager lifecycle), claims the parked
    /// SSH handle, opens a PTY session. Returns the terminal session id.
    ///
    /// Session defaults (settings `connections.*`) override the profile's
    /// `TimeoutConfig` only where an explicit value is stored.
    pub fn connect(
        &self,
        profile_id: &str,
        manager: &ConnectionManager,
        rt: &crate::runtime::Runtime,
    ) -> AppResult<String> {
        self.handle()
            .block_on(self.connect_async(profile_id, manager, rt))
    }

    async fn connect_async(
        &self,
        profile_id: &str,
        manager: &ConnectionManager,
        rt: &crate::runtime::Runtime,
    ) -> AppResult<String> {
        // M28: resolve session defaults over the profile's own timeouts,
        // arm the engine so the dial uses them, then open the PTY with the
        // same resolved value.
        let profile = rt
            .profiles()
            .get(profile_id)?
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, format!("profile {profile_id}")))?;
        let eff = settings_engine::session_defaults::effective_timeouts(
            rt.settings(),
            Some(profile_id),
            Some("ssh"),
            &profile.timeouts,
        )?;
        self.engine
            .arm_timeout_override(profile_id, eff.timeouts.clone());
        // Real connection flow: registry entry, lifecycle events, engine auth.
        let _handle = manager
            .connect(profile_id)
            .await
            .map_err(|e| AppError::new(e.code, format!("connect failed: {}", e.message)))?;
        // The engine parked the russh handle under the profile id.
        let ssh_handle = self
            .engine
            .take_session_for_profile(profile_id)
            .await
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::Internal,
                    "engine parked no session for profile (protocol mismatch?)",
                )
            })?;
        let session = TerminalSession::open(
            profile_id.to_string(),
            ssh_handle,
            ssh_terminal::PtySize::default(),
            &eff.timeouts,
        )
        .await?;
        let sid = session.session_id.clone();
        self.terminals
            .lock()
            .await
            .insert(sid.clone(), LiveTerminal { session });
        Ok(sid)
    }

    /// Sends raw UTF-8 input (keystrokes/paste) to the PTY.
    pub fn input(&self, session_id: &str, bytes: Vec<u8>) -> AppResult<()> {
        self.handle().block_on(async {
            let map = self.terminals.lock().await;
            let t = map.get(session_id).ok_or_else(|| {
                AppError::new(ErrorCode::NotFound, format!("no terminal '{session_id}'"))
            })?;
            t.session.send(TerminalCommand::Input(bytes)).await
        })
    }

    /// Resizes the PTY and the local grid.
    pub fn resize(&self, session_id: &str, cols: u32, rows: u32) -> AppResult<()> {
        self.handle().block_on(async {
            let map = self.terminals.lock().await;
            let t = map.get(session_id).ok_or_else(|| {
                AppError::new(ErrorCode::NotFound, format!("no terminal '{session_id}'"))
            })?;
            t.session
                .resize(ssh_terminal::PtySize {
                    cols,
                    rows,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .await
        })
    }

    /// Snapshot of the rendered screen + drained event counts.
    pub fn snapshot(&self, session_id: &str) -> AppResult<ScreenSnapshot> {
        self.handle().block_on(async {
            let mut map = self.terminals.lock().await;
            let t = map.get_mut(session_id).ok_or_else(|| {
                AppError::new(ErrorCode::NotFound, format!("no terminal '{session_id}'"))
            })?;
            // Drain available events (bounded; remainder next call).
            let mut rendered = 0u64;
            let mut closed = false;
            let mut exit_code = None;
            while let Ok(ev) = t.session.events.try_recv() {
                match ev {
                    TerminalEvent::Rendered => rendered += 1,
                    TerminalEvent::Closed => closed = true,
                    TerminalEvent::Exited { code } => exit_code = Some(code),
                }
                if rendered >= 1024 {
                    break;
                }
            }
            let s = t.session.screen.lock().await;
            Ok(ScreenSnapshot {
                session_id: session_id.to_string(),
                cols: s.cols,
                rows: s.rows,
                lines: s.text_lines(),
                cursor_row: s.cursor_row,
                cursor_col: s.cursor_col,
                scrollback_len: s.scrollback().len(),
                rendered_since_last: rendered,
                closed,
                exit_code,
            })
        })
    }

    /// Closes a terminal session (PTY eof + close).
    pub fn close(&self, session_id: &str) -> AppResult<()> {
        self.handle().block_on(async {
            let map = self.terminals.lock().await;
            let t = map.get(session_id).ok_or_else(|| {
                AppError::new(ErrorCode::NotFound, format!("no terminal '{session_id}'"))
            })?;
            t.session.send(TerminalCommand::Close).await
        })
    }

    /// Lists live terminal session ids.
    pub fn list(&self) -> Vec<String> {
        self.handle()
            .block_on(async { self.terminals.lock().await.keys().cloned().collect() })
    }

    /// Drops the session entry (after close); idempotent.
    pub fn remove(&self, session_id: &str) {
        self.handle().block_on(async {
            self.terminals.lock().await.remove(session_id);
        })
    }
}

#[cfg(test)]
mod timeout_resolution_tests {
    use connection_manager::profile::TimeoutConfig;
    use settings_engine::session_defaults::effective_timeouts;

    fn runtime() -> (tempfile::TempDir, crate::runtime::Runtime) {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = crate::runtime::Runtime::init(dir.path().to_str().unwrap()).expect("runtime");
        (dir, rt)
    }

    fn set_global(rt: &crate::runtime::Runtime, id: &str, v: i64) {
        rt.settings()
            .set(
                settings_engine::Scope::Global,
                settings_engine::ScopeKey::Profile(String::new()),
                id,
                &serde_json::json!({"t":"int","v":v}),
            )
            .expect("set global");
    }

    #[test]
    fn profile_timeouts_survive_when_no_settings_stored() {
        let (_dir, rt) = runtime();
        let base = TimeoutConfig {
            connect_ms: 4242,
            read_ms: 111,
            write_ms: 222,
            keepalive_interval_s: 333,
            handshake_ms: None,
        };
        let eff =
            effective_timeouts(rt.settings(), Some("p1"), Some("ssh"), &base).expect("effective");
        assert_eq!(eff.timeouts, base, "no stored rows = identity");
        assert_eq!(eff.handshake_ms, None);
    }

    #[test]
    fn global_connect_override_applies_to_dial_timeouts() {
        let (_dir, rt) = runtime();
        set_global(&rt, "connections.connect_timeout_ms", 5000);
        let base = TimeoutConfig {
            connect_ms: 4242,
            ..TimeoutConfig::default()
        };
        let eff =
            effective_timeouts(rt.settings(), Some("p1"), Some("ssh"), &base).expect("effective");
        assert_eq!(eff.timeouts.connect_ms, 5000, "global override wins");
        assert_eq!(eff.timeouts.write_ms, base.write_ms, "no knob for write");
    }
}
