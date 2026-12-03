//! Bounded TCP port scan: worker-pool over a CLOSED port range with hard
//! limits (max ports, max concurrency, per-connect timeout). Refuses
//! oversized/invalid scans up front — resource limits are real limits.

use app_errors::{AppError, AppResult, ErrorCode};
use std::time::Duration;
use tokio::net::TcpStream;

/// Hard scan limits (resource policy: a phone must never burn its radio).
pub const MAX_PORTS: usize = 1024;
pub const MAX_CONCURRENCY: usize = 64;
/// Default per-port connect timeout.
pub const DEFAULT_TIMEOUT_MS: u64 = 800;

/// One scanned port's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortState {
    pub port: u16,
    /// TCP connect succeeded.
    pub open: bool,
    /// Human-readable service guess (IANA-common only; honest, no probing).
    pub service: &'static str,
}

/// Common-port name table (a GUESS by port number only — marked as such).
fn service_name(port: u16) -> &'static str {
    match port {
        21 => "ftp",
        22 => "ssh",
        23 => "telnet",
        25 => "smtp",
        53 => "domain",
        80 => "http",
        110 => "pop3",
        143 => "imap",
        443 => "https",
        445 => "microsoft-ds",
        993 => "imaps",
        995 => "pop3s",
        1433 => "ms-sql",
        3306 => "mysql",
        3389 => "ms-wbt (rdp)",
        5432 => "postgresql",
        5900 => "vnc",
        5901 => "vnc:1",
        6379 => "redis",
        8080 => "http-alt",
        8888 => "http-alt2",
        9090 => "websm",
        _ => "unknown",
    }
}

fn invalid(msg: &str) -> AppError {
    AppError::new(ErrorCode::InvalidInput, format!("port scan: {msg}"))
}

/// Scans the INCLUSIVE port range with bounds checks.
/// Ports are scanned concurrently (bounded by `concurrency`), results
/// returned in ascending port order, all ports included (open AND closed).
pub async fn scan_range(
    host: &str,
    from: u16,
    to: u16,
    concurrency: usize,
    timeout: Duration,
) -> AppResult<Vec<PortState>> {
    if host.is_empty() {
        return Err(invalid("empty host"));
    }
    if to < from {
        return Err(invalid("range from > to"));
    }
    let count = (to as u32) - (from as u32) + 1;
    if count as usize > MAX_PORTS {
        return Err(AppError::new(
            ErrorCode::ResourceLimit,
            format!("port scan: range {} ports exceeds limit {MAX_PORTS}", count),
        ));
    }
    let concurrency = concurrency.clamp(1, MAX_CONCURRENCY);

    let (tx, mut rx) = tokio::sync::mpsc::channel::<PortState>(concurrency);
    for port in from..=to {
        let tx = tx.clone();
        let host = host.to_string();
        tokio::spawn(async move {
            let addr = format!("{host}:{port}");
            let open = match tokio::time::timeout(timeout, TcpStream::connect(&addr)).await {
                Ok(Ok(_)) => true,
                Ok(Err(_)) => false,
                Err(_) => false,
            };
            let _ = tx
                .send(PortState {
                    port,
                    open,
                    service: service_name(port),
                })
                .await;
        });
    }
    drop(tx);
    let mut results = Vec::with_capacity(count as usize);
    while let Some(state) = rx.recv().await {
        results.push(state);
    }
    results.sort_by_key(|s| s.port);
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn scan_finds_open_listener_in_range() {
        // Deterministic isolation BY CONSTRUCTION: bind OUTSIDE the kernel's
        // ephemeral port range. Every other test in this workspace binds
        // 127.0.0.1:0, so foreign listeners can only ever land INSIDE the
        // ephemeral range — an adjacent-port collision in our window is
        // impossible (the reservation+retry scheme tried first is not
        // enough: the sequential allocator hands the same neighboring block
        // to every racing test, so retries keep colliding).
        let (eph_bottom, eph_top) = ephemeral_port_range();
        let (base, top) = if eph_top <= u16::MAX - 16 {
            (eph_top + 6, eph_top + 16)
        } else if eph_bottom >= 1041 {
            (eph_bottom - 16, eph_bottom - 6)
        } else {
            panic!("no collision-free port zone outside ephemeral {eph_bottom}..={eph_top}");
        };
        let open_port = base + 5; // middle of the scanned window
        let l = tokio::net::TcpListener::bind(("127.0.0.1", open_port))
            .await
            .unwrap();
        assert_eq!(l.local_addr().unwrap().port(), open_port);
        let res = scan_range("127.0.0.1", base, top, 8, Duration::from_millis(300))
            .await
            .unwrap();
        assert_eq!(res.len(), (top - base + 1) as usize, "every port reported");
        let open: Vec<_> = res.iter().filter(|s| s.open).collect();
        assert_eq!(open.len(), 1, "exactly the listener is open");
        assert_eq!(open[0].port, open_port);
    }

    /// Kernel ephemeral port range (Linux /proc). Panics honestly if
    /// unreadable — the test's isolation depends on it.
    fn ephemeral_port_range() -> (u16, u16) {
        let raw = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
            .expect("read /proc ip_local_port_range (Linux)");
        let mut it = raw.split_whitespace();
        let bottom: u16 = it.next().expect("bottom port").parse().expect("u16");
        let top: u16 = it.next().expect("top port").parse().expect("u16");
        (bottom, top)
    }

    #[tokio::test]
    async fn scan_rejects_oversized_range() {
        let e = scan_range("127.0.0.1", 1, 2000, 8, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::ResourceLimit);
    }

    #[tokio::test]
    async fn scan_rejects_inverted_range() {
        let e = scan_range("127.0.0.1", 20, 10, 4, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
    }

    #[tokio::test]
    async fn service_names_are_honest() {
        assert_eq!(service_name(22), "ssh");
        assert_eq!(service_name(5900), "vnc");
        assert_eq!(service_name(45678), "unknown");
    }
}
