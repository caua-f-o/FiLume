//! Área de texto: desenha só as linhas (e, em linhas gigantes, só as colunas)
//! que aparecem. A rolagem é própria, em f64: o `ScrollArea` do egui usa f32 e
//! perde precisão com milhões de linhas.

use crate::Colors;
use egui::{Align2, FontId, Key, Pos2, Rect, Sense, Ui, Vec2};
use ropey::Rope;

const TAB: usize = 4;
const BAR: f32 = 14.0;

#[derive(Default)]
pub struct View {
    pub line: f64,
    col: f64,
    /// Maior linha já vista (define até onde rola para o lado).
    widest: usize,
    grab: f32,
}

/// Colunas visíveis da linha, com as tabulações alinhadas.
fn visible(text: &Rope, line: usize, from: usize, count: usize) -> (String, usize) {
    let l = text.line(line);
    let mut len = l.len_chars();
    while len > 0 && matches!(l.char(len - 1), '\n' | '\r') {
        len -= 1;
    }
    if len <= 4096 {
        let mut out = String::new();
        let mut c = 0;
        for ch in l.chars().take(len) {
            let w = if ch == '\t' { TAB - c % TAB } else { 1 };
            for k in 0..w {
                if c + k >= from && c + k < from + count {
                    out.push(if ch == '\t' { ' ' } else { ch });
                }
            }
            c += w;
        }
        (out, c)
    } else {
        // linha gigante: não percorre do começo (tabulação vale uma coluna)
        let a = from.min(len);
        let b = (from + count).min(len);
        (l.slice(a..b).chars().map(|c| if c == '\t' { ' ' } else { c }).collect(), len)
    }
}

impl View {
    pub fn show(&mut self, ui: &mut Ui, text: &Rope, c: &Colors) {
        let font = FontId::monospace(14.0);
        let (cw, row) = ui.fonts_mut(|f| (f.glyph_width(&font, '0'), (f.row_height(&font) * 1.2).round()));
        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click());
        let lines = text.len_lines();
        let digits = lines.max(1).ilog10() as usize + 1;
        let gutter = (digits.max(3) as f32 + 2.0) * cw;
        let area = Rect::from_min_max(Pos2::new(rect.left() + gutter, rect.top()), Pos2::new(rect.right() - BAR, rect.bottom() - BAR));
        let rows = (area.height() / row) as f64;
        let cols = (area.width() / cw) as f64;

        if resp.hovered() {
            let d = ui.input(|i| i.smooth_scroll_delta);
            self.line -= (d.y / row) as f64;
            self.col -= (d.x / cw) as f64;
        }
        if ui.memory(|m| m.focused().is_none()) {
            ui.input(|i| {
                let page = (rows - 1.0).max(1.0);
                for (k, d) in [(Key::ArrowDown, 1.0), (Key::ArrowUp, -1.0), (Key::PageDown, page), (Key::PageUp, -page)] {
                    self.line += d * i.num_presses(k) as f64;
                }
                self.col += 4.0 * (i.num_presses(Key::ArrowRight) as f64 - i.num_presses(Key::ArrowLeft) as f64);
                if i.key_pressed(Key::Home) {
                    self.col = 0.0;
                    if i.modifiers.command {
                        self.line = 0.0;
                    }
                }
                if i.key_pressed(Key::End) && i.modifiers.command {
                    self.line = f64::MAX;
                }
            });
        }
        let max_line = (lines as f64 - rows).max(0.0);
        let max_col = (self.widest as f64 + 2.0 - cols).max(0.0);
        self.bar(ui, true, rect, max_line, rows, c);
        self.bar(ui, false, rect, max_col, cols, c);
        self.line = self.line.clamp(0.0, max_line);
        self.col = self.col.clamp(0.0, max_col);

        let p = ui.painter_at(rect);
        let first = self.line.floor() as usize;
        let (from, frac) = (self.col.floor() as usize, self.col.fract() as f32);
        let mut y = area.top() - self.line.fract() as f32 * row;
        let tp = p.with_clip_rect(area);
        for n in first..lines {
            if y > area.bottom() {
                break;
            }
            let mid = y + row / 2.0;
            p.with_clip_rect(rect.with_max_y(area.bottom())).text(Pos2::new(area.left() - 1.5 * cw, mid), Align2::RIGHT_CENTER, n + 1, font.clone(), c.muted);
            let (s, w) = visible(text, n, from, cols as usize + 2);
            self.widest = self.widest.max(w);
            if !s.is_empty() {
                tp.text(Pos2::new(area.left() - frac * cw, mid), Align2::LEFT_CENTER, s, font.clone(), c.text);
            }
            y += row;
        }
    }

    fn bar(&mut self, ui: &mut Ui, vertical: bool, rect: Rect, max: f64, page: f64, c: &Colors) {
        if max <= 0.0 {
            return;
        }
        let track = if vertical {
            Rect::from_min_max(Pos2::new(rect.right() - BAR, rect.top()), Pos2::new(rect.right(), rect.bottom() - BAR))
        } else {
            Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - BAR), Pos2::new(rect.right() - BAR, rect.bottom()))
        };
        let (len, start) = if vertical { (track.height(), track.top()) } else { (track.width(), track.left()) };
        let size = ((page / (max + page)) as f32 * len).max(32.0).min(len);
        let at = if vertical { self.line } else { self.col }.clamp(0.0, max);
        let r = ui.interact(track, ui.id().with(("barra", vertical)), Sense::click_and_drag());
        let mut head = start + (at / max) as f32 * (len - size);
        if let Some(m) = r.interact_pointer_pos() {
            let m = if vertical { m.y } else { m.x };
            if r.drag_started() || r.is_pointer_button_down_on() && ui.input(|i| i.pointer.any_pressed()) {
                self.grab = if m >= head && m <= head + size { m - head } else { size / 2.0 };
            }
            head = (m - self.grab).clamp(start, start + len - size);
            let v = ((head - start) / (len - size).max(1.0)) as f64 * max;
            if vertical {
                self.line = v
            } else {
                self.col = v
            }
        }
        let active = r.hovered() || r.dragged();
        let pad = if active { 3.0 } else { 5.0 };
        let thumb = if vertical {
            Rect::from_min_size(Pos2::new(track.left(), head), Vec2::new(BAR, size)).shrink2(Vec2::new(pad, 2.0))
        } else {
            Rect::from_min_size(Pos2::new(head, track.top()), Vec2::new(size, BAR)).shrink2(Vec2::new(2.0, pad))
        };
        ui.painter().rect_filled(thumb, 4.0, if active { c.muted } else { c.line });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns() {
        let r = Rope::from_str("a\tb\r\nação\n");
        assert_eq!(visible(&r, 0, 0, 80), ("a   b".into(), 5));
        assert_eq!(visible(&r, 0, 2, 2), ("  ".into(), 5));
        assert_eq!(visible(&r, 1, 1, 2), ("çã".into(), 4));
        assert_eq!(visible(&r, 2, 0, 9), (String::new(), 0));
        let big = Rope::from_str(&"0123456789".repeat(1_000_000));
        assert_eq!(visible(&big, 0, 5_000_003, 4), ("3456".into(), 10_000_000));
    }
}
