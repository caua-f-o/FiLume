//! Biblioteca do projeto (arquivos importados, com miniaturas) e modelos de texto.

use super::actions::Action;
use super::timeline::{AssetDrag, TransDrag};
use super::{fmt_len, Editor, LeftTab};
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::vedit::playback::thumbnail;
use filume_core::vedit::project::{Anim, AnimKind, Effect, EffectKind, Filter, Shape, ShapeKind, TransKind, Transition};
use filume_core::vedit::{AssetKind, Frame, Item, ItemKind, TextAlign, TextStyle, SEC};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, panel, theme, theme::font, theme::font_semibold};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

enum Thumb {
    Loading,
    Ready(egui::TextureHandle),
    None,
}

#[derive(Default)]
pub struct Library {
    thumbs: HashMap<u64, Thumb>,
    worker: Option<(Sender<(u64, PathBuf, bool, i64)>, Receiver<(u64, Option<Frame>)>)>,
    /// Arquivos a importar assim que o motor ficar pronto.
    pub queued: Vec<PathBuf>,
    /// Projeto a abrir assim que o motor ficar pronto.
    pub reopen: Option<PathBuf>,
    /// Prévias de efeitos e filtros (cena de exemplo).
    previews: HashMap<String, egui::TextureHandle>,
    /// Arquivo escolhido (um clique) para Inserir/Sobrescrever no cursor.
    pub picked: Option<u64>,
}

const RAIL_W: f32 = 58.0;
const PREV_W: u32 = 128;
const PREV_H: u32 = 72;

const TABS: [(LeftTab, &str, &str); 8] = [
    (LeftTab::Media, icons::PHOTO_VIDEO, "Mídia"),
    (LeftTab::Audio, icons::MUSIC, "Áudio"),
    (LeftTab::Text, icons::TYPOGRAPHY, "Texto"),
    (LeftTab::Captions, icons::SUBTITLES, "Legendas"),
    (LeftTab::Elements, icons::SHAPE, "Formas"),
    (LeftTab::Effects, icons::SPARKLE, "Efeitos"),
    (LeftTab::Filters, icons::FILTER, "Filtros"),
    (LeftTab::Transitions, icons::ARROWS_EXCHANGE, "Transições"),
];

fn default_amount(k: EffectKind) -> f32 {
    match k {
        EffectKind::Blur | EffectKind::Glitch => 0.4,
        EffectKind::Vignette | EffectKind::Glow | EffectKind::Vhs => 0.6,
        _ => 1.0,
    }
}

/// Cena de exemplo para as prévias: céu, sol, morros e uma pessoa.
fn sample_scene() -> &'static Frame {
    static SCENE: std::sync::OnceLock<Frame> = std::sync::OnceLock::new();
    SCENE.get_or_init(|| {
        let (w, h) = (PREV_W, PREV_H);
        let mut px = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
                let sky = [70.0 + 120.0 * fy, 130.0 + 70.0 * fy, 220.0 - 40.0 * fy];
                let mut c = sky;
                let (sx, sy) = (fx - 0.72, (fy - 0.3) * h as f32 / w as f32);
                let d = (sx * sx + sy * sy).sqrt();
                if d < 0.08 {
                    c = [255.0, 214.0, 90.0];
                } else if d < 0.16 {
                    let k = (0.16 - d) / 0.08 * 0.5;
                    c = [c[0] + (255.0 - c[0]) * k, c[1] + (220.0 - c[1]) * k, c[2] + (120.0 - c[2]) * k];
                }
                let hill = 0.62 + 0.08 * (fx * 7.0).sin() + 0.04 * (fx * 15.0 + 1.0).sin();
                if fy > hill {
                    let g = (fy - hill) * 2.0;
                    c = [50.0 + 40.0 * g, 140.0 - 40.0 * g, 60.0];
                }
                // pessoa (pele, camiseta vermelha)
                let (cx, cy) = ((fx - 0.3) * w as f32, (fy - 0.45) * h as f32);
                if (cx * cx + cy * cy).sqrt() < 6.0 {
                    c = [232.0, 180.0, 140.0];
                } else if cx.abs() < 7.0 && cy > 6.0 && cy < 26.0 {
                    c = [215.0, 45.0, 55.0];
                }
                let i = ((y * w + x) * 4) as usize;
                px[i] = c[0].clamp(0.0, 255.0) as u8;
                px[i + 1] = c[1].clamp(0.0, 255.0) as u8;
                px[i + 2] = c[2].clamp(0.0, 255.0) as u8;
                px[i + 3] = 255;
            }
        }
        Frame { w, h, px }
    })
}

/// Botão do trilho de categorias (ícone com o nome embaixo).
fn rail_button(ui: &mut egui::Ui, p: &theme::Palette, icon: &str, label: &str, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(RAIL_W, 54.0), Sense::click());
    let painter = ui.painter_at(r);
    let pill = Rect::from_center_size(Pos2::new(r.center().x, r.top() + 18.0), Vec2::new(44.0, 28.0));
    if on {
        painter.rect_filled(pill, CornerRadius::same(14), p.secondary_container);
    } else if resp.hovered() {
        painter.rect_filled(pill, CornerRadius::same(14), theme::state_layer(p.text, 0.08));
    }
    let fg = if on { p.on_secondary_container } else { p.text_muted };
    painter.text(pill.center(), Align2::CENTER_CENTER, icon, font(18.0), fg);
    painter.text(Pos2::new(r.center().x, r.bottom() - 6.0), Align2::CENTER_BOTTOM, label, if on { font_semibold(10.5) } else { font(10.5) }, if on { p.text } else { p.text_muted });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Quadro de prévia de efeito/filtro, marcado quando está aplicado.
#[allow(clippy::too_many_arguments)]
fn preview_tile(ui: &mut egui::Ui, p: &theme::Palette, tex: &egui::TextureHandle, name: &str, on: bool, badge: Option<&str>, w: f32, enabled: bool) -> egui::Response {
    let th = (w * 9.0 / 16.0).round();
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, th + 22.0), if enabled { Sense::click() } else { Sense::hover() });
    let painter = ui.painter_at(r);
    let img = Rect::from_min_size(r.min, Vec2::new(w, th));
    egui::Image::new((tex.id(), img.size())).corner_radius(CornerRadius::same(10)).tint(if enabled { Color32::WHITE } else { Color32::from_gray(150) }).paint_at(ui, img);
    if let Some(b) = badge {
        painter.circle_filled(img.center(), 14.0, Color32::from_black_alpha(140));
        painter.text(img.center(), Align2::CENTER_CENTER, b, font(16.0), Color32::WHITE);
    }
    if on {
        painter.rect_stroke(img, CornerRadius::same(10), Stroke::new(2.5_f32, p.primary), StrokeKind::Inside);
        painter.circle_filled(img.right_top() + Vec2::new(-12.0, 12.0), 9.0, p.primary);
        painter.text(img.right_top() + Vec2::new(-12.0, 12.0), Align2::CENTER_CENTER, icons::CHECK, font(12.0), p.on_primary);
    } else if resp.hovered() && enabled {
        painter.rect_stroke(img, CornerRadius::same(10), Stroke::new(1.5_f32, p.outline), StrokeKind::Inside);
    }
    // nome cortado com "…" se não couber
    let f = if on { font_semibold(12.0) } else { font(12.0) };
    let col = if on { p.text } else { p.text_muted };
    let mut shown = name.to_string();
    while shown.chars().count() > 3 && painter.layout_no_wrap(shown.clone(), f.clone(), col).size().x > w - 6.0 {
        shown.pop();
        shown = format!("{}…", shown.trim_end_matches('…').trim_end());
    }
    painter.text(Pos2::new(r.center().x, r.bottom() - 2.0), Align2::CENTER_BOTTOM, shown, f, col);
    let resp = resp.on_hover_text(name);
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

impl Library {
    pub fn texture(&self, asset: u64) -> Option<&egui::TextureHandle> {
        match self.thumbs.get(&asset) {
            Some(Thumb::Ready(t)) => Some(t),
            _ => None,
        }
    }

    pub fn forget(&mut self, asset: u64) {
        self.thumbs.remove(&asset);
    }

    fn request(&mut self, ctx: &egui::Context, asset: u64, path: PathBuf, image: bool, dur: i64) {
        if self.thumbs.contains_key(&asset) {
            return;
        }
        let (tx, _) = self.worker.get_or_insert_with(|| {
            let (tx, rq) = channel::<(u64, PathBuf, bool, i64)>();
            let (done, rx) = channel();
            let c = ctx.clone();
            std::thread::spawn(move || {
                while let Ok((id, path, image, dur)) = rq.recv() {
                    let t = (dur / 3).min(SEC);
                    let f = thumbnail(&path, image, t, 320, 180).ok();
                    if done.send((id, f)).is_err() {
                        return;
                    }
                    c.request_repaint();
                }
            });
            (tx, rx)
        });
        let _ = tx.send((asset, path, image, dur));
        self.thumbs.insert(asset, Thumb::Loading);
    }

    fn receive(&mut self, ctx: &egui::Context) {
        let Some((_, rx)) = &self.worker else { return };
        let got: Vec<(u64, Option<Frame>)> = rx.try_iter().collect();
        for (id, f) in got {
            let t = match f {
                Some(f) if f.w > 0 && f.h > 0 => {
                    let img = egui::ColorImage::from_rgba_unmultiplied([f.w as usize, f.h as usize], &f.px);
                    Thumb::Ready(ctx.load_texture(format!("thumb-{id}"), img, egui::TextureOptions::LINEAR))
                }
                _ => Thumb::None,
            };
            self.thumbs.insert(id, t);
        }
    }
}

/// Modelos de texto oferecidos na aba Texto.
/// Modelo de texto pronto.
struct Preset {
    group: &'static str,
    name: &'static str,
    text: &'static str,
    style: TextStyle,
    x: f32,
    y: f32,
    anim_in: Option<(AnimKind, i64)>,
    anim_out: Option<(AnimKind, i64)>,
    roll: bool,
    duration: i64,
}

fn text_presets() -> Vec<Preset> {
    let base = TextStyle::default();
    let p = |group, name, text, style, y| Preset { group, name, text, style, x: 0.0, y, anim_in: None, anim_out: None, roll: false, duration: 5 * SEC };
    let fade = Some((AnimKind::Fade, 400_000));
    vec![
        p("Estilos", "Título", "Título", TextStyle { size: 0.11, bold: true, ..base.clone() }, -0.05),
        p("Estilos", "Subtítulo", "Subtítulo", TextStyle { size: 0.065, bold: false, ..base.clone() }, 0.08),
        p("Estilos", "Legenda", "Legenda na parte de baixo", TextStyle { size: 0.05, bold: false, background: Some([0, 0, 0, 170]), ..base.clone() }, 0.38),
        p("Estilos", "Destaque", "DESTAQUE", TextStyle { size: 0.09, bold: true, color: [255, 214, 10, 255], font: "Impact".into(), ..base.clone() }, 0.0),
        p(
            "Estilos",
            "Contornado",
            "CONTORNO",
            TextStyle { size: 0.1, bold: true, outline: Some([0, 0, 0, 255]), outline_width: 0.1, ..base.clone() },
            0.0,
        ),
        p("Estilos", "Com sombra", "Com sombra", TextStyle { size: 0.09, bold: true, shadow: Some([0, 0, 0, 190]), ..base.clone() }, 0.0),
        p("Estilos", "Texto simples", "Seu texto", TextStyle { size: 0.07, bold: false, ..base.clone() }, 0.0),
        Preset {
            x: -0.22,
            anim_in: Some((AnimKind::SlideRight, 600_000)),
            anim_out: fade,
            ..p(
                "Terço inferior",
                "Nome e cargo",
                "Nome Sobrenome\nCargo ou descrição",
                TextStyle { size: 0.045, bold: true, background: Some([15, 15, 20, 215]), align: TextAlign::Left, ..base.clone() },
                0.32,
            )
        },
        Preset {
            x: -0.22,
            anim_in: Some((AnimKind::Rise, 500_000)),
            anim_out: fade,
            ..p(
                "Terço inferior",
                "Etiqueta clara",
                "Nome Sobrenome",
                TextStyle { size: 0.05, bold: true, background: Some([255, 255, 255, 235]), color: [20, 20, 20, 255], align: TextAlign::Left, ..base.clone() },
                0.32,
            )
        },
        Preset {
            anim_in: Some((AnimKind::SlideLeft, 600_000)),
            anim_out: Some((AnimKind::SlideLeft, 500_000)),
            ..p(
                "Terço inferior",
                "Faixa colorida",
                "Assunto do vídeo",
                TextStyle { size: 0.05, bold: true, background: Some([10, 132, 255, 240]), ..base.clone() },
                0.34,
            )
        },
        Preset {
            anim_in: Some((AnimKind::Typewriter, 1_500_000)),
            ..p("Animados", "Máquina de escrever", "Era uma vez...", TextStyle { size: 0.08, bold: false, font: "Consolas".into(), ..base.clone() }, 0.0)
        },
        Preset {
            anim_in: Some((AnimKind::Pop, 500_000)),
            anim_out: Some((AnimKind::Zoom, 400_000)),
            ..p("Animados", "Saltar", "UAU!", TextStyle { size: 0.14, bold: true, color: [255, 214, 10, 255], outline: Some([0, 0, 0, 255]), ..base.clone() }, 0.0)
        },
        Preset {
            anim_in: Some((AnimKind::Zoom, 800_000)),
            anim_out: Some((AnimKind::Fade, 800_000)),
            ..p("Animados", "Abertura", "NOME DO FILME", TextStyle { size: 0.1, bold: true, shadow: Some([0, 0, 0, 200]), ..base.clone() }, 0.0)
        },
        Preset {
            roll: true,
            duration: 12 * SEC,
            ..p(
                "Créditos",
                "Créditos rolando",
                "FIM\n\nDireção\nSeu nome\n\nEdição\nSeu nome\n\nMúsica\nNome da música — Artista\n\nObrigado por assistir!",
                TextStyle { size: 0.05, bold: false, ..base.clone() },
                0.0,
            )
        },
        Preset {
            anim_in: fade,
            anim_out: fade,
            ..p("Créditos", "Cartão final", "Obrigado por assistir!\nInscreva-se", TextStyle { size: 0.07, bold: true, ..base.clone() }, 0.0)
        },
    ]
}

impl Editor {
    pub(super) fn library(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let ctx = ui.ctx().clone();
        self.lib.receive(&ctx);
        panel::frame(&p).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            let full = ui.max_rect();
            // trilho de categorias à esquerda (como no CapCut)
            let rail = Rect::from_min_size(full.min, Vec2::new(RAIL_W, full.height()));
            let mut r = ui.new_child(egui::UiBuilder::new().max_rect(rail).layout(egui::Layout::top_down(egui::Align::Center)));
            r.spacing_mut().item_spacing.y = 2.0;
            for (tab, icon, label) in TABS {
                if rail_button(&mut r, &p, icon, label, self.left_tab == tab).clicked() {
                    self.left_tab = tab;
                }
            }
            let sep_x = rail.right() + 6.0;
            ui.painter().vline(sep_x, full.y_range(), Stroke::new(1.0_f32, p.outline_soft));
            let body = Rect::from_min_max(Pos2::new(sep_x + 10.0, full.top()), full.max);
            let mut b = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
            b.set_clip_rect(body.intersect(ui.clip_rect()));
            let title = TABS.iter().find(|t| t.0 == self.left_tab).map(|t| t.2).unwrap_or("");
            b.label(RichText::new(title).font(font_semibold(16.0)));
            b.add_space(6.0);
            match self.left_tab {
                LeftTab::Media => self.media_tab(&mut b, &p, false),
                LeftTab::Audio => self.media_tab(&mut b, &p, true),
                LeftTab::Text => self.text_tab(&mut b, &p),
                LeftTab::Elements => self.elements_tab(&mut b, &p),
                LeftTab::Effects => self.effects_tab(&mut b, &p),
                LeftTab::Filters => self.filters_tab(&mut b, &p),
                LeftTab::Transitions => self.transitions_tab(&mut b, &p),
                LeftTab::Captions => self.captions_tab(&mut b, &p),
            }
        });
    }

    /// Itens visuais selecionados (onde efeitos e filtros entram).
    fn visual_targets(&self) -> Vec<u64> {
        self.sel.iter().filter(|id| self.project.item(**id).is_some_and(|i| i.is_visual()) && !self.project.is_locked(**id)).copied().collect()
    }

    fn need_selection(&self, ui: &mut egui::Ui, p: &theme::Palette, what: &str) -> Vec<u64> {
        let t = self.visual_targets();
        if t.is_empty() {
            widgets::tonal_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(icons::POINTER).font(font(15.0)).color(p.primary));
                    ui.label(RichText::new(format!("Selecione um clipe, texto ou forma na linha do tempo para {what}.")).font(font(12.5)));
                });
            });
            ui.add_space(6.0);
        } else {
            let n = t.len();
            let s = if n == 1 { "Aplicando no item selecionado".to_string() } else { format!("Aplicando nos {n} itens selecionados") };
            ui.label(RichText::new(s).font(font(12.5)).color(p.text_muted));
            ui.add_space(4.0);
        }
        t
    }

    /// Miniatura de prévia (cena de exemplo com o efeito/filtro de `it`).
    fn preview(&mut self, ctx: &egui::Context, key: String, it: &Item) -> egui::TextureHandle {
        if let Some(t) = self.lib.previews.get(&key) {
            return t.clone();
        }
        let f = filume_core::vedit::fx::apply(sample_scene(), it, SEC, None, Default::default(), 1.0, PREV_H as f32);
        let img = egui::ColorImage::from_rgba_unmultiplied([f.w as usize, f.h as usize], &f.px);
        let t = ctx.load_texture(format!("fx-prev-{key}"), img, egui::TextureOptions::LINEAR);
        self.lib.previews.insert(key, t.clone());
        t
    }

    fn effects_tab(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let targets = self.need_selection(ui, p, "pôr efeitos");
        let first = targets.first().and_then(|id| self.project.item(*id)).cloned();
        let ctx = ui.ctx().clone();
        let mut toggle = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let w = ((ui.available_width() - 12.0) / 2.0).floor();
            for row in EffectKind::ALL.chunks(2) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for &k in row {
                        let mut it = Item::new(0, 0, ItemKind::Shape { shape: Shape::new(ShapeKind::Rectangle), duration: SEC });
                        it.effects.push(Effect { kind: k, amount: default_amount(k) });
                        let tex = self.preview(&ctx, format!("e{k:?}"), &it);
                        let on = first.as_ref().is_some_and(|i| i.effects.iter().any(|e| e.kind == k));
                        let badge = match k {
                            EffectKind::ZoomIn => Some(icons::MAGNIFYING_GLASS_PLUS),
                            EffectKind::ZoomOut => Some(icons::MAGNIFYING_GLASS_MINUS),
                            EffectKind::Roll => Some(icons::ARROW_UP),
                            _ => None,
                        };
                        if preview_tile(ui, p, &tex, k.name(), on, badge, w, !targets.is_empty()).clicked() {
                            toggle = Some((k, on));
                        }
                    }
                });
                ui.add_space(8.0);
            }
        });
        if let Some((k, on)) = toggle {
            for id in &targets {
                if let Some(it) = self.project.item_mut(*id) {
                    if on {
                        it.effects.retain(|e| e.kind != k);
                    } else if !it.effects.iter().any(|e| e.kind == k) {
                        // aproximar e afastar não combinam
                        match k {
                            EffectKind::ZoomIn => it.effects.retain(|e| e.kind != EffectKind::ZoomOut),
                            EffectKind::ZoomOut => it.effects.retain(|e| e.kind != EffectKind::ZoomIn),
                            _ => {}
                        }
                        it.effects.push(Effect { kind: k, amount: default_amount(k) });
                    }
                }
            }
            self.insp_tab = super::InspTab::Effects;
        }
    }

    fn filters_tab(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let targets = self.need_selection(ui, p, "pôr um filtro");
        let current = targets.first().and_then(|id| self.project.item(*id)).map(|i| i.filter.map(|f| f.0));
        let ctx = ui.ctx().clone();
        let mut chosen: Option<Option<Filter>> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let w = ((ui.available_width() - 12.0) / 2.0).floor();
            let all: Vec<Option<Filter>> = std::iter::once(None).chain(Filter::ALL.into_iter().map(Some)).collect();
            for row in all.chunks(2) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for &f in row {
                        let mut it = Item::new(0, 0, ItemKind::Shape { shape: Shape::new(ShapeKind::Rectangle), duration: SEC });
                        it.filter = f.map(|f| (f, 1.0));
                        let tex = self.preview(&ctx, format!("f{f:?}"), &it);
                        let name = f.map(|f| f.name()).unwrap_or("Original");
                        let on = current == Some(f);
                        if preview_tile(ui, p, &tex, name, on, None, w, !targets.is_empty()).clicked() {
                            chosen = Some(f);
                        }
                    }
                });
                ui.add_space(8.0);
            }
        });
        if let Some(f) = chosen {
            for id in &targets {
                if let Some(it) = self.project.item_mut(*id) {
                    let amount = it.filter.map(|(_, a)| a).unwrap_or(1.0);
                    it.filter = f.map(|f| (f, amount));
                }
            }
            self.insp_tab = super::InspTab::Color;
        }
    }

    fn media_tab(&mut self, ui: &mut egui::Ui, p: &theme::Palette, audio: bool) {
        let ctx = ui.ctx().clone();
        let label = if audio { "Importar áudio" } else { "Importar mídia" };
        if widgets::button_sized(ui, BtnKind::Filled, Some(icons::UPLOAD), label, 38.0, true).clicked() {
            self.pick_import();
        }
        ui.add_space(8.0);
        let shown = |a: &filume_core::vedit::Asset| (a.kind == AssetKind::Audio) == audio;
        if !self.project.assets.iter().any(shown) {
            let (t, s) = if audio { ("Solte músicas aqui", "MP3, WAV, M4A, FLAC…") } else { ("Solte arquivos aqui", "Vídeos e fotos") };
            let r = widgets::drop_zone(ui, 200.0, t, s);
            if r.clicked() {
                self.pick_import();
            }
            return;
        }
        let missing = self.project.missing();
        if !missing.is_empty() {
            widgets::tonal_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(icons::WARNING).font(font(16.0)).color(p.warning));
                    let n = missing.len();
                    let t = if n == 1 { "1 arquivo não foi encontrado".to_string() } else { format!("{n} arquivos não foram encontrados") };
                    ui.label(RichText::new(t).font(font_semibold(13.0)));
                });
                if widgets::button_small(ui, BtnKind::Tonal, Some(icons::SEARCH), "Localizar…").clicked() {
                    self.relink(missing[0]);
                }
            });
            ui.add_space(6.0);
        }
        let assets: Vec<_> = self.project.assets.iter().filter(|a| shown(a)).cloned().collect();
        let mut add: Option<u64> = None;
        let mut relink: Option<u64> = None;
        let mut remove: Option<u64> = None;
        let mut pick: Option<(u64, bool)> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let w = ui.available_width() - 4.0;
            let cw = ((w - 8.0) / 2.0).floor();
            let th = (cw * 9.0 / 16.0).round();
            let ch = th + 34.0;
            for row in assets.chunks(2) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for a in row {
                        if a.kind != AssetKind::Audio && !a.missing {
                            self.lib.request(&ctx, a.id, a.path.clone(), a.kind == AssetKind::Image, a.duration);
                        }
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(cw, ch), Sense::click_and_drag());
                        let thumb = Rect::from_min_size(r.min, Vec2::new(cw, th));
                        let painter = ui.painter_at(r);
                        painter.rect_filled(thumb, CornerRadius::same(12), p.surface_highest);
                        match (a.missing, self.lib.thumbs.get(&a.id)) {
                            (false, Some(Thumb::Ready(t))) => {
                                let s = t.size_vec2();
                                let k = (thumb.width() / s.x).max(thumb.height() / s.y);
                                let shown = Vec2::new(thumb.width() / (s.x * k), thumb.height() / (s.y * k));
                                let uv = Rect::from_center_size(Pos2::new(0.5, 0.5), shown);
                                egui::Image::new((t.id(), thumb.size())).uv(uv).corner_radius(CornerRadius::same(12)).paint_at(ui, thumb);
                            }
                            (false, Some(Thumb::Loading)) => {
                                let now = ui.input(|i| i.time) as f32;
                                widgets::paint_loading(&painter, thumb.center(), 22.0, p.surface_high, p.primary, now);
                                ui.ctx().request_repaint();
                            }
                            _ => {
                                let icon = if a.missing {
                                    icons::FILE_OFF
                                } else {
                                    match a.kind {
                                        AssetKind::Audio => icons::MUSIC,
                                        AssetKind::Image => icons::IMAGE,
                                        AssetKind::Video => icons::MOVIE,
                                    }
                                };
                                painter.text(thumb.center(), Align2::CENTER_CENTER, icon, font(30.0), if a.missing { p.warning } else { p.text_muted });
                            }
                        }
                        if a.kind != AssetKind::Image {
                            let g = painter.layout_no_wrap(fmt_len(a.duration), font_semibold(11.0), Color32::WHITE);
                            let br = Rect::from_min_size(thumb.right_bottom() - g.size() - Vec2::new(12.0, 8.0), g.size() + Vec2::new(8.0, 2.0));
                            painter.rect_filled(br, CornerRadius::same(6), Color32::from_black_alpha(170));
                            painter.galley(br.min + Vec2::new(4.0, 1.0), g, Color32::WHITE);
                        }
                        let used = self.project.tracks.iter().flat_map(|t| t.items.iter()).any(|i| i.asset() == Some(a.id));
                        if used {
                            painter.circle_filled(thumb.left_top() + Vec2::new(12.0, 12.0), 8.0, p.primary);
                            painter.text(thumb.left_top() + Vec2::new(12.0, 12.0), Align2::CENTER_CENTER, icons::CHECK, font(11.0), p.on_primary);
                        }
                        if a.missing {
                            painter.rect_stroke(thumb, CornerRadius::same(12), Stroke::new(1.5_f32, p.warning), StrokeKind::Inside);
                        }
                        let name_r = Rect::from_min_max(Pos2::new(r.left() + 2.0, thumb.bottom() + 4.0), r.max);
                        let g = painter.layout(a.name(), font(12.0), p.text, name_r.width());
                        let clip = painter.with_clip_rect(name_r);
                        clip.galley(name_r.min, g, p.text);
                        // botão "+" ao passar o mouse
                        if resp.hovered() && !a.missing {
                            let pr = Rect::from_center_size(thumb.right_top() + Vec2::new(-18.0, 18.0), Vec2::splat(28.0));
                            let hov = ui.rect_contains_pointer(pr);
                            painter.circle_filled(pr.center(), 14.0, if hov { p.primary } else { theme::mix(p.primary, Color32::BLACK, 0.15) });
                            painter.text(pr.center(), Align2::CENTER_CENTER, icons::PLUS, font(16.0), p.on_primary);
                            if resp.clicked() && hov {
                                add = Some(a.id);
                            }
                        }
                        if resp.drag_started() && !a.missing {
                            egui::DragAndDrop::set_payload(&ctx, AssetDrag(a.id));
                        }
                        if resp.dragged() && !a.missing {
                            // miniatura acompanhando o ponteiro
                            if let Some(pos) = ctx.pointer_interact_pos() {
                                let lp = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("asset-drag")));
                                let gr = Rect::from_min_size(pos + Vec2::new(10.0, 10.0), Vec2::new(96.0, 54.0));
                                lp.rect_filled(gr, CornerRadius::same(10), p.surface_high);
                                if let Some(Thumb::Ready(t)) = self.lib.thumbs.get(&a.id) {
                                    lp.image(t.id(), gr.shrink(2.0), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                } else {
                                    lp.text(gr.center(), Align2::CENTER_CENTER, icons::MUSIC, font(22.0), p.text_muted);
                                }
                            }
                            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                        }
                        if resp.double_clicked() && !a.missing {
                            add = Some(a.id);
                        }
                        if resp.clicked() && a.missing {
                            relink = Some(a.id);
                        }
                        if resp.clicked() && !a.missing {
                            self.lib.picked = Some(a.id);
                        }
                        if self.lib.picked == Some(a.id) {
                            painter.rect_stroke(thumb, CornerRadius::same(12), Stroke::new(2.0_f32, p.primary), StrokeKind::Inside);
                        }
                        let resp = resp.on_hover_text(if a.missing {
                            format!("Não encontrado: {}\nClique para localizar.", a.path.display())
                        } else {
                            format!("{}\nArraste para a linha do tempo ou clique no +.\nCom um clique ele fica escolhido para Inserir (,) ou Sobrescrever (.) no cursor.", a.path.display())
                        });
                        resp.context_menu(|ui| {
                            if !a.missing && widgets::menu_item(ui, icons::PLUS, "Adicionar ao fim do vídeo").clicked() {
                                add = Some(a.id);
                                ui.close();
                            }
                            if !a.missing && self.menu_action(ui, icons::COLUMN_INSERT_RIGHT, "Inserir no cursor", Action::Insert, true) {
                                pick = Some((a.id, false));
                                ui.close();
                            }
                            if !a.missing && self.menu_action(ui, icons::REPLACE, "Sobrescrever no cursor", Action::Overwrite, true) {
                                pick = Some((a.id, true));
                                ui.close();
                            }
                            if widgets::menu_item(ui, icons::SEARCH, "Localizar o arquivo…").clicked() {
                                relink = Some(a.id);
                                ui.close();
                            }
                            if widgets::menu_item_enabled(ui, icons::TRASH, "Remover do projeto", !used).on_hover_text("Só dá para remover arquivos que não estão na linha do tempo").clicked() {
                                remove = Some(a.id);
                                ui.close();
                            }
                        });
                    }
                });
                ui.add_space(6.0);
            }
        });
        if let Some((id, over)) = pick {
            self.lib.picked = Some(id);
            self.insert_asset(over);
        }
        if let Some(id) = add {
            if let Some(it) = self.project.item_for_asset(id, 0) {
                let nid = it.id;
                self.project.append(it);
                self.sel = vec![nid];
                if let Some(i) = self.project.item(nid) {
                    let s = i.start;
                    self.pause();
                    self.seek(s);
                }
            }
        }
        if let Some(id) = relink {
            self.relink(id);
        }
        if let Some(id) = remove {
            self.project.assets.retain(|a| a.id != id);
            self.lib.forget(id);
        }
    }

    fn text_tab(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.label(RichText::new("Clique para pôr o texto no cursor. Depois é só editar no painel da direita.").font(font(12.5)).color(p.text_muted));
        ui.add_space(4.0);
        let mut chosen = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let w = ui.available_width() - 4.0;
            let mut group = "";
            for (i, pr) in text_presets().into_iter().enumerate() {
                if pr.group != group {
                    group = pr.group;
                    ui.add_space(4.0);
                    ui.label(RichText::new(group).font(font_semibold(13.0)).color(p.text));
                    ui.add_space(2.0);
                }
                let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 64.0), Sense::click());
                let painter = ui.painter_at(r);
                let hov = resp.hovered();
                painter.rect_filled(r, CornerRadius::same(14), if hov { p.surface_highest } else { p.surface_high });
                let preview = Rect::from_min_max(r.min + Vec2::new(8.0, 8.0), Pos2::new(r.right() - 8.0, r.bottom() - 22.0));
                painter.rect_filled(preview, CornerRadius::same(8), Color32::from_gray(30));
                let style = &pr.style;
                let c = style.color;
                let col = Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]);
                let fs = (style.size * 180.0).clamp(11.0, 20.0);
                let f = if style.bold { font_semibold(fs) } else { font(fs) };
                let sample = pr.text.lines().next().unwrap_or("");
                let g = painter.layout_no_wrap(sample.to_string(), f, col);
                let pos = preview.center() - g.size() / 2.0;
                if let Some(bg) = style.background {
                    painter.rect_filled(Rect::from_min_size(pos - Vec2::new(5.0, 1.0), g.size() + Vec2::new(10.0, 2.0)), CornerRadius::same(3), Color32::from_rgba_unmultiplied(bg[0], bg[1], bg[2], bg[3]));
                }
                if let Some(o) = style.outline {
                    let oc = Color32::from_rgba_unmultiplied(o[0], o[1], o[2], o[3]);
                    for d in [Vec2::new(-1.0, 0.0), Vec2::new(1.0, 0.0), Vec2::new(0.0, -1.0), Vec2::new(0.0, 1.0)] {
                        painter.with_clip_rect(preview).galley_with_override_text_color(pos + d, g.clone(), oc);
                    }
                }
                if style.shadow.is_some() {
                    painter.with_clip_rect(preview).galley_with_override_text_color(pos + Vec2::new(2.0, 2.0), g.clone(), Color32::from_black_alpha(180));
                }
                painter.with_clip_rect(preview).galley(pos, g, col);
                painter.text(Pos2::new(r.left() + 12.0, r.bottom() - 6.0), Align2::LEFT_BOTTOM, pr.name, font(12.0), p.text_muted);
                if pr.anim_in.is_some() || pr.roll {
                    painter.text(Pos2::new(r.right() - 12.0, r.bottom() - 5.0), Align2::RIGHT_BOTTOM, icons::BOLT, font(12.0), p.primary);
                }
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    chosen = Some(i);
                }
                ui.add_space(6.0);
            }
        });
        if let Some(i) = chosen {
            let pr = text_presets().swap_remove(i);
            self.add_text(pr);
        }
    }

    fn add_text(&mut self, pr: Preset) {
        let id = self.project.id();
        let start = self.insert_time();
        let mut it = Item::new(id, start, ItemKind::Text { text: pr.text.into(), style: pr.style, duration: pr.duration });
        it.tf.x = pr.x;
        it.tf.y = pr.y;
        it.anim_in = pr.anim_in.map(|(kind, duration)| Anim { kind, duration });
        it.anim_out = pr.anim_out.map(|(kind, duration)| Anim { kind, duration });
        if pr.roll {
            it.effects.push(Effect { kind: EffectKind::Roll, amount: 1.0 });
        }
        self.place_overlay(it);
        self.focus_text = true;
    }

    /// Onde pôr um item novo: no cursor (ou no começo, se o cursor está no fim).
    fn insert_time(&self) -> i64 {
        if self.playhead >= self.project.duration() && self.playhead > 0 {
            0
        } else {
            self.playhead
        }
    }

    /// Põe por cima de tudo (trilha de cima ou uma nova acima) e seleciona.
    fn place_overlay(&mut self, it: Item) {
        let (id, start) = (it.id, it.start);
        self.project.place(it, 0);
        self.sel = vec![id];
        self.insp_tab = super::InspTab::General;
        self.pause();
        if self.playhead != start {
            self.seek(start);
        }
    }

    fn elements_tab(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.label(RichText::new("Formas e molduras para destacar partes do vídeo. Clique para pôr no cursor.").font(font(12.5)).color(p.text_muted));
        ui.add_space(8.0);
        let mut chosen = None;
        let mut adjust = false;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            // camada de ajuste (larga, em cima)
            let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width() - 8.0, 64.0), Sense::click());
            let painter = ui.painter_at(r);
            painter.rect_filled(r, CornerRadius::same(14), if resp.hovered() { p.surface_highest } else { p.surface_high });
            painter.text(Pos2::new(r.left() + 30.0, r.center().y), Align2::CENTER_CENTER, icons::ADJUSTMENTS, font(24.0), p.primary);
            painter.text(Pos2::new(r.left() + 56.0, r.center().y - 9.0), Align2::LEFT_CENTER, "Camada de ajuste", theme::font_semibold(13.5), p.text);
            painter.text(Pos2::new(r.left() + 56.0, r.center().y + 10.0), Align2::LEFT_CENTER, "Cor e efeitos no que está abaixo", font(12.0), p.text_muted);
            if resp.on_hover_text("Como a camada de ajuste do Premiere: ajuste a cor e os efeitos de vários clipes de uma vez").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                adjust = true;
            }
            ui.add_space(10.0);
            let w = ((ui.available_width() - 12.0) / 2.0).floor();
            for row in ShapeKind::ALL.chunks(2) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for &k in row {
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 92.0), Sense::click());
                        let painter = ui.painter_at(r);
                        painter.rect_filled(r, CornerRadius::same(14), if resp.hovered() { p.surface_highest } else { p.surface_high });
                        let area = Rect::from_center_size(r.center() - Vec2::new(0.0, 9.0), Vec2::new(w * 0.55, 44.0));
                        let col = p.primary;
                        let st = Stroke::new(4.0_f32, col);
                        match k {
                            ShapeKind::Rectangle => {
                                painter.rect_filled(area, CornerRadius::ZERO, col);
                            }
                            ShapeKind::Rounded => {
                                painter.rect_filled(area, CornerRadius::same(10), col);
                            }
                            ShapeKind::Ellipse => {
                                painter.circle_filled(area.center(), 22.0, col);
                            }
                            ShapeKind::Frame => {
                                painter.rect_stroke(area, CornerRadius::ZERO, st, StrokeKind::Inside);
                            }
                            ShapeKind::RoundedFrame => {
                                painter.rect_stroke(area, CornerRadius::same(10), st, StrokeKind::Inside);
                            }
                            ShapeKind::Ring => {
                                painter.circle_stroke(area.center(), 20.0, st);
                            }
                        }
                        painter.text(Pos2::new(r.center().x, r.bottom() - 8.0), Align2::CENTER_BOTTOM, k.name(), font(12.0), p.text_muted);
                        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            chosen = Some(k);
                        }
                    }
                });
                ui.add_space(8.0);
            }
        });
        if let Some(k) = chosen {
            let id = self.project.id();
            let it = Item::new(id, self.insert_time(), ItemKind::Shape { shape: Shape::new(k), duration: 5 * SEC });
            self.place_overlay(it);
        }
        if adjust {
            let id = self.project.id();
            let it = Item::new(id, self.insert_time(), ItemKind::Adjust { duration: 5 * SEC });
            self.place_overlay(it);
            self.insp_tab = super::InspTab::Color;
        }
    }

    fn transitions_tab(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.label(
            RichText::new("Arraste até o encontro de dois clipes na linha do tempo, ou clique para usar no clipe selecionado.")
                .font(font(12.5))
                .color(p.text_muted),
        );
        ui.add_space(8.0);
        let target = self.single().map(|i| i.id).filter(|id| self.project.prev_adjacent(*id).is_some());
        let mut chosen = None;
        let t = ui.input(|i| i.time);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let w = ((ui.available_width() - 12.0) / 2.0).floor();
            for row in TransKind::ALL.chunks(2) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for &k in row {
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 92.0), Sense::click_and_drag());
                        let painter = ui.painter_at(r);
                        let hov = resp.hovered();
                        painter.rect_filled(r, CornerRadius::same(14), if hov { p.surface_highest } else { p.surface_high });
                        let area = Rect::from_center_size(r.center() - Vec2::new(0.0, 9.0), Vec2::new(w - 24.0, 46.0));
                        // prévia animada ao passar o mouse
                        let q = if hov { ((t * 0.8).fract() as f32 * 1.4 - 0.2).clamp(0.0, 1.0) } else { 0.5 };
                        trans_icon(&painter, area, k, q);
                        painter.text(Pos2::new(r.center().x, r.bottom() - 8.0), Align2::CENTER_BOTTOM, k.name(), font(12.0), p.text_muted);
                        if hov {
                            ui.ctx().request_repaint();
                        }
                        if resp.drag_started() {
                            egui::DragAndDrop::set_payload(ui.ctx(), TransDrag(k));
                        }
                        if resp.dragged() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        }
                        if resp.on_hover_cursor(egui::CursorIcon::Grab).clicked() {
                            chosen = Some(k);
                        }
                    }
                });
                ui.add_space(8.0);
            }
        });
        if let Some(k) = chosen {
            match target {
                Some(id) => {
                    if let Some(it) = self.project.item_mut(id) {
                        let d = it.transition.map(|t| t.duration).unwrap_or(SEC);
                        it.transition = Some(Transition { kind: k, duration: d });
                    }
                    self.insp_tab = super::InspTab::Animate;
                }
                None => self.notes.push((false, "Selecione um clipe que esteja encostado logo depois de outro na mesma trilha".into())),
            }
        }
    }
}

/// Miniatura de uma transição no progresso `q` (A laranja → B azul).
fn trans_icon(painter: &egui::Painter, r: Rect, k: TransKind, q: f32) {
    let a = Color32::from_rgb(255, 159, 10);
    let b = Color32::from_rgb(10, 132, 255);
    let mix = |c1: Color32, c2: Color32, t: f32| {
        Color32::from_rgb(
            (c1.r() as f32 + (c2.r() as f32 - c1.r() as f32) * t) as u8,
            (c1.g() as f32 + (c2.g() as f32 - c1.g() as f32) * t) as u8,
            (c1.b() as f32 + (c2.b() as f32 - c1.b() as f32) * t) as u8,
        )
    };
    let cr = CornerRadius::same(6);
    let clip = painter.with_clip_rect(r);
    match k {
        TransKind::Dissolve | TransKind::Zoom | TransKind::Blur => {
            clip.rect_filled(r, cr, mix(a, b, q));
            if k == TransKind::Zoom {
                let s = 1.0 - 0.5 * (1.0 - (2.0 * q - 1.0).abs());
                clip.rect_stroke(Rect::from_center_size(r.center(), r.size() * s), cr, Stroke::new(1.5_f32, Color32::WHITE), StrokeKind::Inside);
            }
            if k == TransKind::Blur {
                for i in 0..4 {
                    let y = r.top() + r.height() * (0.2 + 0.2 * i as f32);
                    clip.line_segment([Pos2::new(r.left() + 6.0, y), Pos2::new(r.right() - 6.0, y)], Stroke::new(3.0_f32, Color32::from_white_alpha((80.0 * (1.0 - (2.0 * q - 1.0).abs())) as u8)));
                }
            }
        }
        TransKind::Black | TransKind::White => {
            let mid = if k == TransKind::Black { Color32::BLACK } else { Color32::WHITE };
            let c = if q < 0.5 { mix(a, mid, q * 2.0) } else { mix(mid, b, q * 2.0 - 1.0) };
            clip.rect_filled(r, cr, c);
        }
        TransKind::WipeLeft => {
            clip.rect_filled(r, cr, a);
            let x = r.right() - r.width() * q;
            clip.rect_filled(Rect::from_min_max(Pos2::new(x, r.top()), r.max), cr, b);
        }
        TransKind::WipeRight => {
            clip.rect_filled(r, cr, a);
            let x = r.left() + r.width() * q;
            clip.rect_filled(Rect::from_min_max(r.min, Pos2::new(x, r.bottom())), cr, b);
        }
        TransKind::SlideLeft => {
            let dx = r.width() * q;
            clip.rect_filled(r.translate(Vec2::new(-dx, 0.0)), cr, a);
            clip.rect_filled(r.translate(Vec2::new(r.width() - dx, 0.0)), cr, b);
        }
        TransKind::SlideUp => {
            let dy = r.height() * q;
            clip.rect_filled(r.translate(Vec2::new(0.0, -dy)), cr, a);
            clip.rect_filled(r.translate(Vec2::new(0.0, r.height() - dy)), cr, b);
        }
    }
}
