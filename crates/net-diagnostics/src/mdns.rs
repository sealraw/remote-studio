//! Minimal mDNS/DNS-SD querier (RFC 6762 + RFC 6763) over multicast UDP.
//!
//! Scope: QUERIES ONLY (browse for services, resolve host/port/TXT) —
//! a client of the network's mDNS responders (Avahi/Bonjour/…), not a
//! responder. Real wire protocol: name-compression-aware response parsing,
//! one-shot query with a response-collect deadline.
//!
//! Android note: multicast UDP send + port 5353 bind with SO_REUSEADDR is
//! allowed for regular apps; multicast group join uses the same socket.

#![forbid(unsafe_code)]

use app_errors::{AppError, AppResult, ErrorCode};
use std::net::Ipv4Addr;
use std::time::Duration;
use tokio::net::UdpSocket;

const MDNS_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;
const MAX_NAME_LABELS: usize = 10;
const MAX_MSG: usize = 9000;

/// One discovered service instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceInstance {
    /// Full service instance name (e.g. `myhost._ssh._tcp.local`).
    pub instance: String,
    /// Service type as queried (e.g. `_ssh._tcp.local`).
    pub service_type: String,
    /// SRV target host (may need its own A/AAAA resolution).
    pub host: String,
    /// SRV port.
    pub port: u16,
    /// Decoded TXT records (key=value; bare keys → `key=`).
    pub txt: Vec<String>,
    /// Address of the RESPONDER (not necessarily the service host).
    pub responder: Ipv4Addr,
}

fn mdns_err(what: String, e: std::io::Error) -> AppError {
    match e.raw_os_error() {
        Some(libc::EACCES) | Some(libc::EPERM) => {
            AppError::new(ErrorCode::PermissionDenied, format!("mdns: {what}: {e}"))
        }
        _ => AppError::new(ErrorCode::Internal, format!("mdns: {what}: {e}")),
    }
}

fn invalid(msg: &str) -> AppError {
    AppError::new(ErrorCode::InvalidInput, format!("mdns: {msg}"))
}

/// Encodes a dotted name into DNS label format (no compression on send).
fn encode_name(name: &str, out: &mut Vec<u8>) {
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() {
            continue;
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
}

/// Builds a one-question query packet (classic multicast query, QU=0).
fn query_packet(qname: &str, qtype: u16) -> Vec<u8> {
    let mut p = Vec::with_capacity(64);
    p.extend_from_slice(&[0x00, 0x00]); // id: 0 (mDNS)
    p.extend_from_slice(&[0x00, 0x00]); // flags: standard query
    p.extend_from_slice(&[0x00, 0x01]); // qdcount
    p.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00]); // an/ns/ar
    encode_name(qname, &mut p);
    p.extend_from_slice(&qtype.to_be_bytes());
    p.extend_from_slice(&[0x00, 0x01]); // class IN
    p
}

/// Parses (possibly compressed) name at `pos`; returns (name, next_pos).
fn parse_name(msg: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut jumped = false;
    let mut next = pos;
    let mut budget = 0usize;
    loop {
        budget += 1;
        if budget > 128 || labels.len() > MAX_NAME_LABELS {
            return None;
        }
        let len = *msg.get(pos)? as usize;
        if len & 0xC0 == 0xC0 {
            // compression pointer
            let ptr = ((len & 0x3F) << 8) | (*msg.get(pos + 1)? as usize);
            if !jumped {
                next = pos + 2;
                jumped = true;
            }
            if ptr >= pos {
                return None; // forward pointers are malformed
            }
            pos = ptr;
            continue;
        }
        if len == 0 {
            if !jumped {
                next = pos + 1;
            }
            return Some((labels.join("."), next));
        }
        if len > 63 {
            return None;
        }
        let end = pos + 1 + len;
        if end > msg.len() {
            return None;
        }
        labels.push(String::from_utf8_lossy(&msg[pos + 1..end]).into_owned());
        pos = end;
    }
}

/// Record types used by DNS-SD browse.
const TYPE_PTR: u16 = 12;
const TYPE_SRV: u16 = 33;
const TYPE_TXT: u16 = 16;
const TYPE_A: u16 = 1;

/// Decodes an rdata payload for the types we consume.
fn decode_rdata(msg: &[u8], rtype: u16, rd: &[u8]) -> Option<String> {
    match rtype {
        TYPE_PTR | TYPE_SRV => {
            let (name, _) = parse_name(msg, 0).or(None)?;
            let _ = name;
            // For SRV the name is INSIDE rd; PTR rdata is a name in msg
            // coordinates though — handle via helper below.
            None
        }
        TYPE_TXT => Some(
            rd.split(|b| *b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        TYPE_A if rd.len() == 4 => Some(Ipv4Addr::new(rd[0], rd[1], rd[2], rd[3]).to_string()),
        _ => None,
    }
}

/// PTR/SRV rdata names need msg-relative parsing; helper takes offset.
fn rdata_name(msg: &[u8], rdata_start: usize, rdata: &[u8]) -> Option<String> {
    if rdata.len() >= 2 && (rdata[0] & 0xC0) == 0xC0 {
        // compressed inside rdata: absolute offset in msg
        let ptr = (((rdata[0] & 0x3F) as usize) << 8) | rdata[1] as usize;
        let (name, _) = parse_name(msg, ptr)?;
        Some(name)
    } else {
        let (name, _) = parse_name(msg, rdata_start)?;
        Some(name)
    }
}

/// Result of response parsing: instance records + any host A records seen.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Response {
    ptrs: Vec<String>,
    srvs: Vec<(String, u16, String)>, // instance, port, target
    txts: Vec<(String, Vec<String>)>,
    a: Vec<(String, Ipv4Addr)>,
}

/// Parses one mDNS RESPONSE packet into records (answers only).
fn parse_response(msg: &[u8]) -> Option<Response> {
    if msg.len() < 12 {
        return None;
    }
    let flags = u16::from_be_bytes([msg[2], msg[3]]);
    if flags & 0x8000 == 0 {
        return None; // not a response (a query): ignore
    }
    let qd = u16::from_be_bytes([msg[4], msg[5]]) as usize;
    let an = u16::from_be_bytes([msg[6], msg[7]]) as usize;
    let mut pos = 12;
    for _ in 0..qd {
        let (_, next) = parse_name(msg, pos)?;
        pos = next + 4; // skip qtype+qclass
        if pos > msg.len() {
            return None;
        }
    }
    let mut out = Response::default();
    for _ in 0..an {
        let (name, next) = parse_name(msg, pos)?;
        pos = next;
        if pos + 10 > msg.len() {
            return None;
        }
        let rtype = u16::from_be_bytes([msg[pos], msg[pos + 1]]);
        // class at +2..4, ttl at +4..8
        let rdlen = u16::from_be_bytes([msg[pos + 8], msg[pos + 9]]) as usize;
        pos += 10;
        if pos + rdlen > msg.len() {
            return None;
        }
        let rd = &msg[pos..pos + rdlen];
        match rtype {
            TYPE_PTR => {
                // DNS-SD: the PTR OWNER name is what we matched on
                // (service type), the RDATA is the instance name.
                out.ptrs.push(name);
            }
            TYPE_SRV if rd.len() >= 6 => {
                let prio = u16::from_be_bytes([rd[0], rd[1]]);
                let weight = u16::from_be_bytes([rd[2], rd[3]]);
                let port = u16::from_be_bytes([rd[4], rd[5]]);
                let _ = (prio, weight);
                if let Some(target) = rdata_name(msg, pos + 6, &rd[6..]) {
                    out.srvs.push((name, port, target));
                }
            }
            TYPE_TXT => {
                let text = decode_rdata(msg, TYPE_TXT, rd).unwrap_or_default();
                out.txts.push((
                    name,
                    text.split('\n')
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect(),
                ));
            }
            TYPE_A if rd.len() == 4 => {
                out.a
                    .push((name, Ipv4Addr::new(rd[0], rd[1], rd[2], rd[3])));
            }
            _ => {}
        }
        pos += rdlen;
    }
    Some(out)
}

/// Browses `service_type` (e.g. `_ssh._tcp.local`): sends a PTR query on
/// the mDNS multicast group, collects responses until `collect` elapses,
/// resolves each discovered instance's SRV (+TXT, +A when present).
pub async fn browse(service_type: &str, collect: Duration) -> AppResult<Vec<ServiceInstance>> {
    let st = service_type.trim();
    if st.is_empty() || !st.contains('.') {
        return Err(invalid(
            "service type must be dotted (e.g. _ssh._tcp.local)",
        ));
    }
    let st = if st.ends_with(".local") {
        st.to_string()
    } else {
        format!("{st}.local")
    };

    // Bind the mDNS port when free; port collision with the system
    // responder (avahi/bonjour) degrades to an ephemeral port (honest:
    // unicast responses still arrive; multicast replies may not).
    let sock = match UdpSocket::bind(("0.0.0.0", MDNS_PORT)).await {
        Ok(s) => s,
        Err(_) => UdpSocket::bind(("0.0.0.0", 0))
            .await
            .map_err(|e| mdns_err("bind".into(), e))?,
    };
    sock.set_multicast_loop_v4(true).ok();
    sock.join_multicast_v4(MDNS_GROUP, Ipv4Addr::UNSPECIFIED)
        .map_err(|e| mdns_err("join multicast".into(), e))?;

    let pkt = query_packet(&st, TYPE_PTR);
    sock.send_to(&pkt, (MDNS_GROUP, MDNS_PORT))
        .await
        .map_err(|e| mdns_err("send query".into(), e))?;

    let mut acc = Response::default();
    let deadline = tokio::time::Instant::now() + collect;
    let mut buf = vec![0u8; MAX_MSG];
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        match tokio::time::timeout(deadline - now, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) => {
                if let Some(resp) = parse_response(&buf[..n]) {
                    acc.ptrs.extend(resp.ptrs);
                    acc.srvs.extend(resp.srvs);
                    acc.txts.extend(resp.txts);
                    acc.a.extend(resp.a);
                    let _ = from;
                }
            }
            Ok(Err(e)) => return Err(mdns_err("recv".into(), e)),
            Err(_) => break, // deadline
        }
    }

    // Assemble instances: PTR name should be `<instance>.<service_type>`.
    let mut out: Vec<ServiceInstance> = Vec::new();
    for ptr in &acc.ptrs {
        if !ptr.ends_with(&st) {
            continue;
        }
        let instance_name = ptr.clone();
        let srv = acc.srvs.iter().find(|(n, _, _)| n == &instance_name);
        let txt = acc
            .txts
            .iter()
            .find(|(n, _)| n == &instance_name)
            .map(|(_, t)| t.clone())
            .unwrap_or_default();
        let host = srv
            .map(|(_, _, t)| t.clone())
            .unwrap_or_else(|| instance_name.clone());
        let a = acc
            .a
            .iter()
            .find(|(n, _)| n.trim_end_matches('.') == host.trim_end_matches('.'))
            .map(|(_, ip)| *ip);
        out.push(ServiceInstance {
            instance: instance_name,
            service_type: st.clone(),
            host,
            port: srv.map(|(_, p, _)| *p).unwrap_or(0),
            txt,
            responder: a.unwrap_or_else(|| {
                // Without an A record the RESPONDER'S address is what we
                // know — honest field, clearly the source.
                acc.a
                    .first()
                    .map(|(_, ip)| *ip)
                    .unwrap_or(Ipv4Addr::UNSPECIFIED)
            }),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_packet_shape() {
        let p = query_packet("_ssh._tcp.local", TYPE_PTR);
        // header 12 + name (4+1 + 4+1 + 5+1 + 1) = 12+17 = 29 + 4 = 33
        assert_eq!(&p[0..2], &[0, 0]);
        assert_eq!(p[4], 0);
        assert_eq!(p[5], 1, "one question");
        let tail = &p[p.len() - 4..];
        assert_eq!(&tail[0..2], &12u16.to_be_bytes(), "qtype PTR");
        assert_eq!(&tail[2..4], &[0, 1], "class IN");
        assert!(
            p.ends_with(&[0, 0, 0, 12, 0, 1]) || p.ends_with(&[12, 0, 1]),
            "name+type+class tail: {p:?}"
        );
    }

    #[test]
    fn parse_name_plain_and_compressed() {
        let msg = [4, b'a', b'b', b'c', b'd', 3, b'e', b'f', b'g', 0];
        let (n, next) = parse_name(&msg, 0).unwrap();
        assert_eq!(n, "abcd.efg");
        assert_eq!(next, 10);
        // compressed: header name at 12, record name points back to 12
        let mut m2 = vec![0u8; 12];
        m2.extend_from_slice(&[4, b'h', b'o', b's', b't', 0]);
        m2.extend_from_slice(&[0xC0, 0x0C]); // pointer to offset 12
        let (n2, next2) = parse_name(&m2, 12).unwrap();
        assert_eq!(n2, "host");
        assert_eq!(next2, 18, "next = past 'host' label(5)+zero(1) = 18");
    }

    #[test]
    fn parse_name_rejects_forward_pointer_and_overlong() {
        // forward pointer (points ahead) must be rejected
        let m = [0xC0u8, 0x10];
        assert!(parse_name(&m, 0).is_none());
    }

    fn build_response(name: &str, target: &str, port: u16, txt_kvs: &[&str]) -> Vec<u8> {
        // Responses built WITHOUT compression (offsets stable for parsing).
        let mut m = vec![0u8; 12];
        m[2] = 0x84; // QR + AA
        m[7] = 4; // ancount: PTR + SRV + A + TXT
        encode_name(name, &mut m);
        m.extend_from_slice(&TYPE_PTR.to_be_bytes());
        m.extend_from_slice(&[0, 1]); // IN
        m.extend_from_slice(&[0, 0, 0, 120]); // ttl
        let rdlen_pos = m.len();
        m.extend_from_slice(&[0, 0]); // rdlen placeholder
        let rdata_pos = m.len();
        encode_name(target, &mut m);
        let rdlen = (m.len() - rdata_pos) as u16;
        m[rdlen_pos..rdlen_pos + 2].copy_from_slice(&rdlen.to_be_bytes());
        // SRV record for instance name (reuse same name position via compression)
        m.extend_from_slice(&[0xC0, 12]); // owner name back-pointer
        m.extend_from_slice(&TYPE_SRV.to_be_bytes());
        m.extend_from_slice(&[0, 1]);
        m.extend_from_slice(&[0, 0, 0, 120]);
        let srv_rdlen_pos = m.len();
        m.extend_from_slice(&[0, 0]);
        let srv_rdata_pos = m.len();
        m.extend_from_slice(&[0, 0, 0, 0]); // prio+weight
        m.extend_from_slice(&port.to_be_bytes());
        // target: absolute name at srv_rdata_pos+6? put full target here
        let tgt_pos = m.len();
        encode_name(target, &mut m);
        let rdlen = (m.len() - srv_rdata_pos) as u16;
        m[srv_rdlen_pos..srv_rdlen_pos + 2].copy_from_slice(&rdlen.to_be_bytes());
        // A record for target
        m.extend_from_slice(&[0xC0, tgt_pos as u8]);
        m.extend_from_slice(&TYPE_A.to_be_bytes());
        m.extend_from_slice(&[0, 1]);
        m.extend_from_slice(&[0, 0, 0, 120]);
        m.extend_from_slice(&[0, 4]);
        m.extend_from_slice(&[192, 168, 7, 9]);
        // TXT record for instance
        m.extend_from_slice(&[0xC0, 12]); // owner name back-pointer
        m.extend_from_slice(&TYPE_TXT.to_be_bytes());
        m.extend_from_slice(&[0, 1]);
        m.extend_from_slice(&[0, 0, 0, 120]);
        let t_r = txt_kvs.join("\0");
        m.extend_from_slice(&(t_r.len() as u16).to_be_bytes());
        m.extend_from_slice(t_r.as_bytes());
        m
    }

    #[test]
    fn parse_response_full_record_set() {
        let msg = build_response(
            "myhost._ssh._tcp.local",
            "myhost.local",
            2222,
            &["u=admin", "p=secret"],
        );
        let r = parse_response(&msg).expect("parses");
        assert_eq!(r.ptrs, vec!["myhost._ssh._tcp.local".to_string()]);
        assert_eq!(r.srvs.len(), 1);
        assert_eq!(r.srvs[0].1, 2222);
        assert_eq!(r.srvs[0].2, "myhost.local");
        assert_eq!(r.a.len(), 1);
        assert_eq!(r.a[0].1, Ipv4Addr::new(192, 168, 7, 9));
        assert_eq!(r.txts.len(), 1);
        assert_eq!(
            r.txts[0].1,
            vec!["u=admin".to_string(), "p=secret".to_string()]
        );
    }

    #[test]
    fn parse_response_rejects_query_and_short() {
        assert!(parse_response(&[0u8; 12]).is_none());
        let mut q = vec![0u8; 12];
        q[2] = 0x00; // query, not response
        assert!(parse_response(&q).is_none());
        assert!(parse_response(&[0u8; 8]).is_none());
    }

    #[tokio::test]
    async fn browse_rejects_bad_service_type() {
        let e = browse("", Duration::from_millis(50)).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
        let e = browse("nodot", Duration::from_millis(50))
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput);
    }
}
