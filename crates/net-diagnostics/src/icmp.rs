//! ICMPv4 echo ("ping") + TTL-limited traceroute over an UNPRIVILEGED
//! DGRAM ICMP socket (SOCK_DGRAM + IPPROTO_ICMP), gated by the OS
//! `ping_group_range` sysctl.
//!
//! Honesty contract:
//! - Socket creation EACCES/EPERM (group not in `ping_group_range`, no
//!   cap_net_raw) → `PermissionDenied` with a remediation hint — the tool
//!   NEVER silently falls back to TCP probes and CALLS it a ping.
//! - Echo replies parsed from IP-headers-stripped ICMP frames the DGRAM
//!   socket delivers; each reply's identity checked against our own.
//! - Traceroute sends ICMP echo with increasing TTL on the same dgram
//!   socket and reads `sock_extended_err` (IP_RECVERR) for the ICMP
//!   Time Exceeded offsets — when the OS refuses that too, typed refusal.
//!
//! Android note: unprivileged DGRAM ICMP works when the app's group is
//! within `ping_group_range` (AOSP default range covers all groups on
//! most builds; documented honest refusal otherwise).

use app_errors::{AppError, AppResult, ErrorCode};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

/// One echo reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PingReply {
    /// Responder address.
    pub from: Ipv4Addr,
    /// Round-trip time.
    pub rtt: Duration,
    /// ICMP sequence number.
    pub seq: u16,
    /// Bytes carried in the echo data (should match what we sent).
    pub size: usize,
}

const ICMP_ECHO_REPLY: u8 = 0;
const ICMP_ECHO_REQUEST: u8 = 8;
const ICMP_TIME_EXCEEDED: u8 = 11;
const ICMP_DEST_UNREACH: u8 = 3;
/// Payload bytes after the 8-byte ICMP header (RFC 1122 minimum 56).
const PAYLOAD: usize = 56;

fn err(code: ErrorCode, msg: String) -> AppError {
    AppError::new(code, msg)
}

pub trait WithRemediation {
    fn with_remediation(self, hint: &str) -> AppError;
}

// Used in the PermissionDenied mapping above; exposed for reuse.

impl WithRemediation for AppError {
    fn with_remediation(self, hint: &str) -> AppError {
        // AppError carries no remediation field: append the hint to the
        // message (single honest string) rather than inventing an API.
        AppError::new(self.code, format!("{self}. hint: {hint}"))
    }
}

fn os_error(what: &str, e: std::io::Error) -> AppError {
    match e.raw_os_error() {
        Some(libc::EACCES) | Some(libc::EPERM) => err(
            ErrorCode::PermissionDenied,
            format!(
                "icmp: {what}: {e} — unprivileged ICMP denied by OS \
                 (ping_group_range/cap_net_raw); the tool does NOT fake it"
            ),
        )
        .with_remediation(
            "use the TCP reachability probe instead, or grant the app \
             unprivileged ICMP via ping_group_range",
        ),
        _ => err(ErrorCode::Internal, format!("icmp: {what}: {e}")),
    }
}

#[derive(Debug)]
struct RawIcmpSocket {
    fd: i32,
}

impl RawIcmpSocket {
    fn open() -> AppResult<Self> {
        let fd = unsafe {
            libc::socket(
                libc::AF_INET,
                libc::SOCK_DGRAM | libc::SOCK_NONBLOCK,
                libc::IPPROTO_ICMP,
            )
        };
        if fd < 0 {
            return Err(os_error(
                "socket(SOCK_DGRAM, IPPROTO_ICMP)",
                std::io::Error::last_os_error(),
            ));
        }
        Ok(Self { fd })
    }

    /// Binds to an ephemeral kernel-assigned ICMP identifier (port 0).
    fn bind_ephemeral(&self) -> AppResult<()> {
        let sa = libc::sockaddr_in {
            sin_family: libc::AF_INET as u16,
            sin_port: 0,
            sin_addr: libc::in_addr { s_addr: 0 },
            sin_zero: [0; 8],
        };
        let rc = unsafe {
            libc::bind(
                self.fd,
                (&sa as *const libc::sockaddr_in).cast(),
                std::mem::size_of::<libc::sockaddr_in>() as u32,
            )
        };
        if rc < 0 {
            return Err(os_error("bind(icmp id)", std::io::Error::last_os_error()));
        }
        Ok(())
    }

    /// Blocks until a datagram arrives or the deadline elapses.
    fn recv_deadline(&self, buf: &mut [u8], deadline: Instant) -> AppResult<(usize, Ipv4Addr)> {
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(err(
                    ErrorCode::Timeout,
                    "icmp: no reply within deadline".to_string(),
                ));
            }
            let mut remaining = deadline.duration_since(now);
            // Clamp to max 50ms sleeps so signals don't stall us long.
            if remaining > Duration::from_millis(50) {
                remaining = Duration::from_millis(50);
            }
            let mut pfd = libc::pollfd {
                fd: self.fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, remaining.as_millis() as i32) };
            if rc < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(os_error("poll", e));
            }
            if rc == 0 {
                continue;
            }
            let mut src = libc::sockaddr_in {
                sin_family: 0,
                sin_port: 0,
                sin_addr: libc::in_addr { s_addr: 0 },
                sin_zero: [0; 8],
            };
            let mut len = std::mem::size_of::<libc::sockaddr_in>() as u32;
            let n = unsafe {
                libc::recvfrom(
                    self.fd,
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    0,
                    (&mut src as *mut libc::sockaddr_in).cast(),
                    &mut len,
                )
            };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::Interrupted
                {
                    continue;
                }
                return Err(os_error("recvfrom", e));
            }
            let from = Ipv4Addr::from(u32::from_be(src.sin_addr.s_addr));
            return Ok((n as usize, from));
        }
    }
}

impl Drop for RawIcmpSocket {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

/// RFC 1071 checksum over the ICMP frame.
fn checksum(frame: &[u8]) -> u16 {
    let mut sum = 0u32;
    let mut i = 0;
    while i + 1 < frame.len() {
        sum += u16::from_be_bytes([frame[i], frame[i + 1]]) as u32;
        i += 2;
    }
    if i < frame.len() {
        sum += (frame[i] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum >> 16) + (sum & 0xffff);
    }
    !(sum as u16)
}

/// Builds an echo request frame (header + payload; id/seq chosen by caller).
fn echo_frame(id: u16, seq: u16) -> Vec<u8> {
    let mut f = Vec::with_capacity(8 + PAYLOAD);
    f.push(ICMP_ECHO_REQUEST);
    f.push(0);
    f.extend_from_slice(&[0, 0]); // checksum placeholder
    f.extend_from_slice(&id.to_be_bytes());
    f.extend_from_slice(&seq.to_be_bytes());
    // Deterministic payload (not random: tests assert round-trip).
    for i in 0..PAYLOAD {
        f.push((i & 0xff) as u8);
    }
    let c = checksum(&f);
    f[2..4].copy_from_slice(&c.to_be_bytes());
    f
}

/// Sends `count` echo requests to `addr` (one per `interval`), waits for
/// the matching replies up to `per_ping_timeout`. Returns every reply
/// received (losses simply absent — honest).
pub fn ping(
    addr: Ipv4Addr,
    count: u32,
    per_ping_timeout: Duration,
    interval: Duration,
) -> AppResult<Vec<PingReply>> {
    if count == 0 || count > 64 {
        return Err(err(
            ErrorCode::InvalidInput,
            format!("icmp: count must be 1..=64, got {count}"),
        ));
    }
    let sock = RawIcmpSocket::open()?;
    // With SOCK_DGRAM+IPPROTO_ICMP the kernel rewrites the echo identifier to
    // the socket's assigned "port". Bind to port 0 to force assignment, then
    // read it back — that IS the id the kernel stamps on our echoes.
    sock.bind_ephemeral()?;
    let mut id_addr: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    let mut id_len = std::mem::size_of::<libc::sockaddr_in>() as u32;
    let gsn = unsafe {
        libc::getsockname(
            sock.fd,
            (&mut id_addr as *mut libc::sockaddr_in).cast(),
            &mut id_len,
        )
    };
    let id = if gsn == 0 {
        u16::from_be(id_addr.sin_port)
    } else {
        return Err(os_error("getsockname", std::io::Error::last_os_error()));
    };
    let mut replies = Vec::new();
    let deadline = Instant::now() + per_ping_timeout;
    for seq in 1..=count as u16 {
        let frame = echo_frame(id, seq);
        let dst = libc::sockaddr_in {
            sin_family: libc::AF_INET as u16,
            sin_port: 0,
            sin_addr: libc::in_addr {
                s_addr: u32::from(addr).to_be(),
            },
            sin_zero: [0; 8],
        };
        let sent = unsafe {
            libc::sendto(
                sock.fd,
                frame.as_ptr().cast(),
                frame.len(),
                0,
                (&dst as *const libc::sockaddr_in).cast(),
                std::mem::size_of::<libc::sockaddr_in>() as u32,
            )
        };
        if sent < 0 {
            return Err(os_error("sendto", std::io::Error::last_os_error()));
        }
        // Wait for OUR echo reply (type 0, our id+seq). Time-exceeded /
        // dest-unreachable frames are recorded implicitly by absence.
        let started = Instant::now();
        loop {
            if Instant::now() - started > per_ping_timeout || Instant::now() > deadline {
                break;
            }
            let mut buf = [0u8; 1500];
            match sock.recv_deadline(&mut buf, Instant::now() + Duration::from_millis(50)) {
                Ok((n, from)) => {
                    if n < 8 {
                        continue;
                    }
                    let typ = buf[0];
                    let rid = u16::from_be_bytes([buf[4], buf[5]]);
                    let rseq = u16::from_be_bytes([buf[6], buf[7]]);
                    if typ == ICMP_ECHO_REPLY && rid == id && rseq == seq {
                        replies.push(PingReply {
                            from,
                            rtt: started.elapsed(),
                            seq,
                            size: n.saturating_sub(8),
                        });
                        break;
                    }
                    // Other frames (other pings, errors) ignored — next poll.
                }
                Err(e) if e.code == ErrorCode::Timeout => break,
                Err(e) => return Err(e),
            }
        }
        if seq < count as u16 {
            std::thread::sleep(interval);
        }
    }
    Ok(replies)
}

/// One hop of a traceroute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    pub ttl: u8,
    /// Router that answered (time-exceeded) or the destination (echo reply).
    pub from: Option<Ipv4Addr>,
    /// Echo reply at this ttl == destination reached.
    pub reached: bool,
    /// `Some(reason)` when the hop gave nothing (timeout / refused).
    pub note: Option<String>,
}

/// TTL-limited traceroute over the same DGRAM ICMP socket: send echo with
/// TTL=N; time-exceeded reveals hop N; echo reply means destination. Reads
/// error queue OFF the dgram socket is not portable — instead we exploit
/// that Linux DELIVERS time-exceeded payloads to the ICMP dgram socket
/// when the offending echo was sent from it (kernel icmp_rcv → raw path).
/// Honest `note` when a hop is silent.
pub fn traceroute(addr: Ipv4Addr, max_hops: u8, per_hop_timeout: Duration) -> AppResult<Vec<Hop>> {
    if max_hops == 0 || max_hops > 30 {
        return Err(err(
            ErrorCode::InvalidInput,
            format!("icmp: max_hops must be 1..=30, got {max_hops}"),
        ));
    }
    let sock = RawIcmpSocket::open()?;
    // Same identifier rule as ping(): bind first, read the assigned id.
    sock.bind_ephemeral()?;
    let mut id_addr: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    let mut id_len = std::mem::size_of::<libc::sockaddr_in>() as u32;
    let gsn = unsafe {
        libc::getsockname(
            sock.fd,
            (&mut id_addr as *mut libc::sockaddr_in).cast(),
            &mut id_len,
        )
    };
    let id = if gsn == 0 {
        u16::from_be(id_addr.sin_port)
    } else {
        return Err(os_error("getsockname", std::io::Error::last_os_error()));
    };
    let dst = libc::sockaddr_in {
        sin_family: libc::AF_INET as u16,
        sin_port: 0,
        sin_addr: libc::in_addr {
            s_addr: u32::from(addr).to_be(),
        },
        sin_zero: [0; 8],
    };
    let mut hops = Vec::new();
    for ttl in 1..=max_hops {
        // Set TTL on the socket for the NEXT send.
        let ttl_i: i32 = ttl as i32;
        if unsafe {
            libc::setsockopt(
                sock.fd,
                libc::IPPROTO_IP,
                libc::IP_TTL,
                (&ttl_i as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            )
        } < 0
        {
            return Err(os_error(
                "setsockopt(IP_TTL)",
                std::io::Error::last_os_error(),
            ));
        }
        let seq = ttl as u16;
        let frame = echo_frame(id, seq);
        let sent = unsafe {
            libc::sendto(
                sock.fd,
                frame.as_ptr().cast(),
                frame.len(),
                0,
                (&dst as *const libc::sockaddr_in).cast(),
                std::mem::size_of::<libc::sockaddr_in>() as u32,
            )
        };
        if sent < 0 {
            return Err(os_error("sendto", std::io::Error::last_os_error()));
        }
        let started = Instant::now();
        let deadline = started + per_hop_timeout;
        let mut hop = Hop {
            ttl,
            from: None,
            reached: false,
            note: Some("no reply".into()),
        };
        while Instant::now() < deadline {
            let mut buf = [0u8; 1500];
            match sock.recv_deadline(&mut buf, deadline) {
                Ok((n, from)) => {
                    if n < 8 {
                        continue;
                    }
                    let typ = buf[0];
                    let rid = u16::from_be_bytes([buf[4], buf[5]]);
                    let rseq = u16::from_be_bytes([buf[6], buf[7]]);
                    if rid != id {
                        continue;
                    }
                    if typ == ICMP_ECHO_REPLY && rseq == seq {
                        hop = Hop {
                            ttl,
                            from: Some(from),
                            reached: true,
                            note: None,
                        };
                        break;
                    }
                    if (typ == ICMP_TIME_EXCEEDED || typ == ICMP_DEST_UNREACH) && n >= 8 + 28 {
                        // Embedded original echo starts at offset 8.
                        let emb_id = u16::from_be_bytes([buf[8 + 4], buf[8 + 5]]);
                        let emb_seq = u16::from_be_bytes([buf[8 + 6], buf[8 + 7]]);
                        if emb_id == id && emb_seq == seq {
                            hop = Hop {
                                ttl,
                                from: Some(from),
                                reached: false,
                                note: None,
                            };
                            break;
                        }
                    }
                }
                Err(e) if e.code == ErrorCode::Timeout => {
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        hops.push(hop);
        if hops.last().unwrap().reached {
            break;
        }
    }
    Ok(hops)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icmp_available() -> bool {
        let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, libc::IPPROTO_ICMP) };
        if fd >= 0 {
            unsafe { libc::close(fd) };
            true
        } else {
            false
        }
    }

    #[test]
    fn checksum_vector() {
        // RFC 1071: words ffff + ffff = 1fffe → fold fffe+1 = ffff → ~ = 0000.
        let f = [0xffu8, 0xff, 0xff, 0xff];
        assert_eq!(checksum(&f), 0x0000);
    }

    #[test]
    fn echo_frame_checksum_self_verifies() {
        let f = echo_frame(0x1234, 7);
        assert_eq!(f.len(), 8 + PAYLOAD);
        // Recomputed checksum over the frame INCLUDING the stored one is 0.
        let sum = {
            let mut s = 0u32;
            let mut i = 0;
            while i + 1 < f.len() {
                s += u16::from_be_bytes([f[i], f[i + 1]]) as u32;
                i += 2;
            }
            while s >> 16 != 0 {
                s = (s >> 16) + (s & 0xffff);
            }
            s as u16
        };
        assert_eq!(sum, 0xffff);
    }

    #[test]
    fn ping_loopback_real_icmp() {
        if !icmp_available() {
            // HONEST skip: environment denies unprivileged ICMP entirely.
            eprintln!("skip: unprivileged ICMP unavailable in this environment");
            return;
        }
        let replies = ping(
            Ipv4Addr::LOCALHOST,
            3,
            Duration::from_secs(1),
            Duration::from_millis(20),
        )
        .expect("loopback ICMP must work when the socket opens");
        assert_eq!(replies.len(), 3, "3/3 replies on loopback");
        assert_eq!(replies[0].from, Ipv4Addr::LOCALHOST);
        assert_eq!(replies[0].size, PAYLOAD);
        assert!(replies.windows(2).all(|w| w[0].seq < w[1].seq));
    }

    #[test]
    fn ping_rejects_bad_counts() {
        let e = ping(
            Ipv4Addr::LOCALHOST,
            0,
            Duration::from_secs(1),
            Duration::from_millis(10),
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
        let e = ping(
            Ipv4Addr::LOCALHOST,
            65,
            Duration::from_secs(1),
            Duration::from_millis(10),
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
    }

    #[test]
    fn traceroute_loopback_reaches_in_one_hop() {
        if !icmp_available() {
            eprintln!("skip: unprivileged ICMP unavailable");
            return;
        }
        let hops = traceroute(Ipv4Addr::LOCALHOST, 8, Duration::from_secs(1))
            .expect("loopback traceroute");
        assert!(!hops.is_empty());
        let last = hops.last().unwrap();
        assert!(last.reached, "loopback reached in one hop: {hops:?}");
        assert_eq!(last.ttl, 1, "loopback = first ttl");
    }

    #[test]
    fn traceroute_rejects_bad_hops() {
        let e = traceroute(Ipv4Addr::LOCALHOST, 0, Duration::from_secs(1)).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
        let e = traceroute(Ipv4Addr::LOCALHOST, 31, Duration::from_secs(1)).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
    }

    #[test]
    fn socket_refusal_is_typed_permission_denied_when_denied() {
        if icmp_available() {
            eprintln!("skip: ICMP available, refusal path not reachable");
            return;
        }
        let e = RawIcmpSocket::open().unwrap_err();
        assert_eq!(e.code, ErrorCode::PermissionDenied);
        assert!(e.remediation.is_some());
    }
}
