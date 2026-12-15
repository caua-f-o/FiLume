//! Linha do tempo: régua, trilhas, clipes (mover, aparar, selecionar),
//! cursor de reprodução, vãos e zoom.

use super::actions::Action;
use super::kframes;
use filume_core::vedit::keyframe::SAME;
use super::ops::Tool;
use super::strip;
use super::{fmt_len, fmt_time, Editor};
use egui::{Align, Align2, Color32, CornerRadius, CursorIcon, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::vedit::project::{TransKind, Transition, ADJACENT, DEFAULT_STILL, MARKER_COLORS, MIN_LEN};
use filume_core::vedit::{AssetKind, Item, ItemKind, Project, SEC};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};

const TOOLBAR_H: f32 = 64.0;
const RULER_H: f32 = 26.0;
/// Alturas de trilha (compacta, normal, grande).
pub const TRACK_SIZES: [f32; 3] = [38.0, 52.0, 76.0];
const TRACK_KEY: &str = "motion.trilha.altura";
const HEAD_W: f32 = 92.0;
/// Distância (px) para grudar nas bordas.
const SNAP_PX: f32 = 9.0;
const EDGE_PX: f32 = 7.0;
/// Altura dos losangos de keyframe acima da base do clipe.
const KEY_DY: f32 = 8.0;

/// Arquivo da biblioteca sendo arrastado para a linha do tempo.
#[derive(Clone, Copy)]
pub struct AssetDrag(pub u64);

/// Transição sendo arrastada da biblioteca para um corte.
#[derive(Clone, Copy)]
pub struct TransDrag(pub TransKind);

enum Drag {
    Move { ids: Vec<u64>, origin: Pos2, before: Project, track0: i32 },
    Trim { id: u64, left: bool, origin: Pos2, before: Project },
    Scrub,
    Marquee { origin: Pos2, base: Vec<u64> },
    /// Duração da transição (arrastando a borda da marca).
    TransLen { id: u64, origin: Pos2, d0: i64, left: bool },
    /// Marcador arrastado na régua.
    Marker { id: u64, origin: Pos2, t0: i64, moved: bool },
    /// Ferramentas Roll, Slip e Slide.
    Roll { left: u64, origin: Pos2, before: Project },
    Slip { id: u64, origin: Pos2, before: Project },
    Slide { id: u64, origin: Pos2, before: Project },
    /// Keyframes (todas as propriedades) de um clipe, num instante relativo.
    Key { id: u64, origin: Pos2, t0: i64, cur: i64 },
}

#[derive(Clone, Copy)]
enum Hit {
    Item { id: u64, edge: Option<bool> },
    Gap { track: usize, a: i64, b: i64 },
    /// Marca de transição (no início do item `id`); `edge` = borda esquerda/direita.
    Trans { id: u64, edge: Option<bool> },
    Empty,
}

pub struct View {
    /// Pixels por segundo.
    pub pps: f64,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub fit_pending: bool,
    drag: Option<Drag>,
    menu_hit: Option<(Hit, i64)>,
    /// Área das trilhas (para soltar arquivos).
    pub rect: Rect,
    snap_line: Option<i64>,
    /// Ponto de inserção na trilha principal ao arrastar clipes para ela.
    insert_line: Option<i64>,
    view_w: f32,
    /// Altura de cada trilha (px).
    pub track_h: f32,
    /// Marcador com a janelinha de edição aberta.
    pub marker_edit: Option<u64>,
    /// Posição (tela) do marcador em edição, para a janelinha.
    marker_pos: Pos2,
}

impl Default for View {
    fn default() -> Self {
        View {
            pps: 60.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            fit_pending: true,
            drag: None,
            menu_hit: None,
            rect: Rect::NOTHING,
            snap_line: None,
            insert_line: None,
            view_w: 800.0,
            marker_edit: None,
            marker_pos: Pos2::ZERO,
            track_h: filume_core::settings::get(TRACK_KEY).and_then(|v| v.parse::<f32>().ok()).filter(|h| TRACK_SIZES.contains(h)).unwrap_or(TRACK_SIZES[1]),
        }
    }
}

impl View {
    pub fn zoom_by(&mut self, k: f64) {
        self.pps = (self.pps * k).clamp(1.0, 1500.0);
    }

    /// Próxima altura de trilha (gira entre as três).
    pub fn cycle_track_h(&mut self) {
        let i = TRACK_SIZES.iter().position(|h| *h == self.track_h).unwrap_or(1);
        self.track_h = TRACK_SIZES[(i + 1) % TRACK_SIZES.len()];
        let _ = filume_core::settings::set(TRACK_KEY, &format!("{}", self.track_h));
    }
}

/// Altura do painel (cresce com o número de trilhas, até um limite).
pub fn height(p: &Project, ctx: &egui::Context, track_h: f32) -> f32 {
    let rows = p.tracks.len().clamp(2, 5) as f32 + 0.6;
    let want = TOOLBAR_H + RULER_H + rows * track_h + 22.0;
    let max = (ctx.content_rect().height() * 0.42).max(200.0);
    want.min(max)
}

fn kind_colors(p: &theme::Palette, it: &Item) -> (Color32, Color32) {
    match &it.kind {
        ItemKind::Media { video: true, .. } => (p.primary_container, p.on_primary_container),
        ItemKind::Media { .. } => (p.tertiary_container, p.on_tertiary_container),
        ItemKind::Image { .. } => (p.secondary_container, p.on_secondary_container),
        ItemKind::Text { .. } => (theme::mix(p.surface_highest, p.warning, 0.35), p.text),
        ItemKind::Shape { .. } => (theme::mix(p.surface_highest, p.success, 0.35), p.text),
        ItemKind::Adjust { .. } => (theme::mix(p.surface_highest, p.primary, 0.3), p.text),
        ItemKind::Compound { .. } => (theme::mix(p.secondary_container, p.tertiary_container, 0.5), p.on_secondary_container),
    }
}

fn ruler_step(pps: f64) -> f64 {
    for s in [0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1200.0, 1800.0, 3600.0] {
        if s * pps >= 70.0 {
            return s;
        }
    }
    3600.0
}

impl Editor {
    pub(super) fn timeline(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let outer = ui.max_rect();
        ui.painter().rect(outer, CornerRadius::same(20), p.layer, Stroke::new(1.0_f32, p.outline_soft), StrokeKind::Inside);
        let inner = outer.shrink2(Vec2::new(10.0, 6.0));
        let bar = Rect::from_min_size(inner.min, Vec2::new(inner.width(), TOOLBAR_H));
        let mut bu = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(Layout::left_to_right(Align::Center)));
        self.toolbar(&mut bu, &p);
        let area = Rect::from_min_max(Pos2::new(inner.left(), bar.bottom()), inner.max);
        self.tracks_ui(ui, area, &p);
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.spacing_mut().item_spacing.x = 2.0;
        let has_sel = !self.sel.is_empty();
        let t = self.playhead;
        let can_split = if has_sel {
            self.sel.iter().filter_map(|id| self.project.item(*id)).any(|i| i.start < t && t < i.end())
        } else {
            self.project.tracks.iter().flat_map(|tr| tr.items.iter()).any(|i| i.start < t && t < i.end())
        };
        let ctx = ui.ctx().clone();
        if !self.project.open.is_empty() {
            // dentro de um composto: botão com o nome dele, que volta para fora
            let mut path: Vec<String> = vec!["Principal".into()];
            path.extend(self.project.open.iter().filter_map(|id| self.project.sequence(*id).map(|s| s.name.clone())));
            let name = path.last().cloned().unwrap_or_default();
            let tip = format!("Editando: {}\nVolta para a linha do tempo de fora", path.join(" › "));
            if widgets::toolbar_button(ui, icons::ARROW_BACK_UP, &name, p.primary, true, false).on_hover_text(self.keys.tip(&tip, Action::LeaveCompound)).clicked() {
                self.run(&ctx, Action::LeaveCompound);
            }
            widgets::toolbar_separator(ui);
        }
        if widgets::toolbar_button(ui, icons::SCISSORS, "Dividir", p.text, can_split, false).on_hover_text(self.keys.tip("Divide no cursor", Action::Split)).clicked() {
            self.run(&ctx, Action::Split);
        }
        if widgets::toolbar_button(ui, icons::TRASH, "Excluir", p.text, has_sel, false).on_hover_text(self.keys.tip("Exclui a seleção", Action::Delete)).clicked() {
            self.run(&ctx, Action::Delete);
        }
        if widgets::toolbar_button(ui, icons::COPY_PLUS, "Duplicar", p.text, has_sel, false).on_hover_text(self.keys.tip("Duplica a seleção", Action::Duplicate)).clicked() {
            self.run(&ctx, Action::Duplicate);
        }
        let any_gap = self.main_has_gaps();
        if widgets::toolbar_button(ui, icons::ARROW_BAR_TO_LEFT, "Remover vãos", p.text, any_gap, false)
            .on_hover_text("Junta os clipes da trilha do vídeo, sem espaços vazios (textos e sobreposições ficam onde estão)")
            .clicked()
        {
            self.close_all_gaps();
        }
        widgets::toolbar_separator(ui);
        let main_col = if self.project.magnetic { p.primary } else { p.text_muted };
        if widgets::toolbar_button(ui, icons::STACK, if self.project.magnetic { "Principal colada" } else { "Principal livre" }, main_col, true, false)
            .on_hover_text(self.keys.tip(
                "Colada (como no CapCut): os clipes da trilha principal ficam sempre juntos, sem vãos; excluir ou aparar puxa os seguintes, e arrastar um clipe para ela o encaixa entre os outros.\nLivre: os clipes podem ter espaços entre si.",
                Action::ToggleMagnetic,
            ))
            .clicked()
        {
            self.run(&ctx, Action::ToggleMagnetic);
        }
        let mag_col = if self.magnet { p.primary } else { p.text_muted };
        if widgets::toolbar_button(ui, icons::MAGNET, if self.magnet { "Encaixe ligado" } else { "Encaixe desligado" }, mag_col, true, false)
            .on_hover_text(self.keys.tip("Ligado: ao arrastar, os clipes grudam nas bordas dos outros e no cursor (segure Alt para soltar livre)", Action::ToggleSnap))
            .clicked()
        {
            let m = !self.magnet;
            self.set_magnet(m);
        }
        let rip_col = if self.project.ripple { p.primary } else { p.text_muted };
        if widgets::toolbar_button(ui, icons::RIPPLE, if self.project.ripple { "Ripple ligado" } else { "Ripple desligado" }, rip_col, true, false)
            .on_hover_text(self.keys.tip(
                "Ligado: em todas as trilhas, excluir puxa o que vem depois e aparar empurra/puxa os seguintes da mesma trilha (como o ripple do Premiere).\nDesligado: fica o vão. A trilha principal colada já funciona assim sempre.",
                Action::ToggleRipple,
            ))
            .clicked()
        {
            self.run(&ctx, Action::ToggleRipple);
        }
        widgets::toolbar_separator(ui);
        // ferramentas
        for (tool, icon, a) in [
            (Tool::Select, icons::POINTER, Action::ToolSelect),
            (Tool::Razor, icons::SLICE, Action::ToolRazor),
            (Tool::Roll, icons::ARROWS_HORIZONTAL, Action::ToolRoll),
            (Tool::Slip, icons::ARROWS_LEFT_RIGHT, Action::ToolSlip),
            (Tool::Slide, icons::ARROWS_MOVE_HORIZONTAL, Action::ToolSlide),
        ] {
            let on = self.tool == tool;
            let r = Rect::from_center_size(ui.cursor().min + Vec2::new(17.0, ui.available_height() / 2.0), Vec2::splat(34.0));
            if on {
                ui.painter().rect_filled(r, CornerRadius::same(10), theme::state_layer(p.primary, 0.16));
            }
            let tip = self.keys.tip(&format!("{}: {}", tool.name(), tool.help()), a);
            if widgets::icon_button_sized(ui, icon, &tip, 34.0, Some(if on { p.primary } else { p.text_muted })).clicked() {
                self.run(&ctx, a);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if let Some(j) = &self.reverse_job {
                let f = j.fraction();
                if widgets::icon_button_sized(ui, icons::X, "Cancelar a reversão", 30.0, None).clicked() {
                    j.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                ui.label(RichText::new(format!("{} {:.0}%", icons::ARROW_BACK_UP, f * 100.0)).font(font(12.5)).color(p.primary))
                    .on_hover_text("Revertendo o clipe (gerando a versão de trás para frente)");
                ui.add_space(6.0);
            }
            let size_tip = match TRACK_SIZES.iter().position(|h| *h == self.tl.track_h) {
                Some(0) => "Altura das trilhas: compacta",
                Some(2) => "Altura das trilhas: grande",
                _ => "Altura das trilhas: normal",
            };
            if widgets::icon_button_sized(ui, icons::LINE_HEIGHT, size_tip, 34.0, None).clicked() {
                self.tl.cycle_track_h();
            }
            if widgets::icon_button_sized(ui, icons::ASPECT_RATIO, &self.keys.tip("Ajustar à janela", Action::ZoomFit), 34.0, None).clicked() {
                self.tl.fit_pending = true;
            }
            if widgets::icon_button_sized(ui, icons::MAGNIFYING_GLASS_PLUS, &self.keys.tip("Aproximar (ou Ctrl + roda)", Action::ZoomIn), 34.0, None).clicked() {
                self.tl.zoom_by(1.4);
            }
            let mut z = (self.tl.pps.ln() as f32 - 0.0) / 7.3;
            if widgets::slider(ui, &mut z, 0.0..=1.0, 110.0).changed() {
                self.tl.pps = ((z * 7.3) as f64).exp().clamp(1.0, 1500.0);
            }
            if widgets::icon_button_sized(ui, icons::MAGNIFYING_GLASS_MINUS, &self.keys.tip("Afastar", Action::ZoomOut), 34.0, None).clicked() {
                self.tl.zoom_by(1.0 / 1.4);
            }
            // durante a reversão o tempo cede o lugar (o player também mostra)
            if self.reverse_job.is_none() {
                ui.add_space(8.0);
                let txt = format!("{}  /  {}", fmt_time(self.playhead), fmt_time(self.duration()));
                ui.label(RichText::new(txt).font(font(13.0)).color(p.text_muted));
            }
        });
    }

    fn tracks_ui(&mut self, ui: &mut egui::Ui, area: Rect, p: &theme::Palette) {
        let ctx = ui.ctx().clone();
        let th = self.tl.track_h;
        let main_ti = self.project.main_track();
        let ruler = Rect::from_min_max(Pos2::new(area.left() + HEAD_W, area.top()), Pos2::new(area.right(), area.top() + RULER_H));
        let body = Rect::from_min_max(Pos2::new(area.left(), ruler.bottom()), area.max);
        let lanes = Rect::from_min_max(Pos2::new(area.left() + HEAD_W, body.top()), body.max);
        self.tl.rect = body;
        self.tl.view_w = lanes.width();
        let dur = self.duration();

        if self.tl.fit_pending {
            self.tl.fit_pending = false;
            let secs = (dur as f64 / SEC as f64).max(5.0);
            self.tl.pps = ((lanes.width() as f64 - 60.0) / secs).clamp(1.0, 1500.0);
            self.tl.scroll_x = 0.0;
        }
        let n = self.project.tracks.len();
        let content_h = (n as f32 + 1.0) * th;
        let max_y = (content_h - lanes.height()).max(0.0);
        let content_w = ((dur as f64 / SEC as f64) * self.tl.pps) as f32 + lanes.width() * 0.6;
        let max_x = (content_w - lanes.width()).max(0.0);

        // roda: rolar; Ctrl + roda: zoom em volta do ponteiro
        if ui.rect_contains_pointer(Rect::from_min_max(Pos2::new(area.left(), ruler.top()), area.max)) {
            let (zoom, scroll, ptr) = ctx.input(|i| (i.zoom_delta(), i.smooth_scroll_delta, i.pointer.hover_pos()));
            if zoom != 1.0 {
                let px = ptr.map(|p| p.x).unwrap_or(lanes.center().x);
                let t_at = (px - lanes.left() + self.tl.scroll_x) as f64 / self.tl.pps;
                self.tl.zoom_by(zoom as f64);
                self.tl.scroll_x = (t_at * self.tl.pps) as f32 - (px - lanes.left());
            } else if scroll != Vec2::ZERO {
                if scroll.x != 0.0 {
                    self.tl.scroll_x -= scroll.x;
                }
                if scroll.y != 0.0 {
                    if max_y > 0.0 {
                        self.tl.scroll_y -= scroll.y;
                    } else {
                        self.tl.scroll_x -= scroll.y;
                    }
                }
            }
        }
        // acompanha o cursor durante a reprodução
        if self.playing() {
            let x = (self.playhead as f64 / SEC as f64 * self.tl.pps) as f32 - self.tl.scroll_x;
            if x > lanes.width() - 30.0 || x < 0.0 {
                self.tl.scroll_x = (self.playhead as f64 / SEC as f64 * self.tl.pps) as f32 - lanes.width() * 0.1;
            }
        }
        let content_w = ((dur as f64 / SEC as f64) * self.tl.pps) as f32 + lanes.width() * 0.6;
        let max_x = max_x.max((content_w - lanes.width()).max(0.0));
        self.tl.scroll_x = self.tl.scroll_x.clamp(0.0, max_x);
        self.tl.scroll_y = self.tl.scroll_y.clamp(0.0, max_y);

        let pps = self.tl.pps;
        let (sx, sy) = (self.tl.scroll_x, self.tl.scroll_y);
        let x_of = move |t: i64| lanes.left() + (t as f64 / SEC as f64 * pps) as f32 - sx;
        let t_of = move |x: f32| (((x - lanes.left() + sx) as f64 / pps) * SEC as f64).round() as i64;
        let y_of = move |track: usize| lanes.top() + track as f32 * th - sy;
        let track_of = move |y: f32| ((y - lanes.top() + sy) / th).floor() as i32;

        // ---------------------------------------------------- régua
        let painter = ui.painter_at(Rect::from_min_max(Pos2::new(area.left(), area.top()), area.max));
        let step = ruler_step(pps);
        let first = (sx as f64 / pps / step).floor() as i64;
        let mut k = first;
        loop {
            let s = k as f64 * step;
            let x = x_of((s * SEC as f64) as i64);
            if x > ruler.right() {
                break;
            }
            if x >= ruler.left() - 1.0 {
                painter.line_segment([Pos2::new(x, ruler.bottom() - 8.0), Pos2::new(x, ruler.bottom())], Stroke::new(1.0_f32, p.outline));
                let lbl = if step < 1.0 { fmt_time((s * SEC as f64) as i64) } else { fmt_time((s * SEC as f64) as i64).split(',').next().unwrap_or("").to_string() };
                painter.text(Pos2::new(x + 4.0, ruler.top() + 4.0), Align2::LEFT_TOP, lbl, font(11.0), p.text_muted);
                // marcas menores
                for j in 1..4 {
                    let xm = x + (step * pps) as f32 * j as f32 / 4.0;
                    if xm < ruler.right() {
                        painter.line_segment([Pos2::new(xm, ruler.bottom() - 4.0), Pos2::new(xm, ruler.bottom())], Stroke::new(1.0_f32, p.outline_soft));
                    }
                }
            }
            k += 1;
        }
        // entrada/saída (I/O)
        let (mi, mo) = (self.project.mark_in, self.project.mark_out);
        if mi.is_some() || mo.is_some() {
            let a = x_of(mi.unwrap_or(0)).max(ruler.left());
            let b = x_of(mo.unwrap_or_else(|| dur.max(mi.unwrap_or(0)))).min(ruler.right());
            if b > a {
                let band = Rect::from_min_max(Pos2::new(a, ruler.top() + 1.0), Pos2::new(b, ruler.bottom()));
                painter.rect_filled(band, CornerRadius::same(3), theme::state_layer(p.primary, 0.16));
                let low = Rect::from_min_max(Pos2::new(a, area.bottom() - 3.0), Pos2::new(b, area.bottom()));
                painter.rect_filled(low, CornerRadius::ZERO, theme::state_layer(p.primary, 0.5));
            }
            for (t, open) in [(mi, true), (mo, false)] {
                let Some(t) = t else { continue };
                let x = x_of(t);
                if x < ruler.left() - 2.0 || x > ruler.right() + 2.0 {
                    continue;
                }
                let (y0, y1) = (ruler.top() + 2.0, ruler.bottom());
                let dx = if open { 5.0 } else { -5.0 };
                let st = Stroke::new(2.0_f32, p.primary);
                painter.line_segment([Pos2::new(x, y0), Pos2::new(x, y1)], st);
                painter.line_segment([Pos2::new(x, y0), Pos2::new(x + dx, y0)], st);
                painter.line_segment([Pos2::new(x, y1), Pos2::new(x + dx, y1)], st);
            }
        }
        // marcadores
        let mut marker_hit: Option<u64> = None;
        let rhover = ctx.input(|i| i.pointer.hover_pos()).filter(|h| ruler.contains(*h));
        for m in &self.project.markers {
            let x = x_of(m.time);
            let c = MARKER_COLORS[m.color as usize % MARKER_COLORS.len()];
            let col = Color32::from_rgb(c[0], c[1], c[2]);
            if m.duration > 0 {
                let x2 = x_of(m.time + m.duration);
                let r = Rect::from_min_max(Pos2::new(x, ruler.top() + 3.0), Pos2::new(x2, ruler.top() + 9.0));
                painter.rect_filled(r.intersect(ruler), CornerRadius::same(3), theme::state_layer(col, 0.55));
            }
            if x < ruler.left() - 8.0 || x > ruler.right() + 8.0 {
                continue;
            }
            let top = ruler.top() + 3.0;
            let flag = vec![Pos2::new(x - 5.0, top), Pos2::new(x + 5.0, top), Pos2::new(x + 5.0, top + 9.0), Pos2::new(x, top + 14.0), Pos2::new(x - 5.0, top + 9.0)];
            let on = self.tl.marker_edit == Some(m.id);
            painter.add(egui::Shape::convex_polygon(flag, col, if on { Stroke::new(1.5_f32, p.text) } else { Stroke::new(1.0_f32, theme::state_layer(Color32::BLACK, 0.35)) }));
            if !m.note.is_empty() && x + 8.0 < ruler.right() {
                let g = painter.layout_no_wrap(m.note.lines().next().unwrap_or("").to_string(), font(10.5), p.text);
                let w = g.size().x.min(120.0);
                let clip = painter.with_clip_rect(Rect::from_min_size(Pos2::new(x + 7.0, ruler.top()), Vec2::new(w, RULER_H)).intersect(ruler));
                clip.galley(Pos2::new(x + 7.0, ruler.bottom() - 14.0), g, p.text);
            }
            if rhover.is_some_and(|h| (h.x - x).abs() <= 7.0 && h.y < ruler.top() + 18.0) {
                marker_hit = Some(m.id);
            }
            if on {
                self.tl.marker_pos = Pos2::new(x, ruler.bottom());
            }
        }
        let rr = ui.interact(ruler, ui.id().with("ruler"), Sense::click_and_drag());
        let press_marker = ctx
            .input(|i| i.pointer.press_origin())
            .or(rr.interact_pointer_pos())
            .filter(|o| ruler.contains(*o))
            .and_then(|o| self.project.markers.iter().find(|m| (x_of(m.time) - o.x).abs() <= 7.0 && o.y < ruler.top() + 18.0).map(|m| (m.id, m.time, o)));
        if (rr.drag_started() || rr.clicked()) && press_marker.is_some() {
            let (id, t0, o) = press_marker.unwrap();
            if rr.clicked() {
                self.tl.marker_edit = if self.tl.marker_edit == Some(id) { None } else { Some(id) };
            } else {
                self.tl.drag = Some(Drag::Marker { id, origin: o, t0, moved: false });
            }
        } else if rr.drag_started() || rr.clicked() {
            self.tl.drag = Some(Drag::Scrub);
        }
        if marker_hit.is_some() && self.tl.drag.is_none() {
            ctx.set_cursor_icon(CursorIcon::Grab);
        }
        rr.context_menu(|ui| {
            ui.set_min_width(240.0);
            if self.menu_action(ui, icons::BOOKMARK_PLUS, "Adicionar marcador no cursor", Action::AddMarker, true) {
                self.run(&ctx, Action::AddMarker);
                ui.close();
            }
            if self.menu_action(ui, icons::BRACKET_IN, "Marcar entrada no cursor", Action::MarkIn, true) {
                self.run(&ctx, Action::MarkIn);
                ui.close();
            }
            if self.menu_action(ui, icons::BRACKET_OUT, "Marcar saída no cursor", Action::MarkOut, true) {
                self.run(&ctx, Action::MarkOut);
                ui.close();
            }
            let marks = self.project.mark_in.is_some() || self.project.mark_out.is_some();
            if self.menu_action(ui, icons::X, "Limpar entrada e saída", Action::ClearInOut, marks) {
                self.run(&ctx, Action::ClearInOut);
                ui.close();
            }
        });
        if let (Some(Drag::Scrub), Some(pos)) = (&self.tl.drag, rr.interact_pointer_pos().or(ctx.input(|i| i.pointer.hover_pos()))) {
            let t = t_of(pos.x);
            let snapped = self.project.canvas.frame_time(self.project.canvas.frame_at(t.max(0)));
            self.seek(snapped);
            if !ctx.input(|i| i.pointer.primary_down()) {
                self.tl.drag = None;
            }
        }
        rr.on_hover_cursor(CursorIcon::PointingHand);

        // ---------------------------------------------------- trilhas
        let lane_painter = ui.painter_at(lanes);
        let head_painter = ui.painter_at(Rect::from_min_max(Pos2::new(area.left(), lanes.top()), Pos2::new(lanes.left(), lanes.bottom())));
        for ti in 0..=n {
            let y = y_of(ti);
            let row = Rect::from_min_max(Pos2::new(lanes.left(), y), Pos2::new(lanes.right(), y + th));
            if ti < n && ti == main_ti {
                lane_painter.rect_filled(row, CornerRadius::ZERO, theme::state_layer(p.primary, 0.07));
            } else if ti % 2 == 0 {
                lane_painter.rect_filled(row, CornerRadius::ZERO, theme::state_layer(p.text, 0.025));
            }
        }

        // interação com as trilhas (depois dos cabeçalhos, que ficam por cima)
        let resp = ui.interact(lanes, ui.id().with("lanes"), Sense::click_and_drag());
        let hover = ctx.input(|i| i.pointer.hover_pos());
        let hit_at = |ed: &Editor, pos: Pos2| -> Hit {
            let ti = track_of(pos.y);
            if ti < 0 || ti as usize >= ed.project.tracks.len() {
                return Hit::Empty;
            }
            let tr = &ed.project.tracks[ti as usize];
            if tr.locked {
                return Hit::Empty;
            }
            let y = y_of(ti as usize);
            if pos.y < y + 3.0 || pos.y > y + th - 3.0 {
                return Hit::Empty;
            }
            if (pos.y - (y + th / 2.0 + TRANS_DY)).abs() <= 11.0 {
                for it in &tr.items {
                    if let Some((_, d)) = ed.project.transition_len(it.id) {
                        let (a, b) = trans_rect_x(x_of(it.start), d, pps);
                        if pos.x >= a - 2.0 && pos.x <= b + 2.0 {
                            let edge = if pos.x - a < 6.0 {
                                Some(true)
                            } else if b - pos.x < 6.0 {
                                Some(false)
                            } else {
                                None
                            };
                            return Hit::Trans { id: it.id, edge };
                        }
                    }
                }
            }
            for it in &tr.items {
                let (x0, x1) = (x_of(it.start), x_of(it.end()));
                if pos.x >= x0 && pos.x <= x1 {
                    let edge = if x1 - x0 > EDGE_PX * 3.0 {
                        if pos.x - x0 < EDGE_PX {
                            Some(true)
                        } else if x1 - pos.x < EDGE_PX {
                            Some(false)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    return Hit::Item { id: it.id, edge };
                }
            }
            let t = t_of(pos.x);
            for (a, b) in ed.project.gaps(ti as usize) {
                if t >= a && t < b {
                    return Hit::Gap { track: ti as usize, a, b };
                }
            }
            Hit::Empty
        };

        // corte (entre dois clipes colados) sob o ponteiro: para o Roll
        let cut_at = |ed: &Editor, pos: Pos2| -> Option<u64> {
            let ti = track_of(pos.y);
            if ti < 0 || ti as usize >= ed.project.tracks.len() || ed.project.tracks[ti as usize].locked {
                return None;
            }
            let items = &ed.project.tracks[ti as usize].items;
            let mut best: Option<(f32, u64)> = None;
            for w in items.windows(2) {
                if (w[1].start - w[0].end()).abs() > ADJACENT {
                    continue;
                }
                let d = (x_of(w[0].end()) - pos.x).abs();
                if d <= 10.0 && best.is_none_or(|b| d < b.0) {
                    best = Some((d, w[0].id));
                }
            }
            best.map(|b| b.1)
        };
        // instante do corte da navalha (no quadro, grudando se o encaixe estiver ligado)
        let razor_t = |ed: &Editor, x: f32, snap: bool| -> i64 {
            let t = t_of(x).max(0);
            if snap {
                if let Some(c) = candidates(&ed.project, &[], ed.playhead).into_iter().min_by_key(|c| (c - t).abs()) {
                    if ((c - t) as f64 / SEC as f64 * pps).abs() < SNAP_PX as f64 {
                        return c;
                    }
                }
            }
            ed.project.canvas.frame_time(ed.project.canvas.frame_at(t))
        };
        // losango de keyframe sob o ponteiro (só nos clipes escolhidos)
        let key_hit = |ed: &Editor, pos: Pos2| -> Option<(u64, i64)> {
            for id in &ed.sel {
                let Some((ti, _)) = ed.project.find(*id) else { continue };
                let it = ed.project.item(*id)?;
                let y = y_of(ti) + th - KEY_DY;
                if (pos.y - y).abs() > 7.0 {
                    continue;
                }
                if let Some(k) = it.key_times().into_iter().filter(|k| *k >= 0 && *k <= it.duration()).min_by(|a, b| {
                    (x_of(it.start + a) - pos.x).abs().total_cmp(&(x_of(it.start + b) - pos.x).abs())
                }) {
                    if (x_of(it.start + k) - pos.x).abs() <= 6.0 {
                        return Some((*id, k));
                    }
                }
            }
            None
        };
        if self.tool == Tool::Select && self.tl.drag.is_none() {
            if let Some(h) = hover.filter(|h| lanes.contains(*h)) {
                if key_hit(self, h).is_some() {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }
            }
        }
        let snap_on = self.magnet && !ctx.input(|i| i.modifiers.alt);
        // linhas desenhadas por cima dos clipes (navalha, roll)
        let mut overlay: Vec<([Pos2; 2], Stroke)> = Vec::new();
        if self.tool != Tool::Select && self.tl.drag.is_none() {
            if let Some(h) = hover.filter(|h| lanes.contains(*h)) {
                match self.tool {
                    Tool::Razor => {
                        if let Hit::Item { id, .. } = hit_at(self, h) {
                            ctx.set_cursor_icon(CursorIcon::Crosshair);
                            let t = razor_t(self, h.x, snap_on);
                            let x = x_of(t);
                            let all = ctx.input(|i| i.modifiers.shift);
                            for (ti, tr) in self.project.tracks.iter().enumerate() {
                                for it in &tr.items {
                                    if (it.id == id || all && !tr.locked) && it.start < t && t < it.end() {
                                        let y = y_of(ti);
                                        overlay.push(([Pos2::new(x, y + 2.0), Pos2::new(x, y + th - 2.0)], Stroke::new(2.0_f32, p.danger)));
                                    }
                                }
                            }
                        }
                    }
                    Tool::Roll => {
                        if let Some(left) = cut_at(self, h) {
                            ctx.set_cursor_icon(CursorIcon::ResizeColumn);
                            if let Some((ti, _)) = self.project.find(left) {
                                let x = x_of(self.project.item(left).map(|i| i.end()).unwrap_or(0));
                                let y = y_of(ti);
                                overlay.push(([Pos2::new(x, y + 1.0), Pos2::new(x, y + th - 1.0)], Stroke::new(3.0_f32, p.warning)));
                            }
                        }
                    }
                    Tool::Slip | Tool::Slide => {
                        if let Hit::Item { .. } = hit_at(self, h) {
                            ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
                        }
                    }
                    Tool::Select => {}
                }
            }
        }
        if self.tool != Tool::Select && resp.drag_started() {
            let origin = ctx.input(|i| i.pointer.press_origin()).unwrap_or_default();
            self.pause();
            match self.tool {
                Tool::Roll => {
                    if let Some(left) = cut_at(self, origin) {
                        self.tl.drag = Some(Drag::Roll { left, origin, before: self.project.clone() });
                    }
                }
                Tool::Slip => {
                    if let Hit::Item { id, .. } = hit_at(self, origin) {
                        if matches!(self.project.item(id).map(|i| &i.kind), Some(ItemKind::Media { .. })) {
                            self.select(id, false);
                            self.tl.drag = Some(Drag::Slip { id, origin, before: self.project.clone() });
                        } else {
                            self.notes.push((false, "Slip funciona com vídeos e áudios (troca o trecho do arquivo)".into()));
                        }
                    }
                }
                Tool::Slide => {
                    if let Hit::Item { id, .. } = hit_at(self, origin) {
                        self.select(id, false);
                        self.tl.drag = Some(Drag::Slide { id, origin, before: self.project.clone() });
                    }
                }
                _ => {}
            }
        }
        if self.tool == Tool::Razor && resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if let Hit::Item { id, .. } = hit_at(self, pos) {
                    let t = razor_t(self, pos.x, snap_on);
                    let ids: Vec<u64> = if ctx.input(|i| i.modifiers.shift) {
                        self.unlocked_items().filter(|i| i.start < t && t < i.end()).map(|i| i.id).collect()
                    } else {
                        self.project.with_groups(&[id])
                    };
                    for i in ids {
                        self.project.split(i, t);
                    }
                }
            }
        }

        // cursor do mouse
        if self.tl.drag.is_none() && self.tool == Tool::Select {
            if let Some(h) = hover.filter(|h| lanes.contains(*h)) {
                match hit_at(self, h) {
                    Hit::Item { edge: Some(_), .. } => ctx.set_cursor_icon(CursorIcon::ResizeHorizontal),
                    Hit::Item { .. } => ctx.set_cursor_icon(CursorIcon::Grab),
                    Hit::Trans { edge: Some(_), .. } => ctx.set_cursor_icon(CursorIcon::ResizeHorizontal),
                    Hit::Trans { .. } => ctx.set_cursor_icon(CursorIcon::PointingHand),
                    _ => {}
                }
            }
        }

        let shift_or_ctrl = ctx.input(|i| i.modifiers.command || i.modifiers.shift);
        let press_key = if resp.drag_started() && self.tool == Tool::Select {
            ctx.input(|i| i.pointer.press_origin()).and_then(|o| key_hit(self, o).map(|k| (o, k)))
        } else {
            None
        };
        if let Some((origin, (id, k))) = press_key {
            self.pause();
            self.tl.drag = Some(Drag::Key { id, origin, t0: k, cur: k });
        } else if resp.drag_started() && self.tool == Tool::Select {
            let origin = ctx.input(|i| i.pointer.press_origin()).unwrap_or_default();
            match hit_at(self, origin) {
                Hit::Item { id, edge: Some(left) } => {
                    self.pause();
                    self.sel = self.project.with_groups(&[id]);
                    self.tl.drag = Some(Drag::Trim { id, left, origin, before: self.project.clone() });
                }
                Hit::Item { id, edge: None } => {
                    self.pause();
                    if !self.sel.contains(&id) {
                        self.select(id, shift_or_ctrl);
                    }
                    let ids = self.project.with_groups(&self.sel);
                    self.tl.drag = Some(Drag::Move { ids, origin, before: self.project.clone(), track0: track_of(origin.y) });
                }
                Hit::Trans { id, edge } => {
                    self.pause();
                    self.select(id, false);
                    if let Some((_, d)) = self.project.transition_len(id) {
                        self.tl.drag = Some(Drag::TransLen { id, origin, d0: d, left: edge != Some(false) });
                    }
                }
                _ => {
                    let base = if shift_or_ctrl { self.sel.clone() } else { Vec::new() };
                    self.tl.drag = Some(Drag::Marquee { origin, base });
                }
            }
        }
        let click_key = if resp.clicked() && self.tool != Tool::Razor { resp.interact_pointer_pos().and_then(|pos| key_hit(self, pos)) } else { None };
        if let Some((id, k)) = click_key {
            if let Some(it) = self.project.item(id) {
                let t = it.start + k;
                self.kstate.sel = Some((id, None, k));
                self.pause();
                self.seek(t);
            }
        } else if resp.clicked() && self.tool != Tool::Razor {
            if let Some(pos) = resp.interact_pointer_pos() {
                match hit_at(self, pos) {
                    Hit::Item { id, .. } => self.select(id, shift_or_ctrl),
                    Hit::Trans { id, .. } => {
                        self.select(id, false);
                        self.insp_tab = super::InspTab::Animate;
                        // mostra a transição desde o começo
                        if let (Some(it), Some((_, d))) = (self.project.item(id), self.project.transition_len(id)) {
                            let t = (it.start - d / 2).max(0);
                            self.seek(t);
                        }
                    }
                    _ => {
                        if !shift_or_ctrl {
                            self.sel.clear();
                        }
                        let t = t_of(pos.x).max(0);
                        self.seek(self.project.canvas.frame_time(self.project.canvas.frame_at(t)));
                    }
                }
            }
        }
        if resp.double_clicked() {
            // clique duplo num clipe: cursor vai até lá
            if let Some(pos) = resp.interact_pointer_pos() {
                if let Hit::Item { id, .. } = hit_at(self, pos) {
                    if self.project.item(id).is_some_and(|i| i.compound().is_some()) {
                        // clique duplo num composto: abre para editar
                        self.seek(t_of(pos.x).max(0));
                        self.enter_compound(Some(id));
                    } else {
                        self.seek(t_of(pos.x).max(0));
                    }
                }
            }
        }
        if resp.secondary_clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let h = hit_at(self, pos);
                if let Hit::Item { id, .. } = h {
                    if !self.sel.contains(&id) {
                        self.select(id, false);
                    }
                }
                self.tl.menu_hit = Some((h, t_of(pos.x).max(0)));
            }
        }

        // arrastos em andamento
        self.tl.snap_line = None;
        let pointer = ctx.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()));
        let released = !ctx.input(|i| i.pointer.primary_down());
        let snap = self.magnet && !ctx.input(|i| i.modifiers.alt);
        let playhead = self.playhead;
        match self.tl.drag.take() {
            Some(Drag::Move { ids, origin, before, track0 }) => {
                if let Some(pos) = pointer {
                    let mut dt = ((pos.x - origin.x) as f64 / pps * SEC as f64).round() as i64;
                    let dtrack = track_of(pos.y) - track0;
                    if snap {
                        let (s0, e0) = span(&before, &ids);
                        if let Some((d, at)) = snap_delta(&before, &ids, &[s0, e0], dt, playhead, pps) {
                            dt = d;
                            self.tl.snap_line = Some(at);
                        }
                    }
                    let mut pr = before.clone();
                    let main = before.main_track();
                    let to_main = before.magnetic
                        && !before.tracks[main].locked
                        && track_of(pos.y) == main as i32
                        && ids.iter().all(|id| before.item(*id).is_some_and(|i| i.is_base()));
                    if to_main {
                        // trilha principal colada: encaixa entre os clipes, no ponteiro
                        let at = t_of(pos.x).max(0);
                        let point = pr.move_to_main(&ids, at);
                        self.tl.snap_line = None;
                        self.tl.insert_line = Some(point);
                    } else {
                        pr.move_items(&ids, dt, dtrack);
                        self.tl.insert_line = None;
                    }
                    self.project = pr;
                }
                if released {
                    self.tl.insert_line = None;
                } else {
                    self.tl.drag = Some(Drag::Move { ids, origin, before, track0 });
                }
            }
            Some(Drag::Trim { id, left, origin, before }) => {
                if let (Some(pos), Some(it)) = (pointer, before.item(id)) {
                    let mut dt = ((pos.x - origin.x) as f64 / pps * SEC as f64).round() as i64;
                    let edge = if left { it.start } else { it.end() };
                    if snap {
                        if let Some((d, at)) = snap_delta(&before, &[id], &[edge], dt, playhead, pps) {
                            dt = d;
                            self.tl.snap_line = Some(at);
                        }
                    }
                    let mut pr = before.clone();
                    if left {
                        pr.trim_start(id, edge + dt);
                    } else {
                        pr.trim_end(id, edge + dt);
                    }
                    self.project = pr;
                    ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
                if !released {
                    self.tl.drag = Some(Drag::Trim { id, left, origin, before });
                }
            }
            Some(Drag::Marquee { origin, base }) => {
                if let Some(pos) = pointer {
                    let r = Rect::from_two_pos(origin, pos);
                    let mut sel = base.clone();
                    for (ti, tr) in self.project.tracks.iter().enumerate().filter(|(_, t)| !t.locked) {
                        let y = y_of(ti);
                        for it in &tr.items {
                            let ir = Rect::from_min_max(Pos2::new(x_of(it.start), y + 3.0), Pos2::new(x_of(it.end()), y + th - 3.0));
                            if ir.intersects(r) && !sel.contains(&it.id) {
                                sel.push(it.id);
                            }
                        }
                    }
                    self.sel = self.project.with_groups(&sel);
                    lane_painter.rect(r, CornerRadius::same(4), theme::state_layer(p.primary, 0.12), Stroke::new(1.0_f32, p.primary), StrokeKind::Inside);
                }
                if !released {
                    self.tl.drag = Some(Drag::Marquee { origin, base });
                }
            }
            Some(Drag::TransLen { id, origin, d0, left }) => {
                if let Some(pos) = pointer {
                    // a marca é centrada no corte: cada borda mexe metade
                    let dx = ((pos.x - origin.x) as f64 / pps * SEC as f64).round() as i64;
                    let d = (d0 + if left { -2 * dx } else { 2 * dx }).max(MIN_LEN);
                    let max = self.project.prev_adjacent(id).map(|p| p.duration()).unwrap_or(d).min(self.project.item(id).map(|i| i.duration()).unwrap_or(d));
                    if let Some(it) = self.project.item_mut(id) {
                        if let Some(t) = &mut it.transition {
                            // arredonda para décimos de segundo
                            t.duration = ((d.min(max) + 50_000) / 100_000 * 100_000).max(MIN_LEN);
                        }
                    }
                    ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
                if !released {
                    self.tl.drag = Some(Drag::TransLen { id, origin, d0, left });
                }
            }
            Some(Drag::Key { id, origin, t0, cur }) => {
                let mut cur = cur;
                if let (Some(pos), Some(it)) = (pointer, self.project.item(id).cloned()) {
                    let mut t = it.start + t0 + ((pos.x - origin.x) as f64 / pps * SEC as f64).round() as i64;
                    if snap {
                        if let Some(c) = candidates(&self.project, &[id], playhead).into_iter().min_by_key(|c| (c - t).abs()) {
                            if ((c - t) as f64 / SEC as f64 * pps).abs() < SNAP_PX as f64 {
                                t = c;
                                self.tl.snap_line = Some(c);
                            }
                        }
                    }
                    let mut nt = (t - it.start).clamp(0, it.duration());
                    // não passa por cima das vizinhas
                    let others: Vec<i64> = it.key_times().into_iter().filter(|x| (x - cur).abs() > SAME).collect();
                    if let Some(lo) = others.iter().copied().filter(|x| *x < cur).max() {
                        nt = nt.max(lo + SAME + 1);
                    }
                    if let Some(hi) = others.iter().copied().filter(|x| *x > cur).min() {
                        nt = nt.min(hi - SAME - 1);
                    }
                    if nt != cur {
                        if let Some(x) = self.project.item_mut(id) {
                            x.move_keys(cur, nt - cur, None);
                        }
                        cur = nt;
                        self.kstate.sel = Some((id, None, nt));
                        self.seek(it.start + nt);
                    }
                    ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
                if !released {
                    self.tl.drag = Some(Drag::Key { id, origin, t0, cur });
                }
            }
            Some(Drag::Marker { id, origin, t0, moved }) => {
                let mut moved = moved;
                if let Some(pos) = pointer {
                    if (pos.x - origin.x).abs() > 2.0 || moved {
                        moved = true;
                        let mut t = (t0 + ((pos.x - origin.x) as f64 / pps * SEC as f64).round() as i64).max(0);
                        if snap {
                            if let Some(c) = candidates(&self.project, &[], playhead).into_iter().filter(|c| *c != t0).min_by_key(|c| (c - t).abs()) {
                                if ((c - t) as f64 / SEC as f64 * pps).abs() < SNAP_PX as f64 {
                                    t = c;
                                    self.tl.snap_line = Some(c);
                                }
                            }
                        }
                        let t = if self.tl.snap_line.is_some() { t } else { self.project.canvas.frame_time(self.project.canvas.frame_at(t)) };
                        if let Some(m) = self.project.marker_mut(id) {
                            m.time = t;
                        }
                        ctx.set_cursor_icon(CursorIcon::Grabbing);
                    }
                }
                if released {
                    self.project.markers.sort_by_key(|m| m.time);
                    if !moved {
                        self.tl.marker_edit = Some(id);
                    }
                } else {
                    self.tl.drag = Some(Drag::Marker { id, origin, t0, moved });
                }
            }
            Some(Drag::Roll { left, origin, before }) => {
                if let (Some(pos), Some(a)) = (pointer, before.item(left)) {
                    let edge = a.end();
                    let mut dt = ((pos.x - origin.x) as f64 / pps * SEC as f64).round() as i64;
                    if snap {
                        let next = before.find(left).and_then(|(ti, ii)| before.tracks[ti].items.get(ii + 1)).map(|i| i.id).unwrap_or(left);
                        if let Some((d, at)) = snap_delta(&before, &[left, next], &[edge], dt, playhead, pps) {
                            dt = d;
                            self.tl.snap_line = Some(at);
                        }
                    }
                    let mut pr = before.clone();
                    if let Some(at) = pr.roll(left, edge + dt) {
                        self.project = pr;
                        self.seek(at);
                    }
                    ctx.set_cursor_icon(CursorIcon::ResizeColumn);
                }
                if !released {
                    self.tl.drag = Some(Drag::Roll { left, origin, before });
                }
            }
            Some(Drag::Slip { id, origin, before }) => {
                if let Some(pos) = pointer {
                    let dt = ((pos.x - origin.x) as f64 / pps * SEC as f64).round() as i64;
                    let mut pr = before.clone();
                    // arrastar para a esquerda mostra um trecho mais adiante (como no Premiere)
                    pr.slip(id, -dt);
                    if let Some(it) = pr.item(id) {
                        let t = if self.playhead >= it.start && self.playhead < it.end() { self.playhead } else { it.start };
                        self.project = pr;
                        self.seek(t);
                    }
                    ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
                if !released {
                    self.tl.drag = Some(Drag::Slip { id, origin, before });
                }
            }
            Some(Drag::Slide { id, origin, before }) => {
                if let (Some(pos), Some(it)) = (pointer, before.item(id)) {
                    let mut dt = ((pos.x - origin.x) as f64 / pps * SEC as f64).round() as i64;
                    if snap {
                        if let Some((d, at)) = snap_delta(&before, &[id], &[it.start, it.end()], dt, playhead, pps) {
                            dt = d;
                            self.tl.snap_line = Some(at);
                        }
                    }
                    let mut pr = before.clone();
                    pr.slide(id, dt);
                    self.project = pr;
                    ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
                if !released {
                    self.tl.drag = Some(Drag::Slide { id, origin, before });
                }
            }
            other => self.tl.drag = other,
        }

        // ---------------------------------------------------- clipes
        let thumbs = &self.lib;
        let strips = &mut self.strips;
        for (ti, tr) in self.project.tracks.iter().enumerate() {
            let y = y_of(ti);
            if y > lanes.bottom() || y + th < lanes.top() {
                continue;
            }
            for it in &tr.items {
                let (x0, x1) = (x_of(it.start), x_of(it.end()));
                if x1 < lanes.left() || x0 > lanes.right() {
                    continue;
                }
                let r = Rect::from_min_max(Pos2::new(x0, y + 3.0), Pos2::new(x1.max(x0 + 2.0), y + th - 3.0));
                let (bg, fg) = kind_colors(p, it);
                let faded = tr.hidden && it.is_visual() || tr.muted && !it.is_visual() || tr.locked;
                let bg = if faded { theme::mix(bg, p.layer, 0.6) } else { bg };
                lane_painter.rect_filled(r, CornerRadius::same(8), bg);
                // miniaturas: no vídeo, um quadro por posição; na foto, a mesma imagem
                if let (Some(a), true) = (it.asset(), it.is_visual()) {
                    let asset = self.project.asset(a);
                    let tile_h = r.height() - 18.0;
                    let aspect = asset.filter(|x| x.width > 0 && x.height > 0).map(|x| x.width as f32 / x.height as f32).or_else(|| thumbs.texture(a).map(|t| t.size_vec2().x / t.size_vec2().y.max(1.0))).unwrap_or(16.0 / 9.0);
                    let tw = (tile_h * aspect).max(8.0);
                    let strip_r = Rect::from_min_max(Pos2::new(r.left() + 1.0, r.top() + 17.0), Pos2::new(r.right() - 1.0, r.bottom() - 1.0));
                    let clip = lane_painter.with_clip_rect(strip_r.intersect(lanes));
                    let video = matches!(it.kind, ItemKind::Media { video: true, .. }) && asset.is_some_and(|x| !x.missing);
                    let path = asset.map(|x| x.path.clone()).unwrap_or_default();
                    let step = strip::step_for(tw as f64 / pps * SEC as f64 * it.speed);
                    let src_max = asset.map(|x| x.duration).unwrap_or(0);
                    let tint = Color32::from_white_alpha(if faded { 90 } else { 230 });
                    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                    let mut x = strip_r.left();
                    let start_vis = lanes.left() - tw;
                    if x < start_vis {
                        x += ((start_vis - x) / tw).floor() * tw;
                    }
                    while x < strip_r.right().min(lanes.right()) {
                        let tr = Rect::from_min_size(Pos2::new(x, strip_r.top()), Vec2::new(tw, tile_h));
                        let mut drawn = false;
                        if video {
                            let t = t_of(x + tw / 2.0).clamp(it.start, it.end() - 1);
                            let src = it.source_time(t).clamp(0, (src_max - 1).max(0));
                            let q = (src + step / 2) / step * step;
                            if let Some(tex) = strips.frame(&ctx, a, &path, q.min((src_max - 1).max(0))) {
                                clip.image(tex.id(), tr, uv, tint);
                                drawn = true;
                            }
                        }
                        if !drawn {
                            if let Some(tex) = thumbs.texture(a) {
                                clip.image(tex.id(), tr, uv, if video { Color32::from_white_alpha(110) } else { tint });
                            }
                        }
                        x += tw;
                    }
                }
                if !it.is_visual() {
                    let clip = lane_painter.with_clip_rect(r.intersect(lanes));
                    let mid = r.center().y + 6.0;
                    let half = ((r.height() - 18.0) / 2.0 - 1.0).max(3.0);
                    let col = theme::state_layer(fg, 0.6);
                    let wave = it.asset().and_then(|a| self.project.asset(a).filter(|x| !x.missing).map(|x| (a, x.path.clone()))).and_then(|(a, path)| strips.wave(&ctx, a, &path));
                    let x_end = r.right().min(lanes.right()) - 1.0;
                    let mut x = r.left().max(lanes.left()) + 1.0;
                    match wave {
                        Some(w) if !w.is_empty() => {
                            // forma de onda de verdade (pico de cada coluna de 2 px)
                            let gain = it.volume.min(2.0) * if it.muted { 0.3 } else { 1.0 };
                            while x < x_end {
                                let (t0, t1) = (t_of(x), t_of(x + 2.0));
                                let (s0, s1) = (it.source_time(t0.max(it.start)), it.source_time(t1.min(it.end())));
                                let i0 = (s0.max(0) * strip::PEAKS_PER_SEC / SEC) as usize;
                                let i1 = ((s1.max(0) * strip::PEAKS_PER_SEC / SEC) as usize).max(i0 + 1).min(w.len());
                                let v = w.get(i0..i1).and_then(|sl| sl.iter().max().copied()).unwrap_or(0) as f32 / 255.0;
                                let fade = it.fade((t0 + t1) / 2);
                                let a = (v * gain * fade).min(1.0) * half;
                                if a > 0.4 {
                                    clip.line_segment([Pos2::new(x, mid - a), Pos2::new(x, mid + a)], Stroke::new(1.6_f32, col));
                                }
                                x += 2.0;
                            }
                        }
                        _ => {
                            // ainda lendo: uma onda simbólica bem clara
                            let mut s = (it.id as u32).wrapping_mul(2654435761);
                            while x < x_end - 1.0 {
                                s = s.wrapping_mul(1103515245).wrapping_add(12345);
                                let a = 3.0 + ((s >> 16) % 11) as f32 * it.volume.min(1.5);
                                clip.line_segment([Pos2::new(x, mid - a), Pos2::new(x, mid + a)], Stroke::new(1.5_f32, theme::state_layer(fg, 0.2)));
                                x += 3.0;
                            }
                        }
                    }
                }
                // rótulo
                let label_clip = lane_painter.with_clip_rect(r.shrink(2.0).intersect(lanes));
                let lx = r.left().max(lanes.left()) + 8.0;
                let mut label = it.label(&self.project);
                if it.reverse_of.is_some() {
                    label = format!("{}  {label}", icons::ARROW_BACK_UP);
                }
                if it.asset().and_then(|a| self.project.asset(a)).is_some_and(|a| a.path.ancestors().nth(2).and_then(|d| d.file_name()).is_some_and(|n| n == ".quadros")) {
                    label = format!("{}  {label}", icons::SNOWFLAKE);
                }
                if (it.speed - 1.0).abs() > 0.001 {
                    label = format!("{label}  ·  {}×", format!("{:.2}", it.speed).trim_end_matches('0').trim_end_matches('.').replace('.', ","));
                }
                let icon = match &it.kind {
                    ItemKind::Media { video: true, audio, .. } => {
                        if *audio && !it.muted {
                            icons::MOVIE
                        } else {
                            icons::VOLUME_OFF
                        }
                    }
                    ItemKind::Media { .. } => {
                        if it.muted {
                            icons::VOLUME_OFF
                        } else {
                            icons::MUSIC
                        }
                    }
                    ItemKind::Image { .. } => icons::IMAGE,
                    ItemKind::Text { .. } => icons::TYPOGRAPHY,
                    ItemKind::Shape { .. } => icons::SHAPE,
                    ItemKind::Adjust { .. } => icons::ADJUSTMENTS,
                    ItemKind::Compound { .. } => icons::STACK,
                };
                let txt = format!("{icon} {label}");
                let g = label_clip.layout_no_wrap(txt, font_semibold(11.5), fg);
                let lbl_bg = Rect::from_min_size(Pos2::new(lx - 4.0, r.top() + 2.0), g.size() + Vec2::new(8.0, 1.0));
                if it.is_base() {
                    label_clip.rect_filled(lbl_bg, CornerRadius::same(5), theme::state_layer(bg, 0.85));
                }
                label_clip.galley(Pos2::new(lx, r.top() + 2.5), g, fg);
                if it.group.is_some() {
                    label_clip.text(Pos2::new(r.right() - 8.0, r.top() + 3.0), Align2::RIGHT_TOP, icons::LINK, font(12.0), fg);
                }
                // entradas/saídas graduais
                let fade_col = theme::state_layer(Color32::BLACK, 0.35);
                if it.fade_in > 0 {
                    let w = (it.fade_in as f64 / SEC as f64 * pps) as f32;
                    lane_painter.add(egui::Shape::convex_polygon(vec![r.left_top(), Pos2::new(r.left() + w, r.top()), r.left_bottom()], fade_col, Stroke::NONE));
                }
                if it.fade_out > 0 {
                    let w = (it.fade_out as f64 / SEC as f64 * pps) as f32;
                    lane_painter.add(egui::Shape::convex_polygon(vec![Pos2::new(r.right() - w, r.top()), r.right_top(), r.right_bottom()], fade_col, Stroke::NONE));
                }
                if tr.locked {
                    // listras: travado
                    let clip = lane_painter.with_clip_rect(r.intersect(lanes));
                    let mut x = r.left() - r.height();
                    while x < r.right() {
                        clip.line_segment([Pos2::new(x, r.bottom()), Pos2::new(x + r.height(), r.top())], Stroke::new(1.0_f32, theme::state_layer(Color32::BLACK, 0.18)));
                        x += 9.0;
                    }
                }
                if self.sel.contains(&it.id) && it.has_keys() {
                    // keyframes do clipe escolhido, na parte de baixo
                    let y = r.bottom() - KEY_DY;
                    let kc = lane_painter.with_clip_rect(r.intersect(lanes));
                    let rel_ph = self.playhead - it.start;
                    for k in it.key_times() {
                        if k < 0 || k > it.duration() {
                            continue;
                        }
                        let c = Pos2::new(x_of(it.start + k), y);
                        let on = (k - rel_ph).abs() <= SAME || self.kstate.sel.is_some_and(|(sid, _, st)| sid == it.id && (st - k).abs() <= SAME);
                        kframes::diamond(&kc, c, 5.0, Some(if on { p.primary } else { Color32::WHITE }), Color32::from_gray(30));
                    }
                } else if it.has_keys() && r.width() > 30.0 {
                    // sem seleção: só um sinal de que há animação
                    lane_painter.text(Pos2::new(r.right() - 6.0, r.bottom() - 6.0), Align2::RIGHT_BOTTOM, icons::KEYFRAME, font(10.0), Color32::from_white_alpha(200));
                }
                if self.sel.contains(&it.id) {
                    lane_painter.rect_stroke(r, CornerRadius::same(8), Stroke::new(2.0_f32, p.primary), StrokeKind::Inside);
                    if r.width() > 24.0 {
                        for x in [r.left() + 4.0, r.right() - 4.0] {
                            lane_painter.line_segment([Pos2::new(x, r.center().y - 8.0), Pos2::new(x, r.center().y + 8.0)], Stroke::new(3.0_f32, p.primary));
                        }
                    }
                } else {
                    lane_painter.rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0_f32, theme::state_layer(Color32::BLACK, 0.25)), StrokeKind::Inside);
                }
            }
        }

        // ---------------------------------------------------- transições
        let trans_drag = egui::DragAndDrop::payload::<TransDrag>(&ctx).map(|d| d.0);
        let mut add_trans: Option<(u64, TransKind)> = None;
        let mut near_cut: Option<(u64, Pos2)> = None;
        for (ti, tr) in self.project.tracks.iter().enumerate() {
            let y = y_of(ti);
            if y > lanes.bottom() || y + th < lanes.top() {
                continue;
            }
            let cy = y + th / 2.0 + TRANS_DY;
            for it in &tr.items {
                let Some(prev) = self.project.prev_adjacent(it.id) else { continue };
                let x = x_of(it.start);
                if x < lanes.left() - 40.0 || x > lanes.right() + 40.0 {
                    continue;
                }
                if let Some((t, d)) = self.project.transition_len(it.id) {
                    let (a, b) = trans_rect_x(x, d, pps);
                    let r = Rect::from_min_max(Pos2::new(a, cy - 10.0), Pos2::new(b, cy + 10.0));
                    let on = self.sel.contains(&it.id);
                    lane_painter.rect(r, CornerRadius::same(6), if on { p.primary } else { p.inverse_surface }, Stroke::new(1.0_f32, p.surface), StrokeKind::Outside);
                    let fg = if on { p.on_primary } else { p.inverse_text };
                    lane_painter.text(r.center(), Align2::CENTER_CENTER, icons::ARROWS_EXCHANGE, font(12.0), fg);
                    let _ = t;
                } else if prev.is_visual() {
                    if let Some(h) = hover {
                        if (h.x - x).abs() < 14.0 && h.y > y + 3.0 && h.y < y + th - 3.0 {
                            near_cut = Some((it.id, Pos2::new(x, cy)));
                        }
                    }
                }
                // soltar uma transição da biblioteca perto deste corte
                if let (Some(kind), Some(h)) = (trans_drag, hover) {
                    if (h.x - x).abs() < 30.0 && h.y > y && h.y < y + th {
                        lane_painter.circle(Pos2::new(x, cy), 13.0, theme::state_layer(p.primary, 0.3), Stroke::new(2.0_f32, p.primary));
                        if ctx.input(|i| i.pointer.any_released()) {
                            add_trans = Some((it.id, kind));
                        }
                    }
                }
            }
        }
        if self.tl.drag.is_none() && trans_drag.is_none() {
            if let Some((id, c)) = near_cut {
                let br = Rect::from_center_size(c, Vec2::splat(22.0));
                let btn = ui.interact(br, ui.id().with(("cut", id)), Sense::click());
                lane_painter.circle(c, 11.0, if btn.hovered() { p.primary } else { p.surface_high }, Stroke::new(1.0_f32, p.outline));
                lane_painter.text(c, Align2::CENTER_CENTER, icons::PLUS, font(13.0), if btn.hovered() { p.on_primary } else { p.text });
                if btn.on_hover_text("Adicionar transição (dissolver)").clicked() {
                    add_trans = Some((id, TransKind::Dissolve));
                }
            }
        }
        if let Some((id, kind)) = add_trans {
            egui::DragAndDrop::clear_payload(&ctx);
            if let Some(it) = self.project.item_mut(id) {
                let d = it.transition.map(|t| t.duration).unwrap_or(SEC);
                it.transition = Some(Transition { kind, duration: d });
            }
            self.select(id, false);
            self.insp_tab = super::InspTab::Animate;
        }

        // vão sob o mouse: botão para remover
        if self.tl.drag.is_none() {
            if let Some(h) = hover.filter(|h| lanes.contains(*h)) {
                if let Hit::Gap { track, a, b } = hit_at(self, h) {
                    let y = y_of(track);
                    let gr = Rect::from_min_max(Pos2::new(x_of(a).max(lanes.left()), y + 3.0), Pos2::new(x_of(b).min(lanes.right()), y + th - 3.0));
                    if gr.width() >= 30.0 {
                        lane_painter.rect(gr, CornerRadius::same(8), theme::state_layer(p.text, 0.04), Stroke::new(1.0_f32, p.outline_soft), StrokeKind::Inside);
                        let br = Rect::from_center_size(gr.center(), Vec2::splat(28.0));
                        let btn = ui.interact(br, ui.id().with(("gap", track, a)), Sense::click());
                        let col = if btn.hovered() { p.danger } else { p.text_muted };
                        lane_painter.circle_filled(br.center(), 14.0, if btn.hovered() { theme::state_layer(p.danger, 0.15) } else { p.surface_high });
                        lane_painter.text(br.center(), Align2::CENTER_CENTER, icons::TRASH, font(14.0), col);
                        if btn.on_hover_text(format!("Remover este vão ({})", fmt_len(b - a))).clicked() {
                            self.project.close_gap(track, a);
                        }
                    }
                }
            }
        }

        // arquivo da biblioteca sendo arrastado
        if let Some(payload) = egui::DragAndDrop::payload::<AssetDrag>(&ctx) {
            if let Some(pos) = hover.filter(|h| lanes.contains(*h)) {
                let asset = payload.0;
                let len = self
                    .project
                    .asset(asset)
                    .map(|a| if a.kind == AssetKind::Image { DEFAULT_STILL } else { a.duration })
                    .unwrap_or(DEFAULT_STILL);
                let mut t = t_of(pos.x).max(0);
                if snap {
                    let mut best: Option<(f32, i64)> = None;
                    for c in candidates(&self.project, &[], playhead) {
                        for edge in [t, t + len] {
                            let d = ((c - edge) as f64 / SEC as f64 * pps).abs() as f32;
                            if d < SNAP_PX && best.is_none_or(|b| d < b.0) {
                                best = Some((d, t + (c - edge)));
                            }
                        }
                    }
                    if let Some((_, nt)) = best {
                        t = nt.max(0);
                    }
                }
                let ti = track_of(pos.y).clamp(0, n as i32) as usize;
                let y = y_of(ti);
                let gr = Rect::from_min_max(Pos2::new(x_of(t), y + 3.0), Pos2::new(x_of(t + len), y + th - 3.0));
                lane_painter.rect(gr, CornerRadius::same(8), theme::state_layer(p.primary, 0.25), Stroke::new(2.0_f32, p.primary), StrokeKind::Inside);
                if ctx.input(|i| i.pointer.any_released()) {
                    egui::DragAndDrop::clear_payload(&ctx);
                    if let Some(it) = self.project.item_for_asset(asset, t) {
                        let id = it.id;
                        self.project.place(it, ti);
                        self.sel = vec![id];
                    }
                }
            }
        }

        for (seg, st) in overlay {
            lane_painter.line_segment(seg, st);
        }
        // marcadores e entrada/saída atravessando as trilhas
        for m in &self.project.markers {
            let x = x_of(m.time);
            if x >= lanes.left() && x <= lanes.right() {
                let c = MARKER_COLORS[m.color as usize % MARKER_COLORS.len()];
                lane_painter.line_segment([Pos2::new(x, lanes.top()), Pos2::new(x, lanes.bottom())], Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(c[0], c[1], c[2], 110)));
            }
        }
        for t in [self.project.mark_in, self.project.mark_out].into_iter().flatten() {
            let x = x_of(t);
            lane_painter.line_segment([Pos2::new(x, lanes.top()), Pos2::new(x, lanes.bottom())], Stroke::new(1.0_f32, theme::state_layer(p.primary, 0.45)));
        }
        // linha de encaixe
        if let Some(at) = self.tl.snap_line {
            let x = x_of(at);
            lane_painter.line_segment([Pos2::new(x, lanes.top()), Pos2::new(x, lanes.bottom())], Stroke::new(1.5_f32, p.warning));
        }
        // ponto de inserção na trilha principal
        if let Some(at) = self.tl.insert_line {
            let x = x_of(at);
            let y = y_of(main_ti);
            lane_painter.line_segment([Pos2::new(x, y - 2.0), Pos2::new(x, y + th + 2.0)], Stroke::new(3.0_f32, p.primary));
            lane_painter.circle_filled(Pos2::new(x, y - 2.0), 4.0, p.primary);
            lane_painter.circle_filled(Pos2::new(x, y + th + 2.0), 4.0, p.primary);
        }

        // cabeçalhos das trilhas
        // 0 = esconder, 1 = silenciar, 2 = travar
        let mut toggles: Vec<(usize, u8)> = Vec::new();
        for (ti, tr) in self.project.tracks.iter().enumerate() {
            let y = y_of(ti);
            if y > lanes.bottom() || y + th < lanes.top() {
                continue;
            }
            let hr = Rect::from_min_max(Pos2::new(area.left(), y), Pos2::new(lanes.left() - 4.0, y + th));
            if ti == main_ti {
                // marca da trilha principal
                let mr = Rect::from_min_max(Pos2::new(hr.left(), y + 4.0), Pos2::new(hr.left() + 3.0, y + th - 4.0));
                if mr.bottom() > lanes.top() {
                    head_painter.rect_filled(mr, CornerRadius::same(2), p.primary);
                }
            }
            {
                let r = Rect::from_min_size(Pos2::new(hr.right() - 28.0, hr.center().y - 14.0), Vec2::splat(28.0));
                if r.bottom() > lanes.top() + 4.0 {
                    let b = ui.interact(r, ui.id().with(("lock", tr.id)), Sense::click());
                    let col = if tr.locked { p.warning } else if b.hovered() { p.text } else { theme::state_layer(p.text_muted, 0.7) };
                    head_painter.text(r.center(), Align2::CENTER_CENTER, if tr.locked { icons::LOCK } else { icons::LOCK_OPEN }, font(15.0), col);
                    let main_note = if ti == main_ti { "\nEsta é a trilha principal (vídeo de base)." } else { "" };
                    let tip = if tr.locked { "Destravar a trilha" } else { "Travar a trilha: os itens dela não podem ser selecionados nem mudados" };
                    if b.on_hover_text(format!("{tip}{main_note}")).clicked() {
                        toggles.push((ti, 2));
                    }
                }
            }
            let visual = tr.items.iter().any(|i| i.is_visual());
            let audio = tr.items.iter().any(|i| i.has_audio_part());
            let mut x = hr.left() + 2.0;
            if visual {
                let r = Rect::from_min_size(Pos2::new(x, hr.center().y - 14.0), Vec2::splat(28.0));
                if r.bottom() > lanes.top() + 4.0 {
                    let b = ui.interact(r, ui.id().with(("hide", tr.id)), Sense::click());
                    let col = if tr.hidden { p.danger } else if b.hovered() { p.text } else { p.text_muted };
                    head_painter.text(r.center(), Align2::CENTER_CENTER, if tr.hidden { icons::EYE_OFF } else { icons::EYE }, font(15.0), col);
                    if b.on_hover_text(if tr.hidden { "Mostrar a trilha" } else { "Esconder a trilha" }).clicked() {
                        toggles.push((ti, 0));
                    }
                }
                x += 28.0;
            }
            if audio {
                let r = Rect::from_min_size(Pos2::new(x, hr.center().y - 14.0), Vec2::splat(28.0));
                if r.bottom() > lanes.top() + 4.0 {
                    let b = ui.interact(r, ui.id().with(("mute", tr.id)), Sense::click());
                    let col = if tr.muted { p.danger } else if b.hovered() { p.text } else { p.text_muted };
                    head_painter.text(r.center(), Align2::CENTER_CENTER, if tr.muted { icons::VOLUME_OFF } else { icons::VOLUME }, font(15.0), col);
                    if b.on_hover_text(if tr.muted { "Ligar o som da trilha" } else { "Silenciar a trilha" }).clicked() {
                        toggles.push((ti, 1));
                    }
                }
            }
        }
        for (ti, what) in toggles {
            let tr = &mut self.project.tracks[ti];
            match what {
                0 => tr.hidden = !tr.hidden,
                1 => tr.muted = !tr.muted,
                _ => {
                    tr.locked = !tr.locked;
                    if tr.locked {
                        let ids: Vec<u64> = tr.items.iter().map(|i| i.id).collect();
                        self.sel.retain(|id| !ids.contains(id));
                    }
                }
            }
        }

        if self.project.is_empty() {
            let c = Pos2::new(lanes.center().x, lanes.top() + th * 0.5);
            lane_painter.text(c, Align2::CENTER_CENTER, "Arraste vídeos, fotos e músicas para cá", font(13.5), p.text_muted);
        }

        // cursor de reprodução
        let px = x_of(self.playhead);
        if px >= lanes.left() - 1.0 && px <= lanes.right() {
            let full = ui.painter_at(Rect::from_min_max(Pos2::new(lanes.left() - 8.0, ruler.top()), area.max));
            full.line_segment([Pos2::new(px, ruler.top() + 6.0), Pos2::new(px, lanes.bottom())], Stroke::new(2.0_f32, p.primary));
            let head = vec![Pos2::new(px - 7.0, ruler.top() + 2.0), Pos2::new(px + 7.0, ruler.top() + 2.0), Pos2::new(px + 7.0, ruler.top() + 12.0), Pos2::new(px, ruler.top() + 19.0), Pos2::new(px - 7.0, ruler.top() + 12.0)];
            full.add(egui::Shape::convex_polygon(head, p.primary, Stroke::NONE));
        }

        // menu de contexto
        let menu_hit = self.tl.menu_hit;
        resp.context_menu(|ui| {
            ui.set_min_width(250.0);
            let Some((hit, at)) = menu_hit else {
                ui.close();
                return;
            };
            match hit {
                Hit::Item { id, .. } => {
                    let it = self.project.item(id).cloned();
                    let inside = it.as_ref().is_some_and(|i| i.start < self.playhead && self.playhead < i.end());
                    if self.menu_action(ui, icons::SCISSORS, "Dividir no cursor", Action::Split, inside) {
                        self.run(&ctx, Action::Split);
                        ui.close();
                    }
                    if self.menu_action(ui, icons::ARROW_BAR_TO_LEFT, "Dividir e apagar a parte da esquerda", Action::SplitDeleteLeft, inside) {
                        self.run(&ctx, Action::SplitDeleteLeft);
                        ui.close();
                    }
                    if self.menu_action(ui, icons::ARROW_BAR_TO_RIGHT, "Dividir e apagar a parte da direita", Action::SplitDeleteRight, inside) {
                        self.run(&ctx, Action::SplitDeleteRight);
                        ui.close();
                    }
                    ui.separator();
                    if self.menu_action(ui, icons::COPY_PLUS, "Duplicar", Action::Duplicate, true) {
                        self.run(&ctx, Action::Duplicate);
                        ui.close();
                    }
                    if self.menu_action(ui, icons::COPY, "Copiar", Action::Copy, true) {
                        self.run(&ctx, Action::Copy);
                        ui.close();
                    }
                    if self.menu_action(ui, icons::CUT, "Recortar", Action::Cut, true) {
                        self.run(&ctx, Action::Cut);
                        ui.close();
                    }
                    if it.as_ref().is_some_and(|i| matches!(i.kind, ItemKind::Media { video: true, audio: true, .. })) && widgets::menu_item(ui, icons::MUSIC, "Separar o áudio").clicked() {
                        if let Some(nid) = self.project.detach_audio(id) {
                            self.sel = vec![nid];
                        }
                        ui.close();
                    }
                    if self.project.can_restore_audio(id) && self.menu_action(ui, icons::MUSIC_PLUS, "Recuperar o áudio", Action::RestoreAudio, true) {
                        self.sel = vec![id];
                        self.run(&ctx, Action::RestoreAudio);
                        ui.close();
                    }
                    let video = it.as_ref().is_some_and(|i| matches!(i.kind, ItemKind::Media { video: true, .. }));
                    if video {
                        if self.menu_action(ui, icons::SNOWFLAKE, "Congelar quadro (no cursor)", Action::FreezeFrame, true) {
                            self.sel = vec![id];
                            if !it.as_ref().is_some_and(|i| i.start <= self.playhead && self.playhead < i.end()) {
                                self.seek(at);
                            }
                            self.run(&ctx, Action::FreezeFrame);
                            ui.close();
                        }
                        let rev = it.as_ref().is_some_and(|i| i.reverse_of.is_some());
                        let busy = self.reverse_job.is_some();
                        if self.menu_action(ui, icons::ARROW_BACK_UP, if rev { "Voltar a tocar para a frente" } else { "Reverter (de trás para frente)" }, Action::Reverse, !busy) {
                            self.sel = vec![id];
                            self.run(&ctx, Action::Reverse);
                            ui.close();
                        }
                    }
                    if self.sel.len() > 1 && self.menu_action(ui, icons::LINK, "Agrupar", Action::Group, true) {
                        self.run(&ctx, Action::Group);
                        ui.close();
                    }
                    if it.as_ref().is_some_and(|i| i.group.is_some()) && self.menu_action(ui, icons::UNLINK, "Desagrupar", Action::Ungroup, true) {
                        self.run(&ctx, Action::Ungroup);
                        ui.close();
                    }
                    if self.menu_action(ui, icons::STACK, "Criar composto", Action::MakeCompound, true) {
                        self.run(&ctx, Action::MakeCompound);
                        ui.close();
                    }
                    if it.as_ref().is_some_and(|i| i.compound().is_some()) {
                        if self.menu_action(ui, icons::STACK, "Abrir composto", Action::EnterCompound, true) {
                            self.enter_compound(Some(id));
                            ui.close();
                        }
                        if self.menu_action(ui, icons::STACK, "Desfazer composto", Action::BreakCompound, true) {
                            self.sel = vec![id];
                            self.run(&ctx, Action::BreakCompound);
                            ui.close();
                        }
                    }
                    let main = self.project.main_track();
                    let movable = self.project.magnetic && !self.project.tracks[main].locked && self.sel.iter().all(|id| self.project.item(*id).is_some_and(|i| i.is_base()));
                    let on_main = self.sel.iter().all(|id| self.project.find(*id).is_some_and(|(t, _)| t == main));
                    if movable && !on_main && widgets::menu_item(ui, icons::STACK, "Pôr na trilha principal").clicked() {
                        let s = self.sel.clone();
                        self.project.move_to_main(&s, at);
                        ui.close();
                    }
                    ui.separator();
                    if self.menu_action(ui, icons::TRASH, "Excluir", Action::Delete, true) {
                        self.run(&ctx, Action::Delete);
                        ui.close();
                    }
                    if !self.project.ripple && self.menu_action(ui, icons::RIPPLE, "Excluir e puxar os seguintes", Action::RippleDelete, true) {
                        self.run(&ctx, Action::RippleDelete);
                        ui.close();
                    }
                }
                Hit::Gap { track, a, b } => {
                    if widgets::menu_item(ui, icons::ARROW_BAR_TO_LEFT, &format!("Remover este vão ({})", fmt_len(b - a))).clicked() {
                        self.project.close_gap(track, a);
                        ui.close();
                    }
                    if widgets::menu_item(ui, icons::BROOM, "Remover os vãos do vídeo").clicked() {
                        self.close_all_gaps();
                        ui.close();
                    }
                    if self.menu_action(ui, icons::CLIPBOARD_TEXT, "Colar aqui", Action::Paste, !self.clipboard.is_empty()) {
                        self.playhead = at;
                        self.paste();
                        ui.close();
                    }
                }
                Hit::Trans { id, .. } => {
                    if widgets::menu_item(ui, icons::ARROWS_EXCHANGE, "Trocar a transição…").clicked() {
                        self.select(id, false);
                        self.insp_tab = super::InspTab::Animate;
                        ui.close();
                    }
                    if widgets::menu_item(ui, icons::TRASH, "Remover a transição").clicked() {
                        if let Some(it) = self.project.item_mut(id) {
                            it.transition = None;
                        }
                        ui.close();
                    }
                }
                Hit::Empty => {
                    if self.menu_action(ui, icons::BOOKMARK_PLUS, "Adicionar marcador no cursor", Action::AddMarker, true) {
                        self.run(&ctx, Action::AddMarker);
                        ui.close();
                    }
                    if self.menu_action(ui, icons::CLIPBOARD_TEXT, "Colar aqui", Action::Paste, !self.clipboard.is_empty()) {
                        self.seek(at);
                        self.paste();
                        ui.close();
                    }
                    if widgets::menu_item(ui, icons::BROOM, "Remover os vãos do vídeo").clicked() {
                        self.close_all_gaps();
                        ui.close();
                    }
                    if self.menu_action(ui, icons::SELECT_ALL, "Selecionar tudo", Action::SelectAll, true) {
                        self.run(&ctx, Action::SelectAll);
                        ui.close();
                    }
                }
            }
        });
        self.marker_popup(&ctx, p);
    }
}

impl Editor {
    /// Janelinha de edição do marcador (nota, cor, duração, excluir).
    fn marker_popup(&mut self, ctx: &egui::Context, p: &theme::Palette) {
        let Some(id) = self.tl.marker_edit else { return };
        let Some(m) = self.project.markers.iter().find(|m| m.id == id).cloned() else {
            self.tl.marker_edit = None;
            return;
        };
        // acima da régua (abaixo dela ficaria por cima das trilhas e da própria régua)
        let pos = self.tl.marker_pos + Vec2::new(-20.0, -RULER_H - 6.0);
        // o campo de texto consome o Esc: lê antes de desenhá-lo
        let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut close = false;
        let mut delete = false;
        let area = egui::Area::new(egui::Id::new(("marker-edit", id))).order(egui::Order::Foreground).fixed_pos(pos).pivot(Align2::LEFT_BOTTOM).constrain(true).show(ctx, |ui| {
            egui::Frame::new().fill(p.surface_high).stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(14)).inner_margin(12.0).shadow(egui::epaint::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(60) }).show(ui, |ui| {
                ui.set_width(260.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} Marcador em {}", icons::BOOKMARK, fmt_time(m.time))).font(font_semibold(13.0)).color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::icon_button_sized(ui, icons::X, "Fechar", 26.0, None).clicked() {
                            close = true;
                        }
                    });
                });
                ui.add_space(4.0);
                let mut note = m.note.clone();
                let te = ui.add(egui::TextEdit::multiline(&mut note).hint_text("Nota (vira o nome do capítulo ao exportar)").desired_rows(2).desired_width(f32::INFINITY).font(font(13.0)));
                if self.tl.marker_edit == Some(id) && ui.memory(|mem| mem.focused().is_none()) && m.note.is_empty() {
                    te.request_focus();
                }
                ui.add_space(6.0);
                let mut color = m.color;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (k, c) in MARKER_COLORS.iter().enumerate() {
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                        let col = Color32::from_rgb(c[0], c[1], c[2]);
                        ui.painter().circle_filled(r.center(), 9.0, col);
                        if color as usize == k {
                            ui.painter().circle_stroke(r.center(), 11.0, Stroke::new(2.0_f32, p.text));
                        }
                        if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            color = k as u8;
                        }
                    }
                });
                ui.add_space(6.0);
                let mut secs = m.duration as f64 / SEC as f64;
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Duração").font(font(12.5)).color(p.text_muted));
                    ui.add(egui::DragValue::new(&mut secs).range(0.0..=3600.0).speed(0.05).max_decimals(2).suffix(" s"));
                    ui.label(RichText::new("(0 = ponto)").font(font(11.5)).color(p.text_muted));
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::button_small(ui, BtnKind::Text, Some(icons::TRASH), "Excluir").clicked() {
                        delete = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::button_small(ui, BtnKind::Tonal, None, "Pronto").clicked() {
                            close = true;
                        }
                    });
                });
                if let Some(mm) = self.project.marker_mut(id) {
                    if mm.note != note {
                        mm.note = note;
                    }
                    mm.color = color;
                    let d = (secs * SEC as f64).round() as i64;
                    if mm.duration != d {
                        mm.duration = d.max(0);
                    }
                }
            });
        });
        // clique fora ou Esc fecha
        let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|q| !area.response.rect.contains(q)));
        let near_marker = ctx.input(|i| i.pointer.interact_pos()).is_some_and(|q| (q.x - self.tl.marker_pos.x).abs() < 8.0 && q.y < self.tl.marker_pos.y && q.y > self.tl.marker_pos.y - RULER_H);
        if esc || (outside && !near_marker) {
            close = true;
        }
        if delete {
            self.project.remove_marker(id);
            close = true;
        }
        if close {
            self.tl.marker_edit = None;
        }
    }
}

/// Deslocamento vertical da marca de transição (abaixo do rótulo).
const TRANS_DY: f32 = 6.0;

/// Extremos (x) da marca de uma transição de duração `d` centrada no corte `x`.
fn trans_rect_x(x: f32, d: i64, pps: f64) -> (f32, f32) {
    let w = ((d as f64 / SEC as f64 * pps) as f32).max(22.0);
    (x - w / 2.0, x + w / 2.0)
}

/// Início e fim do conjunto de itens.
fn span(p: &Project, ids: &[u64]) -> (i64, i64) {
    let its: Vec<&Item> = ids.iter().filter_map(|id| p.item(*id)).collect();
    (its.iter().map(|i| i.start).min().unwrap_or(0), its.iter().map(|i| i.end()).max().unwrap_or(0))
}

/// Pontos onde dá para grudar: bordas dos outros itens, o cursor, o zero,
/// os marcadores e as marcas de entrada/saída.
fn candidates(p: &Project, skip: &[u64], playhead: i64) -> Vec<i64> {
    let mut v = vec![0, playhead];
    // marcadores e entrada/saída
    for m in &p.markers {
        v.push(m.time);
        if m.duration > 0 {
            v.push(m.time + m.duration);
        }
    }
    v.extend(p.mark_in);
    v.extend(p.mark_out);
    for t in &p.tracks {
        for i in &t.items {
            if !skip.contains(&i.id) {
                v.push(i.start);
                v.push(i.end());
                // keyframes dos outros clipes
                v.extend(i.key_times().into_iter().filter(|k| *k > 0 && *k < i.duration()).map(|k| i.start + k));
            }
        }
    }
    v
}

/// Ajusta o deslocamento para uma das `edges` (+dt) cair num ponto de encaixe.
fn snap_delta(p: &Project, ids: &[u64], edges: &[i64], dt: i64, playhead: i64, pps: f64) -> Option<(i64, i64)> {
    let mut best: Option<(f32, i64, i64)> = None;
    for c in candidates(p, ids, playhead) {
        for e in edges {
            let d = ((c - (e + dt)) as f64 / SEC as f64 * pps).abs() as f32;
            if d < SNAP_PX && best.is_none_or(|b| d < b.0) {
                best = Some((d, c - e, c));
            }
        }
    }
    best.map(|(_, d, at)| (d, at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_snap() {
        assert_eq!(ruler_step(100.0), 1.0);
        assert_eq!(ruler_step(10.0), 10.0);
        let mut p = Project::new("t");
        let id = p.id();
        p.place(Item::new(id, 0, ItemKind::Text { text: "a".into(), style: Default::default(), duration: 2 * SEC }), 0);
        let id2 = p.id();
        p.place(Item::new(id2, 3 * SEC, ItemKind::Text { text: "b".into(), style: Default::default(), duration: SEC }), 0);
        // arrastando o segundo para 2,05 s: gruda no fim do primeiro (2 s)
        let r = snap_delta(&p, &[id2], &[3 * SEC], -(SEC - 50_000), 10 * SEC, 100.0);
        assert_eq!(r, Some((-SEC, 2 * SEC)));
        assert_eq!(span(&p, &[id, id2]), (0, 4 * SEC));
    }
}
