//! Instalação de apps e componentes pelo próprio FiLume: catálogo (lista de
//! versões publicada no GitHub), confirmação com tamanhos e progresso com
//! cancelamento. Usado pela central e pelos apps (ex.: o FiMotion baixa o
//! motor de fala quando precisa).
use crate::{icons, theme, widgets, widgets::BtnKind};
use egui::{Color32, RichText};
use filume_core::modules::{self, Installed, Manifest, Module, Outcome, Progress};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const AUTO_KEY: &str = "updates.auto";
const LAST_KEY: &str = "updates.last";
/// Intervalo da verificação automática.
const AUTO_EVERY: u64 = 20 * 3600;

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Apaga sobras de atualizações anteriores, sem atrasar a abertura.
pub fn cleanup_in_background() {
    std::thread::spawn(modules::cleanup);
}

pub fn auto_enabled() -> bool {
    filume_core::settings::get_bool(AUTO_KEY, true)
}
pub fn set_auto(v: bool) {
    let _ = filume_core::settings::set_bool(AUTO_KEY, v);
}

// ------------------------------------------------------------------ catálogo

/// O que está publicado e o que está instalado.
pub struct Catalog {
    rx: Option<mpsc::Receiver<Result<Manifest, String>>>,
    pub manifest: Option<Manifest>,
    pub error: Option<String>,
    pub checked_at: Option<Instant>,
    pub installed: Installed,
    /// A última verificação foi automática (ao abrir).
    pub auto: bool,
}

impl Default for Catalog {
    fn default() -> Self {
        Catalog { rx: None, manifest: None, error: None, checked_at: None, installed: modules::installed(), auto: false }
    }
}

impl Catalog {
    /// Procura a lista publicada em segundo plano.
    pub fn check(&mut self, ctx: &egui::Context) {
        if self.rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = modules::fetch_manifest();
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.rx = Some(rx);
        self.auto = false;
    }

    /// Verificação automática ao abrir (se ligada e se faz tempo).
    pub fn auto_check(&mut self, ctx: &egui::Context) {
        let last = filume_core::settings::get(LAST_KEY).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        if auto_enabled() && now_secs().saturating_sub(last) >= AUTO_EVERY {
            self.check(ctx);
            self.auto = true;
        }
    }

    pub fn checking(&self) -> bool {
        self.rx.is_some()
    }

    /// Chame a cada quadro. Verdadeiro quando uma verificação terminou.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.rx else { return false };
        match rx.try_recv() {
            Ok(r) => {
                self.rx = None;
                self.checked_at = Some(Instant::now());
                match r {
                    Ok(m) => {
                        self.manifest = Some(m);
                        self.error = None;
                        let _ = filume_core::settings::set(LAST_KEY, &now_secs().to_string());
                    }
                    Err(e) => self.error = Some(e),
                }
                self.installed = modules::installed();
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                self.error = Some("A verificação foi interrompida.".into());
                true
            }
        }
    }

    pub fn reload_installed(&mut self) {
        self.installed = modules::installed();
    }

    /// Atualizações dos módulos instalados.
    pub fn updates(&self) -> Vec<Module> {
        self.manifest.as_ref().map(|m| modules::updates(m, &self.installed)).unwrap_or_default()
    }

    /// O que baixar para instalar `id` (com dependências).
    pub fn plan(&self, id: &str) -> Result<Vec<Module>, String> {
        let m = self.manifest.as_ref().ok_or("A lista de versões ainda não foi carregada.")?;
        modules::plan(m, &[id], &self.installed)
    }

    pub fn module(&self, id: &str) -> Option<&Module> {
        self.manifest.as_ref().and_then(|m| m.get(id))
    }

    /// Texto curto do estado da verificação.
    pub fn status_text(&self) -> String {
        if self.checking() {
            return "Procurando atualizações…".into();
        }
        if let Some(e) = &self.error {
            return e.clone();
        }
        match (&self.manifest, self.checked_at) {
            (Some(m), Some(t)) => {
                let s = t.elapsed().as_secs();
                let when = if s < 60 { "agora".to_string() } else if s < 3600 { format!("há {} min", s / 60) } else { format!("há {} h", s / 3600) };
                if modules::is_dev() {
                    format!("Versão de desenvolvimento · mais recente: {} · origem: {} · verificado {when}", modules::version_label(&m.version), modules::source_label())
                } else {
                    format!("Versão publicada mais recente: {} · verificado {when}", modules::version_label(&m.version))
                }
            }
            _ => "Ainda não verificado.".into(),
        }
    }
}

// ------------------------------------------------------------------ instalação

struct Job {
    progress: Option<Progress>,
    result: Option<Result<Outcome, String>>,
    cancel: bool,
}

pub enum Finished {
    /// Instalado; `Outcome::restart` pede reabrir a central.
    Done(Outcome),
    Cancelled,
    Failed(String),
}

struct Ask {
    title: String,
    support: String,
    mods: Vec<Module>,
}

/// Confirmação + download/instalação com progresso.
#[derive(Default)]
pub struct Installer {
    ask: Option<Ask>,
    /// Buscando a lista publicada para instalar (id, título).
    fetch: Option<(mpsc::Receiver<Result<Manifest, String>>, String, String)>,
    failed: Option<String>,
    job: Option<Arc<Mutex<Job>>>,
    title: String,
    sizes: Vec<u64>,
    started: Option<(Instant, u64)>,
}

impl Installer {
    pub fn busy(&self) -> bool {
        self.job.is_some() || self.fetch.is_some()
    }

    /// Instala um módulo pelo id: busca a lista publicada e pede confirmação.
    pub fn request_module(&mut self, ctx: &egui::Context, id: &str, title: impl Into<String>) {
        if self.busy() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(modules::fetch_manifest());
            c.request_repaint();
        });
        self.fetch = Some((rx, id.to_string(), title.into()));
    }

    /// Buscando a lista de versões (para mostrar um indicador).
    pub fn fetching(&self) -> bool {
        self.fetch.is_some()
    }

    /// Pede confirmação (mostra o que será baixado) antes de instalar.
    pub fn request(&mut self, title: impl Into<String>, support: impl Into<String>, mods: Vec<Module>) {
        if self.busy() || mods.is_empty() {
            return;
        }
        self.ask = Some(Ask { title: title.into(), support: support.into(), mods });
    }

    /// Instala direto, sem confirmação.
    pub fn start(&mut self, ctx: &egui::Context, title: impl Into<String>, mods: Vec<Module>) {
        if self.busy() || mods.is_empty() {
            return;
        }
        self.title = title.into();
        self.sizes = mods.iter().map(|m| m.size).collect();
        self.started = None;
        let job = Arc::new(Mutex::new(Job { progress: None, result: None, cancel: false }));
        self.job = Some(job.clone());
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut last = Instant::now() - Duration::from_secs(1);
            let r = modules::install(&mods, |p| {
                let mut j = job.lock().unwrap();
                j.progress = Some(p.clone());
                if last.elapsed() > Duration::from_millis(80) {
                    last = Instant::now();
                    ctx.request_repaint();
                }
                !j.cancel
            });
            job.lock().unwrap().result = Some(r);
            ctx.request_repaint();
        });
    }

    /// Chame a cada quadro.
    pub fn poll(&mut self) -> Option<Finished> {
        if let Some((rx, id, title)) = &self.fetch {
            match rx.try_recv() {
                Ok(Ok(m)) => {
                    let (id, title) = (id.clone(), title.clone());
                    self.fetch = None;
                    match modules::plan(&m, &[id.as_str()], &modules::installed()) {
                        Ok(mods) if mods.is_empty() => return Some(Finished::Done(Outcome::default())),
                        Ok(mods) => {
                            let desc = m.get(&id).map(|x| x.description.clone()).unwrap_or_default();
                            self.request(title, desc, mods);
                        }
                        Err(e) => return Some(Finished::Failed(e)),
                    }
                }
                Ok(Err(e)) => {
                    self.fetch = None;
                    return Some(Finished::Failed(e));
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.fetch = None;
                    return Some(Finished::Failed("A busca da lista de versões foi interrompida.".into()));
                }
            }
        }
        if let Some(e) = self.failed.take() {
            return Some(Finished::Failed(e));
        }
        let job = self.job.as_ref()?;
        let r = job.lock().unwrap().result.take()?;
        self.job = None;
        Some(match r {
            Ok(o) if o.cancelled => Finished::Cancelled,
            Ok(o) => Finished::Done(o),
            Err(e) => Finished::Failed(e),
        })
    }

    /// Diálogos de confirmação e progresso.
    pub fn show(&mut self, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        if let Some(ask) = &self.ask {
            let mut go = None;
            let total: u64 = ask.mods.iter().map(|m| m.size).sum();
            let disk: u64 = ask.mods.iter().map(|m| m.installed_size.max(m.size)).sum();
            let modal = egui::Modal::new(egui::Id::new("modules-ask")).frame(widgets::dialog_frame(&p)).backdrop_color(Color32::from_black_alpha(150)).show(ctx, |ui| {
                ui.set_width(widgets::modal_width(ctx, 480.0));
                widgets::dialog_hero(ui, icons::DOWNLOAD_SIMPLE, p.primary, &ask.title, &ask.support);
                ui.add_space(16.0);
                widgets::tonal_frame(&p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for m in &ask.mods {
                        ui.horizontal(|ui| {
                            let icon = match m.kind {
                                modules::Kind::App | modules::Kind::Base => icons::APP_WINDOW,
                                modules::Kind::Engine => icons::STACK,
                            };
                            ui.label(RichText::new(icon).font(theme::font(17.0)).color(p.primary));
                            ui.label(RichText::new(&m.name).strong());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(widgets::muted(ui, &modules::human_size(m.size)));
                            });
                        });
                    }
                });
                ui.add_space(8.0);
                ui.label(widgets::muted(ui, &format!("Download: {} · espaço em disco: {}", modules::human_size(total), modules::human_size(disk))));
                widgets::dialog_actions(ui, |ui| {
                    if widgets::button(ui, BtnKind::Filled, Some(icons::DOWNLOAD_SIMPLE), "Baixar e instalar").clicked() {
                        go = Some(true);
                    }
                    if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                        go = Some(false);
                    }
                });
            });
            if modal.should_close() && go.is_none() {
                go = Some(false);
            }
            match go {
                Some(true) => {
                    let ask = self.ask.take().unwrap();
                    self.start(ctx, ask.title, ask.mods);
                }
                Some(false) => self.ask = None,
                None => {}
            }
        }

        let Some(job) = self.job.clone() else { return };
        let (progress, cancelling) = {
            let j = job.lock().unwrap();
            (j.progress.clone(), j.cancel)
        };
        let total: u64 = self.sizes.iter().sum::<u64>().max(1);
        let (frac, line, detail) = match &progress {
            None => (None, "Preparando…".to_string(), String::new()),
            Some(Progress::Download { name, index, count, done, total: t }) => {
                let before: u64 = self.sizes.iter().take(*index).sum();
                let got = before + done;
                let (t0, b0) = *self.started.get_or_insert((Instant::now(), got));
                let secs = t0.elapsed().as_secs_f64();
                let rate = if secs > 1.5 { (got.saturating_sub(b0)) as f64 / secs } else { 0.0 };
                let eta = if rate > 1000.0 {
                    let s = (total.saturating_sub(got)) as f64 / rate;
                    if s >= 90.0 { format!(" · cerca de {} min", (s / 60.0).round()) } else { format!(" · {} s", s.ceil()) }
                } else {
                    String::new()
                };
                let which = if *count > 1 { format!(" ({} de {count})", index + 1) } else { String::new() };
                (
                    Some(0.9 * got as f32 / total as f32),
                    format!("Baixando {name}{which}"),
                    format!("{} de {}{eta}", modules::human_size(*done), modules::human_size(*t)),
                )
            }
            Some(Progress::Extract { name, index, count, done, total: t }) => (
                Some(0.9 + 0.1 * (*index as f32 + *done as f32 / (*t).max(1) as f32) / (*count).max(1) as f32),
                format!("Descompactando {name}…"),
                String::new(),
            ),
            Some(Progress::Apply { name, index, count }) => (Some(0.9 + 0.1 * (*index as f32 + 1.0) / (*count).max(1) as f32), format!("Instalando {name}…"), String::new()),
        };
        egui::Modal::new(egui::Id::new("modules-job")).frame(widgets::dialog_frame(&p)).backdrop_color(Color32::from_black_alpha(150)).show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, 460.0));
            widgets::dialog_hero(ui, icons::DOWNLOAD_SIMPLE, p.primary, &self.title, "");
            ui.add_space(18.0);
            widgets::linear_progress(ui, frac);
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new(if cancelling { "Cancelando…" } else { &line })).truncate());
            ui.horizontal(|ui| {
                ui.label(widgets::muted(ui, &detail));
                if let Some(f) = frac {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(format!("{:.0}%", f * 100.0)).strong());
                    });
                }
            });
            let applying = matches!(progress, Some(Progress::Apply { .. }));
            widgets::dialog_actions(ui, |ui| {
                if widgets::button_enabled(ui, BtnKind::Text, None, "Cancelar", !cancelling && !applying).clicked() {
                    job.lock().unwrap().cancel = true;
                }
            });
        });
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}
