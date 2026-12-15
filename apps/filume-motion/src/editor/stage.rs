//! Palco: a prévia do quadro, com alças para mover, escalar e girar o item
//! selecionado, e a barra de reprodução logo abaixo.

use super::actions::Action;
use super::{fmt_time, Editor};
use egui::{Align, Align2, Color32, CornerRadius, CursorIcon, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::vedit::compose::{geometry, visible_at, Geo};
use filume_core::vedit::project::ASPECTS;
use filume_core::vedit::props::Prop;
use filume_core::vedit::{Item, ItemKind, Transform};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};

const BAR_H: f32 = 52.0;
const HANDLE_R: f32 = 6.5;
/// Maior lado da prévia (px), para ela não pesar.
const PREVIEW_MAX: f32 = 1600.0;

enum SDrag {
    Move { id: u64, start: Transform, origin: Pos2 },
    Scale { id: u64, start: f32, d0: f32, center: Pos2 },
    Rotate { id: u64, start: f32, a0: f32, center: Pos2 },
}

/// Guias de composição (como as do CapCut/Premiere).
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layout2 {
    #[default]
    None,
    /// Regra dos terços.
    Thirds,
    /// Margens de segurança de ação (90%) e de título (80%).
    Safe,
    /// Onde os botões e legendas de Reels/TikTok/Shorts cobrem o vídeo.
    Social,
}

const GUIDES_KEY: &str = "motion.palco.guias";

impl Layout2 {
    const ALL: [(Layout2, &'static str, &'static str); 4] = [
        (Layout2::None, "Sem guias", ""),
        (Layout2::Thirds, "Regra dos terços", "Linhas que dividem o quadro em 3×3"),
        (Layout2::Safe, "Margens de segurança", "Ação (90%) e títulos (80%)"),
        (Layout2::Social, "Reels, TikTok e Shorts", "Áreas cobertas pelos botões e legendas do app"),
    ];
    pub fn load() -> Layout2 {
        match filume_core::settings::get(GUIDES_KEY).as_deref() {
            Some("tercos") => Layout2::Thirds,
            Some("seguranca") => Layout2::Safe,
            Some("social") => Layout2::Social,
            _ => Layout2::None,
        }
    }
    fn save(self) {
        let v = match self {
            Layout2::None => "",
            Layout2::Thirds => "tercos",
            Layout2::Safe => "seguranca",
            Layout2::Social => "social",
        };
        let _ = filume_core::settings::set(GUIDES_KEY, v);
    }
}

/// Desenha as guias de composição sobre o quadro.
fn paint_layout(painter: &egui::Painter, c: Rect, g: Layout2) {
    let line = Stroke::new(1.0_f32, Color32::from_white_alpha(140));
    let shadow = Stroke::new(1.0_f32, Color32::from_black_alpha(90));
    let vline = |x: f32| {
        painter.line_segment([Pos2::new(x + 1.0, c.top()), Pos2::new(x + 1.0, c.bottom())], shadow);
        painter.line_segment([Pos2::new(x, c.top()), Pos2::new(x, c.bottom())], line);
    };
    let hline = |y: f32| {
        painter.line_segment([Pos2::new(c.left(), y + 1.0), Pos2::new(c.right(), y + 1.0)], shadow);
        painter.line_segment([Pos2::new(c.left(), y), Pos2::new(c.right(), y)], line);
    };
    match g {
        Layout2::None => {}
        Layout2::Thirds => {
            for k in [1.0 / 3.0, 2.0 / 3.0] {
                vline(c.left() + c.width() * k);
                hline(c.top() + c.height() * k);
            }
        }
        Layout2::Safe => {
            for (k, a) in [(0.9, 150u8), (0.8, 110)] {
                let r = Rect::from_center_size(c.center(), c.size() * k);
                painter.rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.0_f32, Color32::from_white_alpha(a)), StrokeKind::Middle);
            }
            let m = 8.0;
            painter.line_segment([c.center() - Vec2::new(m, 0.0), c.center() + Vec2::new(m, 0.0)], line);
            painter.line_segment([c.center() - Vec2::new(0.0, m), c.center() + Vec2::new(0.0, m)], line);
        }
        Layout2::Social => {
            // proporções medidas sobre 1080×1920; em outras proporções é só uma referência
            let (w, h) = (c.width(), c.height());
            let shade = Color32::from_black_alpha(95);
            let top = Rect::from_min_size(c.min, Vec2::new(w, h * 0.08));
            let bottom = Rect::from_min_max(Pos2::new(c.left(), c.bottom() - h * 0.2), c.max);
            let side = Rect::from_min_max(Pos2::new(c.right() - w * 0.15, c.top() + h * 0.42), Pos2::new(c.right(), bottom.top()));
            for r in [top, bottom, side] {
                painter.rect_filled(r, CornerRadius::ZERO, shade);
            }
            let safe = Rect::from_min_max(Pos2::new(c.left() + w * 0.05, top.bottom()), Pos2::new(side.left(), bottom.top()));
            painter.rect_stroke(safe, CornerRadius::same(4), Stroke::new(1.0_f32, Color32::from_white_alpha(170)), StrokeKind::Middle);
            let f = egui::FontId::proportional(10.5);
            painter.text(bottom.center(), Align2::CENTER_CENTER, "legenda e nome do perfil", f.clone(), Color32::from_white_alpha(170));
            painter.text(side.center(), Align2::CENTER_CENTER, "botões", f, Color32::from_white_alpha(170));
        }
    }
}

#[derive(Default)]
pub struct State {
    drag: Option<SDrag>,
    /// Tamanho da prévia a pedir (px).
    pub want: Option<(u32, u32)>,
    guides: (bool, bool),
    /// Guias de composição sobre a prévia.
    pub layout: Layout2,
    /// Conta-gotas da cor do fundo verde, para o item.
    pub eyedrop: Option<u64>,
    /// Arraste de uma alça da máscara.
    pub mdrag: Option<super::maskui::MDrag>,
}

/// Proporção atual como texto ("16:9") ou o tamanho.
pub fn aspect_label(w: u32, h: u32) -> String {
    for (aw, ah, name) in ASPECTS {
        if (w as f64 / h as f64 - aw as f64 / ah as f64).abs() < 0.01 {
            return name.to_string();
        }
    }
    format!("{w}×{h}")
}

impl State {
    pub fn new() -> State {
        State { layout: Layout2::load(), ..Default::default() }
    }
}

/// Grava uma propriedade mexida no palco: com keyframes, vira chave no
/// cursor `t`; sem, muda o valor fixo (sem o limite do registro, como antes).
pub(super) fn put(it: &mut Item, prop: Prop, t: i64, v: f32) {
    if it.is_animated(prop) {
        let rel = (t - it.start).clamp(0, it.duration());
        it.set_value(prop, rel, v);
        return;
    }
    match prop {
        Prop::X => it.tf.x = v,
        Prop::Y => it.tf.y = v,
        Prop::Scale => it.tf.scale = v,
        Prop::Rotation => it.tf.rotation = v,
        _ => prop.set(it, v),
    }
}

impl Editor {
    /// Geometria (px da saída) do item, se ele for visível em `t`.
    pub(super) fn item_geo(&mut self, it: &Item) -> Option<Geo> {
        let (w, h) = (self.project.canvas.width as f32, self.project.canvas.height as f32);
        if it.is_generated() {
            let s = self.text_size(it)?;
            geometry(&self.project, it, w, h, Some(s))
        } else {
            geometry(&self.project, it, w, h, None)
        }
    }

    /// Cor da tela (sem o fundo verde do item já aplicado) no ponto (px do projeto).
    fn sample_color(&self, id: u64, x: f32, y: f32) -> Option<[u8; 3]> {
        let mut p = self.project.clone();
        p.item_mut(id)?.chroma = None;
        let (cw, ch) = (p.canvas.width as f32, p.canvas.height as f32);
        let k = (640.0 / cw.max(ch)).min(1.0);
        let (w, h) = (((cw * k) as u32).max(2), ((ch * k) as u32).max(2));
        let mut src = filume_core::vedit::compose::Sources::new(false);
        let f = filume_core::vedit::compose::compose(&p, self.playhead, w, h, &mut src);
        let (px, py) = ((x * k) as i64, (y * k) as i64);
        // média 3×3 (tira o ruído)
        let mut acc = [0u32; 3];
        let mut n = 0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (xx, yy) = (px + dx, py + dy);
                if xx >= 0 && yy >= 0 && xx < w as i64 && yy < h as i64 {
                    let i = ((yy as u32 * w + xx as u32) * 4) as usize;
                    for c in 0..3 {
                        acc[c] += f.px[i + c] as u32;
                    }
                    n += 1;
                }
            }
        }
        (n > 0).then(|| acc.map(|v| (v / n) as u8))
    }

    pub(super) fn stage(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let ctx = ui.ctx().clone();
        let outer = ui.max_rect();
        ui.painter().rect_filled(outer, CornerRadius::same(20), Color32::from_gray(14));
        let view = Rect::from_min_max(outer.min + Vec2::new(16.0, 16.0), Pos2::new(outer.right() - 16.0, outer.bottom() - BAR_H - 4.0));
        let (cw, ch) = (self.project.canvas.width as f32, self.project.canvas.height as f32);
        let k = (view.width() / cw).min(view.height() / ch).max(0.01);
        let canvas = Rect::from_center_size(view.center(), Vec2::new(cw * k, ch * k));

        // tamanho da prévia: o da tela (em pixels físicos), sem passar do projeto
        let ppp = ctx.pixels_per_point();
        let mut pw = (canvas.width() * ppp).min(cw).min(PREVIEW_MAX);
        let mut ph = pw * ch / cw;
        if ph > PREVIEW_MAX {
            ph = PREVIEW_MAX;
            pw = ph * cw / ch;
        }
        self.stage.want = Some(((pw as u32 / 2 * 2).max(2), (ph as u32 / 2 * 2).max(2)));

        let painter = ui.painter_at(outer);
        match &self.preview {
            Some(t) => {
                painter.image(t.id(), canvas, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                painter.rect_filled(canvas, CornerRadius::ZERO, Color32::BLACK);
            }
        }
        if self.project.is_empty() {
            painter.text(canvas.center() - Vec2::new(0.0, 12.0), Align2::CENTER_CENTER, icons::MOVIE, font(40.0), Color32::from_gray(90));
            painter.text(
                canvas.center() + Vec2::new(0.0, 22.0),
                Align2::CENTER_CENTER,
                "Importe mídia à esquerda e arraste para a linha do tempo",
                font(13.5),
                Color32::from_gray(150),
            );
        }

        // ---------------------------------------------------- alças
        let s = canvas.width() / cw;
        let to_screen = |x: f32, y: f32| Pos2::new(canvas.left() + x * s, canvas.top() + y * s);
        let t = self.playhead;
        // com keyframes, o item como aparece neste instante
        let resp = ui.interact(canvas.expand(40.0).intersect(outer), ui.id().with("stage"), Sense::click_and_drag());
        // aba Máscara: as alças são as da máscara
        let mask_mode = !self.stage.eyedrop.is_some() && self.mask_stage(&ui.painter_at(canvas.expand(40.0).intersect(outer)), &resp, canvas, t);
        // a camada de ajuste não tem caixa própria para mover
        let sel_item = if mask_mode { None } else { self.single().filter(|i| i.is_visual() && !i.is_adjust() && i.start <= t && t < i.end()).map(|i| i.at(t).into_owned()) };
        let sel_geo = sel_item.as_ref().and_then(|i| self.item_geo(i));
        let handles = sel_geo.map(|g| {
            let c = g.corners().map(|(x, y)| to_screen(x, y));
            let center = to_screen(g.cx, g.cy);
            let top_mid = Pos2::new((c[0].x + c[1].x) / 2.0, (c[0].y + c[1].y) / 2.0);
            let up = (top_mid - center).normalized();
            let up = if up.is_finite() { up } else { Vec2::new(0.0, -1.0) };
            let rot = top_mid + up * 26.0;
            (c, center, top_mid, rot)
        });

        // qual item está no ponto (de cima para baixo)
        let pick = |ed: &mut Editor, pos: Pos2| -> Option<u64> {
            let x = (pos.x - canvas.left()) / s;
            let y = (pos.y - canvas.top()) / s;
            let items: Vec<Item> = visible_at(&ed.project, t).into_iter().map(|i| i.at(t).into_owned()).collect();
            for it in items.iter().rev() {
                if ed.project.is_locked(it.id) || it.is_adjust() {
                    continue;
                }
                if let Some(g) = ed.item_geo(it) {
                    if g.contains(x, y) {
                        return Some(it.id);
                    }
                }
            }
            None
        };

        if let (Some(h), Some(pos)) = (handles, ctx.input(|i| i.pointer.hover_pos())) {
            if self.stage.drag.is_none() && resp.hovered() {
                if pos.distance(h.3) < 12.0 {
                    ctx.set_cursor_icon(CursorIcon::Alias);
                } else if h.0.iter().any(|c| pos.distance(*c) < 12.0) {
                    ctx.set_cursor_icon(CursorIcon::ResizeNwSe);
                } else if sel_geo.is_some_and(|g| g.contains((pos.x - canvas.left()) / s, (pos.y - canvas.top()) / s)) {
                    ctx.set_cursor_icon(CursorIcon::Move);
                }
            }
        }

        // conta-gotas: o clique escolhe a cor do fundo verde
        let eyedropping = self.stage.eyedrop.is_some();
        if let Some(eid) = self.stage.eyedrop {
            if resp.hovered() {
                ctx.set_cursor_icon(CursorIcon::Crosshair);
            }
            painter.text(canvas.center_top() + Vec2::new(0.0, 14.0), Align2::CENTER_TOP, "Clique na cor que deve ficar transparente (Esc cancela)", font_semibold(13.0), Color32::WHITE);
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.stage.eyedrop = None;
            }
            if resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let (x, y) = ((pos.x - canvas.left()) / s, (pos.y - canvas.top()) / s);
                    if let Some(c) = self.sample_color(eid, x, y) {
                        if let Some(it) = self.project.item_mut(eid) {
                            let mut k = it.chroma.unwrap_or_default();
                            k.color = c;
                            it.chroma = Some(k);
                        }
                    }
                }
                self.stage.eyedrop = None;
            }
        }
        if eyedropping || mask_mode {
            // nada de mover/selecionar enquanto escolhe a cor ou mexe na máscara
        } else if resp.drag_started() {
            let origin = ctx.input(|i| i.pointer.press_origin()).unwrap_or_default();
            self.pause();
            let mut started = false;
            if let (Some(h), Some(it)) = (handles, sel_item.as_ref()) {
                if origin.distance(h.3) < 12.0 {
                    let a0 = (origin - h.1).angle().to_degrees();
                    self.stage.drag = Some(SDrag::Rotate { id: it.id, start: it.tf.rotation, a0, center: h.1 });
                    started = true;
                } else if h.0.iter().any(|c| origin.distance(*c) < 12.0) {
                    let d0 = origin.distance(h.1).max(1.0);
                    self.stage.drag = Some(SDrag::Scale { id: it.id, start: it.tf.scale, d0, center: h.1 });
                    started = true;
                } else if sel_geo.is_some_and(|g| g.contains((origin.x - canvas.left()) / s, (origin.y - canvas.top()) / s)) {
                    self.stage.drag = Some(SDrag::Move { id: it.id, start: it.tf, origin });
                    started = true;
                }
            }
            if !started {
                if let Some(id) = pick(self, origin) {
                    self.select(id, false);
                    if let Some(it) = self.project.item(id) {
                        self.stage.drag = Some(SDrag::Move { id, start: it.at(t).tf, origin });
                    }
                }
            }
        }
        if resp.clicked() && !eyedropping && !mask_mode {
            if let Some(pos) = resp.interact_pointer_pos() {
                let keep = handles.is_some_and(|h| pos.distance(h.3) < 12.0 || h.0.iter().any(|c| pos.distance(*c) < 12.0));
                if !keep {
                    match pick(self, pos) {
                        Some(id) => self.select(id, false),
                        None => self.sel.clear(),
                    }
                }
            }
        }
        if resp.double_clicked() {
            if let Some(it) = self.single() {
                if matches!(it.kind, ItemKind::Text { .. }) {
                    self.focus_text = true;
                }
            }
        }

        self.stage.guides = (false, false);
        let pointer = ctx.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()));
        let shift = ctx.input(|i| i.modifiers.shift);
        if let (Some(d), Some(pos)) = (&self.stage.drag, pointer) {
            match *d {
                SDrag::Move { id, start, origin } => {
                    let mut x = start.x + (pos.x - origin.x) / canvas.width();
                    let mut y = start.y + (pos.y - origin.y) / canvas.height();
                    // guias do centro
                    if (x * canvas.width()).abs() < 7.0 {
                        x = 0.0;
                        self.stage.guides.0 = true;
                    }
                    if (y * canvas.height()).abs() < 7.0 {
                        y = 0.0;
                        self.stage.guides.1 = true;
                    }
                    if let Some(it) = self.project.item_mut(id) {
                        put(it, Prop::X, t, x);
                        put(it, Prop::Y, t, y);
                    }
                    ctx.set_cursor_icon(CursorIcon::Move);
                }
                SDrag::Scale { id, start, d0, center } => {
                    let mut sc = (start * pos.distance(center) / d0).clamp(0.05, 20.0);
                    if (sc - 1.0).abs() < 0.03 {
                        sc = 1.0;
                    }
                    if let Some(it) = self.project.item_mut(id) {
                        put(it, Prop::Scale, t, sc);
                    }
                    ctx.set_cursor_icon(CursorIcon::ResizeNwSe);
                }
                SDrag::Rotate { id, start, a0, center } => {
                    let a = (pos - center).angle().to_degrees();
                    let mut r = start + (a - a0);
                    r = (r + 180.0).rem_euclid(360.0) - 180.0;
                    let step = if shift { 15.0 } else { 90.0 };
                    let near = (r / step).round() * step;
                    if shift || (r - near).abs() < 4.0 {
                        r = near;
                    }
                    if r <= -180.0 {
                        r += 360.0;
                    }
                    if let Some(it) = self.project.item_mut(id) {
                        put(it, Prop::Rotation, t, r);
                    }
                    ctx.set_cursor_icon(CursorIcon::Alias);
                }
            }
        }
        if !ctx.input(|i| i.pointer.primary_down()) {
            self.stage.drag = None;
        }

        // desenha guias e alças (a geometria já com a mudança deste quadro)
        let canvas_painter = ui.painter_at(canvas.expand(40.0).intersect(outer));
        paint_layout(&ui.painter_at(canvas), canvas, self.stage.layout);
        if self.stage.guides.0 {
            canvas_painter.line_segment([Pos2::new(canvas.center().x, canvas.top()), Pos2::new(canvas.center().x, canvas.bottom())], Stroke::new(1.0_f32, p.warning));
        }
        if self.stage.guides.1 {
            canvas_painter.line_segment([Pos2::new(canvas.left(), canvas.center().y), Pos2::new(canvas.right(), canvas.center().y)], Stroke::new(1.0_f32, p.warning));
        }
        let cur = if mask_mode { None } else { self.single().filter(|i| i.is_visual() && !i.is_adjust() && i.start <= t && t < i.end()).map(|i| i.at(t).into_owned()) };
        if mask_mode {
            // a máscara já se desenhou
        } else if let Some(g) = cur.as_ref().and_then(|i| self.item_geo(i)) {
            let c = g.corners().map(|(x, y)| to_screen(x, y));
            let center = to_screen(g.cx, g.cy);
            let outline = Stroke::new(1.5_f32, p.primary);
            canvas_painter.add(egui::Shape::closed_line(c.to_vec(), outline));
            let top_mid = Pos2::new((c[0].x + c[1].x) / 2.0, (c[0].y + c[1].y) / 2.0);
            let up = (top_mid - center).normalized();
            let up = if up.is_finite() { up } else { Vec2::new(0.0, -1.0) };
            let rot = top_mid + up * 26.0;
            canvas_painter.line_segment([top_mid, rot], outline);
            canvas_painter.circle(rot, HANDLE_R + 1.0, Color32::WHITE, outline);
            canvas_painter.text(rot, Align2::CENTER_CENTER, icons::ARROW_CLOCKWISE, font(10.0), p.primary);
            for q in c {
                canvas_painter.circle(q, HANDLE_R, Color32::WHITE, outline);
            }
        } else {
            // outros selecionados (vários): só o contorno
            let ids = self.sel.clone();
            for id in ids {
                let Some(it) = self.project.item(id).map(|i| i.at(t).into_owned()) else { continue };
                if !(it.is_visual() && !it.is_adjust() && it.start <= t && t < it.end()) {
                    continue;
                }
                if let Some(g) = self.item_geo(&it) {
                    let c = g.corners().map(|(x, y)| to_screen(x, y));
                    canvas_painter.add(egui::Shape::closed_line(c.to_vec(), Stroke::new(1.0_f32, p.primary)));
                }
            }
        }

        // ---------------------------------------------------- barra
        let bar = Rect::from_min_max(Pos2::new(outer.left() + 12.0, outer.bottom() - BAR_H), Pos2::new(outer.right() - 12.0, outer.bottom() - 6.0));
        let mut bu = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(Layout::left_to_right(Align::Center)));
        self.play_bar(&mut bu, &p);
    }

    fn play_bar(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let white = Color32::from_gray(235);
        ui.spacing_mut().item_spacing.x = 4.0;
        if widgets::icon_button_sized(ui, icons::SKIP_BACK, &self.keys.tip("Início", Action::GoStart), 36.0, Some(white)).clicked() {
            self.seek(0);
        }
        let playing = self.playing();
        let (r, resp) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::click());
        let hov = resp.hovered();
        ui.painter().circle_filled(r.center(), 20.0, if hov { theme::mix(p.primary, Color32::WHITE, 0.12) } else { p.primary });
        ui.painter().text(r.center(), Align2::CENTER_CENTER, if playing { icons::PAUSE } else { icons::PLAY }, font(19.0), p.on_primary);
        if resp.on_hover_text(self.keys.tip(if playing { "Pausar" } else { "Reproduzir" }, Action::TogglePlay)).on_hover_cursor(CursorIcon::PointingHand).clicked() {
            self.toggle_play();
        }
        if widgets::icon_button_sized(ui, icons::SKIP_FORWARD, &self.keys.tip("Fim", Action::GoEnd), 36.0, Some(white)).clicked() {
            let d = self.duration();
            self.pause();
            self.seek(d);
        }
        ui.add_space(8.0);
        ui.label(RichText::new(fmt_time(self.playhead)).font(font_semibold(13.5)).color(white));
        ui.label(RichText::new(format!("/ {}", fmt_time(self.duration()))).font(font(13.5)).color(Color32::from_gray(150)));
        if let Some(pb) = &self.playback {
            if pb.has_device() {
                ui.add_space(8.0);
                vu_meter(ui, pb.levels(), self.playing());
            }
            if !pb.has_device() {
                ui.add_space(6.0);
                ui.label(RichText::new(icons::VOLUME_OFF).font(font(15.0)).color(Color32::from_gray(150)))
                    .on_hover_text("Nenhuma saída de som encontrada: a prévia toca sem áudio (a exportação inclui o som normalmente).");
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (cw, chh) = (self.project.canvas.width, self.project.canvas.height);
            let label = aspect_label(cw, chh);
            let b = widgets::button_sized(ui, BtnKind::Tonal, Some(icons::ASPECT_RATIO), &label, 32.0, true).on_hover_text("Proporção do vídeo");
            egui::Popup::menu(&b).show(|ui| {
                ui.set_min_width(220.0);
                for (w, h, name) in ASPECTS {
                    let desc = match name {
                        "16:9" => "Paisagem (YouTube, TV)",
                        "9:16" => "Vertical (Reels, Shorts, TikTok)",
                        "1:1" => "Quadrado",
                        "4:5" => "Retrato (feed)",
                        "4:3" => "Clássico",
                        "2:3" => "Retrato alto",
                        _ => "Cinema",
                    };
                    let on = (cw as f64 / chh as f64 - w as f64 / h as f64).abs() < 0.01;
                    let txt = format!("{}  {name}   ·   {desc}", if on { icons::CHECK } else { "   " });
                    if ui.add(egui::Button::new(RichText::new(txt).font(font(13.0))).frame(false).min_size(Vec2::new(240.0, 30.0))).clicked() {
                        self.set_aspect(w, h);
                        ui.close();
                    }
                }
            });
            self.perf_menu(ui, p, white);
            let on = self.stage.layout != Layout2::None;
            let gb = widgets::icon_button_sized(ui, icons::LAYOUT_GRID, "Guias de composição", 34.0, Some(if on { p.primary } else { white }));
            egui::Popup::menu(&gb).show(|ui| {
                ui.set_min_width(260.0);
                for (g, name, desc) in Layout2::ALL {
                    let mark = if self.stage.layout == g { icons::CHECK } else { "   " };
                    let mut job = RichText::new(format!("{mark}  {name}")).font(font(13.0));
                    if !desc.is_empty() {
                        job = RichText::new(format!("{mark}  {name}\n      {desc}")).font(font(12.5));
                    }
                    if ui.add(egui::Button::new(job).frame(false).min_size(Vec2::new(260.0, 30.0))).clicked() {
                        self.stage.layout = g;
                        g.save();
                        ui.close();
                    }
                }
            });
        });
    }

    /// Desempenho: placa de vídeo, proxies e cache.
    fn perf_menu(&mut self, ui: &mut egui::Ui, p: &theme::Palette, white: Color32) {
        use filume_core::vedit::{gpu, proxy};
        let (busy, cur) = proxy::busy();
        let col = if busy > 0 { p.primary } else { white };
        let b = widgets::icon_button_sized(ui, icons::GAUGE, "Desempenho (placa de vídeo, proxies)", 34.0, Some(col));
        if busy > 0 {
            // anel de progresso do proxy sendo gerado
            let c = b.rect.center();
            let k = cur.unwrap_or(0.0).clamp(0.0, 1.0);
            let pts: Vec<Pos2> = (0..=40)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + k * std::f32::consts::TAU * i as f32 / 40.0;
                    c + Vec2::new(a.cos(), a.sin()) * 15.0
                })
                .collect();
            ui.painter().add(egui::Shape::line(pts, Stroke::new(2.0_f32, p.primary)));
        }
        egui::Popup::menu(&b).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_min_width(330.0);
            ui.set_max_width(330.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            let title = |ui: &mut egui::Ui, t: &str| {
                ui.label(RichText::new(t).font(font_semibold(13.5)));
            };
            let note = |ui: &mut egui::Ui, t: String| {
                // o menu justifica o texto quebrado: aqui fica alinhado à esquerda
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.add(egui::Label::new(RichText::new(t).font(font(12.0)).color(p.text_muted)).wrap());
                });
            };
            title(ui, "Placa de vídeo");
            let mut on = gpu::is_enabled();
            if switch_row(ui, "Desenhar a prévia e a exportação na placa de vídeo", &mut on) {
                gpu::set_enabled(on);
                let _ = filume_core::settings::set_bool("motion.gpu", on);
                self.preview_key = None;
            }
            note(ui, gpu::status());
            note(ui, "Se a placa falhar, o FiMotion volta sozinho ao processador.".into());
            ui.separator();
            title(ui, "Proxies");
            let mut pon = proxy::enabled();
            if switch_row(ui, "Cópias leves de vídeos 4K e H.265 para a prévia", &mut pon) {
                proxy::set_enabled(pon);
                let _ = filume_core::settings::set_bool("motion.proxies", pon);
                self.preview_key = None;
            }
            let mut lines = Vec::new();
            for a in &self.project.assets {
                if a.kind != filume_core::vedit::AssetKind::Video {
                    continue;
                }
                let name = a.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let st = match proxy::state(&a.path) {
                    Some(proxy::State::Ready(_)) => "proxy pronto".to_string(),
                    Some(proxy::State::Making(k)) => format!("gerando proxy… {:.0}%", k * 100.0),
                    Some(proxy::State::Queued) => "na fila".to_string(),
                    Some(proxy::State::Failed(e)) if e != "cancelado" => format!("falhou: {e}"),
                    Some(proxy::State::NotNeeded) => "leve, usa o original".to_string(),
                    _ => continue,
                };
                lines.push(format!("{name}: {st}"));
            }
            if lines.is_empty() {
                note(ui, "A prévia usa a cópia leve quando ela fica pronta; a exportação sempre usa o arquivo original.".into());
            } else {
                for l in lines.iter().take(8) {
                    note(ui, l.clone());
                }
                if lines.len() > 8 {
                    note(ui, format!("e mais {}", lines.len() - 8));
                }
            }
            ui.separator();
            title(ui, "Cache");
            let size = proxy::cache_size();
            note(ui, format!("Proxies, miniaturas e formas de onda: {}", super::export::fmt_size(size)));
            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::TRASH), "Limpar o cache", 30.0, size > 0).clicked() {
                proxy::clear_cache();
                self.strips = Default::default();
                self.preview_key = None;
            }
        });
    }

    /// Muda a proporção mantendo o lado menor do projeto.
    pub(super) fn set_aspect(&mut self, w: u32, h: u32) {
        let c = &self.project.canvas;
        let short = c.width.min(c.height).max(240) as f64;
        let (nw, nh) = if w >= h { (short * w as f64 / h as f64, short) } else { (short, short * h as f64 / w as f64) };
        let (nw, nh) = (filume_core::vedit::project::even(nw.round() as u32), filume_core::vedit::project::even(nh.round() as u32));
        self.project.canvas.width = nw.min(7680);
        self.project.canvas.height = nh.min(7680);
        // escolhida à mão: o próximo vídeo importado não muda mais
        self.project.canvas_fixed = true;
        self.preview_key = None;
    }
}

/// Linha com texto à esquerda e interruptor à direita. Devolve se mudou.
/// Medidor de volume (esquerda/direita): barra = média, traço = pico, com
/// queda suave; vermelho perto de estourar (0 dBFS).
fn vu_meter(ui: &mut egui::Ui, lv: [f32; 4], playing: bool) {
    let id = egui::Id::new("ed-vu");
    let now = ui.input(|i| i.time);
    let (mut shown, last): ([f32; 4], f64) = ui.data(|d| d.get_temp(id)).unwrap_or(([0.0; 4], now));
    let dt = (now - last).clamp(0.0, 0.5) as f32;
    let db = |x: f32| if x <= 1e-5 { -60.0 } else { (20.0 * x.log10()).max(-60.0) };
    for i in 0..4 {
        let v = if playing { db(lv[i]) } else { -60.0 };
        // sobe na hora, desce a ~25 dB/s
        shown[i] = if v > shown[i] || shown[i] == 0.0 { v } else { (shown[i] - 25.0 * dt).max(v) };
    }
    ui.data_mut(|d| d.insert_temp(id, (shown, now)));
    let (r, resp) = ui.allocate_exact_size(Vec2::new(86.0, 14.0), Sense::hover());
    let painter = ui.painter_at(r);
    let frac = |d: f32| ((d + 60.0) / 60.0).clamp(0.0, 1.0);
    for ch in 0..2 {
        let y = r.top() + 2.0 + ch as f32 * 6.0;
        let lane = Rect::from_min_size(Pos2::new(r.left(), y), Vec2::new(r.width(), 4.0));
        painter.rect_filled(lane, CornerRadius::same(2), Color32::from_gray(60));
        let rms = shown[2 + ch];
        let peak = shown[ch];
        let col = if peak > -1.0 {
            Color32::from_rgb(235, 70, 60)
        } else if peak > -9.0 {
            Color32::from_rgb(235, 200, 60)
        } else {
            Color32::from_rgb(80, 200, 110)
        };
        let w = lane.width() * frac(rms);
        if w > 0.5 {
            painter.rect_filled(Rect::from_min_size(lane.min, Vec2::new(w, 4.0)), CornerRadius::same(2), col);
        }
        if peak > -59.0 {
            let x = lane.left() + lane.width() * frac(peak);
            painter.line_segment([Pos2::new(x, lane.top()), Pos2::new(x, lane.bottom())], Stroke::new(1.5_f32, col));
        }
    }
    resp.on_hover_text(format!(
        "Volume na saída: pico {:.0} / {:.0} dBFS (esquerda / direita). Vermelho = perto de estourar.",
        shown[0], shown[1]
    ));
    if playing {
        ui.ctx().request_repaint();
    }
}

fn switch_row(ui: &mut egui::Ui, text: &str, on: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.add_sized(Vec2::new(ui.available_width() - 60.0, 32.0), egui::Label::new(RichText::new(text).font(font(13.0))).wrap());
        changed = widgets::switch(ui, on).changed();
    });
    changed
}
