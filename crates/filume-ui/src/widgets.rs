//! Componentes Material 3 Expressive compartilhados pelos apps FiLume.

use crate::theme::{self, font, font_semibold, mix, Palette};
use egui::{
    Align2, Color32, CornerRadius, Frame, Margin, Rect, Response, RichText, Sense, Shadow, Stroke, StrokeKind, Ui,
    Vec2, WidgetText,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BtnKind {
    /// Ação principal (pílula preenchida, cor primária).
    Filled,
    /// Ação secundária em contêiner tonal.
    Tonal,
    /// Contorno.
    Outlined,
    /// Somente texto.
    Text,
    /// Destrutiva.
    Danger,
}

fn anim(ui: &Ui, id: egui::Id, on: bool) -> f32 {
    ui.ctx().animate_bool_with_time(id, on, 0.12)
}

/// Raio animado da forma: pílula em repouso, "aperta" ao pressionar (morph M3 Expressive).
fn morph_radius(ui: &Ui, id: egui::Id, h: f32, pressed: bool) -> f32 {
    let motion = ui.style().animation_time > 0.0;
    let t = if motion { ui.ctx().animate_bool_with_time(id, pressed, 0.09) } else { pressed as u8 as f32 };
    let full = h / 2.0;
    full - t * (full - (h * 0.25).max(8.0))
}

/// Botão em pílula (M3 Expressive).
pub fn button(ui: &mut Ui, kind: BtnKind, icon: Option<&str>, label: &str) -> Response {
    button_sized(ui, kind, icon, label, 40.0, true)
}

pub fn button_small(ui: &mut Ui, kind: BtnKind, icon: Option<&str>, label: &str) -> Response {
    button_sized(ui, kind, icon, label, 32.0, true)
}

pub fn button_enabled(ui: &mut Ui, kind: BtnKind, icon: Option<&str>, label: &str, enabled: bool) -> Response {
    button_sized(ui, kind, icon, label, 40.0, enabled)
}

pub fn button_sized(ui: &mut Ui, kind: BtnKind, icon: Option<&str>, label: &str, h: f32, enabled: bool) -> Response {
    let p = theme::palette(ui.ctx());
    let fsize = if h >= 40.0 { 14.5 } else { 13.5 };
    let galley_label = ui.painter().layout_no_wrap(label.to_owned(), font_semibold(fsize), Color32::WHITE);
    let icon_galley = icon.map(|i| ui.painter().layout_no_wrap(i.to_owned(), font(fsize + 4.0), Color32::WHITE));
    let pad = if kind == BtnKind::Text { 12.0 } else if h >= 40.0 { 24.0 } else { 16.0 };
    let gap = if icon.is_some() && !label.is_empty() { 8.0 } else { 0.0 };
    let icon_w = icon_galley.as_ref().map_or(0.0, |g| g.size().x);
    let w = pad * 2.0 + icon_w + gap + galley_label.size().x;
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w.max(h), h), sense);
    if ui.is_rect_visible(rect) {
        let hover = anim(ui, resp.id.with("h"), enabled && resp.hovered());
        let down = enabled && resp.is_pointer_button_down_on();
        let (bg, fg, stroke) = match kind {
            BtnKind::Filled => (p.primary, p.on_primary, Stroke::NONE),
            BtnKind::Tonal => (p.secondary_container, p.on_secondary_container, Stroke::NONE),
            BtnKind::Outlined => (Color32::TRANSPARENT, p.text_muted, Stroke::new(1.0_f32, p.outline)),
            BtnKind::Text => (Color32::TRANSPARENT, p.primary, Stroke::NONE),
            BtnKind::Danger => (p.danger, p.on_danger, Stroke::NONE),
        };
        let fg = if kind == BtnKind::Outlined { p.text } else { fg };
        let layer = theme::state_layer(fg, hover * 0.08 + down as u8 as f32 * 0.10);
        let (mut fill, mut fg) = (bg, fg);
        if !enabled {
            fill = if bg == Color32::TRANSPARENT { Color32::TRANSPARENT } else { theme::state_layer(p.text, 0.12) };
            fg = theme::state_layer(p.text, 0.38);
        }
        let radius = morph_radius(ui, resp.id.with("m"), h, down);
        let cr = CornerRadius::same(radius.round() as u8);
        let stroke = if enabled { stroke } else { Stroke::new(stroke.width, theme::state_layer(p.text, 0.12)) };
        ui.painter().rect(rect, cr, fill, stroke, StrokeKind::Inside);
        if enabled {
            ui.painter().rect_filled(rect, cr, layer);
        }
        let mut x = rect.center().x - (w - pad * 2.0) / 2.0;
        if let Some(g) = icon_galley {
            ui.painter().galley_with_override_text_color(egui::pos2(x, rect.center().y - g.size().y / 2.0), g.clone(), fg);
            x += g.size().x + gap;
        }
        ui.painter().galley_with_override_text_color(
            egui::pos2(x, rect.center().y - galley_label.size().y / 2.0),
            galley_label,
            fg,
        );
    }
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Botão só com ícone (forma circular que vira "squircle" ao pressionar).
pub fn icon_button(ui: &mut Ui, icon: &str, tooltip: &str) -> Response {
    icon_button_sized(ui, icon, tooltip, 40.0, None)
}

pub fn icon_button_sized(ui: &mut Ui, icon: &str, tooltip: &str, size: f32, color: Option<Color32>) -> Response {
    let p = theme::palette(ui.ctx());
    let enabled = ui.is_enabled();
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = anim(ui, resp.id.with("h"), resp.hovered());
        let down = resp.is_pointer_button_down_on();
        let fg = color.unwrap_or(p.text_muted);
        let r = morph_radius(ui, resp.id.with("m"), size, down);
        ui.painter().rect_filled(rect, CornerRadius::same(r as u8), theme::state_layer(p.text, hover * 0.08 + down as u8 as f32 * 0.1));
        let fg = if enabled { fg } else { theme::state_layer(p.text, 0.38) };
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, font(size * 0.5), fg);
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Grupo de botões segmentados (M3) — como "USB | Rede" ou "150 | 200 | 300 dpi".
/// Retorna `true` se o valor mudou.
pub fn segmented<T: PartialEq + Clone>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    segmented_ex(ui, value, options.iter().map(|(v, l)| (v.clone(), None, *l, "")).collect(), 40.0, true)
}

/// Variante com ícones (sem rótulo) e dica.
pub fn segmented_icons<T: PartialEq + Clone>(ui: &mut Ui, value: &mut T, options: &[(T, &str, &str)]) -> bool {
    segmented_ex(ui, value, options.iter().map(|(v, i, t)| (v.clone(), Some(*i), "", *t)).collect(), 40.0, true)
}

pub fn segmented_ex<T: PartialEq + Clone>(
    ui: &mut Ui,
    value: &mut T,
    options: Vec<(T, Option<&str>, &str, &str)>,
    h: f32,
    enabled: bool,
) -> bool {
    let p = theme::palette(ui.ctx());
    let n = options.len();
    if n == 0 {
        return false;
    }
    let galleys: Vec<_> = options
        .iter()
        .map(|(_, icon, label, _)| {
            let text = match (icon, label.is_empty()) {
                (Some(i), true) => i.to_string(),
                (Some(i), false) => format!("{i}  {label}"),
                (None, _) => label.to_string(),
            };
            let f = if icon.is_some() && label.is_empty() { font(19.0) } else { font_semibold(13.5) };
            ui.painter().layout_no_wrap(text, f, Color32::WHITE)
        })
        .collect();
    // M3: segmentos só de texto têm a mesma largura e mostram ✓ no selecionado.
    let checks = label_only(&options);
    let mut widths: Vec<f32> = if checks {
        let m = galleys.iter().map(|g| g.size().x).fold(0.0, f32::max);
        vec![(m + 32.0 + 22.0).max(72.0); n]
    } else {
        galleys.iter().map(|g| (g.size().x + 32.0).max(56.0)).collect()
    };
    let mut total: f32 = widths.iter().sum();
    // não passa da largura disponível: os segmentos encolhem por igual
    let avail = ui.available_width();
    if total > avail && avail > 0.0 {
        let k = avail / total;
        widths.iter_mut().for_each(|w| *w *= k);
        total = avail;
    }
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total, h), Sense::hover());
    let radius = (h / 2.0) as u8;
    let mut changed = false;
    let mut x = rect.left();
    for (i, (val, _, _, tip)) in options.iter().enumerate() {
        let seg = Rect::from_min_size(egui::pos2(x, rect.top()), Vec2::new(widths[i], h));
        x += widths[i];
        let id = ui.id().with(("seg", i, rect.min.x as i32, rect.min.y as i32));
        let resp = ui.interact(seg, id, if enabled { Sense::click() } else { Sense::hover() });
        let selected = *value == *val;
        let t = anim(ui, id.with("s"), selected);
        let hover = anim(ui, id.with("h"), enabled && resp.hovered());
        let cr = CornerRadius {
            nw: if i == 0 { radius } else { 0 },
            sw: if i == 0 { radius } else { 0 },
            ne: if i == n - 1 { radius } else { 0 },
            se: if i == n - 1 { radius } else { 0 },
        };
        if t > 0.0 {
            ui.painter().rect_filled(seg, cr, theme::mix(Color32::TRANSPARENT, p.secondary_container, t));
        }
        if hover > 0.0 {
            ui.painter().rect_filled(seg, cr, theme::state_layer(p.text, hover * 0.08));
        }
        if i > 0 {
            ui.painter().vline(seg.left(), seg.y_range(), Stroke::new(1.0_f32, p.outline));
        }
        let fg = if !enabled {
            theme::state_layer(p.text, 0.38)
        } else {
            mix(p.text, p.on_secondary_container, t)
        };
        let g = galleys[i].clone();
        let shift = if checks { 10.0 * t } else { 0.0 };
        if checks && t > 0.01 {
            let c = seg.center() + Vec2::new(-g.size().x / 2.0 - 10.0 + shift - 4.0, 0.0);
            ui.painter().text(c, Align2::CENTER_CENTER, crate::icons::CHECK, font(16.0), theme::mix(Color32::TRANSPARENT, fg, t));
        }
        ui.painter().galley_with_override_text_color(seg.center() - g.size() / 2.0 + Vec2::new(shift, 0.0), g, fg);
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let resp = if tip.is_empty() { resp } else { resp.on_hover_text(*tip) };
        if resp.clicked() && !selected {
            *value = val.clone();
            changed = true;
        }
    }
    ui.painter().rect_stroke(rect, CornerRadius::same(radius), Stroke::new(1.0_f32, p.outline), StrokeKind::Inside);
    changed
}

fn label_only<T>(o: &[(T, Option<&str>, &str, &str)]) -> bool {
    o.iter().all(|x| x.1.is_none())
}

/// Caixa de seleção M3 com rótulo e texto de apoio opcional.
pub fn checkbox(ui: &mut Ui, value: &mut bool, label: &str, support: Option<&str>) -> Response {
    let p = theme::palette(ui.ctx());
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font(14.5), p.text);
    let sub = support.map(|s| ui.painter().layout(s.to_owned(), font(12.5), p.text_muted, ui.available_width() - 56.0));
    let h = 40.0f32.max(galley.size().y + sub.as_ref().map_or(0.0, |g| g.size().y + 2.0) + 8.0);
    let w = 52.0 + galley.size().x.max(sub.as_ref().map_or(0.0, |g| g.size().x));
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }
    let t = anim(ui, resp.id.with("c"), *value);
    let hover = anim(ui, resp.id.with("h"), resp.hovered());
    let c = egui::pos2(rect.left() + 20.0, rect.top() + 20.0);
    ui.painter().circle_filled(c, 20.0, theme::state_layer(if *value { p.primary } else { p.text }, hover * 0.08));
    let b = Rect::from_center_size(c, Vec2::splat(18.0));
    if t > 0.0 {
        ui.painter().rect_filled(b, CornerRadius::same(3), theme::mix(Color32::TRANSPARENT, p.primary, t));
    }
    if t < 1.0 {
        ui.painter().rect_stroke(b, CornerRadius::same(3), Stroke::new(2.0_f32, theme::mix(p.text_muted, p.primary, t)), StrokeKind::Inside);
    }
    if t > 0.3 {
        let s = Stroke::new(2.2_f32, theme::mix(Color32::TRANSPARENT, p.on_primary, t));
        let pts = [c + Vec2::new(-4.5, 0.2), c + Vec2::new(-1.2, 3.6), c + Vec2::new(5.0, -3.4)];
        ui.painter().line_segment([pts[0], pts[1]], s);
        ui.painter().line_segment([pts[1], pts[2]], s);
    }
    let tx = rect.left() + 52.0;
    let ty = if sub.is_some() { rect.top() + 6.0 } else { c.y - galley.size().y / 2.0 };
    ui.painter().galley(egui::pos2(tx, ty), galley.clone(), p.text);
    if let Some(sg) = sub {
        ui.painter().galley(egui::pos2(tx, ty + galley.size().y + 2.0), sg, p.text_muted);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Campo de texto contornado (M3 outlined text field).
pub fn text_field(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    let p = theme::palette(ui.ctx());
    let h = 50.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, h), Sense::hover());
    let inner = rect.shrink2(Vec2::new(16.0, 0.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let resp = child.add(
        egui::TextEdit::singleline(text)
            .frame(false)
            .font(font(15.5))
            .hint_text(RichText::new(hint).color(p.text_muted).font(font(15.5)))
            .desired_width(inner.width())
            .vertical_align(egui::Align::Center),
    );
    let focus = anim(ui, resp.id.with("f"), resp.has_focus());
    let hover = resp.hovered();
    let stroke = if focus > 0.0 {
        Stroke::new(1.0 + focus, theme::mix(p.outline, p.primary, focus))
    } else {
        Stroke::new(1.0_f32, if hover { p.text } else { p.outline })
    };
    ui.painter().rect_stroke(rect, CornerRadius::same(12), stroke, StrokeKind::Inside);
    resp
}

/// Controle deslizante M3 Expressive: trilha espessa e alça circular.
pub fn slider(ui: &mut Ui, value: &mut f32, range: std::ops::RangeInclusive<f32>, width: f32) -> Response {
    let p = theme::palette(ui.ctx());
    let h = 32.0;
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(width.max(60.0), h), Sense::click_and_drag());
    let (lo, hi) = (*range.start(), *range.end());
    let track = rect.shrink2(Vec2::new(12.0, 0.0));
    if let Some(pos) = resp.interact_pointer_pos() {
        if resp.dragged() || resp.clicked() {
            let t = ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0);
            let nv = lo + t * (hi - lo);
            if (nv - *value).abs() > f32::EPSILON {
                *value = nv;
                resp.mark_changed();
            }
        }
    }
    let t = ((*value - lo) / (hi - lo)).clamp(0.0, 1.0);
    let x = track.left() + t * track.width();
    let cy = rect.center().y;
    let th = 8.0;
    let active = Rect::from_min_max(egui::pos2(track.left() - 4.0, cy - th / 2.0), egui::pos2(x, cy + th / 2.0));
    let inactive = Rect::from_min_max(egui::pos2(x, cy - th / 2.0), egui::pos2(track.right() + 4.0, cy + th / 2.0));
    ui.painter().rect_filled(inactive, CornerRadius::same(4), p.surface_highest);
    ui.painter().rect_filled(active, CornerRadius::same(4), p.primary);
    let grab = resp.dragged() || resp.is_pointer_button_down_on();
    let hover = anim(ui, resp.id.with("h"), resp.hovered() || grab);
    ui.painter().circle_filled(egui::pos2(x, cy), 20.0 * hover, theme::state_layer(p.primary, 0.14 * hover));
    let r = if grab { 10.0 } else { 11.0 };
    ui.painter().circle_filled(egui::pos2(x, cy), r, p.primary);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Moldura de cartão (contêiner M3).
pub fn card_frame(p: &Palette) -> Frame {
    Frame::new()
        .fill(p.surface_low)
        .stroke(Stroke::new(1.0_f32, p.outline_soft))
        .corner_radius(CornerRadius::same(20))
        .inner_margin(Margin::same(18))
}

pub fn tonal_frame(p: &Palette) -> Frame {
    Frame::new().fill(p.surface_highest).corner_radius(CornerRadius::same(16)).inner_margin(Margin::same(14))
}

/// Diálogo M3: superfície alta, cantos de 28 e sombra profunda.
pub fn dialog_frame(p: &Palette) -> Frame {
    Frame::new()
        .fill(p.surface_high)
        .corner_radius(CornerRadius::same(28))
        .inner_margin(Margin::same(24))
        .shadow(Shadow { offset: [0, 16], blur: 48, spread: 0, color: Color32::from_black_alpha(if p.dark { 140 } else { 55 }) })
}

/// Largura de um diálogo: a desejada, sem passar da janela.
pub fn modal_width(ctx: &egui::Context, desired: f32) -> f32 {
    desired.min(ctx.content_rect().width() - 72.0).max(220.0)
}

/// Altura máxima do corpo rolável de um diálogo (o resto fica para título e ações).
pub fn modal_body_height(ctx: &egui::Context, reserved: f32) -> f32 {
    (ctx.content_rect().height() - 96.0 - reserved).max(100.0)
}

/// Corpo do diálogo: cresce com o conteúdo e rola quando passaria da janela.
pub fn dialog_body<R>(ui: &mut Ui, reserved: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let h = modal_body_height(ui.ctx(), reserved);
    egui::ScrollArea::vertical()
        .id_salt("dialog-body")
        .max_height(h)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            // calha à direita: o conteúdo não encosta na barra de rolagem
            let w = (ui.available_width() - 16.0).max(0.0);
            ui.set_max_width(w);
            add(ui)
        })
        .inner
}

/// Linha de ações do diálogo (alinhada à direita, altura fixa).
/// Adicione os botões da direita para a esquerda (principal primeiro).
pub fn dialog_actions(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.add_space(20.0);
    let w = ui.available_width();
    ui.allocate_ui_with_layout(Vec2::new(w, 40.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        add(ui)
    });
}

/// Cabeçalho M3 de diálogo com ícone: ícone, título e apoio centralizados.
pub fn dialog_hero(ui: &mut Ui, icon: &str, color: Color32, title: &str, support: &str) {
    ui.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.label(RichText::new(icon).font(font(26.0)).color(color));
        ui.add_space(14.0);
        ui.label(RichText::new(title).font(font(24.0)));
        if !support.is_empty() {
            ui.add_space(12.0);
            ui.add(egui::Label::new(muted(ui, support)).wrap());
        }
    });
}

/// Título de diálogo M3 (headline) com texto de apoio opcional.
pub fn dialog_title(ui: &mut Ui, title: &str, support: Option<&str>) {
    ui.label(RichText::new(title).font(font(26.0)));
    if let Some(s) = support {
        ui.add_space(2.0);
        ui.label(muted(ui, s));
    }
}

/// Rótulo de seção (title-small).
pub fn section_label(ui: &mut Ui, text: &str) {
    let p = theme::palette(ui.ctx());
    ui.label(RichText::new(text).font(font_semibold(14.5)).color(p.text_muted));
}

pub fn title(text: &str, size: f32) -> RichText {
    RichText::new(text).font(font_semibold(size))
}

pub fn muted(ui: &Ui, text: &str) -> RichText {
    RichText::new(text).color(theme::palette(ui.ctx()).text_muted)
}

/// Rótulo em "chip"/emblema.
pub fn chip(ui: &mut Ui, text: &str, bg: Color32, fg: Color32) -> Response {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font_semibold(11.5), fg);
    let size = galley.size() + Vec2::new(16.0, 6.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same((size.y / 2.0) as u8), bg);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, fg);
    resp
}

/// Item do trilho de navegação (M3): ícone dentro de indicador em pílula + rótulo.
pub fn nav_item(ui: &mut Ui, icon: &str, label: &str, selected: bool) -> Response {
    let p = theme::palette(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(80.0, 62.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let sel = anim(ui, resp.id.with("s"), selected);
        let hover = anim(ui, resp.id.with("h"), resp.hovered());
        let pill_w = 32.0 + 24.0 * sel.max(hover);
        let pill = Rect::from_center_size(egui::pos2(rect.center().x, rect.top() + 18.0), Vec2::new(pill_w, 32.0));
        if sel > 0.0 {
            ui.painter().rect_filled(pill, CornerRadius::same(16), theme::mix(Color32::TRANSPARENT, p.secondary_container, sel));
        }
        if hover > 0.0 {
            ui.painter().rect_filled(pill, CornerRadius::same(16), theme::state_layer(p.text, hover * 0.08));
        }
        let icol = mix(p.text_muted, p.on_secondary_container, sel);
        ui.painter().text(pill.center(), Align2::CENTER_CENTER, icon, font(21.0), icol);
        let tcol = mix(p.text_muted, p.text, sel);
        let f = if selected { font_semibold(12.5) } else { font(12.5) };
        ui.painter().text(egui::pos2(rect.center().x, rect.top() + 47.0), Align2::CENTER_CENTER, label, f, tcol);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Botão de barra de ferramentas ao estilo NAPS2 (ícone colorido sobre rótulo),
/// com camada de estado e morph de forma do M3 Expressive.
pub fn toolbar_button(ui: &mut Ui, icon: &str, label: &str, color: Color32, enabled: bool, dropdown: bool) -> Response {
    let p = theme::palette(ui.ctx());
    let label_g = ui.painter().layout_no_wrap(label.to_owned(), font(12.5), p.text);
    let w = (label_g.size().x + if dropdown { 24.0 } else { 16.0 }).max(60.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 60.0), if enabled { Sense::click() } else { Sense::hover() });
    if ui.is_rect_visible(rect) {
        let hover = anim(ui, resp.id.with("h"), enabled && resp.hovered());
        let down = enabled && resp.is_pointer_button_down_on();
        let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
        let r = morph_radius(ui, resp.id.with("m"), 32.0, down);
        let bg = rect.shrink(1.0);
        if open {
            ui.painter().rect_filled(bg, CornerRadius::same(16), p.secondary_container);
        }
        if hover > 0.0 || down {
            ui.painter().rect_filled(bg, CornerRadius::same(r as u8), theme::state_layer(p.text, hover * 0.08 + down as u8 as f32 * 0.08));
        }
        let icol = if enabled { color } else { theme::state_layer(p.text, 0.3) };
        let tcol = if enabled { p.text } else { theme::state_layer(p.text, 0.38) };
        let icon_center = egui::pos2(rect.center().x, rect.top() + 22.0 + down as u8 as f32);
        ui.painter().text(icon_center, Align2::CENTER_CENTER, icon, font(25.0), icol);
        let mut lx = rect.center().x - label_g.size().x / 2.0;
        if dropdown {
            lx -= 5.0;
        }
        let ly = rect.bottom() - 10.0 - label_g.size().y / 2.0;
        ui.painter().galley_with_override_text_color(egui::pos2(lx, ly - label_g.size().y / 2.0), label_g.clone(), tcol);
        if dropdown {
            ui.painter().text(
                egui::pos2(lx + label_g.size().x + 7.0, ly),
                Align2::CENTER_CENTER,
                crate::icons::CARET_DOWN,
                font(10.0),
                p.text_muted,
            );
        }
    }
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

pub fn toolbar_separator(ui: &mut Ui) {
    let p = theme::palette(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(Vec2::new(11.0, 40.0), Sense::hover());
    ui.painter().vline(rect.center().x, rect.y_range(), Stroke::new(1.0_f32, p.outline_soft));
}

/// Interruptor M3 (a alça cresce e ganha ícone quando ligado).
pub fn switch(ui: &mut Ui, on: &mut bool) -> Response {
    let p = theme::palette(ui.ctx());
    let size = Vec2::new(52.0, 32.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.15);
    let track = mix(p.surface_highest, p.primary, t);
    ui.painter().rect(
        rect,
        CornerRadius::same(16),
        track,
        Stroke::new(2.0_f32, mix(p.outline, p.primary, t)),
        StrokeKind::Inside,
    );
    let pressed = resp.is_pointer_button_down_on();
    let r = if pressed { 14.0 } else { 8.0 + 4.0 * t };
    let cx = egui::lerp((rect.left() + 16.0)..=(rect.right() - 16.0), t);
    let c = egui::pos2(cx, rect.center().y);
    ui.painter().circle_filled(c, r, mix(p.outline, p.on_primary, t));
    if t > 0.5 {
        ui.painter().text(c, Align2::CENTER_CENTER, crate::icons::CHECK, font(12.0), mix(Color32::TRANSPARENT, p.on_primary_container, t));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Item de menu com ícone.
pub fn menu_item(ui: &mut Ui, icon: &str, label: &str) -> Response {
    let text: WidgetText = RichText::new(format!("{icon}   {label}")).into();
    ui.add(egui::Button::new(text).frame(false).min_size(Vec2::new(230.0, 34.0)))
}

pub fn menu_item_enabled(ui: &mut Ui, icon: &str, label: &str, enabled: bool) -> Response {
    let text: WidgetText = RichText::new(format!("{icon}   {label}")).into();
    ui.add_enabled(enabled, egui::Button::new(text).frame(false).min_size(Vec2::new(230.0, 34.0)))
}

/// Brilho radial (o "lume" do vagalume) desenhado com círculos concêntricos.
pub fn paint_glow(painter: &egui::Painter, center: egui::Pos2, radius: f32, color: Color32, strength: f32) {
    let steps = 18;
    for i in 0..steps {
        let t = i as f32 / steps as f32;
        let r = radius * (1.0 - t);
        let a = (strength * 255.0 * (t * t) / steps as f32 * 2.2).min(255.0) as u8;
        painter.circle_filled(center, r, Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a));
    }
}

/// Indicador de carregamento M3 Expressive: forma que gira e "morfa" entre
/// polígonos arredondados, dentro de um contêiner circular.
pub fn loading_indicator(ui: &mut Ui, size: f32) {
    let p = theme::palette(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_loading(ui.painter(), rect.center(), size, p.primary_container, p.on_primary_container, ui.input(|i| i.time) as f32);
    ui.ctx().request_repaint();
}

pub fn paint_loading(painter: &egui::Painter, c: egui::Pos2, size: f32, container: Color32, color: Color32, time: f32) {
    painter.circle_filled(c, size / 2.0, container);
    // sequência de formas (lóbulos, amplitude)
    const SHAPES: [(f32, f32); 6] = [(4.0, 0.16), (7.0, 0.12), (3.0, 0.2), (8.0, 0.1), (5.0, 0.15), (6.0, 0.13)];
    let phase = time * 1.4;
    let i = phase.floor() as usize % SHAPES.len();
    let j = (i + 1) % SHAPES.len();
    let f = phase.fract();
    let f = f * f * (3.0 - 2.0 * f); // suaviza
    let rot = time * 2.6 + f * 1.2;
    let base = size * 0.3;
    let n = 72;
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(c, color);
    for k in 0..=n {
        let th = k as f32 / n as f32 * std::f32::consts::TAU;
        let ra = 1.0 + SHAPES[i].1 * (SHAPES[i].0 * th).cos();
        let rb = 1.0 + SHAPES[j].1 * (SHAPES[j].0 * th).cos();
        let r = base * (ra + (rb - ra) * f);
        let a = th + rot;
        mesh.colored_vertex(c + Vec2::new(a.cos(), a.sin()) * r, color);
        if k > 0 {
            mesh.add_triangle(0, k as u32, k as u32 + 1);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Forma orgânica (M3 Expressive) que "respira": polígono convexo suave.
pub fn paint_blob(painter: &egui::Painter, c: egui::Pos2, radius: f32, time: f32, color: Color32) {
    let n = 96;
    let pts: Vec<egui::Pos2> = (0..n)
        .map(|k| {
            let th = k as f32 / n as f32 * std::f32::consts::TAU;
            let r = radius
                * (1.0 + 0.055 * (3.0 * th + time * 0.9).sin() + 0.015 * (5.0 * th - time * 1.3).cos() + 0.03 * (2.0 * th + time * 0.6).sin());
            c + Vec2::new(th.cos(), th.sin()) * r
        })
        .collect();
    painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Desenho da área de soltar arquivos: anéis concêntricos, forma orgânica com o
/// ícone de envio, título e apoio. `active` (0..1) = arquivos sobre a janela.
pub fn paint_drop_zone(painter: &egui::Painter, center: egui::Pos2, scale: f32, time: f32, active: f32, title: &str, support: &str) {
    let ctx = painter.ctx();
    let p = theme::palette(ctx);
    let blob_r = 52.0 * scale * (1.0 + 0.08 * active);
    // conteúdo total ≈ anéis + título + apoio; centraliza o conjunto
    let total = 2.0 * 2.65 * 52.0 * scale + 24.0 * scale + 40.0 * scale.max(0.8) + if support.is_empty() { 0.0 } else { 44.0 };
    let c = egui::pos2(center.x, center.y - total / 2.0 + 2.65 * 52.0 * scale);
    paint_glow(painter, c, blob_r * 3.2, p.primary, 0.10 + 0.12 * active);
    for (k, f) in [1.55f32, 2.1, 2.65].iter().enumerate() {
        let wave = if active > 0.0 { ((time * 2.2 - k as f32 * 0.7).sin() * 0.5 + 0.5) * 0.05 * active } else { 0.0 };
        let r = blob_r * (f + wave);
        let a = [0.55, 0.36, 0.2][k] * (0.75 + 0.25 * active);
        painter.circle_stroke(c, r, Stroke::new(2.0 * scale.max(0.7), theme::mix(Color32::TRANSPARENT, p.outline, a)));
    }
    paint_blob(painter, c, blob_r, time, mix(p.primary_container, p.primary, 0.25 * active));
    painter.text(c, Align2::CENTER_CENTER, crate::icons::UPLOAD, font(36.0 * scale), p.on_primary_container);
    let ty = c.y + blob_r * 2.65 + 24.0 * scale;
    painter.text(egui::pos2(center.x, ty), Align2::CENTER_TOP, title, font_semibold(26.0 * scale.max(0.8)), p.text);
    if !support.is_empty() {
        let wrap = (440.0 * scale.max(0.8)).min(ctx.content_rect().width() - 80.0);
        let job = egui::text::LayoutJob {
            halign: egui::Align::Center,
            wrap: egui::text::TextWrapping { max_width: wrap, ..Default::default() },
            ..egui::text::LayoutJob::simple(support.to_owned(), font(15.5 * scale.max(0.85)), p.text_muted, wrap)
        };
        let g = painter.layout_job(job);
        painter.galley(egui::pos2(center.x, ty + 40.0 * scale.max(0.8)), g, p.text_muted);
    }
}

/// Área de soltar/enviar arquivos clicável (abre o seletor ao clicar).
pub fn drop_zone(ui: &mut Ui, height: f32, title: &str, support: &str) -> Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click());
    let hovering_files = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
    let active = ui.ctx().animate_bool_with_time(resp.id.with("drop"), hovering_files || resp.hovered(), 0.25);
    let scale = (height / 420.0).clamp(0.6, 1.0);
    let time = ui.input(|i| i.time) as f32;
    paint_drop_zone(ui.painter(), rect.center(), scale, time, active, title, support);
    if ui.style().animation_time > 0.0 {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Indicador de progresso linear M3 (determinado ou indeterminado).
/// Indicador de progresso linear ondulado ("cobrinha") do Material 3 Expressive:
/// a parte ativa é uma onda que corre; a trilha restante é reta, com ponto de parada.
pub fn linear_progress(ui: &mut Ui, fraction: Option<f32>) {
    let p = theme::palette(ui.ctx());
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 14.0), Sense::hover());
    let painter = ui.painter_at(rect.expand(2.0));
    let cy = rect.center().y;
    let stroke = 4.0;
    let r = stroke / 2.0;
    let gap = 6.0;
    let wavelength = 40.0;
    let time = ui.input(|i| i.time) as f32;
    let phase = time * std::f32::consts::TAU * 0.9;
    let (l, rgt) = (rect.left() + r, rect.right() - r);
    // onda entre x0 e x1, com amplitude que cresce suavemente nas pontas
    let wave = |x0: f32, x1: f32, amp: f32| {
        if x1 - x0 < 0.5 {
            return;
        }
        let n = ((x1 - x0) / 2.0).ceil().max(2.0) as usize;
        let pts: Vec<egui::Pos2> = (0..=n)
            .map(|i| {
                let x = x0 + (x1 - x0) * i as f32 / n as f32;
                let y = cy + amp * ((x - l) / wavelength * std::f32::consts::TAU - phase).sin();
                egui::pos2(x, y)
            })
            .collect();
        let (first, last) = (pts[0], pts[pts.len() - 1]);
        painter.add(egui::Shape::line(pts, egui::Stroke::new(stroke, p.primary)));
        painter.circle_filled(first, r, p.primary);
        painter.circle_filled(last, r, p.primary);
    };
    let track = |x0: f32, x1: f32| {
        if x1 - x0 > 0.0 {
            painter.line_segment([egui::pos2(x0, cy), egui::pos2(x1, cy)], egui::Stroke::new(stroke, p.secondary_container));
            painter.circle_filled(egui::pos2(x0, cy), r, p.secondary_container);
            painter.circle_filled(egui::pos2(x1, cy), r, p.secondary_container);
        }
    };
    match fraction {
        Some(f) => {
            let f = ui.ctx().animate_value_with_time(ui.id().with("lp"), f.clamp(0.0, 1.0), 0.3);
            let x = l + (rgt - l) * f;
            // a onda se aplaina ao começar e ao terminar
            let amp = 3.0 * (f / 0.04).min(1.0) * ((1.0 - f) / 0.06).clamp(0.0, 1.0);
            if f < 1.0 {
                track((x + gap).min(rgt), rgt);
                painter.circle_filled(egui::pos2(rgt, cy), r, p.primary); // ponto de parada
            }
            if f > 0.0 {
                wave(l, x, amp);
            }
        }
        None => {
            let t = (time * 0.6).fract();
            let ease = |v: f32| v * v * (3.0 - 2.0 * v);
            let span = rgt - l;
            let a = l + span * (ease(t) * 1.5 - 0.5).clamp(0.0, 1.0);
            let b = l + span * (ease(t) * 1.5).clamp(0.0, 1.0);
            if a - gap > l {
                track(l, a - gap);
            }
            if b + gap < rgt {
                track(b + gap, rgt);
            }
            wave(a, b, 3.0);
        }
    }
    ui.ctx().request_repaint();
}
