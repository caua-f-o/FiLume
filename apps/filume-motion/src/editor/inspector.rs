//! Inspetor: propriedades do item selecionado ou, sem seleção, do projeto.

use super::stage::aspect_label;
use super::{fmt_len, Editor, InspTab};
use egui::{Color32, CornerRadius, RichText, Sense, Vec2};
use filume_core::vedit::project::{
    fps_fraction, Anim, AnimKind, Blend, ChromaKey, Effect, EffectKind, Filter, Lut, ShapeKind, TransKind, Transition, ASPECTS,
};
use filume_core::vedit::{Background, Fit, Item, ItemKind, TextAlign, Transform, SEC};
use filume_core::vedit::mask::{Mask, MaskKind};
use filume_core::vedit::props::{Prop, Unit};
use super::kframes::{key_buttons, Kf};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, panel, theme, theme::font, theme::font_semibold};

const SWATCHES: [[u8; 4]; 10] = [
    [255, 255, 255, 255],
    [0, 0, 0, 255],
    [255, 214, 10, 255],
    [255, 69, 58, 255],
    [255, 159, 10, 255],
    [48, 209, 88, 255],
    [10, 132, 255, 255],
    [191, 90, 242, 255],
    [255, 55, 95, 255],
    [142, 142, 147, 255],
];

fn c32(c: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

/// Linha "rótulo ........ valor" seguida de um controle deslizante.
fn slider_row(ui: &mut egui::Ui, p: &theme::Palette, label: &str, value: &mut f32, range: std::ops::RangeInclusive<f32>, shown: impl Fn(f32) -> String) -> egui::Response {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).font(font(12.5)).color(p.text_muted));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(shown(*value)).font(font_semibold(12.5)).color(p.text));
        });
    });
    let w = ui.available_width();
    widgets::slider(ui, value, range, w)
}

/// Controle de uma propriedade do registro (`vedit::props`): rótulo, ◆ de
/// keyframe, valor e régua; clique duplo no rótulo ou no valor volta ao
/// padrão. Com keyframes, mostra e grava o valor no cursor. Devolve `true`
/// se mudou.
fn prop_row(ui: &mut egui::Ui, p: &theme::Palette, it: &mut Item, prop: Prop, kf: &mut Kf) -> bool {
    prop_row_l(ui, p, it, prop, kf, prop.info().label)
}

fn prop_row_l(ui: &mut egui::Ui, p: &theme::Palette, it: &mut Item, prop: Prop, kf: &mut Kf, label: &str) -> bool {
    let inf = prop.info();
    let k = prop.display_scale();
    let animated = it.is_animated(prop);
    // com keyframes, o valor mostrado é o do cursor (ou da ponta mais perto)
    let at = kf.t.unwrap_or(0);
    let cur = it.value_at(prop, at);
    let mut reset = false;
    let mut keyed = false;
    let changed_default = (cur - inf.default).abs() > 1e-4;
    ui.horizontal(|ui| {
        let lr = ui.add(egui::Label::new(RichText::new(label).font(font(12.5)).color(if animated { p.primary } else { p.text_muted })).sense(Sense::click()));
        let shown = if prop == Prop::Volume && it.muted { "mudo".to_string() } else { prop.format(cur) };
        let vr = ui
            .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                keyed = key_buttons(ui, p, it, prop, kf);
                ui.add_space(4.0);
                let r = ui.add(egui::Label::new(RichText::new(shown).font(font_semibold(12.5)).color(if changed_default { p.primary } else { p.text })).sense(Sense::click()));
                if changed_default && !animated {
                    ui.label(RichText::new("•").font(font(12.0)).color(p.primary));
                }
                r
            })
            .inner;
        let tip = format!("Clique duplo volta ao padrão ({})", prop.format(inf.default));
        if lr.on_hover_text(&tip).double_clicked() || vr.on_hover_text(&tip).double_clicked() {
            reset = true;
        }
    });
    if keyed {
        return true;
    }
    let put = |it: &mut Item, v: f32| {
        if animated && kf.t.is_some() {
            it.set_value(prop, kf.t.unwrap(), v);
        } else if !animated {
            prop.set(it, v);
        }
    };
    if reset {
        put(it, inf.default);
        if prop == Prop::Volume {
            it.muted = false;
        }
        return true;
    }
    let mut v = cur * k;
    let w = ui.available_width();
    let resp = ui.add_enabled_ui(!animated || kf.t.is_some(), |ui| widgets::slider(ui, &mut v, inf.min * k..=inf.max * k, w)).inner;
    if animated && kf.t.is_none() {
        resp.on_disabled_hover_text("Animado: ponha o cursor sobre o clipe para mudar o valor");
    } else if resp.changed() {
        let mut nv = v / k;
        match inf.unit {
            // um tiquinho perto do zero vira zero (fácil voltar ao neutro)
            Unit::Signed if (nv * 100.0).abs() < 2.0 => nv = 0.0,
            Unit::Degrees => nv = nv.round(),
            _ => {}
        }
        put(it, nv);
        if prop == Prop::Volume {
            it.muted = false;
        }
        return true;
    }
    false
}

/// Cores prontas + seletor livre. Devolve `true` se mudou.
fn color_row(ui: &mut egui::Ui, p: &theme::Palette, value: &mut [u8; 4], salt: &str) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
        for s in SWATCHES {
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
            let on = value[..3] == s[..3];
            ui.painter().circle_filled(r.center(), 10.0, c32(s));
            ui.painter().circle_stroke(r.center(), 10.0, egui::Stroke::new(if on { 2.5_f32 } else { 1.0 }, if on { p.primary } else { p.outline }));
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                *value = [s[0], s[1], s[2], value[3].max(1)];
                changed = true;
            }
        }
        let mut c = c32(*value);
        ui.push_id(salt, |ui| {
            if egui::widgets::color_picker::color_edit_button_srgba(ui, &mut c, egui::widgets::color_picker::Alpha::OnlyBlend).changed() {
                *value = c.to_srgba_unmultiplied();
                changed = true;
            }
        });
    });
    changed
}

/// Ficha pequena de escolha.
fn chip(ui: &mut egui::Ui, p: &theme::Palette, label: &str, on: bool) -> egui::Response {
    let g = ui.painter().layout_no_wrap(label.to_owned(), font_semibold(12.5), p.text);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 20.0, 28.0), Sense::click());
    let bg = if on {
        p.secondary_container
    } else if resp.hovered() {
        p.surface_highest
    } else {
        p.surface_high
    };
    ui.painter().rect_filled(r, CornerRadius::same(8), bg);
    let fg = if on { p.on_secondary_container } else { p.text };
    ui.painter().galley_with_override_text_color(r.center() - g.size() / 2.0, g, fg);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn section(ui: &mut egui::Ui, p: &theme::Palette, icon: &str, title: &str) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon).font(font(16.0)).color(p.primary));
        ui.label(RichText::new(title).font(font_semibold(14.0)).color(p.text));
    });
    ui.add_space(2.0);
}

/// Abas de largura igual com sublinhado na escolhida.
fn tab_row<T: Copy + PartialEq>(ui: &mut egui::Ui, p: &theme::Palette, value: &mut T, items: &[(T, &str)]) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::hover());
    ui.painter().line_segment([r.left_bottom(), r.right_bottom()], egui::Stroke::new(1.0_f32, p.outline));
    // largura de cada aba proporcional ao texto (as compridas não encostam nas vizinhas)
    let fnt = if w / (items.len() as f32) < 62.0 { font_semibold(12.0) } else { font_semibold(13.0) };
    let tw: Vec<f32> = items.iter().map(|(_, l)| ui.painter().layout_no_wrap(l.to_string(), fnt.clone(), p.text).size().x + 10.0).collect();
    let total: f32 = tw.iter().sum();
    let mut x = r.left();
    for (i, (v, label)) in items.iter().enumerate() {
        let cw = tw[i] / total * w;
        let cr = egui::Rect::from_min_size(egui::pos2(x, r.top()), Vec2::new(cw, 34.0));
        x += cw;
        let resp = ui.interact(cr, ui.id().with(("tab", i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let on = *value == *v;
        if resp.hovered() && !on {
            ui.painter().rect_filled(cr.shrink(2.0), CornerRadius::same(8), p.surface_high);
        }
        ui.painter().text(cr.center(), egui::Align2::CENTER_CENTER, *label, fnt.clone(), if on { p.primary } else { p.text_muted });
        if on {
            let m = (cw * 0.15).min(10.0);
            let u = egui::Rect::from_min_max(egui::pos2(cr.left() + m, cr.bottom() - 3.0), egui::pos2(cr.right() - m, cr.bottom()));
            ui.painter().rect_filled(u, CornerRadius::same(2), p.primary);
        }
        if resp.clicked() {
            *value = *v;
        }
    }
}

/// Modo de mesclagem: menu com os 17 modos, em grupos.
fn blend_menu(ui: &mut egui::Ui, p: &theme::Palette, it: &mut Item) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Mesclagem").font(font(12.5)).color(if it.blend != Blend::Normal { p.primary } else { p.text_muted }))
            .on_hover_text("Como a camada se mistura com o que está embaixo");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::ComboBox::from_id_salt(("blend", it.id)).width(150.0).selected_text(it.blend.name()).height(520.0).show_ui(ui, |ui| {
                for b in Blend::ALL {
                    if b.group_start() {
                        ui.separator();
                    }
                    ui.selectable_value(&mut it.blend, b, b.name()).on_hover_text(blend_tip(b));
                }
            });
        });
    });
}

fn blend_tip(b: Blend) -> &'static str {
    match b {
        Blend::Normal => "Cobre o que está embaixo",
        Blend::Darken | Blend::Multiply | Blend::ColorBurn => "Escurece: o branco some",
        Blend::Lighten | Blend::Screen | Blend::ColorDodge | Blend::Add => "Clareia: o preto some (bom para luz, fogo, partículas)",
        Blend::Overlay | Blend::SoftLight | Blend::HardLight => "Aumenta o contraste: o cinza médio some",
        Blend::Difference | Blend::Exclusion => "Subtrai as cores",
        Blend::Hue => "Matiz da camada, com a saturação e o brilho de baixo",
        Blend::Saturation => "Saturação da camada, com a matiz e o brilho de baixo",
        Blend::Color => "Cor da camada, com o brilho de baixo (colorir)",
        Blend::Luminosity => "Brilho da camada, com as cores de baixo",
    }
}

/// Rótulo curto de uma propriedade da máscara ("Máscara: largura" → "Largura").
fn short_label(prop: Prop) -> String {
    let l = prop.info().label;
    let s = l.strip_prefix("Máscara: ").unwrap_or(l);
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Segundos com uma casa ("1,5 s").
fn secs(v: f32) -> String {
    format!("{:.1} s", v).replace('.', ",")
}

fn speed_text(s: f64) -> String {
    let t = format!("{:.2}", s);
    let t = t.trim_end_matches('0').trim_end_matches('.');
    format!("{}×", t.replace('.', ","))
}

impl Editor {
    pub(super) fn inspector(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        panel::frame(&p).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 10.0);
                ui.spacing_mut().item_spacing.y = 4.0;
                if let Some(it) = self.single().cloned() {
                    self.item_props(ui, &p, it);
                } else if !self.sel.is_empty() {
                    self.multi_props(ui, &p);
                } else {
                    self.project_props(ui, &p);
                }
            });
        });
    }

    fn multi_props(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.label(widgets::title(&format!("{} itens selecionados", self.sel.len()), 18.0));
        ui.add_space(8.0);
        let grouped = self.sel.iter().filter_map(|id| self.project.item(*id)).all(|i| i.group.is_some());
        ui.horizontal_wrapped(|ui| {
            if !grouped && widgets::button_small(ui, BtnKind::Tonal, Some(icons::LINK), "Agrupar").on_hover_text("Ctrl + G: movem-se juntos").clicked() {
                let s = self.sel.clone();
                self.project.group(&s);
            }
            if grouped && widgets::button_small(ui, BtnKind::Tonal, Some(icons::UNLINK), "Desagrupar").clicked() {
                let s = self.sel.clone();
                self.project.ungroup(&s);
            }
            if widgets::button_small(ui, BtnKind::Tonal, Some(icons::COPY_PLUS), "Duplicar").clicked() {
                self.duplicate();
            }
            if widgets::button_small(ui, BtnKind::Danger, Some(icons::TRASH), "Excluir").clicked() {
                self.delete_selected();
            }
        });
        let audio: Vec<u64> = self.sel.iter().filter(|id| self.project.item(**id).is_some_and(|i| i.has_audio_part())).copied().collect();
        if !audio.is_empty() {
            section(ui, p, icons::VOLUME, "Áudio");
            let first = self.project.item(audio[0]).map(|i| i.volume).unwrap_or(1.0);
            let mut v = first * 100.0;
            if slider_row(ui, p, "Volume de todos", &mut v, 0.0..=200.0, |v| format!("{:.0}%", v)).changed() {
                for id in &audio {
                    if let Some(i) = self.project.item_mut(*id) {
                        i.volume = (v / 100.0).clamp(0.0, 2.0);
                    }
                }
            }
        }
    }

    /// Normalizar, reduzir ruído e abaixar sob a fala.
    fn audio_tools(&mut self, ui: &mut egui::Ui, p: &theme::Palette, it: &mut Item) {
        use filume_core::vedit::audio;
        const TARGET: f64 = -14.0;
        let id = it.id;
        if !matches!(it.kind, ItemKind::Media { .. }) {
            // composto: o som de dentro é ajustado em cada clipe (abra o composto)
            return;
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let waiting = self.normalizing(id);
            let label = if waiting { "Medindo…" } else { "Normalizar volume" };
            if widgets::button_enabled(ui, BtnKind::Tonal, Some(icons::ADJUSTMENTS), label, !waiting)
                .on_hover_text("Ajusta o volume para o padrão das redes (-14 LUFS), medindo o som do trecho")
                .clicked()
            {
                match audio::item_lufs(&self.project, id, false) {
                    Some(l) => {
                        let g = audio::normalize_gain(l, TARGET);
                        it.volume = g.min(2.0);
                        if g > 2.0 {
                            self.notes.push((false, format!("O som está muito baixo ({l:.0} LUFS): ficou no volume máximo (200%)")));
                        }
                    }
                    None => self.normalize(id, TARGET),
                }
            }
        });
        let path = match it.kind {
            ItemKind::Media { asset, .. } => self.project.asset(asset).map(|a| a.path.clone()),
            _ => None,
        };
        let mut nr = it.denoise > 0.0;
        if panel::toggle_row(ui, p, &mut nr, "Reduzir ruído", "Tira chiado, vento e barulho de fundo da voz") {
            it.denoise = if nr { 0.8 } else { 0.0 };
        }
        if it.denoise > 0.0 {
            let mut a = it.denoise * 100.0;
            if slider_row(ui, p, "Intensidade", &mut a, 5.0..=100.0, |a| format!("{a:.0}%")).changed() {
                it.denoise = (a / 100.0).clamp(0.05, 1.0);
            }
            if let Some(path) = &path {
                if audio::denoised(path).is_none() {
                    let f = audio::working().filter(|w| w.1 && &w.0 == path).map(|w| w.2);
                    ui.label(RichText::new(format!("Preparando o som limpo… {:.0}%", f.unwrap_or(0.0) * 100.0)).font(font(11.5)).color(p.text_muted));
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                }
            }
        }
        let mut duck = it.duck.is_some();
        if panel::toggle_row(ui, p, &mut duck, "Abaixar quando houver fala", "Para música de fundo: baixa sozinha enquanto alguém fala") {
            it.duck = if duck { Some(-12.0) } else { None };
        }
        if let Some(db) = it.duck {
            let mut v = -db;
            if slider_row(ui, p, "Quanto abaixa", &mut v, 3.0..=30.0, |v| format!("-{v:.0} dB")).changed() {
                it.duck = Some(-v);
            }
        }
    }

    fn item_props(&mut self, ui: &mut egui::Ui, p: &theme::Palette, orig: Item) {
        let mut it = orig.clone();
        let id = it.id;
        let (icon, kind) = match &it.kind {
            ItemKind::Media { video: true, .. } => (icons::MOVIE, "Vídeo"),
            ItemKind::Media { .. } => (icons::MUSIC, "Áudio"),
            ItemKind::Image { .. } => (icons::IMAGE, "Imagem"),
            ItemKind::Text { .. } => (icons::TYPOGRAPHY, "Texto"),
            ItemKind::Shape { .. } => (icons::SHAPE, "Forma"),
            ItemKind::Adjust { .. } => (icons::ADJUSTMENTS, "Camada de ajuste"),
            ItemKind::Compound { .. } => (icons::STACK, "Composto"),
        };
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(10), p.secondary_container);
            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, icon, font(18.0), p.on_secondary_container);
            ui.vertical(|ui| {
                ui.add(egui::Label::new(RichText::new(it.label(&self.project)).font(font_semibold(14.0))).truncate());
                ui.label(RichText::new(format!("{kind} · {}", fmt_len(it.duration()))).font(font(12.0)).color(p.text_muted));
            });
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let inside = it.start < self.playhead && self.playhead < it.end();
            if widgets::toolbar_button(ui, icons::SCISSORS, "Dividir", p.text, inside, false).clicked() {
                self.split_at_playhead();
            }
            if widgets::toolbar_button(ui, icons::COPY_PLUS, "Duplicar", p.text, true, false).clicked() {
                self.duplicate();
            }
            if widgets::toolbar_button(ui, icons::TRASH, "Excluir", p.danger, true, false).clicked() {
                self.delete_selected();
            }
        });
        if self.project.item(id).is_none() {
            return;
        }
        let tab = if it.is_visual() {
            ui.add_space(6.0);
            let mut tab = self.insp_tab;
            tab_row(
                ui,
                p,
                &mut tab,
                &[(InspTab::General, "Geral"), (InspTab::Color, "Cor"), (InspTab::Effects, "Efeitos"), (InspTab::Mask, "Máscara"), (InspTab::Animate, "Animar")],
            );
            self.insp_tab = tab;
            tab
        } else {
            InspTab::General
        };
        self.kfc = self.kf_for(&it);
        match tab {
            InspTab::General => self.general_props(ui, p, &mut it, &orig),
            InspTab::Color => self.color_props(ui, p, &mut it),
            InspTab::Effects => self.effect_props(ui, p, &mut it),
            InspTab::Mask => self.mask_props(ui, p, &mut it),
            InspTab::Animate => self.animate_props(ui, p, &mut it),
        }
        if let Some(t) = self.kfc.seek.take() {
            self.pause();
            self.seek(t);
        }
        if self.project.item(id).is_none() {
            return;
        }
        // aplica
        if it != orig {
            let speed = it.speed;
            if let Some(x) = self.project.item_mut(id) {
                let keep_speed = x.speed;
                *x = it;
                x.speed = keep_speed;
            }
            if (speed - orig.speed).abs() > 1e-9 {
                self.project.set_speed(id, speed);
            }
        }
    }

    /// Aba "Geral": texto/forma, velocidade, áudio, aparecer, posição, recorte.
    /// Pode aplicar e devolver mais cedo (separar o áudio).
    fn general_props(&mut self, ui: &mut egui::Ui, p: &theme::Palette, it: &mut Item, orig: &Item) {
        let id = it.id;

        // ---------------------------------------------------- camada de ajuste
        if it.is_adjust() {
            section(ui, p, icons::ADJUSTMENTS, "Camada de ajuste");
            ui.label(
                RichText::new("Aplica a cor, o filtro, a LUT e os efeitos dela a tudo o que está nas trilhas abaixo, enquanto durar. Use a máscara para ajustar só uma parte da tela.")
                    .font(font(12.0))
                    .color(p.text_muted),
            );
            ui.horizontal_wrapped(|ui| {
                if widgets::button_small(ui, BtnKind::Tonal, Some(icons::PALETTE), "Cor").clicked() {
                    self.insp_tab = InspTab::Color;
                }
                if widgets::button_small(ui, BtnKind::Tonal, Some(icons::SPARKLE), "Efeitos").clicked() {
                    self.insp_tab = InspTab::Effects;
                }
                if widgets::button_small(ui, BtnKind::Tonal, Some(icons::SHAPE), "Máscara").clicked() {
                    self.insp_tab = InspTab::Mask;
                }
            });
            prop_row(ui, p, it, Prop::Opacity, &mut self.kfc);
            blend_menu(ui, p, it);
        }


        // ---------------------------------------------------- texto
        if let ItemKind::Text { text, style, .. } = &mut it.kind {
            section(ui, p, icons::TYPOGRAPHY, "Texto");
            let te = egui::TextEdit::multiline(text).desired_rows(3).desired_width(f32::INFINITY).font(font(14.0)).hint_text("Digite o texto");
            let r = ui.add(te);
            if self.focus_text {
                r.request_focus();
                self.focus_text = false;
            }
            ui.add_space(4.0);
            ui.label(RichText::new("Fonte").font(font(12.5)).color(p.text_muted));
            let fonts = self.fonts.clone();
            egui::ComboBox::from_id_salt(("font", id)).width(ui.available_width()).selected_text(style.font.clone()).show_ui(ui, |ui| {
                for f in &fonts {
                    ui.selectable_value(&mut style.font, f.clone(), f.as_str());
                }
            });
            if widgets::button_small(ui, BtnKind::Text, Some(icons::PLUS), "Adicionar fonte (TTF/OTF)…").clicked() {
                if let Some(path) = rfd::FileDialog::new().add_filter("Fontes", &["ttf", "otf", "TTF", "OTF"]).pick_file() {
                    match filume_core::vedit::text::add_user_font(&path) {
                        Ok(name) => {
                            self.fonts = filume_core::vedit::text::fonts();
                            style.font = name;
                        }
                        Err(e) => self.notes.push((false, e)),
                    }
                }
            }
            let mut size = style.size * 100.0;
            if slider_row(ui, p, "Tamanho", &mut size, 2.0..=30.0, |size| format!("{:.0}", size * 10.0)).changed() {
                style.size = size / 100.0;
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let bcol = if style.bold { Some(p.primary) } else { None };
                if widgets::icon_button_sized(ui, icons::BOLD, "Negrito", 34.0, bcol).clicked() {
                    style.bold = !style.bold;
                }
                ui.add_space(6.0);
                let mut al = style.align;
                widgets::segmented_icons(ui, &mut al, &[(TextAlign::Left, icons::ALIGN_LEFT, ""), (TextAlign::Center, icons::ALIGN_CENTER, ""), (TextAlign::Right, icons::ALIGN_RIGHT, "")]);
                style.align = al;
            });
            ui.label(RichText::new("Cor").font(font(12.5)).color(p.text_muted));
            color_row(ui, p, &mut style.color, "tcol");
            let mut has_bg = style.background.is_some();
            if panel::toggle_row(ui, p, &mut has_bg, "Caixa atrás do texto", "Ajuda a ler sobre imagens claras") {
                style.background = if has_bg { Some([0, 0, 0, 170]) } else { None };
            }
            if let Some(bg) = &mut style.background {
                color_row(ui, p, bg, "tbg");
                let mut a = bg[3] as f32 / 2.55;
                if slider_row(ui, p, "Opacidade da caixa", &mut a, 0.0..=100.0, |a| format!("{:.0}%", a)).changed() {
                    bg[3] = (a * 2.55).round() as u8;
                }
            }
            let mut has_ol = style.outline.is_some();
            if panel::toggle_row(ui, p, &mut has_ol, "Contorno", "Borda em volta das letras") {
                style.outline = if has_ol { Some([0, 0, 0, 255]) } else { None };
            }
            if let Some(ol) = &mut style.outline {
                color_row(ui, p, ol, "tol");
                let mut w = style.outline_width * 100.0;
                if slider_row(ui, p, "Espessura", &mut w, 2.0..=25.0, |w| format!("{:.0}", w)).changed() {
                    style.outline_width = w / 100.0;
                }
            }
            let mut has_sh = style.shadow.is_some();
            if panel::toggle_row(ui, p, &mut has_sh, "Sombra", "Sombra suave atrás do texto") {
                style.shadow = if has_sh { Some([0, 0, 0, 170]) } else { None };
            }
            if let Some(sh) = &mut style.shadow {
                color_row(ui, p, sh, "tsh");
            }
        }

        // ---------------------------------------------------- forma
        if let ItemKind::Shape { shape, .. } = &mut it.kind {
            section(ui, p, icons::SHAPE, "Forma");
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                for k in ShapeKind::ALL {
                    if chip(ui, p, k.name(), shape.kind == k).clicked() {
                        shape.kind = k;
                    }
                }
            });
            ui.label(RichText::new("Cor").font(font(12.5)).color(p.text_muted));
            color_row(ui, p, &mut shape.color, "scol");
            let mut a = shape.color[3] as f32 / 2.55;
            if slider_row(ui, p, "Opacidade da cor", &mut a, 0.0..=100.0, |a| format!("{:.0}%", a)).changed() {
                shape.color[3] = (a * 2.55).round() as u8;
            }
            let mut w = shape.w * 100.0;
            if slider_row(ui, p, "Largura", &mut w, 1.0..=100.0, |w| format!("{:.0}%", w)).changed() {
                shape.w = w / 100.0;
            }
            let mut h = shape.h * 100.0;
            if slider_row(ui, p, "Altura", &mut h, 1.0..=100.0, |h| format!("{:.0}%", h)).changed() {
                shape.h = h / 100.0;
            }
            if shape.kind.outlined() {
                let mut b = shape.border * 100.0;
                if slider_row(ui, p, "Espessura da borda", &mut b, 0.2..=15.0, |b| format!("{:.1}", b).replace('.', ",")).changed() {
                    shape.border = b / 100.0;
                }
            }
        }

        // ---------------------------------------------------- velocidade
        if matches!(it.kind, ItemKind::Media { .. }) {
            section(ui, p, icons::GAUGE, "Velocidade");
            let mut lv = it.speed.log2() as f32;
            let r = slider_row(ui, p, "Velocidade", &mut lv, -3.32..=4.0, |lv| speed_text(2f64.powf(lv as f64)));
            if r.changed() {
                let mut s = 2f64.powf(lv as f64);
                for snap in [0.25, 0.5, 1.0, 1.5, 2.0, 4.0, 8.0, 16.0] {
                    if (s / snap - 1.0).abs() < 0.04 {
                        s = snap;
                    }
                }
                it.speed = s.clamp(0.1, 16.0);
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for s in [0.5, 1.0, 1.5, 2.0, 4.0] {
                    let on = (it.speed - s).abs() < 1e-6;
                    if chip(ui, p, &speed_text(s), on).clicked() {
                        it.speed = s;
                    }
                }
            });
            if it.has_audio_part() && (it.speed - 1.0).abs() > 0.01 {
                ui.label(RichText::new("O som acompanha a velocidade (fica mais agudo ou mais grave).").font(font(11.5)).color(p.text_muted));
            }
        }

        // ---------------------------------------------------- áudio
        if it.has_audio_part() {
            section(ui, p, icons::VOLUME, "Áudio");
            prop_row(ui, p, it, Prop::Volume, &mut self.kfc);
            let mut detach = false;
            ui.horizontal_wrapped(|ui| {
                let (ic, lbl) = if it.muted { (icons::VOLUME, "Ligar o som") } else { (icons::VOLUME_OFF, "Silenciar") };
                if widgets::button_small(ui, BtnKind::Tonal, Some(ic), lbl).clicked() {
                    it.muted = !it.muted;
                }
                if matches!(it.kind, ItemKind::Media { video: true, audio: true, .. })
                    && widgets::button_small(ui, BtnKind::Tonal, Some(icons::MUSIC), "Separar o áudio").on_hover_text("O som vira um clipe próprio numa trilha abaixo").clicked()
                {
                    detach = true;
                }
            });
            self.audio_tools(ui, p, it);
            if detach {
                // aplica o que já mudou e separa (o resto do painel vem no próximo quadro)
                if *it != *orig {
                    if let Some(x) = self.project.item_mut(id) {
                        *x = it.clone();
                    }
                }
                if let Some(nid) = self.project.detach_audio(id) {
                    self.sel = vec![nid];
                }
                // o item já foi aplicado: não aplicar de novo por cima
                *it = self.project.item(id).cloned().unwrap_or_else(|| it.clone());
                return;
            }
        }

        // ---------------------------------------------------- entrada/saída
        {
            section(ui, p, icons::CIRCLE_HALF, "Aparecer e sumir aos poucos");
            let max = (it.duration() as f32 / SEC as f32 / 2.0).min(5.0).max(0.1);
            let mut fi = it.fade_in as f32 / SEC as f32;
            if slider_row(ui, p, "Entrada", &mut fi, 0.0..=max, |fi| format!("{:.1} s", fi).replace('.', ",")).changed() {
                it.fade_in = (fi * SEC as f32).round() as i64;
            }
            let mut fo = it.fade_out as f32 / SEC as f32;
            if slider_row(ui, p, "Saída", &mut fo, 0.0..=max, |fo| format!("{:.1} s", fo).replace('.', ",")).changed() {
                it.fade_out = (fo * SEC as f32).round() as i64;
            }
        }

        // ---------------------------------------------------- imagem
        if it.is_visual() && !it.is_adjust() {
            section(ui, p, icons::LAYERS, "Posição e tamanho");
            if !it.is_generated() {
                let mut fit = it.tf.fit;
                ui.horizontal(|ui| {
                    super::seg_labeled(ui, &mut fit, &[(Fit::Fit, icons::ASPECT_RATIO, "Caber"), (Fit::Fill, icons::FULLSCREEN, "Preencher")]);
                });
                if fit != it.tf.fit {
                    it.tf.fit = fit;
                    it.tf.scale = 1.0;
                    it.tf.x = 0.0;
                    it.tf.y = 0.0;
                }
            }
            for prop in [Prop::Scale, Prop::X, Prop::Y, Prop::Rotation] {
                prop_row(ui, p, it, prop, &mut self.kfc);
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if widgets::icon_button_sized(ui, icons::ARROW_COUNTER_CLOCKWISE, "Girar 90° à esquerda", 34.0, None).clicked() {
                    it.tf.rotation = ((it.tf.rotation - 90.0 + 180.0).rem_euclid(360.0) - 180.0).round();
                }
                if widgets::icon_button_sized(ui, icons::ARROW_CLOCKWISE, "Girar 90° à direita", 34.0, None).clicked() {
                    it.tf.rotation = ((it.tf.rotation + 90.0 + 180.0).rem_euclid(360.0) - 180.0).round();
                }
                let hc = if it.tf.flip_h { Some(p.primary) } else { None };
                if widgets::icon_button_sized(ui, icons::FLIP_HORIZONTAL, "Espelhar na horizontal", 34.0, hc).clicked() {
                    it.tf.flip_h = !it.tf.flip_h;
                }
                let vc = if it.tf.flip_v { Some(p.primary) } else { None };
                if widgets::icon_button_sized(ui, icons::FLIP_VERTICAL, "Espelhar na vertical", 34.0, vc).clicked() {
                    it.tf.flip_v = !it.tf.flip_v;
                }
                if widgets::icon_button_sized(ui, icons::ARROWS_CLOCKWISE, "Voltar ao original", 34.0, None).clicked() {
                    let fit = if it.is_generated() { it.tf.fit } else { Fit::Fit };
                    let keep_y = if it.is_generated() { it.tf.y } else { 0.0 };
                    it.tf = Transform { fit, y: keep_y, ..Transform::default() };
                }
            });
            prop_row(ui, p, it, Prop::Opacity, &mut self.kfc);
            blend_menu(ui, p, it);
            if it.is_base() {
                section(ui, p, icons::PIP, "Imagem na imagem");
                ui.label(RichText::new("Encolhe e põe num canto (use numa trilha acima do vídeo principal).").font(font(12.0)).color(p.text_muted));
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    let (cw, chh) = (self.project.canvas.width as f32, self.project.canvas.height as f32);
                    for (name, sx, sy) in [("↖", -1.0, -1.0), ("↗", 1.0, -1.0), ("↙", -1.0, 1.0), ("↘", 1.0, 1.0), ("Centro", 0.0, 0.0)] {
                        if chip(ui, p, name, false).on_hover_text("Imagem na imagem neste canto").clicked() {
                            it.tf.fit = Fit::Fit;
                            it.tf.rotation = 0.0;
                            it.tf.scale = if sx == 0.0 { 0.5 } else { 0.33 };
                            // tamanho na tela (frações) para encostar com margem de 3%
                            if let Some(g) = filume_core::vedit::compose::geometry(&self.project, it, cw, chh, None) {
                                let (fw, fh) = (g.hw * 2.0 / cw, g.hh * 2.0 / chh);
                                let m = 0.03;
                                it.tf.x = sx * (0.5 - fw / 2.0 - m * chh / cw);
                                it.tf.y = sy * (0.5 - fh / 2.0 - m);
                            }
                        }
                    }
                });
            }
            if !it.is_generated() {
                section(ui, p, icons::CROP, "Recortar");
                for prop in [Prop::CropLeft, Prop::CropTop, Prop::CropRight, Prop::CropBottom] {
                    prop_row(ui, p, it, prop, &mut self.kfc);
                }
            }
        }
    }

    /// Aba "Cor": filtros prontos, ajustes e LUT.
    fn color_props(&mut self, ui: &mut egui::Ui, p: &theme::Palette, it: &mut Item) {
        section(ui, p, icons::FILTER, "Filtros");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            if chip(ui, p, "Nenhum", it.filter.is_none()).clicked() {
                it.filter = None;
            }
            for f in Filter::ALL {
                let on = it.filter.is_some_and(|(x, _)| x == f);
                if chip(ui, p, f.name(), on).clicked() {
                    let amount = it.filter.map(|(_, a)| a).unwrap_or(1.0);
                    it.filter = Some((f, amount));
                }
            }
        });
        if let Some((f, _)) = it.filter {
            prop_row_l(ui, p, it, Prop::Filter, &mut self.kfc, &format!("Intensidade ({})", f.name()));
        }

        section(ui, p, icons::ADJUSTMENTS, "Ajustes");
        for prop in [Prop::Exposure, Prop::Contrast, Prop::Saturation, Prop::Vibrance, Prop::Temperature, Prop::Tint] {
            prop_row(ui, p, it, prop, &mut self.kfc);
        }
        if !it.color.is_identity() && widgets::button_small(ui, BtnKind::Text, Some(icons::ARROWS_CLOCKWISE), "Zerar ajustes").clicked() {
            it.color = Default::default();
        }

        section(ui, p, icons::PALETTE, "LUT (.cube)");
        ui.label(RichText::new("Tabela de cores de outros programas (Premiere, DaVinci, câmeras).").font(font(12.0)).color(p.text_muted));
        match &mut it.lut {
            None => {
                if widgets::button_small(ui, BtnKind::Tonal, Some(icons::FOLDER_OPEN), "Escolher arquivo .cube…").clicked() {
                    self.pick_lut(it);
                }
            }
            Some(l) => {
                let name = l.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                ui.add(egui::Label::new(RichText::new(name).font(font_semibold(12.5))).truncate());
                let mut v = l.amount * 100.0;
                if slider_row(ui, p, "Intensidade", &mut v, 0.0..=100.0, |v| format!("{:.0}%", v)).changed() {
                    l.amount = v / 100.0;
                }
                let mut remove = false;
                let mut change = false;
                ui.horizontal(|ui| {
                    change = widgets::button_small(ui, BtnKind::Tonal, Some(icons::REPLACE), "Trocar…").clicked();
                    remove = widgets::button_small(ui, BtnKind::Text, Some(icons::TRASH), "Remover").clicked();
                });
                if remove {
                    it.lut = None;
                } else if change {
                    self.pick_lut(it);
                }
            }
        }
    }

    fn pick_lut(&mut self, it: &mut Item) {
        let Some(path) = rfd::FileDialog::new().add_filter("LUT", &["cube", "CUBE"]).pick_file() else { return };
        match filume_core::vedit::fx::Lut3::load(&path) {
            Ok(_) => {
                let amount = it.lut.as_ref().map(|l| l.amount).unwrap_or(1.0);
                it.lut = Some(Lut { path, amount });
            }
            Err(e) => self.notes.push((false, e)),
        }
    }

    /// Aba "Efeitos": efeitos com intensidade e fundo verde.
    fn effect_props(&mut self, ui: &mut egui::Ui, p: &theme::Palette, it: &mut Item) {
        section(ui, p, icons::SPARKLE, "Efeitos");
        ui.label(RichText::new("Toque para ligar; ajuste a intensidade abaixo.").font(font(12.0)).color(p.text_muted));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            for k in EffectKind::ALL {
                // movimentos não fazem sentido na camada de ajuste (ela não tem imagem própria)
                if it.is_adjust() && k.is_motion() {
                    continue;
                }
                let on = it.effects.iter().any(|e| e.kind == k);
                if chip(ui, p, k.name(), on).clicked() {
                    if on {
                        it.effects.retain(|e| e.kind != k);
                    } else {
                        // aproximar e afastar não combinam
                        if k == EffectKind::ZoomIn {
                            it.effects.retain(|e| e.kind != EffectKind::ZoomOut);
                        }
                        if k == EffectKind::ZoomOut {
                            it.effects.retain(|e| e.kind != EffectKind::ZoomIn);
                        }
                        let amount = match k {
                            EffectKind::Blur | EffectKind::Glitch => 0.4,
                            EffectKind::Vignette | EffectKind::Glow | EffectKind::Vhs => 0.6,
                            _ => 1.0,
                        };
                        it.effects.push(Effect { kind: k, amount });
                    }
                }
            }
        });
        let kinds: Vec<EffectKind> = it.effects.iter().map(|e| e.kind).collect();
        for k in kinds {
            if k == EffectKind::Roll {
                ui.label(RichText::new("Rolagem: o item sobe pela tela durante toda a duração dele.").font(font(12.0)).color(p.text_muted));
                continue;
            }
            prop_row(ui, p, it, Prop::Effect(k), &mut self.kfc);
        }

        if it.is_base() {
            section(ui, p, icons::BACKGROUND, "Fundo verde (chroma key)");
            ui.label(RichText::new("Deixa uma cor transparente para mostrar o que está na trilha de baixo.").font(font(12.0)).color(p.text_muted));
            let mut on = it.chroma.is_some();
            if panel::toggle_row(ui, p, &mut on, "Remover cor", "") {
                it.chroma = if on { Some(ChromaKey::default()) } else { None };
            }
            if let Some(k) = &mut it.chroma {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    for (name, c) in [("Verde", [0u8, 177, 64]), ("Azul", [0, 71, 187])] {
                        if chip(ui, p, name, k.color == c).clicked() {
                            k.color = c;
                        }
                    }
                    let mut c4 = [k.color[0], k.color[1], k.color[2], 255];
                    let mut col = c32(c4);
                    if egui::widgets::color_picker::color_edit_button_srgba(ui, &mut col, egui::widgets::color_picker::Alpha::Opaque).changed() {
                        c4 = col.to_srgba_unmultiplied();
                        k.color = [c4[0], c4[1], c4[2]];
                    }
                    let picking = self.stage.eyedrop == Some(it.id);
                    if widgets::icon_button_sized(ui, icons::TARGET, "Conta-gotas: clique na cor na prévia", 30.0, picking.then_some(p.primary)).clicked() {
                        self.stage.eyedrop = if picking { None } else { Some(it.id) };
                        self.pause();
                    }
                });
                let mut v = k.threshold * 100.0;
                if slider_row(ui, p, "Tolerância", &mut v, 0.0..=100.0, |v| format!("{:.0}", v)).changed() {
                    k.threshold = v / 100.0;
                }
                let mut v = k.smooth * 100.0;
                if slider_row(ui, p, "Suavidade da borda", &mut v, 0.0..=100.0, |v| format!("{:.0}", v)).changed() {
                    k.smooth = v / 100.0;
                }
                let mut spill = k.spill;
                if panel::toggle_row(ui, p, &mut spill, "Tirar reflexo da cor", "Remove o tom verde nas bordas") {
                    k.spill = spill;
                }
            }
        }
    }

    /// Aba "Máscara": forma, posição, tamanho, suavizar, expandir, inverter.
    fn mask_props(&mut self, ui: &mut egui::Ui, p: &theme::Palette, it: &mut Item) {
        section(ui, p, icons::SHAPE, "Máscara");
        ui.label(RichText::new("Mostra só uma parte da camada. Ajuste aqui ou arrastando as alças na prévia.").font(font(12.0)).color(p.text_muted));
        let cur = it.mask.as_ref().map(|m| m.kind);
        let mut pick: Option<Option<MaskKind>> = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            if chip(ui, p, "Nenhuma", cur.is_none()).clicked() {
                pick = Some(None);
            }
            for k in MaskKind::ALL {
                if chip(ui, p, k.name(), cur == Some(k)).clicked() && cur != Some(k) {
                    pick = Some(Some(k));
                }
            }
        });
        if let Some(choice) = pick {
            let old = it.mask.take();
            match choice {
                None => {
                    // some com a máscara e com os keyframes dela
                    it.channels.retain(|k, _| !k.starts_with("mask."));
                }
                Some(k) => {
                    let mut m = Mask::new(k);
                    if let Some(o) = old {
                        // mantém onde estava e como estava a borda
                        (m.x, m.y, m.feather, m.expand, m.invert) = (o.x, o.y, o.feather, o.expand, o.invert);
                        if k != MaskKind::Split && o.kind != MaskKind::Split {
                            m.rotation = o.rotation;
                        }
                    }
                    it.mask = Some(m);
                }
            }
        }
        let Some(kind) = it.mask.as_ref().map(|m| m.kind) else {
            ui.add_space(6.0);
            ui.label(RichText::new("Dica: na camada de ajuste, a máscara escolhe onde o ajuste aparece.").font(font(11.5)).color(p.text_muted));
            return;
        };
        for prop in Prop::MASK {
            if prop.applies(it) {
                prop_row_l(ui, p, it, prop, &mut self.kfc, &short_label(prop));
            }
        }
        let mut inv = it.mask.as_ref().is_some_and(|m| m.invert);
        if panel::toggle_row(ui, p, &mut inv, "Inverter", "Mostra o lado de fora da máscara") {
            if let Some(m) = &mut it.mask {
                m.invert = inv;
            }
        }
        if kind == MaskKind::Free {
            section(ui, p, icons::PENCIL, "Pontos");
            ui.label(
                RichText::new("Na prévia: arraste os pontos; clique duplo na linha põe um ponto; clique duplo num ponto troca curva/canto; botão direito num ponto tira o ponto.")
                    .font(font(12.0))
                    .color(p.text_muted),
            );
            ui.horizontal_wrapped(|ui| {
                if widgets::button_small(ui, BtnKind::Tonal, None, "Tudo curva").clicked() {
                    if let Some(m) = &mut it.mask {
                        m.points.iter_mut().for_each(|q| q.smooth = true);
                    }
                }
                if widgets::button_small(ui, BtnKind::Tonal, None, "Tudo canto").clicked() {
                    if let Some(m) = &mut it.mask {
                        m.points.iter_mut().for_each(|q| q.smooth = false);
                    }
                }
            });
        }
        ui.add_space(4.0);
        if widgets::button_small(ui, BtnKind::Text, Some(icons::ARROWS_CLOCKWISE), "Recomeçar a máscara").clicked() {
            it.channels.retain(|k, _| !k.starts_with("mask."));
            let inv = it.mask.as_ref().is_some_and(|m| m.invert);
            let mut m = Mask::new(kind);
            m.invert = inv;
            it.mask = Some(m);
        }
    }

    /// Aba "Animar": entrada, saída e transição.
    fn animate_props(&mut self, ui: &mut egui::Ui, p: &theme::Palette, it: &mut Item) {
        section(ui, p, icons::KEYFRAME, "Keyframes");
        self.keyframes_panel(ui, p, it);
        let is_text = matches!(it.kind, ItemKind::Text { .. });
        let len = it.duration() as f32 / SEC as f32;
        let prev = self.project.prev_adjacent(it.id).map(|x| x.duration());
        if prev.is_some() || it.is_base() {
            section(ui, p, icons::ARROWS_EXCHANGE, "Transição de entrada");
        }
        match prev {
            None if !it.is_base() => {}
            None => {
                ui.label(
                    RichText::new("Encoste este clipe logo depois de outro, na mesma trilha, para escolher uma transição entre os dois.")
                        .font(font(12.0))
                        .color(p.text_muted),
                );
            }
            Some(prev_len) => {
                let cur = it.transition;
                let mut next = cur;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    if chip(ui, p, "Nenhuma", cur.is_none()).clicked() {
                        next = None;
                    }
                    for k in TransKind::ALL {
                        if chip(ui, p, k.name(), cur.is_some_and(|t| t.kind == k)).clicked() {
                            next = Some(Transition { kind: k, duration: cur.map(|t| t.duration).unwrap_or(SEC) });
                        }
                    }
                });
                if let Some(t) = &mut next {
                    let max = (len.min(prev_len as f32 / SEC as f32)).clamp(0.2, 4.0);
                    let mut v = (t.duration as f32 / SEC as f32).min(max);
                    if slider_row(ui, p, "Duração", &mut v, 0.1..=max, secs).changed() {
                        t.duration = (v * SEC as f32).round() as i64;
                    }
                    ui.label(RichText::new("Dica: arraste as bordas da marca da transição na linha do tempo.").font(font(11.5)).color(p.text_muted));
                }
                it.transition = next;
            }
        }
        for (out, title) in [(false, "Entrada"), (true, "Saída")] {
            section(ui, p, icons::BOLT, title);
            let cur = if out { it.anim_out } else { it.anim_in };
            let mut next = cur;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                if chip(ui, p, "Nenhuma", cur.is_none()).clicked() {
                    next = None;
                }
                for k in AnimKind::ALL {
                    if k == AnimKind::Typewriter && !is_text {
                        continue;
                    }
                    if chip(ui, p, k.name(), cur.is_some_and(|a| a.kind == k)).clicked() {
                        let d = cur.map(|a| a.duration).unwrap_or(if k == AnimKind::Typewriter { 1_500_000 } else { 600_000 });
                        next = Some(Anim { kind: k, duration: d });
                    }
                }
            });
            if let Some(a) = &mut next {
                let mut v = a.duration as f32 / SEC as f32;
                let max = (len / 2.0).clamp(0.2, 5.0);
                if slider_row(ui, p, "Duração", &mut v, 0.1..=max, secs).changed() {
                    a.duration = (v * SEC as f32).round() as i64;
                }
            }
            if out {
                it.anim_out = next;
            } else {
                it.anim_in = next;
            }
        }

    }

    fn project_props(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.label(widgets::title("Projeto", 20.0));
        ui.label(RichText::new("Selecione um clipe para ver as propriedades dele.").font(font(12.5)).color(p.text_muted));

        section(ui, p, icons::ASPECT_RATIO, "Proporção");
        let (cw, chh) = (self.project.canvas.width, self.project.canvas.height);
        let cur = aspect_label(cw, chh);
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            for (w, h, name) in ASPECTS {
                let on = cur == name;
                let (r, resp) = ui.allocate_exact_size(Vec2::new(78.0, 64.0), Sense::click());
                let painter = ui.painter_at(r);
                painter.rect_filled(r, CornerRadius::same(12), if on { p.secondary_container } else if resp.hovered() { p.surface_highest } else { p.surface_high });
                let k = 28.0 / (w.max(h) as f32);
                let box_r = egui::Rect::from_center_size(r.center() - Vec2::new(0.0, 8.0), Vec2::new(w as f32 * k, h as f32 * k));
                painter.rect_stroke(box_r, CornerRadius::same(3), egui::Stroke::new(1.5_f32, if on { p.on_secondary_container } else { p.text_muted }), egui::StrokeKind::Inside);
                painter.text(r.center_bottom() - Vec2::new(0.0, 8.0), egui::Align2::CENTER_BOTTOM, name, font_semibold(12.0), if on { p.on_secondary_container } else { p.text });
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    pick = Some((w, h));
                }
            }
        });
        if let Some((w, h)) = pick {
            self.set_aspect(w, h);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Tamanho").font(font(12.5)).color(p.text_muted));
            let mut w = self.project.canvas.width as i32;
            let mut h = self.project.canvas.height as i32;
            let rw = ui.add(egui::DragValue::new(&mut w).range(16..=7680).speed(2.0).suffix(" px"));
            ui.label("×");
            let rh = ui.add(egui::DragValue::new(&mut h).range(16..=7680).speed(2.0).suffix(" px"));
            if rw.changed() || rh.changed() {
                self.project.canvas.width = filume_core::vedit::project::even(w as u32);
                self.project.canvas.height = filume_core::vedit::project::even(h as u32);
            }
        });

        section(ui, p, icons::BACKGROUND, "Fundo");
        ui.label(RichText::new("Aparece onde o vídeo não cobre a tela.").font(font(12.0)).color(p.text_muted));
        let mut blur = matches!(self.project.canvas.background, Background::Blur);
        ui.horizontal(|ui| {
            super::seg_labeled(ui, &mut blur, &[(false, icons::PALETTE, "Cor"), (true, icons::DROP, "Desfoque")]);
        });
        if blur && !matches!(self.project.canvas.background, Background::Blur) {
            self.project.canvas.background = Background::Blur;
        }
        if !blur {
            let mut c = match self.project.canvas.background {
                Background::Color(c) => c,
                Background::Blur => [0, 0, 0, 255],
            };
            color_row(ui, p, &mut c, "bg");
            c[3] = 255;
            self.project.canvas.background = Background::Color(c);
        }

        section(ui, p, icons::MOVIE, "Quadros por segundo");
        let cur_fps = self.project.canvas.fps();
        let mut sel = [24.0, 25.0, 30.0, 50.0, 60.0].iter().copied().find(|f| (cur_fps - *f).abs() < 0.05).unwrap_or(cur_fps);
        let before = sel;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for f in [24.0, 25.0, 30.0, 50.0, 60.0] {
                let on = (sel - f).abs() < 0.05;
                if chip(ui, p, &format!("{}", f as i32), on).clicked() {
                    sel = f;
                }
            }
        });
        if (sel - before).abs() > 0.001 {
            let (n, d) = fps_fraction(sel);
            self.project.canvas.fps_num = n;
            self.project.canvas.fps_den = d;
        }
        ui.label(RichText::new(format!("Atual: {:.3}", cur_fps).trim_end_matches('0').trim_end_matches('.').replace('.', ",")).font(font(12.0)).color(p.text_muted));

        section(ui, p, icons::INFO, "Resumo");
        let n_items: usize = self.project.tracks.iter().map(|t| t.items.len()).sum();
        let info = format!(
            "{} × {} · {} trilha(s) · {} clipe(s)\nDuração: {}\nArquivo: {}",
            self.project.canvas.width,
            self.project.canvas.height,
            self.project.tracks.len(),
            n_items,
            fmt_len(self.project.duration()),
            self.path.display()
        );
        ui.label(RichText::new(info).font(font(12.0)).color(p.text_muted));
    }
}
