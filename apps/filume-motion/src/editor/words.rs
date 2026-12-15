//! Aba "Legendas": reconhecimento de fala (whisper), legendas automáticas com
//! estilos prontos, SRT/VTT/ASS, edição pela transcrição e remoção de silêncios.

use super::Editor;
use egui::{Color32, CornerRadius, RichText, Sense, Vec2};
use filume_core::speech::{self, Stage, Transcript};
use filume_core::vedit::{audio, captions, transcript, SEC};
use filume_core::{self as core};
use filume_ui::modules_ui::{Finished as InstallFinished, Installer};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sub {
    Captions,
    Transcript,
    Silences,
}

struct JobState {
    /// Arquivo atual (índice, total, nome).
    file: (usize, usize, String),
    /// Baixando o modelo: (baixado, total).
    download: Option<(u64, u64)>,
    stage: Stage,
    frac: f64,
    /// Transcrições prontas ainda não recolhidas.
    ready: Vec<(u64, Transcript)>,
    /// Terminou (com erro?).
    done: Option<Result<(), String>>,
}

struct Job {
    shared: Arc<Mutex<JobState>>,
    cancel: Arc<AtomicBool>,
}

pub struct Words {
    pub sub: Sub,
    lang: String,
    model: String,
    job: Option<Job>,
    /// Transcrição por arquivo (id do asset).
    ts: HashMap<u64, Transcript>,
    /// Arquivos já procurados no cache.
    looked: HashSet<u64>,
    words: Vec<transcript::TWord>,
    words_key: (u64, usize),
    sel: BTreeSet<usize>,
    anchor: Option<usize>,
    preset: String,
    max_chars: f32,
    max_lines: f32,
    sil_thr: f32,
    sil_min: f32,
    sil_keep: f32,
    installer: Installer,
    install_msg: Option<String>,
    engine: Option<Result<String, String>>,
    /// Itens esperando a análise para normalizar (id, alvo).
    pub norm_wait: Vec<(u64, f64)>,
    wake_set: bool,
}

impl Default for Words {
    fn default() -> Self {
        Words {
            sub: Sub::Captions,
            lang: core::settings::get("motion.editor.speech.lang").unwrap_or_else(|| "auto".into()),
            model: core::settings::get("motion.editor.speech.model").filter(|m| speech::model(m).is_some()).unwrap_or_else(|| speech::DEFAULT_MODEL.into()),
            job: None,
            ts: HashMap::new(),
            looked: HashSet::new(),
            words: Vec::new(),
            words_key: (u64::MAX, 0),
            sel: BTreeSet::new(),
            anchor: None,
            preset: core::settings::get("motion.editor.captions.style").unwrap_or_else(|| "destaque".into()),
            max_chars: core::settings::get("motion.editor.captions.chars").and_then(|s| s.parse().ok()).unwrap_or(32.0),
            max_lines: core::settings::get("motion.editor.captions.lines").and_then(|s| s.parse().ok()).unwrap_or(2.0),
            sil_thr: -45.0,
            sil_min: 0.8,
            sil_keep: 0.15,
            installer: Installer::default(),
            install_msg: None,
            engine: None,
            norm_wait: Vec::new(),
            wake_set: false,
        }
    }
}

fn fmt_t(t: i64) -> String {
    let s = t.max(0) as f64 / SEC as f64;
    format!("{}:{:04.1}", (s / 60.0) as i64, s % 60.0).replace('.', ",")
}

impl Editor {
    /// Todo quadro: recolhe a transcrição em andamento, a instalação do motor
    /// e as normalizações que esperavam a análise do áudio.
    pub(super) fn words_tick(&mut self, ctx: &egui::Context) {
        if !self.words.wake_set {
            self.words.wake_set = true;
            let c = ctx.clone();
            audio::set_wake(move || c.request_repaint());
        }
        if let Some(f) = self.words.installer.poll() {
            self.words.engine = None;
            self.words.install_msg = match f {
                InstallFinished::Done(_) => None,
                InstallFinished::Cancelled => Some("Download cancelado. Ele continua de onde parou na próxima vez.".into()),
                InstallFinished::Failed(e) => Some(e),
            };
        }
        self.words.installer.show(ctx);
        if let Some(job) = &self.words.job {
            let mut s = job.shared.lock().unwrap();
            for (asset, t) in s.ready.drain(..) {
                self.words.ts.insert(asset, t);
            }
            if let Some(done) = s.done.take() {
                drop(s);
                self.words.job = None;
                match done {
                    Ok(()) => self.notes.push((true, "Fala reconhecida. Agora dá para gerar as legendas ou editar pelo texto".into())),
                    Err(e) if e.is_empty() => {}
                    Err(e) => self.notes.push((false, e)),
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        // normalizar assim que a análise ficar pronta
        if !self.words.norm_wait.is_empty() {
            let waiting = std::mem::take(&mut self.words.norm_wait);
            for (id, target) in waiting {
                if self.project.item(id).is_none() {
                    continue;
                }
                match audio::item_lufs(&self.project, id, false) {
                    Some(l) => self.apply_normalize(id, l, target),
                    None if audio::working().is_some() => self.words.norm_wait.push((id, target)),
                    None => self.notes.push((false, "Este trecho está em silêncio: não há o que normalizar".into())),
                }
            }
            if !self.words.norm_wait.is_empty() {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
    }

    pub(super) fn normalize(&mut self, id: u64, target: f64) {
        match audio::item_lufs(&self.project, id, false) {
            Some(l) => self.apply_normalize(id, l, target),
            None => {
                if !self.words.norm_wait.iter().any(|w| w.0 == id) {
                    self.words.norm_wait.push((id, target));
                }
            }
        }
    }

    fn apply_normalize(&mut self, id: u64, lufs: f64, target: f64) {
        let g = audio::normalize_gain(lufs, target);
        let Some(it) = self.project.item_mut(id) else { return };
        it.volume = g.min(2.0);
        if g > 2.0 {
            self.notes.push((false, format!("O som está muito baixo ({lufs:.0} LUFS): ficou no volume máximo (200%)")));
        }
    }

    pub(super) fn normalizing(&self, id: u64) -> bool {
        self.words.norm_wait.iter().any(|w| w.0 == id)
    }

    // ------------------------------------------------------------ transcrição

    /// Procura no cache as transcrições dos arquivos com som.
    fn load_cached(&mut self) {
        for asset in transcript::audible_assets(&self.project) {
            if self.words.ts.contains_key(&asset) || !self.words.looked.insert(asset) {
                continue;
            }
            if let Some(a) = self.project.asset(asset) {
                if let Some(t) = transcript::cached(&a.path, &self.words.lang, &self.words.model) {
                    self.words.ts.insert(asset, t);
                }
            }
        }
    }

    fn refresh_words(&mut self) {
        let key = (self.gen, self.words.ts.len());
        if key != self.words.words_key {
            let w = transcript::timeline_words(&self.project, &self.words.ts);
            if w.len() != self.words.words.len() {
                self.words.sel.clear();
                self.words.anchor = None;
            }
            self.words.words = w;
            self.words.words_key = key;
        }
    }

    fn start_transcription(&mut self, ctx: &egui::Context, redo: bool) {
        let Some(model) = speech::model(&self.words.model).copied() else { return };
        let _ = core::settings::set("motion.editor.speech.lang", &self.words.lang);
        let _ = core::settings::set("motion.editor.speech.model", &self.words.model);
        let files: Vec<(u64, PathBuf, String)> = transcript::audible_assets(&self.project)
            .into_iter()
            .filter(|a| redo || !self.words.ts.contains_key(a))
            .filter_map(|a| self.project.asset(a).map(|x| (a, x.path.clone(), x.name())))
            .collect();
        if files.is_empty() {
            return;
        }
        let mut opts = speech::Options::new(model);
        opts.language = self.words.lang.clone();
        let shared = Arc::new(Mutex::new(JobState { file: (0, files.len(), String::new()), download: None, stage: Stage::Decode, frac: 0.0, ready: Vec::new(), done: None }));
        let cancel = Arc::new(AtomicBool::new(false));
        let (sh, cn, c) = (shared.clone(), cancel.clone(), ctx.clone());
        std::thread::Builder::new()
            .name("fala-editor".into())
            .spawn(move || {
                let r = run(files, opts, &sh, &cn, &c);
                sh.lock().unwrap().done = Some(r);
                c.request_repaint();
            })
            .ok();
        self.words.job = Some(Job { shared, cancel });
    }

    // ------------------------------------------------------------ interface

    pub(super) fn captions_tab(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let ctx = ui.ctx().clone();
        self.load_cached();
        ui.horizontal(|ui| {
            widgets::segmented(ui, &mut self.words.sub, &[(Sub::Captions, "Gerar"), (Sub::Transcript, "Texto"), (Sub::Silences, "Pausas")]);
        });
        ui.add_space(6.0);
        let full = ui.available_width();
        let salt = match self.words.sub {
            Sub::Captions => "ed-cap-a",
            Sub::Transcript => "ed-cap-b",
            Sub::Silences => "ed-cap-c",
        };
        egui::ScrollArea::vertical().id_salt(salt).auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(full - 30.0);
            match self.words.sub {
                Sub::Captions => {
                    self.speech_box(ui, p, &ctx);
                    self.captions_ui(ui, p);
                }
                Sub::Transcript => {
                    self.speech_box(ui, p, &ctx);
                    self.transcript_ui(ui, p);
                }
                Sub::Silences => self.silences_ui(ui, p),
            }
        });
    }

    /// Estado do reconhecimento de fala: motor, idioma, modelo, progresso.
    fn speech_box(&mut self, ui: &mut egui::Ui, p: &theme::Palette, ctx: &egui::Context) {
        let assets = transcript::audible_assets(&self.project);
        if assets.is_empty() {
            note(ui, p, icons::MUSIC, "Ponha na linha do tempo um vídeo ou áudio com fala.");
            return;
        }
        let done = assets.iter().filter(|a| self.words.ts.contains_key(a)).count();
        if let Some(job) = &self.words.job {
            let s = job.shared.lock().unwrap();
            let (label, frac) = match s.download {
                Some((d, t)) => (format!("Baixando o modelo… {} de {} MB", d / 1_000_000, t.max(1) / 1_000_000), Some(d as f32 / t.max(1) as f32)),
                None => (format!("{} · arquivo {} de {}", s.stage.label(), s.file.0 + 1, s.file.1), Some(s.stage.overall(s.frac) as f32)),
            };
            let name = s.file.2.clone();
            drop(s);
            widgets::tonal_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(label).font(font_semibold(12.5)));
                if !name.is_empty() {
                    ui.add(egui::Label::new(RichText::new(name).font(font(11.5)).color(p.text_muted)).truncate());
                }
                widgets::linear_progress(ui, frac);
                ui.add_space(4.0);
                if widgets::button_small(ui, BtnKind::Tonal, Some(icons::X), "Cancelar").clicked() {
                    job.cancel.store(true, Ordering::Relaxed);
                }
            });
            return;
        }
        let engine = self.words.engine.get_or_insert_with(speech::engine).clone();
        if let Err(e) = engine {
            let missing = !core::modules::installed().has("engine-whisper");
            widgets::tonal_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let msg = if missing {
                    "Para reconhecer a fala, o FiMotion precisa do componente de reconhecimento de fala. Ele é baixado uma vez.".to_string()
                } else {
                    format!("O reconhecimento de fala não pôde ser carregado ({e}).")
                };
                ui.add(egui::Label::new(RichText::new(msg).font(font(12.5))).wrap());
                if let Some(m) = &self.words.install_msg {
                    ui.label(RichText::new(m).font(font(12.0)).color(p.warning));
                }
                let label = if self.words.installer.fetching() { "Buscando…" } else if missing { "Baixar o componente" } else { "Reinstalar o componente" };
                if widgets::button_enabled(ui, BtnKind::Tonal, Some(icons::DOWNLOAD_SIMPLE), label, !self.words.installer.busy()).clicked() {
                    self.words.install_msg = None;
                    if !missing {
                        let _ = core::modules::uninstall("engine-whisper");
                    }
                    self.words.installer.request_module(ctx, "engine-whisper", "Reconhecimento de fala");
                }
            });
            return;
        }
        widgets::tonal_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let st = if done == assets.len() {
                format!("Fala reconhecida ({done} de {})", assets.len())
            } else if done > 0 {
                format!("{done} de {} arquivos reconhecidos", assets.len())
            } else {
                "Reconheça a fala para criar legendas e editar pelo texto. Tudo acontece neste computador.".into()
            };
            ui.add(egui::Label::new(RichText::new(st).font(font(12.5))).wrap());
            ui.add_space(4.0);
            ui.label(RichText::new("Idioma").font(font(12.0)).color(p.text_muted));
            {
                let cur = speech::LANGUAGES.iter().find(|l| l.0 == self.words.lang).map_or("Automático", |l| l.1);
                egui::ComboBox::from_id_salt("ed-speech-lang").width(ui.available_width() - 60.0).selected_text(cur).show_ui(ui, |ui| {
                    for (code, name) in speech::LANGUAGES {
                        ui.selectable_value(&mut self.words.lang, code.to_string(), *name);
                    }
                });
            }
            ui.label(RichText::new("Precisão").font(font(12.0)).color(p.text_muted));
            {
                let cur = speech::model(&self.words.model).map_or("", |m| m.name);
                egui::ComboBox::from_id_salt("ed-speech-model").width(ui.available_width() - 60.0).selected_text(cur).show_ui(ui, |ui| {
                    for m in speech::MODELS.iter() {
                        let extra = if m.installed() { String::new() } else { format!(" · baixa {} MB", m.size / 1_000_000) };
                        ui.selectable_value(&mut self.words.model, m.id.to_string(), format!("{}{extra}", m.name)).on_hover_text(m.description);
                    }
                });
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if done < assets.len() && widgets::button_small(ui, BtnKind::Filled, Some(icons::MUSIC), "Reconhecer a fala").clicked() {
                    self.start_transcription(ctx, false);
                }
                if done > 0 && widgets::button_small(ui, BtnKind::Tonal, Some(icons::REPEAT), "Reconhecer de novo").on_hover_text("Refaz com o idioma e a precisão escolhidos").clicked() {
                    self.start_transcription(ctx, true);
                }
            });
        });
        ui.add_space(6.0);
    }

    fn captions_ui(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let presets = captions::presets();
        let have_caps = self.project.tracks.iter().any(|t| t.captions && !t.items.is_empty());
        heading(ui, p, icons::PALETTE, "Estilo");
        let w = (ui.available_width() - 8.0) / 2.0;
        let mut chosen = None;
        egui::Grid::new("cap-presets").spacing(Vec2::splat(6.0)).show(ui, |ui| {
            for (i, pr) in presets.iter().enumerate() {
                if preset_card(ui, p, pr, w, self.words.preset == pr.id).clicked() {
                    chosen = Some(pr.clone());
                }
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
        if let Some(pr) = chosen {
            self.words.preset = pr.id.to_string();
            let _ = core::settings::set("motion.editor.captions.style", pr.id);
            if have_caps {
                let st = captions::fit_to_canvas(&self.project, pr.style.clone());
                captions::restyle_all(&mut self.project, &st, Some(pr.y));
            }
        }
        ui.add_space(4.0);
        row(ui, p, "Letras por linha", &format!("{:.0}", self.words.max_chars));
        let w = ui.available_width();
        widgets::slider(ui, &mut self.words.max_chars, 12.0..=60.0, w);
        row(ui, p, "Linhas", &format!("{:.0}", self.words.max_lines));
        widgets::slider(ui, &mut self.words.max_lines, 1.0..=3.0, w);
        self.words.max_lines = self.words.max_lines.round();
        self.words.max_chars = self.words.max_chars.round();
        ui.add_space(6.0);
        self.refresh_words();
        let can = !self.words.words.is_empty();
        ui.horizontal_wrapped(|ui| {
            let label = if have_caps { "Gerar de novo" } else { "Gerar legendas" };
            let r = widgets::button_enabled(ui, BtnKind::Filled, Some(icons::SPARKLE), label, can);
            let r = if have_caps { r.on_hover_text("Troca as legendas atuais pelas novas") } else { r };
            if r.clicked() {
                self.generate_captions();
            }
        });
        if !can && self.words.job.is_none() && !transcript::audible_assets(&self.project).is_empty() {
            ui.label(RichText::new("Primeiro reconheça a fala (acima), ou importe um arquivo de legenda.").font(font(11.5)).color(p.text_muted));
        }

        heading(ui, p, icons::FILE_TEXT, "Arquivo de legenda");
        ui.horizontal_wrapped(|ui| {
            if widgets::button_small(ui, BtnKind::Tonal, Some(icons::UPLOAD), "Importar…").on_hover_text("SRT, VTT ou ASS; entra no começo do vídeo").clicked() {
                self.import_subs();
            }
            let any = !captions::caption_items(&self.project).is_empty();
            for (ext, lbl) in [("srt", "SRT"), ("ass", "ASS"), ("vtt", "VTT")] {
                if widgets::button_enabled(ui, BtnKind::Tonal, Some(icons::DOWNLOAD_SIMPLE), &format!("Exportar {lbl}"), any).clicked() {
                    self.export_subs(ext);
                }
            }
        });
        if have_caps {
            ui.add_space(4.0);
            ui.label(RichText::new("As legendas ficam numa trilha própria no topo. Clique numa delas para corrigir o texto no painel da direita.").font(font(11.5)).color(p.text_muted));
        }
    }

    fn caption_style(&self) -> (filume_core::vedit::TextStyle, f32) {
        let pr = captions::preset(&self.words.preset).unwrap_or_else(|| captions::presets().remove(0));
        (captions::fit_to_canvas(&self.project, pr.style), pr.y)
    }

    fn generate_captions(&mut self) {
        let _ = core::settings::set("motion.editor.captions.chars", &format!("{}", self.words.max_chars));
        let _ = core::settings::set("motion.editor.captions.lines", &format!("{}", self.words.max_lines));
        let (style, y) = self.caption_style();
        let o = transcript::CaptionOptions { max_chars: self.words.max_chars as usize, max_lines: self.words.max_lines as usize, style, y };
        let words = self.words.words.clone();
        let items = transcript::captions_from(&mut self.project, &words, &o);
        if items.is_empty() {
            return;
        }
        let n = items.len();
        self.project.tracks.retain(|t| !t.captions || t.locked);
        captions::add_track(&mut self.project, items);
        self.sel.clear();
        self.notes.push((true, format!("{n} legendas criadas")));
    }

    fn import_subs(&mut self) {
        let Some(path) = rfd::FileDialog::new().set_title("Importar legenda").add_filter("Legendas", &["srt", "vtt", "ass", "ssa", "SRT", "VTT", "ASS", "SSA"]).pick_file() else { return };
        let (style, y) = self.caption_style();
        match captions::import(&mut self.project, &path, 0, &style, y) {
            Ok(0) => self.notes.push((false, "O arquivo não tem legendas que o FiMotion entenda".into())),
            Ok(n) => self.notes.push((true, format!("{n} legendas importadas"))),
            Err(e) => self.notes.push((false, format!("Não foi possível ler a legenda: {e}"))),
        }
    }

    fn export_subs(&mut self, ext: &str) {
        let Some(path) = rfd::FileDialog::new().set_title("Exportar legenda").set_file_name(format!("{}.{ext}", self.project.name)).add_filter(ext.to_uppercase(), &[ext]).save_file() else { return };
        let path = if path.extension().is_none() { path.with_extension(ext) } else { path };
        let p = self.project.closed();
        match captions::export(&p, &path, None) {
            Ok(n) => self.notes.push((true, format!("{n} legendas gravadas em {}", path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()))),
            Err(e) => self.notes.push((false, format!("Não foi possível gravar: {e}"))),
        }
    }

    fn transcript_ui(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        self.refresh_words();
        if self.words.words.is_empty() {
            return;
        }
        let nsel = self.words.sel.len();
        ui.horizontal_wrapped(|ui| {
            if widgets::button_enabled(ui, BtnKind::Filled, Some(icons::CUT), if nsel > 0 { "Apagar trecho" } else { "Apagar" }, nsel > 0)
                .on_hover_text("Corta da linha do tempo o pedaço onde essas palavras são ditas (Delete)")
                .clicked()
            {
                self.cut_selected_words();
            }
            if widgets::button_small(ui, BtnKind::Tonal, Some(icons::MAGIC_WAND), "Marcar vícios").on_hover_text("Seleciona \"é\", \"hã\", \"tipo\", \"né\"… e palavras repetidas").clicked() {
                self.words.sel = (0..self.words.words.len()).filter(|&i| transcript::filler_at(&self.words.words, i) || repeated(&self.words.words, i)).collect();
                if self.words.sel.is_empty() {
                    self.notes.push((true, "Nenhum vício de linguagem encontrado".into()));
                }
            }
            if nsel > 0 && widgets::button_small(ui, BtnKind::Text, None, "Limpar").clicked() {
                self.words.sel.clear();
            }
        });
        ui.label(RichText::new("Clique numa palavra para ir até ela; Shift+clique seleciona um trecho; Ctrl+clique marca palavras soltas.").font(font(11.5)).color(p.text_muted));
        if nsel > 0 {
            let cut: i64 = transcript::cut_for(&self.words.words, &self.words.sel.iter().copied().collect::<Vec<_>>()).iter().map(|r| r.1 - r.0).sum();
            ui.label(RichText::new(format!("{nsel} palavras · {} a cortar", super::fmt_len(cut))).font(font_semibold(12.0)).color(p.primary));
        }
        ui.add_space(4.0);
        // texto corrido: palavras clicáveis
        let t = self.playhead;
        let mut click: Option<(usize, egui::Modifiers)> = None;
        let mods = ui.input(|i| i.modifiers);
        let mut last_item = None;
        let mut last_end = 0;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
            for (i, w) in self.words.words.iter().enumerate() {
                // pausa longa ou troca de clipe: quebra o parágrafo
                if i > 0 && (w.t0 - last_end > 1_500_000 || last_item != Some(w.item)) {
                    ui.end_row();
                    ui.label(RichText::new(fmt_t(w.t0)).font(font(10.5)).color(p.text_muted));
                    ui.add_space(4.0);
                } else if i == 0 {
                    ui.label(RichText::new(fmt_t(w.t0)).font(font(10.5)).color(p.text_muted));
                    ui.add_space(4.0);
                }
                last_item = Some(w.item);
                last_end = w.t1;
                let txt = if w.space_before && i > 0 { format!(" {}", w.text) } else { w.text.clone() };
                let now = t >= w.t0 && t < w.t1;
                let sel = self.words.sel.contains(&i);
                let filler = transcript::filler_at(&self.words.words, i);
                let col = if sel {
                    p.on_danger
                } else if now {
                    p.primary
                } else if filler || w.prob < 0.4 {
                    p.text_muted
                } else {
                    p.text
                };
                let mut rt = RichText::new(txt).font(if now { font_semibold(13.5) } else { font(13.5) }).color(col);
                if sel {
                    rt = rt.background_color(p.danger).strikethrough();
                }
                let r = ui.add(egui::Label::new(rt).sense(Sense::click()));
                if r.clicked() {
                    click = Some((i, mods));
                }
                r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("{} · confiança {:.0}%", fmt_t(w.t0), w.prob * 100.0));
            }
        });
        if let Some((i, m)) = click {
            if m.shift {
                let a = self.words.anchor.unwrap_or(i);
                let (lo, hi) = (a.min(i), a.max(i));
                if !m.command {
                    self.words.sel.clear();
                }
                self.words.sel.extend(lo..=hi);
            } else if m.command {
                if !self.words.sel.remove(&i) {
                    self.words.sel.insert(i);
                }
                self.words.anchor = Some(i);
            } else {
                self.words.sel.clear();
                self.words.anchor = Some(i);
                let t0 = self.words.words[i].t0;
                self.seek(t0);
            }
        }
    }

    pub(super) fn words_have_selection(&self) -> bool {
        self.left_tab == super::LeftTab::Captions && self.words.sub == Sub::Transcript && !self.words.sel.is_empty()
    }

    pub(super) fn cut_selected_words(&mut self) {
        let sel: Vec<usize> = self.words.sel.iter().copied().collect();
        let ranges = transcript::cut_for(&self.words.words, &sel);
        if ranges.is_empty() {
            return;
        }
        self.pause();
        let removed = transcript::cut_ranges(&mut self.project, &ranges);
        self.words.sel.clear();
        self.words.anchor = None;
        self.sel.clear();
        let d = self.project.duration();
        if self.playhead > d {
            self.seek(d);
        }
        self.notes.push((true, format!("{} cortados", super::fmt_len(removed))));
    }

    fn silences_ui(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        if transcript::audible(&self.project).is_empty() {
            note(ui, p, icons::MUSIC, "Ponha na linha do tempo um vídeo ou áudio com som.");
            return;
        }
        ui.add(egui::Label::new(RichText::new("Corta as pausas sem fala e junta o resto, em todas as trilhas destravadas.").font(font(12.5)).color(p.text_muted)).wrap());
        ui.add_space(4.0);
        let w = ui.available_width();
        row(ui, p, "Silêncio abaixo de", &format!("{:.0} LUFS", self.words.sil_thr));
        widgets::slider(ui, &mut self.words.sil_thr, -65.0..=-25.0, w);
        row(ui, p, "Pausas a partir de", &format!("{:.1} s", self.words.sil_min).replace('.', ","));
        widgets::slider(ui, &mut self.words.sil_min, 0.3..=3.0, w);
        row(ui, p, "Respiro em cada ponta", &format!("{:.2} s", self.words.sil_keep).replace('.', ","));
        widgets::slider(ui, &mut self.words.sil_keep, 0.0..=0.5, w);
        let gaps = audio::silences(&self.project, self.words.sil_thr as f64, (self.words.sil_min * SEC as f32) as i64, (self.words.sil_keep * SEC as f32) as i64, false);
        let pending = audio::working().filter(|w| !w.1);
        ui.add_space(6.0);
        if let Some((_, _, f)) = pending {
            ui.label(RichText::new("Analisando o áudio…").font(font(12.5)));
            widgets::linear_progress(ui, Some(f));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
            return;
        }
        let total: i64 = gaps.iter().map(|g| g.1 - g.0).sum();
        widgets::tonal_frame(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if gaps.is_empty() {
                ui.label(RichText::new("Nenhuma pausa com esses ajustes.").font(font(12.5)));
            } else {
                ui.label(RichText::new(format!("{} pausas · {} a cortar", gaps.len(), super::fmt_len(total))).font(font_semibold(13.0)));
                ui.add_space(2.0);
                let mut go = None;
                for (a, b) in gaps.iter().take(40) {
                    let r = ui.add(egui::Label::new(RichText::new(format!("{} → {}  ({})", fmt_t(*a), fmt_t(*b), super::fmt_len(b - a))).font(font(11.5)).color(p.text_muted)).sense(Sense::click()));
                    if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        go = Some(*a);
                    }
                }
                if gaps.len() > 40 {
                    ui.label(RichText::new(format!("… e mais {}", gaps.len() - 40)).font(font(11.5)).color(p.text_muted));
                }
                if let Some(t) = go {
                    self.seek(t);
                }
            }
        });
        ui.add_space(6.0);
        if widgets::button_enabled(ui, BtnKind::Filled, Some(icons::CUT), "Remover silêncios", !gaps.is_empty()).clicked() {
            self.pause();
            let removed = transcript::cut_ranges(&mut self.project, &gaps);
            self.sel.clear();
            let d = self.project.duration();
            if self.playhead > d {
                self.seek(d);
            }
            self.notes.push((true, format!("{} pausas removidas ({})", gaps.len(), super::fmt_len(removed))));
        }
    }
}

fn repeated(words: &[transcript::TWord], i: usize) -> bool {
    // "eu eu acho": a primeira de duas palavras iguais seguidas
    let norm = |s: &str| s.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    i + 1 < words.len() && !norm(&words[i].text).is_empty() && norm(&words[i].text) == norm(&words[i + 1].text) && words[i + 1].t0 - words[i].t1 < 600_000
}

fn heading(ui: &mut egui::Ui, p: &theme::Palette, icon: &str, title: &str) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon).font(font(15.0)).color(p.primary));
        ui.label(RichText::new(title).font(font_semibold(13.5)));
    });
    ui.add_space(2.0);
}

fn row(ui: &mut egui::Ui, p: &theme::Palette, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).font(font(12.5)).color(p.text_muted));
        ui.label(RichText::new(value).font(font_semibold(12.5)));
    });
}

fn note(ui: &mut egui::Ui, p: &theme::Palette, icon: &str, text: &str) {
    widgets::tonal_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(icon).font(font(15.0)).color(p.primary));
            ui.label(RichText::new(text).font(font(12.5)));
        });
    });
}

fn c32(c: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

/// Cartão de estilo: amostra "Olá mundo" com a palavra falada destacada.
fn preset_card(ui: &mut egui::Ui, p: &theme::Palette, pr: &captions::Preset, w: f32, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 58.0), Sense::click());
    let painter = ui.painter_at(r);
    let bg = if on { p.secondary_container } else if resp.hovered() { p.surface_highest } else { p.surface_high };
    painter.rect_filled(r, CornerRadius::same(12), bg);
    let prev = egui::Rect::from_min_max(r.min + Vec2::new(6.0, 6.0), egui::pos2(r.right() - 6.0, r.bottom() - 20.0));
    painter.rect_filled(prev, CornerRadius::same(7), Color32::from_gray(40));
    let st = &pr.style;
    let f = if st.bold { font_semibold(13.0) } else { font(13.0) };
    let a = painter.layout_no_wrap("Olá ".into(), f.clone(), c32(st.color));
    let b = painter.layout_no_wrap("mundo".into(), f, c32(st.highlight.unwrap_or(st.color)));
    let total = a.size().x + b.size().x;
    let pos = prev.center() - Vec2::new(total / 2.0, a.size().y / 2.0);
    if let Some(bg) = st.background {
        painter.rect_filled(egui::Rect::from_min_size(pos - Vec2::new(4.0, 1.0), Vec2::new(total + 8.0, a.size().y + 2.0)), CornerRadius::same(3), c32(bg));
    }
    let ghost = |off: Vec2, c: Color32| {
        painter.galley_with_override_text_color(pos + off, a.clone(), c);
        painter.galley_with_override_text_color(pos + off + Vec2::new(a.size().x, 0.0), b.clone(), c);
    };
    if let Some(s) = st.shadow {
        ghost(Vec2::new(1.5, 1.5), c32(s));
    }
    if let Some(o) = st.outline {
        for d in [Vec2::new(-1.0, 0.0), Vec2::new(1.0, 0.0), Vec2::new(0.0, -1.0), Vec2::new(0.0, 1.0)] {
            ghost(d, c32(o));
        }
    }
    painter.galley(pos, a.clone(), c32(st.color));
    painter.galley(pos + Vec2::new(a.size().x, 0.0), b, c32(st.highlight.unwrap_or(st.color)));
    let fg = if on { p.on_secondary_container } else { p.text };
    painter.text(egui::pos2(r.center().x, r.bottom() - 4.0), egui::Align2::CENTER_BOTTOM, pr.name, font(11.0), fg);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Trabalho em segundo plano: baixa o modelo se preciso e reconhece a fala de
/// cada arquivo, guardando no cache.
fn run(files: Vec<(u64, PathBuf, String)>, opts: speech::Options, sh: &Arc<Mutex<JobState>>, cancel: &AtomicBool, ctx: &egui::Context) -> Result<(), String> {
    if !opts.model.installed() {
        sh.lock().unwrap().download = Some((opts.model.partial(), opts.model.size));
        let r = speech::download(&opts.model, |d, t| {
            sh.lock().unwrap().download = Some((d, t));
            ctx.request_repaint();
            !cancel.load(Ordering::Relaxed)
        });
        match r {
            Ok(true) => {}
            Ok(false) => return Err(String::new()),
            Err(e) => return Err(format!("Não foi possível baixar o modelo: {e}")),
        }
        sh.lock().unwrap().download = None;
    }
    let total = files.len();
    let mut silent = 0;
    for (i, (asset, path, name)) in files.into_iter().enumerate() {
        {
            let mut s = sh.lock().unwrap();
            s.file = (i, total, name);
            s.stage = Stage::Decode;
            s.frac = 0.0;
        }
        let r = speech::transcribe(
            &path,
            &opts,
            |st, f| {
                let mut s = sh.lock().unwrap();
                s.stage = st;
                s.frac = f;
                ctx.request_repaint();
                !cancel.load(Ordering::Relaxed)
            },
            |_| {},
        );
        match r {
            Ok(Some(t)) => {
                if t.segments.is_empty() {
                    silent += 1;
                }
                transcript::store(&path, &opts.language, opts.model.id, &t);
                sh.lock().unwrap().ready.push((asset, t));
            }
            Ok(None) => return Err(String::new()),
            Err(e) => return Err(format!("Falha ao reconhecer a fala: {e}")),
        }
    }
    if silent == total {
        return Err("Não foi encontrada fala no áudio".into());
    }
    Ok(())
}
