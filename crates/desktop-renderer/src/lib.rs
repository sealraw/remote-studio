//! desktop-renderer: framebuffer → dirty-rect consumer + touch input modes
//! (P4-04). Pure logic over the vnc-engine RGBA framebuffer:
//! - `Viewport`: local pinch-zoom (scale + pan) — LOCAL ONLY, never sent to
//!   the server; maps screen coords → framebuffer coords.
//! - `TouchMode::Direct`: absolute pointer (finger → pointer event at that
//!   framebuffer position, with press/release button-mask transitions).
//! - `TouchMode::Trackpad`: finger drag moves a virtual cursor relatively;
//!   two-finger vertical scroll maps to buttons 4/16 (wheel up/down) as
//!   press+release pairs; tap = click.
//! - `keysym_for_key`: name table + ASCII/Latin-1 char fallback.
//!
//! Emits REAL rfb-protocol-compatible PointerEvents the consumer forwards to
//! `VncSession::send_pointer`/`send_key` — no synthetic intermediate state.

/// How touch input maps to pointer events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchMode {
    /// Finger position = absolute pointer position; tap = left click.
    Direct,
    /// Finger drag moves the cursor relatively; tap = click at cursor;
    /// two-finger drag scrolls (wheel buttons); two-finger tap = right click.
    Trackpad,
}

/// Local viewport transform (pinch-zoom + pan). Scale is relative to the
/// framebuffer size; pan is in framebuffer pixels (top-left of the visible
/// window). Never leaves this device.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Zoom factor (1.0 = 1:1). Clamped [1.0, 8.0].
    pub scale: f32,
    /// Visible window origin in framebuffer coordinates.
    pub pan_x: f32,
    pub pan_y: f32,
    /// View (screen) size the viewport renders into.
    pub view_w: f32,
    pub view_h: f32,
}

impl Viewport {
    pub fn new(view_w: f32, view_h: f32) -> Self {
        Viewport {
            scale: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            view_w,
            view_h,
        }
    }

    /// Pinch: `factor` relative zoom around screen point (sx, sy).
    /// Keeps the framebuffer point under the focus point stationary.
    pub fn pinch(&mut self, factor: f32, sx: f32, sy: f32, fb_w: u16, fb_h: u16) {
        let old = self.scale;
        let new = (old * factor).clamp(1.0, 8.0);
        if (new - old).abs() < f32::EPSILON {
            return;
        }
        // Framebuffer point currently under the fingers:
        let fx = self.pan_x + sx / old;
        let fy = self.pan_y + sy / old;
        self.scale = new;
        // Keep (fx, fy) under (sx, sy): pan = f - s/scale
        self.pan_x = (fx - sx / new).clamp(0.0, (fb_w as f32 - self.view_w / new).max(0.0));
        self.pan_y = (fy - sy / new).clamp(0.0, (fb_h as f32 - self.view_h / new).max(0.0));
    }

    /// Pan by screen-space delta (clamped to framebuffer bounds).
    pub fn pan(&mut self, dx: f32, dy: f32, fb_w: u16, fb_h: u16) {
        self.pan_x = (self.pan_x + dx / self.scale)
            .clamp(0.0, (fb_w as f32 - self.view_w / self.scale).max(0.0));
        self.pan_y = (self.pan_y + dy / self.scale)
            .clamp(0.0, (fb_h as f32 - self.view_h / self.scale).max(0.0));
    }

    /// Screen point → framebuffer point.
    pub fn to_framebuffer(&self, sx: f32, sy: f32) -> (f32, f32) {
        (self.pan_x + sx / self.scale, self.pan_y + sy / self.scale)
    }
}

/// Wire-format pointer event (RFB PointerEvent: button mask + absolute x/y).
/// The consumer forwards to `VncSession::send_pointer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerEvent {
    pub button_mask: u8,
    pub x: u16,
    pub y: u16,
}

pub const BUTTON_LEFT: u8 = 1;
pub const BUTTON_MIDDLE: u8 = 2;
pub const BUTTON_RIGHT: u8 = 4;
pub const BUTTON_WHEEL_UP: u8 = 8;
pub const BUTTON_WHEEL_DOWN: u8 = 16;

/// Direct mode: absolute pointing. Returns the event sequence to send
/// (order matters: press, then release for a tap).
pub fn direct_pointer(sx: f32, sy: f32, vp: &Viewport, press: bool) -> Vec<PointerEvent> {
    let (fx, fy) = vp.to_framebuffer(sx, sy);
    let x = fx.clamp(0.0, u16::MAX as f32) as u16;
    let y = fy.clamp(0.0, u16::MAX as f32) as u16;
    let mask = if press { BUTTON_LEFT } else { 0 };
    vec![PointerEvent {
        button_mask: mask,
        x,
        y,
    }]
}

/// Trackpad mode state machine across gestures.
#[derive(Debug, Default, Clone)]
pub struct Trackpad {
    /// Virtual cursor (framebuffer coords).
    pub cursor: (u16, u16),
    /// Buttons currently held (kept across events so releases match presses).
    pub held: u8,
}

impl Trackpad {
    pub fn new(x: u16, y: u16) -> Self {
        Trackpad {
            cursor: (x, y),
            held: 0,
        }
    }

    /// One-finger drag: relative cursor movement (sensitivity = fb px per
    /// screen px). Consumer sends the returned event.
    pub fn drag(
        &mut self,
        dx: f32,
        dy: f32,
        sensitivity: f32,
        fb_w: u16,
        fb_h: u16,
    ) -> PointerEvent {
        let nx = (self.cursor.0 as f32 + dx * sensitivity).clamp(0.0, fb_w.saturating_sub(1) as f32)
            as u16;
        let ny = (self.cursor.1 as f32 + dy * sensitivity).clamp(0.0, fb_h.saturating_sub(1) as f32)
            as u16;
        self.cursor = (nx, ny);
        PointerEvent {
            button_mask: self.held,
            x: nx,
            y: ny,
        }
    }

    /// Tap: left click (press+release) at the current cursor.
    pub fn tap(&mut self) -> [PointerEvent; 2] {
        self.held |= BUTTON_LEFT;
        let press = PointerEvent {
            button_mask: self.held,
            x: self.cursor.0,
            y: self.cursor.1,
        };
        self.held &= !BUTTON_LEFT;
        let release = PointerEvent {
            button_mask: self.held,
            x: self.cursor.0,
            y: self.cursor.1,
        };
        [press, release]
    }

    /// Two-finger tap: right click (press+release) at the cursor.
    pub fn right_tap(&mut self) -> [PointerEvent; 2] {
        self.held |= BUTTON_RIGHT;
        let press = PointerEvent {
            button_mask: self.held,
            x: self.cursor.0,
            y: self.cursor.1,
        };
        self.held &= !BUTTON_RIGHT;
        let release = PointerEvent {
            button_mask: self.held,
            x: self.cursor.0,
            y: self.cursor.1,
        };
        [press, release]
    }

    /// Two-finger vertical scroll: `steps` > 0 scrolls up (away from user),
    /// < 0 down. Each step = one wheel-button press+release pair (buttons 8/16).
    pub fn scroll(&mut self, steps: i32) -> Vec<PointerEvent> {
        let mut out = Vec::new();
        for _ in 0..steps.unsigned_abs() {
            let btn = if steps > 0 {
                BUTTON_WHEEL_UP
            } else {
                BUTTON_WHEEL_DOWN
            };
            self.held |= btn;
            out.push(PointerEvent {
                button_mask: self.held,
                x: self.cursor.0,
                y: self.cursor.1,
            });
            self.held &= !btn;
            out.push(PointerEvent {
                button_mask: self.held,
                x: self.cursor.0,
                y: self.cursor.1,
            });
        }
        out
    }
}

/// Key name → X keysym. Named keys (arrows/F1-12/modifiers/nav) first, then
/// single chars: ASCII complete, Latin-1 supplement (é ü ñ ç ß …) complete.
/// Multi-char unknown names → None (caller decides: skip or surface).
pub fn keysym_for_key(k: &str) -> Option<u32> {
    use rfb_protocol::keysym::named;
    let ks = match k {
        "BackSpace" => named::BACK_SPACE,
        "Tab" => named::TAB,
        "Return" | "Enter" => named::RETURN,
        "Escape" => named::ESCAPE,
        "Insert" => named::INSERT,
        "Delete" => named::DELETE,
        "Home" => named::HOME,
        "End" => named::END,
        "PageUp" => named::PAGE_UP,
        "PageDown" => named::PAGE_DOWN,
        "Left" => named::LEFT,
        "Up" => named::UP,
        "Right" => named::RIGHT,
        "Down" => named::DOWN,
        "F1" => named::F1,
        "F2" => named::F2,
        "F3" => named::F3,
        "F4" => named::F4,
        "F5" => named::F5,
        "F6" => named::F6,
        "F7" => named::F7,
        "F8" => named::F8,
        "F9" => named::F9,
        "F10" => named::F10,
        "F11" => named::F11,
        "F12" => named::F12,
        "Shift_L" => named::SHIFT_L,
        "Shift_R" => named::SHIFT_R,
        "Control_L" => named::CONTROL_L,
        "Control_R" => named::CONTROL_R,
        "Meta_L" => named::META_L,
        "Meta_R" => named::META_R,
        "Alt_L" => named::ALT_L,
        "Alt_R" => named::ALT_R,
        _ => {
            // Single-char fallback: ASCII printable + Latin-1 supplement.
            let mut it = k.chars();
            let c = it.next()?;
            if it.next().is_some() {
                return None;
            }
            return rfb_protocol::keysym::keysym_for(c);
        }
    };
    Some(ks)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- Viewport ----

    #[test]
    fn viewport_1_to_1_identity_mapping() {
        let vp = Viewport::new(320.0, 240.0);
        assert_eq!(vp.to_framebuffer(10.0, 20.0), (10.0, 20.0));
    }

    #[test]
    fn pinch_zoom_keeps_focal_point_stationary() {
        let mut vp = Viewport::new(320.0, 240.0);
        // Focus screen point (100, 50) under 2x zoom.
        vp.pinch(2.0, 100.0, 50.0, 320, 240);
        assert!((vp.scale - 2.0).abs() < 1e-6);
        let (fx, fy) = vp.to_framebuffer(100.0, 50.0);
        assert!((fx - 100.0).abs() < 1e-4, "fx={fx}");
        assert!((fy - 50.0).abs() < 1e-4, "fy={fy}");
    }

    #[test]
    fn pinch_clamped_to_max_zoom_and_pan_bounds() {
        let mut vp = Viewport::new(320.0, 240.0);
        for _ in 0..10 {
            vp.pinch(2.0, 160.0, 120.0, 320, 240);
        }
        assert!((vp.scale - 8.0).abs() < 1e-6, "scale={}", vp.scale);
        assert!(vp.pan_x >= 0.0 && vp.pan_y >= 0.0);
    }

    #[test]
    fn pan_clamped_to_framebuffer_bounds() {
        let mut vp = Viewport::new(160.0, 120.0);
        vp.pinch(2.0, 0.0, 0.0, 320, 240); // visible fb region 160x120
        vp.pan(-10000.0, -10000.0, 320, 240);
        assert_eq!((vp.pan_x, vp.pan_y), (0.0, 0.0));
        vp.pan(10000.0, 10000.0, 320, 240);
        // Max pan = fb - view/scale = 320 - 160/2 = 240 (and 240 - 120/2 = 180).
        assert!((vp.pan_x - 240.0).abs() < 1e-4, "pan_x={}", vp.pan_x);
        assert!((vp.pan_y - 180.0).abs() < 1e-4, "pan_y={}", vp.pan_y);
    }

    // ---- Direct mode ----

    #[test]
    fn direct_mode_maps_screen_to_framebuffer_and_clicks() {
        let mut vp = Viewport::new(160.0, 120.0);
        vp.pinch(2.0, 0.0, 0.0, 320, 240);
        // Pinch at screen origin keeps pan at 0 → fb = screen/scale.
        // Screen (40, 30) = fb (20, 15) at 2x.
        let seq = direct_pointer(40.0, 30.0, &vp, true);
        assert_eq!(
            seq[0],
            PointerEvent {
                button_mask: BUTTON_LEFT,
                x: 20,
                y: 15
            }
        );
        let seq = direct_pointer(40.0, 30.0, &vp, false);
        assert_eq!(
            seq[0],
            PointerEvent {
                button_mask: 0,
                x: 20,
                y: 15
            }
        );
    }

    // ---- Trackpad mode ----

    #[test]
    fn trackpad_drag_moves_cursor_relatively_clamped() {
        let mut tp = Trackpad::new(10, 10);
        let ev = tp.drag(100.0, -50.0, 1.0, 320, 240);
        assert_eq!(
            ev,
            PointerEvent {
                button_mask: 0,
                x: 110,
                y: 0
            }
        );
        let ev = tp.drag(-1000.0, 1000.0, 1.0, 320, 240);
        assert_eq!(
            ev,
            PointerEvent {
                button_mask: 0,
                x: 0,
                y: 239
            }
        );
    }

    #[test]
    fn trackpad_tap_presses_and_releases_left() {
        let mut tp = Trackpad::new(50, 60);
        let [p, r] = tp.tap();
        assert_eq!(p.button_mask, BUTTON_LEFT);
        assert_eq!((p.x, p.y), (50, 60));
        assert_eq!(r.button_mask, 0);
        assert_eq!(tp.held, 0, "no stuck buttons");
    }

    #[test]
    fn trackpad_right_tap_uses_right_button() {
        let mut tp = Trackpad::new(50, 60);
        let [p, r] = tp.right_tap();
        assert_eq!(p.button_mask, BUTTON_RIGHT);
        assert_eq!(r.button_mask, 0);
    }

    #[test]
    fn trackpad_scroll_emits_wheel_pairs() {
        let mut tp = Trackpad::new(10, 10);
        let seq = tp.scroll(2);
        assert_eq!(seq.len(), 4);
        assert_eq!(seq[0].button_mask, BUTTON_WHEEL_UP);
        assert_eq!(seq[1].button_mask, 0);
        assert_eq!(seq[2].button_mask, BUTTON_WHEEL_UP);
        assert_eq!(seq[3].button_mask, 0);
        let seq = tp.scroll(-1);
        assert_eq!(seq.len(), 2);
        assert_eq!(seq[0].button_mask, BUTTON_WHEEL_DOWN);
        assert_eq!(seq[1].button_mask, 0);
        assert_eq!(tp.held, 0);
    }

    // ---- Keysyms ----

    #[test]
    fn ascii_keysym_coverage() {
        assert_eq!(keysym_for_key("a"), Some(0x61));
        assert_eq!(keysym_for_key("A"), Some(0x41));
        assert_eq!(keysym_for_key("1"), Some(0x31));
        assert_eq!(keysym_for_key(" "), Some(0x20));
        assert_eq!(keysym_for_key("!"), Some(0x21));
        assert_eq!(keysym_for_key("~"), Some(0x7e));
    }

    #[test]
    fn latin1_sample_keysyms() {
        assert_eq!(keysym_for_key("é"), Some(0x0100 + ('é' as u32) - 0xA0));
        assert_eq!(keysym_for_key("ü"), Some(0x0100 + ('ü' as u32) - 0xA0));
        assert_eq!(keysym_for_key("ñ"), Some(0x0100 + ('ñ' as u32) - 0xA0));
        assert_eq!(keysym_for_key("ç"), Some(0x0100 + ('ç' as u32) - 0xA0));
        assert_eq!(keysym_for_key("ß"), Some(0x0100 + ('ß' as u32) - 0xA0));
    }

    #[test]
    fn named_keys_and_modifiers() {
        assert_eq!(keysym_for_key("Left"), Some(0xFF51));
        assert_eq!(keysym_for_key("Right"), Some(0xFF53));
        assert_eq!(keysym_for_key("Up"), Some(0xFF52));
        assert_eq!(keysym_for_key("Down"), Some(0xFF54));
        assert_eq!(keysym_for_key("F1"), Some(0xFFBE));
        assert_eq!(keysym_for_key("F12"), Some(0xFFC9));
        assert_eq!(keysym_for_key("Shift_L"), Some(0xFFE1));
        assert_eq!(keysym_for_key("Control_L"), Some(0xFFE3));
        assert_eq!(keysym_for_key("Alt_L"), Some(0xFFE9));
        assert_eq!(keysym_for_key("Return"), Some(0xFF0D));
        assert_eq!(keysym_for_key("BackSpace"), Some(0xFF08));
        assert_eq!(keysym_for_key("Escape"), Some(0xFF1B));
        assert_eq!(keysym_for_key("Tab"), Some(0xFF09));
        assert_eq!(keysym_for_key("Delete"), Some(0xFFFF));
        assert_eq!(keysym_for_key("Enter"), Some(0xFF0D));
    }

    #[test]
    fn unknown_key_is_none() {
        assert_eq!(keysym_for_key("NotAKey"), None);
        assert_eq!(keysym_for_key(""), None);
        assert_eq!(keysym_for_key("😀"), None); // outside Latin-1
    }

    #[test]
    fn wheel_button_bits_match_rfb_convention() {
        // RFB pointer buttons (RFC 6143 §7.5.6): bit0 left, bit1 middle,
        // bit2 right, bit3 wheel up, bit4 wheel down.
        assert_eq!(BUTTON_LEFT, 1);
        assert_eq!(BUTTON_MIDDLE, 2);
        assert_eq!(BUTTON_RIGHT, 4);
        assert_eq!(BUTTON_WHEEL_UP, 8);
        assert_eq!(BUTTON_WHEEL_DOWN, 16);
    }
}
