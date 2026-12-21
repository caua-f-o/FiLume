//! Diálogo de Opções presente em todos os apps FiLume.
//!
//! A seção "Aparência" grava preferências globais (valem para todos os apps e
//! são aplicadas nos outros automaticamente). A seção do app recebe apenas as
//! opções exclusivas dele.

use crate::theme::{self, font, ACCENTS, BACKDROPS};
use crate::widgets::{self, BtnKind};
use egui::{Align, Align2, Color32, CornerRadius, Layout, RichText, Sense, Stroke, Vec2};

/// Mostra o diálogo enquanto `open` for verdadeiro. `app_section` desenha as
/// opções exclusivas do app (pode ser vazia).
pub fn show(ctx: &egui::Context, open: &mut bool, app_name: &str, app_section: impl FnOnce(&mut egui::Ui)) {
    if !*open {
        return;
    }
    let p = theme::palette(ctx);
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::new("filume-options"))
        .frame(widgets::dialog_frame(&p))
        .backdrop_color(Color32::from_black_alpha(120))
        .show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, 600.0));
            ui.horizontal(|ui| {
                ui.label(RichText::new("Opções").font(font(28.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::icon_button(ui, crate::icons::X, "Fechar").clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(8.0);
            widgets::dialog_body(ui, 130.0, |ui| {
                appearance(ui);
                ui.add_space(18.0);
                let mut f = Some(app_section);
                let mut body = |ui: &mut egui::Ui| {
                    if let Some(f) = f.take() {
                        f(ui)
                    }
                };
                section(ui, crate::icons::APP_WINDOW, app_name, "Somente neste app", &mut body);
            });
            widgets::dialog_actions(ui, |ui| {
                if widgets::button(ui, BtnKind::Filled, None, "Concluído").clicked() {
                    close = true;
                }
            });
        });
    if close || modal.should_close() {
        *open = false;
    }
}

fn section(ui: &mut egui::Ui, icon: &str, title: &str, hint: &str, body: &mut dyn FnMut(&mut egui::Ui)) {
    let p = theme::palette(ui.ctx());
    // todas as seções com a mesma largura, mesmo que algo dentro tente alargar
    let inner_w = (ui.available_width() - 40.0).max(0.0);
    egui::Frame::new()
        .fill(p.surface)
        .corner_radius(CornerRadius::same(24))
        .inner_margin(egui::Margin::same(20))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon).font(font(20.0)).color(p.primary));
                ui.label(widgets::title(title, 17.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    widgets::chip(ui, hint, p.secondary_container, p.on_secondary_container);
                });
            });
            ui.add_space(12.0);
            body(ui);
        });
}

fn row(ui: &mut egui::Ui, label: &str, sub: &str, control: impl FnOnce(&mut egui::Ui)) {
    // largura do controle (medida no quadro anterior) para o texto quebrar antes dele
    let id = ui.id().with(("opt-row", label));
    let cw: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(60.0);
    ui.horizontal(|ui| {
        let text_w = (ui.available_width() - cw - 16.0).max(140.0);
        ui.vertical(|ui| {
            ui.set_max_width(text_w);
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add(egui::Label::new(RichText::new(label).font(font(15.0))).wrap());
            if !sub.is_empty() {
                ui.add(egui::Label::new(widgets::muted(ui, sub)).wrap());
            }
        });
        let w = ui
            .with_layout(Layout::right_to_left(Align::Center), |ui| {
                control(ui);
                ui.min_rect().width()
            })
            .inner;
        if (w - cw).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(id, w));
            ui.ctx().request_repaint();
        }
    });
    ui.add_space(10.0);
}

fn appearance(ui: &mut egui::Ui) {
    let mut body = |ui: &mut egui::Ui| {
        let prefs = theme::prefs();
        let ctx = ui.ctx().clone();

        ui.label(RichText::new("Tema").font(font(15.0)));
        ui.add_space(2.0);
        let mut t = prefs.theme.clone();
        if widgets::segmented(
            ui,
            &mut t,
            &[("system".to_string(), "Sistema"), ("light".to_string(), "Claro"), ("dark".to_string(), "Escuro")],
        ) {
            theme::set_pref(&ctx, "ui.theme", &t);
        }
        ui.add_space(14.0);

        ui.label(RichText::new("Cor").font(font(15.0)));
        ui.label(widgets::muted(ui, "Todo o esquema de cores é gerado a partir dela (cor dinâmica)."));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);
            for (id, name, rgb) in ACCENTS {
                let system = id == theme::SYSTEM_ACCENT;
                let color = theme::rgb(if system { theme::system_accent() } else { rgb });
                if swatch(ui, color, prefs.accent == id, name, system).clicked() {
                    theme::set_pref(&ctx, "ui.accent", id);
                }
            }
        });
        let current = ACCENTS.iter().find(|a| a.0 == prefs.accent).map(|a| a.1).unwrap_or("Personalizada");
        ui.add_space(2.0);
        ui.label(widgets::muted(
            ui,
            &if prefs.accent == theme::SYSTEM_ACCENT {
                format!("{current}: segue a cor de destaque do Windows e muda junto com ela.")
            } else {
                format!("Selecionada: {current}")
            },
        ));
        ui.add_space(14.0);

        ui.label(RichText::new("Fundo da janela").font(font(15.0)));
        let supported = filume_core::win::supports_backdrop();
        ui.label(widgets::muted(
            ui,
            if supported {
                "Material do Windows 11 por trás das superfícies."
            } else {
                "Mica e Acrílico exigem o Windows 11. Usando fundo sólido."
            },
        ));
        ui.add_space(4.0);
        let mut b = prefs.backdrop.clone();
        let opts: Vec<(String, Option<&str>, &str, &str)> =
            BACKDROPS.iter().map(|(id, name, _)| (id.to_string(), None, *name, "")).collect();
        if widgets::segmented_ex(ui, &mut b, opts, 40.0, supported) {
            theme::set_pref(&ctx, "ui.backdrop", &b);
        }
        ui.add_space(14.0);

        let mut motion = prefs.motion;
        row(ui, "Animações expressivas", "Molas, morph de formas e transições", |ui| {
            if widgets::switch(ui, &mut motion).changed() {
                theme::set_pref(&ctx, "ui.motion", if motion { "1" } else { "0" });
            }
        });
    };
    section(ui, crate::icons::PALETTE, "Aparência", "Todos os apps FiLume", &mut body);
}

fn swatch(ui: &mut egui::Ui, color: Color32, selected: bool, name: &str, system: bool) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.12);
    let sel = ui.ctx().animate_bool_with_time(resp.id.with("s"), selected, 0.15);
    let c = rect.center();
    // M3: amostras em "squircle" que arredondam ao selecionar
    let r = 12.0 + 10.0 * sel;
    let body = egui::Rect::from_center_size(c, Vec2::splat(40.0 - 4.0 * hover * (1.0 - sel)));
    ui.painter().rect_filled(body, CornerRadius::same(r as u8), color);
    // tons derivados da semente (prévia da paleta)
    let (_, _, h) = theme::oklch_of([color.r(), color.g(), color.b()]);
    let half = egui::Rect::from_min_max(egui::pos2(body.center().x, body.center().y), body.max);
    ui.painter().rect_filled(
        half,
        CornerRadius { nw: 0, ne: 0, sw: 0, se: r as u8 },
        theme::tone(h, 20.0, if p.dark { 30.0 } else { 85.0 }),
    );
    if system && sel < 1.0 {
        // marca da opção "cor do sistema": ícone de computador
        let a = ((1.0 - sel) * 255.0) as u8;
        ui.painter().circle_filled(c, 11.0, Color32::from_black_alpha(a / 3));
        ui.painter().text(c, Align2::CENTER_CENTER, crate::icons::DEVICE_DESKTOP, font(15.0), Color32::from_white_alpha(a));
    }
    if sel > 0.0 {
        ui.painter().rect_stroke(
            body.expand(3.0),
            CornerRadius::same((r + 3.0) as u8),
            Stroke::new(2.5 * sel, p.text),
            egui::StrokeKind::Outside,
        );
        ui.painter().circle_filled(c, 10.0 * sel, Color32::from_black_alpha(90));
        ui.painter().text(c, Align2::CENTER_CENTER, crate::icons::CHECK, font(13.0), Color32::WHITE);
    }
    resp.on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Linha de opção com rótulo, apoio e controle à direita (para seções dos apps).
pub fn option_row(ui: &mut egui::Ui, label: &str, sub: &str, control: impl FnOnce(&mut egui::Ui)) {
    row(ui, label, sub, control)
}
