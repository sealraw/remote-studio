//! `RdpSession`: the IronRDP connection sequence end-to-end (async).
//!
//! Sequence per IronRDP 0.17 (screenshot.rs example, async variant):
//! 1. `connect_begin` over the raw TCP `TokioFramed` — X.224 negotiation +
//!    GCC, server chooses Enhanced Security (HYBRID for NLA);
//! 2. TLS upgrade via tokio-rustls with the profile's cert policy (TOFU or
//!    pin — never silent bypass), resumption disabled (CredSSP);
//! 3. `mark_as_upgraded`, then `connect_finalize` over the TLS stream with
//!    the extracted server SPKI — MCS, channel joins, CredSSP/NLA,
//!    ClientInfo PDU, license exchange;
//! 4. the returned `ConnectionResult` carries channel ids + desktop size
//!    for the P5-02 session loop.

use crate::config::ConnectorConfig;
use crate::error::map_connector_error;
use crate::tls::{tls_upgrade, TlsPolicy};
use app_errors::{AppError, AppResult, ErrorCode};
use ironrdp_async::{connect_begin, connect_finalize, mark_as_upgraded};
use ironrdp_cliprdr::CliprdrClient;
use ironrdp_connector::ClientConnector;
use ironrdp_tokio::TokioFramed;
use tokio::net::TcpStream;

/// A network client for CredSSP. NLA over NTLM needs no KDC round-trips
/// (the credentials flow inside the TLS-protected CredSSP handshake), so
/// the engine ships a rejecting client: any Kerberos/HTTP fetch attempt is
/// a hard typed error, never a hang.
#[derive(Debug)]
pub struct NoKdcNetworkClient;

impl ironrdp_async::NetworkClient for NoKdcNetworkClient {
    fn send(
        &mut self,
        _request: &ironrdp_connector::sspi::generator::NetworkRequest,
    ) -> impl core::future::Future<Output = ironrdp_connector::ConnectorResult<Vec<u8>>> {
        std::future::ready(Err(ironrdp_connector::ConnectorErrorExt::general(
            "no KDC network client (NTLM-only NLA)",
        )))
    }
}

/// Outcome of a completed RDP connection sequence.
pub struct RdpConnected {
    /// Stream ids and negotiated state for the session loop (P5-02).
    pub result: ironrdp_connector::ConnectionResult,
    /// Framed TLS stream (session I/O continues over it).
    pub framed: TokioFramed<tokio_rustls::client::TlsStream<TcpStream>>,
    /// Server certificate SPKI SHA-256 hex (trust UI / audit).
    pub spki_sha256_hex: String,
}

/// Runs the full connect sequence: TCP → X.224+GCC → TLS(policy) →
/// CredSSP/NLA → finalize. Everything real; nothing simulated.
pub async fn connect(
    stream: TcpStream,
    cfg: &ConnectorConfig,
    policy: &TlsPolicy,
    tofu: &dyn crate::tls::tofu::TofuStore,
    server_name: &str,
) -> AppResult<RdpConnected> {
    let client_addr = stream
        .local_addr()
        .map_err(|e| AppError::new(ErrorCode::ConnectFailed, format!("rdp: local addr: {e}")))?;

    let mut framed: TokioFramed<TcpStream> = TokioFramed::new(stream);
    let mut connector = ClientConnector::new(ironrdp_config(cfg), client_addr);
    if let Some(clip) = &cfg.cliprdr {
        // CLIPRDR static virtual channel (text clipboard): attached BEFORE
        // connect_begin so the GCC client data advertises it (connection.rs
        // feeds `static_channels.values()` into `create_gcc_blocks`). The
        // backend is the engine bridge; policy/state stays in core (D-032).
        let state = clip.state.clone();
        connector.attach_static_channel(CliprdrClient::new(Box::new(
            crate::cliprdr::ClipTextBackend::new(state),
        )));
    }

    // 1. X.224 negotiation + GCC over plaintext.
    let should_upgrade = connect_begin(&mut framed, &mut connector)
        .await
        .map_err(|e| map_connector_error(&e))?;

    // 2. TLS upgrade under the profile policy (TOFU/pin — the verifier
    //    enforces it during the handshake itself).
    // The X.224 confirm read can over-read into TLS bytes (server pipelining
    // in the wild); carry the leftover into the TLS framing instead of
    // asserting it empty (debug_assert in into_inner_no_leftover).
    let (tcp, leftover) = framed.into_inner();
    let upgraded = tls_upgrade(tcp, server_name, policy, tofu).await?;

    // 3. Continue the connector state machine over TLS.
    let upgraded_marker = mark_as_upgraded(should_upgrade, &mut connector);
    let mut tls_framed: TokioFramed<tokio_rustls::client::TlsStream<TcpStream>> =
        TokioFramed::new_with_leftover(upgraded.stream, leftover);
    let mut net = NoKdcNetworkClient;
    let sn = ironrdp_connector::ServerName::from(server_name.to_owned());
    let outcome = connect_finalize(
        upgraded_marker,
        connector,
        &mut tls_framed,
        &mut net,
        sn,
        upgraded.server_public_key,
        None, // no Kerberos config: NTLM NLA only
    )
    .await
    .map_err(|e| map_connector_error(&e))?;

    // 4. Redirection is not followed (typed error, spec: explicit statuses).
    let result = outcome
        .into_connected()
        .map_err(|e| map_connector_error(&e))?;

    Ok(RdpConnected {
        result,
        framed: tls_framed,
        spki_sha256_hex: upgraded.spki_sha256_hex,
    })
}

/// Maps the engine config into the IronRDP connector `Config` (the example
/// contract: NLA-only — `enable_tls: false, enable_credssp: true`).
fn ironrdp_config(cfg: &ConnectorConfig) -> ironrdp_connector::Config {
    use ironrdp_pdu::gcc::ConnectionType;
    use ironrdp_pdu::gcc::KeyboardType;
    use ironrdp_pdu::rdp::capability_sets::MajorPlatformType;
    use ironrdp_pdu::rdp::client_info::{CompressionType, PerformanceFlags, TimezoneInfo};

    ironrdp_connector::Config {
        credentials: ironrdp_connector::Credentials::UsernamePassword {
            username: cfg.credentials.username.clone(),
            password: cfg.credentials.password.clone(),
        },
        domain: cfg.credentials.domain.clone(),
        // NLA-only: no legacy TLS-with-graphical-login (rdp-spec security).
        enable_tls: false,
        enable_credssp: true,
        enable_standard_rdp_security: false,
        keyboard_type: KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_layout: 0,
        keyboard_functional_keys_count: 12,
        ime_file_name: String::new(),
        dig_product_id: String::new(),
        desktop_size: ironrdp_connector::DesktopSize {
            width: cfg.desktop_size.width,
            height: cfg.desktop_size.height,
        },
        bitmap: None,
        client_build: 0,
        client_name: cfg.client_name.clone(),
        client_dir: String::new(),
        monitor_layout: None,
        desktop_scale_factor: 0,
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: None,
        monitor_extended_layout: None,
        relative_mouse_input: false,
        connection_type: ConnectionType::Autodetect,
        remote_application_mode: false,
        rail_support_level: ironrdp_pdu::rdp::capability_sets::RailSupportLevel::empty(),
        platform: MajorPlatformType::ANDROID,
        enable_server_pointer: false,
        request_data: None,
        autologon: false,
        enable_audio_playback: false,
        enable_audio_capture: false,
        compression_type: Some(CompressionType::Rdp61),
        pointer_software_rendering: true,
        multitransport_flags: None,
        performance_flags: PerformanceFlags::default(),
        hardware_id: None,
        license_cache: None,
        timezone_info: TimezoneInfo::default(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        support_dyn_vc_gfx_protocol: false,
    }
}
