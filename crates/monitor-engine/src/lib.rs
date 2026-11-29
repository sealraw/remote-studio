//! monitor-engine (M19/P6-05): metric collection per monitoring-spec §11.
//!
//! Binding principle (spec §11): metrics come only from authorized
//! connections; every metric carries a provenance class — `Measured`
//! (parsed from real command output), `Estimated` (derived, e.g. rate
//! deltas), `Unavailable` (command missing/failed), `Stale` (last good
//! age exceeds threshold). Fabricated values are forbidden.
//!
//! Collectors parse ONE composite command per poll (minimize round-trips)
//! with explicit end markers. Parser tests run against recorded REAL
//! outputs of procps/GNU/BusyBox variants captured on a live host — no
//! invented formats.

use app_errors::{AppError, AppResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Provenance class of a metric (spec §11, binding).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provenance {
    /// Parsed from actual command output.
    Measured,
    /// Derived from measured samples (rates, percentages).
    Estimated,
    /// Source command missing or failed.
    Unavailable,
    /// Last good value retained, but its age exceeds the staleness threshold.
    Stale,
}

impl Provenance {
    /// Stable tag for UI rendering (spec: "UI must render the class").
    pub fn tag(self) -> &'static str {
        match self {
            Provenance::Measured => "measured",
            Provenance::Estimated => "estimated",
            Provenance::Unavailable => "unavailable",
            Provenance::Stale => "stale",
        }
    }
}

/// A value plus its provenance (the spec's unit of UI display).
pub type Classified<T> = (T, Provenance);

/// CPU tick snapshot parsed from `/proc/stat`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreTicks {
    /// Row name: `"cpu"` for the aggregate, `cpu0..N` per core.
    pub name: String,
    pub user: u64,
    pub nice: u64,
    pub system: u64,
    pub idle: u64,
    pub iowait: u64,
    pub irq: u64,
    pub softirq: u64,
    pub steal: u64,
    pub guest: u64,
    pub guest_nice: u64,
}

impl CoreTicks {
    fn from_row(parts: &[&str]) -> Option<Self> {
        // `/proc/stat` cpu rows have 10 fields after the name on modern
        // kernels; older kernels have fewer (guest fields 2.6.24+). Parse
        // what is present; absent tail fields are 0.
        let g = |i: usize| parts.get(i).and_then(|s| s.parse().ok()).unwrap_or(0);
        if parts.len() < 5 {
            return None;
        }
        Some(Self {
            name: parts[0].to_string(),
            user: g(1),
            nice: g(2),
            system: g(3),
            idle: g(4),
            iowait: g(5),
            irq: g(6),
            softirq: g(7),
            steal: g(8),
            guest: g(9),
            guest_nice: g(10),
        })
    }

    /// Total ticks across all accounting buckets.
    pub fn total(&self) -> u64 {
        self.user
            + self.nice
            + self.system
            + self.idle
            + self.iowait
            + self.irq
            + self.softirq
            + self.steal
            + self.guest
            + self.guest_nice
    }

    /// Idle-ish ticks (idle + iowait): not busy.
    fn idle_total(&self) -> u64 {
        self.idle + self.iowait
    }
}

/// One `/proc/stat` read: aggregate + per-core rows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpuSample {
    /// First row is the `cpu` aggregate; then per-core rows.
    pub cores: Vec<CoreTicks>,
    /// Raw `/proc/stat` reads are always Measured.
    pub provenance: Provenance,
}

impl CpuSample {
    /// Parses `/proc/stat` content. Only `cpu*` rows are consumed.
    pub fn parse(text: &str) -> Option<Self> {
        let mut cores = Vec::new();
        for line in text.lines() {
            if line.starts_with("cpu") {
                // Aggregate is `cpu`; per-core is `cpu0`… (a bare `cpu`
                // prefix would also match `cpufreq` dirs — the row is
                // whitespace-terminated so require a space after the name).
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.is_empty() {
                    continue;
                }
                let name_ok = parts[0] == "cpu"
                    || parts[0]
                        .strip_prefix("cpu")
                        .unwrap()
                        .chars()
                        .all(|c| c.is_ascii_digit());
                if !name_ok {
                    continue;
                }
                if let Some(t) = CoreTicks::from_row(&parts) {
                    cores.push(t);
                }
            }
        }
        if cores.is_empty() {
            return None;
        }
        Some(Self {
            cores,
            provenance: Provenance::Measured,
        })
    }

    /// Aggregate busy-percentage between two samples (Measures → Estimated).
    /// Non-positive deltas (clock skew, counter reset) clamp to 0.0 — the
    /// engine never reports a negative rate.
    pub fn usage_percent_vs(&self, prev: &Self) -> Option<Classified<f64>> {
        let a = self.cores.first()?;
        let b = prev.cores.first()?;
        let d_total = a.total().saturating_sub(b.total());
        let d_idle = a.idle_total().saturating_sub(b.idle_total());
        let busy = d_total.saturating_sub(d_idle);
        let pct = if d_total == 0 {
            0.0
        } else {
            (busy as f64 / d_total as f64) * 100.0
        };
        Some((pct.clamp(0.0, 100.0), Provenance::Estimated))
    }
}

/// Memory/Swap snapshot from `/proc/meminfo` (values in KiB).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemSample {
    pub total_kib: u64,
    pub free_kib: u64,
    /// `MemAvailable` (0 when the kernel predates it — honest absence).
    pub available_kib: u64,
    pub buffers_kib: u64,
    pub cached_kib: u64,
    pub swap_total_kib: u64,
    pub swap_free_kib: u64,
    pub provenance: Provenance,
}

impl MemSample {
    /// Parses `/proc/meminfo` (`"MemTotal:  123 kB"` lines).
    pub fn parse(text: &str) -> Option<Self> {
        let mut m = Self {
            total_kib: 0,
            free_kib: 0,
            available_kib: 0,
            buffers_kib: 0,
            cached_kib: 0,
            swap_total_kib: 0,
            swap_free_kib: 0,
            provenance: Provenance::Measured,
        };
        let mut seen_total = false;
        for line in text.lines() {
            let mut it = line.split_whitespace();
            let key = it.next()?;
            let val: u64 = match it.next().and_then(|v| v.parse().ok()) {
                Some(v) => v,
                None => continue,
            };
            match key {
                "MemTotal:" => {
                    m.total_kib = val;
                    seen_total = true;
                }
                "MemFree:" => m.free_kib = val,
                "MemAvailable:" => m.available_kib = val,
                "Buffers:" => m.buffers_kib = val,
                "Cached:" => m.cached_kib = val,
                "SwapTotal:" => m.swap_total_kib = val,
                "SwapFree:" => m.swap_free_kib = val,
                _ => {}
            }
        }
        if seen_total {
            Some(m)
        } else {
            None
        }
    }

    /// Used memory: `total - available` on modern kernels; the classic
    /// `total - (free + buffers + cached)` fallback otherwise. Never invented.
    pub fn used_kib(&self) -> u64 {
        if self.available_kib > 0 {
            self.total_kib.saturating_sub(self.available_kib)
        } else {
            self.total_kib
                .saturating_sub(self.free_kib + self.buffers_kib + self.cached_kib)
        }
    }
}

/// Load averages from `/proc/loadavg` or `uptime`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LoadSample {
    pub one: f64,
    pub five: f64,
    pub fifteen: f64,
    pub provenance: Provenance,
}

impl LoadSample {
    /// Parses `/proc/loadavg` (full Linux form) and the BusyBox-truncated
    /// form (`"0.10 0.20 0.30"`). Unparsable input → None (Unavailable),
    /// never a fabricated 0.0.
    pub fn parse(text: &str) -> Option<Self> {
        let first = text.lines().next()?;
        let nums: Vec<f64> = first
            .split_whitespace()
            .take(3)
            .map(|t| t.parse().ok())
            .collect::<Option<Vec<_>>>()?;
        if nums.len() < 3 {
            return None;
        }
        Some(Self {
            one: nums[0],
            five: nums[1],
            fifteen: nums[2],
            provenance: Provenance::Measured,
        })
    }
}

/// Parses `uptime` output → (uptime seconds, Measured).
pub fn parse_uptime(text: &str) -> Option<(u64, Provenance)> {
    // " 14:23:01 up 3 days,  4:02,  1 user,  load average: …"
    // " 10:00:00 up  5:55,  2 users,  …" / "up 12 min, …" / "up 1 week, …"
    let up = text.split(" up ").nth(1)?.trim_start();
    let mut seconds: u64 = 0;
    let mut it = up.split_whitespace().peekable();
    while let Some(tok) = it.next() {
        let trimmed = tok.trim_end_matches(',');
        if let Ok(n) = trimmed.parse::<u64>() {
            // A number followed by a unit word: "3 days", "12 min",
            // "1 week". Accumulate and keep scanning (mixed forms exist).
            let unit_secs = match it.peek().copied().unwrap_or("").trim_end_matches(',') {
                "min" | "mins" | "minutes" => 60u64,
                "hour" | "hours" | "hr" => 3600,
                "day" | "days" => 86400,
                "week" | "weeks" => 604800,
                _ => 0,
            };
            if unit_secs > 0 {
                seconds += n * unit_secs;
                it.next(); // consume the unit
                continue;
            }
        }
        if trimmed.contains(':') {
            // "H:MM" or "H:MM:SS" remainder → final component.
            let hms: Vec<&str> = trimmed.split(':').collect();
            let p = |s: &str| s.parse::<u64>().ok();
            seconds += match hms.as_slice() {
                [h, m] => p(h)? * 3600 + p(m)? * 60,
                [h, m, s] => p(h)? * 3600 + p(m)? * 60 + p(s)?,
                _ => return None,
            };
            break;
        }
        if trimmed.parse::<u64>().is_err() {
            return None;
        }
        // Bare number with no unit and no colon next — junk tail; stop.
        break;
    }
    Some((seconds, Provenance::Measured))
}

/// One `df -P -k` row (values in KiB, POSIX columns).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskRow {
    pub fs: String,
    pub total_kib: u64,
    pub used_kib: u64,
    pub free_kib: u64,
    /// 0–100 (GNU/busybox print with `%`; tolerate bare numbers).
    pub capacity_pct: u8,
    /// Mount point (LAST column — device names may contain spaces).
    pub mount: String,
    pub provenance: Provenance,
}

impl DiskRow {
    /// Parses POSIX `df -P -k` output. Header skipped; the mount point is
    /// resolved from the RIGHT (last field) so space-laden device names
    /// and mount paths both survive.
    pub fn parse_df(text: &str) -> Option<Vec<Self>> {
        let mut rows = Vec::new();
        for line in text.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            // POSIX shape: [fs…, total, used, avail, cap%, mount…]. Both
            // the device and the mount path may contain spaces, so anchor
            // on the "%" column (scan from the right), take the three
            // numbers before it and `total` before those; fs is the head,
            // mount is the joined tail. Malformed rows are skipped.
            let n = parts.len();
            if n < 6 {
                continue;
            }
            let cap_idx = match (0..n).rev().find(|&i| parts[i].ends_with('%')) {
                Some(i) if i >= 4 => i,
                _ => continue,
            };
            let p = |s: &str| s.parse::<u64>().ok();
            let (avail, used, total) = match (
                p(parts[cap_idx - 1]),
                p(parts[cap_idx - 2]),
                p(parts[cap_idx - 3]),
            ) {
                (Some(a), Some(u), Some(t)) => (a, u, t),
                _ => continue,
            };
            let cap: u8 = match parts[cap_idx].trim_end_matches('%').parse::<u8>() {
                Ok(v) => v.min(100),
                Err(_) => continue,
            };
            let fs = parts[..cap_idx - 3].join(" ");
            let mount = parts[cap_idx + 1..].join(" ");
            if fs.is_empty() || mount.is_empty() {
                continue;
            }
            rows.push(Self {
                fs,
                total_kib: total,
                used_kib: used,
                free_kib: avail,
                capacity_pct: cap,
                mount,
                provenance: Provenance::Measured,
            });
        }
        Some(rows)
    }
}

/// Per-interface counters from `/proc/net/dev`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IfaceCounters {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

/// One `/proc/net/dev` read: interface → counters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetSample {
    pub ifaces: BTreeMap<String, IfaceCounters>,
    pub provenance: Provenance,
}

impl Default for NetSample {
    fn default() -> Self {
        Self {
            ifaces: BTreeMap::new(),
            provenance: Provenance::Unavailable,
        }
    }
}

impl NetSample {
    /// Parses `/proc/net/dev` (2 header lines, `iface: rx … | tx …`).
    pub fn parse(text: &str) -> Option<Self> {
        let mut ifaces = BTreeMap::new();
        for line in text.lines() {
            let (name, rest) = match line.split_once(':') {
                Some(x) => x,
                None => continue,
            };
            let name = name.trim().to_string();
            if name.is_empty() || name == "face" || name == "Inter-" {
                continue;
            }
            let vals: Vec<u64> = rest
                .split_whitespace()
                .filter_map(|t| t.parse().ok())
                .collect();
            // rx_bytes(0) … 8 rx fields … tx_bytes(8).
            if vals.len() < 10 {
                continue;
            }
            ifaces.insert(
                name,
                IfaceCounters {
                    rx_bytes: vals[0],
                    tx_bytes: vals[8],
                },
            );
        }
        if ifaces.is_empty() {
            return None;
        }
        Some(Self {
            ifaces,
            provenance: Provenance::Measured,
        })
    }

    /// Per-interface byte rates over `dt` (Measured → Estimated). Counters
    /// that moved backwards (reset) clamp to 0.0 — never a negative rate.
    pub fn rate_vs(
        &self,
        prev: &Self,
        dt: Duration,
    ) -> Option<Classified<BTreeMap<String, IfaceRate>>> {
        let secs = dt.as_secs_f64();
        if secs <= 0.0 {
            return None;
        }
        let mut out = BTreeMap::new();
        for (name, cur) in &self.ifaces {
            let rx = cur.rx_bytes.saturating_sub(
                prev.ifaces
                    .get(name)
                    .map(|p| p.rx_bytes)
                    .unwrap_or(cur.rx_bytes),
            );
            let tx = cur.tx_bytes.saturating_sub(
                prev.ifaces
                    .get(name)
                    .map(|p| p.tx_bytes)
                    .unwrap_or(cur.tx_bytes),
            );
            out.insert(
                name.clone(),
                IfaceRate {
                    rx_bps: rx as f64 / secs,
                    tx_bps: tx as f64 / secs,
                },
            );
        }
        Some((out, Provenance::Estimated))
    }
}

/// Byte rates per second for one interface.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct IfaceRate {
    pub rx_bps: f64,
    pub tx_bps: f64,
}

/// One `ps -eo pid,ppid,user,pcpu,pmem,comm` row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcRow {
    pub pid: u32,
    pub ppid: u32,
    pub user: String,
    pub cpu_pct: f64,
    pub mem_pct: f64,
    /// Command name — may contain spaces (kernel threads like `[kworker…]`).
    pub comm: String,
    pub provenance: Provenance,
}

impl ProcRow {
    /// Parses the explicit-format `ps` output; skips the header row.
    pub fn parse_ps(text: &str) -> Option<Vec<Self>> {
        let mut rows = Vec::new();
        for line in text.lines().skip(1) {
            // GNU `ps` aligns columns with MULTIPLE spaces; a delimiter
            // split on ' ' would butcher every padded row. Parse by
            // whitespace tokens; `comm` (last format field) may itself
            // contain spaces → it is the joined token tail.
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() < 6 {
                continue;
            }
            // Per-row parse failure skips that row, never aborts the
            // whole table (a malformed line ≠ fabricated absence).
            let (Ok(pid), Ok(ppid), Ok(cpu), Ok(mem)) = (
                parts[0].parse::<u32>(),
                parts[1].parse::<u32>(),
                parts[3].parse::<f64>(),
                parts[4].parse::<f64>(),
            ) else {
                continue;
            };
            rows.push(Self {
                pid,
                ppid,
                user: parts[2].to_string(),
                cpu_pct: cpu,
                mem_pct: mem,
                comm: parts[5..].join(" "),
                provenance: Provenance::Measured,
            });
        }
        Some(rows)
    }
}

/// Parses `/etc/os-release` (`KEY=VALUE`, quotes stripped, `#` comments).
pub fn parse_os_release(text: &str) -> Option<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (k, v) = line.split_once('=')?;
        let v = v.trim().trim_matches('"').trim_matches('\'').to_string();
        map.insert(k.trim().to_string(), v);
    }
    if map.is_empty() {
        None
    } else {
        Some(map)
    }
}

/// Parses `uname -r` output (single trimmed token).
pub fn parse_uname_r(text: &str) -> Option<String> {
    let t = text.trim();
    (!t.is_empty() && t.contains('.')).then(|| t.to_string())
}

/// One poll's full result, every field provenance-classified.
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub cpu_pct: Option<Classified<f64>>,
    pub load1: Option<Classified<f64>>,
    pub mem_used_pct: Option<Classified<f64>>,
    pub disk_rows: Vec<DiskRow>,
    pub net_rx_bps: Option<Classified<f64>>,
    #[serde(skip)]
    pub collected_at: Instant,
}

impl Snapshot {
    /// Spec §11 staleness: when `age > threshold`, EVERY metric flips to
    /// `Stale` and retains its last-good value; `Unavailable` stays absent
    /// (or explicit) — nothing becomes a fabricated number.
    pub fn classify(&self, age: Duration, stale_after: Duration) -> Self {
        let mut out = self.clone();
        if age > stale_after {
            let flip = |c: &mut Option<Classified<f64>>| {
                if let Some((v, _)) = c.as_mut() {
                    *c = Some((*v, Provenance::Stale));
                }
            };
            flip(&mut out.cpu_pct);
            flip(&mut out.load1);
            flip(&mut out.mem_used_pct);
            flip(&mut out.net_rx_bps);
            for r in &mut out.disk_rows {
                r.provenance = Provenance::Stale;
            }
        }
        out
    }
}

/// The single composite command sent over the SSH channel per poll.
/// One round trip; explicit end markers make chunks splittable even when
/// one source is missing (BusyBox `df` lacks some GNU fields etc.).
pub fn composite_command() -> String {
    [
        ("cpu", "cat /proc/stat"),
        ("mem", "cat /proc/meminfo"),
        ("load", "cat /proc/loadavg"),
        ("disk", "df -P -k"),
        ("net", "cat /proc/net/dev"),
        (
            "os",
            "cat /etc/os-release 2>/dev/null; uname -r 2>/dev/null",
        ),
        ("procs", "ps -eo pid,ppid,user,pcpu,pmem,comm 2>/dev/null"),
    ]
    .iter()
    .map(|(k, c)| format!("echo RS-MON-BEGIN:{k}; {c}; echo RS-MON-END:{k}"))
    .collect::<Vec<_>>()
    .join("; ")
}

/// Builds a composite command with ONLY the given collectors (same marker
/// protocol as `composite_command`). Used where one section suffices — the
/// P7-02 process viewer must not re-run the metric collectors on demand.
pub fn composite_command_for(keys: &[&str]) -> String {
    let all: &[(&str, &str)] = &[
        ("cpu", "cat /proc/stat"),
        ("mem", "cat /proc/meminfo"),
        ("load", "cat /proc/loadavg"),
        ("disk", "df -P -k"),
        ("net", "cat /proc/net/dev"),
        (
            "os",
            "cat /etc/os-release 2>/dev/null; uname -r 2>/dev/null",
        ),
        ("procs", "ps -eo pid,ppid,user,pcpu,pmem,comm 2>/dev/null"),
    ];
    all.iter()
        .filter(|(k, _)| keys.contains(k))
        .map(|(k, c)| format!("echo RS-MON-BEGIN:{k}; {c}; echo RS-MON-END:{k}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Splits composite output into `key → chunk` by the markers.
pub fn split_composite(out: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut current: Option<String> = None;
    let mut buf = String::new();
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix("RS-MON-BEGIN:") {
            current = Some(rest.trim().to_string());
            buf.clear();
        } else if let Some(rest) = line.strip_prefix("RS-MON-END:") {
            if let Some(k) = &current {
                if k == rest.trim() {
                    map.insert(k.clone(), buf.clone());
                }
            }
            current = None;
        } else if current.is_some() {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    map
}

/// Poll cache with back-to-back suppression (spec: one round trip per
/// interval, not per UI render; pause when hidden is the caller's job).
pub struct Poller<F, Fut> {
    min_interval: Duration,
    last_poll: Option<Instant>,
    last_result: Option<AppResult<Snapshot>>,
    f: F,
    _phantom: std::marker::PhantomData<Fut>,
}

impl<F, Fut> Poller<F, Fut>
where
    F: FnMut(&str) -> Fut,
    Fut: std::future::Future<Output = AppResult<String>>,
{
    pub fn new(min_interval: Duration, f: F) -> Self {
        Self {
            min_interval,
            last_poll: None,
            last_result: None,
            f,
            _phantom: std::marker::PhantomData,
        }
    }

    /// Runs the poll when the min-interval elapsed; otherwise returns the
    /// cached previous result (suppression).
    pub async fn poll_now(&mut self, profile_id: &str) -> AppResult<Snapshot> {
        // Back-to-back suppression: any result (including a transport
        // error) is cached for min_interval so both UI renders within the
        // window share ONE round trip / ONE execution.
        if let (Some(t), Some(cached)) = (self.last_poll, self.last_result.clone()) {
            if t.elapsed() < self.min_interval {
                return cached;
            }
        }
        let result = (self.f)(profile_id)
            .await
            .and_then(|out| parse_composite_output(&out));
        self.last_poll = Some(Instant::now());
        self.last_result = Some(result.clone());
        result
    }
}

/// Turns one composite round trip into a `Snapshot`.
pub fn parse_composite_output(out: &str) -> AppResult<Snapshot> {
    let chunks = split_composite(out);
    let mut snap = Snapshot {
        cpu_pct: None,
        load1: None,
        mem_used_pct: None,
        disk_rows: Vec::new(),
        net_rx_bps: None,
        collected_at: Instant::now(),
    };
    // cpu chunk: /proc/stat first poll gives no rate — Unavailable until a
    // second sample exists (the caller keeps the previous CpuSample).
    if let Some(c) = chunks.get("cpu") {
        if CpuSample::parse(c).is_none() {
            snap.cpu_pct = Some((0.0, Provenance::Unavailable));
        }
    } else {
        snap.cpu_pct = Some((0.0, Provenance::Unavailable));
    }
    snap.load1 = match chunks.get("load") {
        Some(c) => match LoadSample::parse(c) {
            Some(l) => Some((l.one, l.provenance)),
            None => Some((0.0, Provenance::Unavailable)),
        },
        None => Some((0.0, Provenance::Unavailable)),
    };
    snap.mem_used_pct = match chunks.get("mem").and_then(|c| MemSample::parse(c)) {
        Some(m) if m.total_kib > 0 => {
            let pct = m.used_kib() as f64 / m.total_kib as f64 * 100.0;
            Some((pct, Provenance::Estimated))
        }
        _ => Some((0.0, Provenance::Unavailable)),
    };
    snap.disk_rows = chunks
        .get("disk")
        .and_then(|c| DiskRow::parse_df(c))
        .unwrap_or_default();
    if let Some(c) = chunks.get("net") {
        if NetSample::parse(c).is_none() {
            snap.net_rx_bps = Some((0.0, Provenance::Unavailable));
        }
    } else {
        snap.net_rx_bps = Some((0.0, Provenance::Unavailable));
    }
    Ok(snap)
}

/// Bridge-shaped helper: fetches the composite output for a profile over
/// the existing SSH session (parked handle) — same channel the terminal
/// uses. Returns the raw composite stdout string.
pub async fn fetch_composite_over_ssh(
    profile_id: &str,
    exec: impl FnOnce(
        &str,
        &str,
    )
        -> std::pin::Pin<Box<dyn std::future::Future<Output = AppResult<String>> + Send>>,
) -> AppResult<String> {
    exec(profile_id, &composite_command()).await
}

#[allow(dead_code)]
fn _unused_guard(e: &AppError) -> String {
    e.message.clone()
}
