//! DNS lookups through the system resolver (`tokio::net::lookup_host`).
//!
//! The resolver here is the OS one (getaddrinfo under the hood): exactly
//! what a phone app has without bundling a DNS stack. Failures map to
//! typed errors; NXDOMAIN-style failures are `NotFound`.

use app_errors::{AppError, AppResult, ErrorCode};
use std::net::IpAddr;
use tokio::net::lookup_host;

/// Resolved addresses for one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsResult {
    /// The queried name.
    pub name: String,
    /// All addresses the resolver returned (A + AAAA, order as resolver).
    pub addrs: Vec<IpAddr>,
}

fn dns_err(what: &str, e: std::io::Error) -> AppError {
    // getaddrinfo folds every resolution failure (incl. NXDOMAIN) into
    // "failed to lookup address information" — surface the OS message
    // verbatim (honest) with a NotFound code for the UI.
    AppError::new(ErrorCode::NotFound, format!("dns: {what}: {e}"))
}

/// Resolves `name` (host[:port] form accepted; port defaults to 0 if absent
/// but any port value is ignored — only the IP list is the result).
pub async fn resolve(name: &str) -> AppResult<DnsResult> {
    if name.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidInput,
            "dns: empty name".to_string(),
        ));
    }
    let probe = if name.contains(':') && !name.starts_with('[') {
        name.to_string()
    } else {
        format!("{name}:0")
    };
    let addrs = lookup_host(&probe)
        .await
        .map_err(|e| dns_err(name, e))?
        .map(|sa| sa.ip())
        .collect::<Vec<_>>();
    Ok(DnsResult {
        name: name.to_string(),
        addrs,
    })
}

/// Reverse lookup (PTR through the system resolver): resolves the name of
/// a socket address. Honest NotFound when the resolver has none.
pub async fn reverse(ip: IpAddr) -> AppResult<String> {
    // libc getnameinfo with NI_NAMEREQD on a blocking thread: the honest
    // system-resolver reverse lookup (tokio exposes no lookup_addr).
    let host = tokio::task::spawn_blocking(move || {
        let sa = libc::sockaddr_in {
            sin_family: libc::AF_INET as u16,
            sin_port: 0,
            sin_addr: libc::in_addr {
                s_addr: match ip {
                    IpAddr::V4(v4) => u32::from(v4).to_be(),
                    IpAddr::V6(_) => {
                        return Err(dns_err(
                            "reverse: v6",
                            std::io::Error::new(
                                std::io::ErrorKind::Unsupported,
                                "unsupported family",
                            ),
                        ))
                    }
                },
            },
            sin_zero: [0; 8],
        };
        let mut host_buf = [0u8; 256];
        let mut serv_buf = [0u8; 32];
        let rc = unsafe {
            // glibc: every length is socklen_t; bionic (libc 0.2 android
            // binding): buffer lengths are size_t, address length socklen_t.
            #[cfg(target_os = "android")]
            {
                libc::getnameinfo(
                    (&sa as *const libc::sockaddr_in).cast(),
                    std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                    host_buf.as_mut_ptr().cast(),
                    host_buf.len(),
                    serv_buf.as_mut_ptr().cast(),
                    serv_buf.len(),
                    libc::NI_NAMEREQD,
                )
            }
            #[cfg(not(target_os = "android"))]
            {
                libc::getnameinfo(
                    (&sa as *const libc::sockaddr_in).cast(),
                    std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                    host_buf.as_mut_ptr().cast(),
                    host_buf.len() as libc::socklen_t,
                    serv_buf.as_mut_ptr().cast(),
                    serv_buf.len() as libc::socklen_t,
                    libc::NI_NAMEREQD,
                )
            }
        };
        if rc != 0 {
            return Err(dns_err(
                "reverse",
                std::io::Error::new(std::io::ErrorKind::NotFound, "no PTR for address"),
            ));
        }
        let len = host_buf
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(host_buf.len());
        Ok(String::from_utf8_lossy(&host_buf[..len]).into_owned())
    })
    .await
    .map_err(|e| AppError::new(ErrorCode::Internal, format!("dns: reverse join: {e}")))?;
    host
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resolves_localhost() {
        let r = resolve("localhost").await.unwrap();
        assert!(
            r.addrs.contains(&IpAddr::from([127, 0, 0, 1])),
            "addrs {:?}",
            r.addrs
        );
    }

    #[tokio::test]
    async fn resolve_numeric_ipv4_is_identity() {
        let r = resolve("127.0.0.1").await.unwrap();
        assert_eq!(r.addrs, vec![IpAddr::from([127, 0, 0, 1])]);
    }

    #[tokio::test]
    async fn unknown_name_is_typed_notfound() {
        // RFC 6761: .invalid TLD NEVER resolves (guaranteed NXDOMAIN).
        let e = resolve("nonexistent.invalid").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::NotFound, "got {e}");
    }

    #[tokio::test]
    async fn empty_name_invalid() {
        let e = resolve("").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
    }

    #[tokio::test]
    async fn reverse_lookup_localhost() {
        let name = reverse(IpAddr::from([127, 0, 0, 1])).await.unwrap();
        assert!(!name.is_empty(), "localhost PTR should resolve");
    }
}
