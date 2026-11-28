//! TLS inspection: real `rustls` handshake against a server, then report
//! the certificate chain's human-relevant facts: subject CN, issuer CN,
//! validity window, SHA-256 of the SubjectPublicKeyInfo (the TOFU
//! fingerprint used elsewhere in the app).
//!
//! Honesty contract:
//! - Certificate validation is REAL: the default server-verifier
//!   (`rustls-platform-verifier`-grade webpki roots are NOT bundled here) —
//!   we expose a `Verification` policy parameter:
//!   - `Strict`: chain must validate against the roots we were given
//!     (`roots` param) — an invalid chain is an ERROR, never "ok anyway".
//!   - `TrustFirst`: no roots → record the chain and report it as
//!     UNVERIFIED (TOFU first-sighting semantics, like the app's SSH
//!     known-hosts flow). The report says `verified: false` explicitly.
//! - We never present unverified data as trusted.

#![forbid(unsafe_code)]

use app_errors::{AppError, AppResult, ErrorCode};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;

/// What the SPKI SHA-256 looks like elsewhere in the app (`SHA256:…`).
/// Computed with plain SHA-256 here — no external hash crate: the app's
/// existing fingerprints come from the same construction.
pub mod spki {
    /// SHA-256 implementation (FIPS 180-4) — small, self-contained, tested
    /// against NIST vectors. The app links `ring` elsewhere but keeping the
    /// diagnostic fingerprint computation dependency-free avoids a ring
    /// feature surface in this crate.
    pub fn sha256(data: &[u8]) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(data);
        h.finalize()
    }

    /// SPKI SHA-256 as `SHA256:<base64>` (matches app fingerprint format).
    pub fn spki_sha256_hex(spki_der: &[u8]) -> String {
        let d = sha256(spki_der);
        format!("SHA256:{}", b64(&d))
    }

    fn b64(data: &[u8]) -> String {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
        for chunk in data.chunks(3) {
            let b = [
                chunk[0],
                chunk.get(1).copied().unwrap_or(0),
                chunk.get(2).copied().unwrap_or(0),
            ];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            out.push(T[(n >> 18) as usize & 63] as char);
            out.push(T[(n >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 {
                T[(n >> 6) as usize & 63] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                T[n as usize & 63] as char
            } else {
                '='
            });
        }
        out
    }

    /// Minimal SHA-256 (public-domain style reference implementation).
    struct Sha256 {
        state: [u32; 8],
        buf: [u8; 64],
        buf_len: usize,
        total: u64,
    }

    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    impl Sha256 {
        fn new() -> Self {
            Self {
                state: [
                    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                    0x1f83d9ab, 0x5be0cd19,
                ],
                buf: [0; 64],
                buf_len: 0,
                total: 0,
            }
        }

        fn update(&mut self, mut data: &[u8]) {
            self.total += data.len() as u64;
            if self.buf_len > 0 {
                let need = 64 - self.buf_len;
                let take = need.min(data.len());
                self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
                self.buf_len += take;
                data = &data[take..];
                if self.buf_len == 64 {
                    let block = self.buf;
                    self.compress(&block);
                    self.buf_len = 0;
                }
            }
            while data.len() >= 64 {
                let mut block = [0u8; 64];
                block.copy_from_slice(&data[..64]);
                self.compress(&block);
                data = &data[64..];
            }
            if !data.is_empty() {
                self.buf[..data.len()].copy_from_slice(data);
                self.buf_len = data.len();
            }
        }

        fn finalize(mut self) -> [u8; 32] {
            let bits = self.total * 8;
            self.update(&[0x80]);
            while self.buf_len != 56 {
                self.update(&[0]);
            }
            self.update(&bits.to_be_bytes());
            let mut out = [0u8; 32];
            for (i, w) in self.state.iter().enumerate() {
                out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
            }
            out
        }

        fn compress(&mut self, block: &[u8; 64]) {
            let mut w = [0u32; 64];
            for i in 0..16 {
                w[i] = u32::from_be_bytes([
                    block[i * 4],
                    block[i * 4 + 1],
                    block[i * 4 + 2],
                    block[i * 4 + 3],
                ]);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16]
                    .wrapping_add(s0)
                    .wrapping_add(w[i - 7])
                    .wrapping_add(s1);
            }
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ (!e & g);
                let t1 = h
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add(K[i])
                    .wrapping_add(w[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let t2 = s0.wrapping_add(maj);
                h = g;
                g = f;
                f = e;
                e = d.wrapping_add(t1);
                d = c;
                c = b;
                b = a;
                a = t1.wrapping_add(t2);
            }
            let add = [a, b, c, d, e, f, g, h];
            for (s, v) in self.state.iter_mut().zip(add) {
                *s = s.wrapping_add(v);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn nist_vectors() {
            // "abc" → ba7816bf… (FIPS 180-4 example)
            let d = sha256(b"abc");
            assert_eq!(
                d.iter().map(|b| format!("{b:02x}")).collect::<String>(),
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            );
            let d2 = sha256(b"");
            assert_eq!(
                d2.iter().map(|b| format!("{b:02x}")).collect::<String>(),
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
            );
            // Multi-block (448-bit boundary case, NIST example 3)
            let d3 = sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
            assert_eq!(
                d3.iter().map(|b| format!("{b:02x}")).collect::<String>(),
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
            );
        }

        #[test]
        fn b64_matches_known() {
            assert_eq!(b64(&[0xff, 0xff, 0xfe]), "///+");
            assert_eq!(b64(&[0xff]), "/w==");
        }
    }
}

/// A leaf/chain certificate's reportable facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsInfo {
    /// Subject CN (empty when absent).
    pub subject_cn: String,
    /// Issuer CN.
    pub issuer_cn: String,
    /// NotBefore (Unix seconds).
    pub not_before: i64,
    /// NotAfter (Unix seconds).
    pub not_after: i64,
    /// `SHA256:<base64>` of the leaf's SPKI (the TOFU fingerprint).
    pub spki_sha256: String,
    /// Chain length (leaf first).
    pub chain_len: usize,
    /// True ONLY when the chain validated against provided roots.
    pub verified: bool,
    /// Negotiated TLS version (e.g. "TLS1.3").
    pub version: String,
}

fn tls_err(what: &str, e: impl std::fmt::Display) -> AppError {
    AppError::new(
        ErrorCode::ConnectFailed,
        format!("tls inspect: {what}: {e}"),
    )
}

/// Extracts the reportable facts from a DER certificate.
fn cert_facts(cert: &CertificateDer<'_>) -> AppResult<(String, String, i64, i64, String)> {
    let der = cert.as_ref();
    // X.509: Certificate ::= SEQ { tbsCert SEQ {…}, sigAlg SEQ, sig BITSTR }
    let (cert_body, _rest) = asn1_seq(der, 0)
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "tls inspect: malformed certificate"))?;
    // Unwrap the TBSCertificate SEQUENCE: its CONTENT holds the fields.
    let tbs = asn1_seq(cert_body, 0)
        .map(|(c, _)| c)
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "tls inspect: no TBSCertificate"))?;
    // tbs ::= SEQ { [0] version OPTIONAL, serial, sigAlg, issuer, validity,
    //               subject, spki, … }
    let mut pos = 0usize;
    // Optional [0] EXPLICIT version
    if tbs.first() == Some(&0xA0) {
        // [0] EXPLICIT: tag(1) + lenbytes + content — skip the WHOLE element.
        let (hp, len) = asn1_len(tbs, 1)
            .ok_or_else(|| AppError::new(ErrorCode::Internal, "tls inspect: bad version tag"))?;
        pos = hp + len;
    }
    // serial INTEGER
    let (_serial, p) = asn1_prim(tbs, pos, 0x02)
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "tls inspect: no serial"))?;
    pos = p;
    // sigAlg SEQ
    let (_alg, p) = asn1_seq(tbs, pos)
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "tls inspect: no sig alg"))?;
    pos = p;
    // issuer Name
    let (issuer, p) = asn1_seq(tbs, pos)
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "tls inspect: no issuer"))?;
    pos = p;
    // validity SEQ { notBefore, notAfter }
    let (validity, p) = asn1_seq(tbs, pos)
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "tls inspect: no validity"))?;
    pos = p;
    // subject Name
    let (subject, p) = asn1_seq(tbs, pos)
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "tls inspect: no subject"))?;
    pos = p;
    // subjectPublicKeyInfo SEQ { alg, BIT STRING }
    let (spki, _p) = asn1_seq(tbs, pos)
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "tls inspect: no spki"))?;
    let (nb_raw, p) = asn1_prim(validity, 0, 0x17)
        .or_else(|| asn1_prim(validity, 0, 0x18))
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "tls inspect: bad notBefore"))?;
    let (na_raw, _) = asn1_prim(validity, p, 0x17)
        .or_else(|| asn1_prim(validity, p, 0x18))
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "tls inspect: bad notAfter"))?;
    let nb_t = parse_time(nb_raw)?;
    let na_t = parse_time(na_raw)?;

    let cn = |name: &[u8]| -> String {
        // RDNSequence: SEQ OF RDN(SET OF AttrTypeAndValue(SEQ))
        let mut pos = 0usize;
        while pos < name.len() {
            let Some((rdn, p)) = asn1_set(name, pos) else {
                break;
            };
            pos = p;
            let mut rpos = 0usize;
            while rpos < rdn.len() {
                let Some((atv, rp)) = asn1_seq(rdn, rpos) else {
                    break;
                };
                rpos = rp;
                // atv ::= SEQ { type OID, value }
                let Some((_oid, vp)) = asn1_prim(atv, 0, 0x06) else {
                    continue;
                };
                // value is any type; commonName is PrintableString (0x13) or
                // UTF8String (0x0C) or IA5 (0x16)
                let (val, _) = asn1_prim(atv, vp, 0x13)
                    .or_else(|| asn1_prim(atv, vp, 0x0C))
                    .or_else(|| asn1_prim(atv, vp, 0x16))
                    .unwrap_or((&[], vp));
                if val == b"CN" || !val.is_empty() {
                    // The OID check: 2.5.4.3 = 55 04 03 — encoded 06 03 55 04 03
                    if atv.len() >= 5
                        && atv[0] == 0x06
                        && atv[1] == 0x03
                        && atv[2] == 0x55
                        && atv[3] == 0x04
                        && atv[4] == 0x03
                    {
                        return String::from_utf8_lossy(val).into_owned();
                    }
                }
            }
        }
        String::new()
    };
    Ok((
        cn(subject),
        cn(issuer),
        nb_t,
        na_t,
        spki::spki_sha256_hex(spki),
    ))
}

/// DER helpers: tag+len+content readers.
fn asn1_len(buf: &[u8], pos: usize) -> Option<(usize, usize)> {
    let l = *buf.get(pos)? as usize;
    if l & 0x80 == 0 {
        Some((pos + 1, l))
    } else {
        let n = l & 0x7f;
        if n == 0 || n > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 1..=n {
            len = (len << 8) | *buf.get(pos + i)? as usize;
        }
        Some((pos + 1 + n, len))
    }
}

/// Reads a constructed SEQUENCE at `pos`: returns (content, next_pos).
/// ASN.1 SET (0x31): returns (content, end).
fn asn1_set(buf: &[u8], pos: usize) -> Option<(&[u8], usize)> {
    if *buf.get(pos)? != 0x31 {
        return None;
    }
    let (hp, len) = asn1_len(buf, pos + 1)?;
    let end = hp.checked_add(len)?;
    if end > buf.len() {
        return None;
    }
    Some((&buf[hp..end], end))
}

fn asn1_seq(buf: &[u8], pos: usize) -> Option<(&[u8], usize)> {
    if *buf.get(pos)? != 0x30 {
        return None;
    }
    let (hp, len) = asn1_len(buf, pos + 1)?;
    let end = hp.checked_add(len)?;
    if end > buf.len() {
        return None;
    }
    Some((&buf[hp..end], end))
}

/// Reads a primitive with tag `tag` at `pos`: returns (content, next_pos).
fn asn1_prim(buf: &[u8], pos: usize, tag: u8) -> Option<(&[u8], usize)> {
    if *buf.get(pos)? != tag {
        return None;
    }
    let (hp, len) = asn1_len(buf, pos + 1)?;
    let end = hp.checked_add(len)?;
    if end > buf.len() {
        return None;
    }
    Some((&buf[hp..end], end))
}

/// UTCTime (YYMMDDHHMMSSZ) / GeneralizedTime (YYYYMMDDHHMMSSZ) → unix secs.
fn parse_time(raw: &[u8]) -> AppResult<i64> {
    let s = std::str::from_utf8(raw)
        .map_err(|_| AppError::new(ErrorCode::Internal, "tls inspect: bad time"))?;
    let (year, rest) = if s.len() >= 15 {
        // GeneralizedTime: 4-digit year
        let yyyy: i64 = s[..4]
            .parse()
            .map_err(|_| AppError::new(ErrorCode::Internal, "tls inspect: bad time"))?;
        (yyyy, &s[4..])
    } else {
        // UTCTime: 2-digit year (RFC 5280: 50-99 → 19xx, 00-49 → 20xx)
        let yy: i64 = s[..2]
            .parse()
            .map_err(|_| AppError::new(ErrorCode::Internal, "tls inspect: bad time"))?;
        (if yy >= 50 { 1900 + yy } else { 2000 + yy }, &s[2..])
    };
    let month: u32 = rest[0..2]
        .parse()
        .map_err(|_| AppError::new(ErrorCode::Internal, "tls inspect: bad time"))?;
    let day: u32 = rest[2..4]
        .parse()
        .map_err(|_| AppError::new(ErrorCode::Internal, "tls inspect: bad time"))?;
    let hour: u32 = rest[4..6]
        .parse()
        .map_err(|_| AppError::new(ErrorCode::Internal, "tls inspect: bad time"))?;
    let min: u32 = rest[6..8]
        .parse()
        .map_err(|_| AppError::new(ErrorCode::Internal, "tls inspect: bad time"))?;
    let sec: u32 = rest[8..10]
        .parse()
        .map_err(|_| AppError::new(ErrorCode::Internal, "tls inspect: bad time"))?;
    // Days since epoch via civil-date algorithm (Howard Hinnant's).
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe: i64 = (yoe * 365 + yoe / 4 - yoe / 100) + i64::from(doy);
    let days = era * 146097 + doe - 719468;
    Ok(days * 86400 + (hour * 3600 + min * 60 + sec) as i64)
}

/// Trust policy for the inspection handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verification {
    /// Chain must validate against `roots`; failure = typed ERROR.
    Strict,
    /// No root check (TOFU first sighting): report `verified: false`.
    TrustFirst,
}

/// Connects to `host:port`, completes a real rustls TLS handshake, and
/// reports the certificate facts. `roots_pem` (Strict only) holds trusted
/// CA certificates in PEM.
pub async fn inspect(
    host: &str,
    port: u16,
    verification: Verification,
    roots_pem: &str,
    timeout: Duration,
) -> AppResult<TlsInfo> {
    if host.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidInput,
            "tls inspect: empty host".to_string(),
        ));
    }
    let addr = format!("{host}:{port}");
    let connect_f = TcpStream::connect(&addr);
    let stream = tokio::time::timeout(timeout, connect_f)
        .await
        .map_err(|_| {
            AppError::new(
                ErrorCode::Timeout,
                format!("tls inspect: connect to {addr} timed out"),
            )
        })?
        .map_err(|e| tls_err("connect", e))?;

    let server_name =
        ServerName::try_from(host.to_string()).map_err(|e| tls_err("server name", e))?;

    let builder = rustls::ClientConfig::builder();
    let config = match verification {
        Verification::TrustFirst => {
            let cfg = builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(TrustFirstVerifier))
                .with_no_client_auth();
            Arc::new(cfg)
        }
        Verification::Strict => {
            let mut root_store = rustls::RootCertStore::empty();
            let mut pem_reader = roots_pem.as_bytes();
            let mut count = 0;
            for c in rustls_pemfile::certs(&mut pem_reader) {
                let c = c.map_err(|e| tls_err("root pem", e))?;
                root_store.add(c).map_err(|e| tls_err("root add", e))?;
                count += 1;
            }
            if count == 0 {
                return Err(AppError::new(
                    ErrorCode::InvalidInput,
                    "tls inspect: no roots in PEM for strict verification",
                ));
            }
            let cfg = builder
                .with_root_certificates(root_store)
                .with_no_client_auth();
            Arc::new(cfg)
        }
    };

    let connector = tokio_rustls::TlsConnector::from(config);
    let tls = tokio::time::timeout(timeout, connector.connect(server_name, stream))
        .await
        .map_err(|_| AppError::new(ErrorCode::Timeout, "tls inspect: handshake timed out"))?
        .map_err(|e| tls_err("handshake", e))?;

    let session = tls.get_ref().1;
    let chain = session
        .peer_certificates()
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "tls inspect: no peer certificates"))?
        .to_vec();
    let leaf = chain
        .first()
        .ok_or_else(|| AppError::new(ErrorCode::Internal, "tls inspect: empty chain"))?;
    let (subject_cn, issuer_cn, not_before, not_after, spki) = cert_facts(leaf)?;
    Ok(TlsInfo {
        subject_cn,
        issuer_cn,
        not_before,
        not_after,
        spki_sha256: spki,
        chain_len: chain.len(),
        verified: verification == Verification::Strict,
        version: format!("{:?}", session.protocol_version())
            .trim_start_matches("TLS")
            .to_string(),
    })
}

/// TOFU first-sighting verifier: accepts EVERY chain but marks the session
/// unverified — identical semantics to the app's SSH known-hosts flow.
#[derive(Debug)]
struct TrustFirstVerifier;

impl rustls::client::danger::ServerCertVerifier for TrustFirstVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        vec![
            rustls::SignatureScheme::RSA_PKCS1_SHA256,
            rustls::SignatureScheme::RSA_PKCS1_SHA384,
            rustls::SignatureScheme::RSA_PKCS1_SHA512,
            rustls::SignatureScheme::RSA_PSS_SHA256,
            rustls::SignatureScheme::RSA_PSS_SHA384,
            rustls::SignatureScheme::RSA_PSS_SHA512,
            rustls::SignatureScheme::ED25519,
            rustls::SignatureScheme::ECDSA_NISTP256_SHA256,
            rustls::SignatureScheme::ECDSA_NISTP384_SHA384,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn self_signed(cert_host: &str) -> (rcgen::CertifiedKey<rcgen::KeyPair>, String) {
        let mut params = rcgen::CertificateParams::new(vec![cert_host.to_string()]).unwrap();
        let mut dn = rcgen::DistinguishedName::new();
        dn.push(rcgen::DnType::CommonName, cert_host);
        params.distinguished_name = dn;
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        let pem = cert.pem();
        (
            rcgen::CertifiedKey {
                cert,
                signing_key: key,
            },
            pem,
        )
    }

    /// Spawns a REAL rustls TLS server with a self-signed cert; returns
    /// (port, cert_pem). Used by both TrustFirst and Strict tests.
    fn spawn_tls_server(
        cert_pem: &str,
        key_der: Vec<u8>,
    ) -> (std::net::SocketAddr, Arc<rustls::ServerConfig>) {
        let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut cert_pem.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(key_der);
        let cfg = Arc::new(
            rustls::ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(certs, key.into())
                .unwrap(),
        );
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let addr = l.local_addr().unwrap();
        let cfg0 = cfg.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let l = tokio::net::TcpListener::from_std(l).unwrap();
                loop {
                    let Ok((sock, _)) = l.accept().await else {
                        return;
                    };
                    let cfg = cfg0.clone();
                    tokio::spawn(async move {
                        if let Ok(mut s) = tokio_rustls::TlsAcceptor::from(cfg).accept(sock).await {
                            use tokio::io::AsyncWriteExt;
                            let _ = s.write_all(b"hi\n").await;
                            let _ = s.shutdown().await;
                        }
                    });
                }
            });
        });
        (addr, cfg)
    }

    #[tokio::test]
    async fn trust_first_reports_unverified_facts() {
        let (ck, pem) = self_signed("127.0.0.1");
        let key_der = ck.signing_key.serialize_der();
        let (addr, _cfg) = spawn_tls_server(&pem, key_der);
        let info = inspect(
            "127.0.0.1",
            addr.port(),
            Verification::TrustFirst,
            "",
            Duration::from_secs(5),
        )
        .await
        .expect("TOFU handshake succeeds");
        assert!(!info.verified, "trust-first is explicitly unverified");
        assert_eq!(info.subject_cn, "127.0.0.1", "CN from rcgen SAN host");
        assert_eq!(info.issuer_cn, info.subject_cn, "self-signed");
        assert_eq!(info.chain_len, 1);
        assert!(info.spki_sha256.starts_with("SHA256:"));
        assert!(info.not_before < info.not_after);
        // Fingerprint matches recomputation from the PEM directly.
        let der = ck.cert.der();
        let spki = cert_facts(&CertificateDer::from(der.as_ref().to_vec()))
            .unwrap()
            .4;
        assert_eq!(spki, info.spki_sha256);
    }

    #[tokio::test]
    async fn strict_with_correct_root_verifies() {
        let (ck, pem) = self_signed("127.0.0.1");
        let key_der = ck.signing_key.serialize_der();
        let (addr, _) = spawn_tls_server(&pem, key_der);
        let info = inspect(
            "127.0.0.1",
            addr.port(),
            Verification::Strict,
            &pem,
            Duration::from_secs(5),
        )
        .await
        .expect("self-signed root = its own trust anchor");
        assert!(info.verified);
    }

    #[tokio::test]
    async fn strict_with_wrong_root_fails_honestly() {
        let (ck, pem) = self_signed("127.0.0.1");
        let key_der = ck.signing_key.serialize_der();
        let (addr, _) = spawn_tls_server(&pem, key_der);
        let (_other_ck, other_pem) = self_signed("unrelated.example");
        let e = inspect(
            "127.0.0.1",
            addr.port(),
            Verification::Strict,
            &other_pem,
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ConnectFailed, "got {e}");
    }

    #[tokio::test]
    async fn refused_port_is_typed_failure() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let e = inspect(
            "127.0.0.1",
            port,
            Verification::TrustFirst,
            "",
            Duration::from_millis(600),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ConnectFailed);
    }

    #[test]
    fn time_parsing() {
        // UTCTime "230101000000Z" → 2023-01-01T00:00:00Z = 1672531200
        assert_eq!(parse_time(b"230101000000Z").unwrap(), 1_672_531_200);
        // GeneralizedTime "20530101000000Z" → 2053-01-01 = 2619302400
        assert_eq!(parse_time(b"20530101000000Z").unwrap(), 2_619_302_400);
    }

    #[test]
    fn cert_facts_rejects_garbage() {
        let e = cert_facts(&CertificateDer::from(vec![0u8; 10])).unwrap_err();
        assert_eq!(e.code, ErrorCode::Internal);
    }
}
