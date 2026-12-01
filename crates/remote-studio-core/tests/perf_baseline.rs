//! P9-01 perf baseline harness — RUN EXPLICITLY (`--ignored --nocapture`);
//! not part of CI. Three honest, host-run measurements against the same
//! primitives the app uses:
//! 1. `Runtime::init` cold startup (migrations 0001–0007, def registry,
//!    service wiring) — the per-process startup path.
//! 2. SSH dial+auth latency to a real sshd (the `dial_for_profile_with_timeouts`
//!    path every terminal/monitor/automation dial takes).
//! 3. Resident-memory footprint: RSS delta across init and a live SFTP session.
//!
//! Numbers are recorded in the SDD ledger per milestone (M32 baseline, M33
//! before/after per optimization).

use connection_manager::profile::{
    AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
    TransportConfig,
};
use remote_studio_core::runtime::Runtime;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn rss_kib() -> i64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    for line in status.lines() {
        if let Some(v) = line.strip_prefix("VmRSS:") {
            return v
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
        }
    }
    0
}

fn stats(samples: &[Duration]) -> String {
    let mut ms: Vec<f64> = samples.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
    ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = ms.len();
    let (p50, p95, max) = (
        ms[n / 2],
        ms[((n as f64) * 0.95).ceil() as usize - 1],
        ms[n - 1],
    );
    format!("n={} p50={p50:.1}ms p95={p95:.1}ms max={max:.1}ms", n)
}

fn runtime_in(dir: &std::path::Path) -> Arc<Runtime> {
    let rt = Runtime::init(dir.to_str().unwrap()).unwrap();
    rt.vault_create("perf-pass").unwrap();
    Arc::new(rt)
}

#[test]
#[ignore = "perf baseline: run explicitly with --ignored --nocapture"]
fn perf_runtime_init_cold_startup() {
    // Warm once so allocator/FS caches reflect steady-state, then measure
    // fresh workspaces (each pays full migrations + defs + services).
    let warm = tempfile::tempdir().unwrap();
    let _ = runtime_in(warm.path());

    let mut samples = Vec::new();
    for _ in 0..10 {
        let dir = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let rt = Runtime::init(dir.path().to_str().unwrap()).unwrap();
        rt.vault_create("perf-pass").unwrap();
        samples.push(t.elapsed());
    }
    println!("runtime.init cold: {}", stats(&samples));
}

#[test]
#[ignore = "perf baseline: run explicitly with --ignored --nocapture"]
fn perf_ssh_dial_auth_latency() {
    let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_in(dir.path());
    let secret_id = rt
        .vault()
        .store("password", "perf", sshd.password.as_bytes())
        .unwrap();
    let profile = ConnectionProfile::new(
        "99999999-9999-9999-9999-999999999999".to_string(),
        "perf dial".to_string(),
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

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    // TOFU first dial (pends on host key), confirm, then measure fresh dials.
    let _ = runtime
        .block_on(ssh_engine::SshEngine::dial_for_profile_with_timeouts(
            &profile,
            rt.db().clone(),
            rt.vault_arc(),
            &profile.timeouts,
        ))
        .err();
    {
        use app_db::repo::WithDb;
        let repo = app_db::repo::known_hosts::KnownHostsRepo::new(rt.db().clone());
        for row in repo.list().unwrap() {
            if row.port == sshd.port {
                repo.confirm(&row.host, row.port, &row.key_type, 1_700_000_000_000)
                    .unwrap();
            }
        }
    }

    let mut samples = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        let handle = runtime
            .block_on(ssh_engine::SshEngine::dial_for_profile_with_timeouts(
                &profile,
                rt.db().clone(),
                rt.vault_arc(),
                &profile.timeouts,
            ))
            .expect("dial");
        samples.push(t.elapsed());
        // Full disconnect before the next sample: measure the complete
        // dial+auth+handshake cycle, not overlapped TCP setups.
        runtime
            .block_on(handle.disconnect(russh::Disconnect::ByApplication, "perf done", ""))
            .ok();
    }
    println!("ssh dial+auth (fresh dial): {}", stats(&samples));
}

#[test]
#[ignore = "perf baseline: run explicitly with --ignored --nocapture"]
fn perf_memory_footprint() {
    let base = rss_kib();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_in(dir.path());
    let after_init = rss_kib();

    let sshd = ssh_engine::SshdFixture::spawn().expect("sshd fixture");
    let secret_id = rt
        .vault()
        .store("password", "perf", sshd.password.as_bytes())
        .unwrap();
    let profile = ConnectionProfile::new(
        "88888888-8888-8888-8888-888888888888".to_string(),
        "perf mem".to_string(),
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
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let _ = runtime
        .block_on(ssh_engine::SshEngine::dial_for_profile_with_timeouts(
            &profile,
            rt.db().clone(),
            rt.vault_arc(),
            &profile.timeouts,
        ))
        .err();
    {
        use app_db::repo::WithDb;
        let repo = app_db::repo::known_hosts::KnownHostsRepo::new(rt.db().clone());
        for row in repo.list().unwrap() {
            if row.port == sshd.port {
                repo.confirm(&row.host, row.port, &row.key_type, 1_700_000_000_000)
                    .unwrap();
            }
        }
    }
    let handle = runtime
        .block_on(ssh_engine::SshEngine::dial_for_profile_with_timeouts(
            &profile,
            rt.db().clone(),
            rt.vault_arc(),
            &profile.timeouts,
        ))
        .expect("dial");
    let session = sftp_engine::SftpEngine::new();
    let sftp = runtime
        .block_on(session.open(&profile, rt.db().clone(), rt.vault_arc()))
        .expect("sftp");
    let entries = runtime
        .block_on(sftp.session().read_dir("."))
        .expect("list");
    let mut count = 0usize;
    for _entry in entries {
        count += 1;
    }
    let _ = count;
    let with_session = rss_kib();
    runtime
        .block_on(handle.disconnect(russh::Disconnect::ByApplication, "perf done", ""))
        .ok();
    runtime.block_on(session.close(&profile.id)).ok();

    println!(
        "rss: base={base} KiB | +runtime.init={:+} KiB | +ssh+sftp session={:+} KiB",
        after_init - base,
        with_session - after_init
    );
}
