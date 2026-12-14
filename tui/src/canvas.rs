//! Double-buffered TrueColor 2D cell canvas with Unicode rounded borders, high-resolution 2×4 Braille
//! area sparklines, per-core block meters, smooth fractional bars, and synchronized ANSI diff flushing.

use std::fmt::Write as _;

pub use hogwatch_engine::theme::{Rgb, Theme};

pub fn blend(fg: Rgb, bg: Rgb, a: f32) -> Rgb {
    Rgb::blend(fg, bg, a)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub dim: bool,
}

impl Style {
    pub const fn new(fg: Rgb, bg: Rgb) -> Self {
        Self {
            fg,
            bg,
            bold: false,
            dim: false,
        }
    }
    pub const fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub style: Style,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            style: Style::new(Rgb(0xE7, 0xEA, 0xF0), Rgb(0x0D, 0x0F, 0x13)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Rect {
    pub const fn new(x: u16, y: u16, w: u16, h: u16) -> Self {
        Self { x, y, w, h }
    }
    pub const fn right(self) -> u16 {
        self.x.saturating_add(self.w)
    }
    pub const fn bottom(self) -> u16 {
        self.y.saturating_add(self.h)
    }
    pub const fn contains(self, px: u16, py: u16) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
    pub const fn inner(self, pad_x: u16, pad_y: u16) -> Self {
        Self {
            x: self.x.saturating_add(pad_x),
            y: self.y.saturating_add(pad_y),
            w: self.w.saturating_sub(pad_x.saturating_mul(2)),
            h: self.h.saturating_sub(pad_y.saturating_mul(2)),
        }
    }
}

/// Double-buffered terminal cell grid.
#[derive(Debug)]
pub struct Canvas {
    pub w: u16,
    pub h: u16,
    cur: Vec<Cell>,
    prev: Vec<Cell>,
    force_full: bool,
    out: String,
}

impl Canvas {
    pub fn new(w: u16, h: u16) -> Self {
        let len = w as usize * h as usize;
        Self {
            w,
            h,
            cur: vec![Cell::default(); len],
            prev: vec![Cell::default(); len],
            force_full: true,
            out: String::with_capacity(len * 8),
        }
    }

    pub fn resize(&mut self, w: u16, h: u16) {
        if self.w == w && self.h == h {
            return;
        }
        self.w = w;
        self.h = h;
        let len = w as usize * h as usize;
        self.cur.resize(len, Cell::default());
        self.prev.resize(len, Cell::default());
        self.force_full = true;
    }

    pub fn force_full_redraw(&mut self) {
        self.force_full = true;
    }

    pub fn clear(&mut self, fg: Rgb, bg: Rgb) {
        let blank = Cell {
            ch: ' ',
            style: Style::new(fg, bg),
        };
        self.cur.fill(blank);
    }

    #[inline]
    pub fn set(&mut self, x: u16, y: u16, ch: char, style: Style) {
        if x < self.w && y < self.h {
            let idx = y as usize * self.w as usize + x as usize;
            self.cur[idx] = Cell { ch, style };
        }
    }

    pub fn fill_rect(&mut self, r: Rect, ch: char, style: Style) {
        let x1 = r.right().min(self.w);
        let y1 = r.bottom().min(self.h);
        for y in r.y.min(self.h)..y1 {
            let row = y as usize * self.w as usize;
            for x in r.x.min(self.w)..x1 {
                self.cur[row + x as usize] = Cell { ch, style };
            }
        }
    }

    /// Write single-line text clipped to `max_w` cells, eliding with `…` when truncated. Returns cells written.
    pub fn text_elided(&mut self, x: u16, y: u16, max_w: u16, s: &str, style: Style) -> u16 {
        if max_w == 0 || y >= self.h || x >= self.w {
            return 0;
        }
        let max_w = max_w.min(self.w - x) as usize;
        let total = s.chars().filter_map(sanitize_cell_char).count();
        let mut col = 0usize;
        if total <= max_w {
            for c in s.chars().filter_map(sanitize_cell_char) {
                self.set(x + col as u16, y, c, style);
                col += 1;
            }
        } else if max_w == 1 {
            self.set(x, y, '…', style);
            col = 1;
        } else {
            for c in s.chars().filter_map(sanitize_cell_char).take(max_w - 1) {
                self.set(x + col as u16, y, c, style);
                col += 1;
            }
            self.set(x + col as u16, y, '…', style);
            col += 1;
        }
        col as u16
    }

    /// Write right-aligned text ending at `right_x` (exclusive), clipped to `max_w`.
    pub fn text_right(&mut self, right_x: u16, y: u16, max_w: u16, s: &str, style: Style) -> u16 {
        let len = s
            .chars()
            .filter_map(sanitize_cell_char)
            .count()
            .min(max_w as usize) as u16;
        let x = right_x.saturating_sub(len);
        self.text_elided(x, y, len, s, style)
    }

    /// Draw a colored pill badge (` TEXT `). Returns width occupied.
    pub fn pill(&mut self, x: u16, y: u16, text: &str, color: Rgb, base_bg: Rgb) -> u16 {
        let pill_bg = blend(color, base_bg, 0.22);
        let style = Style::new(color, pill_bg).bold();
        let text_len = text.chars().filter_map(sanitize_cell_char).count() as u16;
        let w = text_len.saturating_add(2);
        if x + w > self.w || y >= self.h {
            return 0;
        }
        self.set(x, y, ' ', style);
        self.text_elided(x + 1, y, text_len, text, style);
        self.set(x + w - 1, y, ' ', style);
        w
    }

    /// Draw a right-anchored pill ending at `right_x` (exclusive). Returns width occupied.
    pub fn pill_right(
        &mut self,
        right_x: u16,
        y: u16,
        text: &str,
        color: Rgb,
        base_bg: Rgb,
    ) -> u16 {
        let w = (text.chars().filter_map(sanitize_cell_char).count() as u16).saturating_add(2);
        if w > right_x {
            return 0;
        }
        self.pill(right_x - w, y, text, color, base_bg)
    }

    /// Draw a rounded box (`╭─╮│╰─╯`) filled with `bg` and optional embedded top-left title.
    pub fn draw_box(&mut self, r: Rect, bg: Rgb, border: Rgb, title: Option<(&str, Rgb)>) {
        if r.w < 2 || r.h < 2 {
            return;
        }
        let bs = Style::new(border, bg);
        self.fill_rect(r, ' ', bs);
        let (x0, y0, x1, y1) = (r.x, r.y, r.right() - 1, r.bottom() - 1);
        self.set(x0, y0, '╭', bs);
        self.set(x1, y0, '╮', bs);
        self.set(x0, y1, '╰', bs);
        self.set(x1, y1, '╯', bs);
        for x in (x0 + 1)..x1 {
            self.set(x, y0, '─', bs);
            self.set(x, y1, '─', bs);
        }
        for y in (y0 + 1)..y1 {
            self.set(x0, y, '│', bs);
            self.set(x1, y, '│', bs);
        }
        if let Some((t, tc)) = title
            && r.w > 6
        {
            self.set(x0 + 2, y0, ' ', bs);
            let n = self.text_elided(
                x0 + 3,
                y0,
                r.w.saturating_sub(6),
                t,
                Style::new(tc, bg).bold(),
            );
            self.set(x0 + 3 + n, y0, ' ', bs);
        }
    }

    /// Draw the cool 2-line Unicode half-block `HOGWATCH` emblem with rising-bar icon & color gradient.
    pub fn draw_logo_banner(&mut self, x: u16, y: u16, bg: Rgb, theme: &Theme) -> u16 {
        // 3-bar icon (3 cols) + 2-col gap + 33-col block wordmark = 38 cols.
        self.set(x, y, ' ', Style::new(theme.cpu, bg));
        self.set(x + 1, y, '▄', Style::new(theme.ram, bg));
        self.set(x + 2, y, ' ', Style::new(theme.gpu, bg));
        self.set(x, y + 1, '▄', Style::new(theme.cpu, bg));
        self.set(x + 1, y + 1, '█', Style::new(theme.ram, bg));
        self.set(x + 2, y + 1, '▆', Style::new(theme.gpu, bg));

        const LINE1: &str = "█▄█ █▀█ █▀▀ █   █ ▄▀█ ▀█▀ █▀▀ █▄█";
        const LINE2: &str = "█ █ █▄█ █▄█ ▀▄▀▄▀ █▀█  █  █▄▄ █ █";
        let sx = x + 5;
        let len = LINE1.chars().count().max(1) as f32;
        for (row, line) in [LINE1, LINE2].iter().enumerate() {
            for (i, ch) in line.chars().enumerate() {
                if ch == ' ' {
                    continue;
                }
                let t = i as f32 / len;
                let col = if t < 0.5 {
                    blend(theme.ram, theme.cpu, t * 2.0)
                } else {
                    blend(theme.gpu, theme.ram, (t - 0.5) * 2.0)
                };
                self.set(
                    sx + i as u16,
                    y + row as u16,
                    ch,
                    Style::new(col, bg).bold(),
                );
            }
        }
        38
    }

    /// Smooth fractional horizontal bar (`█▉▊▋▌▍▎▏`) across `r` (uses top row of `r`).
    pub fn draw_bar(&mut self, r: Rect, frac: f32, color: Rgb, track: Rgb, bg: Rgb) {
        if r.w == 0 || r.y >= self.h {
            return;
        }
        const BLOCKS: [char; 8] = ['▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];
        let total_eighths = (frac.clamp(0.0, 1.0) * (r.w as f32 * 8.0)).round() as usize;
        let full = total_eighths / 8;
        let rem = total_eighths % 8;
        let track_style = Style::new(track, bg);
        let fill_style = Style::new(color, bg);
        for i in 0..r.w as usize {
            if i < full {
                self.set(r.x + i as u16, r.y, '█', fill_style);
            } else if i == full && rem > 0 {
                self.set(r.x + i as u16, r.y, BLOCKS[rem - 1], fill_style);
            } else {
                self.set(r.x + i as u16, r.y, '─', track_style);
            }
        }
    }

    /// High-resolution Unicode Braille (`2 × 4` sub-pixel dots/cell) area sparkline.
    pub fn draw_braille_graph(
        &mut self,
        r: Rect,
        data: &[f32],
        max: f32,
        color: Rgb,
        track: Rgb,
        bg: Rgb,
    ) {
        if r.w == 0 || r.h == 0 {
            return;
        }
        let max = max.max(1e-6);
        let px_w = r.w as usize * 2;
        let px_h = r.h as usize * 4;
        if data.is_empty() {
            // Subtle baseline dots.
            let bs = Style::new(track, bg);
            for cx in 0..r.w {
                self.set(r.x + cx, r.bottom() - 1, '⣀', bs);
            }
            return;
        }
        // Sample `px_w` vertical pixel heights using max-per-bucket downsampling so spikes never vanish.
        let mut heights = vec![0usize; px_w];
        let n = data.len();
        if n <= px_w {
            let offset = px_w - n;
            for (i, &v) in data.iter().enumerate() {
                let h = ((v / max).clamp(0.0, 1.0) * px_h as f32).round() as usize;
                heights[offset + i] = h.max(usize::from(v > 0.001));
            }
        } else {
            for (px, h_slot) in heights.iter_mut().enumerate() {
                let s0 = px * n / px_w;
                let s1 = ((px + 1) * n / px_w).max(s0 + 1).min(n);
                let mut peak = 0.0f32;
                for &v in &data[s0..s1] {
                    if v > peak {
                        peak = v;
                    }
                }
                let h = ((peak / max).clamp(0.0, 1.0) * px_h as f32).round() as usize;
                *h_slot = h.max(usize::from(peak > 0.001));
            }
        }

        // Braille dot bit mapping:
        // col 0 rows 0..3 (top..bot): 0x01, 0x02, 0x04, 0x40
        // col 1 rows 0..3 (top..bot): 0x08, 0x10, 0x20, 0x80
        const DOTS: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
        let soft = blend(color, bg, 0.55);
        for cy in 0..r.h as usize {
            let cell_bot_px = (r.h as usize - cy) * 4;
            let cell_top_px = cell_bot_px - 4;
            for cx in 0..r.w as usize {
                let mut mask = 0u8;
                let mut is_crest = false;
                for (sub_x, col_dots) in DOTS.iter().enumerate() {
                    let h = heights[cx * 2 + sub_x];
                    for (sub_y, &bit) in col_dots.iter().enumerate() {
                        // sub_y=0 is top dot of this cell -> px height = cell_bot_px - sub_y
                        let dot_level = cell_bot_px - sub_y;
                        if h >= dot_level {
                            mask |= bit;
                            if h <= cell_bot_px && h > cell_top_px {
                                is_crest = true;
                            }
                        }
                    }
                }
                if mask == 0 && cy + 1 == r.h as usize {
                    self.set(r.x + cx as u16, r.y + cy as u16, '⣀', Style::new(track, bg));
                } else if mask != 0 {
                    let ch = char::from_u32(0x2800 + mask as u32).unwrap_or(' ');
                    let st = if is_crest || cy == 0 {
                        Style::new(color, bg)
                    } else {
                        Style::new(soft, bg)
                    };
                    self.set(r.x + cx as u16, r.y + cy as u16, ch, st);
                }
            }
        }
    }

    /// Per-core vertical meter strip (`▁▂▃▄▅▆▇█`), automatically wrapping to 2 rows for >16 cores.
    pub fn draw_core_strip(&mut self, r: Rect, cores: &[f32], bg: Rgb, theme: &Theme) {
        if cores.is_empty() || r.w == 0 || r.h == 0 {
            return;
        }
        const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
        let rows = if cores.len() > r.w as usize && r.h >= 2 {
            2usize
        } else {
            1usize
        };
        let per_row = cores.len().div_ceil(rows).min(r.w as usize);
        let start_x = r.right().saturating_sub(per_row as u16);
        for (idx, &v) in cores.iter().enumerate() {
            let row = idx / per_row;
            if row >= rows {
                break;
            }
            let col = idx % per_row;
            let c = v.clamp(0.0, 1.0);
            let ch = if c < 0.02 {
                '▁'
            } else {
                BARS[((c * 7.99) as usize).min(7)]
            };
            let fg = if c < 0.03 {
                theme.track
            } else if c < 0.55 {
                theme.cpu
            } else if c < 0.85 {
                theme.warn
            } else {
                theme.crit
            };
            self.set(
                start_x + col as u16,
                r.y + row as u16,
                ch,
                Style::new(fg, bg),
            );
        }
    }

    /// Emit minimal ANSI truecolor escape sequence diff against the previous frame.
    pub fn flush_ansi(&mut self) -> &str {
        self.out.clear();
        // DEC synchronized output prevents tearing in Windows Terminal / modern terminals.
        self.out.push_str("\x1b[?2026h");
        let mut last_style: Option<Style> = None;
        let mut cursor: Option<(u16, u16)> = None;
        for y in 0..self.h {
            let row_off = y as usize * self.w as usize;
            for x in 0..self.w {
                let idx = row_off + x as usize;
                let cell = self.cur[idx];
                if !self.force_full && self.prev[idx] == cell {
                    continue;
                }
                if cursor != Some((x, y)) {
                    let _ = write!(self.out, "\x1b[{};{}H", y + 1, x + 1);
                }
                if last_style != Some(cell.style) {
                    write_sgr(&mut self.out, cell.style);
                    last_style = Some(cell.style);
                }
                self.out.push(cell.ch);
                cursor = Some((x + 1, y));
            }
        }
        self.out.push_str("\x1b[?2026l");
        self.prev.copy_from_slice(&self.cur);
        self.force_full = false;
        &self.out
    }

    /// Render the current frame as plain UTF-8 text (one line per row) for QA verification & tests.
    pub fn to_plain_text(&self) -> String {
        let mut s = String::with_capacity((self.w as usize + 1) * self.h as usize);
        for y in 0..self.h {
            let row_off = y as usize * self.w as usize;
            for x in 0..self.w {
                s.push(self.cur[row_off + x as usize].ch);
            }
            s.push('\n');
        }
        s
    }

    /// Render the current frame as full self-contained ANSI (for `--tui-shot --ansi`).
    pub fn to_full_ansi(&self) -> String {
        let mut s = String::with_capacity(self.w as usize * self.h as usize * 12);
        for y in 0..self.h {
            let row_off = y as usize * self.w as usize;
            let mut last: Option<Style> = None;
            for x in 0..self.w {
                let c = self.cur[row_off + x as usize];
                if last != Some(c.style) {
                    write_sgr(&mut s, c.style);
                    last = Some(c.style);
                }
                s.push(c.ch);
            }
            s.push_str("\x1b[0m\n");
        }
        s
    }
}

fn write_sgr(out: &mut String, s: Style) {
    out.push_str("\x1b[0");
    if s.bold {
        out.push_str(";1");
    }
    if s.dim {
        out.push_str(";2");
    }
    let _ = write!(
        out,
        ";38;2;{};{};{};48;2;{};{};{}m",
        s.fg.0, s.fg.1, s.fg.2, s.bg.0, s.bg.1, s.bg.2
    );
}

/// Enforce strict 1-column terminal cells: strip zero-width/combining/bidi-override code points,
/// convert controls to spaces, and normalize double-width CJK/fullwidth/emoji characters to `?`
/// so untrusted process names or command lines can never shift columns or corrupt the diff buffer.
pub(crate) fn sanitize_cell_char(ch: char) -> Option<char> {
    if ch.is_control() {
        return Some(' ');
    }
    let cp = ch as u32;
    // Drop zero-width joiners/spaces, line/paragraph separators, bidi overrides/isolates,
    // combining marks (Latin, Cyrillic, symbol), and variation selectors.
    if matches!(
        cp,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x2028..=0x202E
            | 0x2060..=0x206F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xFEFF
    ) {
        return None;
    }
    // Wide emoji-presentation and East-Asian Wide angle brackets inside the U+23xx / U+25xx blocks.
    if matches!(
        cp,
        0x231A..=0x231B | 0x2329..=0x232A | 0x23E9..=0x23F3 | 0x25FD..=0x25FE
    ) {
        return Some('?');
    }
    // Single-cell scripts & our UI drawing blocks (ASCII, Latin, Greek/Cyrillic, punctuation/arrows,
    // box drawing, block elements, geometric shapes, Braille).
    let narrow = cp < 0x0500
        || matches!(
            cp,
            0x1E00..=0x23FF | 0x2500..=0x25FF | 0x2800..=0x28FF
        );
    Some(if narrow { ch } else { '?' })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn braille_graph_renders_dots_without_panicking() {
        let t = Theme::midnight();
        let mut c = Canvas::new(20, 4);
        c.clear(t.text, t.bg);
        let data = [0.0, 0.25, 0.5, 0.75, 1.0, 0.6, 0.2];
        c.draw_braille_graph(Rect::new(0, 0, 20, 4), &data, 1.0, t.cpu, t.track, t.bg);
        let txt = c.to_plain_text();
        assert!(
            txt.chars()
                .any(|ch| ('\u{2800}'..='\u{28FF}').contains(&ch))
        );
    }

    #[test]
    fn ansi_diff_emits_only_changes_on_second_frame() {
        let t = Theme::midnight();
        let mut c = Canvas::new(10, 2);
        c.clear(t.text, t.bg);
        c.text_elided(0, 0, 10, "hello", Style::new(t.text, t.bg));
        let first = c.flush_ansi().len();
        let second = c.flush_ansi().len();
        assert!(first > 40);
        // Empty diff contains only synchronized-output wrapper.
        assert_eq!(second, "\x1b[?2026h\x1b[?2026l".len());
    }

    #[test]
    fn sanitize_drops_bidi_and_normalizes_wide_chars() {
        let t = Theme::midnight();
        let mut c = Canvas::new(12, 1);
        c.clear(t.text, t.bg);
        let written = c.text_elided(0, 0, 12, "a\u{202E}中🚀b", Style::new(t.text, t.bg));
        assert_eq!(written, 4);
        assert_eq!(c.to_plain_text().trim_end(), "a??b");
    }

    #[test]
    fn logo_banner_renders_for_oled_and_daylight() {
        for t in [Theme::oled(), Theme::daylight()] {
            let mut c = Canvas::new(50, 3);
            c.clear(t.text, t.bg);
            let w = c.draw_logo_banner(1, 0, t.panel, &t);
            assert_eq!(w, 38);
            assert!(c.to_plain_text().contains('█'));
        }
    }
}
