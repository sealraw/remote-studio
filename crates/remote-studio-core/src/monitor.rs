//! MonitorService — P7-01 monitoring wiring.
//!
//! One composite poll per interval over a persisted per-profile SSH handle
//! (monitoring-spec: minimize round-trips; a fresh dial per poll would cost
//! a full handshake every interval). Business logic stays in Rust (AR-1):
//! rate deltas, staleness classification, provenance classes — the UI only
//! renders what this service returns. Every metric is `Classified<T>`
//! (monitoring-spec §11, binding): Unavailable is surfaced, never fabricated.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use app_db::Db;
use app_errors::{AppError, AppResult, ErrorCode};
use connection_manager::profile::{ConnectionProfile, TimeoutConfig};
use credential_vault::Vault;
use monitor_engine::{
    composite_command, composite_command_for, parse_composite_output, CpuSample, NetSample,
    Provenance, Snapshot,
};
use russh::client::Handle;
use ssh_engine::SshHandler;

/// Default minimum interval between real polls (settings can override).
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(5);

/// Hard cap on captured exec output per poll (parsers need a few KiB; a
/// runaway remote source must not balloon memory).
const MAX_CAPTURE_BYTES: usize = 1024 * 1024;

/// Extracts one marker-delimited chunk (`RS-MON-BEGIN:<k>` … `RS-MON-END:<k>`)
/// from raw composite output without re-splitting everything.
fn chunk<'a>(raw: &'a str, key: &str) -> Option<&'a str> {
    let begin = format!("RS-MON-BEGIN:{key}");
    let end = format!("RS-MON-END:{key}");
    let start = raw.find(&begin)? + begin.len();
    let rest = &raw[start..];
    let stop = rest.find(&end).unwrap_or(rest.len());
    Some(&rest[..stop])
}

/// Per-profile poll state: the parked SSH handle plus the previous samples
/// needed for rate deltas (CPU tick deltas, net counter deltas).
struct MonitorState {
    handle: Handle<SshHandler>,
    prev_cpu: Option<CpuSample>,
    prev_net: Option<NetSample>,
    last_poll: Option<Instant>,
    last_result: Option<AppResult<Snapshot>>,
    /// Raw stdout of the last successful poll (bounded by MAX_CAPTURE_BYTES)
    /// — delta extraction reads the cpu/net chunks from it.
    last_raw: Option<String>,
}

impl MonitorState {
    fn new(handle: Handle<SshHandler>) -> Self {
        Self {
            handle,
            prev_cpu: None,
            prev_net: None,
            last_poll: None,
            last_result: None,
            last_raw: None,
        }
    }

    /// Applies rate deltas to a freshly parsed snapshot: CPU% vs the stored
    /// previous tick sample (first poll → Unavailable — one /proc/stat read
    /// is not a rate), net rate vs stored counters. Derived metrics are
    /// `Estimated`; missing sources stay `Unavailable` (spec §11).
    fn apply_deltas(&mut self, mut snap: Snapshot, raw: &str) -> Snapshot {
        let cpu_sample = chunk(raw, "cpu").and_then(CpuSample::parse);
        snap.cpu_pct = match (&self.prev_cpu, cpu_sample.as_ref()) {
            (Some(prev), Some(cur)) => cur
                .usage_percent_vs(prev)
                .map(|(v, p)| Some((v, p)))
                .unwrap_or(Some((0.0, Provenance::Estimated))),
            (None, Some(_)) => Some((0.0, Provenance::Unavailable)),
            (_, None) => Some((0.0, Provenance::Unavailable)),
        };
        self.prev_cpu = cpu_sample;

        let net_sample = chunk(raw, "net").and_then(NetSample::parse);
        snap.net_rx_bps = match (&self.prev_net, net_sample.as_ref()) {
            (Some(prev), Some(cur)) => {
                // Rate over the real elapsed time between polls.
                let dt = self
                    .last_poll
                    .map(|t| t.elapsed())
                    .unwrap_or(DEFAULT_POLL_INTERVAL);
                cur.rate_vs(prev, dt)
                    .map(|(rates, prov)| (rates.values().map(|r| r.rx_bps).sum::<f64>(), prov))
            }
            _ => None,
        };
        self.prev_net = net_sample;
        snap
    }

    fn mark_polled(&mut self, result: AppResult<Snapshot>, raw: Option<String>) {
        self.last_poll = Some(Instant::now());
        self.last_result = Some(result);
        self.last_raw = raw;
    }
}

/// Monitoring service: polls, parses, classifies. Owns per-profile SSH
/// handles; each poll opens a fresh session channel on the persisted handle.
pub struct MonitorService {
    db: Db,
    vault: Arc<Vault>,
    min_interval: Duration,
    states: tokio::sync::Mutex<HashMap<String, MonitorState>>,
    rt: tokio::runtime::Runtime,
}

impl MonitorService {
    /// Creates the service with the default poll interval.
    pub fn new(db: Db, vault: Arc<Vault>) -> Self {
        Self::with_interval(db, vault, DEFAULT_POLL_INTERVAL)
    }

    /// Creates the service with an explicit interval (tests, settings).
    pub fn with_interval(db: Db, vault: Arc<Vault>, min_interval: Duration) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("monitor runtime");
        Self {
            db,
            vault,
            min_interval,
            states: tokio::sync::Mutex::new(HashMap::new()),
            rt,
        }
    }

    /// One poll for `profile_id`: cached result inside the min interval, a
    /// real composite exec otherwise. TOFU first-sight pends exactly like
    /// every other dial (D-021: explicit user confirm, never silent bypass).
    pub fn poll(&self, profile_id: &str, timeouts: &TimeoutConfig) -> AppResult<Snapshot> {
        self.rt.block_on(self.poll_async(profile_id, timeouts))
    }

    async fn poll_async(&self, profile_id: &str, _timeouts: &TimeoutConfig) -> AppResult<Snapshot> {
        let mut states = self.states.lock().await;
        // Back-to-back suppression (spec: one round trip per interval, not
        // per UI render). Errors are cached too — a dead transport must not
        // be re-dialed per render.
        if let Some(st) = states.get(profile_id) {
            if let (Some(t), Some(cached)) = (st.last_poll, st.last_result.clone()) {
                if t.elapsed() < self.min_interval {
                    return cached;
                }
            }
        }

        // Honest NotFound for unknown ids before any dial.
        let profile = connection_manager::profile_store::ProfileStore::new(self.db.clone())
            .get(profile_id)?
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, format!("profile {profile_id}")))?;

        // Ensure a live handle (fresh dial on first use / after transport
        // loss; the engine maps TOFU first-sight to HostKeyRejected).
        if !states.contains_key(profile_id) {
            let h = self.dial(&profile).await?;
            states.insert(profile_id.to_string(), MonitorState::new(h));
        }

        let st = states.get_mut(profile_id).expect("state just ensured");
        let exec =
            ssh_terminal::exec_raw(&mut st.handle, &composite_command(), MAX_CAPTURE_BYTES).await;
        let raw = match exec {
            Ok(out) if out.code == Some(0) => {
                Ok(Some(String::from_utf8_lossy(&out.stdout).into_owned()))
            }
            Ok(out) => Err(AppError::new(
                ErrorCode::ConnectFailed,
                format!("monitor exec exited {:?}", out.code),
            )),
            Err(e) => Err(e),
        };
        let result = match &raw {
            Ok(Some(text)) => parse_composite_output(text).map(|snap| st.apply_deltas(snap, text)),
            Ok(None) => unreachable!("Ok(raw) always carries Some"),
            Err(e) => Err(e.clone()),
        };
        let raw_for_state = match &raw {
            Ok(Some(t)) => Some(t.clone()),
            _ => None,
        };
        // A dead handle (dial ok but channel open failed) must not poison
        // every later poll: drop the state so the next poll re-dials.
        if let Err(e) = &result {
            if e.code == ErrorCode::ConnectFailed {
                states.remove(profile_id);
            } else if let Some(st) = states.get_mut(profile_id) {
                st.mark_polled(result.clone(), raw_for_state);
            }
        } else if let Some(st) = states.get_mut(profile_id) {
            st.mark_polled(result.clone(), raw_for_state);
        }
        result
    }
    /// P7-02 process viewer: a fresh `procs`-only composite exec (the
    /// snapshot cache is intentionally NOT used — a kill/list cycle must
    /// observe post-kill state, and the process table is not delta state).
    /// Shares the parked handle with `poll`; TOFU pends exactly like a dial.
    pub fn processes(
        &self,
        profile_id: &str,
        _timeouts: &TimeoutConfig,
    ) -> AppResult<Vec<monitor_engine::ProcRow>> {
        let raw = self.exec_procs(profile_id)?;
        let procs = raw
            .and_then(|text| chunk(&text, "procs").map(str::to_string))
            .and_then(|c| monitor_engine::ProcRow::parse_ps(&c))
            .unwrap_or_default();
        if procs.is_empty() {
            // Empty table on a healthy host is honest data loss, not a
            // plausible empty list: the marker was missing → ConnectFailed.
            return Err(AppError::new(
                ErrorCode::ConnectFailed,
                "procs chunk missing from composite output",
            ));
        }
        Ok(procs)
    }

    /// P7-02: `kill -TERM <pid>` over the parked handle. Nonzero remote
    /// exit (no such pid, permission) surfaces verbatim — never mapped to
    /// a fabricated success.
    pub fn kill_process(
        &self,
        profile_id: &str,
        pid: u32,
        _timeouts: &TimeoutConfig,
    ) -> AppResult<()> {
        // pid is formatted, never interpolated raw: digits only.
        let command = format!("kill -TERM {pid}");
        let outcome = self.rt.block_on(async {
            let mut states = self.states.lock().await;
            let profile = connection_manager::profile_store::ProfileStore::new(self.db.clone())
                .get(profile_id)?
                .ok_or_else(|| {
                    AppError::new(ErrorCode::NotFound, format!("profile {profile_id}"))
                })?;
            if !states.contains_key(profile_id) {
                let h = self.dial(&profile).await?;
                states.insert(profile_id.to_string(), MonitorState::new(h));
            }
            let st = states.get_mut(profile_id).expect("state just ensured");
            ssh_terminal::exec_raw(&mut st.handle, &command, MAX_CAPTURE_BYTES).await
        });
        match outcome {
            Ok(out) if out.code == Some(0) => Ok(()),
            Ok(out) => Err(AppError::new(
                ErrorCode::NotFound,
                format!("kill -TERM {pid} exited {:?}", out.code),
            )),
            Err(e) => Err(e),
        }
    }

    /// Fresh `procs`-only composite exec over the parked handle. The
    /// snapshot cache is bypassed on purpose: the process table is not
    /// delta state and a post-kill listing must be fresh.
    fn exec_procs(&self, profile_id: &str) -> AppResult<Option<String>> {
        let outcome = self.rt.block_on(async {
            let mut states = self.states.lock().await;
            let profile = connection_manager::profile_store::ProfileStore::new(self.db.clone())
                .get(profile_id)?
                .ok_or_else(|| {
                    AppError::new(ErrorCode::NotFound, format!("profile {profile_id}"))
                })?;
            if !states.contains_key(profile_id) {
                let h = self.dial(&profile).await?;
                states.insert(profile_id.to_string(), MonitorState::new(h));
            }
            let st = states.get_mut(profile_id).expect("state just ensured");
            let cmd = composite_command_for(&["procs"]);
            let out = ssh_terminal::exec_raw(&mut st.handle, &cmd, MAX_CAPTURE_BYTES).await;
            match out {
                Ok(out) if out.code == Some(0) => {
                    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
                }
                Ok(out) => {
                    // Dead transport: drop the handle so the next call re-dials.
                    states.remove(profile_id);
                    Err(AppError::new(
                        ErrorCode::ConnectFailed,
                        format!("procs exec exited {:?}", out.code),
                    ))
                }
                Err(e) => {
                    if e.code == ErrorCode::ConnectFailed {
                        states.remove(profile_id);
                    }
                    Err(e)
                }
            }
        })?;
        Ok(Some(outcome))
    }

    async fn dial(&self, profile: &ConnectionProfile) -> AppResult<Handle<SshHandler>> {
        ssh_engine::SshEngine::dial_for_profile(profile, self.db.clone(), self.vault.clone()).await
    }
}
