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
