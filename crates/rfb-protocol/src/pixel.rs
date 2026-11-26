//! Pixel format struct + pixel conversion to RGBA.

/// RFB pixel format (RFC 6143 §7.7.2), 16 bytes on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelFormat {
    /// Bits per pixel: 8/16/32.
    pub bits_per_pixel: u8,
    /// Color depth in bits.
    pub depth: u8,
    /// True when the most significant byte comes first on the wire.
    pub big_endian: bool,
    /// True when pixel values are true-color (not colormap).
    pub true_colour: bool,
    pub red_max: u16,
    pub green_max: u16,
    pub blue_max: u16,
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
}

pub const RGBA8888_BITS_PER_PIXEL: u8 = 32;

impl PixelFormat {
    /// The client-preferred format: 32bpp RGBA, little-endian, depth 24.
    pub fn rgba8888() -> PixelFormat {
        PixelFormat {
            bits_per_pixel: 32,
            depth: 24,
            big_endian: false,
            true_colour: true,
            red_max: 255,
            green_max: 255,
            blue_max: 255,
            red_shift: 0,
            green_shift: 8,
            blue_shift: 16,
        }
    }

    /// The server's default: 32bpp little-endian RGB with max 255 per channel.
    pub fn server_default() -> PixelFormat {
        PixelFormat {
            bits_per_pixel: 32,
            depth: 24,
            big_endian: false,
            true_colour: true,
            red_max: 255,
            green_max: 255,
            blue_max: 255,
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
        }
    }

    /// Serializes the 16-byte wire form.
    pub fn to_bytes(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0] = self.bits_per_pixel;
        out[1] = self.depth;
        out[2] = self.big_endian as u8;
        out[3] = self.true_colour as u8;
        out[4..6].copy_from_slice(&self.red_max.to_be_bytes());
        out[6..8].copy_from_slice(&self.green_max.to_be_bytes());
        out[8..10].copy_from_slice(&self.blue_max.to_be_bytes());
        out[10] = self.red_shift;
        out[11] = self.green_shift;
        out[12] = self.blue_shift;
        out
    }

    /// Parses the 16-byte wire form.
    pub fn parse(bytes: &[u8]) -> app_errors::AppResult<PixelFormat> {
        if bytes.len() != 16 {
            return Err(app_errors::AppError::new(
                app_errors::ErrorCode::ProtocolViolation,
                format!("pixel format must be 16 bytes, got {}", bytes.len()),
            ));
        }
        let bpp = bytes[0];
        if !matches!(bpp, 8 | 16 | 32) {
            return Err(app_errors::AppError::new(
                app_errors::ErrorCode::ProtocolViolation,
                format!("unsupported bits-per-pixel {bpp}"),
            ));
        }
        Ok(PixelFormat {
            bits_per_pixel: bpp,
            depth: bytes[1],
            big_endian: bytes[2] != 0,
            true_colour: bytes[3] != 0,
            red_max: u16::from_be_bytes([bytes[4], bytes[5]]),
            green_max: u16::from_be_bytes([bytes[6], bytes[7]]),
            blue_max: u16::from_be_bytes([bytes[8], bytes[9]]),
            red_shift: bytes[10],
            green_shift: bytes[11],
            blue_shift: bytes[12],
        })
    }

    /// Bytes one pixel occupies in this format.
    pub fn bytes_per_pixel(&self) -> usize {
        (self.bits_per_pixel as usize).div_ceil(8)
    }

    /// Converts one raw pixel value (bytes_per_pixel bytes, wire order) to RGBA8888.
    pub fn pixel_to_rgba(&self, raw: &[u8]) -> [u8; 4] {
        let value = self.read_value(raw);
        self.value_to_rgba(value)
    }

    /// Reads a pixel value honoring bpp + endianness.
    fn read_value(&self, raw: &[u8]) -> u32 {
        let n = self.bytes_per_pixel();
        let mut bytes = [0u8; 4];
        bytes[..n].copy_from_slice(&raw[..n]);
        if self.big_endian {
            let mut v = 0u32;
            for &b in &bytes[..n] {
                v = (v << 8) | b as u32;
            }
            v
        } else {
            let mut v = 0u32;
            for i in (0..n).rev() {
                v = (v << 8) | bytes[i] as u32;
            }
            v
        }
    }

    /// Expands a packed pixel value into RGBA8888 using channel shifts/maxes.
    fn value_to_rgba(&self, value: u32) -> [u8; 4] {
        if !self.true_colour {
            // Colormap pixels carry an index; without a colormap (never
            // negotiated by this client) they stay opaque black — surfaced in
            // the engine when the server reports a colormap default format.
            return [0, 0, 0, 255];
        }
        let scale = |v: u32, max: u16| -> u8 {
            if max == 0 {
                0
            } else {
                ((v * 255).div_ceil(max as u32)).min(255) as u8
            }
        };
        let r = scale(
            (value >> self.red_shift) & self.red_max as u32,
            self.red_max,
        );
        let g = scale(
            (value >> self.green_shift) & self.green_max as u32,
            self.green_max,
        );
        let b = scale(
            (value >> self.blue_shift) & self.blue_max as u32,
            self.blue_max,
        );
        [r, g, b, 255]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_format_wire_roundtrip() {
        for f in [PixelFormat::rgba8888(), PixelFormat::server_default()] {
            assert_eq!(PixelFormat::parse(&f.to_bytes()).unwrap(), f);
        }
    }

    #[test]
    fn pixel_format_rejects_bad_bpp() {
        let mut b = PixelFormat::rgba8888().to_bytes();
        b[0] = 24;
        assert!(PixelFormat::parse(&b).is_err());
    }

    #[test]
    fn rgba8888_passthrough() {
        // red=0x11 green=0x22 blue=0x33 in LE, shift r0 g8 b16
        let f = PixelFormat::rgba8888();
        let px = [0x11, 0x22, 0x33, 0x00];
        assert_eq!(f.pixel_to_rgba(&px), [0x11, 0x22, 0x33, 255]);
    }

    #[test]
    fn server_default_converts() {
        // server default: shift r16 g8 b0, LE → bytes B,G,R,0
        let f = PixelFormat::server_default();
        let px = [0x33, 0x22, 0x11, 0x00];
        assert_eq!(f.pixel_to_rgba(&px), [0x11, 0x22, 0x33, 255]);
    }

    #[test]
    fn sixteen_bit_rgb565() {
        let f = PixelFormat {
            bits_per_pixel: 16,
            depth: 16,
            big_endian: false,
            true_colour: true,
            red_max: 31,
            green_max: 63,
            blue_max: 31,
            red_shift: 11,
            green_shift: 5,
            blue_shift: 0,
        };
        // RGB565: r=31 (11111), g=63 (111111), b=31 (11111) → 0xFFFF
        let px = [0xff, 0xff];
        assert_eq!(f.pixel_to_rgba(&px), [255, 255, 255, 255]);
        // r=0 g=0 b=0
        let px = [0x00, 0x00];
        assert_eq!(f.pixel_to_rgba(&px), [0, 0, 0, 255]);
        // r=31, g=0, b=0 → value 0xF800, little-endian bytes: 00 F8
        let px = [0x00, 0xf8];
        assert_eq!(f.pixel_to_rgba(&px), [255, 0, 0, 255]);
    }

    #[test]
    fn big_endian_16bit() {
        let f = PixelFormat {
            bits_per_pixel: 16,
            depth: 16,
            big_endian: true,
            true_colour: true,
            red_max: 31,
            green_max: 63,
            blue_max: 31,
            red_shift: 11,
            green_shift: 5,
            blue_shift: 0,
        };
        // value 0xF800, big-endian bytes: F8 00
        let px = [0xf8, 0x00];
        assert_eq!(f.pixel_to_rgba(&px), [255, 0, 0, 255]);
    }
}
