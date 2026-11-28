//! TCP forwarding over an established SSH session.
//!
//! - `open_forward` — local `-L` (P2-06): local listener, one `direct-tcpip`
//!   channel per accepted connection, bytes pump both ways.
//! - `open_dynamic_forward` — dynamic `-D` (P6-01): a local SOCKS5 server
//!   (RFC 1928, NO_AUTH + CONNECT only) whose CONNECT target becomes the
//!   `direct-tcpip` destination, resolved by the SSH server per connection.
//! - `open_remote_forward` — remote `-R` (P6-01): the real `tcpip-forward`
//!   global request; the server listens remotely and opens `forwarded-tcpip`
//!   channels that are pumped to a local target.
//!
//! Remote/dynamic live behind explicit handles the tunnel manager (P6-02)
//! drives; nothing faked, every failure surfaces typed.

use crate::engine::{SshEngine, SshHandler};
use app_errors::{AppError, AppResult, ErrorCode};
use connection_manager::profile::ConnectionProfile;
use credential_vault::Vault;
use russh::client::Handle;
use russh::ChannelMsg;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Handle for one running forward (`-L` or `-D`). Dropping it aborts the
/// accept loop task; the listener socket is released with it.
pub struct LocalForward {
    /// Local address actually bound (useful when port 0 was requested).
    pub local_addr: std::net::SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl LocalForward {
    /// Stops the forward (aborts accept + channel pumps).
    pub fn stop(self) {
        self.task.abort();
    }
}

/// RFC 1928 SOCKS5 reply/method codes we emit.
#[allow(dead_code)] // full RFC table kept for honest reply coverage
mod socks {
    pub const VERSION: u8 = 0x05;
    pub const NO_AUTH: u8 = 0x00;
    pub const NO_ACCEPTABLE: u8 = 0xFF;
    pub const CONNECT: u8 = 0x01;
    pub const SUCCESS: u8 = 0x00;
    pub const CONN_NOT_ALLOWED: u8 = 0x02;
    pub const NET_UNREACHABLE: u8 = 0x03;
    pub const HOST_UNREACHABLE: u8 = 0x04;
    pub const CONN_REFUSED: u8 = 0x05;
    pub const TTL_EXPIRED: u8 = 0x06;
    pub const CMD_NOT_SUPPORTED: u8 = 0x07;
    pub const ATYP_UNSUPPORTED: u8 = 0x08;
    pub const ATYP_IPV4: u8 = 0x01;
    pub const ATYP_DOMAIN: u8 = 0x03;
    pub const ATYP_IPV6: u8 = 0x04;
}
/// Starts a local forward: binds `local_port` (0 = OS-assigned) on
/// 127.0.0.1 and forwards every accepted connection through `handle` to
/// (`target_host`, `target_port`) as seen from the SSH server.
pub async fn open_forward(
    handle: Handle<SshHandler>,
    local_port: u16,
    target_host: String,
    target_port: u16,
) -> AppResult<LocalForward> {
    let listener = TcpListener::bind(("127.0.0.1", local_port))
        .await
        .map_err(|e| {
            AppError::new(
                ErrorCode::ConnectFailed,
                format!("local forward bind failed: {e}"),
            )
        })?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| AppError::new(ErrorCode::Internal, format!("local addr: {e}")))?;

    // The handle is shared across concurrent channels via Arc; russh Handle
    // is cheap to clone (sender halves).
    let handle = std::sync::Arc::new(handle);
    let target_host2 = target_host.clone();
    let task = tokio::spawn(async move {
        loop {
            let (stream, originator) = match listener.accept().await {
                Ok(x) => x,
                Err(_) => break,
            };
            let handle = handle.clone();
            let target_host = target_host2.clone();
            tokio::spawn(async move {
                if let Err(e) = pump(stream, originator, handle, target_host, target_port).await {
                    // Honest failure surface: the connection just dies; the
                    // error is logged for diagnosis.
                    eprintln!("ssh forward pump failed: {e}");
                }
            });
        }
    });

    Ok(LocalForward { local_addr, task })
}

/// Pumps one accepted TCP connection over one `direct-tcpip` channel.
async fn pump(
    mut stream: TcpStream,
    originator: std::net::SocketAddr,
    handle: std::sync::Arc<Handle<SshHandler>>,
    target_host: String,
    target_port: u16,
) -> AppResult<()> {
    let mut channel = handle
        .channel_open_direct_tcpip(
            target_host,
            target_port as u32,
            originator.ip().to_string(),
            originator.port() as u32,
        )
        .await
        .map_err(|e| {
            AppError::new(
                ErrorCode::ConnectFailed,
                format!("direct-tcpip open failed: {e}"),
            )
        })?;

    let mut buf = vec![0u8; 65536];
    loop {
        tokio::select! {
            r = stream.read(&mut buf) => {
                match r {
                    Ok(0) | Err(_) => {
                        let _ = channel.eof().await;
                        let _ = channel.close().await;
                        return Ok(());
                    }
                    Ok(n) => {
                        channel
                            .data(&buf[..n])
                            .await
                            .map_err(|e| AppError::new(ErrorCode::Internal, format!("forward write: {e}")))?;
                    }
                }
            }
            msg = channel.wait() => {
                match msg {
                    Some(ChannelMsg::Data { data }) => {
                        stream
                            .write_all(&data)
                            .await
                            .map_err(|e| AppError::new(ErrorCode::Internal, format!("forward read-out: {e}")))?;
                    }
                    Some(ChannelMsg::Eof) => {
                        let _ = stream.shutdown().await;
                    }
                    Some(ChannelMsg::Close) | None => {
                        let _ = stream.shutdown().await;
                        return Ok(());
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Starts a dynamic SOCKS5 forward (`-D`): binds `local_port` (0 =
/// OS-assigned) on 127.0.0.1 and serves RFC 1928 CONNECT requests; every
/// accepted target becomes one `direct-tcpip` channel whose destination the
/// SSH server resolves (SOCKS5 semantics: names resolve remotely).
///
/// Only the NO_AUTH method is offered; BIND/UDP ASSOCIATE are answered with
/// COMMAND_NOT_SUPPORTED (never silently ignored).
pub async fn open_dynamic_forward(
    handle: Handle<SshHandler>,
    local_port: u16,
) -> AppResult<LocalForward> {
    let listener = TcpListener::bind(("127.0.0.1", local_port))
        .await
        .map_err(|e| {
            AppError::new(
                ErrorCode::ConnectFailed,
                format!("dynamic forward bind failed: {e}"),
            )
        })?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| AppError::new(ErrorCode::Internal, format!("local addr: {e}")))?;

    let handle = std::sync::Arc::new(handle);
    let task = tokio::spawn(async move {
        loop {
            let (stream, originator) = match listener.accept().await {
                Ok(x) => x,
                Err(_) => break,
            };
            let handle = handle.clone();
            tokio::spawn(async move {
                if let Err(e) = socks5_serve(stream, originator, handle).await {
                    eprintln!("ssh dynamic forward failed: {e}");
                }
            });
        }
    });

    Ok(LocalForward { local_addr, task })
}

/// Serves one SOCKS5 client connection through `handle`.
async fn socks5_serve(
    mut stream: TcpStream,
    originator: std::net::SocketAddr,
    handle: std::sync::Arc<Handle<SshHandler>>,
) -> AppResult<()> {
    // Method negotiation: VER NMETHODS METHODS... — accept only NO_AUTH.
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).await.map_err(|e| {
        AppError::new(
            ErrorCode::ProtocolViolation,
            format!("socks5 greeting: {e}"),
        )
    })?;
    if head[0] != socks::VERSION {
        // Not SOCKS5: close without reply (never guess a protocol).
        return Ok(());
    }
    let nmethods = head[1] as usize;
    if nmethods == 0 {
        let _ = stream
            .write_all(&[socks::VERSION, socks::NO_ACCEPTABLE])
            .await;
        return Ok(());
    }
    let mut methods = vec![0u8; nmethods];
    stream
        .read_exact(&mut methods)
        .await
        .map_err(|e| AppError::new(ErrorCode::ProtocolViolation, format!("socks5 methods: {e}")))?;
    if !methods.contains(&socks::NO_AUTH) {
        let _ = stream
            .write_all(&[socks::VERSION, socks::NO_ACCEPTABLE])
            .await;
        return Ok(());
    }
    stream
        .write_all(&[socks::VERSION, socks::NO_AUTH])
        .await
        .map_err(|e| AppError::new(ErrorCode::Internal, format!("socks5 choice: {e}")))?;

    // Request: VER CMD RSV ATYP ADDR PORT.
    let mut req_head = [0u8; 4];
    stream
        .read_exact(&mut req_head)
        .await
        .map_err(|e| AppError::new(ErrorCode::ProtocolViolation, format!("socks5 request: {e}")))?;
    if req_head[0] != socks::VERSION || req_head[2] != 0x00 {
        let _ = write_socks_reply(&mut stream, socks::CMD_NOT_SUPPORTED).await;
        return Ok(());
    }
    if req_head[1] != socks::CONNECT {
        let _ = write_socks_reply(&mut stream, socks::CMD_NOT_SUPPORTED).await;
        return Ok(());
    }
    let target_host: String = match req_head[3] {
        socks::ATYP_IPV4 => {
            let mut b = [0u8; 4];
            stream.read_exact(&mut b).await.map_err(|e| {
                AppError::new(ErrorCode::ProtocolViolation, format!("socks5 addr: {e}"))
            })?;
            std::net::Ipv4Addr::from(b).to_string()
        }
        socks::ATYP_DOMAIN => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await.map_err(|e| {
                AppError::new(ErrorCode::ProtocolViolation, format!("socks5 addrlen: {e}"))
            })?;
            let mut name = vec![0u8; len[0] as usize];
            stream.read_exact(&mut name).await.map_err(|e| {
                AppError::new(ErrorCode::ProtocolViolation, format!("socks5 name: {e}"))
            })?;
            String::from_utf8(name).map_err(|_| {
                AppError::new(ErrorCode::ProtocolViolation, "socks5 target not UTF-8")
            })?
        }
        socks::ATYP_IPV6 => {
            let mut b = [0u8; 16];
            stream.read_exact(&mut b).await.map_err(|e| {
                AppError::new(ErrorCode::ProtocolViolation, format!("socks5 addr: {e}"))
            })?;
            std::net::Ipv6Addr::from(b).to_string()
        }
        _ => {
            let _ = write_socks_reply(&mut stream, socks::ATYP_UNSUPPORTED).await;
            return Ok(());
        }
    };
    let mut port_b = [0u8; 2];
    stream
        .read_exact(&mut port_b)
        .await
        .map_err(|e| AppError::new(ErrorCode::ProtocolViolation, format!("socks5 port: {e}")))?;
    let target_port = u16::from_be_bytes(port_b);

    // One direct-tcpip channel per SOCKS connection; the server resolves
    // the target (domain names travel verbatim).
    let channel = match handle
        .channel_open_direct_tcpip(
            target_host,
            target_port as u32,
            originator.ip().to_string(),
            originator.port() as u32,
        )
        .await
    {
        Ok(ch) => ch,
        Err(e) => {
            // Map the real channel-open failure to a SOCKS reply; the client
            // connection stays open long enough to receive it.
            let code = channel_failure_to_socks(&e.to_string());
            let _ = write_socks_reply(&mut stream, code).await;
            return Ok(());
        }
    };

    let _ = write_socks_reply(&mut stream, socks::SUCCESS).await;
    pump_stream_channel(stream, channel).await
}

/// Writes a 10-byte IPv4 SOCKS5 reply (BIND.ADDR 0.0.0.0:0, BND.PORT 0).
async fn write_socks_reply(stream: &mut TcpStream, code: u8) -> std::io::Result<()> {
    stream
        .write_all(&[
            socks::VERSION,
            code,
            0x00,
            socks::ATYP_IPV4,
            0,
            0,
            0,
            0,
            0,
            0,
        ])
        .await
}

/// russh channel-open failures carry no SOCKS mapping; classify by message.
fn channel_failure_to_socks(msg: &str) -> u8 {
    let m = msg.to_ascii_lowercase();
    if m.contains("refused") {
        socks::CONN_REFUSED
    } else if m.contains("unreachable") || m.contains("resolve") || m.contains("unknown host") {
        socks::HOST_UNREACHABLE
    } else if m.contains("denied") || m.contains("prohibited") {
        socks::CONN_NOT_ALLOWED
    } else if m.contains("network") {
        socks::NET_UNREACHABLE
    } else {
        socks::CONN_REFUSED
    }
}

/// Pump for an already-established channel (SOCKS path, channel consumed).
async fn pump_stream_channel(
    mut stream: TcpStream,
    mut channel: russh::Channel<russh::client::Msg>,
) -> AppResult<()> {
    let mut buf = vec![0u8; 65536];
    loop {
        tokio::select! {
            r = stream.read(&mut buf) => {
                match r {
                    Ok(0) | Err(_) => {
                        let _ = channel.eof().await;
                        let _ = channel.close().await;
                        return Ok(());
                    }
                    Ok(n) => {
                        channel
                            .data(&buf[..n])
                            .await
                            .map_err(|e| AppError::new(ErrorCode::Internal, format!("forward write: {e}")))?;
                    }
                }
            }
            msg = channel.wait() => {
                match msg {
                    Some(ChannelMsg::Data { data }) => {
                        stream
                            .write_all(&data)
                            .await
                            .map_err(|e| AppError::new(ErrorCode::Internal, format!("forward read-out: {e}")))?;
                    }
                    Some(ChannelMsg::Eof) => {
                        let _ = stream.shutdown().await;
                    }
                    Some(ChannelMsg::Close) | None => {
                        let _ = stream.shutdown().await;
                        return Ok(());
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Handle for one running remote forward (`-R`).
pub struct RemoteForward {
    /// Address the server reports as bound (verbatim from the reply).
    pub bound_address: String,
    /// Port the server reports as bound (the real value when 0 was requested).
    pub bound_port: u16,
    accepted: tokio::sync::mpsc::UnboundedReceiver<russh::Channel<russh::client::Msg>>,
    /// The session that owns the `tcpip-forward` registration (single owner).
    handle: Handle<SshHandler>,
}

impl RemoteForward {
    /// Cancels the forward on the server (`cancel-tcpip-forward` global
    /// request over the owning session) and drops the accept queue.
    pub async fn stop(self) {
        let RemoteForward {
            handle,
            bound_address,
            bound_port,
            accepted,
            ..
        } = self;
        let _ = handle
            .cancel_tcpip_forward(bound_address, bound_port as u32)
            .await;
        drop(accepted);
    }

    /// Drains accepted `forwarded-tcpip` channels, pumping each to a fresh
    /// local connection to (`target_host`, `target_port`). Spawns one pump
    /// per channel; the returned task ends when the forward is stopped.
    pub fn spawn_pump(
        &mut self,
        target_host: String,
        target_port: u16,
    ) -> tokio::task::JoinHandle<()> {
        // Split the receiver out so the task owns the drain while the
        // RemoteForward keeps the handle for `stop()`.
        let rx = std::mem::replace(&mut self.accepted, tokio::sync::mpsc::unbounded_channel().1);
        tokio::spawn(async move {
            let mut rx = rx;
            while let Some(channel) = rx.recv().await {
                let target =
                    tokio::net::TcpStream::connect((target_host.as_str(), target_port)).await;
                let mut target = match target {
                    Ok(t) => t,
                    Err(e) => {
                        eprintln!("remote forward target dial failed: {e}");
                        continue;
                    }
                };
                let mut stream = channel.into_stream();
                tokio::spawn(async move {
                    let mut buf = [0u8; 65536];
                    let mut tbuf = [0u8; 65536];
                    loop {
                        tokio::select! {
                            r = stream.read(&mut buf) => {
                                match r {
                                    Ok(0) | Err(_) => { let _ = target.shutdown().await; return; }
                                    Ok(n) => { if target.write_all(&buf[..n]).await.is_err() { return; } }
                                }
                            }
                            r = target.read(&mut tbuf) => {
                                match r {
                                    Ok(0) | Err(_) => { let _ = stream.shutdown().await; return; }
                                    Ok(n) => { if stream.write_all(&tbuf[..n]).await.is_err() { return; } }
                                }
                            }
                        }
                    }
                });
            }
        })
    }
}

/// Starts a remote forward (`-R`) over a FRESH dial with the
/// `forwarded-tcpip` queue armed from the start: the real `tcpip-forward`
/// global request is sent after auth; the server then listens on
/// `bind_address:bind_port` and opens `forwarded-tcpip` channels for each
/// inbound connection, which land in the queue via
/// `SshHandler::server_channel_open_forwarded_tcpip` and are surfaced to the
/// caller through [`RemoteForward::spawn_pump`].
pub async fn open_remote_forward(
    profile: &ConnectionProfile,
    db: app_db::Db,
    vault: Arc<Vault>,
    bind_address: &str,
    bind_port: u16,
) -> AppResult<RemoteForward> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = SshEngine::dial_for_profile_with_queue(profile, db, vault, Some(tx)).await?;

    let port = handle
        .tcpip_forward(bind_address, bind_port as u32)
        .await
        .map_err(|e| {
            AppError::new(
                ErrorCode::ConnectFailed,
                format!("tcpip-forward rejected by server: {e}"),
            )
        })?;

    Ok(RemoteForward {
        bound_address: bind_address.to_string(),
        bound_port: port as u16,
        accepted: rx,
        handle,
    })
    // target dial happens per accepted channel in spawn_pump
}
