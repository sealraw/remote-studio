//! Input mapping (P5-02): Android `KEYCODE_*` → RDP XT scancodes →
//! `ironrdp-input` `Operation`s.
//!
//! Android publishes key events as `AKEYCODE_*` integers; RDP consumes XT
//! keyboard scan codes ([MS-RDPBCGR] 2.2.8.1.1.2), extended keys flagged
//! with the 0xE0 prefix which IronRDP packs as `0xE000 | code`
//! (`Scancode::from_u16`). This module owns that translation as one plain
//! table: keycode → `Option<u16>`. Keys with no honest scancode (Android
//! phone-only keys like HOME/POWER/CALL, keys whose meaning depends on a
//! layout we don't know like AT/POUND/STAR) map to `None` and the caller
//! drops them or takes the unicode path — never a wrong code.
//!
//! Wire correctness is proven by round-trip tests: `Operation` →
//! `Database::apply` → `FastPathInput` encode → decode → field-exact
//! assertions (flags, extended bit, code byte).

use ironrdp_input::{Operation, Scancode};

/// Android `KEYCODE_*` → RDP scancode (`0xE000 | code` for extended keys)
/// or `None` when no honest XT scancode exists.
///
/// Keycode values verified against AOSP `keycodes.h` (NDK 27.2 sysroot,
/// identical to android.view.KeyEvent since API 1). Scancodes per the
/// Microsoft scan code table ([MS-RDPBCGR] 2.2.8.1.1.2): Set 1 (XT),
/// extended keys = 0xE0-prefixed.
pub fn scancode_for_keycode(keycode: i32) -> Option<u16> {
    let sc = match keycode {
        // Digits 0..9 → XT 0x02..0x0B.
        7..=16 => 0x02 + (keycode - 7),
        // Letters: XT layout is NOT contiguous (Q..P, A..L, Z..M rows).
        29 => 0x1E, // A
        30 => 0x30, // B
        31 => 0x2E, // C
        32 => 0x20, // D
        33 => 0x12, // E
        34 => 0x21, // F
        35 => 0x22, // G
        36 => 0x23, // H
        37 => 0x17, // I
        38 => 0x24, // J
        39 => 0x25, // K
        40 => 0x26, // L
        41 => 0x32, // M
        42 => 0x31, // N
        43 => 0x18, // O
        44 => 0x19, // P
        45 => 0x10, // Q
        46 => 0x13, // R
        47 => 0x1F, // S
        48 => 0x14, // T
        49 => 0x16, // U
        50 => 0x2F, // V
        51 => 0x11, // W
        52 => 0x2D, // X
        53 => 0x15, // Y
        54 => 0x2C, // Z
        // Punctuation, per US layout position.
        55 => 0x33,          // COMMA        → ','
        56 => 0x34,          // PERIOD       → '.'
        57 => 0x38,          // ALT_LEFT
        58 => 0x38 | 0xE000, // ALT_RIGHT (extended 0xE038)
        59 => 0x2A,          // SHIFT_LEFT
        60 => 0x36,          // SHIFT_RIGHT
        61 => 0x0F,          // TAB
        62 => 0x39,          // SPACE
        // 63 SYM, 64 EXPLORER, 65 ENVELOPE: phone-only → None
        66 => 0x1C,  // ENTER
        67 => 0x0E,  // DEL (backspace)
        68 => 0x29,  // GRAVE        → '`'
        69 => 0x0C,  // MINUS        → '-'
        70 => 0x0D,  // EQUALS       → '='
        71 => 0x1A,  // LEFT_BRACKET → '['
        72 => 0x1B,  // RIGHT_BRACKET→ ']'
        73 => 0x2B,  // BACKSLASH    → '\'
        74 => 0x27,  // SEMICOLON    → ';'
        75 => 0x28,  // APOSTROPHE   → '\''
        76 => 0x35,  // SLASH        → '/'
        111 => 0x01, // ESCAPE
        // Modifiers (right variants are extended).
        113 => 0x1D,          // CTRL_LEFT
        114 => 0x1D | 0xE000, // CTRL_RIGHT (extended)
        115 => 0x3A,          // CAPS_LOCK
        116 => 0x46,          // SCROLL_LOCK
        117 => 0x5B | 0xE000, // META_LEFT (extended, 0xE05B)
        118 => 0x5C | 0xE000, // META_RIGHT (extended, 0xE05C)
        120 => 0x37 | 0xE000, // SYSRQ (PrintScreen, extended 0xE037)
        121 => 0x46 | 0xE000, // BREAK (Ctrl+Pause, extended 0xE046)
        // Navigation (extended keys).
        19 => 0x48 | 0xE000,  // DPAD_UP    (extended 0xE048)
        20 => 0x50 | 0xE000,  // DPAD_DOWN  (extended 0xE050)
        21 => 0x4B | 0xE000,  // DPAD_LEFT  (extended 0xE04B)
        22 => 0x4D | 0xE000,  // DPAD_RIGHT (extended 0xE04D)
        122 => 0x47 | 0xE000, // MOVE_HOME  (extended 0xE047)
        123 => 0x4F | 0xE000, // MOVE_END   (extended 0xE04F)
        92 => 0x49 | 0xE000,  // PAGE_UP    (extended 0xE049)
        93 => 0x51 | 0xE000,  // PAGE_DOWN  (extended 0xE051)
        112 => 0x53 | 0xE000, // FORWARD_DEL (extended 0xE053)
        124 => 0x52 | 0xE000, // INSERT     (extended 0xE052)
        // Function keys F1..F12 → XT 0x3B..0x44 (F1..F10), F11/F12 extended.
        131..=140 => 0x3B + (keycode - 131),
        141 => 0x57 | 0xE000, // F11 (extended 0xE057)
        142 => 0x58 | 0xE000, // F12 (extended 0xE058)
        // Lock keys.
        143 => 0x45, // NUM_LOCK
        // Numpad (non-extended except divide/enter).
        144..=153 => match keycode {
            144 => 0x52, // NUMPAD_0 → Insert/digit 0 (non-extended, num-lock on)
            145 => 0x4F, // NUMPAD_1 → End/digit 1
            146 => 0x50, // NUMPAD_2 → Down/digit 2
            147 => 0x51, // NUMPAD_3 → PgDn/digit 3
            148 => 0x4B, // NUMPAD_4 → Left/digit 4
            149 => 0x4C, // NUMPAD_5 → Center/digit 5
            150 => 0x4D, // NUMPAD_6 → Right/digit 6
            151 => 0x47, // NUMPAD_7 → Home/digit 7
            152 => 0x48, // NUMPAD_8 → Up/digit 8
            _ => 0x49,   // NUMPAD_9 (153) → PgUp/digit 9
        },
        158 => 0x53,          // NUMPAD_DOT → NumpadDecimal
        154 => 0x35 | 0xE000, // NUMPAD_DIVIDE (extended 0xE035)
        155 => 0x37,          // NUMPAD_MULTIPLY
        156 => 0x4A,          // NUMPAD_SUBTRACT
        157 => 0x4E,          // NUMPAD_ADD
        160 => 0x1C | 0xE000, // NUMPAD_ENTER (extended 0xE01C)
        161 => 0x0D,          // NUMPAD_EQUALS (non-extended best-effort)
        _ => return None,
    };
    Some(sc as u16)
}

/// `KEYCODE_*` (as delivered by Android `KeyEvent.getKeyCode()`) → the
/// `Operation`s for one press or release of that key on the RDP wire.
///
/// Unmapped keycodes yield an empty vec (caller sends nothing — honest
/// absence beats a wrong scancode).
pub fn operations_for_key(keycode: i32, pressed: bool) -> Vec<Operation> {
    match scancode_for_keycode(keycode) {
        None => Vec::new(),
        Some(sc) => {
            let sc = Scancode::from_u16(sc);
            vec![if pressed {
                Operation::KeyPressed(sc)
            } else {
                Operation::KeyReleased(sc)
            }]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_core::{encode_vec, Decode as _, ReadCursor};
    use ironrdp_input::Database;
    use ironrdp_pdu::input::fast_path::{
        FastPathInput, FastPathInputEvent, KeyboardFlags, SynchronizeFlags,
    };
    use ironrdp_pdu::input::mouse::PointerFlags;

    /// Drives one operation through the real Database + wire encode +
    /// decode, returning the decoded events.
    fn roundtrip(ops: &[Operation]) -> Vec<FastPathInputEvent> {
        let mut db = Database::new();
        let events: Vec<FastPathInputEvent> = db.apply(ops.iter().cloned()).into_iter().collect();
        assert!(!events.is_empty(), "expected at least one wire event");

        // Wrap in the real container PDU so we exercise the actual
        // fast-path input encode path (header + event stream), then
        // decode back.
        let wire = encode_vec(&FastPathInput::new(events).expect("build FastPathInput"))
            .expect("encode FastPathInput");
        let decoded =
            FastPathInput::decode(&mut ReadCursor::new(&wire)).expect("decode FastPathInput");
        decoded.input_events().to_vec()
    }

    #[test]
    fn letters_and_digits_map_to_xt_scancodes() {
        // A=29..Z=54 → 0x10..0x25; digits 0..9 (keycodes 7..16) → 0x02..0x0B.
        assert_eq!(scancode_for_keycode(29), Some(0x1E)); // A
        assert_eq!(scancode_for_keycode(54), Some(0x2C)); // Z
        assert_eq!(scancode_for_keycode(45), Some(0x10)); // Q
        assert_eq!(scancode_for_keycode(44), Some(0x19)); // P
        assert_eq!(scancode_for_keycode(41), Some(0x32)); // M
        assert_eq!(scancode_for_keycode(7), Some(0x02)); // '0'
        assert_eq!(scancode_for_keycode(8), Some(0x03)); // '1'
        assert_eq!(scancode_for_keycode(16), Some(0x0B)); // '9'
                                                          // Punctuation spot checks.
        assert_eq!(scancode_for_keycode(62), Some(0x39)); // SPACE
        assert_eq!(scancode_for_keycode(66), Some(0x1C)); // ENTER
        assert_eq!(scancode_for_keycode(67), Some(0x0E)); // DEL
        assert_eq!(scancode_for_keycode(61), Some(0x0F)); // TAB
        assert_eq!(scancode_for_keycode(111), Some(0x01)); // ESCAPE
        assert_eq!(scancode_for_keycode(69), Some(0x0C)); // MINUS
        assert_eq!(scancode_for_keycode(70), Some(0x0D)); // EQUALS
        assert_eq!(scancode_for_keycode(71), Some(0x1A)); // LEFT_BRACKET
        assert_eq!(scancode_for_keycode(72), Some(0x1B)); // RIGHT_BRACKET
        assert_eq!(scancode_for_keycode(73), Some(0x2B)); // BACKSLASH
        assert_eq!(scancode_for_keycode(74), Some(0x27)); // SEMICOLON
        assert_eq!(scancode_for_keycode(75), Some(0x28)); // APOSTROPHE
        assert_eq!(scancode_for_keycode(76), Some(0x35)); // SLASH
        assert_eq!(scancode_for_keycode(55), Some(0x33)); // COMMA
        assert_eq!(scancode_for_keycode(56), Some(0x34)); // PERIOD
        assert_eq!(scancode_for_keycode(68), Some(0x29)); // GRAVE
    }

    #[test]
    fn modifiers_left_vs_right() {
        // Left variants non-extended, right variants extended (0xE0 prefix).
        assert_eq!(scancode_for_keycode(59), Some(0x2A)); // SHIFT_LEFT
        assert_eq!(scancode_for_keycode(60), Some(0x36)); // SHIFT_RIGHT
        assert_eq!(scancode_for_keycode(113), Some(0x1D)); // CTRL_LEFT
        assert_eq!(scancode_for_keycode(114), Some(0xE01D)); // CTRL_RIGHT ext
        assert_eq!(scancode_for_keycode(117), Some(0xE05B)); // META_LEFT ext
        assert_eq!(scancode_for_keycode(118), Some(0xE05C)); // META_RIGHT ext
    }

    #[test]
    fn extended_keys_use_e000_form() {
        assert_eq!(scancode_for_keycode(19), Some(0xE048)); // DPAD_UP
        assert_eq!(scancode_for_keycode(20), Some(0xE050)); // DPAD_DOWN
        assert_eq!(scancode_for_keycode(21), Some(0xE04B)); // DPAD_LEFT
        assert_eq!(scancode_for_keycode(22), Some(0xE04D)); // DPAD_RIGHT
        assert_eq!(scancode_for_keycode(122), Some(0xE047)); // MOVE_HOME
        assert_eq!(scancode_for_keycode(123), Some(0xE04F)); // MOVE_END
        assert_eq!(scancode_for_keycode(92), Some(0xE049)); // PAGE_UP
        assert_eq!(scancode_for_keycode(93), Some(0xE051)); // PAGE_DOWN
        assert_eq!(scancode_for_keycode(112), Some(0xE053)); // FORWARD_DEL
        assert_eq!(scancode_for_keycode(124), Some(0xE052)); // INSERT
        assert_eq!(scancode_for_keycode(141), Some(0xE057)); // F11
        assert_eq!(scancode_for_keycode(142), Some(0xE058)); // F12
        assert_eq!(scancode_for_keycode(154), Some(0xE035)); // NUMPAD_DIVIDE
        assert_eq!(scancode_for_keycode(160), Some(0xE01C)); // NUMPAD_ENTER
                                                             // F1..F10 contiguous non-extended 0x3B..0x44.
        for (i, expected) in (131..=140).zip(0x3Bu16..=0x44) {
            assert_eq!(scancode_for_keycode(i), Some(expected), "F{}", i - 130);
        }
        // Numpad digits/ops.
        assert_eq!(scancode_for_keycode(144), Some(0x52)); // NUMPAD_0
        assert_eq!(scancode_for_keycode(149), Some(0x4C)); // NUMPAD_5
        assert_eq!(scancode_for_keycode(153), Some(0x49)); // NUMPAD_9
        assert_eq!(scancode_for_keycode(155), Some(0x37)); // NUMPAD_MULTIPLY
        assert_eq!(scancode_for_keycode(156), Some(0x4A)); // NUMPAD_SUBTRACT
        assert_eq!(scancode_for_keycode(157), Some(0x4E)); // NUMPAD_ADD
        assert_eq!(scancode_for_keycode(158), Some(0x53)); // NUMPAD_DOT
                                                           // Lock keys.
        assert_eq!(scancode_for_keycode(115), Some(0x3A)); // CAPS_LOCK
        assert_eq!(scancode_for_keycode(116), Some(0x46)); // SCROLL_LOCK
        assert_eq!(scancode_for_keycode(143), Some(0x45)); // NUM_LOCK
    }

    #[test]
    fn unmapped_keycode_is_none() {
        // Phone-only / no honest XT scancode.
        for kc in [0, 3, 4, 5, 6, 17, 18, 23, 24, 25, 26, 77, 78, 81, 84, 119] {
            assert_eq!(scancode_for_keycode(kc), None, "keycode {kc}");
        }
        assert!(operations_for_key(26, true).is_empty()); // POWER → drop
                                                          // Mapped key produces press AND release operations.
        let ops = operations_for_key(29, true);
        assert!(matches!(&ops[..], [Operation::KeyPressed(sc)] if *sc == Scancode::from_u16(0x1E)));
        let ops = operations_for_key(29, false);
        assert!(
            matches!(&ops[..], [Operation::KeyReleased(sc)] if *sc == Scancode::from_u16(0x1E))
        );
    }

    #[test]
    fn operation_roundtrip_through_fastpath_wire() {
        // Non-extended press: KeyboardEvent(flags=0x00, code=0x1E) for A.
        let events = roundtrip(&[Operation::KeyPressed(Scancode::from_u16(0x1E))]);
        assert_eq!(events.len(), 1);
        match &events[0] {
            FastPathInputEvent::KeyboardEvent(flags, code) => {
                assert_eq!(*flags, KeyboardFlags::empty());
                assert_eq!(*code, 0x1E);
            }
            other => panic!("expected KeyboardEvent, got {other:?}"),
        }

        // Release carries the RELEASE flag (press first: releasing a key
        // the Database never saw pressed emits nothing by design).
        let events = roundtrip(&[
            Operation::KeyPressed(Scancode::from_u16(0x1E)),
            Operation::KeyReleased(Scancode::from_u16(0x1E)),
        ]);
        assert_eq!(events.len(), 2);
        match &events[1] {
            FastPathInputEvent::KeyboardEvent(flags, code) => {
                assert_eq!(*flags, KeyboardFlags::RELEASE);
                assert_eq!(*code, 0x1E);
            }
            other => panic!("expected KeyboardEvent, got {other:?}"),
        }

        // Extended key (R_ctrl 0xE01D): EXTENDED flag in the event header,
        // low code byte 0x1D on the wire.
        let events = roundtrip(&[Operation::KeyPressed(Scancode::from_u16(0xE01D))]);
        match &events[0] {
            FastPathInputEvent::KeyboardEvent(flags, code) => {
                assert_eq!(*flags, KeyboardFlags::EXTENDED);
                assert_eq!(*code, 0x1D);
            }
            other => panic!("expected KeyboardEvent, got {other:?}"),
        }

        // Batch press+release of an extended key round-trips both events
        // in one FastPathInput container.
        let events = roundtrip(&[
            Operation::KeyPressed(Scancode::from_u16(0xE048)), // DPAD_UP
            Operation::KeyReleased(Scancode::from_u16(0xE048)),
        ]);
        assert_eq!(events.len(), 2);
        assert!(matches!(
            events[0],
            FastPathInputEvent::KeyboardEvent(f, 0x48) if f == KeyboardFlags::EXTENDED
        ));
        assert!(matches!(
            events[1],
            FastPathInputEvent::KeyboardEvent(f, 0x48) if f == KeyboardFlags::RELEASE | KeyboardFlags::EXTENDED
        ));
    }

    #[test]
    fn mouse_and_wheel_operations_roundtrip() {
        use ironrdp_input::{MouseButton, MousePosition, WheelRotations};

        // Move: dedup means only one event.
        let events = roundtrip(&[Operation::MouseMove(MousePosition { x: 640, y: 480 })]);
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0],
            FastPathInputEvent::MouseEvent(ref p) if p.flags == PointerFlags::MOVE
        ));

        // Left press at that position.
        let events = roundtrip(&[Operation::MouseButtonPressed(MouseButton::Left)]);
        assert!(matches!(
            events[0],
            FastPathInputEvent::MouseEvent(ref p) if p.flags.contains(PointerFlags::LEFT_BUTTON | PointerFlags::DOWN)
        ));

        // Vertical wheel: WheelRotations emits one MouseEvent carrying
        // VERTICAL_WHEEL + WHEEL_NEGATIVE and the clamped rotation units.
        let events = roundtrip(&[Operation::WheelRotations(WheelRotations {
            is_vertical: true,
            rotation_units: -1,
        })]);
        assert!(matches!(
            events[0],
            FastPathInputEvent::MouseEvent(ref p)
            if p.flags.contains(PointerFlags::VERTICAL_WHEEL | PointerFlags::WHEEL_NEGATIVE)
                && p.number_of_wheel_rotation_units == -1
        ));
    }

    #[test]
    fn sync_event_flags_match_lock_state() {
        use ironrdp_input::synchronize_event;

        // Only caps on.
        let ev = synchronize_event(false, false, true, false);
        let wire =
            encode_vec(&FastPathInput::new(vec![ev]).expect("sync pdu")).expect("encode sync");
        let decoded = FastPathInput::decode(&mut ReadCursor::new(&wire)).expect("decode sync");
        let events: Vec<_> = decoded.input_events().to_vec();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0],
            FastPathInputEvent::SyncEvent(SynchronizeFlags::CAPS_LOCK)
        ));

        // All four locks.
        let ev = synchronize_event(true, true, true, true);
        let wire =
            encode_vec(&FastPathInput::new(vec![ev]).expect("sync pdu")).expect("encode sync");
        let decoded = FastPathInput::decode(&mut ReadCursor::new(&wire)).expect("decode sync");
        let events: Vec<_> = decoded.input_events().to_vec();
        assert!(matches!(
            events[0],
            FastPathInputEvent::SyncEvent(f)
            if f == SynchronizeFlags::SCROLL_LOCK | SynchronizeFlags::NUM_LOCK
                | SynchronizeFlags::CAPS_LOCK | SynchronizeFlags::KANA_LOCK
        ));
    }
}
