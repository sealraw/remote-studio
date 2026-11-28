//! RED tests for M19 (P6-05): monitor-engine per monitoring-spec (§11 binding
//! principle + collectors + testing).
//!
//! Every parser test runs against RECORDED REAL outputs (fixtures/ — captured
//! from this live host: procps `ps`, GNU coreutils `df -P -k`, busybox `df
//! -P -k`, real `/proc/stat|meminfo|loadavg|net/dev`, real `os-release`,
//! `uname -r`, `uptime`). No invented formats, no fabricated values.
//!
//! Binding principle: each metric carries a provenance class
//! (Measured/Estimated/Unavailable/Stale) and fabricated values are
//! forbidden — the tests pin that behavior.
use monitor_engine::{
    CpuSample, DiskRow, LoadSample, MemSample, NetSample, ProcRow, Provenance, Snapshot,
};

const FIX: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn read(name: &str) -> String {
    std::fs::read_to_string(format!("{FIX}/{name}")).expect("fixture")
}

// ---------- provenance class semantics ----------

#[test]
fn provenance_classes_are_exact_and_displayable() {
    // The four spec classes, and only those.
    assert_eq!(Provenance::Measured, Provenance::Measured);
    assert_ne!(Provenance::Estimated, Provenance::Measured);
    assert_ne!(Provenance::Unavailable, Provenance::Stale);
    // UI must render the class: it needs a stable tag.
    assert_eq!(Provenance::Measured.tag(), "measured");
    assert_eq!(Provenance::Estimated.tag(), "estimated");
    assert_eq!(Provenance::Unavailable.tag(), "unavailable");
    assert_eq!(Provenance::Stale.tag(), "stale");
}

// ---------- /proc/stat (CPU) ----------

#[test]
fn parses_real_proc_stat_per_core_and_aggregate() {
    let txt = read("proc_stat_real.txt");
    let s = CpuSample::parse(&txt).expect("parse /proc/stat");
    // Aggregate `cpu` line first, then cpu0..cpuN.
    assert!(
        s.cores.len() >= 2,
        "this host has many cores, got {}",
        s.cores.len()
    );
    // Field layout: user nice system idle iowait irq softirq steal guest guest_nice
    let agg = &s.cores[0];
    assert!(
        agg.user > 0 && agg.idle > 0,
        "aggregate must have real ticks"
    );
    assert!(agg.total() > agg.idle, "total includes idle but exceeds it");
    // The aggregate row must NOT be mistaken for a core named "" — name is "cpu".
    assert_eq!(s.cores[0].name, "cpu");
    assert!(s.cores[1].name.starts_with("cpu0"));
}

#[test]
fn cpu_delta_is_estimated_provenance_and_never_negative() {
    // Rate = derived from two Measured samples → class Estimated.
    let t0 = "cpu  100 0 100 800 10 0 0 0 0 0\ncpu0 50 0 50 400 5 0 0 0 0 0\n";
    let t1 = "cpu  200 0 150 900 10 0 0 0 0 0\ncpu0 100 0 75 450 5 0 0 0 0 0\n";
    let s0 = CpuSample::parse(t0).unwrap();
    let s1 = CpuSample::parse(t1).unwrap();
    let pct = s1.usage_percent_vs(&s0).expect("delta");
    // Provenance pinned: deltas are Estimated, raw samples are Measured.
    assert_eq!(pct.1, Provenance::Estimated);
    assert_eq!(s0.provenance, Provenance::Measured);
    // Aggregate percent in range [0,100]; time went forward so busy grew.
    let v = pct.0;
    assert!((0.0..=100.0).contains(&v), "percent {v}");
    assert!(v > 0.0, "busy ticks grew, must be > 0");
    // Counter wrap / sample order must never produce negative nonsense.
    let backwards = s0.usage_percent_vs(&s1).expect("delta");
    assert_eq!(
        backwards.0, 0.0,
        "no negative rates — clamp, don't fabricate"
    );
    // Identical samples → 0% busy (denominator guard).
    let same = s0.usage_percent_vs(&s0).unwrap();
    assert_eq!(same.0, 0.0);
}

// ---------- /proc/meminfo (memory/swap) ----------

#[test]
fn parses_real_meminfo_with_kib_semantics() {
    let txt = read("proc_meminfo_real.txt");
    let m = MemSample::parse(&txt).expect("parse /proc/meminfo");
    assert_eq!(m.provenance, Provenance::Measured);
    // This host really has ~7.45 GiB RAM (recorded fixture: 7806876 KiB).
    assert!(m.total_kib > 7 * 1024 * 1024, "total {} KiB", m.total_kib);
    assert!(
        m.available_kib > 0,
        "MemAvailable present on modern kernels"
    );
    assert!(m.free_kib > 0);
    assert!(
        m.swap_total_kib > 0 || m.swap_free_kib == 0,
        "swap fields cohere"
    );
    // used = total - available (kernel-recommended), never invented.
    assert_eq!(m.used_kib(), m.total_kib.saturating_sub(m.available_kib));
    // Missing MemAvailable (ancient kernels) → that field is honest zero, not guessed.
    let old = "MemTotal:       16000 kB\nMemFree:         8000 kB\nBuffers:          500 kB\nCached:           500 kB\nSwapTotal:            0 kB\nSwapFree:             0 kB\n";
    let mo = MemSample::parse(old).unwrap();
    assert_eq!(
        mo.available_kib, 0,
        "absent field stays absent, no fabrication"
    );
    assert_eq!(
        mo.used_kib(),
        16000 - (8000 + 500 + 500),
        "old-kernel fallback = total-(free+buffers+cached)"
    );
}

// ---------- /proc/loadavg + uptime ----------

#[test]
fn parses_real_loadavg_and_uptime_variants() {
    let l = LoadSample::parse(&read("proc_loadavg_real.txt")).expect("loadavg");
    assert_eq!(l.provenance, Provenance::Measured);
    assert!(l.one > 0.0 && l.one <= 10.0, "recorded 1m load {}", l.one);
    assert!(l.five >= 0.0 && l.fifteen >= 0.0);
    // BusyBox-style truncated loadavg (no running/total, no last pid).
    let bb = LoadSample::parse("0.10 0.20 0.30").unwrap();
    assert_eq!(bb.one, 0.10);
    assert_eq!(bb.fifteen, 0.30);
    // Garbage → Unavailable, never a fabricated 0.0 that looks measured.
    let bad = LoadSample::parse("not a loadavg");
    assert_eq!(
        bad, None,
        "unparsable loadavg must not become a fake sample"
    );
    // uptime parse: " 14:23:01 up 3 days,  4:02,  1 user,  load average: ..."
    let up = monitor_engine::parse_uptime(
        " 14:23:01 up 3 days,  4:02,  1 user,  load average: 0.42, 0.68, 0.38",
    );
    assert_eq!(
        up,
        Some((3 * 86400 + 4 * 3600 + 2 * 60, Provenance::Measured))
    );
    let up2 = monitor_engine::parse_uptime(
        " 10:00:00 up  5:55,  2 users,  load average: 1.00, 2.00, 3.00",
    );
    assert_eq!(up2, Some((5 * 3600 + 55 * 60, Provenance::Measured)));
}

// ---------- df -P -k (disk) ----------

#[test]
fn parses_real_df_output_gnu_and_busybox() {
    let rows = DiskRow::parse_df(&read("df_pk_real.txt")).expect("gnu df");
    assert!(!rows.is_empty());
    assert_eq!(rows[0].provenance, Provenance::Measured);
    // POSIX format: 6 columns; device names may contain spaces/odd chars —
    // the mount point is the LAST column, parsing must tolerate that.
    let root = rows.iter().find(|r| r.mount == "/").expect("root row");
    assert!(root.total_kib > 0 && root.capacity_pct <= 100);
    // Every row parses all six fields coherently.
    for r in &rows {
        assert!(r.total_kib >= r.used_kib, "{}: used > total", r.mount);
    }
    // BusyBox output has wider column padding but the same shape.
    let bb = DiskRow::parse_df(&read("df_pk_busybox.txt")).expect("busybox df");
    assert!(bb.iter().any(|r| r.mount == "/run"));
    // Odd device name with spaces (bind mounts, snap loops):
    let weird = "/dev/disk/by-ids/some weird thing 1024 500 524 50% /mnt/odd dir\n";
    let w = DiskRow::parse_df(weird).unwrap();
    assert_eq!(
        w.len(),
        1,
        "space-laden device+mount resolved from the right"
    );
    assert_eq!(w[0].mount, "/mnt/odd dir");
    assert_eq!(w[0].total_kib, 1024);
    // Header-only / garbage → empty result, callers classify Unavailable.
    assert!(
        DiskRow::parse_df("Filesystem 1024-blocks Used Available Capacity Mounted on\n")
            .unwrap()
            .is_empty()
    );
}

// ---------- /proc/net/dev (network) ----------

#[test]
fn parses_real_proc_net_dev_per_iface() {
    let s = NetSample::parse(&read("proc_net_dev_real.txt")).expect("net/dev");
    assert_eq!(s.provenance, Provenance::Measured);
    assert!(s.ifaces.contains_key("lo"), "loopback always present");
    let lo = &s.ifaces["lo"];
    assert!(
        lo.rx_bytes > 0 && lo.tx_bytes > 0,
        "this host has real loopback traffic"
    );
    // Two-char-padded iface names ("  eth0:") must not leak colons/spaces.
    for name in s.ifaces.keys() {
        assert!(
            !name.contains(':') && !name.starts_with(' '),
            "iface {name:?}"
        );
    }
    // Deltas: rate over an interval = Estimated; negative delta (counter
    // reset) clamps to 0, never fabricated negative bytes/s.
    let a = NetSample::parse("Inter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    lo: 1000 10 0 0 0 0 0 0 2000 20 0 0 0 0 0 0\n  eth0: 5000 50 0 0 0 0 0 0 6000 60 0 0 0 0 0 0\n").unwrap();
    let b = NetSample::parse("Inter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    lo: 3000 30 0 0 0 0 0 0 2600 26 0 0 0 0 0 0\n  eth0: 1000 10 0 0 0 0 0 0 7000 70 0 0 0 0 0 0\n").unwrap();
    let dt = std::time::Duration::from_secs(2);
    let (rates_map, rates_prov) = b.rate_vs(&a, dt).expect("rates");
    assert_eq!(rates_prov, Provenance::Estimated);
    let lo_r = &rates_map["lo"];
    assert_eq!(lo_r.rx_bps, 1000.0, "(3000-1000)/2s");
    assert_eq!(lo_r.tx_bps, 300.0, "(2600-2000)/2s");
    let eth_r = &rates_map["eth0"];
    assert_eq!(
        eth_r.rx_bps, 0.0,
        "rx counter went backwards → clamp 0, not negative"
    );
    assert_eq!(eth_r.tx_bps, 500.0, "(7000-6000)/2s");
}

// ---------- ps -eo (processes) ----------

#[test]
fn parses_real_ps_eo_explicit_format() {
    let rows = ProcRow::parse_ps(&read("ps_eo_real.txt")).expect("ps parse");
    assert!(rows.len() > 10, "recorded snapshot has many processes");
    assert_eq!(rows[0].provenance, Provenance::Measured);
    // Header is exactly the requested format; comm may contain spaces.
    let init = rows.iter().find(|r| r.pid == 1).expect("pid 1 row");
    assert_eq!(init.ppid, 0, "init's parent");
    assert_eq!(init.user, "root");
    assert!(init.cpu_pct >= 0.0 && init.mem_pct >= 0.0);
    // Every row has a non-empty comm.
    for r in &rows {
        assert!(!r.comm.is_empty());
    }
}

// ---------- OS info ----------

#[test]
fn parses_real_os_release_and_uname() {
    let os = monitor_engine::parse_os_release(&read("os_release_real.txt")).expect("os-release");
    assert!(os.contains_key("ID"), "ID key");
    assert!(os.contains_key("PRETTY_NAME"), "PRETTY_NAME key");
    // Quotes are stripped (PRETTY_NAME="Ubuntu 24.04.4 LTS").
    assert!(!os["PRETTY_NAME"].starts_with('"'));
    let kernel = monitor_engine::parse_uname_r(&read("uname_r_real.txt"));
    assert!(kernel.unwrap().contains('.'), "a.b.c kernel version shape");
}

// ---------- Snapshot: staleness + back-to-back suppression ----------

#[tokio::test]
async fn snapshot_classifies_stale_and_suppresses_back_to_back_polls() {
    // Stale: last-good age beyond threshold → class flips to Stale, values
    // are the LAST GOOD ones (better than fabrication).
    let s0 = Snapshot {
        cpu_pct: Some((50.0, Provenance::Measured)),
        load1: Some((0.5, Provenance::Measured)),
        mem_used_pct: Some((40.0, Provenance::Measured)),
        disk_rows: Vec::new(),
        net_rx_bps: Some((1000.0, Provenance::Estimated)),
        collected_at: std::time::Instant::now(),
    };
    let stale = s0.classify(
        std::time::Duration::from_secs(30),
        std::time::Duration::from_secs(10),
    );
    assert_eq!(stale.cpu_pct.as_ref().unwrap().1, Provenance::Stale);
    assert_eq!(
        stale.cpu_pct.as_ref().unwrap().0,
        50.0,
        "last-good value retained"
    );
    assert_eq!(stale.net_rx_bps.as_ref().unwrap().1, Provenance::Stale);
    // Fresh snapshot stays Measured/Estimated.
    let fresh = s0.classify(
        std::time::Duration::from_secs(30),
        std::time::Duration::from_secs(60),
    );
    assert_eq!(fresh.cpu_pct.as_ref().unwrap().1, Provenance::Measured);
    // Missing source → Unavailable survives reclassification.
    let s1 = Snapshot {
        load1: None,
        ..s0.clone()
    };
    let c = s1.classify(
        std::time::Duration::from_secs(30),
        std::time::Duration::from_secs(60),
    );
    assert!(c.load1.is_none() || c.load1.as_ref().unwrap().1 == Provenance::Unavailable);
    // Back-to-back suppression: polling twice within min_interval returns
    // the SAME cached snapshot (no thundering herd, no duplicate work).
    let poll_count = std::cell::Cell::new(0u32);
    let mut poller = monitor_engine::Poller::new(std::time::Duration::from_secs(5), |_profile| {
        poll_count.set(poll_count.get() + 1);
        Box::pin(async {
            Err(app_errors::AppError::new(
                app_errors::ErrorCode::Internal,
                "counting",
            ))
        })
    });
    let a = poller.poll_now("p1").await;
    let b = poller.poll_now("p1").await;
    assert_eq!(
        poll_count.get(),
        1,
        "second immediate poll served from cache"
    );
    assert_eq!(
        a.as_ref().err().map(|e| e.code),
        b.as_ref().err().map(|e| e.code)
    );
}

#[test]
fn composite_command_is_single_round_trip_per_poll() {
    // The poll command is ONE shell line (spec: minimize round-trips) that
    // touches every collector with explicit end-markers for parsing.
    let cmd = monitor_engine::composite_command();
    assert!(!cmd.contains('\n'), "single line, got {cmd:?}");
    for part in [
        "/proc/stat",
        "/proc/meminfo",
        "/proc/loadavg",
        "df -P -k",
        "/proc/net/dev",
        "/etc/os-release",
        "uname -r",
    ] {
        assert!(cmd.contains(part), "composite must include {part}: {cmd}");
    }
    // End markers make the chunked output splittable even when a command
    // is missing (BusyBox shells without $() nesting quirks).
    assert!(cmd.contains("RS-MON-END"), "explicit end markers");
}
