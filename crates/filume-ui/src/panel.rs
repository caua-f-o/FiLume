//! Peças dos painéis de ferramenta (lado direito), no mesmo estilo dos painéis
//! do FiPDF: moldura, cabeçalho, cartões de opção, campos e interruptores.

use crate::theme::{self, font, font_semibold, Palette};
use crate::{icons, widgets};
use egui::{Align, Align2, Color32, CornerRadius, Layout, Rect, Sense, Stroke, StrokeKind, Vec2};

/// Moldura do painel (lado direito da janela).
pub fn frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.layer)
        .stroke(Stroke::new(1.0_f32, p.outline_soft))
        .corner_radius(CornerRadius::same(28))
        .inner_margin(egui::Margin { left: 18, right: 6, top: 16, bottom: 14 })
}

/// Cabeçalho com ícone, título e subtítulo; devolve true quando "Fechar" é clicado.
pub fn header(ui: &mut egui::Ui, p: &Palette, icon: &str, title: &str, sub: &str) -> bool {
    let mut close = false;
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
        ui.painter().rect_filled(r, CornerRadius::same(14), p.tertiary_container);
        ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, font(21.0), p.on_tertiary_container);
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.label(egui::RichText::new(title).font(font_semibold(17.0)).color(p.text));
            ui.label(egui::RichText::new(sub).font(font(12.5)).color(p.text_muted));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(8.0);
            close = widgets::icon_button_sized(ui, icons::X, "Fechar", 36.0, None).clicked();
        });
    });
    close
}

/// Cartão de opção com ícone, título, descrição, selo opcional e rádio.
pub fn option_card(ui: &mut egui::Ui, p: &Palette, icon: &str, name: &str, desc: &str, selected: bool, badge: Option<&str>) -> egui::Response {
    let w = ui.available_width();
    let desc = ui.painter().layout(desc.to_owned(), font(12.0), p.text_muted, w - 56.0 - 40.0);
    let h = (32.0 + desc.size().y + 10.0).max(60.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let sel = ui.ctx().animate_bool_with_time(resp.id.with("s"), selected, 0.15);
    let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered() && ui.is_enabled(), 0.1);
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(16), theme::mix(p.surface_low, p.secondary_container, sel));
    if hover > 0.0 {
        painter.rect_filled(rect, CornerRadius::same(16), theme::state_layer(p.text, hover * 0.06));
    }
    if sel > 0.0 {
        painter.rect_stroke(rect, CornerRadius::same(16), Stroke::new(1.5_f32, theme::mix(Color32::TRANSPARENT, p.primary, sel)), StrokeKind::Inside);
    }
    let ic = Rect::from_center_size(rect.left_center() + Vec2::new(28.0, 0.0), Vec2::splat(36.0));
    painter.rect_filled(ic, CornerRadius::same(12), theme::mix(p.surface_highest, p.primary, sel));
    painter.text(ic.center(), Align2::CENTER_CENTER, icon, font(19.0), theme::mix(p.text_muted, p.on_primary, sel));
    let tx = rect.left() + 56.0;
    let name = painter.layout_no_wrap(name.to_owned(), font_semibold(14.5), p.text);
    let name_w = name.size().x;
    painter.galley(egui::pos2(tx, rect.top() + 11.0), name, p.text);
    if let Some(badge) = badge {
        let g = painter.layout_no_wrap(badge.to_owned(), font_semibold(10.5), p.on_tertiary_container);
        let r = Rect::from_min_size(egui::pos2(tx + name_w + 8.0, rect.top() + 12.0), g.size() + Vec2::new(12.0, 4.0));
        painter.rect_filled(r, CornerRadius::same(9), p.tertiary_container);
        painter.galley(r.center() - g.size() / 2.0, g, p.on_tertiary_container);
    }
    painter.galley(egui::pos2(tx, rect.top() + 32.0), desc, p.text_muted);
    let rc = egui::pos2(rect.right() - 22.0, rect.center().y);
    painter.circle_stroke(rc, 9.0, Stroke::new(2.0_f32, theme::mix(p.text_muted, p.primary, sel)));
    if sel > 0.0 {
        painter.circle_filled(rc, 5.0 * sel, p.primary);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Linha com título, texto de apoio e interruptor.
pub fn toggle_row(ui: &mut egui::Ui, p: &Palette, v: &mut bool, title: &str, sub: &str) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let w = ui.available_width() - 60.0;
        ui.vertical(|ui| {
            ui.set_width(w);
            ui.label(egui::RichText::new(title).font(font(13.5)).color(p.text));
            ui.label(egui::RichText::new(sub).font(font(11.5)).color(p.text_muted));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            changed = widgets::switch(ui, v).changed();
        });
    });
    ui.add_space(4.0);
    changed
}

/// Fundo das opções de um modo.
pub fn field_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.surface_low)
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin { left: 14, right: 12, top: 10, bottom: 10 })
}

/// Campo de texto contornado compacto.
pub fn field(ui: &mut egui::Ui, p: &Palette, text: &mut String, salt: &str, hint: &str, width: f32) -> egui::Response {
    let width = if width.is_finite() { width } else { ui.available_width() };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 38.0), Sense::hover());
    let inner = rect.shrink2(Vec2::new(12.0, 0.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)));
    let resp = child.add(
        egui::TextEdit::singleline(text)
            .id_salt(salt)
            .frame(false)
            .font(font(14.0))
            .hint_text(egui::RichText::new(hint).color(p.text_muted).font(font(14.0)))
            .desired_width(inner.width())
            .vertical_align(Align::Center),
    );
    let focus = ui.ctx().animate_bool_with_time(resp.id.with("f"), resp.has_focus(), 0.12);
    let stroke = if focus > 0.0 {
        Stroke::new(1.0 + focus, theme::mix(p.outline, p.primary, focus))
    } else {
        Stroke::new(1.0_f32, if resp.hovered() { p.text } else { p.outline })
    };
    ui.painter().rect_stroke(rect, CornerRadius::same(10), stroke, StrokeKind::Inside);
    resp
}

/// Botão pequeno "+ rótulo" (variáveis do nome).
pub fn chip_button(ui: &mut egui::Ui, p: &Palette, label: &str) -> egui::Response {
    let g = ui.painter().layout_no_wrap(format!("+ {label}"), font(12.0), p.on_secondary_container);
    let size = g.size() + Vec2::new(18.0, 10.0);
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered() && ui.is_enabled(), 0.1);
    ui.painter().rect_filled(r, CornerRadius::same(8), theme::mix(p.surface_highest, p.secondary_container, 0.6 + 0.4 * hover));
    ui.painter().rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0_f32, p.outline_soft), StrokeKind::Inside);
    ui.painter().galley(r.center() - g.size() / 2.0, g, p.on_secondary_container);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Cartão de erro.
pub fn error_card(ui: &mut egui::Ui, p: &Palette, title: &str, text: &str) {
    egui::Frame::new().fill(theme::mix(p.layer, p.danger, 0.12)).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(14)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(egui::RichText::new(title).font(font_semibold(14.0)).color(p.danger));
        ui.label(egui::RichText::new(text).font(font(13.0)).color(p.text));
    });
}
