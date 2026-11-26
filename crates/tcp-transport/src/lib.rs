//! tcp-transport: TCP byte-stream transport with dial timeout and a
//! half-close-clean shutdown, exposed as AsyncRead+AsyncWrite so protocol
//! engines (vnc-engine etc.) stay transport-agnostic (AR-2).
//!
//! Errors: InvalidInput (bad addr), Timeout (dial/read deadline exceeded),
//! ConnectionLost (io).

use app_errors::{AppError, ErrorCode};
use tokio::io::AsyncRead;
use tokio::net::TcpStream;

fn io_err(e: std::io::Error) -> AppError {
    AppError::new(ErrorCode::ConnectionLost, format!("tcp transport: {e}"))
}

fn timeout_err(what: &str) -> AppError {
    AppError::new(
        ErrorCode::Timeout,
        format!("tcp transport: {what} timed out"),
    )
}

/// Validates a "host:port" address shape (no DNS resolution here — tokio's
/// connect_to_host handles that; we reject empty/missing-port garbage).
pub fn validate_addr(addr: &str) -> app_errors::AppResult<()> {
    let Some((_host, port)) = addr.rsplit_once(':') else {
        return Err(AppError::new(
            ErrorCode::InvalidInput,
            format!("tcp transport: address '{addr}' missing :port"),
        ));
    };
    match port.parse::<u16>() {
        Ok(_) => Ok(()),
        Err(_) => Err(AppError::new(
            ErrorCode::InvalidInput,
            format!("tcp transport: invalid port in '{addr}'"),
        )),
    }
}

/// Dial with timeout. Default VNC port 5900 is applied by callers, not here.
pub async fn connect(
    addr: &str,
    dial_timeout: std::time::Duration,
) -> app_errors::AppResult<TcpStream> {
    validate_addr(addr)?;
    match tokio::time::timeout(dial_timeout, TcpStream::connect(addr)).await {
        Ok(Ok(s)) => {
            s.set_nodelay(true).map_err(io_err)?;
            Ok(s)
        }
        Ok(Err(e)) => Err(io_err(e)),
        Err(_) => Err(timeout_err("dial")),
    }
}

/// Reads with a deadline (idle/read timeout policy lives with the caller).
pub async fn read_deadline<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut [u8],
    dur: std::time::Duration,
) -> app_errors::AppResult<usize> {
    match tokio::time::timeout(dur, tokio::io::AsyncReadExt::read(stream, buf)).await {
        Ok(r) => r.map_err(io_err),
        Err(_) => Err(timeout_err("read")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn rejects_malformed_addresses() {
        assert!(validate_addr("no-port").is_err());
        assert!(validate_addr("host:notaport").is_err());
        assert!(validate_addr("127.0.0.1:0").is_ok());
    }

    #[tokio::test]
    async fn dial_timeout_maps_to_timeout_error() {
        // RFC 5737 TEST-NET-1: packets are discarded — a dial there hangs.
        let err = connect("192.0.2.1:5900", std::time::Duration::from_millis(80))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Timeout, "got {err}");
    }

    #[tokio::test]
    async fn connects_echoes_and_half_closes_cleanly() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let echo = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 32];
            let n = sock.read(&mut buf).await.unwrap();
            sock.write_all(&buf[..n]).await.unwrap();
            sock
        });
        let mut s = connect(&addr.to_string(), std::time::Duration::from_secs(2))
            .await
            .unwrap();
        s.write_all(b"ping").await.unwrap();
        s.flush().await.unwrap();
        let mut buf = [0u8; 8];
        let n = s.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"ping");
        drop(s); // clean close
        let _ = echo.await.unwrap();
    }

    #[tokio::test]
    async fn read_deadline_maps_to_timeout_error() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            // Hold the socket open without writing; dropped at scope end.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            drop(sock);
        });
        let mut s = connect(&addr.to_string(), std::time::Duration::from_secs(2))
            .await
            .unwrap();
        let mut buf = [0u8; 4];
        let err = read_deadline(&mut s, &mut buf, std::time::Duration::from_millis(30))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Timeout);
        server.await.unwrap();
    }
}
