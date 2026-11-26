//! websocket-transport tests (websocket-spec.md §testing gates):
//! - full RFB session over WS vs the real fixture peer (identical result to TCP)
//! - artificial frame splits mid-RFB-header / mid-payload (reassembly)
//! - text-frame rejection closes the transport (never ignored)
//! - ping/pong heartbeat: auto-pong keeps alive; missing pong kills transport
//! - WSS with self-signed cert: exact-pin trust path (match works, mismatch
//!   fails hard) — never a silent bypass
//! - backpressure: bounded outbound queue (slow consumer stalls writer)

use app_errors::ErrorCode;
use futures_util::{SinkExt, StreamExt};
use rfb_protocol::fixture::{Fixture, FixtureSession, UpdateEncoding};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use websocket_transport::{TlsMode, WsConfig, WsStream};

/// Adapter: drives a WsStream from a raw duplex via a tiny in-process WS
/// server (tokio-tungstenite accept + pipe to the fixture).
async fn ws_fixture_server(
    listener: tokio::net::TcpListener,
    fixture: Fixture,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
        let (mut sink, mut stream) = ws.split();
        let (a, b) = tokio::io::duplex(1024 * 1024);
        let (mut a_r, mut a_w) = tokio::io::split(a);
        let sess = tokio::spawn(async move {
            let mut sess = FixtureSession::accept(b, fixture).await.unwrap();
            sess.pump_client_messages(1).await.unwrap();
            sess.serve_update(UpdateEncoding::Raw).await.unwrap();
            let _ = sess.pump_client_messages(1000).await; // park
            sess
        });
        // ws→fixture direction: WS reader task writes into a_w.
        let reader = tokio::spawn(async move {
            while let Some(Ok(msg)) = stream.next().await {
                match msg {
                    tokio_tungstenite::tungstenite::Message::Binary(b) => {
                        if a_w.write_all(&b).await.is_err() {
                            break;
                        }
                    }
                    tokio_tungstenite::tungstenite::Message::Close(_) => break,
                    _ => {}
                }
            }
        });
        // fixture→ws direction: a_r → sink (owned here).
        let mut buf = [0u8; 8192];
        while let Ok(n) = a_r.read(&mut buf).await {
            if n == 0 {
                break;
            }
            if sink
                .send(tokio_tungstenite::tungstenite::Message::Binary(
                    buf[..n].to_vec().into(),
                ))
                .await
                .is_err()
            {
                break;
            }
        }
        let _ = reader.await;
        let _ = sess.await;
    })
}

#[tokio::test]
async fn full_rfb_session_over_ws_matches_tcp_result() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server = ws_fixture_server(listener, Fixture::default()).await;
    let url = format!("ws://{addr}/websockify");
    let ws: WsStream = websocket_transport::connect_ws(&url, WsConfig::default())
        .await
        .unwrap();
    let mut session = vnc_engine::VncSession::connect(ws, Some(Fixture::default().password), None)
        .await
        .unwrap();
    session.request_update(false).await.unwrap();
    let mut saw_frame = false;
    for _ in 0..4 {
        let ev = tokio::time::timeout(Duration::from_secs(5), session.poll_event())
            .await
            .expect("update must arrive")
            .unwrap();
        if let Some(vnc_engine::VncEvent::FrameUpdate { dirty }) = ev {
            assert_eq!(dirty[0], (0, 0, 320, 240));
            let (fb, _, _) = session.framebuffer();
            let expect = rfb_protocol::fixture::pattern_frame(320, 240, 0);
            assert_eq!(fb, &expect[..], "WS composite must equal the pattern");
            saw_frame = true;
            break;
        }
    }
    assert!(saw_frame);
}

#[tokio::test]
async fn reassembly_across_artificial_frame_splits() {
    // Server splits one logical byte sequence into tiny binary frames
    // (1..3 bytes, mid-RFB-header and mid-payload) — the client stream must
    // reassemble to the identical bytes.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let splitter = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
        let (mut sink, mut stream) = ws.split();
        // Consume client messages so the pipeline is live.
        tokio::spawn(async move { while let Some(Ok(_)) = stream.next().await {} });
        let payload: Vec<u8> = (0..64u8).collect();
        let mut sent = 0usize;
        let mut chunk = 1usize;
        while sent < payload.len() {
            let end = (sent + chunk).min(payload.len());
            sink.send(tokio_tungstenite::tungstenite::Message::Binary(
                payload[sent..end].to_vec().into(),
            ))
            .await
            .unwrap();
            sent = end;
            chunk = chunk % 3 + 1;
        }
    });
    let mut ws = websocket_transport::connect_ws(&format!("ws://{addr}/"), WsConfig::default())
        .await
        .unwrap();
    let mut got = Vec::new();
    let mut buf = [0u8; 16];
    while got.len() < 64 {
        let n = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::io::AsyncReadExt::read(&mut ws, &mut buf),
        )
        .await
        .expect("reassembly must complete")
        .unwrap();
        got.extend_from_slice(&buf[..n]);
    }
    assert_eq!(
        got,
        (0..64u8).collect::<Vec<u8>>(),
        "reassembled stream must be identical"
    );
    splitter.await.unwrap();
}

#[tokio::test]
async fn text_frame_is_protocol_error_that_closes_transport() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let sender = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
        let (mut sink, mut stream) = ws.split();
        sink.send(tokio_tungstenite::tungstenite::Message::text("hi"))
            .await
            .unwrap();
        // Drain (and thereby answer any frames) until client drops.
        while let Some(Ok(_)) = stream.next().await {}
    });
    let mut ws = websocket_transport::connect_ws(&format!("ws://{addr}/"), WsConfig::default())
        .await
        .unwrap();
    let mut buf = [0u8; 4];
    let res = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::io::AsyncReadExt::read(&mut ws, &mut buf),
    )
    .await
    .expect("text frame must terminate the read")
    .unwrap_err();
    assert_eq!(res.kind(), std::io::ErrorKind::ConnectionAborted);
    assert!(res.to_string().contains("text frame"), "verbatim: {res}");
    sender.await.unwrap();
}

#[tokio::test]
async fn heartbeat_pong_keeps_transport_alive_without_traffic() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
        // tungstenite auto-answers Ping with Pong via write; use explicit pump:
        let (mut sink, mut stream) = ws.split();
        while let Some(Ok(msg)) = stream.next().await {
            if let tokio_tungstenite::tungstenite::Message::Ping(p) = msg {
                let _ = sink
                    .send(tokio_tungstenite::tungstenite::Message::Pong(p))
                    .await;
            }
        }
    });
    let cfg = WsConfig {
        ping_interval: Duration::from_millis(30),
        pong_timeout: Duration::from_millis(250),
        ..WsConfig::default()
    };
    let mut ws = websocket_transport::connect_ws(&format!("ws://{addr}/"), cfg)
        .await
        .unwrap();
    // Far longer than several ping cycles: transport must NOT die.
    tokio::time::sleep(Duration::from_millis(600)).await;
    // A write must still be accepted (transport alive).
    use tokio::io::AsyncWriteExt;
    ws.write_all(b"still-alive").await.unwrap();
    server.abort();
}

#[tokio::test]
async fn heartbeat_timeout_kills_silent_transport() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let _ws = tokio_tungstenite::accept_async(sock).await.unwrap();
        // Deliberately never answers pings; hold the socket open.
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    let cfg = WsConfig {
        ping_interval: Duration::from_millis(30),
        pong_timeout: Duration::from_millis(120),
        ..WsConfig::default()
    };
    let mut ws = websocket_transport::connect_ws(&format!("ws://{addr}/"), cfg)
        .await
        .unwrap();
    let mut buf = [0u8; 4];
    let res = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::io::AsyncReadExt::read(&mut ws, &mut buf),
    )
    .await
    .expect("heartbeat timeout must terminate reads")
    .unwrap_err();
    assert!(
        res.to_string().contains("heartbeat timeout"),
        "verbatim: {res}"
    );
    server.abort();
}

// ---------- WSS (self-signed, pinning) ----------

fn self_signed_cert() -> (rcgen::CertifiedKey<rcgen::KeyPair>, String) {
    let ck = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let spki = websocket_transport::spki_sha256_hex(ck.cert.der().as_ref());
    (ck, spki)
}

async fn wss_server(
    ck: rcgen::CertifiedKey<rcgen::KeyPair>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_der = rustls::pki_types::CertificateDer::from(ck.cert.der().as_ref().to_vec());
    let key_der = rustls::pki_types::PrivatePkcs8KeyDer::from(ck.signing_key.serialize_der());
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![server_der], key_der.into())
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));
    let handle = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let tls = acceptor.accept(sock).await.unwrap();
        let ws = tokio_tungstenite::accept_async(tls).await.unwrap();
        let (mut sink, mut stream) = ws.split();
        let (a, b) = tokio::io::duplex(1024 * 1024);
        let (mut a_r, mut a_w) = tokio::io::split(a);
        let sess = tokio::spawn(async move {
            let mut sess = FixtureSession::accept(b, Fixture::default()).await.unwrap();
            sess.pump_client_messages(1).await.unwrap();
            sess.serve_update(UpdateEncoding::Raw).await.unwrap();
            let _ = sess.pump_client_messages(1000).await;
            sess
        });
        let reader = tokio::spawn(async move {
            // tungstenite auto-queues Pong for incoming Ping; sent on next write.
            while let Some(Ok(msg)) = stream.next().await {
                match msg {
                    tokio_tungstenite::tungstenite::Message::Binary(b) => {
                        if a_w.write_all(&b).await.is_err() {
                            break;
                        }
                    }
                    tokio_tungstenite::tungstenite::Message::Close(_) => break,
                    _ => {}
                }
            }
        });
        let mut buf = [0u8; 8192];
        while let Ok(n) = a_r.read(&mut buf).await {
            if n == 0 {
                break;
            }
            if sink
                .send(tokio_tungstenite::tungstenite::Message::Binary(
                    buf[..n].to_vec().into(),
                ))
                .await
                .is_err()
            {
                break;
            }
        }
        let _ = reader.await;
        let _ = sess.await;
    });
    (format!("wss://{addr}/"), handle)
}

#[tokio::test]
async fn wss_self_signed_with_exact_pin_runs_full_session() {
    let (cert, spki) = self_signed_cert();
    let (url, server) = wss_server(cert).await;
    let ws = websocket_transport::connect_wss(
        &url,
        TlsMode::PinExact {
            spki_sha256_hex: spki,
        },
        WsConfig::default(),
    )
    .await
    .unwrap();
    let mut session = vnc_engine::VncSession::connect(ws, Some(Fixture::default().password), None)
        .await
        .unwrap();
    session.request_update(false).await.unwrap();
    let mut saw_frame = false;
    for _ in 0..4 {
        let ev = tokio::time::timeout(Duration::from_secs(5), session.poll_event())
            .await
            .expect("WSS update must arrive")
            .unwrap();
        if let Some(vnc_engine::VncEvent::FrameUpdate { dirty }) = ev {
            assert_eq!(dirty[0], (0, 0, 320, 240));
            let (fb, _, _) = session.framebuffer();
            let expect = rfb_protocol::fixture::pattern_frame(320, 240, 0);
            assert_eq!(fb, &expect[..], "WSS composite must equal the pattern");
            saw_frame = true;
            break;
        }
    }
    assert!(saw_frame);
    server.abort();
}

#[tokio::test]
async fn wss_self_signed_without_trust_fails_hard() {
    let (cert, _spki) = self_signed_cert();
    let (url, server) = wss_server(cert).await;
    let err = websocket_transport::connect_wss(&url, TlsMode::Validate, WsConfig::default())
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ConnectionLost);
    assert!(
        err.message.to_lowercase().contains("cert") || err.message.to_lowercase().contains("tls"),
        "must surface TLS validation failure: {err}"
    );
    server.abort();
}

#[tokio::test]
async fn wss_pin_mismatch_fails_hard() {
    let (cert, _spki) = self_signed_cert();
    let (url, server) = wss_server(cert).await;
    let err = websocket_transport::connect_wss(
        &url,
        TlsMode::PinExact {
            spki_sha256_hex: "deadbeef".repeat(8),
        },
        WsConfig::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::ConnectionLost);
    assert!(
        err.message.contains("pin mismatch"),
        "pin mismatch must be verbatim: {err}"
    );
    server.abort();
}

#[tokio::test]
async fn backpressure_bounds_outbound_queue() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // Server accepts but NEVER reads → client outbound queue fills.
    let server = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let _ws = tokio_tungstenite::accept_async(sock).await.unwrap();
        tokio::time::sleep(Duration::from_secs(6)).await;
    });
    let cfg = WsConfig {
        max_frame: 1024,
        ..WsConfig::default()
    };
    let mut ws = websocket_transport::connect_ws(&format!("ws://{addr}/"), cfg)
        .await
        .unwrap();
    let chunk = vec![7u8; 4096];
    let mut wrote_without_block = 0usize;
    let mut wrote_pending = 0usize;
    for _ in 0..40 {
        let mut fut = std::pin::pin!(tokio::io::AsyncWriteExt::write(&mut ws, &chunk));
        match futures_util::future::poll_fn(|cx| {
            use std::future::Future as _;
            use std::task::Poll;
            match fut.as_mut().poll(cx) {
                Poll::Ready(Ok(n)) => Poll::Ready(Ok(n)),
                Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
                Poll::Pending => Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "pending",
                ))),
            }
        })
        .await
        {
            Ok(n) => wrote_without_block += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => wrote_pending += 1,
            Err(e) => panic!("write error: {e}"),
        }
    }
    assert!(
        wrote_pending > 0,
        "a slow socket must apply backpressure (some writes went pending); wrote={wrote_without_block}"
    );
    assert!(wrote_without_block <= 4096 * 40);
    server.abort();
}
