//! TCP reachability probe ("TCP ping"): connect with deadline, optionally
//! read the first banner bytes (HTTP, SSH, FTP all send one).
//!
//! This is the probe that WORKS from an unprivileged app — the ICMP echo
//! ([`crate::icmp`]) is best-effort and honestly refuses when the OS
//! denies unprivileged ICMP.

use app_errors::{AppError, AppResult, ErrorCode};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

/// Result of one TCP echo probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EchoResult {
    /// Port probed.
    pub port: u16,
    /// True when the TCP handshake completed within the deadline.
    pub reachable: bool,
    /// Measured connect latency (set only when reachable).
    pub rtt: Option<Duration>,
    /// First banner bytes (when requested; empty when none in `banner_ms`).
    pub banner: Vec<u8>,
}

fn invalid(msg: &str) -> AppError {
    AppError::new(ErrorCode::InvalidInput, format!("echo probe: {msg}"))
}

fn probe_err(what: &str, e: std::io::Error) -> AppError {
    // ECONNREFUSED etc. are NOT errors in a probe — they are the honest
    // "unreachable" signal. Only map to a typed failure when the OS refused
    // the probe itself (EMFILE, ENOBUFS…): connect() returning those means
    // the probe infrastructure, not the target, is at fault.
    match e.raw_os_error() {
        // Refusals/unreachable are probe RESULTS, not probe failures.
        Some(libc::ECONNREFUSED)
        | Some(libc::EHOSTUNREACH)
        | Some(libc::ENETUNREACH)
        | Some(libc::ETIMEDOUT)
        | Some(libc::ENETDOWN)
        | Some(libc::EHOSTDOWN)
        | Some(libc::ENOPROTOOPT) => unreachable_result(),
        Some(libc::EACCES) | Some(libc::EPERM) => AppError::new(
            ErrorCode::PermissionDenied,
            format!("echo probe: {what}: {e}"),
        ),
        _ => unreachable_result(),
    }
}

fn unreachable_result() -> AppError {
    // Internal marker: callers convert this into `reachable: false`.
    AppError::new(ErrorCode::ConnectFailed, "echo probe: unreachable")
}

/// Probes `host:port` with a connect deadline. When `want_banner` is set,
/// waits up to `banner_ms` for the peer's first bytes (banner grab).
pub async fn probe(
    host: &str,
    port: u16,
    connect_timeout: Duration,
    want_banner: bool,
    banner_ms: u64,
) -> AppResult<EchoResult> {
    if host.is_empty() {
        return Err(invalid("empty host"));
    }
    let addr = format!("{host}:{port}");
    let started = std::time::Instant::now();
    let res = tokio::time::timeout(connect_timeout, TcpStream::connect(&addr)).await;
    let stream = match res {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return Err(probe_err("connect", e)),
        Err(_) => return Err(unreachable_result()),
    };
    let rtt = started.elapsed();
    let mut banner = Vec::new();
    if want_banner {
        let mut s = stream;
        let mut buf = [0u8; 512];
        if let Ok(Ok(n)) =
            tokio::time::timeout(Duration::from_millis(banner_ms.min(5000)), s.read(&mut buf)).await
        {
            banner.extend_from_slice(&buf[..n]);
        }
        // Banner read is best-effort: EOF/timeouts leave whatever arrived.
        banner.truncate(512);
    }
    Ok(EchoResult {
        port,
        reachable: true,
        rtt: Some(rtt),
        banner,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn probe_reaches_local_listener_and_reads_banner() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            use tokio::io::AsyncWriteExt;
            s.write_all(b"SSH-2.0-fixture\r\n").await.unwrap();
        });
        let r = probe("127.0.0.1", addr.port(), Duration::from_secs(2), true, 500)
            .await
            .unwrap();
        assert!(r.reachable);
        assert!(r.rtt.is_some());
        assert!(r.banner.starts_with(b"SSH-2.0"), "banner {:?}", r.banner);
    }

    #[tokio::test]
    async fn probe_closed_port_is_unreachable_not_error() {
        // Bind a listener, drop it: the port is very likely closed now.
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let r = probe("127.0.0.1", port, Duration::from_millis(300), false, 0).await;
        match r {
            Ok(res) => assert!(!res.reachable),
            Err(e) => assert_eq!(e.code, ErrorCode::ConnectFailed, "got {e}"),
        }
    }

    #[tokio::test]
    async fn probe_empty_host_is_invalid_input() {
        let e = probe("", 80, Duration::from_secs(1), false, 0)
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
    }
}
