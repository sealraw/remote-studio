//! VNC authentication (RFC 6143 §7.2.2 with the real-world DES quirk):
//! password truncated to 8 bytes, each byte BIT-REVERSED within the byte
//! (not byte-order reversed), DES-ECB over the 16-byte challenge in 2 blocks.
//!
//! Convention PROVEN against a sniffed reference vector (catonmat.net, real
//! VNC client-server capture): password "browsers" + challenge
//! 0c fd 6b 8c 5c 04 b3 e5 01 40 b9 de 33 9e 0d db →
//! response 44 ee fc 48 83 bb 95 f1 c0 82 c3 e2 98 c3 6a 4a.
//! The naive "reverse byte order" reading produces a different response and
//! would fail against every real server.

use app_errors::{AppError, ErrorCode};
use des::cipher::{BlockCipherEncrypt, KeyInit};
use des::Des;

fn bit_reverse(mut b: u8) -> u8 {
    let mut r = 0u8;
    for _ in 0..8 {
        r = (r << 1) | (b & 1);
        b >>= 1;
    }
    r
}

/// Builds the 8-byte DES key from a password (truncate + bit-reverse per byte).
pub fn vnc_key(pass: &str) -> [u8; 8] {
    let mut k = [0u8; 8];
    let bytes = pass.as_bytes();
    let n = bytes.len().min(8);
    k[..n].copy_from_slice(&bytes[..n]);
    k.iter_mut().for_each(|b| *b = bit_reverse(*b));
    k
}

/// Computes the 16-byte response for a challenge.
pub fn response(pass: &str, challenge: &[u8; 16]) -> [u8; 16] {
    let k = vnc_key(pass);
    let cipher = Des::new_from_slice(&k).expect("8-byte DES key");
    let mut out = [0u8; 16];
    for (i, chunk) in challenge.chunks(8).enumerate() {
        let mut blk: des::cipher::Block<Des> = chunk.try_into().expect("8-byte chunk");
        cipher.encrypt_block(&mut blk);
        out[i * 8..i * 8 + 8].copy_from_slice(blk.as_slice());
    }
    out
}

/// Rejects empty passwords before any auth attempt (a real server would too).
pub fn validate_password(pass: &str) -> app_errors::AppResult<()> {
    if pass.is_empty() {
        return Err(AppError::new(ErrorCode::AuthFailed, "empty VNC password"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_vector_matches() {
        let challenge: [u8; 16] = [
            0x0c, 0xfd, 0x6b, 0x8c, 0x5c, 0x04, 0xb3, 0xe5, 0x01, 0x40, 0xb9, 0xde, 0x33, 0x9e,
            0x0d, 0xdb,
        ];
        let expect: [u8; 16] = [
            0x44, 0xee, 0xfc, 0x48, 0x83, 0xbb, 0x95, 0xf1, 0xc0, 0x82, 0xc3, 0xe2, 0x98, 0xc3,
            0x6a, 0x4a,
        ];
        assert_eq!(response("browsers", &challenge), expect);
    }

    #[test]
    fn wrong_password_differs() {
        let challenge = [7u8; 16];
        assert_ne!(response("alpha", &challenge), response("beta", &challenge));
    }

    #[test]
    fn password_truncation_to_8() {
        // Passwords longer than 8 chars truncate; only first 8 matter.
        let challenge = [3u8; 16];
        assert_eq!(
            response("12345678", &challenge),
            response("12345678999999", &challenge)
        );
    }

    #[test]
    fn empty_password_rejected() {
        assert!(validate_password("").is_err());
        assert!(validate_password("x").is_ok());
    }

    #[test]
    fn bit_reverse_correct() {
        assert_eq!(bit_reverse(0b0100_0011), 0b1100_0010); // 'C' mirrored
        assert_eq!(bit_reverse(0x00), 0x00);
        assert_eq!(bit_reverse(0xff), 0xff);
    }
}
