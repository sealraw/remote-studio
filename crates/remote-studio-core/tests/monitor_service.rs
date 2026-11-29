//! P7-01 host tests: MonitorService end-to-end over the real sshd fixture.
//!
//! Provenance honesty (monitoring-spec §11, binding): every metric carries
//! a class; Unavailable is surfaced as such, never fabricated. The service
//! reuses ONE parked SSH handle per profile (a fresh dial per poll would
//! cost a full handshake every interval).

use connection_manager::profile::{
    AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
    TransportConfig,
};
use monitor_engine::Provenance;
use remote_studio_core::monitor::MonitorService;
use std::sync::Arc;
use std::time::Duration;

fn runtime_for(dir: &std::path::Path) -> Arc<remote_studio_core::runtime::Runtime> {
    let rt = remote_studio_core::runtime::Runtime::init(dir.to_str().unwrap()).unwrap();
    rt.vault_create("monitor-test-pass").unwrap();
    Arc::new(rt)
}

fn password_profile(
    rt: &remote_studio_core::runtime::Runtime,
    name: &str,
    host: &str,
    port: u16,
    user: &str,
    password: &str,
) -> String {
    let secret_id = rt
        .vault()
        .store("password", name, password.as_bytes())
        .unwrap();
    let profile = ConnectionProfile::new(
        format!("77777777-8888-9999-aaaa-{:012}", port as u64),
        name.to_string(),
        HostSpec::parse(host).unwrap(),
        port,
        ProtocolType::Ssh,
        user.to_string(),
        AuthConfig::Password { secret_id },
        TransportConfig::Tcp,
        SecurityConfig::default(),
        TimeoutConfig::default(),
    )
    .unwrap();
    remote_studio_core::runtime::Runtime::profiles(rt)
        .save(&profile)
        .unwrap();
    profile.id
}

/// Explicit TOFU accept for the fixture host (same flow as P2-05).
fn confirm_fixture_host(rt: &remote_studio_core::runtime::Runtime) {
    use app_db::repo::WithDb;
    let repo = app_db::repo::known_hosts::KnownHostsRepo::new(rt.db().clone());
    let now_ms = 1_700_000_000_000i64;
    for row in repo.list().unwrap() {
        repo.confirm(&row.host, row.port, &row.key_type, now_ms)
            .unwrap();
    }
}

#[test]
fn monitor_service_polls_real_composite_with_provenance() {
    let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_for(dir.path());
    let pid = password_profile(
        &rt,
        "monitor svc",
        "127.0.0.1",
        sshd.port,
        sshd.user,
        &sshd.password,
    );

    // Fast interval: the test sleeps ~1.2 s between polls, far below the
    // 5 s production default, so each poll must really run.
    let svc =
        MonitorService::with_interval(rt.db().clone(), rt.vault_arc(), Duration::from_millis(500));

    // First poll: TOFU first-sight must pend (trust-pending), not connect.
    let pending = svc.poll(&pid, &TimeoutConfig::default());
    assert!(
        matches!(&pending, Err(e) if e.code == app_errors::ErrorCode::HostKeyRejected),
        "first poll must pend on the host key, got {pending:?}"
    );
    confirm_fixture_host(&rt);

    // First successful poll: CPU% is Unavailable (one /proc/stat sample is
    // not a rate) — honest, not a fabricated 0. Load/mem come from real
    // remote files.
    let snap = svc.poll(&pid, &TimeoutConfig::default()).expect("poll 1");
    assert!(
        matches!(&snap.cpu_pct, Some((_, Provenance::Unavailable))) || snap.cpu_pct.is_none(),
        "first poll cpu_pct must be Unavailable, got {:?}",
        snap.cpu_pct
    );
    assert!(
        matches!(&snap.load1, Some((_, Provenance::Measured))),
        "load1 must be measured from /proc/loadavg, got {:?}",
        snap.load1
    );
    assert!(
        matches!(&snap.mem_used_pct, Some((_, Provenance::Estimated))),
        "mem_used_pct is derived (Estimated), got {:?}",
        snap.mem_used_pct
    );
    assert!(
        !snap.disk_rows.is_empty(),
        "real sshd host has mount points in df -P -k"
    );

    // Second poll (interval elapsed): CPU% is now a real delta over the
    // previous sample → Estimated, within 0..=100.
    std::thread::sleep(Duration::from_millis(1200));
    let snap2 = svc.poll(&pid, &TimeoutConfig::default()).expect("poll 2");
    let (cpu, prov) = snap2.cpu_pct.expect("second poll must carry cpu_pct");
    assert_eq!(prov, Provenance::Estimated);
    assert!(
        (0.0..=100.0).contains(&cpu),
        "cpu% must be a sane percentage, got {cpu}"
    );
    // Net rate is a delta over the previous counters → Estimated.
    if let Some((_, net_prov)) = snap2.net_rx_bps {
        assert_eq!(net_prov, Provenance::Estimated);
    }

    // The parked handle is retained: a third poll reuses it (no dial storm
    // observable directly — but the handle must still work).
    std::thread::sleep(Duration::from_millis(1200));
    svc.poll(&pid, &TimeoutConfig::default()).expect("poll 3");
}

#[test]
fn monitor_service_suppresses_back_to_back_polls() {
    let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_for(dir.path());
    let pid = password_profile(
        &rt,
        "monitor suppression",
        "127.0.0.1",
        sshd.port,
        sshd.user,
        &sshd.password,
    );
    let svc = MonitorService::new(rt.db().clone(), rt.vault_arc());
    let cfg = TimeoutConfig::default();
    // TOFU first-sight pends (records the row); accept, then poll.
    let pending = svc.poll(&pid, &cfg);
    assert!(
        matches!(&pending, Err(e) if e.code == app_errors::ErrorCode::HostKeyRejected),
        "first poll must pend on the host key, got {pending:?}"
    );
    confirm_fixture_host(&rt);
    // Within the 5 s default interval the cached snapshot is returned —
    let first = svc.poll(&pid, &cfg).expect("first poll");
    // equal `collected_at` proves no second round trip happened.
    let second = svc.poll(&pid, &cfg).expect("suppressed poll");
    assert_eq!(
        first.collected_at, second.collected_at,
        "back-to-back poll must return the cached snapshot"
    );

    // Suppression window is configurable per service (test uses 100 ms).
    let fast =
        MonitorService::with_interval(rt.db().clone(), rt.vault_arc(), Duration::from_millis(100));
    let a = fast.poll(&pid, &cfg).expect("fast poll 1");
    std::thread::sleep(Duration::from_millis(150));
    let b = fast.poll(&pid, &cfg).expect("fast poll 2");
    assert_ne!(
        a.collected_at, b.collected_at,
        "after the interval elapsed a real poll must run"
    );
}

#[test]
fn monitor_service_unknown_profile_fails_honestly() {
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_for(dir.path());
    let svc = MonitorService::new(rt.db().clone(), rt.vault_arc());
    let err = svc
        .poll("no-such-profile", &TimeoutConfig::default())
        .unwrap_err();
    assert_eq!(err.code, app_errors::ErrorCode::NotFound);
}

#[test]
fn snapshot_staleness_flips_every_metric_to_stale() {
    // Unit-level: spec §11 — past the staleness threshold every metric
    // retains its last-good value but flips to Stale.
    let snap = monitor_engine::Snapshot {
        cpu_pct: Some((42.0, Provenance::Estimated)),
        load1: Some((1.5, Provenance::Measured)),
        mem_used_pct: Some((63.0, Provenance::Estimated)),
        disk_rows: vec![],
        net_rx_bps: Some((2048.0, Provenance::Estimated)),
        collected_at: std::time::Instant::now(),
    };
    let stale = snap.classify(Duration::from_secs(30), Duration::from_secs(10));
    for c in [
        stale.cpu_pct.as_ref().unwrap(),
        stale.load1.as_ref().unwrap(),
        stale.mem_used_pct.as_ref().unwrap(),
        stale.net_rx_bps.as_ref().unwrap(),
    ] {
        assert_eq!(
            c.1,
            Provenance::Stale,
            "value must be retained, class flipped"
        );
    }
    // Values unchanged — staleness never fabricates.
    assert_eq!(stale.cpu_pct.as_ref().unwrap().0, 42.0);
    assert_eq!(stale.load1.as_ref().unwrap().0, 1.5);
}

/// P7-05: helper — a snapshot with one controllable metric.
fn snap_with(
    cpu: Option<(f64, Provenance)>,
    mem: Option<(f64, Provenance)>,
) -> monitor_engine::Snapshot {
    monitor_engine::Snapshot {
        cpu_pct: cpu,
        load1: None,
        mem_used_pct: mem,
        disk_rows: vec![],
        net_rx_bps: None,
        collected_at: std::time::Instant::now(),
    }
}

fn disk_snap(mount: &str, pct: u8) -> monitor_engine::Snapshot {
    monitor_engine::Snapshot {
        cpu_pct: None,
        load1: None,
        mem_used_pct: None,
        disk_rows: vec![monitor_engine::DiskRow {
            fs: "/dev/sda1".into(),
            total_kib: 1000,
            used_kib: pct as u64 * 10,
            free_kib: (100 - pct as u64) * 10,
            capacity_pct: pct,
            mount: mount.into(),
            provenance: Provenance::Measured,
        }],
        net_rx_bps: None,
        collected_at: std::time::Instant::now(),
    }
}

fn thresholds(cpu: f64, mem: f64, disk: f64) -> remote_studio_core::monitor::AlertThresholds {
    remote_studio_core::monitor::AlertThresholds {
        cpu_pct: cpu,
        mem_pct: mem,
        disk_pct: disk,
    }
}

#[test]
fn alert_opens_on_second_consecutive_breach_only() {
    let bus = app_events::EventBus::new();
    let svc = MonitorService::new_db_only().with_bus(bus.clone());
    let mut sub = bus.subscribe(&[app_events::Category::Monitor]);

    let th = thresholds(90.0, 90.0, 95.0);
    // First breach: no event.
    let opened1 = svc.evaluate_alerts(
        "p1",
        &snap_with(Some((96.0, Provenance::Estimated)), None),
        &th,
    );
    assert!(
        opened1.is_empty(),
        "first breach must not open, got {opened1:?}"
    );
    // Second consecutive breach: exactly one AlertOpened.
    let opened2 = svc.evaluate_alerts(
        "p1",
        &snap_with(Some((97.0, Provenance::Estimated)), None),
        &th,
    );
    assert_eq!(opened2.len(), 1);
    assert!(
        matches!(&opened2[0], app_events::Event::Monitor(app_events::MonitorEvent::AlertOpened { metric, value_pct, threshold_pct, .. }) if metric == "cpu" && *value_pct == 97.0 && *threshold_pct == 90.0)
    );
    // Third breach while open: no repeated open (no flapping).
    let opened3 = svc.evaluate_alerts(
        "p1",
        &snap_with(Some((98.0, Provenance::Estimated)), None),
        &th,
    );
    assert!(
        opened3.is_empty(),
        "open alert must not re-open, got {opened3:?}"
    );

    // Published on the bus too (subscriber receives the one open).
    let got = sub.try_recv().unwrap().unwrap();
    assert!(matches!(
        got,
        app_events::Event::Monitor(app_events::MonitorEvent::AlertOpened { .. })
    ));
}

#[test]
fn alert_closes_after_two_consecutive_below() {
    let bus = app_events::EventBus::new();
    let svc = MonitorService::new_db_only().with_bus(bus.clone());
    let mut sub = bus.subscribe(&[app_events::Category::Monitor]);
    let th = thresholds(90.0, 90.0, 95.0);

    svc.evaluate_alerts(
        "p1",
        &snap_with(Some((95.0, Provenance::Estimated)), None),
        &th,
    );
    svc.evaluate_alerts(
        "p1",
        &snap_with(Some((95.0, Provenance::Estimated)), None),
        &th,
    );
    // One below: still open, no event.
    let c1 = svc.evaluate_alerts(
        "p1",
        &snap_with(Some((10.0, Provenance::Estimated)), None),
        &th,
    );
    assert!(
        c1.is_empty(),
        "single below-poll must not close, got {c1:?}"
    );
    // Second below: AlertClosed.
    let c2 = svc.evaluate_alerts(
        "p1",
        &snap_with(Some((12.0, Provenance::Estimated)), None),
        &th,
    );
    assert_eq!(c2.len(), 1);
    assert!(
        matches!(&c2[0], app_events::Event::Monitor(app_events::MonitorEvent::AlertClosed { metric, .. }) if metric == "cpu")
    );
    // Subsequent below: silence.
    let c3 = svc.evaluate_alerts(
        "p1",
        &snap_with(Some((13.0, Provenance::Estimated)), None),
        &th,
    );
    assert!(c3.is_empty());
    // Re-breach needs two consecutive breaches again (first is silent).
    let r1 = svc.evaluate_alerts(
        "p1",
        &snap_with(Some((99.0, Provenance::Estimated)), None),
        &th,
    );
    assert!(r1.is_empty());
    let r2 = svc.evaluate_alerts(
        "p1",
        &snap_with(Some((99.0, Provenance::Estimated)), None),
        &th,
    );
    assert_eq!(r2.len(), 1);
    assert!(matches!(
        &r2[0],
        app_events::Event::Monitor(app_events::MonitorEvent::AlertOpened { .. })
    ));
    let _ = sub.try_recv();
}

#[test]
fn alternating_breach_below_never_flips_alert_state() {
    let bus = app_events::EventBus::new();
    let svc = MonitorService::new_db_only().with_bus(bus.clone());
    let mut sub = bus.subscribe(&[app_events::Category::Monitor]);
    let th = thresholds(90.0, 90.0, 95.0);
    for _ in 0..8 {
        let hi = svc.evaluate_alerts(
            "p1",
            &snap_with(Some((97.0, Provenance::Estimated)), None),
            &th,
        );
        assert!(hi.is_empty(), "alternating must never open, got {hi:?}");
        let lo = svc.evaluate_alerts(
            "p1",
            &snap_with(Some((5.0, Provenance::Estimated)), None),
            &th,
        );
        assert!(lo.is_empty(), "alternating must never close, got {lo:?}");
    }
    assert!(sub.try_recv().is_none(), "no events for alternating values");
}

#[test]
fn mem_and_disk_alerts_evaluate_and_none_metrics_are_skipped() {
    let bus = app_events::EventBus::new();
    let svc = MonitorService::new_db_only().with_bus(bus.clone());
    let mut sub = bus.subscribe(&[app_events::Category::Monitor]);
    let th = thresholds(90.0, 90.0, 95.0);
    // Memory: two consecutive breaches open a `mem` alert.
    svc.evaluate_alerts(
        "p1",
        &snap_with(None, Some((92.0, Provenance::Estimated))),
        &th,
    );
    let mem_open = svc.evaluate_alerts(
        "p1",
        &snap_with(None, Some((93.0, Provenance::Estimated))),
        &th,
    );
    assert_eq!(mem_open.len(), 1);
    assert!(
        matches!(&mem_open[0], app_events::Event::Monitor(app_events::MonitorEvent::AlertOpened { metric, .. }) if metric == "mem")
    );
    // None metrics must not crash and must not evaluate.
    let none_eval = svc.evaluate_alerts("p1", &snap_with(None, None), &th);
    assert!(none_eval.is_empty());
    // Disk: worst mount 97% ≥ 95 → after two polls opens `disk:/data`.
    svc.evaluate_alerts("p2", &disk_snap("/data", 97), &th);
    let disk_open = svc.evaluate_alerts("p2", &disk_snap("/data", 98), &th);
    assert_eq!(disk_open.len(), 1);
    assert!(
        matches!(&disk_open[0], app_events::Event::Monitor(app_events::MonitorEvent::AlertOpened { metric, value_pct, .. }) if metric == "disk:/data" && *value_pct == 98.0)
    );
    let _ = sub.try_recv();
}

/// Review P2 fix: EVERY mount is its own FSM key. The old worst-row-only
/// evaluator froze `/`'s phase while `/data` was the maximum — `/`'s alert
/// could never close.
#[test]
fn every_mount_evaluates_and_closes_independently() {
    let svc = MonitorService::new_db_only();
    let th = thresholds(90.0, 90.0, 95.0);

    fn rows(r1: (u8, &str), r2: (u8, &str)) -> monitor_engine::Snapshot {
        let mk = |(pct, mount): (u8, &str)| monitor_engine::DiskRow {
            fs: "/dev/sda1".into(),
            total_kib: 1000,
            used_kib: pct as u64 * 10,
            free_kib: (100 - pct as u64) * 10,
            capacity_pct: pct,
            mount: mount.into(),
            provenance: Provenance::Measured,
        };
        monitor_engine::Snapshot {
            cpu_pct: None,
            load1: None,
            mem_used_pct: None,
            disk_rows: vec![mk(r1), mk(r2)],
            net_rx_bps: None,
            collected_at: std::time::Instant::now(),
        }
    }

    // `/` 96% (breaching) while `/data` 98% (breaching, the worst row).
    // The old code evaluated ONLY disk:/data → disk:/ stayed Idle forever.
    svc.evaluate_alerts("p3", &rows((96, "/"), (98, "/data")), &th);
    svc.evaluate_alerts("p3", &rows((96, "/"), (98, "/data")), &th);
    // `/` recovers (two consecutive below) while `/data` stays high.
    svc.evaluate_alerts("p3", &rows((10, "/"), (98, "/data")), &th);
    let close_slash = svc.evaluate_alerts("p3", &rows((10, "/"), (98, "/data")), &th);
    assert_eq!(close_slash.len(), 1);
    assert!(
        matches!(&close_slash[0], app_events::Event::Monitor(app_events::MonitorEvent::AlertClosed { metric, .. }) if metric == "disk:/"),
        "`/` must CLOSE after two below polls even while `/data` is the worst row, got {close_slash:?}"
    );
    // `/data` never evaluated below threshold → never emitted an event.
    // `/` breaches again: opens after two consecutive polls, independently.
    svc.evaluate_alerts("p3", &rows((97, "/"), (98, "/data")), &th);
    let reopen = svc.evaluate_alerts("p3", &rows((97, "/"), (98, "/data")), &th);
    assert_eq!(reopen.len(), 1);
    assert!(
        matches!(&reopen[0], app_events::Event::Monitor(app_events::MonitorEvent::AlertOpened { metric, .. }) if metric == "disk:/"),
        "`/` must open again independently of `/data`, got {reopen:?}"
    );
}
