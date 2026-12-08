//! Legenda automática (local): diálogo de opções, download do modelo, geração
//! em segundo plano com progresso e cancelamento, e o resultado (.srt) pronto
//! para carregar no vídeo. O trabalho pesado fica em `filume_core::speech`,
//! que a futura ferramenta de transcrição também usará.

use egui::{Align, Color32, CornerRadius, Layout, RichText, Sense, Stroke, Vec2};
use filume_core::speech::{self, subtitles, Model, Stage};
use filume_core::video::Track;
use filume_core::{self as core};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Como terminou uma geração.
pub enum Finished {
    Ready { media: PathBuf, path: PathBuf, cues: usize, language: String },
    NoSpeech { media: PathBuf },
    Cancelled,
    Failed(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Download,
    Speech(Stage),
    Writing,
}

struct Shared {
    phase: Phase,
    frac: f64,
    bytes: (u64, u64),
    phase_start: Instant,
    segments: usize,
    last_text: String,
    result: Option<Finished>,
}

struct Job {
    media: PathBuf,
    model: Model,
    shared: Arc<Mutex<Shared>>,
    cancel: Arc<AtomicBool>,
}

pub struct AutoSub {
    pub dialog_open: bool,
    media: Option<PathBuf>,
    audio: Vec<Track>,
    audio_track: i64,
    language: String,
    model: String,
    prompt: String,
    gpu: bool,
    translate: bool,
    job: Option<Job>,
    engine: Option<Result<String, String>>,
    /// Baixa o motor de fala pelo sistema de módulos do FiLume.
    installer: filume_ui::modules_ui::Installer,
    install_msg: Option<String>,
}

fn mb(b: u64) -> String {
    if b >= 1_000_000_000 {
        format!("{:.1} GB", b as f64 / 1e9).replace('.', ",")
    } else {
        format!("{} MB", (b as f64 / 1e6).round() as u64)
    }
}

fn eta(secs: f64) -> String {
    if secs < 60.0 {
        "menos de 1 minuto".into()
    } else if secs < 3600.0 {
        let m = (secs / 60.0).round() as u64;
        if m == 1 { "cerca de 1 minuto".into() } else { format!("cerca de {m} minutos") }
    } else {
        let h = (secs / 3600.0).floor() as u64;
        let m = ((secs - h as f64 * 3600.0) / 60.0).round() as u64;
        format!("cerca de {h} h {m:02} min")
    }
}

impl Default for AutoSub {
    fn default() -> Self {
        AutoSub {
            dialog_open: false,
            media: None,
            audio: Vec::new(),
            audio_track: 0,
            language: core::settings::get("video.autosub.lang").unwrap_or_else(|| "auto".into()),
            model: core::settings::get("video.autosub.model")
                .filter(|m| speech::model(m).is_some())
                .unwrap_or_else(|| speech::DEFAULT_MODEL.into()),
            prompt: String::new(),
            gpu: core::settings::get_bool("video.autosub.gpu", true),
            translate: false,
            job: None,
            engine: None,
            installer: Default::default(),
            install_msg: None,
        }
    }
}

impl AutoSub {
    /// Progresso total (0..1) da geração em andamento.
    pub fn progress(&self) -> Option<f64> {
        let job = self.job.as_ref()?;
        let s = job.shared.lock().unwrap();
        Some(match s.phase {
            Phase::Download => 0.0,
            Phase::Speech(st) => st.overall(s.frac),
            Phase::Writing => 1.0,
        })
    }

    fn engine(&mut self) -> Result<String, String> {
        self.engine.get_or_insert_with(speech::engine).clone()
    }

    /// Abre o diálogo para o vídeo atual.
    pub fn open_for(&mut self, media: &Path, tracks: &[Track]) {
        self.media = Some(media.to_path_buf());
        self.audio = tracks.iter().filter(|t| t.kind == filume_core::video::TrackKind::Audio).cloned().collect();
        self.audio_track = self.audio.iter().find(|t| t.selected).map(|t| t.id).unwrap_or(0);
        // idioma da faixa, quando o arquivo informa
        if let Some(t) = self.audio.iter().find(|t| t.id == self.audio_track) {
            let l = t.lang.to_ascii_lowercase();
            let code = match l.as_str() {
                "por" | "pob" | "pt" | "pt-br" => "pt",
                "eng" | "en" => "en",
                "spa" | "es" => "es",
                "fre" | "fra" | "fr" => "fr",
                "ita" | "it" => "it",
                "ger" | "deu" | "de" => "de",
                "jpn" | "ja" => "ja",
                _ => "",
            };
            if !code.is_empty() {
                self.language = code.into();
            }
        }
        self.engine = None;
        self.dialog_open = true;
    }

    pub fn cancel(&mut self) {
        if let Some(j) = &self.job {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        let Some(media) = self.media.clone() else { return };
        let Some(model) = speech::model(&self.model).copied() else { return };
        let _ = core::settings::set("video.autosub.lang", &self.language);
        let _ = core::settings::set("video.autosub.model", &self.model);
        let _ = core::settings::set_bool("video.autosub.gpu", self.gpu);
        let mut opts = speech::Options::new(model);
        opts.language = self.language.clone();
        opts.prompt = self.prompt.trim().to_string();
        opts.audio_track = self.audio_track;
        opts.gpu = self.gpu;
        opts.translate = self.translate;
        let shared = Arc::new(Mutex::new(Shared {
            phase: if model.installed() { Phase::Speech(Stage::Decode) } else { Phase::Download },
            frac: 0.0,
            bytes: (model.partial(), model.size),
            phase_start: Instant::now(),
            segments: 0,
            last_text: String::new(),
            result: None,
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let (sh, cn, c) = (shared.clone(), cancel.clone(), ctx.clone());
        let m = media.clone();
        std::thread::Builder::new()
            .name("legenda-automatica".into())
            .spawn(move || {
                let r = run(&m, opts, &sh, &cn, &c);
                sh.lock().unwrap().result = Some(r);
                c.request_repaint();
            })
            .ok();
        self.job = Some(Job { media, model, shared, cancel });
        self.dialog_open = false;
    }

    /// Recolhe o resultado quando a geração termina.
    pub fn poll(&mut self) -> Option<Finished> {
        let done = self.job.as_ref().map_or(false, |j| j.shared.lock().unwrap().result.is_some());
        if !done {
            return None;
        }
        let job = self.job.take()?;
        let r = job.shared.lock().unwrap().result.take();
        r
    }

    // ------------------------------------------------------------ diálogo

    pub fn dialog(&mut self, ctx: &egui::Context) {
        if let Some(f) = self.installer.poll() {
            use filume_ui::modules_ui::Finished as F;
            self.engine = None;
            self.install_msg = match f {
                F::Done(_) => None,
                F::Cancelled => Some("Download cancelado. Ele continua de onde parou na próxima vez.".into()),
                F::Failed(e) => Some(e),
            };
        }
        self.installer.show(ctx);
        if !self.dialog_open {
            return;
        }
        let p = theme::palette(ctx);
        let engine = self.engine();
        let mut get_engine = false;
        let mut go = false;
        let modal = egui::Modal::new(egui::Id::new("autosub")).frame(widgets::dialog_frame(&p)).backdrop_color(Color32::from_black_alpha(130)).show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, 540.0));
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::SPARKLE).font(font(22.0)).color(p.primary));
                ui.label(widgets::title("Legenda automática", 22.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::icon_button(ui, icons::X, "Fechar").clicked() {
                        self.dialog_open = false;
                    }
                });
            });
            ui.add_space(4.0);
            ui.add(egui::Label::new(widgets::muted(
                ui,
                "Reconhece a fala do vídeo e cria uma legenda sincronizada palavra por palavra. Tudo acontece neste computador: nada do vídeo é enviado para a internet.",
            )).wrap());
            ui.add_space(12.0);
            widgets::dialog_body(ui, 190.0, |ui| {
                if let Err(e) = &engine {
                    let missing = !core::modules::installed().has("engine-whisper");
                    egui::Frame::new().fill(theme::mix(p.surface_high, p.primary_container, 0.25)).corner_radius(CornerRadius::same(12)).inner_margin(12).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(if missing { icons::DOWNLOAD_SIMPLE } else { icons::WARNING_CIRCLE }).font(font(16.0)).color(if missing { p.primary } else { p.warning }));
                            let msg = if missing {
                                "Para gerar legendas, o FiMotion precisa do componente de reconhecimento de fala. Ele é baixado uma vez e fica instalado.".to_string()
                            } else {
                                format!("O motor de reconhecimento de fala não pôde ser carregado ({e}). Reinstale o componente na central do FiLume (Apps › Componentes).")
                            };
                            ui.label(RichText::new(msg).font(font(13.0)));
                        });
                        if let Some(m) = &self.install_msg {
                            ui.add_space(4.0);
                            ui.label(RichText::new(m).font(font(12.5)).color(p.warning));
                        }
                        ui.add_space(8.0);
                        let label = if self.installer.fetching() { "Buscando…" } else if missing { "Baixar o componente" } else { "Reinstalar o componente" };
                        if widgets::button_enabled(ui, BtnKind::Tonal, Some(icons::DOWNLOAD_SIMPLE), label, !self.installer.busy()).clicked() {
                            get_engine = true;
                        }
                    });
                    ui.add_space(10.0);
                }
                widgets::section_label(ui, "Idioma falado");
                ui.add_space(4.0);
                let cur = speech::LANGUAGES.iter().find(|l| l.0 == self.language).map_or("Detectar automaticamente", |l| l.1);
                egui::ComboBox::from_id_salt("autosub-lang").width(260.0).selected_text(cur).show_ui(ui, |ui| {
                    for (code, name) in speech::LANGUAGES {
                        ui.selectable_value(&mut self.language, code.to_string(), *name);
                    }
                });
                ui.add(egui::Label::new(widgets::muted(ui, "Escolher o idioma deixa o resultado um pouco mais preciso, principalmente no começo.")).wrap());
                ui.add_space(12.0);

                widgets::section_label(ui, "Precisão");
                ui.add_space(4.0);
                for m in speech::MODELS.iter() {
                    let sel = self.model == m.id;
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 58.0), Sense::click());
                    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
                    let painter = ui.painter_at(rect);
                    let bg = if sel { theme::mix(p.surface_high, p.primary_container, 0.35) } else { theme::mix(p.surface_high, p.surface_highest, hover) };
                    painter.rect(rect, CornerRadius::same(14), bg, Stroke::new(1.0_f32, if sel { p.primary } else { p.outline_soft }), egui::StrokeKind::Inside);
                    let radio = rect.left_center() + Vec2::new(22.0, 0.0);
                    painter.circle_stroke(radio, 8.0, Stroke::new(2.0_f32, if sel { p.primary } else { p.text_muted }));
                    if sel {
                        painter.circle_filled(radio, 4.5, p.primary);
                    }
                    let name = if m.id == speech::DEFAULT_MODEL { format!("{}  ·  recomendada", m.name) } else { m.name.to_string() };
                    painter.text(rect.left_top() + Vec2::new(44.0, 11.0), egui::Align2::LEFT_TOP, name, font_semibold(14.0), p.text);
                    painter.text(rect.left_top() + Vec2::new(44.0, 31.0), egui::Align2::LEFT_TOP, m.description, font(12.5), p.text_muted);
                    let (tag, col) = if m.installed() {
                        (format!("{}  Baixado", icons::CHECK), p.success)
                    } else if m.partial() > 0 {
                        (format!("{}  Continuar · {}", icons::DOWNLOAD_SIMPLE, mb(m.size - m.partial().min(m.size))), p.text_muted)
                    } else {
                        (format!("{}  {}", icons::DOWNLOAD_SIMPLE, mb(m.size)), p.text_muted)
                    };
                    painter.text(rect.right_center() - Vec2::new(14.0, 0.0), egui::Align2::RIGHT_CENTER, tag, font(12.5), col);
                    if resp.clicked() {
                        self.model = m.id.to_string();
                    }
                    ui.add_space(6.0);
                }
                if self.audio.len() > 1 {
                    ui.add_space(6.0);
                    widgets::section_label(ui, "Faixa de áudio");
                    ui.add_space(4.0);
                    let cur = self.audio.iter().find(|t| t.id == self.audio_track).map(|t| t.label()).unwrap_or_else(|| "Padrão".into());
                    egui::ComboBox::from_id_salt("autosub-audio").width(ui.available_width().min(420.0)).selected_text(cur).show_ui(ui, |ui| {
                        for t in &self.audio {
                            ui.selectable_value(&mut self.audio_track, t.id, t.label());
                        }
                    });
                }
                ui.add_space(8.0);
                egui::CollapsingHeader::new(RichText::new("Mais opções").font(font_semibold(13.5))).id_salt("autosub-more").show(ui, |ui| {
                    ui.label(RichText::new("Nomes e termos").font(font(13.0)));
                    widgets::text_field(ui, &mut self.prompt, "Ex.: Capitu, Bentinho, Machado de Assis", ui.available_width().min(440.0));
                    ui.add(egui::Label::new(widgets::muted(ui, "Ajuda a escrever certo nomes próprios e termos técnicos que aparecem no vídeo.")).wrap());
                    ui.add_space(6.0);
                    widgets::checkbox(ui, &mut self.gpu, "Usar a placa de vídeo", Some("Bem mais rápido quando há placa compatível com Vulkan; senão, usa o processador."));
                    widgets::checkbox(ui, &mut self.translate, "Traduzir para o inglês", Some("Gera a legenda em inglês, seja qual for o idioma falado."));
                });
                if let Some(m) = speech::model(&self.model) {
                    if !m.installed() {
                        ui.add_space(8.0);
                        ui.add(egui::Label::new(widgets::muted(
                            ui,
                            &format!("Na primeira vez, o modelo \"{}\" ({}) é baixado e fica guardado para as próximas.", m.name, mb(m.size)),
                        )).wrap());
                    }
                }
            });
            widgets::dialog_actions(ui, |ui| {
                let label = match speech::model(&self.model) {
                    Some(m) if !m.installed() => "Baixar e gerar",
                    _ => "Gerar legenda",
                };
                if widgets::button_enabled(ui, BtnKind::Filled, Some(icons::SPARKLE), label, engine.is_ok() && self.job.is_none()).clicked() {
                    go = true;
                }
                if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                    self.dialog_open = false;
                }
            });
        });
        if modal.should_close() && !self.installer.busy() {
            self.dialog_open = false;
        }
        if get_engine {
            self.install_msg = None;
            if core::modules::installed().has("engine-whisper") {
                // reinstalar: remove o registro para baixar de novo
                let _ = core::modules::uninstall("engine-whisper");
            }
            self.installer.request_module(ctx, "engine-whisper", "Reconhecimento de fala");
        }
        if go {
            self.start(ctx);
        }
    }

    // ------------------------------------------------------------ progresso

    /// Cartão flutuante com o andamento (não bloqueia o player).
    pub fn progress_card(&mut self, ctx: &egui::Context, anchor: egui::Pos2) {
        let Some(job) = &self.job else { return };
        let p = theme::palette(ctx);
        let (phase, frac, bytes, phase_start, segs, last) = {
            let s = job.shared.lock().unwrap();
            (s.phase, s.frac, s.bytes, s.phase_start, s.segments, s.last_text.clone())
        };
        let name = job.media.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let mut cancel = false;
        egui::Area::new(egui::Id::new("autosub-card")).order(egui::Order::Foreground).fixed_pos(anchor).pivot(egui::Align2::RIGHT_TOP).show(ctx, |ui| {
            egui::Frame::new()
                .fill(p.surface_high)
                .stroke(Stroke::new(1.0_f32, p.outline_soft))
                .corner_radius(CornerRadius::same(20))
                .inner_margin(egui::Margin::symmetric(16, 12))
                .shadow(egui::Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(90) })
                .show(ui, |ui| {
                    ui.set_width(330.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(icons::SPARKLE).font(font(16.0)).color(p.primary));
                        ui.label(RichText::new("Gerando legenda").font(font_semibold(14.0)));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::icon_button_sized(ui, icons::X, "Cancelar a geração", 28.0, None).clicked() {
                                cancel = true;
                            }
                        });
                    });
                    ui.add(egui::Label::new(widgets::muted(ui, &name)).truncate());
                    ui.add_space(6.0);
                    let cancelling = job.cancel.load(Ordering::Relaxed);
                    let (label, overall, rest) = match phase {
                        _ if cancelling => ("Cancelando…".to_string(), 0.0, None),
                        Phase::Download => {
                            let f = if bytes.1 > 0 { bytes.0 as f64 / bytes.1 as f64 } else { 0.0 };
                            let el = phase_start.elapsed().as_secs_f64();
                            let rest = if f > 0.02 && el > 2.0 { Some(el / f * (1.0 - f)) } else { None };
                            (format!("Baixando o modelo {} · {} de {}", job.model.name, mb(bytes.0), mb(bytes.1)), f, rest)
                        }
                        Phase::Speech(st) => {
                            let o = st.overall(frac);
                            let el = phase_start.elapsed().as_secs_f64();
                            let rest = if st == Stage::Transcribe && frac > 0.03 && el > 5.0 { Some(el / frac * (1.0 - frac)) } else { None };
                            (format!("{} · {:.0}%", st.label(), o * 100.0), o, rest)
                        }
                        Phase::Writing => ("Montando a legenda".to_string(), 1.0, None),
                    };
                    ui.label(RichText::new(label).font(font(12.5)));
                    ui.add_space(2.0);
                    widgets::linear_progress(ui, Some(overall as f32));
                    let mut info = Vec::new();
                    if let Some(r) = rest {
                        info.push(format!("Falta {}", eta(r)));
                    }
                    if segs > 0 {
                        info.push(if segs == 1 { "1 fala reconhecida".into() } else { format!("{segs} falas reconhecidas") });
                    }
                    if !info.is_empty() {
                        ui.label(widgets::muted(ui, &info.join(" · ")));
                    }
                    if !last.is_empty() {
                        ui.add_space(2.0);
                        ui.add(egui::Label::new(RichText::new(format!("“{last}”")).font(font(12.5)).italics().color(p.text_muted)).truncate());
                    }
                });
        });
        if cancel {
            job.cancel.store(true, Ordering::Relaxed);
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }

    // ------------------------------------------------------------ opções

    /// Seção "Legenda automática" das Opções: motor e modelos baixados.
    pub fn options_section(&mut self, ui: &mut egui::Ui, toasts: &mut filume_ui::Toasts) {
        let p = theme::palette(ui.ctx());
        ui.label(RichText::new("Legenda automática").font(font(13.0)).strong().color(p.primary));
        ui.add_space(4.0);
        let engine = self.engine();
        ui.horizontal(|ui| {
            let (i, c, t) = match &engine {
                Ok(e) => (icons::CHECK_CIRCLE, p.success, e.clone()),
                Err(e) => (icons::WARNING_CIRCLE, p.warning, e.clone()),
            };
            ui.label(RichText::new(i).font(font(18.0)).color(c));
            ui.add(egui::Label::new(widgets::muted(ui, &t)).truncate());
        });
        for m in speech::MODELS.iter() {
            let installed = m.installed();
            let partial = m.partial();
            let sub = if installed {
                format!("Baixado · {}", mb(m.size))
            } else if partial > 0 {
                format!("Baixado em parte ({} de {})", mb(partial), mb(m.size))
            } else {
                format!("Não baixado · {}", mb(m.size))
            };
            let in_use = self.job.as_ref().map_or(false, |j| j.model.id == m.id);
            filume_ui::options::option_row(ui, &format!("Modelo {}", m.name), &sub, |ui| {
                if (installed || partial > 0) && widgets::button_enabled(ui, BtnKind::Text, Some(icons::TRASH), "Apagar", !in_use).clicked() {
                    match m.remove() {
                        Ok(()) => toasts.info(format!("Modelo {} apagado.", m.name)),
                        Err(e) => toasts.error(e),
                    }
                }
            });
        }
        ui.add(egui::Label::new(widgets::muted(ui, &format!("Os modelos ficam em {}", speech::models_dir().display()))).wrap());
    }
}

/// O trabalho em segundo plano: baixa o modelo se preciso, reconhece a fala
/// e grava a legenda ao lado do vídeo.
fn run(media: &Path, opts: speech::Options, sh: &Arc<Mutex<Shared>>, cancel: &AtomicBool, ctx: &egui::Context) -> Finished {
    let set = |phase: Phase, frac: f64| {
        let mut s = sh.lock().unwrap();
        if s.phase != phase {
            s.phase = phase;
            s.phase_start = Instant::now();
        }
        s.frac = frac;
    };
    if !opts.model.installed() {
        let r = speech::download(&opts.model, |d, t| {
            {
                let mut s = sh.lock().unwrap();
                s.bytes = (d, t);
            }
            ctx.request_repaint();
            !cancel.load(Ordering::Relaxed)
        });
        match r {
            Ok(true) => {}
            Ok(false) => return Finished::Cancelled,
            Err(e) => return Finished::Failed(format!("Não foi possível baixar o modelo: {e}")),
        }
    }
    set(Phase::Speech(Stage::Decode), 0.0);
    let r = speech::transcribe(
        media,
        &opts,
        |st, f| {
            set(Phase::Speech(st), f);
            ctx.request_repaint();
            !cancel.load(Ordering::Relaxed)
        },
        |seg| {
            let mut s = sh.lock().unwrap();
            s.segments += 1;
            s.last_text = seg.text.clone();
        },
    );
    let t = match r {
        Ok(Some(t)) => t,
        Ok(None) => return Finished::Cancelled,
        Err(e) => return Finished::Failed(e),
    };
    if t.segments.is_empty() {
        return Finished::NoSpeech { media: media.to_path_buf() };
    }
    set(Phase::Writing, 1.0);
    let cues = subtitles::build(&t, &subtitles::Style::default());
    let lang = if opts.translate { "en".to_string() } else { t.language.clone() };
    let path = subtitles::output_path(media, &lang, "srt");
    if let Err(e) = subtitles::write(&path, &cues) {
        return Finished::Failed(e);
    }
    Finished::Ready { media: media.to_path_buf(), path, cues: cues.len(), language: lang }
}
