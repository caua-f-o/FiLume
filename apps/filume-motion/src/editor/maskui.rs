//! Máscara na prévia (aba Máscara do inspetor): contorno e alças para mover,
//! mudar o tamanho e girar a máscara, e editar os pontos da máscara livre.

use super::stage::put;
use super::{Editor, InspTab};
use egui::{Align2, Color32, CursorIcon, Painter, Pos2, Rect, Response, Stroke, Vec2};
use filume_core::vedit::compose::Geo;
use filume_core::vedit::mask::{Mask, MaskKind, MaskPt};
use filume_core::vedit::props::Prop;
use filume_ui::{theme, theme::font_semibold};

const HIT: f32 = 11.0;

#[derive(Clone, Copy, Debug)]
pub enum MDrag {
    /// Posição inicial da máscara e o ponto de partida (na camada).
    Move { id: u64, sx: f32, sy: f32, ox: f32, oy: f32 },
    Size { id: u64, w: bool, h: bool },
    Rotate { id: u64 },
    Point { id: u64, idx: usize },
}

impl MDrag {
    fn id(self) -> u64 {
        match self {
            MDrag::Move { id, .. } | MDrag::Size { id, .. } | MDrag::Rotate { id } | MDrag::Point { id, .. } => id,
        }
    }
}

/// Conversões entre a tela, a camada e a máscara para um quadro.
struct Frame {
    canvas: Rect,
    s: f32,
    g: Geo,
    lw: f32,
    lh: f32,
    m: Mask,
}

impl Frame {
    fn hx(&self) -> f32 {
        (self.m.w * self.lw / 2.0).abs().max(0.5)
    }
    fn hy(&self) -> f32 {
        (self.m.h * self.lh / 2.0).abs().max(0.5)
    }
    /// Camada → tela.
    fn l2s(&self, lx: f32, ly: f32) -> Pos2 {
        let (x, y) = self.g.to_out(lx, ly);
        Pos2::new(self.canvas.left() + x * self.s, self.canvas.top() + y * self.s)
    }
    /// Tela → camada.
    fn s2l(&self, p: Pos2) -> (f32, f32) {
        self.g.to_local((p.x - self.canvas.left()) / self.s, (p.y - self.canvas.top()) / self.s)
    }
    /// Máscara → tela.
    fn m2s(&self, x: f32, y: f32) -> Pos2 {
        let (sn, cs) = self.m.rotation.to_radians().sin_cos();
        let (cx, cy) = (self.m.x * self.lw, self.m.y * self.lh);
        self.l2s(cx + x * cs - y * sn, cy + x * sn + y * cs)
    }
    /// Tela → máscara.
    fn s2m(&self, p: Pos2) -> (f32, f32) {
        let (lx, ly) = self.s2l(p);
        let (sn, cs) = self.m.rotation.to_radians().sin_cos();
        let (dx, dy) = (lx - self.m.x * self.lw, ly - self.m.y * self.lh);
        (dx * cs + dy * sn, -dx * sn + dy * cs)
    }
    fn center(&self) -> Pos2 {
        self.m2s(0.0, 0.0)
    }
    /// Alça de girar (acima da máscara).
    fn rot_handle(&self) -> Pos2 {
        let c = self.center();
        let top = if self.m.kind == MaskKind::Split { self.m2s(0.0, -1.0) } else { self.m2s(0.0, -self.hy()) };
        let up = (top - c).normalized();
        let up = if up.is_finite() { up } else { Vec2::new(0.0, -1.0) };
        if self.m.kind == MaskKind::Split {
            c + up * 46.0
        } else {
            top + up * 24.0
        }
    }
    fn w_handle(&self) -> Option<Pos2> {
        self.m.kind.has_width().then(|| self.m2s(self.hx(), 0.0))
    }
    fn h_handle(&self) -> Option<Pos2> {
        self.m.kind.has_height().then(|| self.m2s(0.0, self.hy()))
    }
    fn corner_handle(&self) -> Option<Pos2> {
        (self.m.kind.has_width() && self.m.kind.has_height()).then(|| self.m2s(self.hx(), self.hy()))
    }
    /// Pontos da máscara livre, na tela.
    fn points(&self) -> Vec<Pos2> {
        if self.m.kind != MaskKind::Free {
            return Vec::new();
        }
        let (w, h) = (2.0 * self.hx(), 2.0 * self.hy());
        self.m.points.iter().map(|q| self.m2s(q.x * w, q.y * h)).collect()
    }
    /// Ponto da tela → coordenadas de ponto da máscara livre.
    fn to_pt(&self, p: Pos2) -> (f32, f32) {
        let (x, y) = self.s2m(p);
        ((x / (2.0 * self.hx())).clamp(-4.0, 4.0), (y / (2.0 * self.hy())).clamp(-4.0, 4.0))
    }
    fn inside(&self, p: Pos2) -> bool {
        let (x, y) = self.s2m(p);
        match self.m.kind {
            MaskKind::Split => p.distance(self.center()) < 28.0,
            MaskKind::Cinema => y.abs() <= self.hy(),
            _ => x.abs() <= self.hx() && y.abs() <= self.hy(),
        }
    }
}

/// Distância de `p` ao segmento `a`–`b`.
fn seg_dist(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let k = if ab.length_sq() > 0.0 { ((p - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
    p.distance(a + ab * k)
}

impl Editor {
    /// Edição da máscara na prévia. Devolve `true` quando está ativa (aí as
    /// alças do clipe somem e os cliques ficam com a máscara).
    pub(super) fn mask_stage(&mut self, painter: &Painter, resp: &Response, canvas: Rect, t: i64) -> bool {
        if self.insp_tab != InspTab::Mask {
            self.stage.mdrag = None;
            return false;
        }
        let Some(it) = self.single().filter(|i| i.is_visual() && i.start <= t && t < i.end() && i.mask.is_some()).map(|i| i.at(t).into_owned()) else {
            self.stage.mdrag = None;
            return false;
        };
        if self.project.is_locked(it.id) {
            return false;
        }
        let Some(g) = self.item_geo(&it) else { return false };
        let id = it.id;
        let ctx = painter.ctx().clone();
        let s = canvas.width() / self.project.canvas.width as f32;
        let mut f = Frame { canvas, s, g, lw: 2.0 * g.hw, lh: 2.0 * g.hh, m: it.mask.clone().unwrap() };
        let shift = ctx.input(|i| i.modifiers.shift);

        // ------------------------------------------------ começo do arraste
        let hover = ctx.input(|i| i.pointer.hover_pos());
        let hit_point = |f: &Frame, pos: Pos2| f.points().iter().position(|q| q.distance(pos) < HIT);
        let which = |f: &Frame, pos: Pos2| -> Option<MDrag> {
            if let Some(idx) = hit_point(f, pos) {
                return Some(MDrag::Point { id, idx });
            }
            if pos.distance(f.rot_handle()) < HIT {
                return Some(MDrag::Rotate { id });
            }
            if f.corner_handle().is_some_and(|c| c.distance(pos) < HIT) {
                return Some(MDrag::Size { id, w: true, h: true });
            }
            if f.w_handle().is_some_and(|c| c.distance(pos) < HIT) {
                return Some(MDrag::Size { id, w: true, h: false });
            }
            if f.h_handle().is_some_and(|c| c.distance(pos) < HIT) {
                return Some(MDrag::Size { id, w: false, h: true });
            }
            if f.inside(pos) {
                let (ox, oy) = f.s2l(pos);
                return Some(MDrag::Move { id, sx: f.m.x, sy: f.m.y, ox, oy });
            }
            None
        };
        if self.stage.mdrag.is_none() && resp.hovered() {
            if let Some(pos) = hover {
                match which(&f, pos) {
                    Some(MDrag::Point { .. }) | Some(MDrag::Size { .. }) => ctx.set_cursor_icon(CursorIcon::Crosshair),
                    Some(MDrag::Rotate { .. }) => ctx.set_cursor_icon(CursorIcon::Alias),
                    Some(MDrag::Move { .. }) => ctx.set_cursor_icon(CursorIcon::Move),
                    None => {}
                }
            }
        }
        if resp.drag_started() {
            let origin = ctx.input(|i| i.pointer.press_origin()).unwrap_or_default();
            self.pause();
            self.stage.mdrag = which(&f, origin);
        }

        // ------------------------------------------------ arrastando
        if self.stage.mdrag.is_some_and(|d| d.id() != id) {
            self.stage.mdrag = None;
        }
        let pointer = ctx.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()));
        if let (Some(d), Some(pos)) = (self.stage.mdrag, pointer) {
            if let Some(x) = self.project.item_mut(id) {
                match d {
                    MDrag::Move { sx, sy, ox, oy, .. } => {
                        let (lx, ly) = f.s2l(pos);
                        let mut nx = sx + (lx - ox) / f.lw;
                        let mut ny = sy + (ly - oy) / f.lh;
                        // encaixa no meio da camada
                        if (nx * f.lw * s).abs() < 6.0 {
                            nx = 0.0;
                        }
                        if (ny * f.lh * s).abs() < 6.0 {
                            ny = 0.0;
                        }
                        if f.m.kind != MaskKind::Cinema {
                            put(x, Prop::MaskX, t, nx);
                        }
                        put(x, Prop::MaskY, t, ny);
                        ctx.set_cursor_icon(CursorIcon::Move);
                    }
                    MDrag::Size { w, h, .. } => {
                        let (qx, qy) = f.s2m(pos);
                        let (mut nw, mut nh) = ((2.0 * qx.abs() / f.lw).max(0.01), (2.0 * qy.abs() / f.lh).max(0.01));
                        if w && h && shift {
                            // mantém a proporção
                            let k = (nw / f.m.w.max(0.01)).max(nh / f.m.h.max(0.01));
                            nw = f.m.w * k;
                            nh = f.m.h * k;
                        }
                        if w {
                            put(x, Prop::MaskW, t, nw);
                        }
                        if h {
                            put(x, Prop::MaskH, t, nh);
                        }
                        ctx.set_cursor_icon(CursorIcon::Crosshair);
                    }
                    MDrag::Rotate { .. } => {
                        let c = f.center();
                        let mut r = (pos - c).angle().to_degrees() + 90.0 - f.g.rot;
                        r = (r + 180.0).rem_euclid(360.0) - 180.0;
                        let step = if shift { 15.0 } else { 90.0 };
                        let near = (r / step).round() * step;
                        if shift || (r - near).abs() < 4.0 {
                            r = near;
                        }
                        if r <= -180.0 {
                            r += 360.0;
                        }
                        put(x, Prop::MaskRotation, t, r);
                        ctx.set_cursor_icon(CursorIcon::Alias);
                    }
                    MDrag::Point { idx, .. } => {
                        let (px, py) = f.to_pt(pos);
                        if let Some(q) = x.mask.as_mut().and_then(|m| m.points.get_mut(idx)) {
                            q.x = px;
                            q.y = py;
                        }
                        ctx.set_cursor_icon(CursorIcon::Crosshair);
                    }
                }
            }
        }
        if !ctx.input(|i| i.pointer.primary_down()) {
            self.stage.mdrag = None;
        }

        // ------------------------------------------------ pontos da máscara livre
        if f.m.kind == MaskKind::Free {
            if resp.double_clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let pts = f.points();
                    if let Some(idx) = hit_point(&f, pos) {
                        if let Some(q) = self.project.item_mut(id).and_then(|x| x.mask.as_mut()).and_then(|m| m.points.get_mut(idx)) {
                            q.smooth = !q.smooth;
                        }
                    } else if pts.len() >= 2 {
                        // põe o ponto no lado mais perto
                        let n = pts.len();
                        let best = (0..n).min_by(|&a, &b| seg_dist(pos, pts[a], pts[(a + 1) % n]).total_cmp(&seg_dist(pos, pts[b], pts[(b + 1) % n]))).unwrap_or(0);
                        let (px, py) = f.to_pt(pos);
                        if let Some(m) = self.project.item_mut(id).and_then(|x| x.mask.as_mut()) {
                            let smooth = m.points.get(best).is_some_and(|q| q.smooth);
                            m.points.insert(best + 1, MaskPt { x: px, y: py, smooth });
                        }
                    }
                }
            }
            if resp.secondary_clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    if let Some(idx) = hit_point(&f, pos) {
                        if let Some(m) = self.project.item_mut(id).and_then(|x| x.mask.as_mut()) {
                            if m.points.len() > 3 {
                                m.points.remove(idx);
                            } else {
                                self.notes.push((false, "A máscara livre precisa de pelo menos 3 pontos".into()));
                            }
                        }
                    }
                }
            }
        }

        // ------------------------------------------------ desenho (já com a mudança)
        if let Some(m) = self.project.item(id).map(|i| i.at(t).into_owned()).and_then(|i| i.mask) {
            f.m = m;
        }
        let p = theme::palette(&ctx);
        // contornos presos à prévia (a divisão e o cinema passam da borda)
        let lines = painter.with_clip_rect(canvas.intersect(painter.clip_rect()));
        let line = Stroke::new(1.6_f32, Color32::from_rgb(255, 214, 10));
        let shadow = Stroke::new(3.0_f32, Color32::from_black_alpha(110));
        // contorno da camada (fino), para saber onde a máscara vive
        let box_c = g.corners().map(|(x, y)| Pos2::new(canvas.left() + x * s, canvas.top() + y * s));
        painter.add(egui::Shape::closed_line(box_c.to_vec(), Stroke::new(1.0_f32, Color32::from_white_alpha(70))));
        let outline: Vec<Pos2> = f.m.outline(f.lw, f.lh).into_iter().map(|(x, y)| f.l2s(x, y)).collect();
        if f.m.kind == MaskKind::Split {
            if outline.len() == 2 {
                lines.line_segment([outline[0], outline[1]], shadow);
                lines.line_segment([outline[0], outline[1]], line);
                // seta mostrando o lado visível
                let c = f.center();
                let vis = f.m2s(0.0, if f.m.invert { 30.0 / s } else { -30.0 / s });
                painter.arrow(c, (vis - c).normalized() * 22.0, line);
            }
        } else if outline.len() > 2 {
            lines.add(egui::Shape::closed_line(outline.clone(), shadow));
            lines.add(egui::Shape::closed_line(outline, line));
        }
        // suavizar: segundo contorno tracejado mostrando onde a borda some
        if f.m.feather > 0.01 && !matches!(f.m.kind, MaskKind::Split | MaskKind::Free) {
            let extra = f.m.feather * 0.2 * f.lw.min(f.lh) / 2.0;
            let mut grown = f.m.clone();
            grown.w = (f.m.w * f.lw + 2.0 * extra) / f.lw;
            grown.h = (f.m.h * f.lh + 2.0 * extra) / f.lh;
            let pts: Vec<Pos2> = grown.outline(f.lw, f.lh).into_iter().map(|(x, y)| f.l2s(x, y)).collect();
            if pts.len() > 2 {
                let mut closed = pts.clone();
                closed.push(pts[0]);
                lines.extend(egui::Shape::dashed_line(&closed, Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 214, 10, 150)), 5.0, 4.0));
            }
        }
        let handle = |pos: Pos2, filled: bool| {
            painter.circle(pos, 6.0, if filled { Color32::WHITE } else { p.primary }, Stroke::new(1.5_f32, p.primary));
        };
        // centro (mover)
        let c = f.center();
        painter.circle_stroke(c, 7.0, Stroke::new(1.5_f32, Color32::WHITE));
        painter.line_segment([c - Vec2::new(4.0, 0.0), c + Vec2::new(4.0, 0.0)], Stroke::new(1.5_f32, Color32::WHITE));
        painter.line_segment([c - Vec2::new(0.0, 4.0), c + Vec2::new(0.0, 4.0)], Stroke::new(1.5_f32, Color32::WHITE));
        for h in [f.w_handle(), f.h_handle(), f.corner_handle()].into_iter().flatten() {
            handle(h, true);
        }
        let rh = f.rot_handle();
        let base = if f.m.kind == MaskKind::Split { c } else { f.m2s(0.0, -f.hy()) };
        painter.line_segment([base, rh], Stroke::new(1.0_f32, Color32::from_white_alpha(160)));
        painter.circle(rh, 7.0, Color32::WHITE, Stroke::new(1.5_f32, p.primary));
        painter.text(rh, Align2::CENTER_CENTER, filume_ui::icons::ARROW_CLOCKWISE, theme::font(10.0), p.primary);
        // pontos: quadrado = canto, círculo = curva
        for (q, mp) in f.points().into_iter().zip(f.m.points.iter()) {
            if mp.smooth {
                handle(q, false);
            } else {
                let r = Rect::from_center_size(q, Vec2::splat(10.0));
                painter.rect(r, egui::CornerRadius::ZERO, p.primary, Stroke::new(1.5_f32, Color32::WHITE), egui::StrokeKind::Middle);
            }
        }
        let hint = if f.m.kind == MaskKind::Free {
            "Máscara: arraste os pontos · clique duplo põe ponto / troca curva e canto · botão direito tira"
        } else {
            "Máscara: arraste para mover · alças mudam o tamanho e giram (Shift: proporção e passos de 15°)"
        };
        let pos = canvas.center_top() + Vec2::new(0.0, 12.0);
        let gal = painter.layout_no_wrap(hint.to_string(), font_semibold(12.0), Color32::WHITE);
        let bg = Rect::from_center_size(pos + Vec2::new(0.0, gal.size().y / 2.0), gal.size() + Vec2::new(16.0, 8.0));
        painter.rect_filled(bg, egui::CornerRadius::same(8), Color32::from_black_alpha(150));
        painter.galley(bg.center() - gal.size() / 2.0, gal, Color32::WHITE);
        true
    }
}
