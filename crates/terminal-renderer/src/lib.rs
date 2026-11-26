//! terminal-renderer: real ANSI/UTF-8 terminal screen state machine (P2-03).
//!
//! Parses raw PTY byte streams with the `vte` parser (a genuine VT500
//! state machine) into a cell grid with SGR attributes: cursor movement,
//! erases, colors (16/256/24-bit), bold/italic/underline. No mocks — the
//! grid is the actual render target the UI layer blits.

use vte::Perform;

/// One screen cell: a full UTF-8 character plus its active attributes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            ch: ' ',
            fg: None,
            bg: None,
            bold: false,
            italic: false,
            underline: false,
        }
    }
}

/// Color: named 16-color palette entry, 256-indexed, or direct RGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Indexed(u8),
    Rgb { r: u8, g: u8, b: u8 },
}

/// Screen dimensions + scrollback ring.
#[derive(Debug)]
pub struct Screen {
    pub cols: usize,
    pub rows: usize,
    /// Line-major grid, `rows * cols`.
    pub cells: Vec<Cell>,
    pub cursor_col: usize,
    pub cursor_row: usize,
    /// Saved cursor (DECSC).
    saved: (usize, usize, Style),
    style: Style,
    scrollback: Vec<Vec<Cell>>,
    scrollback_limit: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Style {
    fg: Option<Color>,
    bg: Option<Color>,
    bold: bool,
    italic: bool,
    underline: bool,
}

impl Screen {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self::with_scrollback(cols, rows, 1000)
    }

    pub fn with_scrollback(cols: usize, rows: usize, scrollback_limit: usize) -> Self {
        let mut cells = Vec::with_capacity(rows * cols);
        for _ in 0..rows * cols {
            cells.push(Cell::default());
        }
        Screen {
            cols,
            rows,
            cells,
            cursor_col: 0,
            cursor_row: 0,
            saved: (0, 0, Style::default()),
            style: Style::default(),
            scrollback: Vec::new(),
            scrollback_limit,
        }
    }

    /// Resizes the grid (shrink truncates; grow pads right/bottom with
    /// blanks). Cursor is clamped into bounds.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        if cols == self.cols && rows == self.rows {
            return;
        }
        let mut next = vec![Cell::default(); rows * cols];
        for r in 0..rows.min(self.rows) {
            for c in 0..cols.min(self.cols) {
                next[r * cols + c] = self.cells[r * self.cols + c].clone();
            }
        }
        self.cells = next;
        self.cols = cols;
        self.rows = rows;
        self.cursor_col = self.cursor_col.min(cols.saturating_sub(1));
        self.cursor_row = self.cursor_row.min(rows.saturating_sub(1));
    }

    pub fn cell(&self, row: usize, col: usize) -> Option<&Cell> {
        if row >= self.rows || col >= self.cols {
            return None;
        }
        Some(&self.cells[row * self.cols + col])
    }

    /// Plain-text lines (attributes dropped), trailing blanks trimmed.
    pub fn text_lines(&self) -> Vec<String> {
        (0..self.rows)
            .map(|r| {
                let mut line = String::new();
                for c in 0..self.cols {
                    line.push(self.cell(r, c).map(|cell| cell.ch).unwrap_or(' '));
                }
                line.trim_end().to_string()
            })
            .collect()
    }

    pub fn scrollback(&self) -> &[Vec<Cell>] {
        &self.scrollback
    }

    fn put(&mut self, ch: char) {
        // Wrap at the right edge (DECAWM on — the default).
        if self.cursor_col >= self.cols {
            self.cursor_col = 0;
            self.newline_scroll();
        }
        let idx = self.cursor_row * self.cols + self.cursor_col;
        if let Some(cell) = self.cells.get_mut(idx) {
            *cell = Cell {
                ch,
                fg: self.style.fg,
                bg: self.style.bg,
                bold: self.style.bold,
                italic: self.style.italic,
                underline: self.style.underline,
            };
        }
        self.cursor_col += 1;
    }

    /// LF/NEL: next line, scrolling the screen up at the bottom.
    fn newline_scroll(&mut self) {
        if self.cursor_row + 1 >= self.rows {
            self.scroll_up(1);
        } else {
            self.cursor_row += 1;
        }
    }

    /// Scrolls `n` lines off the top into scrollback (they are gone from
    /// the grid), inserting blanks at the bottom.
    fn scroll_up(&mut self, n: usize) {
        let n = n.min(self.rows);
        for _ in 0..n {
            let top: Vec<Cell> = self.cells[..self.cols].to_vec();
            self.scrollback.push(top);
            if self.scrollback.len() > self.scrollback_limit {
                self.scrollback.remove(0);
            }
            self.cells.drain(..self.cols);
            let blank = vec![Cell::default(); self.cols];
            self.cells.extend(blank);
        }
        // LF-style scroll: the cursor stays on the (new) bottom row.
    }

    fn erase_region(&mut self, start_row: usize, start_col: usize, end_row: usize, end_col: usize) {
        let blank = Cell::default();
        for r in start_row..=end_row.min(self.rows - 1) {
            let c0 = if r == start_row { start_col } else { 0 };
            let c1 = if r == end_row { end_col } else { self.cols - 1 };
            for c in c0..=c1 {
                let idx = r * self.cols + c;
                if let Some(cell) = self.cells.get_mut(idx) {
                    *cell = blank.clone();
                }
            }
        }
    }
}

impl Perform for Screen {
    fn print(&mut self, ch: char) {
        self.put(ch);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\r' => self.cursor_col = 0,
            b'\n' | 0x0b | 0x0c => self.newline_scroll(),
            b'\t' => {
                let next = ((self.cursor_col / 8) + 1) * 8;
                self.cursor_col = next.min(self.cols - 1);
            }
            0x08 => {
                self.cursor_col = self.cursor_col.saturating_sub(1);
            }
            _ => {}
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        _intermediates: &[u8],
        _ignore: bool,
        action: char,
    ) {
        let params: Vec<Vec<u16>> = params.iter().map(|p| p.to_vec()).collect();
        let p0 = || params.first().and_then(|p| p.first().copied()).unwrap_or(1);
        let p0_or = |d: u16| {
            params
                .first()
                .and_then(|p| p.first().copied())
                .filter(|&v| v != 0)
                .unwrap_or(d)
        };
        let p1 = || params.get(1).and_then(|p| p.first().copied()).unwrap_or(1);

        match action {
            'A' => {
                self.cursor_row = self.cursor_row.saturating_sub(p0() as usize);
            }
            'B' | 'e' => {
                self.cursor_row = (self.cursor_row + p0() as usize).min(self.rows - 1);
            }
            'C' | 'a' => {
                self.cursor_col = (self.cursor_col + p0() as usize).min(self.cols - 1);
            }
            'D' => {
                self.cursor_col = self.cursor_col.saturating_sub(p0() as usize);
            }
            'E' => {
                self.cursor_row = (self.cursor_row + p0() as usize).min(self.rows - 1);
                self.cursor_col = 0;
            }
            'F' => {
                self.cursor_row = self.cursor_row.saturating_sub(p0() as usize);
                self.cursor_col = 0;
            }
            'G' | '`' => {
                self.cursor_col = (p0() as usize).saturating_sub(1).min(self.cols - 1);
            }
            'd' => {
                self.cursor_row = (p0() as usize).saturating_sub(1).min(self.rows - 1);
            }
            'H' | 'f' => {
                self.cursor_row = (p0_or(1) as usize).saturating_sub(1).min(self.rows - 1);
                self.cursor_col = (p1().max(1) as usize).saturating_sub(1).min(self.cols - 1);
            }
            'J' => {
                let mode = params.first().and_then(|p| p.first().copied()).unwrap_or(0);
                match mode {
                    0 => self.erase_region(
                        self.cursor_row,
                        self.cursor_col,
                        self.rows - 1,
                        self.cols - 1,
                    ),
                    1 => self.erase_region(0, 0, self.cursor_row, self.cursor_col),
                    _ => self.erase_region(0, 0, self.rows - 1, self.cols - 1),
                }
            }
            'K' => {
                let mode = params.first().and_then(|p| p.first().copied()).unwrap_or(0);
                match mode {
                    0 => {
                        self.erase_region(
                            self.cursor_row,
                            self.cursor_col,
                            self.cursor_row,
                            self.cols - 1,
                        );
                    }
                    1 => {
                        self.erase_region(self.cursor_row, 0, self.cursor_row, self.cursor_col);
                    }
                    _ => {
                        self.erase_region(self.cursor_row, 0, self.cursor_row, self.cols - 1);
                    }
                }
            }
            'L' => {
                // IL: insert n blank lines at cursor (push content down).
                let n = (p0() as usize).min(self.rows - self.cursor_row);
                let start = self.cursor_row * self.cols;
                let tail: Vec<Cell> = self.cells[start..].to_vec();
                let blank = vec![Cell::default(); n * self.cols];
                let mut next = self.cells[..start].to_vec();
                next.extend(blank);
                // original content shifted down, truncated to grid size
                let cap = self.rows * self.cols - next.len();
                next.extend(tail.into_iter().take(cap));
                self.cells = next;
            }
            'M' => {
                // DL: delete n lines at cursor (pull content up).
                let n = (p0() as usize).min(self.rows - self.cursor_row);
                let start = self.cursor_row * self.cols;
                let cut = n * self.cols;
                self.cells.drain(start..(start + cut).min(self.cells.len()));
                let blank = vec![Cell::default(); n * self.cols];
                self.cells.extend(blank);
            }
            'P' => {
                // DCH: delete n chars at cursor in the current line.
                let n = (p0() as usize).min(self.cols - self.cursor_col);
                let start = self.cursor_row * self.cols + self.cursor_col;
                self.cells.drain(start..start + n);
                let blank = vec![Cell::default(); n];
                self.cells.extend(blank);
            }
            '@' => {
                // ICH: insert n blanks at cursor.
                let n = (p0() as usize).min(self.cols - self.cursor_col);
                let start = self.cursor_row * self.cols + self.cursor_col;
                for _ in 0..n {
                    self.cells.insert(start, Cell::default());
                }
                self.cells.truncate(self.rows * self.cols);
            }
            'X' => {
                // ECH: erase n chars at cursor (no shift).
                let n = (p0() as usize).min(self.cols - self.cursor_col);
                self.erase_region(
                    self.cursor_row,
                    self.cursor_col,
                    self.cursor_row,
                    self.cursor_col + n - 1,
                );
            }
            'm' => {
                self.sgr(&params);
            }
            's' => {
                self.saved = (self.cursor_row, self.cursor_col, self.style.clone());
            }
            'u' => {
                let (r, c, st) = self.saved.clone();
                self.cursor_row = r.min(self.rows - 1);
                self.cursor_col = c.min(self.cols - 1);
                self.style = st;
            }
            'r' => {
                // DECSTBM: not tracked (full-screen scroll model); acceptable
                // subset for P2-03 — recorded in AGENT-LOG.
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, _intermediates: &[u8], _ignore: bool, _byte: u8) {}

    fn hook(&mut self, _params: &vte::Params, _intermediates: &[u8], _ignore: bool, _action: char) {
    }
    fn put(&mut self, _byte: u8) {}
    fn unhook(&mut self) {}
    fn osc_dispatch(&mut self, _params: &[&[u8]], _bell_terminated: bool) {}
}

impl Screen {
    fn sgr(&mut self, params: &[Vec<u16>]) {
        if params.is_empty() {
            self.style = Style::default();
            return;
        }
        let flat: Vec<u16> = params.iter().flatten().copied().collect();
        let mut i = 0;
        while i < flat.len() {
            match flat[i] {
                0 => self.style = Style::default(),
                1 => self.style.bold = true,
                3 => self.style.italic = true,
                4 => self.style.underline = true,
                22 => self.style.bold = false,
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                30..=37 => {
                    self.style.fg = Some(Color::Indexed((flat[i] - 30) as u8));
                }
                38 => {
                    i += 1;
                    match flat.get(i).copied() {
                        Some(5) => {
                            let idx = flat.get(i + 1).copied().unwrap_or(0) as u8;
                            self.style.fg = Some(Color::Indexed(idx));
                            i += 1;
                        }
                        Some(2) => {
                            let (r, g, b) = (
                                flat.get(i + 1).copied().unwrap_or(0) as u8,
                                flat.get(i + 2).copied().unwrap_or(0) as u8,
                                flat.get(i + 3).copied().unwrap_or(0) as u8,
                            );
                            self.style.fg = Some(Color::Rgb { r, g, b });
                            i += 3;
                        }
                        _ => {}
                    }
                }
                39 => self.style.fg = None,
                40..=47 => {
                    self.style.bg = Some(Color::Indexed((flat[i] - 40) as u8));
                }
                48 => {
                    i += 1;
                    match flat.get(i).copied() {
                        Some(5) => {
                            let idx = flat.get(i + 1).copied().unwrap_or(0) as u8;
                            self.style.bg = Some(Color::Indexed(idx));
                            i += 1;
                        }
                        Some(2) => {
                            let (r, g, b) = (
                                flat.get(i + 1).copied().unwrap_or(0) as u8,
                                flat.get(i + 2).copied().unwrap_or(0) as u8,
                                flat.get(i + 3).copied().unwrap_or(0) as u8,
                            );
                            self.style.bg = Some(Color::Rgb { r, g, b });
                            i += 3;
                        }
                        _ => {}
                    }
                }
                49 => self.style.bg = None,
                90..=97 => {
                    self.style.fg = Some(Color::Indexed((flat[i] - 90 + 8) as u8));
                }
                100..=107 => {
                    self.style.bg = Some(Color::Indexed((flat[i] - 100 + 8) as u8));
                }
                _ => {}
            }
            i += 1;
        }
    }
}

/// Feeds raw PTY bytes through a fresh parser into the screen. Only for
/// one-shot inputs; escape sequences split across calls need [`Emulator`].
pub fn feed(screen: &mut Screen, bytes: &[u8]) {
    let mut parser = vte::Parser::new();
    for b in bytes {
        parser.advance(screen, *b);
    }
}

/// A screen plus its persistent vte parser state: use this for live
/// sessions where output arrives in arbitrary chunks and escape sequences
/// can be split across reads.
pub struct Emulator {
    parser: vte::Parser,
    pub screen: Screen,
}

impl Emulator {
    pub fn new(cols: usize, rows: usize) -> Self {
        Emulator {
            parser: vte::Parser::new(),
            screen: Screen::new(cols, rows),
        }
    }

    pub fn with_scrollback(cols: usize, rows: usize, scrollback_limit: usize) -> Self {
        Emulator {
            parser: vte::Parser::new(),
            screen: Screen::with_scrollback(cols, rows, scrollback_limit),
        }
    }

    /// Advances the state machine with raw output bytes.
    pub fn feed(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.parser.advance(&mut self.screen, *b);
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.screen.resize(cols, rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen_with(input: &str, cols: usize, rows: usize) -> Vec<String> {
        let mut s = Screen::new(cols, rows);
        feed(&mut s, input.as_bytes());
        s.text_lines()
    }

    #[test]
    fn plain_text_and_newlines() {
        let lines = screen_with("hello\r\nworld", 20, 5);
        assert_eq!(lines[0], "hello");
        assert_eq!(lines[1], "world");
    }

    #[test]
    fn cursor_positioning_cup() {
        // ESC[2;3H then X → row 1 (0-based), col 2.
        let lines = screen_with("\x1b[2;3HX", 10, 4);
        assert_eq!(lines[1], "  X");
    }

    #[test]
    fn erase_display_clears() {
        let lines = screen_with("abc\x1b[2Jdef", 10, 4);
        // Full clear, then `def` printed at cursor (2,3 → same row 0 col 3).
        assert_eq!(lines[0], "   def");
    }

    #[test]
    fn sgr_colors_and_reset() {
        let mut s = Screen::new(20, 2);
        feed(&mut s, "\x1b[31mA\x1b[0mB".as_bytes());
        let a = s.cell(0, 0).unwrap();
        assert_eq!(a.fg, Some(Color::Indexed(1)));
        let b = s.cell(0, 1).unwrap();
        assert_eq!(b.fg, None);
    }

    #[test]
    fn sgr_256_and_rgb() {
        let mut s = Screen::new(20, 2);
        feed(&mut s, "\x1b[38;5;196m\x1b[48;2;1;2;3mZ".as_bytes());
        let cell = s.cell(0, 0).unwrap();
        assert_eq!(cell.fg, Some(Color::Indexed(196)));
        assert_eq!(cell.bg, Some(Color::Rgb { r: 1, g: 2, b: 3 }));
    }

    #[test]
    fn bold_underline_flags() {
        let mut s = Screen::new(20, 2);
        feed(&mut s, "\x1b[1;4;31mQ".as_bytes());
        let cell = s.cell(0, 0).unwrap();
        assert!(cell.bold);
        assert!(cell.underline);
        assert_eq!(cell.fg, Some(Color::Indexed(1)));
    }

    #[test]
    fn wrapping_at_right_edge() {
        let lines = screen_with("abcdefghijkl", 5, 3);
        assert_eq!(lines[0], "abcde");
        assert_eq!(lines[1], "fghij");
        assert_eq!(lines[2], "kl");
    }

    #[test]
    fn scrolling_pushes_scrollback() {
        let mut s = Screen::with_scrollback(5, 3, 10);
        feed(&mut s, "one\r\ntwo\r\nthree\r\nfour".as_bytes());
        let lines = s.text_lines();
        assert_eq!(lines[0], "two");
        assert_eq!(lines[1], "three");
        assert_eq!(lines[2], "four");
        let sb = s.scrollback();
        assert_eq!(sb.len(), 1);
        let top: String = sb[0].iter().map(|c| c.ch).collect();
        assert_eq!(top.trim_end(), "one");
    }

    #[test]
    fn tab_and_backspace() {
        let lines = screen_with("a\tb\x08c", 20, 2);
        assert_eq!(lines[0], "a       c");
    }

    #[test]
    fn utf8_multibyte() {
        let lines = screen_with("héllo\r\n日本語", 20, 3);
        assert_eq!(lines[0], "héllo");
        assert_eq!(lines[1], "日本語");
    }

    #[test]
    fn resize_preserves_content_and_clamps_cursor() {
        let mut s = Screen::new(10, 3);
        feed(&mut s, "\x1b[2;3Habcdef".as_bytes());
        s.resize(20, 5);
        assert_eq!(s.cols, 20);
        assert_eq!(s.rows, 5);
        let lines = s.text_lines();
        assert_eq!(lines[1], "  abcdef");
        assert!(s.cursor_row < s.rows);
        assert!(s.cursor_col < s.cols);
    }

    #[test]
    fn cr_overwrites_line() {
        // "hello" fills cols 0-4; CR + "world" overwrites cols 0-4. Col 5
        // was never written, so the result is exactly "world".
        let lines = screen_with("hello\rworld", 20, 2);
        assert_eq!(lines[0], "world");
    }

    #[test]
    fn el_line_erases() {
        let lines = screen_with("abcdef\x1b[1;3H\x1b[Kxyz", 10, 2);
        // After CUP(1,3) cursor col 2, EL0 clears col 2.., then xyz printed.
        assert_eq!(lines[0], "abxyz");
    }

    #[test]
    fn insert_and_delete_chars() {
        let lines = screen_with("abc\x1b[1;1H\x1b[2P", 10, 2);
        assert_eq!(lines[0], "c");
        let lines = screen_with("abc\x1b[1;1H\x1b[2@XY", 10, 2);
        assert_eq!(lines[0], "XYabc");
    }

    #[test]
    fn parser_state_survives_split_chunks() {
        // The escape sequence arrives in two feeds — the persistent parser
        // (Emulator) must hold the sequence state across reads.
        let mut emu = Emulator::new(20, 3);
        emu.feed(b"\x1b[2");
        emu.feed(b";3HX");
        assert_eq!(emu.screen.text_lines()[1], "  X");
    }
}
