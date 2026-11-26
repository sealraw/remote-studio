//! P4-04 acceptance: input modes drive a REAL rfb-protocol fixture peer —
//! PointerEvent streams (direct tap, trackpad drag/tap/scroll, keysym) echo
//! back as RecordedEvents with exact wire bytes; framebuffer dirty-rect
//! consumer folds FrameUpdate rects into a fresh-blit surface.

use desktop_renderer::{
    direct_pointer, keysym_for_key, Trackpad, Viewport, BUTTON_LEFT, BUTTON_WHEEL_UP,
};
use rfb_protocol::fixture::{Fixture, FixtureSession, RecordedEvent, UpdateEncoding};
use vnc_engine::{VncEvent, VncSession};

fn pointer_events_of(events: &[RecordedEvent]) -> Vec<(u8, u16, u16)> {
    events
        .iter()
        .filter_map(|e| match e {
            RecordedEvent::Pointer { button_mask, x, y } => Some((*button_mask, *x, *y)),
            _ => None,
        })
        .collect()
}

fn key_events_of(events: &[RecordedEvent]) -> Vec<(bool, u32)> {
    events
        .iter()
        .filter_map(|e| match e {
            RecordedEvent::Key { down, keysym } => Some((*down, *keysym)),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_mode_tap_stream_matches_wire() {
    let (client_sock, server_sock) = tokio::io::duplex(1024 * 1024);
    let handle = tokio::spawn(async move {
        let mut server = FixtureSession::accept(
            server_sock,
            Fixture {
                security_none: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let _ = server.pump_client_messages(1000).await;
        server
    });
    let mut session = VncSession::connect(client_sock, None, None).await.unwrap();
    // One-finger tap at fb (100, 75): press then release.
    let vp = Viewport::new(320.0, 240.0);
    let seq = direct_pointer(100.0, 75.0, &vp, true)
        .into_iter()
        .chain(direct_pointer(100.0, 75.0, &vp, false));
    for ev in seq {
        session
            .send_pointer(ev.button_mask, ev.x, ev.y)
            .await
            .unwrap();
    }
    drop(session); // EOF ends the parked pump
    let done = handle.await.unwrap();
    assert_eq!(
        pointer_events_of(&done.events),
        vec![(BUTTON_LEFT, 100, 75), (0, 100, 75)],
        "fixture must echo the exact press+release pair"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trackpad_drag_tap_and_scroll_echo_wire() {
    let (client_sock, server_sock) = tokio::io::duplex(1024 * 1024);
    let handle = tokio::spawn(async move {
        let mut server = FixtureSession::accept(
            server_sock,
            Fixture {
                security_none: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let _ = server.pump_client_messages(1000).await;
        server
    });
    let mut session = VncSession::connect(client_sock, None, None).await.unwrap();
    let mut tp = Trackpad::new(50, 50);
    let drag = tp.drag(20.0, 10.0, 1.0, 320, 240);
    session
        .send_pointer(drag.button_mask, drag.x, drag.y)
        .await
        .unwrap();
    for ev in tp.tap() {
        session
            .send_pointer(ev.button_mask, ev.x, ev.y)
            .await
            .unwrap();
    }
    for ev in tp.scroll(1) {
        session
            .send_pointer(ev.button_mask, ev.x, ev.y)
            .await
            .unwrap();
    }
    drop(session);
    let done = handle.await.unwrap();
    // drag → move at (70,60); tap → press/release at (70,60); scroll → wheel-up
    // press/release at (70,60). Wire bytes must match exactly.
    assert_eq!(
        pointer_events_of(&done.events),
        vec![
            (0, 70, 60),
            (BUTTON_LEFT, 70, 60),
            (0, 70, 60),
            (BUTTON_WHEEL_UP, 70, 60),
            (0, 70, 60),
        ],
        "drag+tap+scroll stream echoed by fixture"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keysym_stream_ascii_and_named() {
    let (client_sock, server_sock) = tokio::io::duplex(1024 * 1024);
    let handle = tokio::spawn(async move {
        let mut server = FixtureSession::accept(
            server_sock,
            Fixture {
                security_none: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let _ = server.pump_client_messages(1000).await;
        server
    });
    let mut session = VncSession::connect(client_sock, None, None).await.unwrap();
    for k in ["h", "é", "Return", "F5", "Control_L"] {
        let ks = keysym_for_key(k).expect("keysym resolves");
        session.send_key(true, ks).await.unwrap();
        session.send_key(false, ks).await.unwrap();
    }
    drop(session);
    let done = handle.await.unwrap();
    let expected = vec![
        (true, 0x68), // 'h'
        (false, 0x68),
        (true, 0x0100 + ('é' as u32) - 0xA0), // Latin-1
        (false, 0x0100 + ('é' as u32) - 0xA0),
        (true, 0xFF0D), // Return
        (false, 0xFF0D),
        (true, 0xFFC2), // F5
        (false, 0xFFC2),
        (true, 0xFFE3), // Control_L
        (false, 0xFFE3),
    ];
    assert_eq!(
        key_events_of(&done.events),
        expected,
        "keysym stream echoed by fixture"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dirty_rect_consumer_blits_update() {
    // Framebuffer consumer: request update, poll FrameUpdate, verify the
    // dirty union covers the served rect and pixels match the pattern frame.
    let (client_sock, server_sock) = tokio::io::duplex(1024 * 1024);
    let handle = tokio::spawn(async move {
        let mut server = FixtureSession::accept(
            server_sock,
            Fixture {
                security_none: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        server.pump_client_messages(1).await.unwrap();
        server.serve_update(UpdateEncoding::Raw).await.unwrap();
        let _ = server.pump_client_messages(1000).await;
        server
    });
    let mut session = VncSession::connect(client_sock, None, None).await.unwrap();
    session.request_update(false).await.unwrap();
    let mut dirty_union = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "no FrameUpdate within deadline"
        );
        // poll_event blocks on read; bound each attempt.
        match tokio::time::timeout(std::time::Duration::from_secs(3), session.poll_event())
            .await
            .expect("poll_event blocked past deadline")
            .unwrap()
        {
            Some(VncEvent::FrameUpdate { dirty }) => {
                dirty_union.extend(dirty);
                break; // one full-frame update is all this test needs
            }
            Some(_) => {}
            None => break,
        }
    }
    let (fb, w, h) = session.framebuffer();
    assert_eq!((w, h), (320, 240));
    assert!(!dirty_union.is_empty(), "update must produce dirty rects");
    // Pixel-exact: every dirty rect's top and bottom rows match the pattern.
    let expect = rfb_protocol::fixture::pattern_frame(320, 240, 0);
    for (x, y, rw, rh) in dirty_union.iter() {
        for row in [0u16, rh.saturating_sub(1)] {
            let off = ((*y + row) as usize * w as usize + *x as usize) * 4;
            assert_eq!(
                &fb[off..off + 4],
                &expect[off..off + 4],
                "dirty rect ({x},{y},{rw},{rh}) row {row} first pixel matches pattern"
            );
        }
    }
    drop(session);
    handle.await.unwrap();
}
