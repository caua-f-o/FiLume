//! "Comprimir vídeo": painel à direita do FiPlay. A origem é o vídeo aberto
//! no player; o usuário escolhe por qualidade (CRF) ou pelo tamanho final (duas
//! passagens), e opcionalmente resolução, codec, fps, áudio e velocidade. O
//! trabalho é feito no núcleo C++ (FFmpeg + x264/x265).

use egui::{Align, Align2, CornerRadius, Layout, RichText, Sense, Stroke, Vec2};
use filume_core::vcompress::{self, Codec, Settings, Target, QUALITIES};
use filume_core::vsplit::{self, Info};
use filume_core::{self as core};
use filume_ui::modules_ui::{Finished as InstallFinished, Installer};
use filume_ui::panel;
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PANEL_W: f32 = 392.0;

/// Resoluções oferecidas (lado menor).
const RESOLUTIONS: [(i32, &str); 4] = [(0, "Original"), (1080, "1080p"), (720, "720p"), (480, "480p")];
/// Tamanhos sugeridos (MB).
const SIZE_CHIPS: [u32; 4] = [10, 25, 50, 100];

struct Source {
    path: PathBuf,
    name: String,
    info: Info,
    /// Extensão de saída ("mp4" ou "mkv").
    ext: String,
}

enum SrcState {
    Empty,
    Loading(PathBuf),
    Ready(Box<Source>),
    Failed(PathBuf, String),
}

enum Msg {
    Source(u64, Result<Source, String>),
    Estimate(u64, Result<Option<u64>, String>),
}

/// Motor: ausente, desatualizado (sem AAC) ou pronto.
enum Engine {
    Missing,
    Old,
    Ready,
}

fn engine_state() -> Engine {
    if !vsplit::available() {
        return Engine::Missing;
    }
    match vcompress::engine() {
        Ok(()) => Engine::Ready,
        Err(_) => Engine::Old,
    }
}

struct Finished {
    path: PathBuf,
    done: vcompress::Done,
    secs: f64,
    /// Ficou maior que o original e foi descartado.
    discarded: bool,
}

#[derive(Default)]
struct JobShared {
    stage: String,
    fraction: Option<f32>,
    result: Option<Result<Option<Finished>, String>>,
}

struct Job {
    shared: Arc<Mutex<JobShared>>,
    cancel: Arc<AtomicBool>,
    started: Instant,
}

struct EstJob {
    progress: Arc<Mutex<f64>>,
    cancel: Arc<AtomicBool>,
}

/// Pedidos do painel ao player.
pub enum Act {
    Close,
    OpenVideo(PathBuf),
}

pub struct CompressPanel {
    src: SrcState,
    gen: u64,
    engine: Engine,
    installer: Installer,
    install_msg: Option<String>,
    by_size: bool,
    level: usize,
    size_mb: String,
    res: i32,
    codec: Codec,
    fps: i32,
    audio: i32,
    speed: i32,
    more: bool,
    /// Arquivo escolhido em "Salvar como" (None = nome automático).
    out_path: Option<PathBuf>,
    est_sig: u64,
    est_changed: Instant,
    est_job: Option<(u64, EstJob)>,
    est: Option<(u64, Result<u64, String>)>,
    job: Option<Job>,
    result: Option<Result<Option<Finished>, String>>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

fn setting(key: &str, default: &str) -> String {
    core::settings::get(key).unwrap_or_else(|| default.to_string())
}

fn setting_i32(key: &str, default: i32) -> i32 {
    setting(key, "").trim().parse().unwrap_or(default)
}

fn parse_num(s: &str) -> Option<f64> {
    s.trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0)
}

fn file_label(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

fn pct_smaller(out: u64, inp: u64) -> i64 {
    if inp == 0 {
        return 0;
    }
    ((1.0 - out as f64 / inp as f64) * 100.0).round() as i64
}

/// "X (comprimido).mp4", ou "X (comprimido 2).mp4"... se já existir.
fn unique_output(input: &Path, ext: &str) -> PathBuf {
    let first = vcompress::default_output(input, ext);
    if !first.exists() {
        return first;
    }
    let base = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "video".into());
    let dir = input.parent().map(Path::to_path_buf).unwrap_or_default();
    for n in 2..1000 {
        let p = dir.join(format!("{base} (comprimido {n}).{ext}"));
        if !p.exists() {
            return p;
        }
    }
    first
}

fn format_eta(secs: f64) -> String {
    let s = secs.max(1.0).round() as u64;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min {:02} s", s / 60, s % 60)
    } else {
        format!("{} h {:02} min", s / 3600, (s % 3600) / 60)
    }
}

impl CompressPanel {
    pub fn new() -> CompressPanel {
        let (tx, rx) = channel();
        let codec = if setting("video.compress.codec", "h264") == "h265" { Codec::H265 } else { Codec::H264 };
        CompressPanel {
            src: SrcState::Empty,
            gen: 0,
            engine: engine_state(),
            installer: Installer::default(),
            install_msg: None,
            by_size: setting("video.compress.mode", "quality") == "size",
            level: (setting_i32("video.compress.level", 1).max(0) as usize).min(QUALITIES.len() - 1),
            size_mb: setting("video.compress.size", "25"),
            res: setting_i32("video.compress.res", 0),
            codec,
            fps: setting_i32("video.compress.fps", 0),
            audio: setting_i32("video.compress.audio", 0),
            speed: setting_i32("video.compress.speed", 1).clamp(0, 2),
            more: core::settings::get_bool("video.compress.more", false),
            out_path: None,
            est_sig: 0,
            est_changed: Instant::now(),
            est_job: None,
            est: None,
            job: None,
            result: None,
            tx,
            rx,
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn save_settings(&self) {
        let _ = core::settings::set("video.compress.mode", if self.by_size { "size" } else { "quality" });
        let _ = core::settings::set("video.compress.level", &self.level.to_string());
        let _ = core::settings::set("video.compress.size", &self.size_mb);
        let _ = core::settings::set("video.compress.res", &self.res.to_string());
        let _ = core::settings::set("video.compress.codec", if self.codec == Codec::H265 { "h265" } else { "h264" });
        let _ = core::settings::set("video.compress.fps", &self.fps.to_string());
        let _ = core::settings::set("video.compress.audio", &self.audio.to_string());
        let _ = core::settings::set("video.compress.speed", &self.speed.to_string());
        let _ = core::settings::set_bool("video.compress.more", self.more);
    }

    pub fn source_path(&self) -> Option<&Path> {
        match &self.src {
            SrcState::Loading(p) | SrcState::Failed(p, _) => Some(p),
            SrcState::Ready(s) => Some(&s.path),
            SrcState::Empty => None,
        }
    }

    fn ready(&self) -> Option<&Source> {
        match &self.src {
            SrcState::Ready(s) => Some(s),
            _ => None,
        }
    }

    fn cancel_estimate(&mut self) {
        if let Some((_, j)) = self.est_job.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// O vídeo do player mudou (ou foi fechado).
    pub fn set_source(&mut self, ctx: &egui::Context, path: Option<PathBuf>) {
        if self.busy() || self.source_path() == path.as_deref() {
            return;
        }
        self.cancel_estimate();
        self.gen += 1;
        self.est = None;
        self.est_sig = 0;
        self.out_path = None;
        self.result = None;
        let Some(path) = path else {
            self.src = SrcState::Empty;
            return;
        };
        self.src = SrcState::Loading(path.clone());
        if !matches!(self.engine, Engine::Ready) {
            return;
        }
        let (tx, gen, ctx) = (self.tx.clone(), self.gen, ctx.clone());
        std::thread::spawn(move || {
            let r = vsplit::probe(&path).and_then(|info| {
                if !info.has_video {
                    return Err("Este arquivo não tem vídeo para comprimir.".to_string());
                }
                let ext = vcompress::output_ext(&path)?;
                let name = file_label(&path);
                Ok(Source { path: path.clone(), name, info, ext })
            });
            let _ = tx.send(Msg::Source(gen, r));
            ctx.request_repaint();
        });
    }

    fn reload(&mut self, ctx: &egui::Context) {
        let p = self.source_path().map(Path::to_path_buf);
        self.src = SrcState::Empty;
        self.set_source(ctx, p);
    }

    fn receive(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Source(g, r) if g == self.gen => {
                    let path = self.source_path().map(Path::to_path_buf).unwrap_or_default();
                    self.src = match r {
                        Ok(s) => SrcState::Ready(Box::new(s)),
                        Err(e) => SrcState::Failed(path, e),
                    };
                }
                Msg::Estimate(sig, r) => {
                    if self.est_job.as_ref().is_some_and(|(s, _)| *s == sig) {
                        self.est_job = None;
                    }
                    match r {
                        Ok(Some(b)) => self.est = Some((sig, Ok(b))),
                        Ok(None) => {}
                        Err(e) => self.est = Some((sig, Err(e))),
                    }
                }
                _ => {}
            }
        }
    }

    // ------------------------------------------------------------ opções

    /// Resolução efetiva para a origem (0 se a escolhida não reduz nada).
    fn eff_res(&self) -> i32 {
        let shorter = self.ready().map_or(0, |s| s.info.width.min(s.info.height));
        if self.res > 0 && shorter > self.res {
            self.res
        } else {
            0
        }
    }

    fn eff_fps(&self) -> i32 {
        let src = self.ready().map_or(0.0, |s| s.info.fps);
        if self.fps > 0 && src > self.fps as f64 + 1.0 {
            self.fps
        } else {
            0
        }
    }

    fn has_audio(&self) -> bool {
        self.ready().is_some_and(|s| s.info.audio_tracks > 0)
    }

    fn target_bytes(&self) -> Option<u64> {
        parse_num(&self.size_mb).map(|mb| (mb * 1024.0 * 1024.0) as u64)
    }

    fn settings(&self) -> Result<Settings, String> {
        let target = if self.by_size {
            let b = self.target_bytes().ok_or("Informe o tamanho final em MB.")?;
            Target::Size(b)
        } else {
            Target::Quality(vcompress::crf_for(self.level, self.codec))
        };
        Ok(Settings {
            codec: self.codec,
            target,
            max_height: self.eff_res(),
            max_fps: self.eff_fps(),
            speed: self.speed,
            audio_kbps: if self.has_audio() { self.audio } else { 0 },
            level: (!self.by_size).then_some(self.level),
        })
    }

    fn est_signature(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.gen, self.level, self.codec == Codec::H265, self.eff_res(), self.eff_fps(), self.audio).hash(&mut h);
        h.finish() | 1
    }

    /// Estimativa (só no modo qualidade), recalculada pouco depois de cada mudança.
    fn drive_estimate(&mut self, ctx: &egui::Context) {
        if self.by_size || self.busy() || self.ready().is_none() {
            self.cancel_estimate();
            return;
        }
        let sig = self.est_signature();
        if sig != self.est_sig {
            self.est_sig = sig;
            self.est_changed = Instant::now();
            self.cancel_estimate();
        }
        let have = self.est.as_ref().is_some_and(|(s, _)| *s == sig);
        if have || self.est_job.is_some() {
            return;
        }
        let wait = Duration::from_millis(500).saturating_sub(self.est_changed.elapsed());
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return;
        }
        let Ok(s) = self.settings() else { return };
        let path = self.ready().map(|s| s.path.clone()).unwrap();
        let job = EstJob { progress: Arc::new(Mutex::new(0.0)), cancel: Arc::new(AtomicBool::new(false)) };
        let (progress, cancel) = (job.progress.clone(), job.cancel.clone());
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = vcompress::estimate(&path, &s, |f| {
                *progress.lock().unwrap() = f;
                ctx.request_repaint();
                !cancel.load(Ordering::Relaxed)
            });
            let _ = tx.send(Msg::Estimate(sig, r));
            ctx.request_repaint();
        });
        self.est_job = Some((sig, job));
    }

    fn output(&self) -> Option<PathBuf> {
        let s = self.ready()?;
        Some(self.out_path.clone().unwrap_or_else(|| unique_output(&s.path, &s.ext)))
    }

    // ------------------------------------------------------------ execução

    fn start(&mut self, ctx: &egui::Context) -> Result<(), String> {
        let Some(src) = self.ready() else { return Err("Abra um vídeo para comprimir.".into()) };
        let settings = self.settings()?;
        if let Target::Size(b) = settings.target {
            if b >= src.info.bytes {
                return Err(format!("O vídeo já tem {}. Escolha um tamanho menor que esse.", core::human_size(src.info.bytes)));
            }
        }
        let input = src.path.clone();
        let output = self.output().ok_or("Escolha onde salvar.")?;
        // o "Salvar como" já perguntou antes de substituir
        let overwrite = self.out_path.is_some();
        let existed = output.exists();
        let quality = !self.by_size;
        let two_pass = self.by_size;
        self.cancel_estimate();
        self.save_settings();
        self.result = None;
        let shared = Arc::new(Mutex::new(JobShared {
            stage: if two_pass { "Analisando o vídeo…".into() } else { "Comprimindo…".into() },
            ..Default::default()
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let (sh, cn, ctx) = (shared.clone(), cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            let t0 = Instant::now();
            let mut last = Instant::now();
            let r = vcompress::run(&input, &output, &settings, overwrite, |pass, f| {
                if last.elapsed().as_millis() > 80 {
                    last = Instant::now();
                    let mut s = sh.lock().unwrap();
                    s.stage = if !two_pass {
                        "Comprimindo…".into()
                    } else if pass == 0 {
                        "1ª passagem: analisando o vídeo…".into()
                    } else {
                        "2ª passagem: comprimindo…".into()
                    };
                    s.fraction = Some(f.clamp(0.0, 1.0) as f32);
                    ctx.request_repaint();
                }
                !cn.load(Ordering::Relaxed)
            });
            let r = match r {
                Ok(vcompress::Outcome::Done(d)) => {
                    // por qualidade, pode sair maior que o original: não vale guardar
                    let discarded = quality && !existed && d.bytes >= d.in_bytes;
                    if discarded {
                        let _ = std::fs::remove_file(&output);
                    }
                    Ok(Some(Finished { path: output, done: d, secs: t0.elapsed().as_secs_f64(), discarded }))
                }
                Ok(vcompress::Outcome::Cancelled) => Ok(None),
                Err(e) => Err(e),
            };
            sh.lock().unwrap().result = Some(r);
            ctx.request_repaint();
        });
        self.job = Some(Job { shared, cancel, started: Instant::now() });
        Ok(())
    }

    fn poll_job(&mut self) {
        let done = self.job.as_ref().is_some_and(|j| j.shared.lock().unwrap().result.is_some());
        if done {
            let j = self.job.take().unwrap();
            self.result = j.shared.lock().unwrap().result.take();
            // o próximo "Comprimir" não deve sobrescrever o que acabou de sair
            if matches!(self.result, Some(Ok(Some(_)))) {
                self.out_path = None;
            }
        }
    }

    /// Diálogo de download do motor (chamar a cada quadro).
    pub fn installer(&mut self, ctx: &egui::Context) {
        if let Some(f) = self.installer.poll() {
            self.install_msg = match f {
                InstallFinished::Done(_) => None,
                InstallFinished::Cancelled => Some("Download cancelado. Ele continua de onde parou na próxima vez.".into()),
                InstallFinished::Failed(e) => Some(e),
            };
            self.engine = engine_state();
            if matches!(self.engine, Engine::Ready) {
                self.reload(ctx);
            }
        }
        self.installer.show(ctx);
    }

    // ------------------------------------------------------------ interface

    pub fn ui(&mut self, ui: &mut egui::Ui) -> Vec<Act> {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        self.receive();
        self.poll_job();
        self.drive_estimate(&ctx);
        let busy = self.busy();
        let mut acts = Vec::new();
        let mut run = false;
        let mut choose_out = false;
        let mut open_dir: Option<PathBuf> = None;
        let mut open_file: Option<PathBuf> = None;

        panel::frame(&p).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if panel::header(ui, &p, icons::ARCHIVE, "Comprimir vídeo", "Deixe o arquivo menor para guardar ou enviar") {
                acts.push(Act::Close);
            }
            ui.add_space(10.0);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                ui.spacing_mut().item_spacing.y = 6.0;

                if !matches!(self.engine, Engine::Ready) {
                    self.engine_card(ui, &p);
                    return;
                }

                widgets::section_label(ui, "Vídeo de origem");
                self.source_card(ui, &p);
                if self.ready().is_none() {
                    return;
                }

                // ---------------------------------------------------- objetivo
                ui.add_space(10.0);
                widgets::section_label(ui, "Objetivo");
                ui.add_space(2.0);
                ui.add_enabled_ui(!busy, |ui| {
                    if panel::option_card(ui, &p, icons::SPARKLE, "Por qualidade", "Escolha o nível de qualidade; o tamanho depende do vídeo", !self.by_size, Some("Recomendado")).clicked() {
                        self.by_size = false;
                    }
                    if !self.by_size {
                        self.quality_controls(ui, &p);
                    }
                    if panel::option_card(ui, &p, icons::WEIGHT, "Por tamanho final", "Para caber num limite de envio; analisa o vídeo duas vezes", self.by_size, None).clicked() {
                        self.by_size = true;
                    }
                    if self.by_size {
                        self.size_controls(ui, &p);
                    }
                });

                // ---------------------------------------------------- resolução
                ui.add_space(10.0);
                widgets::section_label(ui, "Resolução");
                ui.add_enabled_ui(!busy, |ui| self.resolution(ui, &p));

                // ---------------------------------------------------- mais opções
                ui.add_space(8.0);
                ui.add_enabled_ui(!busy, |ui| self.more_options(ui, &p));

                // ---------------------------------------------------- estimativa
                ui.add_space(8.0);
                self.estimate_card(ui, &p);

                // ---------------------------------------------------- saída
                ui.add_space(10.0);
                widgets::section_label(ui, "Salvar como");
                ui.add_enabled_ui(!busy, |ui| {
                    if self.output_card(ui, &p) {
                        choose_out = true;
                    }
                });

                // ---------------------------------------------------- executar
                ui.add_space(12.0);
                if let Some(job) = &self.job {
                    let (stage, f) = {
                        let s = job.shared.lock().unwrap();
                        (s.stage.clone(), s.fraction)
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(stage).font(font(13.5)).color(p.text));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if let Some(f) = f {
                                ui.label(RichText::new(format!("{:.0}%", f * 100.0)).font(font_semibold(13.5)).color(p.primary));
                            }
                        });
                    });
                    widgets::linear_progress(ui, f);
                    let el = job.started.elapsed().as_secs_f64();
                    let eta = match f {
                        Some(f) if f > 0.03 && el > 3.0 => format!("Falta cerca de {}", format_eta(el * (1.0 - f as f64) / f as f64)),
                        _ => "Calculando o tempo restante…".into(),
                    };
                    ui.label(RichText::new(eta).font(font(11.5)).color(p.text_muted));
                    ui.add_space(4.0);
                    let cancelling = job.cancel.load(Ordering::Relaxed);
                    if widgets::button_sized(ui, BtnKind::Text, Some(icons::X), if cancelling { "Cancelando…" } else { "Cancelar" }, 34.0, !cancelling).clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                    ctx.request_repaint_after(Duration::from_millis(250));
                } else {
                    let hint = self.settings().err();
                    let can = hint.is_none();
                    let label = if self.result.as_ref().is_some_and(|r| matches!(r, Ok(Some(_)))) { "Comprimir novamente" } else { "Comprimir" };
                    let w = ui.available_width();
                    ui.allocate_ui_with_layout(Vec2::new(w, 44.0), Layout::top_down(Align::Center), |ui| {
                        if widgets::button_sized(ui, BtnKind::Filled, Some(icons::ARCHIVE), label, 44.0, can).clicked() {
                            run = true;
                        }
                    });
                    if let Some(h) = hint {
                        ui.vertical_centered(|ui| ui.label(RichText::new(h).font(font(12.0)).color(p.text_muted)));
                    }
                }

                match &self.result {
                    Some(Ok(Some(d))) => {
                        ui.add_space(12.0);
                        let (a, b, c) = result_card(ui, &p, d);
                        open_dir = a;
                        open_file = b;
                        if let Some(v) = c {
                            acts.push(Act::OpenVideo(v));
                        }
                    }
                    Some(Ok(None)) => {
                        ui.add_space(12.0);
                        ui.vertical_centered(|ui| ui.label(RichText::new("Compressão cancelada. Nada foi salvo.").font(font(12.5)).color(p.text_muted)));
                    }
                    Some(Err(e)) => {
                        ui.add_space(12.0);
                        panel::error_card(ui, &p, "Não foi possível comprimir", e);
                    }
                    None => {}
                }
                ui.add_space(8.0);
            });
        });

        if run {
            if let Err(e) = self.start(&ctx) {
                self.result = Some(Err(e));
            }
        }
        if choose_out {
            self.choose_output();
        }
        if let Some(d) = open_dir {
            if let Err(e) = core::shell::open(&d) {
                self.result = Some(Err(format!("Não foi possível abrir a pasta: {e}")));
            }
        }
        if let Some(f) = open_file {
            let _ = core::shell::open(&f);
        }
        acts
    }

    fn choose_output(&mut self) {
        let Some(s) = self.ready() else { return };
        let cur = self.output().unwrap_or_else(|| vcompress::default_output(&s.path, &s.ext));
        let mut d = rfd::FileDialog::new().set_title("Salvar o vídeo comprimido");
        if let Some(dir) = cur.parent().filter(|d| d.is_dir()) {
            d = d.set_directory(dir);
        }
        if let Some(n) = cur.file_name() {
            d = d.set_file_name(n.to_string_lossy());
        }
        d = if s.ext == "mkv" { d.add_filter("Vídeo MKV", &["mkv"]).add_filter("Vídeo MP4", &["mp4"]) } else { d.add_filter("Vídeo MP4", &["mp4"]).add_filter("Vídeo MKV", &["mkv"]) };
        if let Some(mut f) = d.save_file() {
            let ext = f.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if ext != "mp4" && ext != "mkv" && ext != "mov" {
                f.set_extension(&s.ext);
            }
            self.out_path = Some(f);
        }
    }

    fn engine_card(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let old = matches!(self.engine, Engine::Old);
        widgets::tonal_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::DOWNLOAD_SIMPLE).font(font(22.0)).color(p.primary));
                ui.vertical(|ui| {
                    let (title, text) = if old {
                        ("Atualize o motor de vídeo", "O motor instalado é de uma versão anterior e não tem o codificador de áudio que o Comprimir usa. A atualização é baixada uma vez.")
                    } else {
                        ("Motor de edição de vídeo", "O Comprimir usa o FFmpeg, baixado uma vez e guardado na pasta do FiLume. Depois funciona sem internet.")
                    };
                    ui.label(RichText::new(title).font(font_semibold(14.5)).color(p.text));
                    ui.label(RichText::new(text).font(font(12.5)).color(p.text_muted));
                });
            });
            ui.add_space(8.0);
            let label = if self.installer.fetching() {
                "Buscando…"
            } else if old {
                "Atualizar o motor"
            } else {
                "Baixar o motor"
            };
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::DOWNLOAD_SIMPLE), label, 38.0, !self.installer.busy()).clicked() {
                let ctx = ui.ctx().clone();
                self.install_msg = None;
                self.installer.request_module(&ctx, vcompress::ENGINE_MODULE, "Motor de edição de vídeo");
            }
            if let Some(m) = &self.install_msg {
                ui.label(RichText::new(m).font(font(12.0)).color(p.danger));
            }
        });
    }

    fn source_card(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        egui::Frame::new().fill(p.surface_low).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin { left: 12, right: 10, top: 10, bottom: 10 }).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
                ui.painter().rect_filled(r, CornerRadius::same(12), p.surface_highest);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, icons::FILM_STRIP, font(20.0), p.text_muted);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    let (title, sub, danger) = match &self.src {
                        SrcState::Empty => ("Nenhum vídeo aberto".to_string(), "Abra um vídeo no player para comprimir.".to_string(), false),
                        SrcState::Loading(path) => (file_label(path), "Lendo o vídeo…".to_string(), false),
                        SrcState::Failed(path, e) => (file_label(path), e.clone(), true),
                        SrcState::Ready(s) => {
                            let i = &s.info;
                            let mut bits = vec![vsplit::format_duration(i.duration)];
                            if i.width > 0 {
                                bits.push(format!("{}×{}", i.width, i.height));
                            }
                            if !i.vcodec.is_empty() {
                                bits.push(i.vcodec.to_uppercase());
                            }
                            bits.push(core::human_size(i.bytes));
                            (s.name.clone(), bits.join(" · "), false)
                        }
                    };
                    ui.add(egui::Label::new(RichText::new(title).font(font_semibold(13.5)).color(p.text)).truncate());
                    ui.add(egui::Label::new(RichText::new(sub).font(font(12.0)).color(if danger { p.danger } else { p.text_muted })).wrap());
                });
            });
        });
    }

    fn quality_controls(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        panel::field_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            for (i, q) in QUALITIES.iter().enumerate() {
                let sel = self.level == i;
                let w = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.clicked() {
                    self.level = i;
                }
                let painter = ui.painter();
                if sel || resp.hovered() {
                    let fill = if sel { p.secondary_container } else { p.surface_highest };
                    painter.rect_filled(rect, CornerRadius::same(10), fill);
                }
                let c = egui::pos2(rect.left() + 16.0, rect.center().y);
                painter.circle_stroke(c, 7.0, Stroke::new(2.0_f32, if sel { p.primary } else { p.text_muted }));
                if sel {
                    painter.circle_filled(c, 3.5, p.primary);
                }
                let name_col = if sel { p.on_secondary_container } else { p.text };
                let g = painter.layout_no_wrap(q.name.to_string(), font_semibold(13.0), name_col);
                let nw = g.size().x;
                painter.galley(egui::pos2(rect.left() + 32.0, rect.center().y - g.size().y / 2.0), g, name_col);
                painter.text(egui::pos2(rect.left() + 40.0 + nw.max(78.0), rect.center().y), Align2::LEFT_CENTER, q.sub, font(11.5), p.text_muted);
            }
        });
    }

    fn size_controls(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let in_bytes = self.ready().map_or(0, |s| s.info.bytes);
        panel::field_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("No máximo").font(font(13.0)).color(p.text));
                panel::field(ui, p, &mut self.size_mb, "vcompress-size", "", 80.0);
                ui.label(RichText::new("MB").font(font(13.0)).color(p.text));
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                for mb in SIZE_CHIPS {
                    if (mb as u64) * 1024 * 1024 < in_bytes && panel::chip_button(ui, p, &format!("{mb} MB")).clicked() {
                        self.size_mb = mb.to_string();
                    }
                }
                if in_bytes > 4 * 1024 * 1024 && panel::chip_button(ui, p, "Metade").on_hover_text("Metade do tamanho atual").clicked() {
                    self.size_mb = format!("{:.0}", in_bytes as f64 / 2.0 / 1024.0 / 1024.0);
                }
            });
            if let (Some(b), Some(s)) = (self.target_bytes(), self.ready()) {
                let dur = s.info.duration as f64 / 1e6;
                if dur > 0.0 {
                    let kbps = b as f64 * 8.0 / dur / 1000.0;
                    let note = if b >= in_bytes {
                        format!("O vídeo já tem {}; escolha um valor menor.", core::human_size(in_bytes))
                    } else if kbps < 150.0 {
                        "Muito pouco para esta duração: a imagem vai ficar ruim. Reduza também a resolução.".to_string()
                    } else {
                        "O arquivo final fica um pouco abaixo desse valor.".to_string()
                    };
                    ui.label(RichText::new(note).font(font(11.5)).color(if b >= in_bytes || kbps < 150.0 { p.warning } else { p.text_muted }));
                }
            }
        });
    }

    fn resolution(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let Some(s) = self.ready() else { return };
        let (w, h) = (s.info.width, s.info.height);
        let shorter = w.min(h);
        let opts: Vec<(i32, &str)> = RESOLUTIONS.iter().filter(|(r, _)| *r == 0 || *r < shorter).copied().collect();
        if opts.len() < 2 {
            ui.label(RichText::new(format!("Mantém {w}×{h} (o vídeo já é pequeno).")).font(font(12.0)).color(p.text_muted));
            return;
        }
        let mut sel = self.eff_res();
        if widgets::segmented(ui, &mut sel, &opts) {
            self.res = sel;
        }
        let (ow, oh) = vcompress::scaled_dims(w, h, sel);
        let t = if sel == 0 { format!("Mantém {w}×{h}.") } else { format!("{w}×{h} → {ow}×{oh}. Menor resolução, arquivo bem menor.") };
        ui.label(RichText::new(t).font(font(11.5)).color(p.text_muted));
    }

    fn more_options(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let r = ui
            .horizontal(|ui| {
                let caret = if self.more { icons::CARET_UP } else { icons::CARET_DOWN };
                ui.label(RichText::new(icons::SLIDERS_HORIZONTAL).font(font(16.0)).color(p.text_muted));
                ui.label(RichText::new("Mais opções").font(font_semibold(13.5)).color(p.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(caret).font(font(16.0)).color(p.text_muted));
                });
            })
            .response;
        let r = ui.interact(r.rect, ui.id().with("vcompress-more"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        if r.clicked() {
            self.more = !self.more;
        }
        if !self.more {
            return;
        }
        let src_fps = self.ready().map_or(0.0, |s| s.info.fps);
        let has_audio = self.has_audio();
        panel::field_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Formato do vídeo").font(font(12.5)).color(p.text_muted));
            widgets::segmented(ui, &mut self.codec, &[(Codec::H264, "H.264"), (Codec::H265, "H.265 (HEVC)")]);
            let t = match self.codec {
                Codec::H264 => "Toca em qualquer aparelho, navegador ou aplicativo.",
                Codec::H265 => "Cerca de 40% menor na mesma qualidade. Toca em aparelhos de 2016 em diante; alguns navegadores e o Windows sem a extensão HEVC não abrem.",
            };
            ui.label(RichText::new(t).font(font(11.5)).color(p.text_muted));

            if src_fps > 31.0 {
                ui.add_space(6.0);
                ui.label(RichText::new(format!("Quadros por segundo (original: {})", fmt_fps(src_fps))).font(font(12.5)).color(p.text_muted));
                let mut f = self.eff_fps();
                let mut opts = vec![(0, "Original"), (30, "30")];
                if src_fps > 25.0 {
                    opts.push((24, "24"));
                }
                if widgets::segmented(ui, &mut f, &opts) {
                    self.fps = f;
                }
            }

            if has_audio {
                ui.add_space(6.0);
                ui.label(RichText::new("Áudio").font(font(12.5)).color(p.text_muted));
                widgets::segmented(ui, &mut self.audio, &[(0, "Manter"), (128, "128 kbps"), (96, "96 kbps"), (-1, "Mudo")]);
                let t = match self.audio {
                    0 => "Copia o áudio sem perda quando dá; formatos pesados (PCM, FLAC...) viram AAC.",
                    -1 => "O vídeo sai mudo.",
                    _ => "AAC: menor, ainda bom para voz e música.",
                };
                ui.label(RichText::new(t).font(font(11.5)).color(p.text_muted));
            }

            ui.add_space(6.0);
            ui.label(RichText::new("Velocidade").font(font(12.5)).color(p.text_muted));
            widgets::segmented(ui, &mut self.speed, &[(0, "Rápida"), (1, "Normal"), (2, "Lenta")]);
            let t = match self.speed {
                0 => "Termina antes; o arquivo sai um pouco maior.",
                2 => "Demora bem mais; o arquivo sai um pouco menor.",
                _ => "Bom equilíbrio entre tempo e tamanho.",
            };
            ui.label(RichText::new(t).font(font(11.5)).color(p.text_muted));
        });
    }

    fn estimate_card(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let Some(s) = self.ready() else { return };
        let in_bytes = s.info.bytes;
        let sig = self.est_signature();
        egui::Frame::new().stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(14)).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Original").font(font(12.5)).color(p.text_muted));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(core::human_size(in_bytes)).font(font_semibold(13.0)).color(p.text));
                });
            });
            let (value, note, warn): (String, Option<String>, bool) = if self.by_size {
                match self.target_bytes() {
                    Some(b) if b < in_bytes => (format!("até {}", core::human_size(b)), Some(format!("{}% menor", pct_smaller(b, in_bytes))), false),
                    _ => ("—".into(), None, false),
                }
            } else {
                match &self.est {
                    Some((g, Ok(b))) if *g == sig => {
                        let pct = pct_smaller(*b, in_bytes);
                        if *b as f64 >= in_bytes as f64 * 0.95 {
                            (
                                format!("~{}", core::human_size(*b)),
                                Some("Com essas opções o vídeo quase não diminui (ou até cresce): ele já está bem comprimido. Tente uma qualidade menor, uma resolução menor ou H.265.".into()),
                                true,
                            )
                        } else {
                            (format!("~{}", core::human_size(*b)), Some(format!("cerca de {pct}% menor")), false)
                        }
                    }
                    Some((g, Err(e))) if *g == sig => ("—".into(), Some(format!("Não foi possível estimar: {e}")), true),
                    _ => {
                        let f = self.est_job.as_ref().map(|(_, j)| *j.progress.lock().unwrap()).unwrap_or(0.0);
                        (format!("estimando… {:.0}%", f * 100.0), None, false)
                    }
                }
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(if self.by_size { "Comprimido" } else { "Estimativa" }).font(font(12.5)).color(p.text_muted));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(value).font(font_semibold(13.0)).color(if warn { p.warning } else { p.primary }));
                });
            });
            if let Some(n) = note {
                ui.label(RichText::new(n).font(font(11.5)).color(if warn { p.warning } else { p.text_muted }));
            }
        });
    }

    fn output_card(&mut self, ui: &mut egui::Ui, p: &theme::Palette) -> bool {
        let mut choose = false;
        let out = self.output();
        panel::field_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
                ui.painter().text(r.center(), Align2::CENTER_CENTER, icons::FILE, font(20.0), p.text_muted);
                let w = ui.available_width() - 96.0;
                ui.vertical(|ui| {
                    ui.set_width(w);
                    let full = out.as_ref().map(|d| d.display().to_string()).unwrap_or_default();
                    let name = out.as_ref().map(|d| file_label(d)).unwrap_or_default();
                    let dir = out.as_ref().and_then(|d| d.parent()).and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    ui.add(egui::Label::new(RichText::new(name).font(font_semibold(13.0)).color(p.text)).truncate()).on_hover_text(&full);
                    ui.add(egui::Label::new(RichText::new(format!("em {dir}")).font(font(11.5)).color(p.text_muted)).truncate()).on_hover_text(&full);
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::button_sized(ui, BtnKind::Tonal, None, "Alterar", 32.0, true).clicked() {
                        choose = true;
                    }
                });
            });
            if self.ready().is_some_and(|s| s.ext == "mkv") && self.out_path.is_none() {
                ui.label(RichText::new("Sai em MKV porque o vídeo tem legendas que o MP4 não guarda.").font(font(11.5)).color(p.text_muted));
            }
        });
        choose
    }
}

fn fmt_fps(f: f64) -> String {
    let s = format!("{f:.2}");
    s.trim_end_matches('0').trim_end_matches('.').replace('.', ",")
}

/// Cartão do resultado: (abrir pasta, abrir arquivo, assistir no FiPlay).
fn result_card(ui: &mut egui::Ui, p: &theme::Palette, d: &Finished) -> (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>) {
    let (mut open_dir, mut open_file, mut watch) = (None, None, None);
    let r = &d.done;
    egui::Frame::new().fill(p.surface_low).stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(20)).inner_margin(egui::Margin::same(16)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        if d.discarded {
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::INFO).font(font(20.0)).color(p.warning));
                ui.label(RichText::new("Não compensou").font(font_semibold(17.0)).color(p.text));
            });
            ui.label(
                RichText::new(format!(
                    "O resultado ficou com {}, maior que o original ({}), então não foi salvo. O vídeo já está bem comprimido: tente uma qualidade menor, uma resolução menor ou o formato H.265.",
                    core::human_size(r.bytes),
                    core::human_size(r.in_bytes)
                ))
                .font(font(12.5))
                .color(p.text_muted),
            );
            return;
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::CHECK).font(font(20.0)).color(p.success));
            ui.label(RichText::new("Vídeo comprimido").font(font_semibold(17.0)).color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let pct = pct_smaller(r.bytes, r.in_bytes);
                let t = if pct > 0 { format!("−{pct}%") } else { format!("+{}%", -pct) };
                widgets::chip(ui, &t, p.secondary_container, p.on_secondary_container);
            });
        });
        ui.label(RichText::new(format!("{} → {}", core::human_size(r.in_bytes), core::human_size(r.bytes))).font(font_semibold(14.0)).color(p.primary));
        let mut bits = vec![format!("{}×{}", r.width, r.height)];
        if r.audio_encoded > 0 {
            bits.push("áudio em AAC".into());
        } else if r.audio_copied > 0 {
            bits.push("áudio copiado sem perda".into());
        }
        bits.push(format!("em {}", format_eta(d.secs)));
        ui.label(RichText::new(bits.join(" · ")).font(font(12.0)).color(p.text_muted));
        let full = d.path.display().to_string();
        ui.add(egui::Label::new(RichText::new(file_label(&d.path)).font(font(12.0)).color(p.text)).truncate()).on_hover_text(&full);
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::PLAY), "Assistir", 36.0, true).clicked() {
                watch = Some(d.path.clone());
            }
            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::FOLDER_OPEN), "Abrir pasta", 36.0, true).clicked() {
                open_dir = d.path.parent().map(Path::to_path_buf);
            }
            if widgets::button_sized(ui, BtnKind::Text, Some(icons::EXTERNAL_LINK), "Abrir", 36.0, true).on_hover_text("Abrir no aplicativo padrão").clicked() {
                open_file = Some(d.path.clone());
            }
        });
    });
    (open_dir, open_file, watch)
}
