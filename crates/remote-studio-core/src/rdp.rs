//! RDP service: dedicated runtime (D-019 pattern) managing real `SessionStage`
//! RDP sessions. Bridge-facing sync API; every session:
//! - connects through the connection-manager lifecycle (`RdpEngine` attempt:
//!   real TCP dial → X.224 → TLS under the profile policy → CredSSP NLA),
//!   then parks the live `RdpConnected` for this service to claim;
//! - runs the session pump (fast-path/slow-path frames → compositor, and the
//!   response frames back over the TLS stream);
//! - exposes framebuffer snapshots (RGBA), keycode/pointer/Unicode input,
//!   close.
//!
//! Every op is REAL protocol I/O — nothing simulated (rdp-spec: no fake RDP
//! servers in tests; the Windows host is a recorded blocker for live e2e).

use crate::runtime::SharedRuntime;
use app_db::repo::known_hosts::KnownHostRow;
use app_db::repo::WithDb;
use app_errors::{AppError, AppResult, ErrorCode};
use connection_manager::engine::{AttemptOutcome, ProtocolEngine};
use connection_manager::profile::{HostKeyPolicy, ProtocolType};
use rdp_engine::session::RdpConnected;
use rdp_engine::tls::tofu::{Recorded, TofuStore};
use rdp_engine::tls::TlsPolicy;
use rdp_engine::{rdp_connect, ClipTextHandle, ConnectorConfig, SessionStage};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::runtime::{Handle as TokioHandle, Runtime as TokioRuntime};
use tokio::sync::Mutex as AsyncMutex;

/// known_hosts key_type for RDP TLS SPKI SHA-256 fingerprints.
pub const RDP_KEY_TYPE: &str = "rdp-tls-spki";

/// P5-04 pump step: after processing an inbound frame, drain pending
/// CLIPRDR backend requests into extra wire frames (synthetic first copy,
/// FormatDataResponse). Clipboard encode failures degrade to a log note —
/// the session's own response frames are always preserved, never dropped.
async fn self_clipboard_drain(
    stage: &AsyncMutex<SessionStage>,
    responses: Vec<Vec<u8>>,
) -> Vec<Vec<u8>> {
    let mut stage = stage.lock().await;
    let Some(clip) = stage.clip_state() else {
        return responses;
    };
    match stage.clipboard_drain(&clip) {
        Ok(extra) if extra.is_empty() => responses,
        Ok(extra) => {
            let mut all = responses;
            all.extend(extra);
            all
        }
        Err(e) => {
            tracing::warn!("clipboard drain failed: {}", e.message);
            responses
        }
    }
}

/// Trust-store backed by the app known-hosts repo (`KnownHostsRepo`, same
/// store SSH uses — distinct key type, no silent bypass).
pub struct RdpTofuStore {
    repo: app_db::repo::known_hosts::KnownHostsRepo,
}

impl RdpTofuStore {
    pub fn new(db: app_db::Db) -> Self {
        Self {
            repo: <app_db::repo::known_hosts::KnownHostsRepo as WithDb>::new(db),
        }
    }

    /// Records the SPKI SHA-256 hex as UNCONFIRMED first sighting (the
    /// explicit-confirm flow is the accept mechanism, SSH parity).
    pub fn record_first_sighting(
        &self,
        host: &str,
        port: u16,
        spki_sha256_hex: &str,
    ) -> AppResult<()> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        self.repo.record(&KnownHostRow {
            id: None,
            host: host.to_string(),
            port,
            key_type: RDP_KEY_TYPE.to_string(),
            fingerprint: spki_sha256_hex.to_string(),
            public_key_blob: Vec::new(),
            first_seen_at: now_ms,
            confirmed_at: None,
        })
    }
}

impl TofuStore for RdpTofuStore {
    fn lookup(&self, host: &str) -> AppResult<Option<Recorded>> {
        // The engine hands us the host without a port; resolve across ALL
        // known RDP entries for this host (any port — connecting on a custom
        // port must still find the confirmed sighting).
        let row = self
            .repo
            .list()?
            .into_iter()
            .find(|r| r.host == host && r.key_type == RDP_KEY_TYPE);
        Ok(row.map(|row| Recorded {
            spki_sha256_hex: row.fingerprint,
            confirmed: row.confirmed_at.is_some(),
        }))
    }
}

/// Resolves the profile's security config into the engine TLS policy.
fn tls_policy_for(profile: &connection_manager::profile::ConnectionProfile) -> TlsPolicy {
    match profile.security.host_key_policy {
        HostKeyPolicy::Tofu => TlsPolicy::Tofu,
        HostKeyPolicy::Strict => match &profile.security.pinned_fingerprint {
            Some(pin) => TlsPolicy::Strict {
                spki_sha256_hex: pin.clone(),
            },
            // Strict without a pin would reject everything; tofu is the
            // honest fallback for a misconfigured profile.
            None => TlsPolicy::Tofu,
        },
    }
}

/// Pump-visible counters (bus-adjacent state the bridge can read).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RdpPumpState {
    /// Fast-path/slow-path frames processed.
    pub frames: u64,
    /// Response frames written back to the server (input echoes etc.).
    pub responses: u64,
    /// True once the pump ended (EOF/protocol error).
    pub ended: bool,
    /// Last terminal error message (user-safe), if any.
    pub last_error: Option<String>,
}

/// One live RDP session handle shared by pump task and sync ops.
pub struct LiveRdpHandle {
    pub session_id: String,
    pub profile_id: String,
    pub conn_session_id: String,
    /// Service runtime handle (blocking JNI threads block_on through it).
    pub rt: TokioHandle,
    /// Compositor + input database (the session's protocol state).
    pub stage: AsyncMutex<SessionStage>,
    /// TLS framed stream to the server (write responses, read frames).
    pub framed: AsyncMutex<rdp_engine::TlsFramed>,
    pub state: Mutex<RdpPumpState>,
    /// SPKI SHA-256 hex of the server cert (trust UI / audit).
    pub spki_sha256_hex: String,
    /// Pump task abort handle (set right after spawn; close aborts it).
    pub pump: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Clipboard state bridge (None when the session opted out / pre-P5-04
    /// call sites constructing the handle directly in tests).
    pub clip: Option<ClipTextHandle>,
}

impl LiveRdpHandle {
    /// Framebuffer snapshot (RGBA bytes, width, height) — real composited fb.
    pub fn frame(&self, h: &TokioHandle) -> AppResult<(Vec<u8>, u16, u16)> {
        h.block_on(async {
            let stage = self.stage.lock().await;
            Ok((
                stage.frame_rgba().to_vec(),
                stage.frame_size().0,
                stage.frame_size().1,
            ))
        })
    }
}

/// Real protocol engine dispatched by ConnectionManager for `rdp` profiles.
pub struct RdpEngine {
    pub(crate) service: Arc<RdpService>,
}

#[async_trait::async_trait]
impl ProtocolEngine for RdpEngine {
    fn protocol(&self) -> &'static str {
        "rdp"
    }

    async fn attempt(&self, profile_id: &str) -> AttemptOutcome {
        match self.service.engine_attempt(profile_id).await {
            Ok(()) => AttemptOutcome::Connected,
            Err(e) => {
                eprintln!(
                    "rdp engine attempt failed for {profile_id}: {:?} {}",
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

static RDP_SHARED: std::sync::Mutex<Option<Arc<RdpService>>> = std::sync::Mutex::new(None);

pub fn set_shared_rdp_service(svc: Arc<RdpService>) {
    *RDP_SHARED.lock().unwrap_or_else(|p| p.into_inner()) = Some(svc);
}

/// The singleton service built at Runtime::init (bridge-only; tests use
/// `Runtime::rdp_service()` — D-029 lesson).
pub fn shared_rdp_service() -> AppResult<Arc<RdpService>> {
    RDP_SHARED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "rdp service not initialized"))
}

/// Manages RDP sessions over a dedicated 2-worker runtime.
pub struct RdpService {
    rt: TokioRuntime,
    rdps: Arc<AsyncMutex<HashMap<String, Arc<LiveRdpHandle>>>>,
    /// Handles parked by the engine attempt, keyed by profile id.
    pending: Arc<AsyncMutex<HashMap<String, Arc<LiveRdpHandle>>>>,
    /// The app runtime scoped for the in-flight engine attempt.
    app_rt: Mutex<Option<SharedRuntime>>,
    /// Last engine-attempt error (diagnostics; set before returning Failed).
    pub last_attempt_error: Mutex<Option<String>>,
}

/// Sets `svc.app_rt` for the duration; clears on drop.
struct RuntimeScope<'a> {
    svc: &'a RdpService,
}

impl<'a> RuntimeScope<'a> {
    fn acquire(svc: &'a RdpService, runtime: SharedRuntime) -> Self {
        *svc.app_rt.lock().unwrap_or_else(|p| p.into_inner()) = Some(runtime);
        Self { svc }
    }
}

impl Drop for RuntimeScope<'_> {
    fn drop(&mut self) {
        *self.svc.app_rt.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

impl RdpService {
    pub fn new() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("rdp service runtime"); // no fallback: env is wrong
        Self {
            rt,
            rdps: Arc::new(AsyncMutex::new(HashMap::new())),
            pending: Arc::new(AsyncMutex::new(HashMap::new())),
            app_rt: Mutex::new(None),
            last_attempt_error: Mutex::new(None),
        }
    }

    /// Runtime handle for blocking JNI threads.
    pub fn handle(&self) -> TokioHandle {
        self.rt.handle().clone()
    }

    /// Connects `profile_id`: real connection-manager lifecycle (the
    /// RdpEngine attempt does the real dial + X.224 + TLS + CredSSP), then
    /// claims the parked handle and starts the pump.
    pub fn connect(&self, runtime: &SharedRuntime, profile_id: &str) -> AppResult<String> {
        let guard = RuntimeScope::acquire(self, runtime.clone());
        let out = self.rt.block_on(self.connect_async(runtime, profile_id));
        drop(guard);
        out
    }

    async fn connect_async(&self, runtime: &SharedRuntime, profile_id: &str) -> AppResult<String> {
        let manager = runtime.manager();
        let handle = manager.connect(profile_id).await?;
        let mut lh = self
            .pending
            .lock()
            .await
            .remove(profile_id)
            .ok_or_else(|| AppError::new(ErrorCode::Internal, "rdp engine parked no session"))?;
        let sid = format!("rdp-{}-{}", profile_id, handle.session_id);
        {
            let lh_mut = Arc::get_mut(&mut lh)
                .ok_or_else(|| AppError::new(ErrorCode::Internal, "rdp handle shared"))?;
            lh_mut.conn_session_id = handle.session_id.clone();
            lh_mut.session_id = sid.clone();
        }
        {
            let mut live = self.rdps.lock().await;
            live.insert(sid.clone(), lh.clone());
        }
        self.spawn_pump(lh);
        Ok(sid)
    }

    /// Engine attempt: validate profile, build config from the vault, run the
    /// real connect sequence, park the live handle.
    async fn engine_attempt(&self, profile_id: &str) -> AppResult<()> {
        let runtime = self
            .app_rt
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or_else(|| AppError::new(ErrorCode::Internal, "rdp runtime not set"))?;
        let profile = runtime
            .profiles()
            .get(profile_id)?
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "profile not found"))?;
        if profile.protocol != ProtocolType::Rdp {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                format!("profile protocol is {:?}, not rdp", profile.protocol),
            ));
        }
        let host = profile.host.as_str().to_string();
        let addr = format!("{host}:{}", profile.port);
        let mut cfg = ConnectorConfig::from_profile(&profile, runtime.vault())?;
        // P5-04: opt-in clipboard text exchange — one handle shared by the
        // engine backend (pump task) and core ops (JNI threads).
        let clip = ClipTextHandle::new();
        cfg.cliprdr = Some(clip.clone());
        let policy = tls_policy_for(&profile);
        let dial_timeout =
            std::time::Duration::from_millis(profile.timeouts.connect_ms.max(1) as u64);
        let port = profile.port;
        let store = RdpTofuStore::new(runtime.db().clone());
        // SSH-parity explicit confirm: a `trust-pending: … fingerprint {hex}`
        // rejection records the sighting UNCONFIRMED (parse the presented
        // hex out of the typed error) so the UI can confirm it afterwards.
        async fn run_connect(
            addr: &str,
            dial_timeout: std::time::Duration,
            cfg: &ConnectorConfig,
            policy: &TlsPolicy,
            host: &str,
            store: &dyn TofuStore,
        ) -> AppResult<RdpConnected> {
            let stream = tcp_transport::connect(addr, dial_timeout).await?;
            rdp_connect(stream, cfg, policy, store, host).await
        }
        let connected = match run_connect(&addr, dial_timeout, &cfg, &policy, &host, &store).await {
            Ok(c) => c,
            // Engine maps TLS trust failures to HostKeyRejected with
            // "rdp: trust-pending: … fingerprint {hex}" (tls.rs). Record the
            // sighting UNCONFIRMED so the UI explicit-confirm flow can trust
            // it afterwards (SSH parity, ssh-spec §3).
            Err(e) if e.code == ErrorCode::HostKeyRejected => {
                const MARKER: &str = "certificate fingerprint ";
                if let Some(idx) = e.message.rfind(MARKER) {
                    let hex = e.message[idx + MARKER.len()..]
                        .trim()
                        .trim_start_matches("SHA256:")
                        .to_string();
                    if !hex.is_empty() {
                        store.record_first_sighting(&host, port, &hex)?;
                    }
                }
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        let sid = format!("pending-{profile_id}");
        let lh = Arc::new(LiveRdpHandle {
            session_id: sid,
            profile_id: profile_id.to_string(),
            conn_session_id: String::new(),
            rt: self.rt.handle().clone(),
            stage: AsyncMutex::new(SessionStage::new_with_clip(
                connected.result,
                Some(clip.state.clone()),
            )),
            framed: AsyncMutex::new(connected.framed),
            state: Mutex::new(RdpPumpState::default()),
            spki_sha256_hex: connected.spki_sha256_hex,
            pump: Mutex::new(None),
            clip: Some(clip),
        });
        self.pending.lock().await.insert(profile_id.to_string(), lh);
        Ok(())
    }

    fn spawn_pump(&self, lh: Arc<LiveRdpHandle>) {
        let pump: tokio::task::JoinHandle<()> = {
            let lh = lh.clone();
            self.rt.spawn(async move {
                loop {
                    // Read one PDU frame from the server.
                    let frame = {
                        let mut framed = lh.framed.lock().await;
                        match framed.read_pdu().await {
                            Ok((action, bytes)) => (action, bytes.to_vec()),
                            Err(e) => {
                                let mut st = lh.state.lock().unwrap();
                                st.ended = true;
                                st.last_error = Some(format!("transport: {e}"));
                                break;
                            }
                        }
                    };
                    // Feed the compositor; collect response frames to write.
                    let responses = {
                        let mut stage = lh.stage.lock().await;
                        let res = match frame.0 {
                            ironrdp_pdu::Action::FastPath => stage.process_frame(&frame.1),
                            ironrdp_pdu::Action::X224 => stage.process_slow_path(&frame.1),
                        };
                        match res {
                            Ok(out) => out,
                            Err(e) => {
                                let mut st = lh.state.lock().unwrap();
                                st.ended = true;
                                st.last_error = Some(e.message.clone());
                                break;
                            }
                        }
                    };
                    // CLIPRDR backend flags → outbound PDUs (non-reentrant
                    // drain: MonitorReady → synthetic copy; data request →
                    // FormatDataResponse). Clipboard failures never kill the
                    // session pump (P5-04).
                    // CLIPRDR backend flags → outbound PDUs (non-reentrant
                    // drain; failures degrade to a log note, P5-04).
                    let responses = self_clipboard_drain(&lh.stage, responses).await;
                    {
                        let mut st = lh.state.lock().unwrap();
                        st.frames += 1;
                    }
                    if !responses.is_empty() {
                        let mut framed = lh.framed.lock().await;
                        for buf in &responses {
                            use ironrdp_async::FramedWrite as _;
                            if let Err(e) = framed.write_all(buf).await {
                                let mut st = lh.state.lock().unwrap();
                                st.ended = true;
                                st.last_error = Some(format!("transport write: {e}"));
                                break;
                            }
                        }
                        lh.state.lock().unwrap().responses += responses.len() as u64;
                    }
                    tokio::task::yield_now().await;
                }
            })
        };
        *lh.pump.lock().unwrap_or_else(|p| p.into_inner()) = Some(pump);
    }

    fn lookup(&self, session_id: &str) -> AppResult<Arc<LiveRdpHandle>> {
        self.rt
            .block_on(async { self.rdps.lock().await.get(session_id).cloned() })
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "no such rdp session"))
    }

    /// Framebuffer snapshot (real composited RGBA).
    pub fn frame(&self, session_id: &str) -> AppResult<(Vec<u8>, u16, u16)> {
        let h = self.lookup(session_id)?;
        h.frame(&self.rt.handle().clone())
    }

    /// Current desktop size.
    pub fn size(&self, session_id: &str) -> AppResult<(u16, u16)> {
        let h = self.lookup(session_id)?;
        let (_, w, ht) = h.frame(&self.handle())?;
        Ok((w, ht))
    }

    /// Pointer event: absolute move + button mask (RDP wire: button press and
    /// release are separate events; mask bit i = button i down).
    pub fn pointer(&self, session_id: &str, buttons: u8, x: u16, y: u16) -> AppResult<()> {
        let h = self.lookup(session_id)?;
        // Button mask changes map to press/release ops the Database diffs
        // against its mouse state (ironrdp-input semantics).
        let responses = h.rt.block_on(async {
            let mut stage = h.stage.lock().await;
            let mut ops: Vec<ironrdp_input::Operation> = vec![ironrdp_input::Operation::MouseMove(
                ironrdp_input::MousePosition { x, y },
            )];
            for (bit, button) in [
                (0x01u8, ironrdp_input::MouseButton::Left),
                (0x02, ironrdp_input::MouseButton::Right),
                (0x04, ironrdp_input::MouseButton::Middle),
            ] {
                if buttons & bit != 0 {
                    ops.push(ironrdp_input::Operation::MouseButtonPressed(button));
                } else {
                    ops.push(ironrdp_input::Operation::MouseButtonReleased(button));
                }
            }
            stage.process_input(ops)
        })?;
        self.write_responses(&h, &responses)
    }

    /// Android keycode press/release through the real XT scancode table.
    pub fn key(&self, session_id: &str, keycode: i32, pressed: bool) -> AppResult<()> {
        let h = self.lookup(session_id)?;
        let ops = rdp_engine::input::operations_for_key(keycode, pressed);
        if ops.is_empty() {
            // Unmapped keycode: honest absence (never a wrong scancode).
            return Ok(());
        }
        let responses =
            h.rt.block_on(async { h.stage.lock().await.process_input(ops) })?;
        self.write_responses(&h, &responses)
    }

    /// Unicode text input (IME path): one press+release pair per char.
    pub fn unicode_text(&self, session_id: &str, text: &str) -> AppResult<()> {
        let h = self.lookup(session_id)?;
        let ops: Vec<ironrdp_input::Operation> = text
            .chars()
            .flat_map(|c| {
                [
                    ironrdp_input::Operation::UnicodeKeyPressed(c),
                    ironrdp_input::Operation::UnicodeKeyReleased(c),
                ]
            })
            .collect();
        if ops.is_empty() {
            return Ok(());
        }
        let responses =
            h.rt.block_on(async { h.stage.lock().await.process_input(ops) })?;
        self.write_responses(&h, &responses)
    }

    /// Local clipboard → remote session: snapshot the text, announce the
    /// CF_UNICODETEXT format (initiate_copy). The wire answer flows when the
    /// server issues its FormatDataRequest; the pump answers it with the
    /// snapshotted text.
    pub fn clip_set(&self, session_id: &str, text: &str) -> AppResult<()> {
        let h = self.lookup(session_id)?;
        let clip = self.clip_handle(&h)?;
        clip.state.set_local_text(text.to_string());
        let responses =
            h.rt.block_on(async { h.stage.lock().await.clipboard_send_text() })?;
        self.write_responses(&h, &responses)
    }

    /// Remote session clipboard → local: request CF_UNICODETEXT from the
    /// server and wait up to `timeout_ms` for the FormatDataResponse. The
    /// request is issued under the stage lock; the answer is observed via
    /// the `ClipTextHandle` (NO stage lock while waiting — the pump needs
    /// it to process the inbound response).
    pub fn clip_get(&self, session_id: &str, timeout_ms: u64) -> AppResult<Option<String>> {
        let h = self.lookup(session_id)?;
        let clip = self.clip_handle(&h)?;
        // Invalidate any stale result before requesting.
        let responses =
            h.rt.block_on(async { h.stage.lock().await.clipboard_request_text() })?;
        self.write_responses(&h, &responses)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        while std::time::Instant::now() < deadline {
            if let Some(result) = clip.state.take_paste_result() {
                return Ok(result.ok());
            }
            if let Ok(st) = h.state.try_lock() {
                if st.ended {
                    return Err(AppError::new(
                        ErrorCode::ConnectionLost,
                        "rdp session ended",
                    ));
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Ok(None) // timeout: no answer from the server
    }

    fn clip_handle(&self, h: &Arc<LiveRdpHandle>) -> AppResult<ClipTextHandle> {
        h.clip.clone().ok_or_else(|| {
            AppError::new(
                ErrorCode::NotImplemented,
                "clipboard not enabled for this session",
            )
        })
    }

    fn write_responses(&self, h: &Arc<LiveRdpHandle>, responses: &[Vec<u8>]) -> AppResult<()> {
        if responses.is_empty() {
            return Ok(());
        }
        h.rt.block_on(async {
            let mut framed = h.framed.lock().await;
            for buf in responses {
                use ironrdp_async::FramedWrite as _;
                framed
                    .write_all(buf)
                    .await
                    .map_err(|e| AppError::new(ErrorCode::ConnectionLost, format!("rdp: {e}")))?;
            }
            Ok(())
        })
    }

    /// Pump counters for a session (frames/responses/ended).
    pub fn pump_state(&self, session_id: &str) -> AppResult<RdpPumpState> {
        let h = self.lookup(session_id)?;
        let st = h.state.lock().unwrap_or_else(|p| p.into_inner()).clone();
        Ok(st)
    }

    /// SPKI SHA-256 hex of the server certificate for this session.
    pub fn session_fingerprint(&self, session_id: &str) -> AppResult<String> {
        let h = self.lookup(session_id)?;
        Ok(h.spki_sha256_hex.clone())
    }

    /// Lists live session ids (real registry contents).
    pub fn list_blocking(&self) -> Vec<String> {
        self.rt
            .block_on(async { self.rdps.lock().await.keys().cloned().collect() })
    }

    /// Closes: aborts the pump, drops the session (EOF ends transport),
    /// publishes Ended on the bus, disconnects the lifecycle entry.
    pub fn close(&self, runtime: &SharedRuntime, session_id: &str) -> AppResult<()> {
        let h = self
            .rt
            .block_on(async { self.rdps.lock().await.remove(session_id) })
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "no such rdp session"))?;
        if let Some(pump) = h.pump.lock().unwrap_or_else(|p| p.into_inner()).take() {
            pump.abort();
        }
        let conn_sid = h.conn_session_id.clone();
        drop(h);
        runtime.bus().publish(app_events::events::Event::Session(
            app_events::events::SessionEvent::Ended {
                session_id: 0, // numeric id convention (registry)
                reason: "closed by user".into(),
            },
        ));
        runtime.manager().disconnect(&conn_sid)
    }
}

impl Default for RdpService {
    fn default() -> Self {
        Self::new()
    }
}
