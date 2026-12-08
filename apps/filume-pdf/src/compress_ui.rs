//! Ferramenta "Comprimir" do FiPDF: painel à direita com os níveis prontos,
//! controles do modo personalizado, progresso e resultado (antes → depois).

use crate::doc::{Page, Source};
use crate::jobs::{self, Job, Output};
use crate::PdfApp;
use egui::{Align, Align2, Color32, CornerRadius, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::{self as core, compress};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

pub const PANEL_W: f32 = 344.0;
const CUSTOM: usize = 4;

struct Level {
    icon: &'static str,
    name: &'static str,
    desc: &'static str,
}

const LEVELS: [Level; 5] = [
    Level { icon: icons::FEATHER, name: "Leve", desc: "Qualidade máxima, ideal para imprimir" },
    Level { icon: icons::SCALE, name: "Equilibrada", desc: "Ótima leitura na tela, bem menor" },
    Level { icon: icons::ROCKET, name: "Alta", desc: "Pequeno, para e-mail e envio" },
    Level { icon: icons::FLAME, name: "Extrema", desc: "O menor possível; texto escaneado em P&B" },
    Level { icon: icons::ADJUSTMENTS, name: "Personalizado", desc: "Ajuste resolução, qualidade e limpeza" },
];

/// Resultado de uma compressão (o arquivo comprimido fica numa pasta temporária).
pub struct Done {
    pub file: PathBuf,
    pub stats: compress::Stats,
    pub level: &'static str,
}

pub struct CompressPanel {
    level: usize,
    custom: compress::Options,
    job: Option<Job>,
    result: Option<Result<Done, String>>,
    /// Documento/opções que geraram o resultado (o resultado some se mudarem).
    sig: u64,
}

impl CompressPanel {
    pub fn new() -> CompressPanel {
        let level = core::settings::get("pdf.compress.level").and_then(|s| s.parse().ok()).filter(|&l: &usize| l <= CUSTOM).unwrap_or(1);
        let mut custom = compress::preset(1);
        if let Some(s) = core::settings::get("pdf.compress.custom") {
            let v: Vec<i32> = s.split(',').filter_map(|x| x.parse().ok()).collect();
            if let [dpi, q, gray, bit, meta, tags, dedupe] = v[..] {
                custom.image_dpi = dpi.clamp(50, 600);
                custom.jpeg_quality = q.clamp(10, 95);
                custom.grayscale = gray;
                custom.bitonal = bit;
                custom.strip_metadata = meta;
                custom.strip_tags = tags;
                custom.dedupe = dedupe;
            }
        }
        CompressPanel { level, custom, job: None, result: None, sig: 0 }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn options(&self) -> compress::Options {
        if self.level == CUSTOM {
            self.custom
        } else {
            compress::preset(self.level as i32)
        }
    }

    fn save_settings(&self) {
        let c = &self.custom;
        let _ = core::settings::set("pdf.compress.level", &self.level.to_string());
        let _ = core::settings::set(
            "pdf.compress.custom",
            &format!("{},{},{},{},{},{},{}", c.image_dpi, c.jpeg_quality, c.grayscale, c.bitonal, c.strip_metadata, c.strip_tags, c.dedupe),
        );
    }

    /// Descarta o resultado anterior (apaga o temporário).
    fn clear_result(&mut self) {
        if let Some(Ok(d)) = self.result.take() {
            let _ = std::fs::remove_file(&d.file);
        }
    }
}

impl Drop for CompressPanel {
    fn drop(&mut self) {
        self.clear_result();
    }
}

/// O documento atual é exatamente um PDF aberto, sem alterações? Então dá para
/// comprimir o arquivo original (preserva links, formulários, marcadores…).
pub(crate) fn original_of(pages: &[Page]) -> Option<(PathBuf, Option<String>)> {
    let Source::Pdf { doc, .. } = &pages.first()?.source else { return None };
    if doc.page_count() != pages.len() {
        return None;
    }
    for (i, p) in pages.iter().enumerate() {
        match &p.source {
            Source::Pdf { doc: d, index } if Arc::ptr_eq(d, doc) && *index == i && p.rotation == 0 => {}
            _ => return None,
        }
    }
    Some((doc.path().to_path_buf(), doc.password().map(String::from)))
}

fn signature(pages: &[Page], o: &compress::Options) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for p in pages {
        (p.uid, p.content, p.rotation).hash(&mut h);
    }
    (o.image_dpi, o.jpeg_quality, o.grayscale, o.bitonal, o.bitonal_dpi, o.strip_metadata, o.strip_tags, o.dedupe).hash(&mut h);
    h.finish()
}

fn stage_text(st: compress::Stage) -> String {
    match st {
        compress::Stage::Opening => "Abrindo o documento…".into(),
        compress::Stage::Analyzing { page, pages } => format!("Analisando página {} de {pages}", page.max(1)),
        compress::Stage::Images { image, images } => format!("Otimizando imagem {} de {images}", image.max(1)),
        compress::Stage::Writing { percent } => format!("Gravando o arquivo… {percent}%"),
        compress::Stage::Done => "Concluído".into(),
    }
}

/// Executa a compressão (em segundo plano).
fn run(pages: Vec<Page>, opts: compress::Options, level: &'static str, prog: &jobs::Progress) -> Result<Output, String> {
    let out = jobs::temp_pdf("comprimido");
    let (input, password, temp_in, base) = match original_of(&pages) {
        Some((path, pw)) => (path, pw, None, 0.0),
        None => {
            // páginas editadas, giradas ou de vários arquivos: monta o PDF antes
            let tmp = jobs::temp_pdf("comprimir-in");
            jobs::write_pdf_progress(&pages, &tmp, 95, &|i, n| {
                prog.set(Some(i as f32 / n.max(1) as f32 * 0.25), format!("Montando página {} de {n}", i + 1))
            })?;
            (tmp.clone(), None, Some(tmp), 0.25)
        }
    };
    let r = compress::pdf(&input, &out, password.as_deref(), &opts, |f, st| prog.set(Some(base + f * (1.0 - base)), stage_text(st)));
    if let Some(t) = temp_in {
        let _ = std::fs::remove_file(t);
    }
    let stats = r.map_err(|e| {
        let _ = std::fs::remove_file(&out);
        e
    })?;
    Ok(Output::Compressed { file: out, stats, level })
}

impl PdfApp {
    pub(crate) fn toggle_compress(&mut self) {
        if self.compress.is_some() {
            if self.compress.as_ref().is_some_and(|c| c.busy()) {
                self.toasts.info("A compressão continua em andamento.");
                return;
            }
            self.compress = None;
        } else {
            if self.merge.as_ref().is_some_and(|m| m.busy()) || self.split.as_ref().is_some_and(|m| m.busy()) || self.protect.as_ref().is_some_and(|m| m.busy()) || self.redact.as_ref().is_some_and(|m| m.busy()) {
                self.toasts.info("Aguarde a ferramenta aberta terminar.");
                return;
            }
            if !self.close_compare() {
                return;
            }
            self.merge = None;
            self.split = None;
            self.protect = None;
        self.redact = None;
        self.extract = None;
            self.compress = Some(CompressPanel::new());
        }
    }

    fn poll_compress(&mut self) {
        let Some(c) = &mut self.compress else { return };
        let Some(job) = &c.job else { return };
        let Some(r) = job.poll() else { return };
        c.job = None;
        c.clear_result();
        c.result = Some(match r {
            Ok(Output::Compressed { file, stats, level }) => Ok(Done { file, stats, level }),
            Ok(_) => Err("Resposta inesperada".into()),
            Err(e) => Err(e),
        });
    }

    fn start_compress(&mut self, ctx: &egui::Context) {
        let pages = self.pages_for(crate::Scope::All);
        let Some(c) = &mut self.compress else { return };
        if pages.is_empty() || c.job.is_some() {
            return;
        }
        let opts = c.options();
        c.save_settings();
        c.sig = signature(&pages, &opts);
        c.clear_result();
        let level = LEVELS[c.level].name;
        c.job = Some(Job::spawn_progress(ctx, "Comprimindo", move |prog| run(pages, opts, level, prog)));
    }

    fn save_compressed(&mut self) {
        let Some(Some(Ok(d))) = self.compress.as_ref().map(|c| &c.result) else { return };
        let src = d.file.clone();
        let name = format!("{} (comprimido).pdf", self.doc_name.clone().unwrap_or_else(|| "documento".into()));
        self.save_temp_as(&src, &name, "Salvar PDF comprimido", "PDF comprimido salvo");
    }

    /// Grava uma cópia de um resultado temporário onde o usuário escolher.
    pub(crate) fn save_temp_as(&mut self, src: &std::path::Path, name: &str, title: &str, done: &str) {
        let dlg = self.dialog_dir(rfd::FileDialog::new()).set_title(title).set_file_name(name).add_filter("PDF", &["pdf"]);
        let Some(mut dest) = dlg.save_file() else { return };
        if dest.extension().is_none() {
            dest.set_extension("pdf");
        }
        self.remember_dir(&dest);
        match std::fs::copy(src, &dest) {
            Ok(_) => {
                core::recents::add(&dest, "filume.pdf", core::Kind::Pdf);
                let n = dest.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                self.toasts.success(format!("{done}: {n}"));
            }
            Err(e) => self.toasts.error(format!("Não foi possível salvar: {e}")),
        }
    }

    fn preview_compressed(&mut self) {
        let Some(Some(Ok(d))) = self.compress.as_ref().map(|c| &c.result) else { return };
        let f = d.file.clone();
        self.preview_temp(&f);
    }

    /// Abre uma cópia de um resultado temporário numa nova janela do FiPDF.
    pub(crate) fn preview_temp(&mut self, file: &std::path::Path) {
        // cópia própria: o temporário do painel some quando o resultado é descartado
        let copy = jobs::temp_pdf("conferir");
        let exe = std::env::current_exe().unwrap_or_else(|_| core::exe_dir().join("FiPDF"));
        let ok = std::fs::copy(file, &copy).is_ok() && std::process::Command::new(exe).arg(&copy).spawn().is_ok();
        if !ok {
            self.toasts.error("Não foi possível abrir a prévia.");
        }
    }

    /// Painel lateral direito da ferramenta.
    pub(crate) fn compress_panel(&mut self, ui: &mut egui::Ui) {
        self.poll_compress();
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        // documento mudou ou opções mudaram: o resultado mostrado não vale mais
        let pages_sig = {
            let c = self.compress.as_ref().unwrap();
            signature(&self.ws.pages, &c.options())
        };
        let original = original_of(&self.ws.pages);
        let n_pages = self.ws.len();
        let mut action = None::<&str>;
        let c = self.compress.as_mut().unwrap();
        if c.job.is_none() && c.result.is_some() && c.sig != pages_sig {
            c.clear_result();
        }
        let busy = c.job.is_some();

        panel_frame(&p)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                // cabeçalho
                if panel_header(ui, &p, icons::ARCHIVE, "Comprimir PDF", "Arquivo menor, leitura preservada") {
                    action = Some("close");
                }
                ui.add_space(10.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.set_width(ui.available_width() - 12.0);
                    ui.spacing_mut().item_spacing.y = 6.0;
                    // documento
                    doc_info(ui, &p, n_pages, original.as_ref().map(|o| &o.0));
                    ui.add_space(8.0);
                    widgets::section_label(ui, "Nível de compressão");
                    ui.add_space(2.0);
                    ui.add_enabled_ui(!busy, |ui| {
                        for (i, lv) in LEVELS.iter().enumerate() {
                            if level_card(ui, &p, lv, i == c.level, i == 1).clicked() && c.level != i {
                                c.level = i;
                                if i == CUSTOM && c.custom == compress::Options::default() {
                                    c.custom = compress::preset(1);
                                }
                            }
                            if i == CUSTOM && c.level == CUSTOM {
                                custom_controls(ui, &p, &mut c.custom);
                            }
                        }
                    });
                    if c.level != CUSTOM {
                        let o = compress::preset(c.level as i32);
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(format!(
                                "Imagens até {} dpi · qualidade JPEG {}{}",
                                o.image_dpi,
                                o.jpeg_quality,
                                if o.bitonal != 0 { " · digitalizações de texto em P&B" } else { "" }
                            ))
                            .font(font(12.0))
                            .color(p.text_muted),
                        );
                    }
                    ui.add_space(12.0);
                    // ação / progresso
                    if let Some(job) = &c.job {
                        let (f, step) = job.progress.get();
                        ui.label(RichText::new(if step.is_empty() { "Preparando…".to_string() } else { step }).font(font(13.5)).color(p.text));
                        ui.add_space(2.0);
                        widgets::linear_progress(ui, f);
                        ctx.request_repaint_after(std::time::Duration::from_millis(60));
                    } else {
                        let label = if c.result.is_some() { "Comprimir novamente" } else { "Comprimir" };
                        let w = ui.available_width();
                        ui.allocate_ui_with_layout(Vec2::new(w, 44.0), Layout::top_down(Align::Center), |ui| {
                            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::ARCHIVE), label, 44.0, n_pages > 0).clicked() {
                                action = Some("run");
                            }
                        });
                    }
                    // resultado
                    match &c.result {
                        Some(Ok(d)) => {
                            ui.add_space(12.0);
                            if let Some(a) = result_card(ui, &p, d) {
                                action = Some(a);
                            }
                        }
                        Some(Err(e)) => {
                            ui.add_space(12.0);
                            egui::Frame::new().fill(theme::mix(p.layer, p.danger, 0.12)).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(14)).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(RichText::new("Não foi possível comprimir").font(font_semibold(14.0)).color(p.danger));
                                ui.label(RichText::new(e).font(font(13.0)).color(p.text));
                            });
                        }
                        None => {}
                    }
                    ui.add_space(8.0);
                });
            });

        match action {
            Some("close") => self.toggle_compress(),
            Some("run") => self.start_compress(&ctx),
            Some("save") => self.save_compressed(),
            Some("open") => self.preview_compressed(),
            _ => {}
        }
    }
}

fn doc_info(ui: &mut egui::Ui, p: &theme::Palette, pages: usize, original: Option<&PathBuf>) {
    egui::Frame::new().fill(p.surface_low).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::FILE_PDF).font(font(22.0)).color(p.primary));
            ui.vertical(|ui| {
                let (title, sub) = match original {
                    Some(path) => {
                        let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                        let size = std::fs::metadata(path).map(|m| core::human_size(m.len())).unwrap_or_default();
                        (name, format!("{pages} página(s) · {size}"))
                    }
                    None if pages == 0 => ("Nenhum documento".into(), "Importe ou digitalize páginas".into()),
                    None => (format!("{pages} página(s) na bandeja"), "Comprime o documento como está agora".into()),
                };
                ui.add(egui::Label::new(RichText::new(title).font(font_semibold(13.5)).color(p.text)).truncate());
                ui.label(RichText::new(sub).font(font(12.0)).color(p.text_muted));
            });
        });
    });
}

fn level_card(ui: &mut egui::Ui, p: &theme::Palette, lv: &Level, selected: bool, recommended: bool) -> egui::Response {
    option_card(ui, p, lv.icon, lv.name, lv.desc, selected, recommended.then_some("Recomendada"))
}

/// Cartão de opção com ícone, título, descrição e rádio (usado pelas ferramentas).
pub(crate) fn option_card(ui: &mut egui::Ui, p: &theme::Palette, icon: &str, name: &str, desc: &str, selected: bool, badge: Option<&str>) -> egui::Response {
    let w = ui.available_width();
    let desc = ui.painter().layout(desc.to_owned(), font(12.0), p.text_muted, w - 56.0 - 40.0);
    let h = (32.0 + desc.size().y + 10.0).max(60.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let sel = ui.ctx().animate_bool_with_time(resp.id.with("s"), selected, 0.15);
    let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered() && ui.is_enabled(), 0.1);
    let painter = ui.painter();
    let bg = theme::mix(p.surface_low, p.secondary_container, sel);
    painter.rect_filled(rect, CornerRadius::same(16), bg);
    if hover > 0.0 {
        painter.rect_filled(rect, CornerRadius::same(16), theme::state_layer(p.text, hover * 0.06));
    }
    if sel > 0.0 {
        painter.rect_stroke(rect, CornerRadius::same(16), Stroke::new(1.5_f32, theme::mix(Color32::TRANSPARENT, p.primary, sel)), StrokeKind::Inside);
    }
    // ícone em contêiner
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
    // rádio
    let rc = egui::pos2(rect.right() - 22.0, rect.center().y);
    painter.circle_stroke(rc, 9.0, Stroke::new(2.0_f32, theme::mix(p.text_muted, p.primary, sel)));
    if sel > 0.0 {
        painter.circle_filled(rc, 5.0 * sel, p.primary);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn custom_controls(ui: &mut egui::Ui, p: &theme::Palette, o: &mut compress::Options) {
    egui::Frame::new()
        .fill(p.surface_low)
        .corner_radius(CornerRadius::same(16))
        .inner_margin(egui::Margin { left: 16, right: 12, top: 12, bottom: 8 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let slider_row = |ui: &mut egui::Ui, title: &str, value: &mut i32, range: std::ops::RangeInclusive<i32>, step: i32, unit: &str, hint: &str| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(title).font(font_semibold(13.5)).color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(format!("{value}{unit}")).font(font_semibold(13.5)).color(p.primary));
                    });
                });
                let mut v = *value as f32;
                let w = ui.available_width();
                if widgets::slider(ui, &mut v, *range.start() as f32..=*range.end() as f32, w).changed() {
                    *value = ((v / step as f32).round() as i32 * step).clamp(*range.start(), *range.end());
                }
                ui.label(RichText::new(hint).font(font(11.5)).color(p.text_muted));
                ui.add_space(6.0);
            };
            let dpi_hint = match o.image_dpi {
                ..=90 => "Mínimo para ler na tela",
                91..=130 => "Boa leitura na tela",
                131..=200 => "Nítido na tela, impressão razoável",
                _ => "Qualidade de impressão",
            };
            slider_row(ui, "Resolução das imagens", &mut o.image_dpi, 60..=300, 10, " dpi", dpi_hint);
            let q_hint = match o.jpeg_quality {
                ..=40 => "Artefatos visíveis em fotos",
                41..=65 => "Bom equilíbrio para fotos",
                66..=85 => "Alta qualidade",
                _ => "Quase sem perdas",
            };
            slider_row(ui, "Qualidade das fotos", &mut o.jpeg_quality, 20..=95, 5, "", q_hint);
            let toggle = |ui: &mut egui::Ui, v: &mut i32, title: &str, sub: &str| {
                toggle_row(ui, p, v, title, sub);
            };
            toggle(ui, &mut o.grayscale, "Tons de cinza", "Converte todas as imagens para cinza");
            toggle(ui, &mut o.bitonal, "Texto digitalizado em P&B", "Páginas de texto viram preto e branco (CCITT G4)");
            toggle(ui, &mut o.strip_metadata, "Remover metadados", "Autor, programa, miniaturas e dados de edição");
            toggle(ui, &mut o.dedupe, "Unir recursos repetidos", "Imagens e fontes idênticas são guardadas uma vez");
            toggle(ui, &mut o.strip_tags, "Remover marcação de acessibilidade", "Menor, mas leitores de tela perdem a estrutura");
            if o.bitonal != 0 && o.bitonal_dpi == 0 {
                o.bitonal_dpi = 300;
            }
        });
}

/// Cartão do resultado; devolve a ação escolhida.
fn result_card(ui: &mut egui::Ui, p: &theme::Palette, d: &Done) -> Option<&'static str> {
    let s = &d.stats;
    let (a, b) = (s.in_bytes.max(0) as u64, s.out_bytes.max(0) as u64);
    let saved = if a > 0 { 100.0 - b as f64 * 100.0 / a as f64 } else { 0.0 };
    let mut action = None;
    egui::Frame::new().fill(p.surface_low).stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(20)).inner_margin(egui::Margin::same(16)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let ok = s.kept_original == 0;
            let (icon, color) = if ok { (icons::CHECK, p.success) } else { (icons::INFO, p.warning) };
            ui.label(RichText::new(icon).font(font(20.0)).color(color));
            ui.label(
                RichText::new(if ok { format!("{:.0}% menor", saved.max(0.0)).replace('.', ",") } else { "Já estava otimizado".into() })
                    .font(font_semibold(18.0))
                    .color(p.text),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                widgets::chip(ui, d.level, p.secondary_container, p.on_secondary_container);
            });
        });
        ui.add_space(6.0);
        // barras antes/depois
        let w = ui.available_width();
        let bar = |ui: &mut egui::Ui, label: &str, bytes: u64, frac: f32, color: Color32| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).font(font(12.0)).color(p.text_muted));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(core::human_size(bytes)).font(font_semibold(13.0)).color(p.text));
                });
            });
            let (r, _) = ui.allocate_exact_size(Vec2::new(w, 10.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(5), p.surface_highest);
            let fr = Rect::from_min_size(r.min, Vec2::new((r.width() * frac).max(10.0), r.height()));
            ui.painter().rect_filled(fr, CornerRadius::same(5), color);
        };
        bar(ui, "Antes", a, 1.0, p.outline);
        ui.add_space(2.0);
        bar(ui, "Depois", b, if a > 0 { (b as f32 / a as f32).min(1.0) } else { 1.0 }, p.primary);
        ui.add_space(8.0);
        let mut details = vec![format!("{} de {} imagem(ns) otimizada(s)", s.images_changed, s.images_total)];
        if s.images_bitonal > 0 {
            details.push(format!("{} página(s) de texto em P&B", s.images_bitonal));
        }
        if s.duplicates_removed > 0 {
            details.push(format!("{} recurso(s) repetido(s) unido(s)", s.duplicates_removed));
        }
        if s.kept_original != 0 {
            details.push("Nada a ganhar: o arquivo foi mantido como estava".into());
        }
        for t in details {
            ui.label(RichText::new(format!("•  {t}")).font(font(12.0)).color(p.text_muted));
        }
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::FLOPPY_DISK), "Salvar…", 36.0, true).clicked() {
                action = Some("save");
            }
            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::EYE), "Conferir", 36.0, true).on_hover_text("Abre o PDF comprimido numa nova janela").clicked() {
                action = Some("open");
            }
        });
    });
    action
}

/// Cabeçalho dos painéis de ferramenta; devolve true quando "Fechar" é clicado.
pub(crate) fn panel_header(ui: &mut egui::Ui, p: &theme::Palette, icon: &str, title: &str, sub: &str) -> bool {
    let mut close = false;
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
        ui.painter().rect_filled(r, CornerRadius::same(14), p.tertiary_container);
        ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, font(21.0), p.on_tertiary_container);
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.label(RichText::new(title).font(font_semibold(17.0)).color(p.text));
            ui.label(RichText::new(sub).font(font(12.5)).color(p.text_muted));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(8.0);
            close = widgets::icon_button_sized(ui, icons::X, "Fechar", 36.0, None).clicked();
        });
    });
    close
}

/// Linha com título, texto de apoio e interruptor (valor 0/1).
pub(crate) fn toggle_row(ui: &mut egui::Ui, p: &theme::Palette, v: &mut i32, title: &str, sub: &str) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let w = ui.available_width() - 60.0;
        ui.vertical(|ui| {
            ui.set_width(w);
            ui.label(RichText::new(title).font(font(13.5)).color(p.text));
            ui.label(RichText::new(sub).font(font(11.5)).color(p.text_muted));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut b = *v != 0;
            if widgets::switch(ui, &mut b).changed() {
                *v = b as i32;
                changed = true;
            }
        });
    });
    ui.add_space(4.0);
    changed
}

/// Moldura do painel de ferramenta (lado direito).
pub(crate) fn panel_frame(p: &theme::Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.layer)
        .stroke(Stroke::new(1.0_f32, p.outline_soft))
        .corner_radius(CornerRadius::same(28))
        .inner_margin(egui::Margin { left: 18, right: 6, top: 16, bottom: 14 })
}
