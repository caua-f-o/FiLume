//! Ferramenta "Mesclar PDFs" do FiPDF: painel à direita com a lista de arquivos
//! (ordem, intervalo de páginas, senha), opções de marcadores/formulários e o
//! resultado. A mesclagem é feita pelo qpdf, sem rasterizar as páginas.

use crate::compress_ui::{panel_frame, panel_header, toggle_row};
use crate::doc::Source;
use crate::jobs::{self, Job, Output};
use crate::PdfApp;
use egui::{Align, Align2, Color32, CornerRadius, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::{self as core, merge, Image, Kind, PdfDoc, PdfWriter};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

pub const PANEL_W: f32 = 372.0;

/// Leitura de um arquivo em segundo plano (páginas e miniatura).
struct Probe {
    id: u64,
    result: Result<(usize, Option<Image>, bool), ProbeError>,
}

enum ProbeError {
    Locked,
    Other(String),
}

pub struct MergeFile {
    id: u64,
    path: PathBuf,
    name: String,
    size: u64,
    is_image: bool,
    pages: Option<usize>,
    password: Option<String>,
    locked: bool,
    pw_input: String,
    error: Option<String>,
    range: String,
    thumb: Option<egui::TextureHandle>,
    thumb_img: Option<Image>,
}

impl MergeFile {
    fn ready(&self) -> bool {
        self.pages.is_some() && !self.locked && self.error.is_none()
    }
    fn selection(&self) -> Result<Option<Vec<i32>>, String> {
        merge::parse_ranges(&self.range, self.pages.unwrap_or(0))
    }
    fn selected_count(&self) -> usize {
        match self.selection() {
            Ok(Some(v)) => v.len(),
            Ok(None) => self.pages.unwrap_or(0),
            Err(_) => 0,
        }
    }
}

pub struct MergeDone {
    file: PathBuf,
    stats: merge::Stats,
}

pub struct MergePanel {
    files: Vec<MergeFile>,
    opts: merge::Options,
    job: Option<Job>,
    result: Option<Result<MergeDone, String>>,
    sig: u64,
    tx: Sender<Probe>,
    rx: Receiver<Probe>,
}

impl Drop for MergePanel {
    fn drop(&mut self) {
        self.clear_result();
    }
}

fn setting_flag(key: &str, default: bool) -> i32 {
    core::settings::get_bool(key, default) as i32
}

impl MergePanel {
    pub fn new() -> MergePanel {
        let (tx, rx) = channel();
        MergePanel {
            files: Vec::new(),
            opts: merge::Options {
                bookmark_per_file: setting_flag("pdf.merge.bookmark_per_file", true),
                keep_bookmarks: setting_flag("pdf.merge.keep_bookmarks", true),
                keep_forms: setting_flag("pdf.merge.keep_forms", true),
                blank_after_odd: setting_flag("pdf.merge.blank_after_odd", false),
            },
            job: None,
            result: None,
            sig: 0,
            tx,
            rx,
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn save_settings(&self) {
        let o = &self.opts;
        let _ = core::settings::set_bool("pdf.merge.bookmark_per_file", o.bookmark_per_file != 0);
        let _ = core::settings::set_bool("pdf.merge.keep_bookmarks", o.keep_bookmarks != 0);
        let _ = core::settings::set_bool("pdf.merge.keep_forms", o.keep_forms != 0);
        let _ = core::settings::set_bool("pdf.merge.blank_after_odd", o.blank_after_odd != 0);
    }

    fn clear_result(&mut self) {
        if let Some(Ok(d)) = self.result.take() {
            let _ = std::fs::remove_file(&d.file);
        }
    }

    fn signature(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for f in &self.files {
            (f.id, &f.range, f.locked, f.pages).hash(&mut h);
        }
        let o = &self.opts;
        (o.bookmark_per_file, o.keep_bookmarks, o.keep_forms, o.blank_after_odd).hash(&mut h);
        h.finish()
    }

    /// Adiciona arquivos (PDFs e imagens); os demais tipos são recusados.
    /// Devolve as mensagens de recusa.
    pub fn add(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, password: Option<String>) -> Vec<String> {
        let mut refused = Vec::new();
        for path in paths {
            let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let kind = core::detect(&path).map(|i| i.kind);
            let is_image = match kind {
                Ok(Kind::Pdf) => false,
                Ok(Kind::Image) => true,
                Ok(_) => {
                    refused.push(format!("{name}: só PDFs e imagens podem ser mesclados"));
                    continue;
                }
                Err(e) => {
                    refused.push(e);
                    continue;
                }
            };
            let id = crate::doc::next_id();
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            self.files.push(MergeFile {
                id,
                path: path.clone(),
                name,
                size,
                is_image,
                pages: None,
                password: password.clone(),
                locked: false,
                pw_input: String::new(),
                error: None,
                range: String::new(),
                thumb: None,
                thumb_img: None,
            });
            spawn_probe(ctx, self.tx.clone(), id, path, is_image, password.clone());
        }
        refused
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(pr) = self.rx.try_recv() {
            let Some(f) = self.files.iter_mut().find(|f| f.id == pr.id) else { continue };
            match pr.result {
                Ok((pages, thumb, _)) => {
                    f.pages = Some(pages);
                    f.locked = false;
                    f.error = None;
                    f.thumb_img = thumb;
                }
                Err(ProbeError::Locked) => {
                    f.locked = true;
                    if f.password.is_some() {
                        f.error = Some("Senha incorreta".into());
                    }
                    f.password = None;
                }
                Err(ProbeError::Other(e)) => f.error = Some(e),
            }
        }
        for f in &mut self.files {
            if let Some(img) = f.thumb_img.take() {
                let ci = egui::ColorImage::from_rgba_unmultiplied(img.size(), img.pixels());
                f.thumb = Some(ctx.load_texture(format!("merge-{}", f.id), ci, egui::TextureOptions::LINEAR));
            }
        }
    }
}

fn spawn_probe(ctx: &egui::Context, tx: Sender<Probe>, id: u64, path: PathBuf, is_image: bool, password: Option<String>) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = if is_image {
            let n = Image::frame_count(&path).max(1);
            match Image::load_frame(&path, 0) {
                Ok(img) => Ok((n, img.resize_fit(96, 128).ok(), true)),
                Err(e) => Err(ProbeError::Other(e)),
            }
        } else {
            match PdfDoc::open(&path, password.as_deref()) {
                Ok(d) => {
                    let n = d.page_count();
                    if n == 0 {
                        Err(ProbeError::Other("O PDF não tem páginas".into()))
                    } else {
                        Ok((n, d.render(0, 96, 128).ok(), false))
                    }
                }
                Err(e) if e.needs_password => Err(ProbeError::Locked),
                Err(e) => Err(ProbeError::Other(e.message)),
            }
        };
        let _ = tx.send(Probe { id, result });
        ctx.request_repaint();
    });
}

/// Imagens viram um PDF temporário antes da mesclagem.
fn image_to_pdf(path: &Path) -> Result<PathBuf, String> {
    let mut w = PdfWriter::new()?;
    for f in 0..Image::frame_count(path).max(1) {
        let img = Image::load_frame(path, f)?;
        w.add_image(&img, jobs::guess_dpi(&img), 90, 0)?;
    }
    let tmp = jobs::temp_pdf("mesclar-img");
    w.save(&tmp)?;
    Ok(tmp)
}

fn run(files: Vec<(PathBuf, Option<String>, Option<Vec<i32>>, bool)>, opts: merge::Options, prog: &jobs::Progress) -> Result<Output, String> {
    let mut temps = Vec::new();
    let mut inputs = Vec::new();
    let n = files.len();
    for (k, (path, password, pages, is_image)) in files.into_iter().enumerate() {
        let title = path.file_stem().map(|s| s.to_string_lossy().into_owned());
        let real = if is_image {
            prog.set(Some(0.1 * k as f32 / n as f32), format!("Convertendo imagem {} de {n}", k + 1));
            let t = image_to_pdf(&path).map_err(|e| {
                for t in &temps {
                    let _ = std::fs::remove_file(t);
                }
                e
            })?;
            temps.push(t.clone());
            t
        } else {
            path
        };
        inputs.push(merge::Input { path: real, password, pages, title });
    }
    let out = jobs::temp_pdf("mesclado");
    let r = merge::pdf(&inputs, &out, &opts, |f, st| {
        let step = match st {
            merge::Stage::Opening { file, files } => format!("Abrindo arquivo {file} de {files}"),
            merge::Stage::Pages { page, pages } => format!("Copiando página {page} de {pages}"),
            merge::Stage::Writing { percent } => format!("Gravando o arquivo… {percent}%"),
            merge::Stage::Done => "Concluído".into(),
        };
        prog.set(Some(0.1 + 0.9 * f), step)
    });
    for t in temps {
        let _ = std::fs::remove_file(t);
    }
    match r {
        Ok(stats) => Ok(Output::Merged { file: out, stats }),
        Err(e) => {
            let _ = std::fs::remove_file(&out);
            Err(e)
        }
    }
}

enum Act {
    Close,
    Add,
    Run,
    Save,
    Open,
    Up(usize),
    Down(usize),
    Remove(usize),
    Unlock(usize),
    Clear,
}

impl PdfApp {
    pub(crate) fn toggle_merge(&mut self, ctx: &egui::Context) {
        if self.merge.is_some() {
            if self.merge.as_ref().is_some_and(|m| m.busy()) {
                self.toasts.info("A mesclagem continua em andamento.");
                return;
            }
            self.merge = None;
            return;
        }
        if self.compress.as_ref().is_some_and(|c| c.busy()) || self.split.as_ref().is_some_and(|c| c.busy()) || self.protect.as_ref().is_some_and(|c| c.busy()) || self.redact.as_ref().is_some_and(|c| c.busy()) {
            self.toasts.info("Aguarde a ferramenta aberta terminar.");
            return;
        }
        if !self.close_compare() {
            return;
        }
        self.compress = None;
        self.split = None;
        self.protect = None;
        self.redact = None;
        self.extract = None;
        let mut m = MergePanel::new();
        // começa com os PDFs que já estão na bandeja, na ordem em que aparecem
        let mut seen: Vec<Arc<PdfDoc>> = Vec::new();
        for p in &self.ws.pages {
            if let Source::Pdf { doc, .. } = &p.original {
                if !seen.iter().any(|d| Arc::ptr_eq(d, doc)) {
                    seen.push(doc.clone());
                }
            }
        }
        for d in seen {
            m.add(ctx, vec![d.path().to_path_buf()], d.password().map(String::from));
        }
        self.merge = Some(m);
    }

    /// Arquivos soltos na janela com o painel aberto entram na lista.
    pub(crate) fn merge_drop(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let Some(m) = &mut self.merge else { return };
        for e in m.add(ctx, paths, None) {
            self.toasts.error(e);
        }
    }

    fn pick_merge_files(&mut self, ctx: &egui::Context) {
        let d = self
            .dialog_dir(rfd::FileDialog::new())
            .set_title("Adicionar arquivos para mesclar")
            .add_filter("PDFs e imagens", &["pdf", "png", "jpg", "jpeg", "jfif", "bmp", "gif", "tif", "tiff", "webp", "heic", "heif", "hif", "avif"])
            .add_filter("Todos os arquivos", &["*"]);
        if let Some(files) = d.pick_files() {
            if let Some(f) = files.first() {
                self.remember_dir(f);
            }
            self.merge_drop(ctx, files);
        }
    }

    fn start_merge(&mut self, ctx: &egui::Context) {
        let Some(m) = &mut self.merge else { return };
        if m.job.is_some() {
            return;
        }
        let mut files = Vec::new();
        for f in &m.files {
            let pages = match f.selection() {
                Ok(p) => p,
                Err(e) => {
                    self.toasts.error(format!("{}: {e}", f.name));
                    return;
                }
            };
            files.push((f.path.clone(), f.password.clone(), pages, f.is_image));
        }
        let opts = m.opts;
        m.save_settings();
        m.sig = m.signature();
        m.clear_result();
        m.job = Some(Job::spawn_progress(ctx, "Mesclando", move |prog| run(files, opts, prog)));
    }

    fn poll_merge(&mut self) {
        let Some(m) = &mut self.merge else { return };
        let Some(job) = &m.job else { return };
        let Some(r) = job.poll() else { return };
        m.job = None;
        m.clear_result();
        m.result = Some(match r {
            Ok(Output::Merged { file, stats }) => Ok(MergeDone { file, stats }),
            Ok(_) => Err("Resposta inesperada".into()),
            Err(e) => Err(e),
        });
    }

    pub(crate) fn merge_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_merge();
        let p = theme::palette(&ctx);
        let Some(m) = self.merge.as_mut() else { return };
        m.receive(&ctx);
        if m.job.is_none() && m.result.is_some() && m.sig != m.signature() {
            m.clear_result();
        }
        let busy = m.job.is_some();
        let mut act: Option<Act> = None;

        panel_frame(&p).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if panel_header(ui, &p, icons::ARROWS_MERGE, "Mesclar PDFs", "Junte arquivos em um só PDF") {
                act = Some(Act::Close);
            }
            ui.add_space(10.0);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.horizontal(|ui| {
                    widgets::section_label(ui, "Arquivos, na ordem do resultado");
                    if !m.files.is_empty() && !busy {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::button_sized(ui, BtnKind::Text, None, "Limpar", 28.0, true).clicked() {
                                act = Some(Act::Clear);
                            }
                        });
                    }
                });
                ui.add_enabled_ui(!busy, |ui| {
                    let n = m.files.len();
                    for i in 0..n {
                        if let Some(a) = file_row(ui, &p, &mut m.files[i], i, n) {
                            act = Some(a);
                        }
                    }
                    // adicionar (também aceita arrastar e soltar)
                    let w = ui.available_width();
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, if n == 0 { 120.0 } else { 52.0 }), Sense::click());
                    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
                    ui.painter().rect_filled(r, CornerRadius::same(16), theme::mix(p.surface_low, p.primary_container, hover * 0.5));
                    ui.painter().rect_stroke(r, CornerRadius::same(16), Stroke::new(1.5_f32, theme::mix(p.outline_soft, p.primary, hover)), StrokeKind::Inside);
                    if n == 0 {
                        ui.painter().text(r.center() - Vec2::new(0.0, 18.0), Align2::CENTER_CENTER, icons::PLUS, font(24.0), p.primary);
                        ui.painter().text(r.center() + Vec2::new(0.0, 12.0), Align2::CENTER_CENTER, "Adicionar PDFs ou imagens", font_semibold(14.0), p.text);
                        ui.painter().text(r.center() + Vec2::new(0.0, 32.0), Align2::CENTER_CENTER, "ou arraste os arquivos para a janela", font(12.0), p.text_muted);
                    } else {
                        ui.painter().text(r.center() - Vec2::new(70.0, 0.0), Align2::CENTER_CENTER, icons::PLUS, font(19.0), p.primary);
                        ui.painter().text(r.center() - Vec2::new(54.0, 0.0), Align2::LEFT_CENTER, "Adicionar arquivos", font_semibold(14.0), p.primary);
                    }
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        act = Some(Act::Add);
                    }
                });

                let ready = m.files.iter().filter(|f| f.ready()).count();
                let total: usize = m.files.iter().filter(|f| f.ready()).map(|f| f.selected_count()).sum();
                if !m.files.is_empty() {
                    ui.label(RichText::new(format!("{} arquivo(s) · {total} página(s) no resultado", m.files.len())).font(font(12.5)).color(p.text_muted));
                }

                ui.add_space(10.0);
                widgets::section_label(ui, "Opções");
                ui.add_space(2.0);
                ui.add_enabled_ui(!busy, |ui| {
                    egui::Frame::new().fill(p.surface_low).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin { left: 16, right: 12, top: 12, bottom: 8 }).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let o = &mut m.opts;
                        toggle_row(ui, &p, &mut o.bookmark_per_file, "Marcador para cada arquivo", "O índice do PDF lista os arquivos pelo nome");
                        toggle_row(ui, &p, &mut o.keep_bookmarks, "Manter marcadores originais", "Capítulos de cada arquivo continuam no índice");
                        toggle_row(ui, &p, &mut o.keep_forms, "Manter campos de formulário", "Campos repetidos são renomeados para não se misturar");
                        toggle_row(ui, &p, &mut o.blank_after_odd, "Página em branco após arquivo ímpar", "Na impressão frente e verso, cada arquivo começa numa folha nova");
                    });
                });

                ui.add_space(12.0);
                let problems = m.files.iter().any(|f| f.locked || f.error.is_some() || f.selection().is_err());
                let loading = m.files.iter().any(|f| f.pages.is_none() && !f.locked && f.error.is_none());
                if let Some(job) = &m.job {
                    let (f, step) = job.progress.get();
                    ui.label(RichText::new(if step.is_empty() { "Preparando…".to_string() } else { step }).font(font(13.5)).color(p.text));
                    ui.add_space(2.0);
                    widgets::linear_progress(ui, f);
                    ctx.request_repaint_after(std::time::Duration::from_millis(60));
                } else {
                    let can = ready >= 1 && !problems && !loading && (ready >= 2 || total > 0);
                    let label = if m.result.is_some() { "Mesclar novamente" } else { "Mesclar" };
                    let w = ui.available_width();
                    ui.allocate_ui_with_layout(Vec2::new(w, 44.0), Layout::top_down(Align::Center), |ui| {
                        if widgets::button_sized(ui, BtnKind::Filled, Some(icons::ARROWS_MERGE), label, 44.0, can).clicked() {
                            act = Some(Act::Run);
                        }
                    });
                    let hint = if problems {
                        Some("Resolva os avisos em vermelho na lista para continuar.")
                    } else if ready == 1 && m.files.len() == 1 {
                        Some("Com um arquivo só, a mesclagem serve para extrair ou reordenar páginas.")
                    } else {
                        None
                    };
                    if let Some(h) = hint {
                        ui.vertical_centered(|ui| ui.label(RichText::new(h).font(font(12.0)).color(p.text_muted)));
                    }
                }

                match &m.result {
                    Some(Ok(d)) => {
                        ui.add_space(12.0);
                        if let Some(a) = result_card(ui, &p, d) {
                            act = Some(a);
                        }
                    }
                    Some(Err(e)) => {
                        ui.add_space(12.0);
                        egui::Frame::new().fill(theme::mix(p.layer, p.danger, 0.12)).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(14)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new("Não foi possível mesclar").font(font_semibold(14.0)).color(p.danger));
                            ui.label(RichText::new(e).font(font(13.0)).color(p.text));
                        });
                    }
                    None => {}
                }
                ui.add_space(8.0);
            });
        });

        let Some(a) = act else { return };
        match a {
            Act::Close => self.toggle_merge(&ctx),
            Act::Add => self.pick_merge_files(&ctx),
            Act::Run => self.start_merge(&ctx),
            Act::Save => {
                let Some(Some(Ok(d))) = self.merge.as_ref().map(|m| &m.result) else { return };
                let f = d.file.clone();
                let name = format!("{} (mesclado).pdf", self.doc_name.clone().unwrap_or_else(|| "documento".into()));
                self.save_temp_as(&f, &name, "Salvar PDF mesclado", "PDF mesclado salvo");
            }
            Act::Open => {
                let Some(Some(Ok(d))) = self.merge.as_ref().map(|m| &m.result) else { return };
                let f = d.file.clone();
                self.preview_temp(&f);
            }
            Act::Up(i) => {
                if let Some(m) = &mut self.merge {
                    m.files.swap(i, i - 1);
                }
            }
            Act::Down(i) => {
                if let Some(m) = &mut self.merge {
                    m.files.swap(i, i + 1);
                }
            }
            Act::Remove(i) => {
                if let Some(m) = &mut self.merge {
                    m.files.remove(i);
                }
            }
            Act::Clear => {
                if let Some(m) = &mut self.merge {
                    m.files.clear();
                }
            }
            Act::Unlock(i) => {
                if let Some(m) = &mut self.merge {
                    let f = &mut m.files[i];
                    let pw = std::mem::take(&mut f.pw_input);
                    f.password = Some(pw.clone());
                    f.error = None;
                    spawn_probe(&ctx, m.tx.clone(), f.id, f.path.clone(), f.is_image, Some(pw));
                }
            }
        }
    }
}

fn file_row(ui: &mut egui::Ui, p: &theme::Palette, f: &mut MergeFile, i: usize, n: usize) -> Option<Act> {
    let mut act = None;
    egui::Frame::new().fill(p.surface_low).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin { left: 10, right: 6, top: 8, bottom: 8 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            // número + miniatura
            let (r, _) = ui.allocate_exact_size(Vec2::new(40.0, 52.0), Sense::hover());
            match &f.thumb {
                Some(t) => {
                    let s = t.size_vec2();
                    let sc = (40.0 / s.x).min(52.0 / s.y);
                    let tr = Rect::from_center_size(r.center(), s * sc);
                    ui.painter().rect_filled(tr.expand(1.0), CornerRadius::same(3), p.outline_soft);
                    ui.painter().image(t.id(), tr, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                }
                None => {
                    ui.painter().rect_filled(r, CornerRadius::same(6), p.surface_highest);
                    let icon = if f.locked { icons::LOCK } else if f.is_image { icons::IMAGE } else { icons::FILE_PDF };
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, font(20.0), p.text_muted);
                }
            }
            let badge = Rect::from_center_size(r.left_top() + Vec2::new(2.0, 2.0), Vec2::splat(18.0));
            ui.painter().circle_filled(badge.center(), 9.0, p.primary);
            ui.painter().text(badge.center(), Align2::CENTER_CENTER, (i + 1).to_string(), font_semibold(10.5), p.on_primary);
            ui.add_space(4.0);
            let text_w = ui.available_width() - 100.0;
            ui.vertical(|ui| {
                ui.set_width(text_w);
                ui.add(egui::Label::new(RichText::new(&f.name).font(font_semibold(13.5)).color(p.text)).truncate());
                let sub = if f.locked {
                    "Protegido por senha".to_string()
                } else if let Some(e) = &f.error {
                    e.clone()
                } else if let Some(pg) = f.pages {
                    let what = if f.is_image { "imagem" } else { "página(s)" };
                    let sel = f.selected_count();
                    if sel != pg && f.selection().is_ok() {
                        format!("{sel} de {pg} {what} · {}", core::human_size(f.size))
                    } else {
                        format!("{pg} {what} · {}", core::human_size(f.size))
                    }
                } else {
                    "Lendo…".to_string()
                };
                let col = if f.error.is_some() { p.danger } else { p.text_muted };
                ui.add(egui::Label::new(RichText::new(sub).font(font(12.0)).color(col)).truncate());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if widgets::icon_button_sized(ui, icons::TRASH, "Remover da lista", 32.0, Some(p.text_muted)).clicked() {
                    act = Some(Act::Remove(i));
                }
                if i + 1 < n && widgets::icon_button_sized(ui, icons::ARROW_DOWN, "Descer", 32.0, Some(p.text_muted)).clicked() {
                    act = Some(Act::Down(i));
                }
                if i > 0 && widgets::icon_button_sized(ui, icons::ARROW_UP, "Subir", 32.0, Some(p.text_muted)).clicked() {
                    act = Some(Act::Up(i));
                }
            });
        });
        if f.locked {
            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut f.pw_input)
                        .id_salt(("merge-pw", f.id))
                        .password(true)
                        .hint_text("Senha do PDF")
                        .desired_width(ui.available_width() - 120.0)
                        .font(font(13.0)),
                );
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (widgets::button_sized(ui, BtnKind::Tonal, Some(icons::LOCK_OPEN), "Abrir", 30.0, !f.pw_input.is_empty()).clicked() || enter) && !f.pw_input.is_empty() {
                    act = Some(Act::Unlock(i));
                }
            });
            if let Some(e) = &f.error {
                ui.label(RichText::new(e).font(font(11.5)).color(p.danger));
            }
        } else if f.pages.is_some_and(|n| n > 1) && f.error.is_none() {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Páginas").font(font(12.0)).color(p.text_muted));
                ui.add(
                    egui::TextEdit::singleline(&mut f.range)
                        .id_salt(("merge-range", f.id))
                        .hint_text("todas  (ex.: 1-3, 5, 8-)")
                        .desired_width(ui.available_width() - 6.0)
                        .font(font(12.5)),
                );
            });
            if let Err(e) = f.selection() {
                ui.label(RichText::new(e).font(font(11.5)).color(p.danger));
            }
        }
    });
    act
}

fn result_card(ui: &mut egui::Ui, p: &theme::Palette, d: &MergeDone) -> Option<Act> {
    let s = &d.stats;
    let mut act = None;
    egui::Frame::new().fill(p.surface_low).stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(20)).inner_margin(egui::Margin::same(16)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::CHECK).font(font(20.0)).color(p.success));
            ui.label(RichText::new("PDF mesclado").font(font_semibold(18.0)).color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                widgets::chip(ui, &core::human_size(s.out_bytes.max(0) as u64), p.secondary_container, p.on_secondary_container);
            });
        });
        ui.add_space(4.0);
        let mut details = vec![format!("{} arquivo(s) · {} página(s)", s.files, s.pages)];
        if s.blank_pages > 0 {
            details.push(format!("{} página(s) em branco para frente e verso", s.blank_pages));
        }
        if s.bookmarks > 0 {
            details.push(format!("{} marcador(es) no índice", s.bookmarks));
        }
        if s.fields > 0 {
            details.push(format!("{} campo(s) de formulário mantido(s)", s.fields));
        }
        for t in details {
            ui.label(RichText::new(format!("•  {t}")).font(font(12.0)).color(p.text_muted));
        }
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::FLOPPY_DISK), "Salvar…", 36.0, true).clicked() {
                act = Some(Act::Save);
            }
            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::EYE), "Conferir", 36.0, true).on_hover_text("Abre o PDF mesclado numa nova janela").clicked() {
                act = Some(Act::Open);
            }
        });
    });
    act
}
