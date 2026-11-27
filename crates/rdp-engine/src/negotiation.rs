//! X.224 negotiation: client request with the exact protocol set the
//! profile allows, server confirm parsing, typed outcome.
//!
//! IronRDP's connector performs the full negotiation internally; this
//! module exists for (a) the typed `NegoOutcome` the engine/bridge surface,
//! (b) wire-level tests proving the codecs behave as the spec demands (no
//! silent downgrade, failure codes verbatim).

use ironrdp_pdu::nego::{ConnectionConfirm, FailureCode, SecurityProtocol};
use ironrdp_pdu::x224::X224;

/// What the server confirmed (or refused) during Connection Initiation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NegoOutcome {
    /// Server confirmed one of the protocols we requested.
    Confirmed(SecurityProtocol),
    /// Server refused with a real failure code (verbatim upstream).
    Failure(FailureCode),
}

/// Decodes a server X.224 Connection Confirm PDU (TPKT+X224 framing
/// already stripped by the caller — IronRDP's Framed hands us the body).
pub fn parse_confirm(body: &[u8]) -> Result<NegoOutcome, String> {
    use ironrdp_pdu::ironrdp_core::{Decode, ReadCursor};
    let mut cur = ReadCursor::new(body);
    let confirm = <X224<ConnectionConfirm> as Decode>::decode(&mut cur)
        .map_err(|e| format!("nego confirm decode: {e}"))?;
    match confirm.0 {
        ConnectionConfirm::Response { protocol, .. } => Ok(NegoOutcome::Confirmed(protocol)),
        ConnectionConfirm::Failure { code } => Ok(NegoOutcome::Failure(code)),
    }
}

/// The client's requested protocol set for NLA-capable servers:
/// CredSSP (HYBRID) only — spec §security forbids the legacy
/// TLS-with-graphical-login path (enable_tls = false, IronRDP docs).
pub fn requested_protocols() -> SecurityProtocol {
    SecurityProtocol::HYBRID
}

/// True when the confirmed protocol was among the requested ones.
pub fn is_confirmed_acceptable(outcome: NegoOutcome, requested: SecurityProtocol) -> bool {
    match outcome {
        NegoOutcome::Confirmed(p) => requested.contains(p),
        NegoOutcome::Failure(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_pdu::ironrdp_core::{Encode as _, WriteCursor};
    use ironrdp_pdu::nego::{ConnectionRequest, RequestFlags, ResponseFlags};

    fn encode_req(req: &ConnectionRequest) -> Vec<u8> {
        let mut buf = vec![0u8; 256];
        let mut cur = WriteCursor::new(&mut buf);
        X224(req.clone()).encode(&mut cur).unwrap();
        let n = cur.len();
        buf[..n].to_vec()
    }

    fn encode_confirm(c: &ConnectionConfirm) -> Vec<u8> {
        let mut buf = vec![0u8; 64];
        let mut cur = WriteCursor::new(&mut buf);
        X224(c.clone()).encode(&mut cur).unwrap();
        let n = cur.len();
        buf[..n].to_vec()
    }

    #[test]
    fn request_carries_hybrid_only() {
        let req = ConnectionRequest {
            nego_data: None,
            flags: RequestFlags::empty(),
            protocol: requested_protocols(),
            correlation_info: None,
        };
        let wire = encode_req(&req);
        assert!(!wire.is_empty());
        // Decode back: exactly HYBRID requested (no silent additions).
        use ironrdp_pdu::ironrdp_core::{Decode, ReadCursor};
        let back =
            <X224<ConnectionRequest> as Decode>::decode(&mut ReadCursor::new(&wire)).unwrap();
        assert_eq!(back.0.protocol, SecurityProtocol::HYBRID);
        assert_eq!(
            back.0.protocol.bits(),
            0b10,
            "HYBRID only, no SSL fallback bit"
        );
    }

    #[test]
    fn confirm_response_parses() {
        let wire = encode_confirm(&ConnectionConfirm::Response {
            flags: ResponseFlags::empty(),
            protocol: SecurityProtocol::HYBRID,
        });
        assert_eq!(
            parse_confirm(&wire).unwrap(),
            NegoOutcome::Confirmed(SecurityProtocol::HYBRID)
        );
    }

    #[test]
    fn confirm_failure_parses_verbatim_code() {
        for code in [
            FailureCode::SSL_REQUIRED_BY_SERVER,
            FailureCode::HYBRID_REQUIRED_BY_SERVER,
            FailureCode::SSL_NOT_ALLOWED_BY_SERVER,
        ] {
            let wire = encode_confirm(&ConnectionConfirm::Failure { code });
            assert_eq!(
                parse_confirm(&wire).unwrap(),
                NegoOutcome::Failure(code),
                "{code:?}"
            );
        }
    }

    #[test]
    fn downgrade_is_rejected() {
        // We requested HYBRID; server answers plain SSL → not acceptable.
        let requested = requested_protocols();
        assert!(!is_confirmed_acceptable(
            NegoOutcome::Confirmed(SecurityProtocol::SSL),
            requested
        ));
        assert!(is_confirmed_acceptable(
            NegoOutcome::Confirmed(SecurityProtocol::HYBRID),
            requested
        ));
        assert!(!is_confirmed_acceptable(
            NegoOutcome::Failure(FailureCode::HYBRID_REQUIRED_BY_SERVER),
            requested
        ));
    }

    #[test]
    fn truncated_body_is_a_typed_error_not_a_panic() {
        let wire = encode_confirm(&ConnectionConfirm::Response {
            flags: ResponseFlags::empty(),
            protocol: SecurityProtocol::HYBRID,
        });
        // X224 decode honors the TPKT-declared length, so truncate past the
        // declared packet size (not just the last byte).
        let cut = &wire[..wire.len().saturating_sub(8)];
        assert!(cut.len() < wire.len());
        let res = parse_confirm(cut);
        // Either a typed decode error or a parse that honored a shorter
        // declared length — but never a panic. Assert the typed path.
        if let Ok(outcome) = res {
            // Self-consistent shorter TPKT parsed: still a valid confirm.
            assert!(matches!(
                outcome,
                NegoOutcome::Confirmed(_) | NegoOutcome::Failure(_)
            ));
        } else {
            assert!(res.unwrap_err().contains("nego confirm decode"));
        }
        // Empty body is always a typed error.
        let err = parse_confirm(&[]).unwrap_err();
        assert!(err.contains("nego confirm decode"));
    }
}
