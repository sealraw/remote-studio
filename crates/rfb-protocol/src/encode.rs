//! Client → server message encoders (all return complete byte vectors).

use crate::pixel::PixelFormat;

/// ClientInit: shared = 1 means non-exclusive.
pub fn client_init(shared: bool) -> Vec<u8> {
    vec![shared as u8]
}

/// SetPixelFormat (type 0), 20 bytes total.
pub fn set_pixel_format(format: &PixelFormat) -> Vec<u8> {
    let mut out = vec![0u8, 0, 0, 0]; // type 0 + padding
    out.extend_from_slice(&format.to_bytes());
    out
}

/// SetEncodings (type 2).
pub fn set_encodings(encodings: &[i32]) -> Vec<u8> {
    let mut out = vec![2u8, 0];
    out.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
    for e in encodings {
        out.extend_from_slice(&e.to_be_bytes());
    }
    out
}

/// FramebufferUpdateRequest (type 3): incremental = 1 skips unchanged rects.
pub fn framebuffer_update_request(
    incremental: bool,
    x: u16,
    y: u16,
    width: u16,
    height: u16,
) -> Vec<u8> {
    let mut out = vec![3u8, incremental as u8];
    out.extend_from_slice(&x.to_be_bytes());
    out.extend_from_slice(&y.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out
}

/// KeyEvent (type 4): key = X keysym.
pub fn key_event(down: bool, keysym: u32) -> Vec<u8> {
    let mut out = vec![4u8, down as u8, 0, 0];
    out.extend_from_slice(&keysym.to_be_bytes());
    out
}

/// PointerEvent (type 5): button mask bit0=left bit1=middle bit2=right, 4-7=scroll.
pub fn pointer_event(button_mask: u8, x: u16, y: u16) -> Vec<u8> {
    let mut out = vec![5u8, button_mask];
    out.extend_from_slice(&x.to_be_bytes());
    out.extend_from_slice(&y.to_be_bytes());
    out
}

/// ClientCutText (type 6): UTF-8 text (latin-1 on legacy servers; we send UTF-8
/// bytes, which is the de-facto modern convention — noted in vnc-spec).
pub fn client_cut_text(text: &str) -> Vec<u8> {
    let mut out = vec![6u8, 0, 0, 0];
    out.extend_from_slice(&(text.len() as u32).to_be_bytes());
    out.extend_from_slice(text.as_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_init_shape() {
        assert_eq!(client_init(true), vec![1u8]);
        assert_eq!(client_init(false), vec![0u8]);
    }

    #[test]
    fn set_pixel_format_shape() {
        let out = set_pixel_format(&PixelFormat::rgba8888());
        assert_eq!(out.len(), 20);
        assert_eq!(out[0], 0); // type
        assert_eq!(out[4], 32); // bpp
        assert_eq!(out[5], 24); // depth
    }

    #[test]
    fn set_encodings_shape() {
        let out = set_encodings(&[0, -223, -239]);
        assert_eq!(out[0], 2);
        assert_eq!(&out[2..4], &3u16.to_be_bytes());
        assert_eq!(out.len(), 4 + 3 * 4);
    }

    #[test]
    fn fbureq_shape() {
        let out = framebuffer_update_request(true, 0, 0, 800, 600);
        assert_eq!(out[0], 3);
        assert_eq!(out[1], 1);
        assert_eq!(&out[6..8], &800u16.to_be_bytes());
        assert_eq!(out.len(), 10);
    }

    #[test]
    fn key_event_shape() {
        let out = key_event(true, 0xff0d); // Return
        assert_eq!(out[0], 4);
        assert_eq!(out[1], 1);
        assert_eq!(&out[4..8], &0xff0du32.to_be_bytes());
        assert_eq!(out.len(), 8);
    }

    #[test]
    fn pointer_event_shape() {
        let out = pointer_event(1, 100, 200);
        assert_eq!(out[0], 5);
        assert_eq!(out[1], 1);
        assert_eq!(&out[2..4], &100u16.to_be_bytes());
        assert_eq!(out.len(), 6);
    }

    #[test]
    fn cut_text_shape() {
        let out = client_cut_text("hello");
        assert_eq!(out[0], 6);
        assert_eq!(&out[4..8], &5u32.to_be_bytes());
        assert_eq!(&out[8..], b"hello");
    }
}
