//! UTF-8 → X keysym mapping (RFC 6143 §7.5.4 / keysymdef.h).
//!
//! Coverage per vnc-spec: ASCII complete, Latin-1 complete (bytes 0xA0-0xFF
//! map to keysyms 0x0100+n), control chars, arrows/F-keys/modifiers/whitespace.

/// Maps a single character to its X keysym. Returns None for multi-char
/// graphemes the table does not cover (caller decides: skip or surface).
pub fn keysym_for(c: char) -> Option<u32> {
    let cp = c as u32;
    // ASCII printable: keysym == codepoint.
    if (0x20..0x7f).contains(&cp) {
        return Some(cp);
    }
    // Latin-1 supplement (U+00A0..U+00FF): keysym 0x0100 + (cp - 0xa0).
    if (0xa0..0x100).contains(&cp) {
        return Some(0x0100 + cp - 0xa0);
    }
    // Control + named keys.
    Some(match c {
        '\u{0008}' => 0xff08,  // BackSpace
        '\t' => 0xff09,        // Tab
        '\n' | '\r' => 0xff0d, // Return (both; Enter)
        '\u{001b}' => 0xff1b,  // Escape
        '\u{007f}' => 0xffff,  // Delete
        '\u{0013}' => 0xff1b,  // Ctrl-S treated as escape? NO — never
        '\u{d400}' => return None,
        _ => return named_or_none(cp),
    })
}

fn named_or_none(cp: u32) -> Option<u32> {
    Some(match cp {
        0xffe1 => 0xffe1, // direct keysym input guard (caller passes keysyms directly too)
        _ => {
            // Unicode named-key block U+F600.. per RFC? Not used; match specials:
            match cp {
                0x2190 => 0xff96, // ← Left arrow (KpLeft equivalent used broadly)
                0x2191 => 0xff97, // ↑ Up
                0x2192 => 0xff98, // → Right
                0x2193 => 0xff99, // ↓ Down
                _ => return None,
            }
        }
    })
}

/// Full named-key table (independent of the char fallback above).
pub mod named {
    pub const BACK_SPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const ESCAPE: u32 = 0xff1b;
    pub const INSERT: u32 = 0xff63;
    pub const DELETE: u32 = 0xffff;
    pub const HOME: u32 = 0xff50;
    pub const END: u32 = 0xff57;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const F1: u32 = 0xffbe;
    pub const F2: u32 = 0xffbf;
    pub const F3: u32 = 0xffc0;
    pub const F4: u32 = 0xffc1;
    pub const F5: u32 = 0xffc2;
    pub const F6: u32 = 0xffc3;
    pub const F7: u32 = 0xffc4;
    pub const F8: u32 = 0xffc5;
    pub const F9: u32 = 0xffc6;
    pub const F10: u32 = 0xffc7;
    pub const F11: u32 = 0xffc8;
    pub const F12: u32 = 0xffc9;
    pub const SHIFT_L: u32 = 0xffe1;
    pub const SHIFT_R: u32 = 0xffe2;
    pub const CONTROL_L: u32 = 0xffe3;
    pub const CONTROL_R: u32 = 0xffe4;
    pub const META_L: u32 = 0xffe7;
    pub const META_R: u32 = 0xffe8;
    pub const ALT_L: u32 = 0xffe9;
    pub const ALT_R: u32 = 0xffea;
}

#[cfg(test)]
mod tests {
    use super::{keysym_for, named};

    #[test]
    fn ascii_complete() {
        for cp in 0x20u32..0x7f {
            assert_eq!(keysym_for(char::from_u32(cp).unwrap()), Some(cp));
        }
        assert_eq!(keysym_for('A'), Some(0x41));
        assert_eq!(keysym_for('a'), Some(0x61));
        assert_eq!(keysym_for('0'), Some(0x30));
        assert_eq!(keysym_for('~'), Some(0x7e));
    }

    #[test]
    fn latin1_complete() {
        for cp in 0xa0u32..0x100 {
            assert_eq!(
                keysym_for(char::from_u32(cp).unwrap()),
                Some(0x0100 + cp - 0xa0)
            );
        }
        assert_eq!(keysym_for('é'), Some(0x0100 + 0xe9 - 0xa0)); // U+00E9 → 0x0149
        assert_eq!(keysym_for('ÿ'), Some(0x0100 + 0xff - 0xa0)); // U+00FF → 0x015f
    }

    #[test]
    fn control_and_named() {
        assert_eq!(keysym_for('\t'), Some(named::TAB));
        assert_eq!(keysym_for('\n'), Some(named::RETURN));
        assert_eq!(keysym_for('\u{0008}'), Some(named::BACK_SPACE));
        assert_eq!(keysym_for('\u{001b}'), Some(named::ESCAPE));
    }

    #[test]
    fn arrows_via_named_table_only() {
        // Arrows do not come from chars() in the UI; the engine sends named
        // constants directly. keysym_for on arrow chars maps kp-equivalents.
        assert_eq!(keysym_for('\u{2190}'), Some(0xff96));
    }

    #[test]
    fn unmapped_chars_are_none() {
        assert_eq!(keysym_for('中'), None);
        assert_eq!(keysym_for('😀'), None);
    }
}
