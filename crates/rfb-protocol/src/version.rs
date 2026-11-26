//! RFB protocol version negotiation ("RFB 003.008\n", 12 bytes).

use app_errors::{AppError, ErrorCode};

/// Parsed RFB protocol version from the 12-byte server greeting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
}

impl Version {
    pub const V3_3: Version = Version { major: 3, minor: 3 };
    pub const V3_7: Version = Version { major: 3, minor: 7 };
    pub const V3_8: Version = Version { major: 3, minor: 8 };

    /// Parses the 12-byte greeting (`RFB 003.008\n`). Must start with "RFB ".
    pub fn parse(bytes: &[u8]) -> app_errors::AppResult<Version> {
        if bytes.len() != 12 || !bytes.starts_with(b"RFB ") || bytes[11] != b'\n' {
            return Err(AppError::new(
                ErrorCode::ProtocolViolation,
                format!(
                    "bad RFB version greeting: {:?}",
                    String::from_utf8_lossy(bytes)
                ),
            ));
        }
        let txt = std::str::from_utf8(&bytes[4..11])
            .map_err(|_| AppError::new(ErrorCode::ProtocolViolation, "non-ASCII RFB version"))?;
        let b = txt.as_bytes();
        if b.len() != 7 || b[3] != b'.' {
            return Err(AppError::new(
                ErrorCode::ProtocolViolation,
                format!("malformed RFB version: {txt:?}"),
            ));
        }
        let major = parse_num(&b[0..3])?;
        let minor = parse_num(&b[4..7])?;
        Ok(Version { major, minor })
    }

    /// Serializes to the 12-byte greeting wire format.
    pub fn to_bytes(self) -> [u8; 12] {
        let mut out = [0u8; 12];
        let _ = sprintf_version(&mut out, self.major, self.minor);
        out
    }
}

fn parse_num(b: &[u8]) -> app_errors::AppResult<u16> {
    let s = std::str::from_utf8(b)
        .map_err(|_| AppError::new(ErrorCode::ProtocolViolation, "bad version digits"))?;
    s.parse::<u16>().map_err(|_| {
        AppError::new(
            ErrorCode::ProtocolViolation,
            format!("bad version number {s:?}"),
        )
    })
}

fn sprintf_version(out: &mut [u8; 12], major: u16, minor: u16) -> std::fmt::Result {
    let text = format!("RFB {major:03}.{minor:03}\n");
    out.copy_from_slice(text.as_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_roundtrip() {
        for (major, minor) in [(3u16, 3u16), (3, 7), (3, 8), (4, 1), (0, 0)] {
            let v = Version { major, minor };
            assert_eq!(Version::parse(&v.to_bytes()).unwrap(), v);
        }
    }

    #[test]
    fn version_parse_wire() {
        assert_eq!(
            Version::parse(b"RFB 003.008\n").unwrap(),
            Version { major: 3, minor: 8 }
        );
    }

    #[test]
    fn version_rejects_bad_greeting() {
        assert!(Version::parse(b"NOT 003.008\n").is_err());
        assert!(Version::parse(b"RFB 003.008X").is_err());
        assert!(Version::parse(b"RFB 0x3.008\n").is_err());
        assert!(Version::parse(b"RFB 003.008\nextra").is_err());
    }

    #[test]
    fn version_ordering() {
        assert!(Version::V3_3 < Version::V3_7);
        assert!(Version::V3_7 < Version::V3_8);
    }
}
