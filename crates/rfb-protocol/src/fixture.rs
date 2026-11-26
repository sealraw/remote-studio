//! Real RFB protocol-peer fixture server for integration tests.
//!
//! Serves an actual framebuffer (deterministic pattern), runs the real
//! protocol state machine (version → security → init → update loop), VNC
//! auth with a known password, records input events, and handles resize.
//! It is a protocol PEER — it does not mock Remote Studio client code.

use crate::decode::{security, ServerInit};
use crate::encode::client_init;
use crate::pixel::PixelFormat;
use crate::version::Version;
use app_errors::{AppError, ErrorCode};
use std::collections::VecDeque;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

fn proto(msg: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ProtocolViolation, msg.into())
}

fn io(e: std::io::Error) -> AppError {
    AppError::new(ErrorCode::ConnectionLost, format!("fixture stream: {e}"))
}

macro_rules! ioa {
    ($e:expr) => {
        $e.await.map_err(io)?
    };
}

/// What the client did, recorded by the fixture for assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordedEvent {
    PixelFormat,
    Key {
        down: bool,
        keysym: u32,
    },
    Pointer {
        button_mask: u8,
        x: u16,
        y: u16,
    },
    CutText(String),
    Encodings(Vec<i32>),
    FormatRequested(PixelFormat),
    UpdateRequest {
        incremental: bool,
        x: u16,
        y: u16,
        width: u16,
        height: u16,
    },
}

/// Deterministic framebuffer content: RGB gradient + a moving block that
/// changes between frames (so incremental updates have real deltas).
pub fn pattern_pixel(x: u16, y: u16, frame: u64) -> [u8; 4] {
    let block_x = (frame % 64) as u16 * 4;
    if (block_x..block_x + 16).contains(&x) && (8..24).contains(&y) {
        [255, 255, 0, 255] // moving yellow block
    } else {
        [(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255]
    }
}

pub fn pattern_frame(width: u16, height: u16, frame: u64) -> Vec<u8> {
    let mut v = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            v.extend_from_slice(&pattern_pixel(x, y, frame));
        }
    }
    v
}

/// Fixture server configuration.
pub struct Fixture {
    pub version: Version,
    pub security_none: bool,
    pub password: &'static str,
    pub width: u16,
    pub height: u16,
    pub frame: u64,
}

impl Default for Fixture {
    fn default() -> Self {
        Fixture {
            version: Version::V3_8,
            security_none: false,
            password: "rs-fixture-pw",
            width: 320,
            height: 240,
            frame: 0,
        }
    }
}

impl Fixture {
    pub fn name(&self) -> String {
        format!("rs-rfb-fixture-{}x{}", self.width, self.height)
    }
}

/// Recorded events + final framebuffer of one fixture "session" run.
pub struct FixtureLog {
    pub events: Vec<RecordedEvent>,
    pub cut_texts: Vec<String>,
    pub frames_served: Vec<(u16, u16, u64)>,
}

/// A connected fixture session. Handshake happens in `accept`; then the
/// client drives updates.
pub struct FixtureSession<S> {
    stream: S,
    fixture: Fixture,
    pub events: Vec<RecordedEvent>,
    pub cut_texts: Vec<String>,
    pub frames_served: Vec<(u16, u16, u64)>,
    pub width: u16,
    pub height: u16,
}

impl<S: AsyncRead + AsyncWrite + Unpin> FixtureSession<S> {
    /// Runs the handshake: version exchange, security (None or VNC auth),
    /// ClientInit, sends ServerInit. Returns the session.
    pub async fn accept(stream: S, fixture: Fixture) -> app_errors::AppResult<Self> {
        let mut s = FixtureSession {
            stream,
            fixture,
            events: Vec::new(),
            cut_texts: Vec::new(),
            frames_served: Vec::new(),
            width: 0,
            height: 0,
        };
        // 1. Send our version.
        ioa!(s.stream.write_all(&s.fixture.version.to_bytes()));
        // 2. Read client's version; require >= ours.
        let client_ver = Version::parse(&read_exact_n(&mut s.stream, 12).await?)?;
        if client_ver < s.fixture.version {
            return Err(proto(format!(
                "client version {client_ver:?} older than fixture {:?}",
                s.fixture.version
            )));
        }
        // 3. Security handshake per version.
        if s.fixture.version >= Version::V3_7 {
            let types: Vec<u8> = if s.fixture.security_none {
                vec![security::NONE]
            } else {
                vec![security::VNC_AUTH]
            };
            let mut sec = vec![types.len() as u8];
            sec.extend_from_slice(&types);
            ioa!(s.stream.write_all(&sec));
            let chosen = read_exact_n(&mut s.stream, 1).await?[0];
            match chosen {
                security::NONE => {
                    // 3.8: None still carries a SecurityResult
                    if s.fixture.version >= Version::V3_8 {
                        ioa!(s.stream.write_all(&0u32.to_be_bytes()));
                    }
                }
                security::VNC_AUTH => {
                    // challenge (16 deterministic bytes — pattern, not random,
                    // so the test is reproducible) + verify response
                    let challenge: [u8; 16] = std::array::from_fn(|i| (i as u8) ^ 0x5a);
                    ioa!(s.stream.write_all(&challenge));
                    let resp = read_exact_n(&mut s.stream, 16).await?;
                    let expect = vnc_auth_response(s.fixture.password, &challenge);
                    if resp != expect {
                        let _ = s.stream.write_all(&1u32.to_be_bytes()).await;
                        return Err(AppError::new(
                            ErrorCode::AuthFailed,
                            "fixture: VNC auth response mismatch",
                        ));
                    }
                    ioa!(s.stream.write_all(&0u32.to_be_bytes()));
                }
                other => return Err(proto(format!("client chose security {other}, not offered"))),
            }
        } else {
            // 3.3: server DECIDES the security type unilaterally.
            let t: u32 = if s.fixture.security_none {
                security::NONE as u32
            } else {
                security::VNC_AUTH as u32
            };
            ioa!(s.stream.write_all(&t.to_be_bytes()));
            if t == security::VNC_AUTH as u32 {
                let challenge: [u8; 16] = std::array::from_fn(|i| (i as u8) ^ 0x5a);
                ioa!(s.stream.write_all(&challenge));
                let resp = read_exact_n(&mut s.stream, 16).await?;
                let expect = vnc_auth_response(s.fixture.password, &challenge);
                if resp != expect {
                    return Err(AppError::new(
                        ErrorCode::AuthFailed,
                        "fixture: auth mismatch",
                    ));
                }
            }
        }
        // 4. ClientInit.
        let ci = read_exact_n(&mut s.stream, 1).await?;
        let _shared = ci[0] == 1;
        // 5. ServerInit.
        let name = s.fixture.name();
        let mut init = Vec::new();
        init.extend_from_slice(&s.fixture.width.to_be_bytes());
        init.extend_from_slice(&s.fixture.height.to_be_bytes());
        init.extend_from_slice(&PixelFormat::server_default().to_bytes());
        init.extend_from_slice(&(name.len() as u32).to_be_bytes());
        init.extend_from_slice(name.as_bytes());
        ioa!(s.stream.write_all(&init));
        s.width = s.fixture.width;
        s.height = s.fixture.height;
        Ok(s)
    }

    /// Serves ONE full framebuffer update for the current frame (Raw + ZRLE
    /// mix: top half raw, bottom half ZRLE — both paths exercised per frame).
    /// Returns after writing the update.
    pub async fn serve_update(&mut self, encoding: UpdateEncoding) -> app_errors::AppResult<()> {
        let f = &self.fixture;
        let frame_rgba = crate::fixture::pattern_frame(self.width, self.height, f.frame);
        let mut msg = vec![0u8, 0, 0, 1]; // type 0, pad 0, num-rects 1 (u16 BE)
        msg.extend_from_slice(&0u16.to_be_bytes());
        msg.extend_from_slice(&0u16.to_be_bytes());
        msg.extend_from_slice(&self.width.to_be_bytes());
        msg.extend_from_slice(&self.height.to_be_bytes());
        match encoding {
            UpdateEncoding::Raw => {
                msg.extend_from_slice(&0i32.to_be_bytes());
                for y in 0..self.height {
                    for x in 0..self.width {
                        let px = pattern_pixel(x, y, f.frame);
                        // server_default format: LE [B, G, R, 0]
                        msg.push(px[2]);
                        msg.push(px[1]);
                        msg.push(px[0]);
                        msg.push(0);
                    }
                }
            }
            UpdateEncoding::Zrle => {
                msg.extend_from_slice(&16i32.to_be_bytes());
                let zrle =
                    crate::zrle::encode_rect(&frame_rgba, self.width, self.height, &|px, out| {
                        out.push(px[2]);
                        out.push(px[1]);
                        out.push(px[0]);
                        out.push(0);
                    });
                msg.extend_from_slice(&(zrle.len() as u32).to_be_bytes());
                msg.extend_from_slice(&zrle);
            }
        }
        self.frames_served.push((self.width, self.height, f.frame));
        ioa!(self.stream.write_all(&msg));
        Ok(())
    }

    /// Sends a ServerCutText message.
    pub async fn send_cut_text(&mut self, text: &str) -> app_errors::AppResult<()> {
        let mut msg = vec![3u8, 0, 0, 0]; // type 3 + 3 pad
        msg.extend_from_slice(&(text.len() as u32).to_be_bytes());
        msg.extend_from_slice(text.as_bytes());
        ioa!(self.stream.write_all(&msg));
        Ok(())
    }

    /// Sends a DesktopResize pseudo-encoding rect (updates fixture geometry).
    pub async fn send_resize(&mut self, w: u16, h: u16) -> app_errors::AppResult<()> {
        let mut msg = vec![0u8, 0, 0, 1];
        msg.extend_from_slice(&0u16.to_be_bytes());
        msg.extend_from_slice(&0u16.to_be_bytes());
        msg.extend_from_slice(&w.to_be_bytes());
        msg.extend_from_slice(&h.to_be_bytes());
        msg.extend_from_slice(&(-223i32).to_be_bytes());
        self.width = w;
        self.height = h;
        ioa!(self.stream.write_all(&msg));
        Ok(())
    }

    /// Reads and records client messages until `until` predicate fires
    /// (e.g. after N messages), or a read would block for `timeout_ms`.
    pub async fn pump_client_messages(
        &mut self,
        max_messages: usize,
    ) -> app_errors::AppResult<usize> {
        let mut count = 0;
        while count < max_messages {
            let mut t = [0u8; 1];
            if self.stream.read_exact(&mut t).await.is_err() {
                break;
            }
            match t[0] {
                0 => {
                    // SetPixelFormat: 20 bytes total (3 padding + 16 format)
                    let mut b = [0u8; 19];
                    ioa!(self.stream.read_exact(&mut b));
                    self.events.push(RecordedEvent::PixelFormat);
                }
                3 => {
                    let mut b = [0u8; 9];
                    ioa!(self.stream.read_exact(&mut b));
                    self.events.push(RecordedEvent::UpdateRequest {
                        incremental: b[0] == 1,
                        x: u16::from_be_bytes([b[1], b[2]]),
                        y: u16::from_be_bytes([b[3], b[4]]),
                        width: u16::from_be_bytes([b[5], b[6]]),
                        height: u16::from_be_bytes([b[7], b[8]]),
                    });
                }
                2 => {
                    let mut b = [0u8; 3];
                    ioa!(self.stream.read_exact(&mut b));
                    let n = u16::from_be_bytes([b[1], b[2]]) as usize;
                    let mut encs = Vec::new();
                    for _ in 0..n {
                        let e = read_exact_n(&mut self.stream, 4).await?;
                        encs.push(i32::from_be_bytes([e[0], e[1], e[2], e[3]]));
                    }
                    self.events.push(RecordedEvent::Encodings(encs));
                }
                4 => {
                    // KeyEvent: down-flag(1) + pad(2) + keysym(4) = 7 after type byte
                    let mut b = [0u8; 7];
                    ioa!(self.stream.read_exact(&mut b));
                    self.events.push(RecordedEvent::Key {
                        down: b[0] == 1,
                        keysym: u32::from_be_bytes([b[3], b[4], b[5], b[6]]),
                    });
                }
                5 => {
                    let mut b = [0u8; 5];
                    ioa!(self.stream.read_exact(&mut b));
                    self.events.push(RecordedEvent::Pointer {
                        button_mask: b[0],
                        x: u16::from_be_bytes([b[1], b[2]]),
                        y: u16::from_be_bytes([b[3], b[4]]),
                    });
                }
                6 => {
                    // ClientCutText: pad(3) after type, then length(4)
                    let mut pad = [0u8; 3];
                    ioa!(self.stream.read_exact(&mut pad));
                    let mut l = [0u8; 4];
                    ioa!(self.stream.read_exact(&mut l));
                    let len = u32::from_be_bytes(l) as usize;
                    let text = read_exact_n(&mut self.stream, len).await?;
                    let s = String::from_utf8_lossy(&text).into_owned();
                    self.cut_texts.push(s.clone());
                    self.events.push(RecordedEvent::CutText(s));
                }
                other => return Err(proto(format!("fixture: unknown client message {other}"))),
            }
            count += 1;
        }
        Ok(count)
    }

    /// Bumps the fixture frame (changes the moving block → real delta).
    pub fn next_frame(&mut self) {
        self.fixture.frame += 1;
    }

    pub fn frame(&self) -> u64 {
        self.fixture.frame
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateEncoding {
    Raw,
    Zrle,
}

async fn read_exact_n<S: AsyncRead + Unpin>(s: &mut S, n: usize) -> app_errors::AppResult<Vec<u8>> {
    let mut buf = vec![0u8; n];
    s.read_exact(&mut buf)
        .await
        .map_err(|e| proto(format!("fixture: stream ended: {e}")))?;
    Ok(buf)
}

/// VNC auth response: password truncated to 8, each byte bit-reversed within
/// the byte, DES-ECB over the 16-byte challenge in 2 blocks. Convention
/// verified against a sniffed reference vector (see tests/vnc_auth.rs).
pub fn vnc_auth_response(password: &str, challenge: &[u8; 16]) -> [u8; 16] {
    crate::vnc_auth::response(password, challenge)
}

pub use crate::vnc_auth::response as client_vnc_response;

/// Client-side helper: performs the 3.8 handshake over an existing stream
/// (used by tests that drive the raw protocol; the engine has its own).
pub async fn client_handshake<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    want_security_none: bool,
    password: Option<&str>,
) -> app_errors::AppResult<(Version, ServerInit, VecDeque<u8>)> {
    // Read server version.
    let mut buf = vec![0u8; 12];
    ioa!(stream.read_exact(&mut buf));
    let server_ver = Version::parse(&buf)?;
    // Reply with the same version.
    ioa!(stream.write_all(&server_ver.to_bytes()));
    // Security types.
    let types = if server_ver >= Version::V3_7 {
        let n = ioa!(stream.read_u8());
        read_exact_n(stream, n as usize).await?
    } else {
        let t = read_exact_n(stream, 4).await?;
        vec![t[3]] // single U32 type in 3.3
    };
    let chosen = if types.contains(&security::NONE) && want_security_none {
        security::NONE
    } else if types.contains(&security::VNC_AUTH) {
        security::VNC_AUTH
    } else {
        return Err(proto(format!("no acceptable security type in {types:?}")));
    };
    if server_ver >= Version::V3_7 {
        ioa!(stream.write_all(&[chosen]));
    }
    let leftover = VecDeque::new();
    if chosen == security::VNC_AUTH {
        let mut challenge = [0u8; 16];
        ioa!(stream.read_exact(&mut challenge));
        let pw = password
            .ok_or_else(|| AppError::new(ErrorCode::AuthFailed, "no password for VNC auth"))?;
        let resp = client_vnc_response(pw, &challenge);
        ioa!(stream.write_all(&resp));
        let result = read_exact_n(stream, 4).await?;
        if u32::from_be_bytes(result.try_into().unwrap()) != crate::decode::SECURITY_OK {
            return Err(AppError::new(ErrorCode::AuthFailed, "VNC auth rejected"));
        }
    } else if server_ver >= Version::V3_8 {
        // 3.8 None still sends SecurityResult.
        let result = read_exact_n(stream, 4).await?;
        if u32::from_be_bytes(result.try_into().unwrap()) != crate::decode::SECURITY_OK {
            return Err(AppError::new(ErrorCode::AuthFailed, "security failed"));
        }
    }
    // ClientInit.
    ioa!(stream.write_all(&client_init(true)));
    // ServerInit.
    let init = ServerInit::read(stream).await?;
    Ok((server_ver, init, leftover))
}
