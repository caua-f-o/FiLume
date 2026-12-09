//! "Dividir vídeo": painel à direita do FiMotion, no mesmo formato do Dividir
//! do FiPDF. A origem é o vídeo aberto no player; os cortes podem ser marcados
//! na reprodução (quadro a quadro), a cada N minutos, em N partes iguais, por
//! tamanho ou por capítulos. O corte é feito no núcleo C++ (FFmpeg): no modo
//! exato só os quadros perto de cada corte são recodificados.

use egui::{Align, Align2, CornerRadius, Layout, RichText, Sense, Stroke, Vec2};
use filume_core::vsplit::{self, Info, Method, Range};
use filume_core::{self as core};
use filume_ui::modules_ui::{Finished as InstallFinished, Installer};
use filume_ui::panel;
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

pub const PANEL_W: f32 = 392.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ModeSel {
    Marks,
    Every,
    Parts,
    Size,
    Chapters,
}

impl ModeSel {
    fn key(self) -> &'static str {
        match self {
            ModeSel::Marks => "marks",
            ModeSel::Every => "every",
            ModeSel::Parts => "parts",
            ModeSel::Size => "size",
            ModeSel::Chapters => "chapters",
        }
    }
    fn from_key(k: &str) -> ModeSel {
        match k {
            "every" => ModeSel::Every,
            "parts" => ModeSel::Parts,
            "size" => ModeSel::Size,
            "chapters" => ModeSel::Chapters,
            _ => ModeSel::Marks,
        }
    }
}

struct Source {
    path: PathBuf,
    name: String,
    base: String,
    info: Info,
    chapters: Vec<vsplit::Chapter>,
}

enum SrcState {
    Empty,
    Loading(PathBuf),
    Ready(Box<Source>),
    Failed(PathBuf, String),
}

enum Msg {
    Source(u64, Result<Source, String>),
    Profile(u64, Result<Option<Vec<(i64, i64)>>, String>),
    /// Marca já levada ao início do quadro exibido.
    Mark(u64, i64),
}

struct PartOut {
    name: String,
    start: i64,
    end: i64,
    bytes: u64,
    copied: i32,
    encoded: i32,
}

struct Finished {
    dir: PathBuf,
    parts: Vec<PartOut>,
    cancelled: bool,
    total: usize,
}

#[derive(Default)]
struct JobShared {
    stage: String,
    fraction: Option<f32>,
    result: Option<Result<Finished, String>>,
}

struct Job {
    shared: Arc<Mutex<JobShared>>,
    cancel: Arc<AtomicBool>,
}

struct ProfileJob {
    progress: Arc<Mutex<f64>>,
    cancel: Arc<AtomicBool>,
}

/// Pedidos do painel ao player.
pub enum Act {
    Close,
    Seek(f64),
    FrameStep(bool),
    Pause,
}

pub struct SplitPanel {
    src: SrcState,
    gen: u64,
    engine_ok: bool,
    installer: Installer,
    install_msg: Option<String>,
    mode: ModeSel,
    /// Cortes marcados (µs).
    pub marks: Vec<i64>,
    /// Marcas feitas antes de o vídeo terminar de carregar.
    pending: Vec<i64>,
    marks_text: String,
    every: String,
    every_min: bool,
    parts_n: String,
    size: String,
    keyframes: bool,
    pattern: String,
    out_dir: Option<PathBuf>,
    overwrite: bool,
    profile: Option<Result<Vec<(i64, i64)>, String>>,
    profile_job: Option<ProfileJob>,
    plan_sig: u64,
    plan: Result<Vec<Range>, String>,
    job: Option<Job>,
    result: Option<Result<Finished, String>>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

fn setting(key: &str, default: &str) -> String {
    core::settings::get(key).unwrap_or_else(|| default.to_string())
}

fn parse_num(s: &str) -> Option<f64> {
    s.trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Microssegundos a partir dos segundos do player.
pub fn us(secs: f64) -> i64 {
    (secs * 1e6).round() as i64
}

impl SplitPanel {
    pub fn new() -> SplitPanel {
        let (tx, rx) = channel();
        SplitPanel {
            src: SrcState::Empty,
            gen: 0,
            engine_ok: vsplit::available(),
            installer: Installer::default(),
            install_msg: None,
            mode: ModeSel::from_key(&setting("video.split.mode", "marks")),
            marks: Vec::new(),
            pending: Vec::new(),
            marks_text: String::new(),
            every: setting("video.split.every", "10"),
            every_min: setting("video.split.every_unit", "min") != "s",
            parts_n: setting("video.split.parts", "2"),
            size: setting("video.split.size", "500"),
            keyframes: core::settings::get_bool("video.split.keyframes", false),
            pattern: setting("video.split.pattern", vsplit::DEFAULT_PATTERN),
            out_dir: core::settings::get("video.split.dir").map(PathBuf::from).filter(|d| d.is_dir()),
            overwrite: core::settings::get_bool("video.split.overwrite", false),
            profile: None,
            profile_job: None,
            plan_sig: 0,
            plan: Err(String::new()),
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
        let _ = core::settings::set("video.split.mode", self.mode.key());
        let _ = core::settings::set("video.split.every", &self.every);
        let _ = core::settings::set("video.split.every_unit", if self.every_min { "min" } else { "s" });
        let _ = core::settings::set("video.split.parts", &self.parts_n);
        let _ = core::settings::set("video.split.size", &self.size);
        let _ = core::settings::set("video.split.pattern", &self.pattern);
        let _ = core::settings::set_bool("video.split.keyframes", self.keyframes);
        let _ = core::settings::set_bool("video.split.overwrite", self.overwrite);
        if let Some(d) = &self.out_dir {
            let _ = core::settings::set("video.split.dir", &d.display().to_string());
        }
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

    /// O vídeo do player mudou (ou foi fechado).
    pub fn set_source(&mut self, ctx: &egui::Context, path: Option<PathBuf>) {
        if self.busy() || self.source_path() == path.as_deref() {
            return;
        }
        if let Some(j) = self.profile_job.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
        self.gen += 1;
        // trocou de vídeo: as marcas eram do anterior
        if self.source_path().is_some() {
            self.marks.clear();
            self.pending.clear();
        }
        self.profile = None;
        self.plan_sig = 0;
        self.result = None;
        let Some(path) = path else {
            self.src = SrcState::Empty;
            return;
        };
        if !self.engine_ok {
            self.src = SrcState::Loading(path);
            return;
        }
        self.src = SrcState::Loading(path.clone());
        let (tx, gen, ctx) = (self.tx.clone(), self.gen, ctx.clone());
        std::thread::spawn(move || {
            let r = vsplit::probe(&path).map(|info| {
                let chapters = if info.chapters > 0 { vsplit::chapters(&path).unwrap_or_default() } else { Vec::new() };
                let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let base = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| name.clone());
                Source { path: path.clone(), name, base, info, chapters }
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

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Source(g, r) if g == self.gen => {
                    let path = self.source_path().map(Path::to_path_buf).unwrap_or_default();
                    self.src = match r {
                        Ok(s) => {
                            if self.mode == ModeSel::Chapters && s.chapters.is_empty() {
                                self.mode = ModeSel::Marks;
                            }
                            SrcState::Ready(Box::new(s))
                        }
                        Err(e) => SrcState::Failed(path, e),
                    };
                    for t in std::mem::take(&mut self.pending) {
                        self.mark(ctx, t);
                    }
                }
                Msg::Mark(g, t) if g == self.gen => {
                    self.add_mark(t);
                }
                Msg::Profile(g, r) if g == self.gen => {
                    self.profile_job = None;
                    self.profile = match r {
                        Ok(Some(v)) => Some(Ok(v)),
                        Ok(None) => None,
                        Err(e) => Some(Err(e)),
                    };
                }
                _ => {}
            }
        }
    }

    /// Marca um corte no instante `t` (µs) da reprodução: o quadro exibido
    /// nesse instante passa a abrir a parte seguinte.
    pub fn mark(&mut self, ctx: &egui::Context, t: i64) {
        self.mode = ModeSel::Marks;
        let Some(s) = self.ready() else {
            self.pending.push(t);
            return;
        };
        if !s.info.has_video {
            self.add_mark(t);
            return;
        }
        let (path, tx, gen, ctx) = (s.path.clone(), self.tx.clone(), self.gen, ctx.clone());
        std::thread::spawn(move || {
            let f = vsplit::frame_at(&path, t).unwrap_or(t);
            let _ = tx.send(Msg::Mark(gen, f));
            ctx.request_repaint();
        });
    }

    /// Marca um corte (µs), sem repetir um já marcado no mesmo quadro.
    pub fn add_mark(&mut self, t: i64) -> bool {
        let dur = self.ready().map_or(0, |s| s.info.duration);
        if t <= 0 || (dur > 0 && t >= dur) {
            return false;
        }
        if self.marks.iter().any(|&m| (m - t).abs() < 1000) {
            return false;
        }
        self.marks.push(t);
        self.marks.sort_unstable();
        self.mode = ModeSel::Marks;
        true
    }

    fn mode(&self) -> Result<vsplit::Mode, String> {
        Ok(match self.mode {
            ModeSel::Marks => vsplit::Mode::At(self.marks.clone()),
            ModeSel::Every => {
                let v = parse_num(&self.every).ok_or("Informe um intervalo (ex.: 10)")?;
                vsplit::Mode::Every((v * if self.every_min { 60e6 } else { 1e6 }).round() as i64)
            }
            ModeSel::Parts => vsplit::Mode::Parts(self.parts_n.trim().parse::<u32>().map_err(|_| "Informe o número de partes".to_string())?),
            ModeSel::Size => {
                let mb = parse_num(&self.size).ok_or("Informe o tamanho em MB")?;
                let profile = match &self.profile {
                    Some(Ok(p)) => p.clone(),
                    Some(Err(e)) => return Err(e.clone()),
                    None => return Err("Medindo o vídeo…".into()),
                };
                vsplit::Mode::Size { bytes: (mb * 1024.0 * 1024.0).max(0.0) as u64, profile }
            }
            ModeSel::Chapters => vsplit::Mode::Chapters(self.ready().map(|s| s.chapters.clone()).unwrap_or_default()),
        })
    }

    fn signature(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.gen, self.mode as u8, &self.marks, &self.every, self.every_min, &self.parts_n, &self.size).hash(&mut h);
        self.profile.as_ref().map(|p| p.as_ref().map(|v| v.len()).unwrap_or(0)).hash(&mut h);
        self.ready().map(|s| s.info.duration).hash(&mut h);
        h.finish()
    }

    fn refresh_plan(&mut self) {
        let sig = self.signature();
        if sig == self.plan_sig {
            return;
        }
        self.plan_sig = sig;
        self.plan = match self.ready() {
            None => Err(String::new()),
            Some(s) => {
                let d = s.info.duration;
                self.mode().and_then(|m| vsplit::plan(d, &m))
            }
        };
    }

    /// Tempos (s) dos cortes previstos, para desenhar na barra de tempo.
    pub fn cut_times(&mut self) -> Vec<f64> {
        self.refresh_plan();
        match &self.plan {
            Ok(r) => r.iter().skip(1).map(|r| r.start as f64 / 1e6).collect(),
            Err(_) => self.marks.iter().map(|&m| m as f64 / 1e6).collect(),
        }
    }

    fn start_profile(&mut self, ctx: &egui::Context) {
        if self.profile.is_some() || self.profile_job.is_some() {
            return;
        }
        let Some(path) = self.ready().map(|s| s.path.clone()) else { return };
        let job = ProfileJob { progress: Arc::new(Mutex::new(0.0)), cancel: Arc::new(AtomicBool::new(false)) };
        let (progress, cancel) = (job.progress.clone(), job.cancel.clone());
        let (tx, gen, ctx) = (self.tx.clone(), self.gen, ctx.clone());
        std::thread::spawn(move || {
            let r = vsplit::profile(&path, |f| {
                *progress.lock().unwrap() = f;
                ctx.request_repaint();
                !cancel.load(Ordering::Relaxed)
            });
            let _ = tx.send(Msg::Profile(gen, r));
            ctx.request_repaint();
        });
        self.profile_job = Some(job);
    }

    fn file_names(&self, ranges: &[Range], ext: &str, stamp: &str) -> Vec<String> {
        let Some(s) = self.ready() else { return Vec::new() };
        let n = ranges.len();
        ranges
            .iter()
            .enumerate()
            .map(|(i, r)| vsplit::name(&self.pattern, &s.base, i + 1, n, r.start, r.end_or(s.info.duration), r.chapter.as_deref(), ext, stamp))
            .collect()
    }

    fn start(&mut self, ctx: &egui::Context) -> Result<(), String> {
        let Some(s) = self.ready() else { return Err("Abra um vídeo para dividir.".into()) };
        let ranges = self.plan.clone().map_err(|e| if e.is_empty() { "Escolha como dividir.".to_string() } else { e })?;
        if ranges.len() < 2 {
            return Err("Com esses cortes sairia uma parte só.".into());
        }
        let dir = self.out_dir.clone().or_else(|| s.path.parent().map(Path::to_path_buf)).ok_or("Escolha a pasta de destino.")?;
        let (path, info, keyframes, overwrite) = (s.path.clone(), s.info.clone(), self.keyframes, self.overwrite);
        let (pattern, base) = (self.pattern.clone(), s.base.clone());
        // no modo tamanho, o limite é conferido parte a parte
        let limit = match (self.mode, self.mode()) {
            (ModeSel::Size, Ok(vsplit::Mode::Size { bytes, .. })) => Some(bytes),
            _ => None,
        };
        self.save_settings();
        self.result = None;
        let shared = Arc::new(Mutex::new(JobShared { stage: "Preparando…".into(), ..Default::default() }));
        let cancel = Arc::new(AtomicBool::new(false));
        let (sh, cn, ctx) = (shared.clone(), cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = match limit {
                Some(l) => run_sized(&path, &info, ranges, l, &dir, keyframes, overwrite, &pattern, &base, &sh, &cn, &ctx),
                None => run_job(&path, &info, ranges, &dir, keyframes, overwrite, &pattern, &base, &sh, &cn, &ctx),
            };
            sh.lock().unwrap().result = Some(r);
            ctx.request_repaint();
        });
        self.job = Some(Job { shared, cancel });
        Ok(())
    }

    fn poll_job(&mut self) {
        let done = self.job.as_ref().is_some_and(|j| j.shared.lock().unwrap().result.is_some());
        if done {
            let j = self.job.take().unwrap();
            self.result = j.shared.lock().unwrap().result.take();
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
            self.engine_ok = vsplit::available();
            if self.engine_ok {
                self.reload(ctx);
            }
        }
        self.installer.show(ctx);
    }

    // ------------------------------------------------------------ interface

    /// Desenha o painel. `pos` = posição do player (s).
    pub fn ui(&mut self, ui: &mut egui::Ui, pos: f64) -> Vec<Act> {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        self.receive(&ctx);
        self.poll_job();
        if self.mode == ModeSel::Size && self.ready().is_some() {
            self.start_profile(&ctx);
        }
        self.refresh_plan();
        let busy = self.busy();
        let mut acts = Vec::new();
        let mut run = false;
        let mut choose_dir = false;
        let mut open_dir: Option<PathBuf> = None;
        let mut open_file: Option<PathBuf> = None;

        panel::frame(&p).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if panel::header(ui, &p, icons::SCISSORS, "Dividir vídeo", "Corte o vídeo em vários arquivos") {
                acts.push(Act::Close);
            }
            ui.add_space(10.0);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                ui.spacing_mut().item_spacing.y = 6.0;

                if !self.engine_ok {
                    self.engine_card(ui, &p);
                    return;
                }

                // ---------------------------------------------------- origem
                widgets::section_label(ui, "Vídeo de origem");
                self.source_card(ui, &p);
                if self.ready().is_none() {
                    return;
                }

                // ---------------------------------------------------- modo
                ui.add_space(10.0);
                widgets::section_label(ui, "Como dividir");
                ui.add_space(2.0);
                let has_ch = self.ready().is_some_and(|s| !s.chapters.is_empty());
                ui.add_enabled_ui(!busy, |ui| {
                    let modes: [(ModeSel, &str, &str, &str); 5] = [
                        (ModeSel::Marks, icons::FLAG_PLUS, "Nos pontos marcados", "Marque os cortes enquanto assiste, quadro a quadro"),
                        (ModeSel::Every, icons::CLOCK, "A cada intervalo", "Partes com a mesma duração (a última pode ser menor)"),
                        (ModeSel::Parts, icons::LAYOUT_COLUMNS, "Em partes iguais", "Divide a duração total pelo número de partes"),
                        (ModeSel::Size, icons::WEIGHT, "Por tamanho", "Arquivos que não passam do tamanho informado"),
                        (ModeSel::Chapters, icons::BOOKMARKS, "Por capítulos", "Um arquivo por capítulo do vídeo"),
                    ];
                    for (m, icon, name, desc) in modes {
                        let badge = (m == ModeSel::Chapters && !has_ch).then_some("Sem capítulos");
                        if panel::option_card(ui, &p, icon, name, desc, self.mode == m, badge).clicked() && (m != ModeSel::Chapters || has_ch) {
                            self.mode = m;
                        }
                        if self.mode == m {
                            self.mode_controls(ui, &p, pos, &mut acts);
                        }
                    }
                });

                // ---------------------------------------------------- precisão
                ui.add_space(10.0);
                widgets::section_label(ui, "Precisão do corte");
                ui.add_enabled_ui(!busy, |ui| self.precision(ui, &p));

                // ---------------------------------------------------- prévia
                ui.add_space(6.0);
                self.preview(ui, &p);

                // ---------------------------------------------------- nomes
                ui.add_space(10.0);
                widgets::section_label(ui, "Nomes dos arquivos");
                ui.add_enabled_ui(!busy, |ui| self.names_card(ui, &p));

                // ---------------------------------------------------- saída
                ui.add_space(10.0);
                widgets::section_label(ui, "Saída");
                ui.add_enabled_ui(!busy, |ui| {
                    if self.output_card(ui, &p) {
                        choose_dir = true;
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
                    ui.add_space(4.0);
                    let cancelling = job.cancel.load(Ordering::Relaxed);
                    if widgets::button_sized(ui, BtnKind::Text, Some(icons::X), if cancelling { "Cancelando…" } else { "Cancelar" }, 34.0, !cancelling).clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                } else {
                    let n = self.plan.as_ref().map(|v| v.len()).unwrap_or(0);
                    let can = n >= 2;
                    let label = if self.result.as_ref().is_some_and(|r| r.is_ok()) { "Dividir novamente" } else { "Dividir" };
                    let w = ui.available_width();
                    ui.allocate_ui_with_layout(Vec2::new(w, 44.0), Layout::top_down(Align::Center), |ui| {
                        if widgets::button_sized(ui, BtnKind::Filled, Some(icons::SCISSORS), label, 44.0, can).clicked() {
                            run = true;
                        }
                    });
                    let hint = match &self.plan {
                        Err(e) if !e.is_empty() => Some(e.clone()),
                        Ok(v) if v.len() < 2 => Some("Com esses cortes sairia uma parte só.".to_string()),
                        _ => None,
                    };
                    if let Some(h) = hint {
                        ui.vertical_centered(|ui| ui.label(RichText::new(h).font(font(12.0)).color(p.text_muted)));
                    }
                }

                match &self.result {
                    Some(Ok(d)) => {
                        ui.add_space(12.0);
                        let (a, b) = result_card(ui, &p, d);
                        open_dir = a;
                        open_file = b;
                    }
                    Some(Err(e)) => {
                        ui.add_space(12.0);
                        panel::error_card(ui, &p, "Não foi possível dividir", e);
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
        if choose_dir {
            let start = self.out_dir.clone().or_else(|| self.ready().and_then(|s| s.path.parent().map(Path::to_path_buf)));
            let mut d = rfd::FileDialog::new().set_title("Pasta onde salvar as partes");
            if let Some(dir) = start.filter(|d| d.is_dir()) {
                d = d.set_directory(dir);
            }
            if let Some(dir) = d.pick_folder() {
                self.out_dir = Some(dir);
            }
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

    fn engine_card(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        widgets::tonal_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::DOWNLOAD_SIMPLE).font(font(22.0)).color(p.primary));
                ui.vertical(|ui| {
                    ui.label(RichText::new("Motor de edição de vídeo").font(font_semibold(14.5)).color(p.text));
                    ui.label(
                        RichText::new("O Dividir usa o FFmpeg, baixado uma vez e guardado na pasta do FiLume. Depois funciona sem internet.")
                            .font(font(12.5))
                            .color(p.text_muted),
                    );
                });
            });
            ui.add_space(8.0);
            let label = if self.installer.fetching() { "Buscando…" } else { "Baixar o motor" };
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::DOWNLOAD_SIMPLE), label, 38.0, !self.installer.busy()).clicked() {
                let ctx = ui.ctx().clone();
                self.install_msg = None;
                self.installer.request_module(&ctx, vsplit::ENGINE_MODULE, "Motor de edição de vídeo");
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
                        SrcState::Empty => ("Nenhum vídeo aberto".to_string(), "Abra um vídeo no player para dividir.".to_string(), false),
                        SrcState::Loading(path) => (file_label(path), "Lendo o vídeo…".to_string(), false),
                        SrcState::Failed(path, e) => (file_label(path), e.clone(), true),
                        SrcState::Ready(s) => {
                            let i = &s.info;
                            let mut bits = vec![vsplit::format_duration(i.duration)];
                            if i.has_video && i.width > 0 {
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

    fn mode_controls(&mut self, ui: &mut egui::Ui, p: &theme::Palette, pos: f64, acts: &mut Vec<Act>) {
        let dur = self.ready().map_or(0, |s| s.info.duration);
        panel::field_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            match self.mode {
                ModeSel::Marks => {
                    // posição atual, quadro a quadro
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if widgets::icon_button_sized(ui, icons::CARET_LEFT, "Quadro anterior ( , )", 32.0, None).clicked() {
                            acts.push(Act::FrameStep(false));
                        }
                        ui.label(RichText::new(vsplit::format_time(us(pos))).font(font_semibold(15.0)).color(p.text));
                        if widgets::icon_button_sized(ui, icons::CARET_RIGHT, "Próximo quadro ( . )", 32.0, None).clicked() {
                            acts.push(Act::FrameStep(true));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::FLAG_PLUS), "Marcar (X)", 34.0, true).clicked() {
                                acts.push(Act::Pause);
                                let ctx = ui.ctx().clone();
                                self.mark(&ctx, us(pos));
                            }
                        });
                    });
                    ui.label(RichText::new("O quadro na tela quando você marca é o primeiro da parte seguinte.").font(font(11.5)).color(p.text_muted));
                    if !self.marks.is_empty() {
                        ui.add_space(4.0);
                        let mut remove = None;
                        for (i, &m) in self.marks.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("{}", i + 1)).font(font(12.0)).color(p.text_muted));
                                let r = ui.add(egui::Label::new(RichText::new(vsplit::format_time(m)).font(font(13.5)).color(p.primary)).sense(Sense::click()));
                                if r.on_hover_text("Ir para este ponto").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                    acts.push(Act::Seek(m as f64 / 1e6));
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if widgets::icon_button_sized(ui, icons::TRASH, "Remover", 28.0, Some(p.text_muted)).clicked() {
                                        remove = Some(i);
                                    }
                                });
                            });
                        }
                        if let Some(i) = remove {
                            self.marks.remove(i);
                        }
                        if widgets::button_sized(ui, BtnKind::Text, Some(icons::BROOM), "Limpar as marcas", 30.0, true).clicked() {
                            self.marks.clear();
                        }
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new("Ou digite os tempos (ex.: 1:30; 12:05,5; 1:02:00)").font(font(12.0)).color(p.text_muted));
                    ui.horizontal(|ui| {
                        let w = ui.available_width() - 96.0;
                        let r = panel::field(ui, p, &mut self.marks_text, "vsplit-times", "h:mm:ss", w);
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if (widgets::button_sized(ui, BtnKind::Tonal, Some(icons::PLUS), "Incluir", 34.0, !self.marks_text.trim().is_empty()).clicked() || enter)
                            && !self.marks_text.trim().is_empty()
                        {
                            match vsplit::parse_times(&self.marks_text) {
                                Ok(v) => {
                                    let mut out = Vec::new();
                                    for t in v {
                                        if !self.add_mark(t) {
                                            out.push(vsplit::format_time(t));
                                        }
                                    }
                                    self.marks_text = if out.is_empty() { String::new() } else { out.join("; ") };
                                }
                                Err(_) => {} // o erro aparece abaixo do campo
                            }
                        }
                    });
                    if !self.marks_text.is_empty() {
                        if let Err(e) = vsplit::parse_times(&self.marks_text) {
                            ui.label(RichText::new(e).font(font(11.5)).color(p.danger));
                        } else if dur > 0 && vsplit::parse_times(&self.marks_text).is_ok_and(|v| v.iter().any(|&t| t <= 0 || t >= dur)) {
                            ui.label(RichText::new(format!("Tempos fora do vídeo ({}) são ignorados.", vsplit::format_time(dur))).font(font(11.5)).color(p.text_muted));
                        }
                    }
                }
                ModeSel::Every => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Uma parte a cada").font(font(13.0)).color(p.text));
                        panel::field(ui, p, &mut self.every, "vsplit-every", "", 64.0);
                        widgets::segmented(ui, &mut self.every_min, &[(true, "min"), (false, "s")]);
                    });
                }
                ModeSel::Parts => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Dividir em").font(font(13.0)).color(p.text));
                        panel::field(ui, p, &mut self.parts_n, "vsplit-parts", "", 56.0);
                        ui.label(RichText::new("partes").font(font(13.0)).color(p.text));
                    });
                }
                ModeSel::Size => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("No máximo").font(font(13.0)).color(p.text));
                        panel::field(ui, p, &mut self.size, "vsplit-size", "", 80.0);
                        ui.label(RichText::new("MB por arquivo").font(font(13.0)).color(p.text));
                    });
                    if let Some(j) = &self.profile_job {
                        let f = *j.progress.lock().unwrap();
                        ui.label(RichText::new(format!("Medindo o vídeo… {:.0}%", f * 100.0)).font(font(11.5)).color(p.text_muted));
                    } else {
                        ui.label(
                            RichText::new("Cada parte é conferida ao ser gravada; se passar do limite, é refeita com o corte um pouco antes.")
                                .font(font(11.5))
                                .color(p.text_muted),
                        );
                    }
                }
                ModeSel::Chapters => {
                    let ch = self.ready().map(|s| s.chapters.clone()).unwrap_or_default();
                    if ch.is_empty() {
                        ui.label(RichText::new("Este vídeo não tem capítulos.").font(font(12.0)).color(p.text_muted));
                    } else {
                        ui.label(RichText::new(format!("{} capítulo(s): cada um vira um arquivo.", ch.len())).font(font(12.0)).color(p.text_muted));
                    }
                }
            }
        });
    }

    fn precision(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let Some(info) = self.ready().map(|s| s.info.clone()) else { return };
        let exact_desc = match info.method {
            Method::Smart => "Corta no quadro escolhido. Só os quadros entre cada corte e o quadro-chave vizinho são recodificados (em alta qualidade); o resto é copiado sem perda.".to_string(),
            Method::Intra => "Corta no quadro escolhido, copiando sem perda (todos os quadros deste vídeo são independentes).".to_string(),
            Method::Full => format!(
                "Corta no quadro escolhido. O formato {} não permite copiar trechos, então cada parte é recodificada em H.264 (.{}). Demora mais.",
                info.vcodec.to_uppercase(),
                info.ext_exact
            ),
            Method::Audio => "Arquivo sem vídeo: o áudio é copiado e o corte fica a poucos milissegundos do ponto pedido.".to_string(),
        };
        let ki = if info.key_interval > 0.0 { format!(" (a cada ~{} s neste vídeo)", format!("{:.1}", info.key_interval).replace('.', ",").trim_end_matches(",0")) } else { String::new() };
        let fast_desc = format!(
            "Só copia, sem recodificar. Os cortes vão para o quadro-chave mais próximo{ki}; em vídeos com GOP aberto, até 4 quadros junto a cada corte podem ficar de fora."
        );
        if panel::option_card(ui, p, icons::TARGET, "Exato", &exact_desc, !self.keyframes, Some("Recomendado")).clicked() {
            self.keyframes = false;
        }
        if info.has_video && info.method != Method::Intra {
            if panel::option_card(ui, p, icons::BOLT, "Rápido, sem recodificar", &fast_desc, self.keyframes, None).clicked() {
                self.keyframes = true;
            }
        } else {
            self.keyframes = false;
        }
    }

    fn preview(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let Some(s) = self.ready() else { return };
        let Ok(ranges) = &self.plan else { return };
        if ranges.len() < 2 {
            return;
        }
        let ext = s.info.ext(self.keyframes).to_string();
        let dur = s.info.duration;
        let names = self.file_names(ranges, &ext, "AAAAMMDD_HHMMSS");
        egui::Frame::new().stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(14)).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let n = ranges.len();
            let about = if self.mode == ModeSel::Size { "cerca de " } else { "" };
            ui.label(RichText::new(format!("Vai gerar {about}{n} arquivo{}", if n == 1 { "" } else { "s" })).font(font_semibold(13.0)).color(p.text));
            if self.keyframes {
                ui.label(RichText::new("Tempos antes de ajustar aos quadros-chave.").font(font(11.5)).color(p.text_muted));
            }
            let show: Vec<usize> = if n > 6 { vec![0, 1, 2, 3, n - 1] } else { (0..n).collect() };
            for (k, &i) in show.iter().enumerate() {
                if n > 6 && k == 4 {
                    ui.label(RichText::new(format!("…  e mais {}", n - 5)).font(font(11.5)).color(p.text_muted));
                }
                let r = &ranges[i];
                part_line(ui, p, &names[i], r.start, r.end_or(dur), None);
            }
        });
    }

    fn names_card(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let chapters = self.mode == ModeSel::Chapters;
        panel::field_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Modelo do nome").font(font(12.5)).color(p.text_muted));
            panel::field(ui, p, &mut self.pattern, "vsplit-pattern", vsplit::DEFAULT_PATTERN, f32::INFINITY);
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                for (label, token, tip) in vsplit::VARS {
                    if token == "[CHAPTER]" && !chapters {
                        continue;
                    }
                    if panel::chip_button(ui, p, label).on_hover_text(format!("{token}\n{tip}")).clicked() {
                        self.pattern.push_str(token);
                    }
                }
            });
            let example = match (self.ready(), &self.plan) {
                (Some(s), Ok(r)) if !r.is_empty() => self.file_names(&r[..1], s.info.ext(self.keyframes), "AAAAMMDD_HHMMSS").remove(0),
                _ => String::new(),
            };
            if !example.is_empty() {
                ui.label(RichText::new(format!("Exemplo: {example}")).font(font(11.5)).color(p.text_muted));
            }
        });
    }

    fn output_card(&mut self, ui: &mut egui::Ui, p: &theme::Palette) -> bool {
        let mut choose = false;
        let default = self.ready().and_then(|s| s.path.parent().map(Path::to_path_buf));
        panel::field_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let dir = self.out_dir.clone().or(default);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
                ui.painter().text(r.center(), Align2::CENTER_CENTER, icons::FOLDER, font(20.0), p.text_muted);
                let w = ui.available_width() - 96.0;
                ui.vertical(|ui| {
                    ui.set_width(w);
                    ui.label(RichText::new("Salvar na pasta").font(font(11.5)).color(p.text_muted));
                    let shown = dir.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| "Escolha uma pasta".into());
                    let name = dir.as_ref().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| shown.clone());
                    ui.add(egui::Label::new(RichText::new(name).font(font_semibold(13.0)).color(p.text)).truncate()).on_hover_text(shown);
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::button_sized(ui, BtnKind::Tonal, None, "Alterar", 32.0, true).clicked() {
                        choose = true;
                    }
                });
            });
            ui.add_space(4.0);
            panel::toggle_row(ui, p, &mut self.overwrite, "Substituir arquivos existentes", "Desligado: a divisão para se algum nome já existir na pasta");
        });
        choose
    }
}

fn file_label(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

#[allow(clippy::too_many_arguments)]
fn run_job(
    path: &Path,
    info: &Info,
    mut ranges: Vec<Range>,
    dir: &Path,
    keyframes: bool,
    overwrite: bool,
    pattern: &str,
    base: &str,
    sh: &Mutex<JobShared>,
    cancel: &AtomicBool,
    ctx: &egui::Context,
) -> Result<Finished, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Não foi possível usar a pasta de destino: {e}"))?;
    let dur = info.duration;
    if keyframes && info.has_video {
        sh.lock().unwrap().stage = "Procurando os quadros-chave…".into();
        ctx.request_repaint();
        ranges = vsplit::snap_ranges(path, dur, &ranges)?;
        if ranges.len() < 2 {
            return Err("Ajustados aos quadros-chave, os cortes caem no mesmo ponto. Use o modo Exato ou afaste os cortes.".into());
        }
    }
    let n = ranges.len();
    let ext = info.ext(keyframes);
    let stamp = vsplit::timestamp_now();
    let parts: Vec<vsplit::Part> = ranges
        .iter()
        .enumerate()
        .map(|(i, r)| vsplit::Part { start: r.start, end: r.end, name: vsplit::name(pattern, base, i + 1, n, r.start, r.end_or(dur), r.chapter.as_deref(), ext, &stamp) })
        .collect();
    // nomes repetidos (ex.: capítulos com o mesmo título) ganham o número
    let mut seen = std::collections::HashSet::new();
    if parts.iter().any(|p| !seen.insert(p.name.to_lowercase())) {
        return Err("Dois arquivos teriam o mesmo nome. Inclua o Nº da parte no modelo do nome.".into());
    }
    // progresso ponderado pela duração de cada parte
    let lens: Vec<f64> = ranges.iter().map(|r| (r.end_or(dur) - r.start).max(1) as f64).collect();
    let total: f64 = lens.iter().sum();
    let before: Vec<f64> = lens.iter().scan(0.0, |acc, l| {
        let b = *acc;
        *acc += l;
        Some(b)
    }).collect();
    let mut last = std::time::Instant::now();
    let outcome = vsplit::run(path, dir, &parts, keyframes, overwrite, |part, f| {
        if last.elapsed().as_millis() > 80 {
            last = std::time::Instant::now();
            let i = part.min(n - 1);
            let mut s = sh.lock().unwrap();
            s.stage = format!("Parte {} de {n}", i + 1);
            s.fraction = Some(((before[i] + f.clamp(0.0, 1.0) * lens[i]) / total) as f32);
            ctx.request_repaint();
        }
        !cancel.load(Ordering::Relaxed)
    })?;
    let (done, cancelled) = match outcome {
        vsplit::Outcome::Done(d) => (d, false),
        vsplit::Outcome::Cancelled(d) => (d, true),
    };
    let parts = done
        .iter()
        .zip(parts.iter().zip(&ranges))
        .map(|(d, (p, r))| PartOut { name: p.name.clone(), start: r.start, end: r.end_or(dur), bytes: d.bytes, copied: d.frames_copied, encoded: d.frames_encoded })
        .collect();
    Ok(Finished { dir: dir.to_path_buf(), parts, cancelled, total: n })
}

/// Modo "no máximo X MB": gera uma parte por vez e, se ela passar do limite
/// (as bordas recodificadas e o cabeçalho pesam mais em partes pequenas),
/// refaz a mesma parte com o corte mais cedo. As partes vão para uma pasta
/// temporária e só recebem o nome final no fim, quando o total já é conhecido.
#[allow(clippy::too_many_arguments)]
fn run_sized(
    path: &Path,
    info: &Info,
    ranges: Vec<Range>,
    limit: u64,
    dir: &Path,
    keyframes: bool,
    overwrite: bool,
    pattern: &str,
    base: &str,
    sh: &Mutex<JobShared>,
    cancel: &AtomicBool,
    ctx: &egui::Context,
) -> Result<Finished, String> {
    let dur = info.duration;
    if dur <= 0 {
        return run_job(path, info, ranges, dir, keyframes, overwrite, pattern, base, sh, cancel, ctx);
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("Não foi possível usar a pasta de destino: {e}"))?;
    let ext = info.ext(keyframes).to_string();
    let stamp = vsplit::timestamp_now();
    let tmp = dir.join(format!(".filume-dividir-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("Não foi possível usar a pasta de destino: {e}"))?;
    let cleanup = |tmp: &Path| {
        let _ = std::fs::remove_dir_all(tmp);
    };
    // comprimento sugerido pelo plano para cada parte
    let mut guess: Vec<i64> = ranges.iter().map(|r| r.end_or(dur) - r.start).collect();
    let mut made: Vec<(i64, i64, vsplit::Done)> = Vec::new();
    let mut start = 0i64;
    let mut cancelled = false;
    let mut last = std::time::Instant::now();
    'parts: while start < dur - vsplit::MIN_PART {
        let k = made.len();
        let mut len = guess.get(k).copied().unwrap_or_else(|| guess.last().copied().unwrap_or(dur)).max(1_000_000);
        let mut attempt = 0;
        loop {
            attempt += 1;
            let mut end = (start + len).min(dur);
            if dur - end < vsplit::MIN_PART {
                end = dur;
            }
            if keyframes && end < dur {
                end = vsplit::snap(path, &[end]).map_err(|e| e.to_string())?.first().copied().unwrap_or(end);
                if end <= start + vsplit::MIN_PART {
                    // nenhum quadro-chave antes: não há como encolher sem recodificar
                    end = vsplit::snap(path, &[start + len * 2]).map_err(|e| e.to_string())?.first().copied().unwrap_or(dur);
                    attempt = 99;
                }
            }
            let name = format!("parte-{}.{}", k + 1, ext);
            let part = vsplit::Part { start, end: if end >= dur { None } else { Some(end) }, name: name.clone() };
            let outcome = vsplit::run(path, &tmp, &[part], keyframes, true, |_, f| {
                if last.elapsed().as_millis() > 80 {
                    last = std::time::Instant::now();
                    let mut s = sh.lock().unwrap();
                    s.stage = if attempt > 1 { format!("Parte {}, ajustando o tamanho…", k + 1) } else { format!("Parte {}", k + 1) };
                    s.fraction = Some(((start as f64 + f.clamp(0.0, 1.0) * (end - start) as f64) / dur as f64) as f32);
                    ctx.request_repaint();
                }
                !cancel.load(Ordering::Relaxed)
            });
            let outcome = match outcome {
                Ok(o) => o,
                Err(e) => {
                    cleanup(&tmp);
                    return Err(e.to_string());
                }
            };
            let done = match outcome {
                vsplit::Outcome::Done(mut d) if !d.is_empty() => d.remove(0),
                _ => {
                    cancelled = true;
                    break 'parts;
                }
            };
            if done.bytes <= limit || attempt >= 6 || end - start <= 1_000_000 {
                made.push((start, end, done));
                // a próxima parte parte do mesmo ritmo desta
                if guess.len() > k + 1 && len < guess[k] {
                    guess[k + 1] = guess[k + 1].min(len);
                }
                start = end;
                continue 'parts;
            }
            // encolhe proporcionalmente, com 3% de folga
            let f = (limit as f64 * 0.97 / done.bytes as f64).min(0.97);
            len = (((end - start) as f64 * f) as i64).max(1_000_000);
        }
    }
    let n = made.len();
    if n == 0 {
        cleanup(&tmp);
        return Ok(Finished { dir: dir.to_path_buf(), parts: Vec::new(), cancelled: true, total: ranges.len() });
    }
    let total = if cancelled { n.max(ranges.len()) } else { n };
    let names: Vec<String> = made
        .iter()
        .enumerate()
        .map(|(i, (s, e, _))| vsplit::name(pattern, base, i + 1, total, *s, *e, None, &ext, &stamp))
        .collect();
    let mut seen = std::collections::HashSet::new();
    if names.iter().any(|x| !seen.insert(x.to_lowercase())) {
        cleanup(&tmp);
        return Err("Dois arquivos teriam o mesmo nome. Inclua o Nº da parte no modelo do nome.".into());
    }
    if !overwrite {
        if let Some(x) = names.iter().find(|x| dir.join(x).exists()) {
            cleanup(&tmp);
            return Err(format!("Já existe \"{x}\" na pasta. Ligue \"Substituir arquivos existentes\" ou mude o modelo do nome."));
        }
    }
    for (i, x) in names.iter().enumerate() {
        let from = tmp.join(format!("parte-{}.{}", i + 1, ext));
        let to = dir.join(x);
        if overwrite {
            let _ = std::fs::remove_file(&to);
        }
        if let Err(e) = std::fs::rename(&from, &to) {
            cleanup(&tmp);
            return Err(format!("Não foi possível gravar \"{x}\": {e}"));
        }
    }
    cleanup(&tmp);
    let parts = made
        .into_iter()
        .zip(names)
        .map(|((s, e, d), name)| PartOut { name, start: s, end: e, bytes: d.bytes, copied: d.frames_copied, encoded: d.frames_encoded })
        .collect();
    Ok(Finished { dir: dir.to_path_buf(), parts, cancelled, total })
}

/// Linha de uma parte: nome · início–fim [· tamanho · conferir]. Devolve true em "conferir".
fn part_line(ui: &mut egui::Ui, p: &theme::Palette, name: &str, start: i64, end: i64, size: Option<u64>) -> bool {
    let full = ui.available_width();
    let h = if size.is_some() { 40.0 } else { 34.0 };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(full, h), Sense::hover());
    let right = if size.is_some() { 96.0 } else { 0.0 };
    let text_rect = egui::Rect::from_min_max(rect.min, egui::pos2(rect.right() - right, rect.bottom()));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(text_rect).layout(Layout::top_down(Align::Min)));
    child.spacing_mut().item_spacing.y = 0.0;
    child.add(egui::Label::new(RichText::new(name).font(font(12.5)).color(p.text)).truncate()).on_hover_text(name);
    child.label(
        RichText::new(format!("{} – {}  ·  {}", vsplit::format_time(start), vsplit::format_time(end), vsplit::format_duration(end - start)))
            .font(font(11.5))
            .color(p.text_muted),
    );
    let mut clicked = false;
    if let Some(b) = size {
        let br = egui::Rect::from_center_size(egui::pos2(rect.right() - 13.0, rect.center().y), Vec2::splat(26.0));
        let mut c = ui.new_child(egui::UiBuilder::new().max_rect(br));
        clicked = widgets::icon_button_sized(&mut c, icons::EYE, "Assistir", 26.0, Some(p.text_muted)).clicked();
        ui.painter().text(egui::pos2(rect.right() - 32.0, rect.center().y), Align2::RIGHT_CENTER, core::human_size(b), font(11.5), p.text_muted);
    }
    clicked
}

/// Cartão do resultado: (abrir pasta, abrir arquivo).
fn result_card(ui: &mut egui::Ui, p: &theme::Palette, d: &Finished) -> (Option<PathBuf>, Option<PathBuf>) {
    let (mut open_dir, mut open_file) = (None, None);
    egui::Frame::new().fill(p.surface_low).stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(20)).inner_margin(egui::Margin::same(16)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let n = d.parts.len();
        let total: u64 = d.parts.iter().map(|x| x.bytes).sum();
        ui.horizontal(|ui| {
            let (icon, color) = if d.cancelled { (icons::INFO, p.warning) } else { (icons::CHECK, p.success) };
            ui.label(RichText::new(icon).font(font(20.0)).color(color));
            let title = if d.cancelled {
                format!("Cancelado: {n} de {} pronta{}", d.total, if n == 1 { "" } else { "s" })
            } else {
                format!("{n} arquivo{} criado{}", if n == 1 { "" } else { "s" }, if n == 1 { "" } else { "s" })
            };
            ui.label(RichText::new(title).font(font_semibold(17.0)).color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                widgets::chip(ui, &core::human_size(total), p.secondary_container, p.on_secondary_container);
            });
        });
        let folder = d.dir.display().to_string();
        ui.add(egui::Label::new(RichText::new(format!("em {folder}")).font(font(12.0)).color(p.text_muted)).truncate()).on_hover_text(&folder);
        let copied: i64 = d.parts.iter().map(|x| x.copied as i64).sum();
        let encoded: i64 = d.parts.iter().map(|x| x.encoded as i64).sum();
        if copied + encoded > 0 {
            let t = if encoded == 0 {
                "Todos os quadros foram copiados sem perda.".to_string()
            } else if copied == 0 {
                format!("{encoded} quadros recodificados.")
            } else {
                format!("{copied} quadros copiados sem perda, {encoded} recodificados junto aos cortes.")
            };
            ui.label(RichText::new(t).font(font(12.0)).color(p.text_muted));
        }
        ui.add_space(6.0);
        for part in d.parts.iter().take(40) {
            if part_line(ui, p, &part.name, part.start, part.end, Some(part.bytes)) {
                open_file = Some(d.dir.join(&part.name));
            }
        }
        if n > 40 {
            ui.label(RichText::new(format!("…  e mais {} arquivo(s) na pasta", n - 40)).font(font(11.5)).color(p.text_muted));
        }
        ui.add_space(8.0);
        if widgets::button_sized(ui, BtnKind::Filled, Some(icons::FOLDER_OPEN), "Abrir pasta", 36.0, true).clicked() {
            open_dir = Some(d.dir.clone());
        }
    });
    (open_dir, open_file)
}
