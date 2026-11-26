//! Shared test-support byte builders (cfg(test) only): exact wire payloads
//! used by decode tests. Split-frame tolerance is exercised by feeding these
//! bytes one at a time through a cursor stream.

use crate::pixel::PixelFormat;
use std::io::Cursor;
use tokio::io::duplex;

/// Builds a full ServerInit payload (20-byte head + name).
pub fn server_init_bytes(width: u16, height: u16, name: &str) -> Cursor<Vec<u8>> {
    let mut v = Vec::new();
    v.extend_from_slice(&width.to_be_bytes());
    v.extend_from_slice(&height.to_be_bytes());
    v.extend_from_slice(&PixelFormat::server_default().to_bytes());
    v.extend_from_slice(&(name.len() as u32).to_be_bytes());
    v.extend_from_slice(name.as_bytes());
    Cursor::new(v)
}

/// Builds a FramebufferUpdate message with one Raw rect (given raw pixels).
pub fn raw_update_msg(x: u16, y: u16, w: u16, h: u16, pixels: &[u8]) -> Vec<u8> {
    let mut v = vec![0u8, 0, 0, 1];
    v.extend_from_slice(&x.to_be_bytes());
    v.extend_from_slice(&y.to_be_bytes());
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&0i32.to_be_bytes());
    v.extend_from_slice(pixels);
    v
}

/// Wraps bytes in a reader that delivers ONE byte per read call (worst-case
/// fragmentation — proves the parser is split-read tolerant).
pub fn feed_bytewise(bytes: &[u8]) -> Bytewise {
    Bytewise {
        inner: bytes.to_vec(),
        pos: 0,
    }
}

pub struct Bytewise {
    inner: Vec<u8>,
    pos: usize,
}

impl tokio::io::AsyncRead for Bytewise {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.pos >= self.inner.len() {
            return std::task::Poll::Ready(Ok(()));
        }
        let b = self.inner[self.pos];
        self.pos += 1;
        let slice = buf.initialize_unfilled();
        slice[0] = b;
        buf.advance(1);
        std::task::Poll::Ready(Ok(()))
    }
}

/// Duplex pair (in-memory transport for handshake tests).
pub fn pair(buffer: usize) -> (tokio::io::DuplexStream, tokio::io::DuplexStream) {
    duplex(buffer)
}
