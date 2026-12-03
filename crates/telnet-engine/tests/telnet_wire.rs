//! RED tests for M18 (P6-04): telnet RFC 854/855 NVT client.
//!
//! The fixture is a REAL busybox `telnetd` (a genuine RFC 854 peer — not a
//! mock of our client code). Each test asserts honest wire behavior:
//! - IAC escaping (0xFF in data is doubled on both sides),
//! - negotiation replies (DO/WILL/DONT/WONT with the exact option byte),
//! - subnegotiation (SB…SE) extraction to NAWS/TTYPE without leaking into
//!   the NVT stream,
//! - data bytes delivered to the application ONLY after IAC decoding,
//! - honest typed errors (dial refused → ConnectFailed, EOF → Closed).
use std::time::Duration;
use telnet_engine::{NvtCommand, NvtEvent, NvtSession};

/// Spawns a real busybox telnetd bound to an ephemeral port on loopback.
/// Returns (child, port). The login program is /bin/sh so tests can drive
/// a real shell over the wire (same philosophy as the sshd fixture, D-011).
struct TelnetdFixture {
    child: std::process::Child,
    port: u16,
}

impl TelnetdFixture {
    fn spawn() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener); // telnetd re-binds; race window is local-only
        let child = std::process::Command::new("busybox")
            .args([
                "telnetd",
                "-l",
                "/bin/sh",
                "-p",
                &port.to_string(),
                "-b",
                "127.0.0.1",
                "-F",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn busybox telnetd");
        // Wait for the port to accept. On failure the child is waited on
        // here (clippy: spawn must be waited in ALL paths); Drop covers the
        // success path.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return Self { child, port };
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut child = child;
        let _ = child.kill();
        let _ = child.wait();
        panic!("telnetd fixture never accepted within 5s");
    }

    fn addr(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }
}

impl Drop for TelnetdFixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Waits for the session to render `needle` in its NVT text (≤5s), real poll.
async fn wait_for_text(session: &NvtSession, needle: &str) -> bool {
    for _ in 0..50 {
        if session.text().await.join("\n").contains(needle) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test]
async fn negotiates_and_runs_a_real_shell_command() {
    let fx = TelnetdFixture::spawn();
    let session = NvtSession::connect(&fx.addr(), Duration::from_secs(3))
        .await
        .expect("dial telnetd");

    // Server-side IAC negotiation must be answered, not echoed into the
    // NVT stream: telnetd sends DO SUPPRESS-GO-AHEAD (255 253 1) etc. The
    // screen must show the shell prompt/banner, not raw 0xFF bytes.
    session
        .send(NvtCommand::Input(b"echo rs-telnet-$((6*7))\r\n".to_vec()))
        .await
        .expect("send input");

    assert!(
        wait_for_text(&session, "rs-telnet-42").await,
        "shell output must render after IAC decoding; screen: {:?}",
        session.text().await.join("\n")
    );

    let text = session.text().await.join("\n");
    assert!(
        !text.bytes().any(|b| b == 0xFF) && !text.contains('\u{fffd}'),
        "raw IAC bytes must never leak into the NVT stream"
    );

    session.send(NvtCommand::Close).await.expect("close");
}

#[tokio::test]
async fn iac_data_escaping_round_trips_through_a_real_peer() {
    // RFC 854: a literal 0xFF byte in the data stream is sent as IAC IAC
    // (255 255). We cannot inject 0xFF into sh's output directly, but we
    // CAN send it TO the server (data from us): telnetd passes it through
    // as one 0xFF into the pty; `cat -A` shows it as M-^?.
    let fx = TelnetdFixture::spawn();
    let session = NvtSession::connect(&fx.addr(), Duration::from_secs(3))
        .await
        .expect("dial telnetd");

    session
        .send(NvtCommand::Input(b"cat -A\r\n".to_vec()))
        .await
        .expect("send cat");
    session
        .send(NvtCommand::Input(vec![0xFF, b'\r', b'\n']))
        .await
        .expect("send IAC byte");
    tokio::time::sleep(Duration::from_millis(300)).await;
    session
        .send(NvtCommand::Input(b"\x04\r\nexit\r\n".to_vec()))
        .await
        .expect("send eof+exit");

    assert!(
        wait_for_text(&session, "M-^?").await,
        "a doubled IAC sent by the client must arrive as ONE 0xFF at the peer; screen: {:?}",
        session.text().await.join("\n")
    );
}

#[tokio::test]
async fn dob_will_negotiation_replies_match_the_option_byte() {
    // The session must ANSWER every negotiation with the exact mirrored
    // command/option. We prove it by checking the reply queue events: the
    // engine surfaces what it received (DO x → reply WONT x unless opted
    // in; WILL x → reply DO x only for supported options, else DONT x).
    // To observe the bytes we stand up a REAL TCP peer speaking RFC 854
    // server-side ourselves (a protocol peer, not a mock of our client).
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();

    let server = tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        // Server offers: DO ECHO(1), WILL SGA(3), WILL NAWS(31)
        s.write_all(&[255u8, 253, 1, 255, 251, 3, 255, 251, 31])
            .await
            .unwrap();
        let mut buf = [0u8; 128];
        // Read the client's reply burst.
        let n = tokio::time::timeout(Duration::from_secs(2), s.read(&mut buf))
            .await
            .expect("read replies")
            .expect("peer read");
        buf[..n].to_vec()
    });

    let mut session = NvtSession::connect(&addr, Duration::from_secs(3))
        .await
        .expect("dial test server");
    let _ = tokio::time::timeout(Duration::from_secs(2), session.next_event()).await;

    let replies = tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .expect("server finished")
        .expect("server task");

    // Client MUST answer DO 1 (we do not mirror locally → WONT 1) and
    // WILL 3/31 (NAWS we support with real sizes → DO 31; SGA → DO 3).
    // A negotiation reply is exactly 3 bytes: IAC cmd opt.
    let wont = |opt: u8| [255u8, 252, opt].to_vec(); // IAC WONT opt
    let dont = |opt: u8| [255u8, 254, opt].to_vec(); // IAC DONT opt
    assert!(
        replies
            .windows(3)
            .any(|w| w == wont(1).as_slice() || w == dont(1).as_slice()),
        "DO ECHO must get an explicit WONT/DONT reply, got {replies:?}"
    );
    let do_reply = |opt: u8| [255u8, 253, opt].to_vec(); // IAC DO opt
    assert!(
        replies.windows(3).any(|w| w == do_reply(3).as_slice()),
        "WILL SGA must get DO 3, got {replies:?}"
    );
    assert!(
        replies.windows(3).any(|w| w == do_reply(31).as_slice()),
        "WILL NAWS must get DO 31, got {replies:?}"
    );
    assert!(
        session.naws_supported(),
        "NAWS negotiated → session tracks it"
    );
    // The ad-hoc server may already be gone; Close on a dead session is
    // not a failure mode worth asserting here.
    let _ = session.send(NvtCommand::Close).await;
}

#[tokio::test]
async fn subnegotiation_naws_is_sent_with_real_size_and_never_leaks() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();

    let server = tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        // Server: WILL NAWS(31) → client replies DO 31 then SB NAWS <w> <h> SE.
        s.write_all(&[255u8, 251, 31]).await.unwrap();
        let mut buf = [0u8; 128];
        let mut acc = Vec::new();
        // Read until SE seen or the client hangs up; a read timeout just
        // means "nothing yet", NOT eof — keep collecting.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(300), s.read(&mut buf)).await {
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => acc.extend_from_slice(&buf[..n]),
                Ok(Err(_)) => break,
                Err(_) => {
                    if acc.windows(2).any(|w| w == [255u8, 240]) {
                        break;
                    }
                    continue;
                }
            }
        }
        acc
    });

    let mut session = NvtSession::connect(&addr, Duration::from_secs(3))
        .await
        .expect("dial test server");
    let _ = tokio::time::timeout(Duration::from_secs(1), session.next_event()).await;
    session
        .send(NvtCommand::Resize(120, 40))
        .await
        .expect("resize");

    let acc = tokio::time::timeout(Duration::from_secs(4), server)
        .await
        .expect("server finished")
        .expect("server task");

    // IAC SB NAWS(31) 0 120 0 40 IAC SE  (250=SB, 240=SE; each 0xFF-doubled)
    let expect = [255u8, 250, 31, 0, 120, 0, 40, 255, 240];
    assert!(
        acc.windows(expect.len()).any(|w| w == expect),
        "NAWS subnegotiation must carry the real size, got {acc:?}"
    );
}

#[tokio::test]
async fn refused_dial_is_connect_failed_and_closed_event_on_eof() {
    // Honest typed error: nothing LISTENS on this port. The port is claimed
    // by a bound-but-never-listening socket, so no other test can steal it
    // in the window between claim and dial (a plain bind+drop recycles the
    // port into the ephemeral pool and a parallel test has been observed
    // winning it on CI, making the dial connect and the assert fail with
    // `left: None`). The kernel answers SYN with RST → deterministic
    // ECONNREFUSED.
    let stub = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None)
        .expect("stub socket");
    let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
    stub.bind(&addr.into()).expect("bind ephemeral port");
    let port = stub.local_addr().unwrap().as_socket().unwrap().port();
    let _keep = stub; // held for the whole test: port stays unlistened+unstealable
    let r = NvtSession::connect(&format!("127.0.0.1:{port}"), Duration::from_millis(400)).await;
    assert_eq!(
        r.err().map(|e| e.code),
        Some(app_errors::ErrorCode::ConnectFailed)
    );

    // EOF: a real peer that closes → NvtEvent::Closed, not a hang.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        let (s, _) = l.accept().await.unwrap();
        drop(s);
    });
    let mut session = NvtSession::connect(&addr, Duration::from_secs(2))
        .await
        .unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(2), session.next_event())
        .await
        .expect("event on eof");
    assert!(
        matches!(ev, Some(NvtEvent::Closed)),
        "eof must surface Closed, got {ev:?}"
    );
}

#[tokio::test]
async fn binary_escaped_output_from_a_real_peer_never_breaks_parsing() {
    use tokio::io::AsyncWriteExt;
    // Peer sends: "A" + IAC IAC + "B" + IAC SB 99 FF FF + "C" + IAC SE + "D".
    // RFC 854/855: subnegotiation payload (option 99 here) is control info,
    // NEVER NVT data — it must not reach the renderer whether or not SE
    // arrived; only surrounding data bytes (A \xff B, then D) render.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        s.write_all(b"A").await.unwrap();
        s.write_all(&[255u8, 255]).await.unwrap(); // literal 0xFF
        s.write_all(b"B").await.unwrap();
        s.write_all(&[255u8, 250, 99, 0xFF, 0xFF]).await.unwrap(); // SB opt99…
        s.write_all(b"C").await.unwrap();
        s.write_all(&[255u8, 240]).await.unwrap(); // …closed by IAC SE
        s.write_all(b"D").await.unwrap();
        // hold the socket open briefly so the client reads everything
        tokio::time::sleep(Duration::from_millis(300)).await;
    });
    let mut session = NvtSession::connect(&addr, Duration::from_secs(2))
        .await
        .unwrap();
    let mut data = Vec::new();
    let mut closed = false;
    for _ in 0..12 {
        match tokio::time::timeout(Duration::from_millis(200), session.next_event()).await {
            Ok(Some(NvtEvent::Data(d))) => data.extend_from_slice(&d),
            Ok(Some(NvtEvent::Closed)) => {
                closed = true;
                break;
            }
            Ok(None) => break,
            Err(_) => break,
        }
    }
    let text = session.text().await.join("\n");
    assert!(text.contains("AB"), "data before SB renders, got {text:?}");
    assert!(text.contains("D"), "post-SE data renders, got {text:?}");
    assert!(
        !text.contains("ABC"),
        "SB payload C must never render, got {text:?}"
    );
    assert!(
        text.chars().any(|c| c == '\u{ff}') || data.contains(&0xFF),
        "one literal 0xFF must survive IAC decoding"
    );
    assert!(
        !data.windows(2).any(|w| w == b"BC"),
        "SB payload withheld from events"
    );
    assert!(closed || !data.is_empty(), "events observed");
}
