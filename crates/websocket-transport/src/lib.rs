//! websocket-transport: RFB byte stream over WS/WSS (tokio-tungstenite 0.30,
//! rustls). Exposes AsyncRead+AsyncWrite so protocol engines stay
//! transport-agnostic (AR-2), per websocket-spec.md:
//! - binary frames only; a text frame from the server is a protocol error
//!   that CLOSES the connection (never ignored);
//! - reassembly to an ordered byte stream; message boundary ≠ RFB boundary;
//! - writes are chunked into size-capped binary frames;
//! - client heartbeat: periodic Ping, Pong/ping timeout → dead transport;
//! - TLS validation ON by default (webpki roots); per-profile SPKI SHA-256
//!   pinning; explicit user-trust path for self-signed exceptions — never a
//!   silent bypass;
//! - close frames map to clean EOF; abrupt TCP close maps to io error.

use app_errors::{AppError, ErrorCode};
use futures_util::{SinkExt, StreamExt};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

/// Tunables (settings-backed at the call sites in later phases).
#[derive(Debug, Clone)]
pub struct WsConfig {
    /// Client heartbeat interval; 0 disables the keepalive pinger.
    pub ping_interval: std::time::Duration,
    /// A pong/ping received must arrive within this window or the transport
    /// is declared dead.
    pub pong_timeout: std::time::Duration,
    /// Max bytes per outgoing binary frame (large writes are chunked).
    pub max_frame: usize,
    /// Inbound reassembly cap — a frame pushing the pending buffer past this
    /// is a protocol error (bounded memory, backpressure via stream poll).
    pub max_pending: usize,
}

impl Default for WsConfig {
    fn default() -> Self {
        WsConfig {
            ping_interval: std::time::Duration::from_secs(20),
            pong_timeout: std::time::Duration::from_secs(15),
            max_frame: 256 * 1024,
            max_pending: 8 * 1024 * 1024,
        }
    }
}

fn ws_err(e: tokio_tungstenite::tungstenite::Error) -> AppError {
    AppError::new(ErrorCode::ConnectionLost, format!("ws transport: {e}"))
}

fn proto_err(msg: impl Into<String>) -> AppError {
    AppError::new(
        ErrorCode::ProtocolViolation,
        format!("ws transport: {}", msg.into()),
    )
}

/// TLS mode for `connect_wss`.
pub enum TlsMode {
    /// System/webpki roots, hostname validation ON (default; never bypassed).
    Validate,
    /// Explicit user-trust decision: this exact cert's SPKI SHA-256 is
    /// trusted (self-signed gateways). Mismatch → hard failure.
    PinExact { spki_sha256_hex: String },
    /// Pinned SPKI must MATCH the server cert, in ADDITION to normal
    /// validation (defence in depth for known gateways).
    PinAndValidate { spki_sha256_hex: String },
}

/// Compute SPKI SHA-256 hex for a rustls certificate (pinning inputs).
/// SPKI (SubjectPublicKeyInfo) SHA-256 of a DER certificate — the RFC 5931/
/// browser-style pin target. Extracted with x509-parser (real ASN.1 parse,
/// not substring scanning).
pub fn spki_sha256_hex(cert_der: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    use x509_parser::prelude::*;
    match X509Certificate::from_der(cert_der) {
        Ok((_, cert)) => {
            let spki_der = cert.tbs_certificate.subject_pki.raw; // SPKI bytes
            hex(&Sha256::digest(spki_der))
        }
        Err(_) => String::new(),
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(data))
}

pub fn cert_sha256_hex(data: &[u8]) -> String {
    sha256_hex(data)
}

/// Builds the TLS connector for a mode.
fn tls_connector(mode: &TlsMode) -> app_errors::AppResult<rustls::ClientConfig> {
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::crypto::ring::default_provider;
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use std::sync::Arc;

    #[derive(Debug)]
    struct ExactPinVerifier {
        pin_hex: String,
    }
    impl ServerCertVerifier for ExactPinVerifier {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp: &[u8],
            _now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            if spki_sha256_hex(end_entity.as_ref()) == self.pin_hex {
                Ok(ServerCertVerified::assertion())
            } else {
                Err(rustls::Error::General(format!(
                    "server SPKI pin mismatch: expected {}",
                    self.pin_hex
                )))
            }
        }
        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(
                message,
                cert,
                dss,
                &default_provider().signature_verification_algorithms,
            )
        }
        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &default_provider().signature_verification_algorithms,
            )
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            default_provider()
                .signature_verification_algorithms
                .supported_schemes()
        }
    }

    #[derive(Debug)]
    struct PinAndValidateVerifier {
        pin_hex: String,
        inner: std::sync::Arc<rustls::client::WebPkiServerVerifier>,
    }
    impl ServerCertVerifier for PinAndValidateVerifier {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            intermediates: &[CertificateDer<'_>],
            server_name: &ServerName<'_>,
            ocsp: &[u8],
            now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            let v =
                self.inner
                    .verify_server_cert(end_entity, intermediates, server_name, ocsp, now)?;
            if spki_sha256_hex(end_entity.as_ref()) != self.pin_hex {
                return Err(rustls::Error::General("server SPKI pin mismatch".into()));
            }
            Ok(v)
        }
        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            self.inner.verify_tls12_signature(message, cert, dss)
        }
        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            self.inner.verify_tls13_signature(message, cert, dss)
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.inner.supported_verify_schemes()
        }
    }

    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| proto_err(format!("tls config: {e}")))?;
    let config = match mode {
        TlsMode::Validate => {
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            builder.with_root_certificates(roots).with_no_client_auth()
        }
        TlsMode::PinExact {
            spki_sha256_hex: pin,
        } => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(ExactPinVerifier {
                pin_hex: pin.clone(),
            }))
            .with_no_client_auth(),
        TlsMode::PinAndValidate {
            spki_sha256_hex: pin,
        } => {
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let verifier = rustls::client::WebPkiServerVerifier::builder(Arc::new(roots))
                .build()
                .map_err(|e| proto_err(format!("verifier: {e}")))?;
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(PinAndValidateVerifier {
                    pin_hex: pin.clone(),
                    inner: verifier,
                }))
                .with_no_client_auth()
        }
    };
    Ok(config)
}

/// A WS-backed duplex byte stream. Read side: pulls binary frames from the
/// socket task and reassembles; Write side: chunks into binary frames.
#[derive(Debug)]
pub struct WsStream {
    max_frame: usize,
    outbound_tx: mpsc::Sender<Command>,
    inbound_rx: mpsc::Receiver<Result<Message, AppError>>,
    pending: Vec<u8>,
    cursor: usize,
    max_pending: usize,
    /// Set on first fatal error; sticky for subsequent polls.
    fatal: Option<AppError>,
    closed: bool,
}

enum Command {
    Send(Message),
    Close,
}

/// Spawns the socket pump task; returns the duplex adapter.
async fn pump<W>(ws: W, cfg: WsConfig) -> WsStream
where
    W: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin
        + Send
        + 'static,
{
    let (outbound_tx, mut cmd_rx) = mpsc::channel::<Command>(32);
    let (fatal_tx, fatal_rx) = mpsc::channel::<Result<Message, AppError>>(1);
    tokio::spawn(async move {
        let mut ws = ws;
        let mut last_activity = tokio::time::Instant::now();
        let mut sent_ping = false;
        let mut next_heartbeat = tokio::time::Instant::now()
            + cfg.ping_interval.max(std::time::Duration::from_millis(1));
        loop {
            tokio::select! {
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(Command::Send(msg)) => {
                            if ws.send(msg).await.is_err() {
                                let _ = fatal_tx.send(Err(proto_err("socket write failed"))).await;
                                let _ = ws.send(Message::Close(None)).await;
                                return;
                            }
                        }
                        Some(Command::Close) | None => {
                            let _ = ws.send(Message::Close(None)).await;
                            return;
                        }
                    }
                }
                msg = ws.next() => {
                    match msg {
                        Some(Ok(Message::Binary(b))) => {
                            last_activity = tokio::time::Instant::now();
                            sent_ping = false;
                            if fatal_tx.send(Ok(Message::Binary(b))).await.is_err() {
                                return; // consumer gone
                            }
                        }
                        Some(Ok(Message::Ping(p))) => {
                            // Auto-pong keeps the peer's heartbeat satisfied.
                            if ws.send(Message::Pong(p)).await.is_err() {
                                let _ = fatal_tx.send(Err(proto_err("pong write failed"))).await;
                                return;
                            }
                        }
                        Some(Ok(Message::Pong(_))) => {
                            last_activity = tokio::time::Instant::now();
                            sent_ping = false;
                        }
                        Some(Ok(Message::Text(_))) => {
                            let _ = fatal_tx
                                .send(Err(proto_err("text frame on binary channel")))
                                .await;
                            let _ = ws.send(Message::Close(None)).await;
                            return;
                        }
                        Some(Ok(Message::Close(_))) => {
                            let _ = fatal_tx.send(Ok(Message::Close(None))).await;
                            return;
                        }
                        Some(Ok(_)) => { /* ignore other control frames */ }
                        Some(Err(e)) => {
                            let _ = fatal_tx.send(Err(ws_err(e))).await;
                            return;
                        }
                        None => {
                            let _ = fatal_tx.send(Ok(Message::Close(None))).await;
                            return;
                        }
                    }
                }
                _ = tokio::time::sleep_until(next_heartbeat) => {
                    next_heartbeat = tokio::time::Instant::now()
                        + cfg.ping_interval.max(std::time::Duration::from_millis(1));
                    // Heartbeat: ping, then require activity within pong_timeout.
                    if cfg.ping_interval > std::time::Duration::ZERO {
                        if !sent_ping && last_activity.elapsed() >= cfg.ping_interval {
                            if ws.send(Message::Ping(bytes::Bytes::new())).await.is_err() {
                                let _ = fatal_tx.send(Err(proto_err("ping write failed"))).await;
                                return;
                            }
                            sent_ping = true;
                            last_activity = tokio::time::Instant::now();
                        } else if sent_ping && last_activity.elapsed() >= cfg.pong_timeout {
                            let _ = fatal_tx.send(Err(proto_err("heartbeat timeout: no pong"))).await;
                            let _ = ws.send(Message::Close(None)).await;
                            return;
                        }
                    }
                }
            }
        }
    });
    WsStream {
        max_frame: cfg.max_frame,
        outbound_tx,
        inbound_rx: fatal_rx,
        pending: Vec::new(),
        cursor: 0,
        max_pending: cfg.max_pending,
        fatal: None,
        closed: false,
    }
}

/// Connect over plain WS (ws://). `url` must be ws://host:port/path.
pub async fn connect_ws(url: &str, cfg: WsConfig) -> app_errors::AppResult<WsStream> {
    let req = url
        .into_client_request()
        .map_err(|e| AppError::new(ErrorCode::InvalidInput, format!("ws url: {e}")))?;
    let (ws, _resp) = tokio_tungstenite::connect_async(req)
        .await
        .map_err(ws_err)?;
    Ok(pump(ws, cfg).await)
}

/// Connect over WSS (wss://) with the given TLS mode.
pub async fn connect_wss(
    url: &str,
    tls: TlsMode,
    cfg: WsConfig,
) -> app_errors::AppResult<WsStream> {
    let req = url
        .into_client_request()
        .map_err(|e| AppError::new(ErrorCode::InvalidInput, format!("wss url: {e}")))?;
    let config = std::sync::Arc::new(tls_connector(&tls)?);
    let (ws, _resp) = tokio_tungstenite::connect_async_tls_with_config(
        req,
        None,
        false,
        Some(tokio_tungstenite::Connector::Rustls(config)),
    )
    .await
    .map_err(ws_err)?;
    Ok(pump(ws, cfg).await)
}

impl WsStream {
    /// Flushes pending frame errors/queue into read state.
    fn take_inbound(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        loop {
            match self.inbound_rx.poll_recv(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    // pump task ended without a terminal frame — treat as EOF
                    self.closed = true;
                    return Poll::Ready(Ok(()));
                }
                Poll::Ready(Some(Ok(Message::Close(_)))) => {
                    self.closed = true;
                    return Poll::Ready(Ok(())); // clean EOF
                }
                Poll::Ready(Some(Ok(Message::Pong(_)))) => { /* heartbeat ack */ }
                Poll::Ready(Some(Ok(Message::Binary(b)))) => {
                    if self.pending.len() - self.cursor + b.len() > self.max_pending {
                        let e = proto_err(format!(
                            "reassembly buffer exceeded {} bytes",
                            self.max_pending
                        ));
                        let e = io::Error::new(io::ErrorKind::InvalidData, e.message);
                        self.closed = true;
                        return Poll::Ready(Err(e));
                    }
                    // Drop the already-consumed prefix; everything remaining
                    // plus the new frame is unread → restart at 0.
                    self.pending.truncate(self.cursor);
                    self.pending.extend_from_slice(&b);
                    self.cursor = 0;
                }
                Poll::Ready(Some(Err(e))) => {
                    let e = io::Error::new(io::ErrorKind::ConnectionAborted, e.message);
                    self.closed = true;
                    return Poll::Ready(Err(e));
                }
                Poll::Ready(Some(Ok(_))) => { /* skip non-binary */ }
            }
        }
    }
}

impl WsStream {
    /// Serves up to `buf.remaining()` bytes from the reassembly buffer.
    /// Returns true if any bytes were served.
    fn serve_pending(&mut self, buf: &mut ReadBuf<'_>) -> bool {
        if self.cursor >= self.pending.len() {
            return false;
        }
        let n = (self.pending.len() - self.cursor).min(buf.remaining());
        buf.put_slice(&self.pending[self.cursor..self.cursor + n]);
        self.cursor += n;
        if self.cursor == self.pending.len() {
            self.pending.clear();
            self.cursor = 0;
        }
        true
    }
}

impl AsyncRead for WsStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Some(e) = &self.fatal {
            let e = io::Error::new(io::ErrorKind::ConnectionAborted, e.message.clone());
            return Poll::Ready(Err(e));
        }
        // Bytes already reassembled: serve without touching the channel.
        if self.serve_pending(buf) {
            return Poll::Ready(Ok(()));
        }
        if self.closed {
            return Poll::Ready(Ok(())); // EOF
        }
        match self.take_inbound(cx) {
            Poll::Ready(Ok(())) => Poll::Ready(Ok(())),
            Poll::Ready(Err(e)) => {
                self.fatal = Some(AppError::new(ErrorCode::ConnectionLost, e.to_string()));
                Poll::Ready(Err(e))
            }
            // take_inbound returned Pending BUT may have pulled frames into
            // pending before parking (poll_recv drained ready items, then hit
            // an empty queue). Serve those now — the waker is registered in
            // the channel for future frames.
            Poll::Pending => {
                if self.serve_pending(buf) {
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Pending
                }
            }
        }
    }
}

impl AsyncWrite for WsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let chunk = &data[..data.len().min(self.max_frame)];
        // try_send: bounded queue — a slow socket applies backpressure here
        // (spec: no unbounded buffers).
        match self.outbound_tx.try_reserve() {
            Ok(permit) => permit.send(Command::Send(Message::Binary(
                bytes::Bytes::copy_from_slice(chunk),
            ))),
            Err(_) => {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
        }
        Poll::Ready(Ok(chunk.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.closed = true;
        match self.outbound_tx.try_reserve() {
            Ok(permit) => permit.send(Command::Close),
            Err(_) => {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
        }
        Poll::Ready(Ok(()))
    }
}
