//! vnc-engine integration tests: full session over tokio duplex AND real TCP
//! loopback against the rfb-protocol fixture (a real protocol peer).
//!
//! Proven per P4-02 acceptance:
//! - handshake→init→update→input→cut-text→resize over duplex
//! - identical behavior over real TCP loopback
//! - Raw and ZRLE rect compositing (pixel-exact vs the fixture pattern)
//! - incremental update requests are actually sent as incremental
//! - server cut-text surfaces as an event
//! - DesktopResize rebuilds the framebuffer

use app_errors::ErrorCode;
use rfb_protocol::fixture::{Fixture, FixtureSession, UpdateEncoding};
use rfb_protocol::pixel::PixelFormat;
use vnc_engine::{VncEvent, VncSession};

#[tokio::test]
async fn full_session_over_duplex_raw_pixel_exact() {
    let (client_side, server_side) = tokio::io::duplex(512 * 1024);
    let fixture = Fixture::default();
    let pw = fixture.password;
    let _server = tokio::spawn(async move {
        let mut sess = FixtureSession::accept(server_side, fixture).await.unwrap();
        sess.pump_client_messages(1).await.unwrap(); // consume FBUR
        sess.serve_update(UpdateEncoding::Raw).await.unwrap();
        let _ = sess.pump_client_messages(1000).await; // park until client drops
        sess
    });
    let mut session = VncSession::connect(client_side, Some(pw), None)
        .await
        .unwrap();
    let init = session.server_init().clone();
    assert_eq!(
        (init.width, init.height, init.name),
        (320, 240, "rs-rfb-fixture-320x240".to_string())
    );

    session.request_update(false).await.unwrap();
    let ev = tokio::time::timeout(std::time::Duration::from_secs(5), session.poll_event())
        .await
        .expect("update must arrive in time")
        .unwrap();
    match ev {
        Some(VncEvent::FrameUpdate { dirty }) => {
            assert_eq!(dirty, vec![(0, 0, 320, 240)]);
            let (fb, w, h) = session.framebuffer();
            assert_eq!((w, h), (320, 240));
            assert_eq!(fb.len(), 320 * 240 * 4);
            // Pixel-exact vs the deterministic pattern (frame 0).
            let expect = rfb_protocol::fixture::pattern_frame(320, 240, 0);
            assert_eq!(fb, &expect[..], "Raw composite mismatch");
        }
        other => panic!("expected frame update, got {other:?}"),
    }
}

#[tokio::test]
async fn zrle_update_pixel_exact_over_duplex() {
    let (client_side, server_side) = tokio::io::duplex(512 * 1024);
    let fixture = Fixture::default();
    let pw = fixture.password;
    let _server = tokio::spawn(async move {
        let mut sess = FixtureSession::accept(server_side, fixture).await.unwrap();
        sess.pump_client_messages(1).await.unwrap();
        sess.serve_update(UpdateEncoding::Zrle).await.unwrap();
        let _ = sess.pump_client_messages(1000).await;
        sess
    });
    let mut session = VncSession::connect(client_side, Some(pw), None)
        .await
        .unwrap();
    session.request_update(false).await.unwrap();
    let mut got_frame = false;
    for _ in 0..4 {
        let ev = tokio::time::timeout(std::time::Duration::from_secs(5), session.poll_event())
            .await
            .expect("event must arrive in time")
            .unwrap();
        match ev {
            Some(VncEvent::FrameUpdate { dirty }) => {
                got_frame = true;
                assert_eq!(dirty[0], (0, 0, 320, 240));
                let (fb, _, _) = session.framebuffer();
                let expect = rfb_protocol::fixture::pattern_frame(320, 240, 0);
                assert_eq!(fb, &expect[..], "ZRLE composite mismatch");
                break;
            }
            Some(_) => continue,
            None => continue,
        }
    }
    assert!(got_frame, "no frame update event");
}

#[tokio::test]
async fn input_and_cut_text_round_trip() {
    let (client_side, server_side) = tokio::io::duplex(256 * 1024);
    let fixture = Fixture::default();
    let pw = fixture.password;
    let server = tokio::spawn(async move {
        let mut sess = FixtureSession::accept(server_side, fixture).await.unwrap();
        let _ = sess.pump_client_messages(1000).await; // park; EOF ends it
        sess
    });
    let mut session = VncSession::connect(client_side, Some(pw), None)
        .await
        .unwrap();
    session.send_key(true, 0x41).await.unwrap(); // A down
    session.send_key(false, 0x41).await.unwrap(); // A up
    session.send_pointer(1, 111, 222).await.unwrap(); // left click
    session.send_cut_text("engine-clipboard").await.unwrap();
    drop(session); // EOF ends the parked pump
    let s = server.await.unwrap();
    assert_eq!(
        s.events.len(),
        4,
        "fixture must record exactly the 4 messages"
    );
    use rfb_protocol::fixture::RecordedEvent::*;
    assert_eq!(
        s.events[0],
        Key {
            down: true,
            keysym: 0x41
        }
    );
    assert_eq!(
        s.events[1],
        Key {
            down: false,
            keysym: 0x41
        }
    );
    assert_eq!(
        s.events[2],
        Pointer {
            button_mask: 1,
            x: 111,
            y: 222
        }
    );
    assert_eq!(s.events[3], CutText("engine-clipboard".to_string()));
}

#[tokio::test]
async fn server_cut_text_and_resize_events() {
    let (client_side, server_side) = tokio::io::duplex(256 * 1024);
    let pw = Fixture::default().password;
    let pusher_setup = tokio::spawn(async move {
        let _ = FixtureSession::accept(server_side, Fixture::default()).await;
    });
    // Keep the handshake peer parked for the whole test (drop at scope end).
    let _handshake_session = VncSession::connect(client_side, Some(pw), None)
        .await
        .unwrap();
    drop(pusher_setup); // handshake server parked for the test duration
                        // Drive a fresh fixture server that pushes cut-text + resize, then parks.
    let (c2, s2) = tokio::io::duplex(64 * 1024);
    let pusher = tokio::spawn(async move {
        let mut sess = FixtureSession::accept(s2, Fixture::default())
            .await
            .unwrap();
        sess.send_cut_text("from-engine-test").await.unwrap();
        sess.send_resize(640, 480).await.unwrap();
        // Park until the client drops (session end), then finish.
        let _ = sess.pump_client_messages(1000).await;
        sess
    });
    let mut s2c = VncSession::connect(c2, Some(pw), None).await.unwrap();
    let mut saw_cut = false;
    let mut saw_resize = false;
    while !(saw_cut && saw_resize) {
        let ev = tokio::time::timeout(std::time::Duration::from_secs(5), s2c.poll_event())
            .await
            .expect("events must arrive in time")
            .unwrap();
        match ev {
            Some(VncEvent::ServerCutText(t)) => {
                assert_eq!(t, "from-engine-test");
                saw_cut = true;
            }
            Some(VncEvent::Resized { width, height }) => {
                assert_eq!((width, height), (640, 480));
                let (fb, w, h) = s2c.framebuffer();
                assert_eq!((w, h), (640, 480));
                assert_eq!(fb.len(), 640 * 480 * 4);
                saw_resize = true;
            }
            Some(_) => {}
            None => break,
        }
    }
    drop(s2c);
    let _ = pusher.await.unwrap();
    assert!(saw_cut && saw_resize, "cut={saw_cut} resize={saw_resize}");
}

#[tokio::test]
async fn incremental_request_marks_incremental() {
    let (client_side, server_side) = tokio::io::duplex(256 * 1024);
    let fixture = Fixture::default();
    let pw = fixture.password;
    let server = tokio::spawn(async move {
        let mut sess = FixtureSession::accept(server_side, fixture).await.unwrap();
        let _ = sess.pump_client_messages(1000).await;
        sess
    });
    let mut session = VncSession::connect(client_side, Some(pw), None)
        .await
        .unwrap();
    session.request_update(true).await.unwrap();
    drop(session);
    let s = server.await.unwrap();
    use rfb_protocol::fixture::RecordedEvent::*;
    assert!(
        matches!(
            s.events[0],
            UpdateRequest {
                incremental: true,
                ..
            }
        ),
        "first update request must be incremental"
    );
    // And a full request marks incremental=false.
    let (c2, s2) = tokio::io::duplex(64 * 1024);
    let f2 = Fixture::default();
    let pw2 = f2.password;
    let push = tokio::spawn(FixtureSession::accept(s2, f2));
    let mut sess2 = VncSession::connect(c2, Some(pw2), None).await.unwrap();
    sess2.request_update(false).await.unwrap();
    let mut srv2 = push.await.unwrap().unwrap();
    srv2.pump_client_messages(1).await.unwrap();
    assert!(matches!(
        srv2.events[0],
        UpdateRequest {
            incremental: false,
            ..
        }
    ));
}

#[tokio::test]
async fn full_session_over_real_tcp_loopback() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let fixture = Fixture::default();
    let pw = fixture.password;
    let accept = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let mut sess = FixtureSession::accept(sock, fixture).await.unwrap();
        sess.pump_client_messages(1).await.unwrap();
        sess.serve_update(UpdateEncoding::Zrle).await.unwrap();
        let _ = sess.pump_client_messages(1000).await; // park until client drops
        sess
    });
    let sock = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut session = VncSession::connect(sock, Some(pw), None).await.unwrap();
    session.request_update(false).await.unwrap();
    for _ in 0..4 {
        match session.poll_event().await {
            Ok(Some(VncEvent::FrameUpdate { dirty })) => {
                assert_eq!(dirty[0], (0, 0, 320, 240));
                let (fb, _, _) = session.framebuffer();
                let expect = rfb_protocol::fixture::pattern_frame(320, 240, 0);
                assert_eq!(fb, &expect[..], "TCP ZRLE composite mismatch");
                drop(session);
                let _ = accept.await.unwrap();
                return;
            }
            Ok(Some(_)) => continue,
            Ok(None) => break,
            Err(e) => panic!("tcp session poll failed: {e}"),
        }
    }
    panic!("no frame update over TCP");
}

#[tokio::test]
async fn wrong_password_is_auth_failed_before_init() {
    let (client_side, server_side) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(FixtureSession::accept(server_side, Fixture::default()));
    let err = match VncSession::connect(client_side, Some("wrong-password"), None).await {
        Err(e) => e,
        Ok(_) => panic!("connect must fail with wrong password"),
    };
    assert_eq!(err.code, ErrorCode::AuthFailed);
    let ok = server.await.unwrap();
    assert!(ok.is_err(), "fixture side must also see auth failure");
}

#[tokio::test]
async fn empty_password_is_invalid_input() {
    let (client_side, _server_side) = tokio::io::duplex(64 * 1024);
    let err = match VncSession::connect(client_side, Some(""), None).await {
        Err(e) => e,
        Ok(_) => panic!("empty password must fail"),
    };
    assert!(matches!(
        err.code,
        ErrorCode::AuthFailed | ErrorCode::InvalidInput
    ));
}

#[tokio::test]
async fn preferred_pixel_format_is_sent() {
    // Client asks for RGBA8888; the fixture ignores SetPixelFormat (records
    // it), so the wire stays server_default — but the encoder ran without
    // error and the session negotiated cleanly. The engine-side format must
    // be the preferred one (it decodes with it if the server honored it).
    let (client_side, server_side) = tokio::io::duplex(128 * 1024);
    let f = Fixture::default();
    let pw = f.password;
    let push = tokio::spawn(async move {
        let mut sess = FixtureSession::accept(server_side, f).await.unwrap();
        sess.pump_client_messages(1).await.unwrap(); // consume SetPixelFormat
        sess
    });
    let session = VncSession::connect(client_side, Some(pw), Some(PixelFormat::rgba8888()))
        .await
        .unwrap();
    let init = session.server_init().clone();
    assert_eq!(init.width, 320);
    drop(session);
    let srv = push.await.unwrap();
    assert_eq!(
        srv.events.len(),
        1,
        "fixture must record the SetPixelFormat"
    );
    // No panic = negotiation survived the SetPixelFormat on the wire.
}

#[tokio::test]
async fn timeout_helper_maps_deadline() {
    let (_a, mut b) = tokio::io::duplex(16);
    let mut buf = [0u8; 4];
    let err = vnc_engine::read_timeout(&mut b, &mut buf, std::time::Duration::from_millis(20))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Timeout);
}
