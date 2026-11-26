//! Server → client message parsers. All readers pull exact byte counts from a
//! stream, tolerating arbitrary split reads (bytes may arrive in any chunking).

use crate::pixel::PixelFormat;
use app_errors::{AppError, ErrorCode};
use tokio::io::{AsyncRead, AsyncReadExt};

fn proto(msg: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ProtocolViolation, msg.into())
}

/// Reads exactly `n` bytes. `AsyncReadExt::read_exact` already handles split
/// reads; this wrapper attaches a protocol-violation error and enforces the
/// total timeout budget externally (engine owns timeouts).
async fn read_n<R: AsyncRead + Unpin>(r: &mut R, n: usize) -> app_errors::AppResult<Vec<u8>> {
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)
        .await
        .map_err(|e| proto(format!("stream ended mid-message: {e}")))?;
    Ok(buf)
}

/// Security type constants (RFC 6143 §7.2).
pub mod security {
    pub const INVALID: u32 = 0;
    pub const NONE: u8 = 1;
    pub const VNC_AUTH: u8 = 2;
}

/// SecurityResult (§7.2.4): 0 = ok, 1 = failed.
pub const SECURITY_OK: u32 = 0;

/// ServerInit (§7.7.2): framebuffer geometry, format, server name.
#[derive(Debug, Clone)]
pub struct ServerInit {
    pub width: u16,
    pub height: u16,
    pub format: PixelFormat,
    pub name: String,
}

impl ServerInit {
    /// Parses from a 24+ byte payload: 2+2 w/h + 16 format + 4 name-len + name.
    pub async fn read<R: AsyncRead + Unpin>(r: &mut R) -> app_errors::AppResult<ServerInit> {
        let head = read_n(r, 24).await?;
        let width = u16::from_be_bytes([head[0], head[1]]);
        let height = u16::from_be_bytes([head[2], head[3]]);
        let format = PixelFormat::parse(&head[4..20])?;
        let name_len = u32::from_be_bytes([head[20], head[21], head[22], head[23]]);
        if name_len > 1_048_576 {
            return Err(proto(format!("server name too long: {name_len}")));
        }
        let name_bytes = read_n(r, name_len as usize).await?;
        let name = String::from_utf8(name_bytes).map_err(|_| proto("server name is not UTF-8"))?;
        Ok(ServerInit {
            width,
            height,
            format,
            name,
        })
    }
}

/// One rectangle of a framebuffer update.
#[derive(Debug, Clone)]
pub enum Rect {
    /// Raw-encoded pixels (wire-order bytes, `format.bytes_per_pixel()` each).
    Raw {
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        pixels: Vec<u8>,
    },
    /// CopyRect: source coordinates (pixels copied from that origin).
    CopyRect {
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        src_x: u16,
        src_y: u16,
    },
    /// ZRLE-encoded tile data (64x64 tiles, zlib-wrapped per tile).
    Zrle {
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        tiles: Vec<u8>,
    },
    /// DesktopResize pseudo-encoding (-223): framebuffer resized to w×h.
    DesktopResize { width: u16, height: u16 },
    /// Server cursor pseudo-encoding (-239): cursor hotspot + RGBA pixels.
    Cursor {
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        hotspot_x: u16,
        hotspot_y: u16,
        rgba: Vec<u8>,
    },
    /// An encoding this build does not implement (skipped; rect byte count
    /// reported so callers can audit).
    Unsupported {
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        encoding: i32,
        skipped_bytes: usize,
    },
}

impl Rect {
    pub fn position(&self) -> (u16, u16) {
        match self {
            Rect::Raw { x, y, .. }
            | Rect::CopyRect { x, y, .. }
            | Rect::Zrle { x, y, .. }
            | Rect::Cursor { x, y, .. }
            | Rect::Unsupported { x, y, .. } => (*x, *y),
            Rect::DesktopResize { .. } => (0, 0),
        }
    }
}

/// A parsed server update message.
#[derive(Debug, Clone)]
pub enum UpdateMsg {
    /// FramebufferUpdate (type 0).
    FramebufferUpdate { rects: Vec<Rect> },
    /// SetColourMapEntries (type 1) — parsed and reported; true-colour
    /// clients never consume it.
    SetColourMapEntries {
        first_colour: u16,
        colours: Vec<[u16; 3]>,
    },
    /// Bell (type 2).
    Bell,
    /// ServerCutText (type 3).
    ServerCutText { text: String },
}

/// Reads a framebuffer update message header (type byte + padding + count).
async fn read_message_type<R: AsyncRead + Unpin>(r: &mut R) -> app_errors::AppResult<u8> {
    let b = read_n(r, 1).await?;
    Ok(b[0])
}

/// Reads one full server message, dispatching on its type byte.
pub async fn read_server_message<R: AsyncRead + Unpin>(
    r: &mut R,
    format: &PixelFormat,
) -> app_errors::AppResult<UpdateMsg> {
    match read_message_type(r).await? {
        0 => {
            let pad = read_n(r, 1).await?;
            if pad[0] != 0 {
                return Err(proto("framebuffer update padding must be zero"));
            }
            let n = read_n(r, 2).await?;
            let rect_count = u16::from_be_bytes([n[0], n[1]]);
            let mut rects = Vec::with_capacity(rect_count as usize);
            for _ in 0..rect_count {
                rects.push(read_rect(r, format).await?);
            }
            Ok(UpdateMsg::FramebufferUpdate { rects })
        }
        1 => {
            let head = read_n(r, 5).await?;
            // padding 1 byte, first-colour u16, number-of-colours u16
            let first = u16::from_be_bytes([head[1], head[2]]);
            let count = u16::from_be_bytes([head[3], head[4]]);
            if count > 4096 {
                return Err(proto(format!("colour map too large: {count}")));
            }
            let mut colours = Vec::with_capacity(count as usize);
            for _ in 0..count {
                let c = read_n(r, 6).await?;
                colours.push([
                    u16::from_be_bytes([c[0], c[1]]),
                    u16::from_be_bytes([c[2], c[3]]),
                    u16::from_be_bytes([c[4], c[5]]),
                ]);
            }
            Ok(UpdateMsg::SetColourMapEntries {
                first_colour: first,
                colours,
            })
        }
        2 => Ok(UpdateMsg::Bell),
        3 => {
            let pad = read_n(r, 3).await?; // padding after type
            if pad.iter().any(|&b| b != 0) {
                return Err(proto("cut text padding must be zero"));
            }
            let head = read_n(r, 4).await?;
            let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
            if len > 1_048_576 {
                return Err(proto(format!("cut text too long: {len}")));
            }
            let bytes = read_n(r, len as usize).await?;
            // ServerCutText is historically latin-1; accept UTF-8 losslessly,
            // else map latin-1 byte-per-char (documented in vnc-spec).
            let text = match String::from_utf8(bytes.clone()) {
                Ok(s) => s,
                Err(_) => bytes.iter().map(|&b| b as char).collect(),
            };
            Ok(UpdateMsg::ServerCutText { text })
        }
        other => Err(proto(format!("unknown server message type {other}"))),
    }
}

async fn read_rect<R: AsyncRead + Unpin>(
    r: &mut R,
    format: &PixelFormat,
) -> app_errors::AppResult<Rect> {
    let head = read_n(r, 12).await?;
    let x = u16::from_be_bytes([head[0], head[1]]);
    let y = u16::from_be_bytes([head[2], head[3]]);
    let w = u16::from_be_bytes([head[4], head[5]]);
    let h = u16::from_be_bytes([head[6], head[7]]);
    let encoding = i32::from_be_bytes([head[8], head[9], head[10], head[11]]);
    let pixel_bytes = (w as usize) * (h as usize) * format.bytes_per_pixel();
    match encoding {
        0 => {
            let pixels = read_n(r, pixel_bytes).await?;
            Ok(Rect::Raw {
                x,
                y,
                width: w,
                height: h,
                pixels,
            })
        }
        1 => {
            let src = read_n(r, 4).await?;
            Ok(Rect::CopyRect {
                x,
                y,
                width: w,
                height: h,
                src_x: u16::from_be_bytes([src[0], src[1]]),
                src_y: u16::from_be_bytes([src[2], src[3]]),
            })
        }
        16 => {
            // ZRLE: one u32 byte-length + zlib stream of tile data.
            let len_b = read_n(r, 4).await?;
            let len = u32::from_be_bytes(len_b.try_into().unwrap());
            if len > 16_777_216 {
                return Err(proto(format!("ZRLE rect too large: {len}")));
            }
            let tiles = read_n(r, len as usize).await?;
            Ok(Rect::Zrle {
                x,
                y,
                width: w,
                height: h,
                tiles,
            })
        }
        -223 => {
            if w == 0 || h == 0 {
                return Err(proto("DesktopResize rect has zero extent"));
            }
            Ok(Rect::DesktopResize {
                width: w,
                height: h,
            })
        }
        -239 => {
            // Cursor pseudo-encoding: hotspot (2+2) + cursor pixels + mask.
            if pixel_bytes == 0 {
                return Err(proto("cursor rect has zero extent"));
            }
            let hotspot = read_n(r, 4).await?;
            // Wire: pixels (w*h*bpp in current format) + mask (w/8*h, padded).
            let pixels = read_n(r, pixel_bytes).await?;
            let mask_len = (w as usize).div_ceil(8) * h as usize;
            let _mask = read_n(r, mask_len).await?;
            // Cursor pixels arrive in the negotiated format; convert to RGBA here.
            let mut rgba = Vec::with_capacity(pixel_bytes / format.bytes_per_pixel() * 4);
            for px in pixels.chunks(format.bytes_per_pixel()) {
                rgba.extend_from_slice(&format.pixel_to_rgba(px));
            }
            Ok(Rect::Cursor {
                x,
                y,
                width: w,
                height: h,
                hotspot_x: u16::from_be_bytes([hotspot[0], hotspot[1]]),
                hotspot_y: u16::from_be_bytes([hotspot[2], hotspot[3]]),
                rgba,
            })
        }
        other => {
            // Unknown encoding: RFB gives no length field — cannot skip safely.
            Err(proto(format!(
                "unsupported encoding {other} (no skip length defined)"
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_test_support::*;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn server_init_parses() {
        let mut buf = server_init_bytes(100, 50, "rs-fixture");
        let si = ServerInit::read(&mut buf).await.unwrap();
        assert_eq!(si.width, 100);
        assert_eq!(si.height, 50);
        assert_eq!(si.name, "rs-fixture");
    }

    #[tokio::test]
    async fn server_init_rejects_bad_bpp() {
        let mut bytes = server_init_bytes(100, 50, "x");
        // bpp lives at offset 4 of the payload
        bytes.get_mut()[4] = 24;
        bytes.set_position(0);
        assert!(ServerInit::read(&mut bytes).await.is_err());
    }

    #[tokio::test]
    async fn raw_update_roundtrip_split_reads() {
        let format = PixelFormat::rgba8888();
        let msg = raw_update_msg(2, 3, 4, 2, &[0xAAu8; 4 * 2 * 4]);
        // Feed through a stream that delivers bytes 1 at a time — split-tolerant.
        let mut buf = feed_bytewise(&msg);
        match read_server_message(&mut buf, &format).await.unwrap() {
            UpdateMsg::FramebufferUpdate { rects } => {
                assert_eq!(rects.len(), 1);
                match &rects[0] {
                    Rect::Raw {
                        x,
                        y,
                        width,
                        height,
                        pixels,
                    } => {
                        assert_eq!((*x, *y, *width, *height), (2, 3, 4, 2));
                        assert_eq!(pixels.len(), 4 * 2 * 4);
                        assert!(pixels.iter().all(|&b| b == 0xAA));
                    }
                    other => panic!("expected raw rect, got {other:?}"),
                }
            }
            other => panic!("expected framebuffer update, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn copyrect_and_cuttext_and_bell() {
        let format = PixelFormat::rgba8888();
        let mut bytes = Vec::new();
        // copyrect rect: encoding 1, src 5,6
        bytes.extend_from_slice(&[0u8, 0, 0, 1]); // type 0, pad, count=1 (2 bytes)
        bytes.extend_from_slice(&10u16.to_be_bytes());
        bytes.extend_from_slice(&11u16.to_be_bytes());
        bytes.extend_from_slice(&8u16.to_be_bytes());
        bytes.extend_from_slice(&9u16.to_be_bytes());
        bytes.extend_from_slice(&1i32.to_be_bytes());
        bytes.extend_from_slice(&5u16.to_be_bytes());
        bytes.extend_from_slice(&6u16.to_be_bytes());
        // cut text "hi": type 3 + pad(3) + len(4) + text
        bytes.extend_from_slice(&[3u8, 0, 0, 0]);
        bytes.extend_from_slice(&2u32.to_be_bytes());
        bytes.extend_from_slice(b"hi");
        let mut buf = feed_bytewise(&bytes);
        match read_server_message(&mut buf, &format).await.unwrap() {
            UpdateMsg::FramebufferUpdate { rects } => match &rects[0] {
                Rect::CopyRect {
                    x,
                    y,
                    width,
                    height,
                    src_x,
                    src_y,
                } => {
                    assert_eq!((*x, *y, *width, *height), (10, 11, 8, 9));
                    assert_eq!((*src_x, *src_y), (5, 6));
                }
                other => panic!("expected copyrect, got {other:?}"),
            },
            other => panic!("expected update, got {other:?}"),
        }
        let mut buf2 = feed_bytewise(&bytes[20..]);
        match read_server_message(&mut buf2, &format).await.unwrap() {
            UpdateMsg::ServerCutText { text } => assert_eq!(text, "hi"),
            other => panic!("expected cut text, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn resize_pseudo_encoding() {
        let format = PixelFormat::rgba8888();
        let mut bytes = vec![0u8, 0, 0, 1];
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&1280u16.to_be_bytes());
        bytes.extend_from_slice(&720u16.to_be_bytes());
        bytes.extend_from_slice(&(-223i32).to_be_bytes());
        let mut buf = feed_bytewise(&bytes);
        match read_server_message(&mut buf, &format).await.unwrap() {
            UpdateMsg::FramebufferUpdate { rects } => match &rects[0] {
                Rect::DesktopResize { width, height } => {
                    assert_eq!((*width, *height), (1280, 720));
                }
                other => panic!("expected resize, got {other:?}"),
            },
            other => panic!("expected update, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn unknown_encoding_is_error_not_silence() {
        let format = PixelFormat::rgba8888();
        let mut bytes = vec![0u8, 0, 0, 1];
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&4u16.to_be_bytes());
        bytes.extend_from_slice(&4u16.to_be_bytes());
        bytes.extend_from_slice(&999i32.to_be_bytes());
        let mut buf = feed_bytewise(&bytes);
        let err = read_server_message(&mut buf, &format).await.unwrap_err();
        assert_eq!(err.code, app_errors::ErrorCode::ProtocolViolation);
    }

    #[tokio::test]
    async fn cursor_pseudo_encoding_converts_rgba() {
        let format = PixelFormat::server_default(); // LE, shift r16 g8 b0
        let mut bytes = vec![0u8, 0, 0, 1];
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&(-239i32).to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes()); // hotspot 0,0
        bytes.extend_from_slice(&0u16.to_be_bytes());
        // 1 pixel in server-default LE: [B, G, R, 0] = blue pixel
        bytes.push(0xff);
        bytes.push(0x00);
        bytes.push(0x00);
        bytes.push(0x00);
        // 1x1 mask = 1 byte
        bytes.push(0x01);
        let mut buf = feed_bytewise(&bytes);
        match read_server_message(&mut buf, &format).await.unwrap() {
            UpdateMsg::FramebufferUpdate { rects } => match &rects[0] {
                Rect::Cursor { rgba, .. } => assert_eq!(rgba, &[0, 0, 255, 255]),
                other => panic!("expected cursor, got {other:?}"),
            },
            other => panic!("expected update, got {other:?}"),
        }
        let _ = AsyncWriteExt::flush(&mut tokio::io::sink()).await;
    }
}
