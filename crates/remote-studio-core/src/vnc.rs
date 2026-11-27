//! VNC service: dedicated runtime (D-019 pattern) managing `VncSession`s
//! over real transports. Bridge-facing sync API; every session:
//! - connects via the profile (host:port from `ConnectionProfile`, default
//!   port 5900 applied by profile), VNC-auth password from the vault secret;
//! - runs a background pump task (incremental update requests + event poll,
//!   frame/resize/cut-text counters on the bus-visible state);
//! - exposes framebuffer snapshots (RGBA), pointer/key/cut-text input, close.
//!
//! Every op is REAL protocol I/O — nothing simulated.

use crate::runtime::SharedRuntime;
use app_errors::{AppError, AppResult, ErrorCode};
use connection_manager::engine::{AttemptOutcome, ProtocolEngine};
use connection_manager::profile::{AuthConfig, ProtocolType};
use secrecy::ExposeSecret as _;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::runtime::{Handle as TokioHandle, Runtime as TokioRuntime};
use tokio::sync::Mutex as AsyncMutex;
use vnc_engine::{VncEvent, VncSession};

/// Transport-agnostic boxed stream (TCP now; WS/WSS via the same trait set).
pub trait ByteStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<S: AsyncRead + AsyncWrite + Unpin + Send> ByteStream for S {}
pub type OwnedStream = Box<dyn ByteStream>;

/// Pump-visible counters (bus-adjacent state the bridge can read).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PumpState {
    /// Frame updates composited since connect.
    pub frames: u64,
    /// Resizes observed (DesktopResize).
    pub resizes: u64,
    /// Server cut texts received.
    pub cut_texts: u64,
    /// True once the pump ended (EOF/protocol violation).
    pub ended: bool,
    /// Last terminal error message (user-safe), if any.
    pub last_error: Option<String>,
}

/// One live VNC session handle shared by pump task and sync ops.
pub struct LiveVncHandle {
    pub session_id: String,
    pub profile_id: String,
    pub conn_session_id: String,
    session: AsyncMutex<VncSession<OwnedStream>>,
    pub state: Mutex<PumpState>,
    pub width: Mutex<u16>,
    pub height: Mutex<u16>,
    bus: app_events::EventBus,
    /// Pump task abort handle (set right after spawn; close aborts it).
    pub pump: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl LiveVncHandle {
    /// Framebuffer snapshot (RGBA bytes, width, height) — real composited fb.
    pub fn frame(&self, h: &TokioHandle) -> AppResult<(Vec<u8>, u16, u16)> {
        h.block_on(async {
            let sess = self.session.lock().await;
            let (fb, w, hh) = sess.framebuffer();
            Ok((fb.to_vec(), w, hh))
        })
    }

    pub fn send_pointer(&self, h: &TokioHandle, button_mask: u8, x: u16, y: u16) -> AppResult<()> {
        h.block_on(async {
            let mut sess = self.session.lock().await;
            sess.send_pointer(button_mask, x, y).await
        })
    }

    pub fn send_key(&self, h: &TokioHandle, down: bool, keysym: u32) -> AppResult<()> {
        h.block_on(async {
            let mut sess = self.session.lock().await;
            sess.send_key(down, keysym).await
        })
    }

    pub fn send_cut_text(&self, h: &TokioHandle, text: &str) -> AppResult<()> {
        h.block_on(async {
            let mut sess = self.session.lock().await;
            sess.send_cut_text(text).await
        })
    }

    /// Requests one full (non-incremental) update now — used by vncFrame.
    pub fn request_full_update(&self, h: &TokioHandle) -> AppResult<()> {
        h.block_on(async {
            let mut sess = self.session.lock().await;
            sess.request_update(false).await
        })
    }
}

/// Real protocol engine dispatched by ConnectionManager for `vnc` profiles.
/// `attempt` performs the actual transport dial + VNC handshake and parks
/// the live handle for the service to claim (mirrors SshEngine parking).
pub struct VncEngine {
    pub(crate) service: Arc<VncService>,
}

#[async_trait::async_trait]
impl ProtocolEngine for VncEngine {
    fn protocol(&self) -> &'static str {
        "vnc"
    }

    async fn attempt(&self, profile_id: &str) -> AttemptOutcome {
        match self.service.engine_attempt(profile_id).await {
            Ok(()) => AttemptOutcome::Connected,
            Err(e) => {
                eprintln!(
                    "vnc engine attempt failed for {profile_id}: {:?} {}",
                    e.code, e.message
                );
                *self
                    .service
                    .last_attempt_error
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) =
                    Some(format!("{:?}: {}", e.code, e.message));
                AttemptOutcome::Failed(e.code)
            }
        }
    }
}

static VNC_SHARED: std::sync::Mutex<Option<Arc<VncService>>> = std::sync::Mutex::new(None);

pub fn set_shared_service(svc: Arc<VncService>) {
    *VNC_SHARED.lock().unwrap_or_else(|p| p.into_inner()) = Some(svc);
}

/// The singleton service built at Runtime::init (None before init).
pub fn shared_service() -> AppResult<Arc<VncService>> {
    VNC_SHARED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "vnc service not initialized"))
}

/// Manages VNC sessions over a dedicated 2-worker runtime.
pub struct VncService {
    rt: TokioRuntime,
    vncs: Arc<AsyncMutex<HashMap<String, Arc<LiveVncHandle>>>>,
    /// Handles parked by the engine attempt, keyed by profile id.
    pending: Arc<AsyncMutex<HashMap<String, Arc<LiveVncHandle>>>>,
    /// The app runtime scoped for the in-flight engine attempt.
    app_rt: Mutex<Option<SharedRuntime>>,
    /// Last engine-attempt error (diagnostics; set before returning Failed).
    pub last_attempt_error: Mutex<Option<String>>,
}

/// Sets `svc.app_rt` for the duration; clears on drop.
struct RuntimeScope<'a> {
    svc: &'a VncService,
}

impl<'a> RuntimeScope<'a> {
    fn acquire(svc: &'a VncService, runtime: SharedRuntime) -> Self {
        *svc.app_rt.lock().unwrap_or_else(|p| p.into_inner()) = Some(runtime);
        Self { svc }
    }
}

impl Drop for RuntimeScope<'_> {
    fn drop(&mut self) {
        *self.svc.app_rt.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

impl VncService {
    pub fn new() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("vnc service runtime"); // no fallback: env is wrong
        Self {
            rt,
            vncs: Arc::new(AsyncMutex::new(HashMap::new())),
            pending: Arc::new(AsyncMutex::new(HashMap::new())),
            app_rt: Mutex::new(None),
            last_attempt_error: Mutex::new(None),
        }
    }

    /// Runtime handle for blocking JNI threads.
    pub fn handle(&self) -> TokioHandle {
        self.rt.handle().clone()
    }

    /// Connects `profile_id`: real connection-manager lifecycle (the VncEngine
    /// attempt does the real TCP dial + VNC handshake with the vault password),
    /// then claims the parked handle and starts the pump.
    pub fn connect(&self, runtime: &SharedRuntime, profile_id: &str) -> AppResult<String> {
        // Scope the runtime for the engine attempt (set → run → clear) so
        // concurrent connects of different runtimes serialize cleanly.
        let guard = RuntimeScope::acquire(self, runtime.clone());
        let out = self.rt.block_on(self.connect_async(runtime, profile_id));
        drop(guard);
        out
    }

    async fn connect_async(&self, runtime: &SharedRuntime, profile_id: &str) -> AppResult<String> {
        let manager = runtime.manager();
        // Real lifecycle: registry entry + Connection events; the registered
        // VncEngine performs the actual dial+handshake inside `attempt`.
        let handle = manager.connect(profile_id).await?;
        let mut lh = self
            .pending
            .lock()
            .await
            .remove(profile_id)
            .ok_or_else(|| AppError::new(ErrorCode::Internal, "vnc engine parked no session"))?;
        let sid = format!("vnc-{}-{}", profile_id, handle.session_id);
        // Stamp the real registry session id (engine parked placeholders) while
        // we are the sole owner of the handle.
        {
            let lh_mut = Arc::get_mut(&mut lh)
                .ok_or_else(|| AppError::new(ErrorCode::Internal, "vnc handle shared"))?;
            lh_mut.conn_session_id = handle.session_id.clone();
            lh_mut.session_id = sid.clone();
        }
        {
            let mut live = self.vncs.lock().await;
            live.insert(sid.clone(), lh.clone());
        }
        // Background pump: incremental FBUR loop + event poll → state + bus.
        self.spawn_pump(lh);
        Ok(sid)
    }

    /// Engine attempt: validate profile, dial TCP, VNC handshake, park handle.
    async fn engine_attempt(&self, profile_id: &str) -> AppResult<()> {
        let runtime = self
            .app_rt
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or_else(|| AppError::new(ErrorCode::Internal, "vnc runtime not set"))?;
        let profile = runtime
            .profiles()
            .get(profile_id)?
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "profile not found"))?;
        if profile.protocol != ProtocolType::Vnc {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                format!("profile protocol is {:?}, not vnc", profile.protocol),
            ));
        }
        let host = profile.host.as_str().to_string();
        let addr = format!("{host}:{}", profile.port);
        let dial_timeout =
            std::time::Duration::from_millis(profile.timeouts.connect_ms.max(1) as u64);
        let stream = tcp_transport::connect(&addr, dial_timeout).await?;
        // VNC auth password: from the vault secret when configured.
        let password = match &profile.auth {
            AuthConfig::Password { secret_id } => {
                let secret = runtime.vault().retrieve(secret_id)?;
                Some(
                    String::from_utf8_lossy(secret.expose_secret())
                        .trim()
                        .to_string(),
                )
            }
            _ => None,
        };
        let session =
            VncSession::connect(Box::new(stream) as OwnedStream, password.as_deref(), None).await?;
        let (w, h) = (session.server_init().width, session.server_init().height);
        // Real registry session id from the manager flow is unknown here; the
        // service stamps the real one when it claims the parked handle.
        let sid = format!("pending-{profile_id}");
        let lh = Arc::new(LiveVncHandle {
            session_id: sid,
            profile_id: profile_id.to_string(),
            conn_session_id: String::new(),
            session: AsyncMutex::new(session),
            state: Mutex::new(PumpState::default()),
            width: Mutex::new(w),
            height: Mutex::new(h),
            bus: runtime.bus().clone(),
            pump: Mutex::new(None),
        });
        self.pending.lock().await.insert(profile_id.to_string(), lh);
        Ok(())
    }

    fn spawn_pump(&self, lh: Arc<LiveVncHandle>) {
        let pump: tokio::task::JoinHandle<()> = {
            let lh = lh.clone();
            self.rt.spawn(async move {
                loop {
                    let mut sess = lh.session.lock().await;
                    if sess.request_update(true).await.is_err() {
                        let mut st = lh.state.lock().unwrap();
                        st.ended = true;
                        st.last_error = Some("transport closed".into());
                        break;
                    }
                    match tokio::time::timeout(
                        std::time::Duration::from_secs(30),
                        sess.poll_event(),
                    )
                    .await
                    {
                        Ok(Ok(Some(VncEvent::FrameUpdate { dirty: _ }))) => {
                            lh.state.lock().unwrap().frames += 1;
                            drop(sess);
                        }
                        Ok(Ok(Some(VncEvent::ServerCutText(text)))) => {
                            lh.state.lock().unwrap().cut_texts += 1;
                            lh.bus.publish(app_events::events::Event::Session(
                                app_events::events::SessionEvent::StatusChanged {
                                    session_id: 0, // numeric id convention (registry)
                                    status: format!("cut-text {} bytes", text.len()),
                                },
                            ));
                            drop(sess);
                        }
                        Ok(Ok(Some(VncEvent::Resized { width, height }))) => {
                            *lh.width.lock().unwrap() = width;
                            *lh.height.lock().unwrap() = height;
                            lh.state.lock().unwrap().resizes += 1;
                            lh.bus.publish(app_events::events::Event::Session(
                                app_events::events::SessionEvent::StatusChanged {
                                    session_id: 0, // numeric id convention (registry)
                                    status: format!("resized {width}x{height}"),
                                },
                            ));
                            drop(sess);
                        }
                        Ok(Ok(None)) => {
                            drop(sess);
                        }
                        Ok(Err(e)) => {
                            let mut st = lh.state.lock().unwrap();
                            st.ended = true;
                            st.last_error = Some(e.message.clone());
                            break;
                        }
                        Err(_elapsed) => {
                            // Idle desktop, no update within 30s — keep looping.
                            drop(sess);
                        }
                    }
                    tokio::task::yield_now().await;
                }
            })
        };
        // Keep the abort handle with the live entry (close aborts it).
        *lh.pump.lock().unwrap_or_else(|p| p.into_inner()) = Some(pump);
    }

    fn lookup(&self, session_id: &str) -> AppResult<Arc<LiveVncHandle>> {
        self.rt
            .block_on(async { self.vncs.lock().await.get(session_id).cloned() })
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "no such vnc session"))
    }

    /// Framebuffer snapshot (real composited RGBA).
    pub fn frame(&self, session_id: &str) -> AppResult<(Vec<u8>, u16, u16)> {
        let h = self.lookup(session_id)?;
        h.frame(&self.rt.handle().clone())
    }

    pub fn pointer(&self, session_id: &str, mask: u8, x: u16, y: u16) -> AppResult<()> {
        let h = self.lookup(session_id)?;
        h.send_pointer(&self.rt.handle().clone(), mask, x, y)
    }

    pub fn key(&self, session_id: &str, down: bool, keysym: u32) -> AppResult<()> {
        let h = self.lookup(session_id)?;
        h.send_key(&self.rt.handle().clone(), down, keysym)
    }

    pub fn cut_text(&self, session_id: &str, text: &str) -> AppResult<()> {
        let h = self.lookup(session_id)?;
        h.send_cut_text(&self.rt.handle().clone(), text)
    }

    /// Pump counters for a session (frames/resizes/cut texts/ended).
    pub fn pump_state(&self, session_id: &str) -> AppResult<PumpState> {
        let h = self.lookup(session_id)?;
        let st = h.state.lock().unwrap_or_else(|p| p.into_inner()).clone();
        Ok(st)
    }

    /// Closes: aborts the pump, drops the session (EOF ends transport),
    /// publishes Ended on the bus, disconnects the lifecycle entry.
    pub fn close(&self, runtime: &SharedRuntime, session_id: &str) -> AppResult<()> {
        let h = self
            .rt
            .block_on(async { self.vncs.lock().await.remove(session_id) })
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "no such vnc session"))?;
        if let Some(pump) = h.pump.lock().unwrap_or_else(|p| p.into_inner()).take() {
            pump.abort();
        }
        let conn_sid = h.conn_session_id.clone();
        drop(h);
        // Numeric wire id convention: registry publishes 0 until P2 numeric ids
        // exist; keep the same convention here (string id lives in the registry).
        runtime.bus().publish(app_events::events::Event::Session(
            app_events::events::SessionEvent::Ended {
                session_id: 0,
                reason: "closed by user".into(),
            },
        ));
        runtime.manager().disconnect(&conn_sid)
    }

    /// Lists live session ids (real registry contents).
    pub fn list_blocking(&self) -> Vec<String> {
        self.rt
            .block_on(async { self.vncs.lock().await.keys().cloned().collect() })
    }
}

impl Default for VncService {
    fn default() -> Self {
        Self::new()
    }
}
