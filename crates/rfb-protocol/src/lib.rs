//! rfb-protocol — pure RFB (Remote FrameBuffer) protocol codec, no I/O.
//!
//! RFC 6143 subset: version handshake (3.3/3.7/3.8), security (None, VNC
//! Auth), ClientInit/ServerInit, SetPixelFormat/SetEncodings/
//! FramebufferUpdateRequest, framebuffer-update rect parsing (Raw, CopyRect,
//! ZRLE), KeyEvent/PointerEvent/ClientCutText, ServerCutText, DesktopResize
//! pseudo-encoding. Byte-stream readers tolerate arbitrary split reads.

#[cfg(test)]
pub mod decode_test_support;

pub mod decode;
pub mod encode;
pub mod fixture;
pub mod keysym;
pub mod pixel;
pub mod version;
pub mod vnc_auth;
pub mod zrle;

pub use decode::{Rect, ServerInit, UpdateMsg};
pub use encode::{
    client_cut_text, client_init, framebuffer_update_request, key_event, pointer_event,
    set_encodings, set_pixel_format,
};
pub use pixel::PixelFormat;
pub use version::Version;
