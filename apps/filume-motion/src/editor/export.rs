//! Exportação: escolha de resolução, quadros por segundo, formato e qualidade;
//! a renderização roda numa thread com progresso e cancelamento.

use super::{fmt_len, Editor};
use egui::{Align, Color32, Layout, RichText};
use filume_core::vedit::project::{fps_fraction, Project};
use filume_core::vedit::render::{estimate, export, out_size, ExportOptions, RateCap};
use filume_core::{self as core};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, panel, theme, theme::font, theme::font_semibold};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Format {
    Mp4,
    Mp4Hevc,
    Mkv,
    M4a,
}

impl Format {
    fn ext(self) -> &'static str {
        match self {
            Format::Mp4 | Format::Mp4Hevc => "mp4",
            Format::Mkv => "mkv",
            Format::M4a => "m4a",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Quality {
    Small,
    Balanced,
    High,
}

struct Job {
    rx: Receiver<Result<bool, String>>,
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicU32>,
    path: PathBuf,
    started: Instant,
}

enum Outcome {
    Done { path: PathBuf, secs: f64, size: u64 },
    Failed(String),
}

/// Opções que mudam o tamanho do arquivo.
type EstKey = (u32, u32, Format, Quality, bool);

/// Cálculo do tamanho estimado em andamento.
struct EstJob {
    key: EstKey,
    rx: Receiver<Result<Option<u64>, String>>,
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicU32>,
}

pub struct Export {
    dialog: bool,
    est: Option<EstJob>,
    est_done: Option<(EstKey, Result<u64, String>)>,
    /// Última mudança de opções (espera um pouco antes de calcular).
    est_changed: Option<(EstKey, Instant)>,
    res: u32,
    fps: u32,
    format: Format,
    quality: Quality,
    job: Option<Job>,
    outcome: Option<Outcome>,
    /// Intervalo entre as marcas I/O quando o diálogo abriu.
    range: Option<(i64, i64)>,
    only_range: bool,
    chapters: bool,
    /// Volume padronizado (-14 LUFS, o das plataformas de vídeo).
    loudness: bool,
    /// Grava também a legenda (.srt) ao lado do vídeo.
    sub_file: bool,
}

impl Default for Export {
    fn default() -> Self {
        let res = core::settings::get("motion.editor.export.res").and_then(|s| s.parse().ok()).unwrap_or(1080);
        Export { dialog: false, est: None, est_done: None, est_changed: None, res, fps: 0, format: Format::Mp4, quality: Quality::Balanced, job: None, outcome: None, range: None, only_range: false, chapters: true, loudness: core::settings::get_bool("motion.editor.export.loudness", false), sub_file: core::settings::get_bool("motion.editor.export.srt", true) }
    }
}

impl Export {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    pub fn modal_open(&self) -> bool {
        self.dialog || self.job.is_some() || self.outcome.is_some()
    }

    pub fn open_dialog(&mut self, p: &Project) {
        // por padrão não aumenta além do tamanho do projeto (ampliar não ganha nitidez)
        let short = p.canvas.width.min(p.canvas.height);
        if self.res > short {
            self.res = 0;
        }
        self.dialog = true;
        self.outcome = None;
        self.range = p.marked_range();
        // só começa no trecho se as duas marcas estão postas (uma sozinha é fácil de esquecer)
        self.only_range = self.range.is_some() && p.mark_in.is_some() && p.mark_out.is_some();
        // o projeto pode ter mudado desde a última estimativa
        self.est_done = None;
        self.est_changed = None;
        self.stop_estimate();
    }

    fn stop_estimate(&mut self) {
        if let Some(j) = self.est.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn key(&self) -> EstKey {
        (self.res, self.fps, self.format, self.quality, self.only_range)
    }

    /// Opções de exportação para as escolhas atuais.
    fn options(&self, path: PathBuf) -> ExportOptions {
        ExportOptions {
            path,
            short_side: self.res,
            fps: if self.fps == 0 { None } else { Some(fps_fraction(self.fps as f64)) },
            hevc: self.format == Format::Mp4Hevc,
            crf: self.crf(),
            speed: if self.quality == Quality::High { 2 } else { 1 },
            audio_kbps: if self.quality == Quality::Small { 128 } else { 192 },
            audio_only: self.format == Format::M4a,
            range: if self.only_range { self.range } else { None },
            chapters: self.chapters,
            loudness: if self.loudness { Some(-14.0) } else { None },
            cap: self.cap(),
        }
    }

    pub fn cancel(&mut self) {
        if let Some(j) = &self.job {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Teto de taxa por qualidade. A Alta não tem teto nem redução de
    /// granulado: é a melhor qualidade e não pode perder nada. Nas outras, o
    /// teto só segura o granulado de vídeos de câmera (conteúdo limpo fica
    /// bem abaixo dele); a redução de granulado é leve e só no Arquivo menor.
    fn cap(&self) -> RateCap {
        match self.quality {
            Quality::High => RateCap::NONE,
            Quality::Balanced => RateCap { kbps_1080p30: 8000, denoise: 0 },
            Quality::Small => RateCap { kbps_1080p30: 4500, denoise: 200 },
        }
    }

    fn crf(&self) -> i32 {
        let base = match self.quality {
            Quality::Small => 27,
            Quality::Balanced => 22,
            Quality::High => 18,
        };
        if self.format == Format::Mp4Hevc {
            base + 4
        } else {
            base
        }
    }
}

impl Editor {
    pub(super) fn export_ui(&mut self, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        // trabalho terminou?
        if let Some(j) = &self.export.job {
            if let Ok(r) = j.rx.try_recv() {
                let j = self.export.job.take().unwrap();
                self.export.outcome = match r {
                    Ok(true) => {
                        let size = std::fs::metadata(&j.path).map(|m| m.len()).unwrap_or(0);
                        Some(Outcome::Done { path: j.path, secs: j.started.elapsed().as_secs_f64(), size })
                    }
                    Ok(false) => {
                        self.notes.push((true, "Exportação cancelada".into()));
                        None
                    }
                    Err(e) => Some(Outcome::Failed(e)),
                };
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
        if self.export.dialog {
            self.export_dialog(ctx, &p);
        } else if self.export.job.is_some() {
            self.export_progress(ctx, &p);
        } else if self.export.outcome.is_some() {
            self.export_result(ctx, &p);
        }
    }

    /// Mantém a estimativa de tamanho em dia com as opções do diálogo.
    fn drive_estimate(&mut self, ctx: &egui::Context) {
        let e = &mut self.export;
        let key = e.key();
        if let Some(j) = &e.est {
            if let Ok(r) = j.rx.try_recv() {
                let j = e.est.take().unwrap();
                match r {
                    Ok(Some(b)) => e.est_done = Some((j.key, Ok(b))),
                    Ok(None) => {}
                    Err(err) => e.est_done = Some((j.key, Err(err))),
                }
            } else if j.key != key {
                e.stop_estimate();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(150));
            }
        }
        if e.est.is_some() || e.est_done.as_ref().is_some_and(|(k, _)| *k == key) || self.project.is_empty() {
            return;
        }
        // espera as escolhas pararem de mudar
        match e.est_changed {
            Some((k, at)) if k == key => {
                if at.elapsed().as_millis() < 450 {
                    ctx.request_repaint_after(std::time::Duration::from_millis(120));
                    return;
                }
            }
            _ => {
                e.est_changed = Some((key, Instant::now()));
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
                return;
            }
        }
        let opts = e.options(PathBuf::from(format!("estimativa.{}", e.format.ext())));
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU32::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let project = self.project.clone();
        let (c2, p2) = (cancel.clone(), progress.clone());
        std::thread::spawn(move || {
            let r = estimate(&project, &opts, |f| {
                p2.store((f.clamp(0.0, 1.0) * 1e6) as u32, Ordering::Relaxed);
                !c2.load(Ordering::Relaxed)
            });
            let _ = tx.send(r);
        });
        e.est = Some(EstJob { key, rx, cancel, progress });
    }

    fn estimate_line(&self, ui: &mut egui::Ui, p: &theme::Palette) {
        let e = &self.export;
        let key = e.key();
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::FILE).font(font(16.0)).color(p.primary));
            match (&e.est, &e.est_done) {
                (_, Some((k, Ok(b)))) if *k == key => {
                    ui.label(RichText::new(format!("Tamanho estimado: cerca de {}", fmt_size(*b))).font(font_semibold(13.5)).color(p.text));
                }
                (_, Some((k, Err(err)))) if *k == key => {
                    ui.label(RichText::new(format!("Não deu para estimar o tamanho ({err})")).font(font(12.5)).color(p.text_muted));
                }
                (Some(j), _) if j.key == key => {
                    ui.add(egui::Spinner::new().size(14.0));
                    let f = j.progress.load(Ordering::Relaxed) as f32 / 1e6;
                    ui.label(RichText::new(format!("Calculando o tamanho… {:.0}%", f * 100.0)).font(font(12.5)).color(p.text_muted));
                }
                _ => {
                    ui.add(egui::Spinner::new().size(14.0));
                    ui.label(RichText::new("Calculando o tamanho…").font(font(12.5)).color(p.text_muted));
                }
            }
        });
        ui.label(
            RichText::new("Estimado codificando alguns trechos com estas opções; o arquivo final pode variar um pouco. Se ficar grande, use Comprimir depois.")
                .font(font(11.5))
                .color(p.text_muted),
        );
    }

    fn export_dialog(&mut self, ctx: &egui::Context, p: &theme::Palette) {
        self.drive_estimate(ctx);
        let mut start = false;
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("ed-export")).frame(widgets::dialog_frame(p)).backdrop_color(Color32::from_black_alpha(130)).show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, 520.0));
            ui.horizontal(|ui| {
                ui.label(widgets::title("Exportar vídeo", 24.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::icon_button(ui, icons::X, "Fechar").clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(6.0);
            widgets::dialog_body(ui, 120.0, |ui| {
                let e = &mut self.export;
                widgets::section_label(ui, "Formato");
                ui.horizontal_wrapped(|ui| {
                    widgets::segmented(ui, &mut e.format, &[(Format::Mp4, "MP4"), (Format::Mp4Hevc, "MP4 H.265"), (Format::Mkv, "MKV"), (Format::M4a, "Só áudio")]);
                });
                let fmt_note = match e.format {
                    Format::Mp4 => "H.264: abre em qualquer lugar (celular, TV, redes sociais).",
                    Format::Mp4Hevc => "H.265: arquivo menor com a mesma qualidade, mas aparelhos antigos podem não abrir.",
                    Format::Mkv => "Matroska com H.264: bom para guardar; nem todo aparelho abre.",
                    Format::M4a => "Só o som (AAC), sem imagem.",
                };
                ui.label(RichText::new(fmt_note).font(font(12.0)).color(p.text_muted));
                if e.format != Format::M4a {
                    ui.add_space(8.0);
                    widgets::section_label(ui, "Resolução");
                    let short = self.project.canvas.width.min(self.project.canvas.height);
                    ui.horizontal_wrapped(|ui| {
                        let mut opts: Vec<(u32, &str)> = vec![(480, "480p"), (720, "720p"), (1080, "1080p"), (2160, "4K")];
                        if !opts.iter().any(|(r, _)| *r == short) {
                            opts.insert(0, (0, "Original"));
                        }
                        if e.res == 0 && opts.iter().any(|(r, _)| *r == short) {
                            e.res = short;
                        }
                        widgets::segmented(ui, &mut e.res, &opts);
                    });
                    let (w, h) = out_size(&self.project, e.res);
                    let up = if e.res > short { "  ·  maior que o projeto: a imagem é ampliada" } else { "" };
                    ui.label(RichText::new(format!("{w} × {h} pixels{up}")).font(font(12.0)).color(p.text_muted));
                    ui.add_space(8.0);
                    widgets::section_label(ui, "Quadros por segundo");
                    ui.horizontal_wrapped(|ui| {
                        widgets::segmented(ui, &mut e.fps, &[(0, "Do projeto"), (24, "24"), (25, "25"), (30, "30"), (60, "60")]);
                    });
                    ui.add_space(8.0);
                    widgets::section_label(ui, "Qualidade");
                    ui.horizontal_wrapped(|ui| {
                        widgets::segmented(ui, &mut e.quality, &[(Quality::Small, "Arquivo menor"), (Quality::Balanced, "Equilibrada"), (Quality::High, "Alta")]);
                    });
                }
                if let Some((a, b)) = e.range {
                    ui.add_space(8.0);
                    widgets::section_label(ui, "Trecho");
                    ui.horizontal_wrapped(|ui| {
                        let part = format!("Entre as marcas ({})", fmt_len(b - a));
                        widgets::segmented(ui, &mut e.only_range, &[(false, "Projeto inteiro"), (true, part.as_str())]);
                    });
                }
                if !self.project.markers.is_empty() && e.format != Format::M4a {
                    ui.add_space(6.0);
                    ui.checkbox(&mut e.chapters, RichText::new(format!("Marcadores viram capítulos ({})", self.project.markers.len())).font(font(13.0)));
                }
                ui.add_space(6.0);
                ui.checkbox(&mut e.loudness, RichText::new("Volume padronizado (-14 LUFS, como no YouTube e no Instagram)").font(font(13.0)));
                let n_caps = if self.project.open.is_empty() { filume_core::vedit::captions::caption_items(&self.project).len() } else { filume_core::vedit::captions::caption_items(&self.project.closed()).len() };
                if n_caps > 0 && e.format != Format::M4a {
                    ui.checkbox(&mut e.sub_file, RichText::new(format!("Gravar também a legenda em arquivo .srt ({n_caps})")).font(font(13.0)));
                }
                ui.add_space(10.0);
                let d = match (e.only_range, e.range) {
                    (true, Some((a, b))) => b - a,
                    _ => self.project.duration(),
                };
                ui.label(RichText::new(format!("{} {}  ·  {}", icons::CLOCK, fmt_len(d), self.project.name)).font(font(12.5)).color(p.text_muted));
                ui.add_space(6.0);
                self.estimate_line(ui, p);
            });
            widgets::dialog_actions(ui, |ui| {
                if widgets::button(ui, BtnKind::Filled, Some(icons::FILE_EXPORT), "Exportar…").clicked() {
                    start = true;
                }
                if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                    close = true;
                }
            });
        });
        if modal.should_close() {
            close = true;
        }
        if close {
            self.export.dialog = false;
            self.export.stop_estimate();
        }
        if start {
            self.start_export();
        }
    }

    fn start_export(&mut self) {
        let e = &self.export;
        let ext = e.format.ext();
        let dir = core::settings::get("motion.editor.export.dir")
            .map(PathBuf::from)
            .filter(|d| d.is_dir())
            .or_else(|| self.project.assets.iter().find(|a| !a.missing).and_then(|a| a.path.parent().map(|p| p.to_path_buf())));
        let mut dlg = rfd::FileDialog::new().set_title("Salvar vídeo como").set_file_name(format!("{}.{ext}", self.project.name)).add_filter(ext.to_uppercase(), &[ext]);
        if let Some(d) = dir {
            dlg = dlg.set_directory(d);
        }
        let Some(mut path) = dlg.save_file() else { return };
        if path.extension().is_none_or(|x| !x.eq_ignore_ascii_case(ext)) {
            path.set_extension(ext);
        }
        if self.project.assets.iter().any(|a| a.path == path) {
            self.notes.push((false, "Escolha outro nome: esse arquivo é usado no projeto".into()));
            return;
        }
        if let Some(d) = path.parent() {
            let _ = core::settings::set("motion.editor.export.dir", &d.to_string_lossy());
        }
        let _ = core::settings::set("motion.editor.export.res", &e.res.to_string());
        let _ = core::settings::set_bool("motion.editor.export.loudness", e.loudness);
        let _ = core::settings::set_bool("motion.editor.export.srt", e.sub_file);
        let opts = e.options(path.clone());
        let srt = (e.sub_file && e.format != Format::M4a).then(|| path.with_extension("srt"));
        self.export.stop_estimate();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU32::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        // exporta sempre a timeline de fora (mesmo com um composto aberto)
        let project = self.project.closed();
        let (c2, p2) = (cancel.clone(), progress.clone());
        std::thread::spawn(move || {
            let r = export(&project, &opts, |f| {
                p2.store((f.clamp(0.0, 1.0) * 1e6) as u32, Ordering::Relaxed);
                !c2.load(Ordering::Relaxed)
            });
            if let (Ok(true), Some(srt)) = (&r, srt) {
                if !filume_core::vedit::captions::caption_items(&project).is_empty() {
                    let _ = filume_core::vedit::captions::export(&project, &srt, opts.range);
                }
            }
            let _ = tx.send(r);
        });
        self.export.dialog = false;
        self.export.job = Some(Job { rx, cancel, progress, path, started: Instant::now() });
    }

    fn export_progress(&mut self, ctx: &egui::Context, p: &theme::Palette) {
        let Some(j) = &self.export.job else { return };
        let f = j.progress.load(Ordering::Relaxed) as f32 / 1e6;
        let el = j.started.elapsed().as_secs_f64();
        let name = j.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut cancel = false;
        egui::Modal::new(egui::Id::new("ed-export-run")).frame(widgets::dialog_frame(p)).backdrop_color(Color32::from_black_alpha(130)).show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, 460.0));
            widgets::dialog_hero(ui, icons::FILE_EXPORT, p.primary, "Exportando…", &name);
            ui.add_space(10.0);
            widgets::linear_progress(ui, Some(f));
            ui.add_space(6.0);
            let eta = if f > 0.03 { format!(" · faltam cerca de {}", fmt_secs(el / f as f64 - el)) } else { String::new() };
            ui.label(RichText::new(format!("{:.0}%{eta}", f * 100.0)).font(font_semibold(13.0)).color(p.text_muted));
            ui.label(RichText::new("Você pode continuar olhando o projeto, mas as mudanças feitas agora não entram neste arquivo.").font(font(12.0)).color(p.text_muted));
            widgets::dialog_actions(ui, |ui| {
                if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                    cancel = true;
                }
            });
        });
        if cancel {
            self.export.cancel();
        }
    }

    fn export_result(&mut self, ctx: &egui::Context, p: &theme::Palette) {
        let mut close = false;
        let mut open: Option<PathBuf> = None;
        let mut reveal: Option<PathBuf> = None;
        let modal = egui::Modal::new(egui::Id::new("ed-export-done")).frame(widgets::dialog_frame(p)).backdrop_color(Color32::from_black_alpha(130)).show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, 460.0));
            match &self.export.outcome {
                Some(Outcome::Done { path, secs, size }) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    widgets::dialog_hero(ui, icons::CHECK_CIRCLE, p.success, "Vídeo pronto", &name);
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("{} · feito em {}", fmt_size(*size), fmt_secs(*secs))).font(font(13.0)).color(p.text_muted));
                    widgets::dialog_actions(ui, |ui| {
                        if widgets::button(ui, BtnKind::Filled, Some(icons::PLAY), "Abrir").clicked() {
                            open = Some(path.clone());
                        }
                        if widgets::button(ui, BtnKind::Tonal, Some(icons::FOLDER_OPEN), "Mostrar na pasta").clicked() {
                            reveal = Some(path.clone());
                        }
                        if widgets::button(ui, BtnKind::Text, None, "Fechar").clicked() {
                            close = true;
                        }
                    });
                }
                Some(Outcome::Failed(e)) => {
                    widgets::dialog_hero(ui, icons::WARNING_CIRCLE, p.danger, "Não foi possível exportar", "");
                    panel::error_card(ui, p, "Erro", e);
                    widgets::dialog_actions(ui, |ui| {
                        if widgets::button(ui, BtnKind::Text, None, "Fechar").clicked() {
                            close = true;
                        }
                    });
                }
                None => {}
            }
        });
        if modal.should_close() {
            close = true;
        }
        if let Some(p) = open {
            let _ = core::shell::open(&p);
            close = true;
        }
        if let Some(p) = reveal {
            let _ = core::shell::reveal(&p);
        }
        if close {
            self.export.outcome = None;
        }
    }
}

fn fmt_secs(s: f64) -> String {
    let s = s.max(0.0).round() as i64;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min {:02} s", s / 60, s % 60)
    } else {
        format!("{} h {:02} min", s / 3600, (s / 60) % 60)
    }
}

pub(super) fn fmt_size(b: u64) -> String {
    let mb = b as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{:.2} GB", mb / 1024.0).replace('.', ",")
    } else if mb >= 10.0 {
        format!("{:.0} MB", mb)
    } else {
        format!("{:.1} MB", mb).replace('.', ",")
    }
}
