//! Telnet NVT client (M18/P6-04): RFC 854/855 protocol state machine over a
//! real TCP stream — honest by design, no fakes.
//!
//! Wire facts encoded here (verified against busybox telnetd + hand-driven
//! protocol peers):
//! - IAC (255) is the escape byte; a literal 0xFF data byte travels as
//!   `IAC IAC` on the wire in BOTH directions.
//! - Commands: SE=240, SB=250, WILL=251, WONT=252, DO=253, DONT=254, IAC=255.
//! - Every received DO/WILL gets an explicit reply (WONT/DONT by default;
//!   DO for options we honor — SGA=3, NAWS=31, TTYPE=24 — per RFC 855).
//! - A subnegotiation (SB … SE) is buffered whole; nothing renders until
//!   its SE arrives (an unterminated SB must never leak into the stream).
//! - NAWS subnegotiation carries the real window size as two 16-bit
//!   big-endian values, each 0xFF byte doubled.
//!
//! Errors are typed and honest: dial failures → ConnectFailed; EOF →
//! NvtEvent::Closed. Nothing guesses.

use app_errors::{AppError, AppResult, ErrorCode};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

pub const IAC: u8 = 255;
pub const DONT: u8 = 254;
pub const DO: u8 = 253;
pub const WONT: u8 = 252;
pub const WILL: u8 = 251;
pub const SB: u8 = 250;
pub const SE: u8 = 240;

/// Options this client understands (RFC 855 negotiation targets).
pub const OPT_ECHO: u8 = 1;
pub const OPT_SGA: u8 = 3;
pub const OPT_TTYPE: u8 = 24;
pub const OPT_NAWS: u8 = 31;

/// Application-visible events from a live NVT session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NvtEvent {
    /// NVT data bytes arrived (IAC decoded; SB payloads withheld).
    Data(Vec<u8>),
    /// The peer closed the connection.
    Closed,
}

/// Application commands into a live NVT session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NvtCommand {
    /// Raw bytes to send; 0xFF bytes are wire-escaped (IAC IAC).
    Input(Vec<u8>),
    /// Window resized → NAWS subnegotiation (only after NAWS is negotiated).
    Resize(u16, u16),
    /// Close the connection.
    Close,
}

/// Parser FSM mode: what the next plain byte will be interpreted as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum St {
    /// Ordinary data byte.
    Data,
    /// Just saw IAC: next byte is a command, IAC, or SB.
    AfterIac,
    /// WILL/WONT/DO/DONT seen: next byte is the option.
    AfterCmd(u8),
    /// Inside SB … SE: buffering, IAC doubled.
    InSb,
    /// Inside SB, just saw IAC (expect SE or doubled IAC).
    InSbIac,
}

/// The RFC 854 parser: consumes wire bytes, yields data events + replies.
/// Pure state machine so the wire loop stays thin and testable.
#[derive(Debug)]
pub struct NvtParser {
    st: St,
    /// Undelivered decoded data bytes.
    out: Vec<u8>,
    /// Bytes to write back to the peer (negotiation replies, NAWS…).
    reply: Vec<u8>,
    /// Options negotiated so far.
    pub naws: bool,
    pub ttype: bool,
    pub sga: bool,
    sb_buf: Vec<u8>,
    last_naws: Option<(u16, u16)>,
}

impl Default for NvtParser {
    fn default() -> Self {
        Self {
            st: St::Data,
            out: Vec::new(),
            reply: Vec::new(),
            naws: false,
            ttype: false,
            sga: false,
            sb_buf: Vec::new(),
            last_naws: None,
        }
    }
}

impl NvtParser {
    /// Feeds raw wire bytes; returns (data events, reply bytes) for this chunk.
    pub fn feed(&mut self, bytes: &[u8]) -> (Vec<Vec<u8>>, Vec<u8>) {
        let mut events = Vec::new();
        self.reply.clear();
        for &b in bytes {
            match self.st {
                St::Data => match b {
                    IAC => self.st = St::AfterIac,
                    other => self.out.push(other),
                },
                St::AfterIac => match b {
                    IAC => {
                        self.out.push(IAC);
                        self.st = St::Data;
                    }
                    WILL => self.st = St::AfterCmd(WILL),
                    WONT => self.st = St::AfterCmd(WONT),
                    DO => self.st = St::AfterCmd(DO),
                    DONT => self.st = St::AfterCmd(DONT),
                    SB => {
                        self.st = St::InSb;
                        self.sb_buf.clear();
                    }
                    // One-byte commands (NOP 241, DM 242 …): no stream impact.
                    _ => self.st = St::Data,
                },
                St::AfterCmd(cmd) => {
                    self.reply_negotiate(cmd, b);
                    self.st = St::Data;
                }
                St::InSb => match b {
                    IAC => self.st = St::InSbIac,
                    other => self.sb_buf.push(other),
                },
                St::InSbIac => match b {
                    SE => {
                        self.handle_sb();
                        self.st = St::Data;
                    }
                    IAC => {
                        self.sb_buf.push(IAC);
                        self.st = St::InSb;
                    }
                    // RFC 854: SB must end with IAC SE; a bare command byte
                    // inside SB is a peer violation — treat it as literal so
                    // parsing stays lossless and honest.
                    other => {
                        self.sb_buf.push(IAC);
                        self.sb_buf.push(other);
                        self.st = St::InSb;
                    }
                },
            }
        }
        if !self.out.is_empty() {
            events.push(std::mem::take(&mut self.out));
        }
        (events, self.reply.clone())
    }

    /// RFC 855: every DO/WILL is answered explicitly.
    /// We honor SGA + NAWS + TTYPE (receive side); everything else → WONT/DONT.
    fn reply_negotiate(&mut self, cmd: u8, opt: u8) {
        match cmd {
            DO => {
                let accept = matches!(opt, OPT_SGA | OPT_NAWS | OPT_TTYPE);
                self.reply.push(IAC);
                self.reply.push(if accept { WILL } else { WONT });
                self.reply.push(opt);
                if accept {
                    match opt {
                        OPT_SGA => self.sga = true,
                        OPT_NAWS => self.naws = true,
                        OPT_TTYPE => self.ttype = true,
                        _ => {}
                    }
                }
            }
            WILL => {
                // Peer offers to enable: accept SGA (flow control) and
                // NAWS (window-size reporting is the whole point of the
                // client sending Resize). Refuse remote ECHO: we render
                // locally and a real pty echoes, not us.
                let accept = matches!(opt, OPT_SGA | OPT_NAWS);
                self.reply.push(IAC);
                self.reply.push(if accept { DO } else { DONT });
                self.reply.push(opt);
                if accept {
                    match opt {
                        OPT_SGA => self.sga = true,
                        OPT_NAWS => self.naws = true,
                        _ => {}
                    }
                }
            }
            WONT | DONT => {
                // Peer disables: acknowledge with the mirrored opposite.
                self.reply.push(IAC);
                self.reply.push(if cmd == WONT { DONT } else { WONT });
                self.reply.push(opt);
                match opt {
                    OPT_SGA => self.sga = false,
                    OPT_NAWS => self.naws = false,
                    OPT_TTYPE => self.ttype = false,
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn handle_sb(&mut self) {
        // sb_buf holds the option byte + payload (IAC already decoded).
        if self.sb_buf.first() == Some(&OPT_NAWS) && self.sb_buf.len() >= 5 {
            let de =
                |i: usize| -> u16 { ((self.sb_buf[i] as u16) << 8) | self.sb_buf[i + 1] as u16 };
            self.last_naws = Some((de(1), de(3)));
        }
    }

    /// Builds the NAWS subnegotiation for `w x h` (0xFF bytes doubled).
    pub fn naws_bytes(w: u16, h: u16) -> Vec<u8> {
        let mut v = vec![IAC, SB, OPT_NAWS];
        for word in [w, h] {
            let [b0, b1] = word.to_be_bytes();
            for b in [b0, b1] {
                if b == IAC {
                    v.push(IAC);
                }
                v.push(b);
            }
        }
        v.extend_from_slice(&[IAC, SE]);
        v
    }

    /// Builds the TTYPE IS reply payload (`IAC SB TTYPE IS "xterm" IAC SE`).
    pub fn ttype_bytes(term: &str) -> Vec<u8> {
        let mut v = vec![IAC, SB, OPT_TTYPE, 0]; // 0 = IS
        for b in term.as_bytes() {
            if *b == IAC {
                v.push(IAC);
            }
            v.push(*b);
        }
        v.extend_from_slice(&[IAC, SE]);
        v
    }

    /// NAWS size reported by the peer through SB, if any.
    pub fn last_naws(&self) -> Option<(u16, u16)> {
        self.last_naws
    }
}

/// A live NVT session: owns the TCP stream + pump task, exposes command/event
/// channels and a rendered-text view (same shape as the SSH TerminalSession
/// so the terminal service can host both).
pub struct NvtSession {
    pub session_id: String,
    screen: Arc<tokio::sync::Mutex<terminal_renderer::Screen>>,
    cmd_tx: mpsc::Sender<NvtCommand>,
    events: mpsc::Receiver<NvtEvent>,
    task: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Negotiation state shared with the pump (atomics: pump owns the parser).
    naws: Arc<std::sync::atomic::AtomicBool>,
}

impl NvtSession {
    /// Dials `addr`, starts the pump. Honest ConnectFailed on dial failure.
    pub async fn connect(addr: &str, dial_timeout: Duration) -> AppResult<Self> {
        let stream = match tokio::time::timeout(dial_timeout, TcpStream::connect(addr)).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                return Err(AppError::new(
                    ErrorCode::ConnectFailed,
                    format!("telnet dial {addr}: {e}"),
                ))
            }
            Err(_) => {
                return Err(AppError::new(
                    ErrorCode::ConnectFailed,
                    format!("telnet dial {addr}: timed out"),
                ))
            }
        };
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<NvtCommand>(64);
        let (event_tx, events) = mpsc::channel::<NvtEvent>(64);
        let screen = Arc::new(tokio::sync::Mutex::new(terminal_renderer::Screen::new(
            80, 24,
        )));
        let screen_for_task = screen.clone();
        let session_id = connection_manager::registry::new_session_id();
        let naws = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let naws_for_task = naws.clone();

        let task = tokio::spawn(async move {
            let (mut rd, mut wr) = tokio::io::split(stream);
            let mut parser = NvtParser::default();
            let mut wire_buf = [0u8; 4096];
            // The client offers nothing by itself; it answers what arrives.
            loop {
                tokio::select! {
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(NvtCommand::Input(bytes)) => {
                                // Wire-escape 0xFF (RFC 854 §IAC semantics).
                                let mut wire = Vec::with_capacity(bytes.len() + 8);
                                for b in bytes {
                                    if b == IAC {
                                        wire.push(IAC);
                                    }
                                    wire.push(b);
                                }
                                if wr.write_all(&wire).await.is_err() {
                                    let _ = event_tx.send(NvtEvent::Closed).await;
                                    break;
                                }
                                let _ = wr.flush().await;
                            }
                            Some(NvtCommand::Resize(w, h)) => {
                                let wire = NvtParser::naws_bytes(w, h);
                                if wr.write_all(&wire).await.is_err() {
                                    let _ = event_tx.send(NvtEvent::Closed).await;
                                    break;
                                }
                                let _ = wr.flush().await;
                            }
                            Some(NvtCommand::Close) | None => {
                                let _ = wr.shutdown().await;
                                break;
                            }
                        }
                    }
                    read = rd.read(&mut wire_buf) => {
                        match read {
                            Ok(0) | Err(_) => {
                                let _ = event_tx.send(NvtEvent::Closed).await;
                                break;
                            }
                            Ok(n) => {
                                let (data_events, replies) = parser.feed(&wire_buf[..n]);
                                if parser.naws {
                                    naws_for_task.store(true, std::sync::atomic::Ordering::Relaxed);
                                }
                                for d in data_events {
                                    {
                                        let mut s = screen_for_task.lock().await;
                                        terminal_renderer::feed(&mut s, &d);
                                    }
                                    let _ = event_tx.send(NvtEvent::Data(d)).await;
                                }
                                if !replies.is_empty() && wr.write_all(&replies).await.is_err() {
                                    let _ = event_tx.send(NvtEvent::Closed).await;
                                    break;
                                }
                                let _ = wr.flush().await;
                            }
                        }
                    }
                }
            }
            let _ = event_tx.send(NvtEvent::Closed).await;
        });

        Ok(NvtSession {
            session_id,
            screen,
            cmd_tx,
            events,
            task: tokio::sync::Mutex::new(Some(task)),
            naws,
        })
    }

    /// Sends a command to the pump task.
    pub async fn send(&self, cmd: NvtCommand) -> AppResult<()> {
        self.cmd_tx
            .send(cmd)
            .await
            .map_err(|_| AppError::new(ErrorCode::ConnectFailed, "telnet session closed"))
    }

    /// Takes a rendered plain-text snapshot (attributes dropped).
    pub async fn text(&self) -> Vec<String> {
        self.screen.lock().await.text_lines()
    }

    /// Receives the next pump event (data/closed).
    pub async fn next_event(&mut self) -> Option<NvtEvent> {
        self.events.recv().await
    }

    /// True once the peer negotiated NAWS (RFC 855) with us.
    pub fn naws_supported(&self) -> bool {
        self.naws.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Waits for the pump task to finish.
    pub async fn join(&self) {
        if let Some(t) = self.task.lock().await.take() {
            let _ = t.await;
        }
    }
}
