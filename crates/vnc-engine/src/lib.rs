//! vnc-engine: a complete VNC client session over ANY AsyncRead+AsyncWrite
//! transport (AR-2: transport-agnostic core). Owns:
//! - handshake (version → security → init) via rfb-protocol's fixture-proven
//!   client side,
//! - framebuffer state (RGBA) + dirty-rect tracking,
//! - update loop (full or incremental requests),
//! - input sending (key/pointer/cut-text),
//! - server events surfaced as typed VncEvent values.
//!
//! Error taxonomy: ProtocolViolation (malformed wire), AuthFailed, Timeout,
//! ConnectionLost (io), InvalidInput — verbatim messages, no swallowing.

use app_errors::{AppError, ErrorCode};
use rfb_protocol::decode::{read_server_message, Rect, ServerInit, UpdateMsg};
use rfb_protocol::encode::{client_cut_text, framebuffer_update_request, key_event, pointer_event};
use rfb_protocol::fixture::client_handshake;
use rfb_protocol::pixel::PixelFormat;
use rfb_protocol::version::Version;
use rfb_protocol::vnc_auth;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// One server-originated event, in poll order.
#[derive(Debug, Clone, PartialEq)]
pub enum VncEvent {
    /// Rects composited into the framebuffer; the pixel data is already in
    /// `framebuffer()` — this carries the dirty geometry for the renderer.
    FrameUpdate {
        dirty: Vec<(u16, u16, u16, u16)>,
    },
    ServerCutText(String),
    Resized {
        width: u16,
        height: u16,
    },
}

pub struct VncSession<S> {
    stream: S,
    format: PixelFormat,
    init: ServerInit,
    /// Framebuffer: width*height*4 RGBA bytes.
    fb: Vec<u8>,
    fb_width: u16,
    fb_height: u16,
}

impl<S: AsyncRead + AsyncWrite + Unpin> VncSession<S> {
    /// Full handshake: version negotiation, security (VNC auth password or
    /// None), ServerInit. `preferred_format` = what we ask the server to
    /// send (SetPixelFormat happens here; None keeps the server default).
    pub async fn connect(
        mut stream: S,
        password: Option<&str>,
        preferred_format: Option<PixelFormat>,
    ) -> app_errors::AppResult<Self> {
        let (version, init, _) = handshake_common(&mut stream, password).await?;
        let _ = version;
        if let Some(fmt) = &preferred_format {
            let msg = rfb_protocol::encode::set_pixel_format(fmt);
            stream.write_all(&msg).await.map_err(io_err)?;
            stream.flush().await.map_err(io_err)?;
        }
        let format = preferred_format.unwrap_or_else(PixelFormat::server_default);
        Ok(Self {
            fb: vec![0u8; init.width as usize * init.height as usize * 4],
            fb_width: init.width,
            fb_height: init.height,
            stream,
            format,
            init,
        })
    }

    pub fn server_init(&self) -> &ServerInit {
        &self.init
    }

    pub fn framebuffer(&self) -> (&[u8], u16, u16) {
        (&self.fb, self.fb_width, self.fb_height)
    }

    /// Requests a framebuffer update. `incremental` = only changes since the
    /// last served update (server semantics; we still composite all rects).
    pub async fn request_update(&mut self, incremental: bool) -> app_errors::AppResult<()> {
        let msg = framebuffer_update_request(incremental, 0, 0, self.fb_width, self.fb_height);
        self.stream.write_all(&msg).await.map_err(io_err)?;
        self.stream.flush().await.map_err(io_err)?;
        Ok(())
    }

    /// Reads ONE server message and folds it into state. Returns the event
    /// (FrameUpdate / ServerCutText / Resized) or None for silent messages
    /// (Bell).
    pub async fn poll_event(&mut self) -> app_errors::AppResult<Option<VncEvent>> {
        match read_server_message(&mut self.stream, &self.format).await? {
            UpdateMsg::FramebufferUpdate { rects } => {
                let mut dirty = Vec::with_capacity(rects.len());
                for rect in &rects {
                    match rect {
                        Rect::Raw {
                            x,
                            y,
                            width,
                            height,
                            pixels,
                            ..
                        } => {
                            self.composite_raw(*x, *y, *width, *height, pixels)?;
                            dirty.push((*x, *y, *width, *height));
                        }
                        Rect::CopyRect {
                            x,
                            y,
                            width,
                            height,
                            src_x,
                            src_y,
                        } => {
                            self.composite_copyrect(*x, *y, *width, *height, *src_x, *src_y);
                            dirty.push((*x, *y, *width, *height));
                        }
                        Rect::Zrle {
                            x,
                            y,
                            width,
                            height,
                            tiles,
                            ..
                        } => {
                            let decoded = rfb_protocol::zrle::decode_rect(
                                tiles,
                                *width,
                                *height,
                                &|raw: &[u8]| self.format.pixel_to_rgba(raw),
                                self.format.bytes_per_pixel(),
                            )?;
                            self.composite_rgba(*x, *y, *width, *height, &decoded)?;
                            dirty.push((*x, *y, *width, *height));
                        }
                        Rect::Cursor { .. } => { /* shape update; engine drops until P4-04 renders cursors */
                        }
                        Rect::Unsupported { encoding, .. } => {
                            return Err(AppError::new(
                                ErrorCode::ProtocolViolation,
                                format!("server sent unsupported encoding {encoding}"),
                            ));
                        }
                        Rect::DesktopResize { width, height } => {
                            self.fb_width = *width;
                            self.fb_height = *height;
                            self.fb = vec![0u8; *width as usize * *height as usize * 4];
                            return Ok(Some(VncEvent::Resized {
                                width: *width,
                                height: *height,
                            }));
                        }
                    }
                }
                Ok(Some(VncEvent::FrameUpdate { dirty }))
            }
            UpdateMsg::ServerCutText { text } => Ok(Some(VncEvent::ServerCutText(text))),
            UpdateMsg::Bell => Ok(None),
            UpdateMsg::SetColourMapEntries { .. } => Ok(None), // true-colour sessions never receive this
        }
    }

    /// Sends a key press/release. `down` = pressed.
    pub async fn send_key(&mut self, down: bool, keysym: u32) -> app_errors::AppResult<()> {
        self.send_msg(&key_event(down, keysym)).await
    }

    /// Sends pointer state: button mask (bit0 left … bit2 right) + position.
    pub async fn send_pointer(
        &mut self,
        button_mask: u8,
        x: u16,
        y: u16,
    ) -> app_errors::AppResult<()> {
        self.send_msg(&pointer_event(button_mask, x, y)).await
    }

    /// Publishes local clipboard content to the server.
    pub async fn send_cut_text(&mut self, text: &str) -> app_errors::AppResult<()> {
        self.send_msg(&client_cut_text(text)).await
    }

    async fn send_msg(&mut self, msg: &[u8]) -> app_errors::AppResult<()> {
        self.stream.write_all(msg).await.map_err(io_err)?;
        self.stream.flush().await.map_err(io_err)?;
        Ok(())
    }

    /// Raw rect: wire pixels (negotiated format) → RGBA composite.
    fn composite_raw(
        &mut self,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        pixels: &[u8],
    ) -> app_errors::AppResult<()> {
        let bpp = self.format.bytes_per_pixel();
        if pixels.len() != w as usize * h as usize * bpp {
            return Err(AppError::new(
                ErrorCode::ProtocolViolation,
                format!(
                    "raw rect pixel count mismatch: got {}, expect {}",
                    pixels.len(),
                    w as usize * h as usize * bpp
                ),
            ));
        }
        let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
        for px in pixels.chunks(bpp) {
            rgba.extend_from_slice(&self.format.pixel_to_rgba(px));
        }
        self.composite_rgba(x, y, w, h, &rgba)
    }

    /// CopyRect: blit an existing framebuffer region (order-safe via temp).
    fn composite_copyrect(&mut self, x: u16, y: u16, w: u16, h: u16, src_x: u16, src_y: u16) {
        let stride = self.fb_width as usize * 4;
        let mut tmp = Vec::with_capacity(w as usize * h as usize * 4);
        for row in 0..h as usize {
            let off = (src_y as usize + row) * stride + src_x as usize * 4;
            tmp.extend_from_slice(&self.fb[off..off + w as usize * 4]);
        }
        let _ = self.composite_rgba(x, y, w, h, &tmp);
    }

    /// Blits RGBA pixels at (x, y), bounds-clamped row by row (rects are
    /// server-authoritative but a truncated frame must not panic).
    fn composite_rgba(
        &mut self,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        rgba: &[u8],
    ) -> app_errors::AppResult<()> {
        if x >= self.fb_width || y >= self.fb_height {
            return Ok(()); // fully off-screen
        }
        let stride = self.fb_width as usize * 4;
        let copy_w = w.min(self.fb_width - x) as usize;
        for row in 0..h as usize {
            if y as usize + row >= self.fb_height as usize {
                break;
            }
            let src = row * w as usize * 4;
            let dst = (y as usize + row) * stride + x as usize * 4;
            self.fb[dst..dst + copy_w * 4].copy_from_slice(&rgba[src..src + copy_w * 4]);
        }
        Ok(())
    }
}

/// Shared handshake (used by connect; kept separate for testability).
async fn handshake_common<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    password: Option<&str>,
) -> app_errors::AppResult<(Version, ServerInit, std::collections::VecDeque<u8>)> {
    if let Some(pw) = password {
        vnc_auth::validate_password(pw)?;
    }
    client_handshake(stream, password.is_none(), password).await
}

/// Internal helper trait namespace — io errors map to ConnectionLost.
fn io_err(e: std::io::Error) -> AppError {
    AppError::new(ErrorCode::ConnectionLost, format!("vnc stream: {e}"))
}

/// Convenience: read with timeout mapped to Timeout (transport-neutral).
pub async fn read_timeout<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut [u8],
    dur: std::time::Duration,
) -> app_errors::AppResult<usize> {
    match tokio::time::timeout(dur, stream.read(buf)).await {
        Ok(r) => {
            r.map_err(|e| AppError::new(ErrorCode::ConnectionLost, format!("vnc stream: {e}")))
        }
        Err(_) => Err(AppError::new(ErrorCode::Timeout, "vnc read timed out")),
    }
}
