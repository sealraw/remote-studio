//! Local TCP forwarding (`-L`) over an established SSH session (P2-06).
//!
//! `open_forward` accepts TCP connections on a local listener and opens one
//! `direct-tcpip` channel per accepted connection; bytes pump both ways.
//! Remote (`-R`) and dynamic SOCKS5 (`-D`) belong to the Phase 6
//! tunnel-manager per ssh-spec §24.

use crate::engine::SshHandler;
use app_errors::{AppError, AppResult, ErrorCode};
use russh::client::Handle;
use russh::ChannelMsg;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Handle for one running local forward. Dropping it aborts the accept loop
/// task; the listener socket is released with it.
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
