//! Janela "Atalhos de teclado": perfil (Padrão ou Premiere), busca e troca
//! de atalhos, com aviso quando a tecla já era de outra ação.

use super::actions::{self, Action, Category, Chord, Profile, DEFS};
use super::Editor;
use egui::{Align, Color32, CornerRadius, Layout, RichText, Sense, Vec2};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};

#[derive(Default)]
pub struct State {
    pub open: bool,
    filter: String,
    /// Ação esperando a nova tecla.
    recording: Option<Action>,
    /// Aviso da última troca.
    note: Option<String>,
}

impl State {
    /// A janela está capturando teclas (o editor não deve reagir a elas).
    pub fn blocks_keys(&self) -> bool {
        self.open
    }
}

/// Teclas que sozinhas não servem de atalho (digitação comum).
fn needs_modifier(c: &Chord) -> bool {
    !c.ctrl && !c.alt && matches!(c.key, egui::Key::Tab | egui::Key::Enter)
}

impl Editor {
    pub(super) fn shortcuts_window(&mut self, ctx: &egui::Context) {
        if !self.keys_ui.open {
            return;
        }
        let p = theme::palette(ctx);
        // gravando: a próxima tecla vira o atalho
        let mut captured = false;
        if let Some(a) = self.keys_ui.recording {
            let got = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } => Some(Chord::new(*key, *modifiers)),
                    _ => None,
                })
            });
            if let Some(c) = got {
                captured = true;
                ctx.input_mut(|i| i.events.clear());
                self.keys_ui.recording = None;
                if c.key == egui::Key::Escape && !c.ctrl && !c.alt && !c.shift {
                    self.keys_ui.note = None;
                } else if needs_modifier(&c) {
                    self.keys_ui.note = Some(format!("{} sozinha não pode ser atalho", c.label()));
                } else {
                    let lost = self.keys.assign(a, c);
                    self.keys_ui.note = Some(match lost {
                        Some(o) => format!("{} agora é \"{}\" (era de \"{}\")", c.label(), actions::def(a).label, actions::def(o).label),
                        None => format!("{} agora é \"{}\"", c.label(), actions::def(a).label),
                    });
                }
            }
        }
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("ed-keys")).frame(widgets::dialog_frame(&p)).backdrop_color(Color32::from_black_alpha(130)).show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, 640.0));
            ui.horizontal(|ui| {
                ui.label(widgets::title("Atalhos de teclado", 24.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::icon_button(ui, icons::X, "Fechar").clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Perfil").font(font(13.0)).color(p.text_muted));
                let mut prof = self.keys.profile;
                if widgets::segmented(ui, &mut prof, &[(Profile::Default, "Padrão (CapCut)"), (Profile::Premiere, "Premiere")]) {
                    self.keys.set_profile(prof);
                    self.keys_ui.note = Some(format!("Perfil {} ativado", prof.name()));
                }
                ui.add_space(8.0);
                widgets::text_field(ui, &mut self.keys_ui.filter, "Buscar ação ou tecla", 200.0);
            });
            if let Some(n) = &self.keys_ui.note {
                ui.add_space(4.0);
                ui.label(RichText::new(n).font(font(12.5)).color(p.primary));
            }
            ui.add_space(6.0);
            let filter = self.keys_ui.filter.trim().to_lowercase();
            widgets::dialog_body(ui, 170.0, |ui| {
                for cat in Category::ALL {
                    let defs: Vec<&actions::Def> = DEFS
                        .iter()
                        .filter(|d| d.category == cat)
                        .filter(|d| {
                            filter.is_empty()
                                || d.label.to_lowercase().contains(&filter)
                                || self.keys.chords(d.action).iter().any(|c| c.label().to_lowercase().contains(&filter))
                        })
                        .collect();
                    if defs.is_empty() {
                        continue;
                    }
                    ui.add_space(8.0);
                    widgets::section_label(ui, cat.name());
                    for d in defs {
                        self.key_row(ui, &p, d.action);
                    }
                }
            });
            widgets::dialog_actions(ui, |ui| {
                if widgets::button(ui, BtnKind::Filled, None, "Pronto").clicked() {
                    close = true;
                }
                if widgets::button(ui, BtnKind::Text, Some(icons::ARROWS_CLOCKWISE), "Restaurar todos").on_hover_text("Volta todos os atalhos ao perfil escolhido").clicked() {
                    self.keys.reset_all();
                    self.keys_ui.note = Some("Atalhos restaurados".into());
                }
            });
        });
        if (modal.should_close() && self.keys_ui.recording.is_none() && !captured) || close {
            self.keys_ui.open = false;
            self.keys_ui.recording = None;
            self.keys_ui.note = None;
        }
    }

    fn key_row(&mut self, ui: &mut egui::Ui, p: &theme::Palette, a: Action) {
        let d = actions::def(a);
        let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), Sense::hover());
        let mut r = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(Layout::left_to_right(Align::Center)));
        r.label(RichText::new(d.label).font(font(13.5)));
        if self.keys.is_custom(a) {
            r.label(RichText::new("•").font(font_semibold(14.0)).color(p.primary)).on_hover_text("Trocado por você");
        }
        r.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if self.keys.is_custom(a) && widgets::icon_button_sized(ui, icons::ARROWS_CLOCKWISE, "Voltar ao atalho do perfil", 28.0, None).clicked() {
                self.keys.reset(a);
            }
            let recording = self.keys_ui.recording == Some(a);
            let add_label = if recording { "Aperte a tecla…" } else { "+" };
            let add = widgets::button_sized(ui, if recording { BtnKind::Filled } else { BtnKind::Text }, None, add_label, 28.0, true);
            if add.on_hover_text("Acrescentar um atalho (Esc cancela)").clicked() {
                self.keys_ui.recording = if recording { None } else { Some(a) };
                self.keys_ui.note = None;
            }
            for c in self.keys.chords(a).into_iter().rev() {
                let g = ui.painter().layout_no_wrap(c.label(), font_semibold(12.5), p.text);
                let (kr, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 18.0, 26.0), Sense::click());
                let hov = resp.hovered();
                ui.painter().rect(kr, CornerRadius::same(7), if hov { theme::state_layer(p.danger, 0.12) } else { p.surface_highest }, egui::Stroke::new(1.0_f32, p.outline_soft), egui::StrokeKind::Inside);
                ui.painter().galley_with_override_text_color(kr.center() - g.size() / 2.0, g, if hov { p.danger } else { p.text });
                if resp.on_hover_text("Clique para remover este atalho").clicked() {
                    self.keys.remove(a, c);
                }
            }
        });
    }
}
