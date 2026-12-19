//! FiConverter — conversor de arquivos do ecossistema FiLume.
//!
//! Fila de arquivos à esquerda, destino e opções à direita. Cada conversão
//! roda num processo trabalhador isolado (o próprio FiConverter.exe com
//! `--filume-worker`), que só grava numa pasta temporária e confere o que
//! gerou; o app então move o resultado para o destino sem sobrescrever nada.
//! O arquivo original nunca é alterado.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod instance;

use egui::{Align, Align2, Color32, CornerRadius, Layout, RichText, Sense, Stroke, Vec2};
use filume_core::convert::{self, formats, media, Delivered, Family, Fidelity, Group, Inspect, Options, Runner};
use filume_core::{self as core};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{chrome, icons, theme, theme::font, theme::font_semibold, Toasts};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

const APP_TITLE: &str = "FiConverter";
const PANEL_W: f32 = 372.0;
const FAMILIES: [Family; 12] = Family::ALL;

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn family_icon(f: Family) -> &'static str {
    match f {
        Family::Video => icons::MOVIE,
        Family::Audio => icons::MUSIC_NOTES,
        Family::Image => icons::IMAGE,
        Family::Animation => icons::PHOTO_VIDEO,
        Family::Pdf => icons::FILE_PDF,
        Family::Subtitle => icons::SUBTITLES,
        Family::Text => icons::FILE_TEXT,
        Family::Spreadsheet => icons::TABLE,
        Family::Archive => icons::FILE_ZIP,
        Family::Document => icons::FILE_DOC,
        Family::Presentation => icons::FILE_PPT,
        Family::Ebook => icons::BOOK_OPEN,
    }
}

fn family_plural(f: Family) -> &'static str {
    match f {
        Family::Video => "Vídeos",
        Family::Audio => "Áudios",
        Family::Image => "Imagens",
        Family::Animation => "Animações",
        Family::Pdf => "PDFs",
        Family::Subtitle => "Legendas",
        Family::Text => "Textos",
        Family::Spreadsheet => "Planilhas",
        Family::Archive => "Compactados",
        Family::Document => "Documentos",
        Family::Presentation => "Apresentações",
        Family::Ebook => "Livros digitais",
    }
}

fn family_key(f: Family) -> &'static str {
    match f {
        Family::Video => "video",
        Family::Audio => "audio",
        Family::Image => "image",
        Family::Animation => "animation",
        Family::Pdf => "pdf",
        Family::Subtitle => "subtitle",
        Family::Text => "text",
        Family::Spreadsheet => "sheet",
        Family::Archive => "archive",
        Family::Document => "document",
        Family::Presentation => "slides",
        Family::Ebook => "ebook",
    }
}

/// Destino sugerido na primeira vez (depois vale o último escolhido).
/// Destino que sai como vídeo (o "tamanho máximo" vale para o lado menor).
fn video_out(fam: Family, target: &str) -> bool {
    target == "gif" || matches!(fam, Family::Video | Family::Animation) && matches!(formats::format(target).map(|f| f.group), Some(Group::Video))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Preset {
    WhatsApp,
    Print,
    Web,
    Archive,
}

impl Preset {
    const ALL: [Preset; 4] = [Preset::WhatsApp, Preset::Print, Preset::Web, Preset::Archive];

    fn label(self) -> &'static str {
        match self {
            Preset::WhatsApp => "Para WhatsApp",
            Preset::Print => "Para imprimir",
            Preset::Web => "Para web/e-mail",
            Preset::Archive => "Arquivar",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Preset::WhatsApp => icons::BRAND_WHATSAPP,
            Preset::Print => icons::PRINTER,
            Preset::Web => icons::WORLD,
            Preset::Archive => icons::ARCHIVE,
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Preset::WhatsApp => "Vídeos em MP4 até 720p, fotos em JPG até 1920 px, áudio em MP3 e documentos em PDF. Sem dados pessoais.",
            Preset::Print => "Tudo em PDF na qualidade máxima; imagens juntas num PDF só e páginas a 300 ppp.",
            Preset::Web => "Arquivos leves: fotos em WebP até 1920 px, vídeos em MP4 720p, áudio em MP3. Sem dados pessoais.",
            Preset::Archive => "Formatos sem perda e duráveis: documentos em PDF/A, fotos em PNG, áudio em FLAC e vídeo em MKV.",
        }
    }

    /// Destino por família (None = deixa como está).
    fn target(self, f: Family) -> Option<&'static str> {
        use Family::*;
        Some(match (self, f) {
            (Preset::WhatsApp, Video | Animation) => "mp4",
            (Preset::WhatsApp, Image) => "jpg",
            (Preset::WhatsApp | Preset::Web, Audio) => "mp3",
            (Preset::WhatsApp | Preset::Print | Preset::Web | Preset::Archive, Document | Presentation | Spreadsheet) => "pdf",
            (Preset::WhatsApp | Preset::Print | Preset::Web, Text | Ebook) => "pdf",
            (Preset::Print, Image | Animation) => "pdf",
            (Preset::Web, Image) => "webpq",
            (Preset::Web, Video | Animation) => "mp4",
            (Preset::Archive, Image) => "png",
            (Preset::Archive, Audio) => "flac",
            (Preset::Archive, Video) => "mkv",
            (Preset::Archive, Ebook) => "epub",
            _ => return None,
        })
    }
}

/// Extensões que ganham "Converter com FiConverter" no Explorador.
const SHELL_EXTS: &[&str] = &[
    ".mp4", ".mkv", ".mov", ".avi", ".webm", ".wmv", ".flv", ".m4v", ".mpg", ".mpeg", ".ts", ".3gp",
    ".mp3", ".m4a", ".aac", ".ogg", ".opus", ".flac", ".wav", ".aiff", ".aif", ".wma", ".alac",
    ".jpg", ".jpeg", ".png", ".webp", ".gif", ".bmp", ".tif", ".tiff", ".heic", ".heif", ".avif", ".jxl", ".ico", ".tga", ".qoi", ".psd", ".dng", ".cr2", ".nef", ".arw",
    ".pdf", ".srt", ".vtt", ".md", ".markdown", ".html", ".htm", ".txt",
    ".xlsx", ".xlsm", ".xls", ".ods", ".csv",
    ".zip", ".7z", ".tar", ".gz", ".tgz", ".xz", ".txz",
    ".docx", ".docm", ".doc", ".odt", ".rtf", ".wpd", ".fodt",
    ".pptx", ".pptm", ".ppt", ".odp", ".ppsx",
    ".epub", ".mobi",
];
const SHELL_VERB: &str = "FiLume.Converter";
const SHELL_LABEL: &str = "Converter com FiConverter";

fn default_target(f: Family) -> &'static str {
    match f {
        Family::Video => "mp4",
        Family::Audio => "mp3",
        Family::Image => "png",
        Family::Animation => "mp4",
        Family::Pdf => "docx",
        Family::Subtitle => "srt",
        Family::Text => "pdf",
        Family::Spreadsheet => "xlsx",
        Family::Archive => "zip",
        Family::Document => "pdf",
        Family::Presentation => "pdf",
        Family::Ebook => "epub",
    }
}

fn fmt_duration(us: i64) -> String {
    let s = (us.max(0) + 500_000) / 1_000_000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn codec_label(c: &str) -> String {
    match c {
        "h264" => "H.264".into(),
        "hevc" => "H.265".into(),
        "mpeg4" => "MPEG-4".into(),
        "mpeg2video" => "MPEG-2".into(),
        c if c.starts_with("pcm_") => "PCM".into(),
        "" => String::new(),
        c => c.to_uppercase(),
    }
}

fn probe_summary(p: &media::Probe) -> String {
    let mut v = vec![fmt_duration(p.duration_us)];
    if p.has_video {
        v.push(format!("{}×{}", p.width, p.height));
    }
    let codecs: Vec<String> = [codec_label(&p.video_codec), codec_label(&p.audio_codec)].into_iter().filter(|s| !s.is_empty()).collect();
    if !codecs.is_empty() {
        v.push(codecs.join(" + "));
    }
    if p.audio_tracks > 1 {
        v.push(format!("{} faixas de áudio", p.audio_tracks));
    }
    if p.subtitle_tracks > 0 {
        v.push(format!("{} legenda(s)", p.subtitle_tracks));
    }
    v.join(" · ")
}

#[derive(Clone)]
enum State {
    Waiting,
    Running(f32),
    Done(Delivered),
    Failed(String),
    Cancelled,
}

struct Item {
    id: u64,
    info: Inspect,
    probe: Option<media::Probe>,
    probing: bool,
    state: State,
}

impl Item {
    fn pending(&self) -> bool {
        matches!(self.state, State::Waiting | State::Failed(_) | State::Cancelled)
    }
}

/// Uma conversão (várias imagens quando juntadas num PDF).
struct Job {
    ids: Vec<u64>,
    inputs: Vec<PathBuf>,
    family: Family,
    target: String,
    options: Options,
    dest: PathBuf,
    stem: String,
}

enum Msg {
    Probed(u64, Result<media::Probe, String>),
    Start(Vec<u64>),
    Progress(Vec<u64>, f32),
    Done(Vec<u64>, Result<Option<Delivered>, String>),
    Finished,
}

#[derive(Clone, Copy, PartialEq)]
enum Quality {
    Max = 0,
    Balanced = 1,
    Small = 2,
}

struct ConvApp {
    logo: Option<egui::TextureHandle>,
    runner: Option<Runner>,
    items: Vec<Item>,
    next_id: u64,
    /// Família cujo destino está sendo escolhido no painel.
    tab: Family,
    targets: HashMap<Family, String>,
    quality: Quality,
    /// Vídeo: lado menor máximo. Imagem: lado maior máximo (0 = manter).
    max_video: u32,
    max_image: u32,
    pdfa: bool,
    /// Predefinição escolhida (destaca o botão até a pessoa mudar algo).
    preset: Option<Preset>,
    strip_metadata: bool,
    merge_pdf: bool,
    docx_headers: bool,
    docx_images: bool,
    same_folder: bool,
    folder: Option<PathBuf>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    busy: bool,
    cancel: Arc<AtomicBool>,
    toasts: Toasts,
    options_open: bool,
    /// Download do motor de Office (módulo opcional).
    installer: filume_ui::modules_ui::Installer,
    /// O motor de Office está instalado? (relido depois de instalar)
    office: bool,
    /// "Converter com FiConverter" no menu de contexto do Explorador.
    context_menu: bool,
}

impl ConvApp {
    fn new(cc: &eframe::CreationContext, mut args: Vec<PathBuf>) -> ConvApp {
        args.retain(|a| !a.as_os_str().to_string_lossy().starts_with("--"));
        let (tx, rx) = channel();
        let mut targets = HashMap::new();
        for f in FAMILIES {
            let saved = core::settings::get(&format!("convert.target.{}", family_key(f)));
            let t = saved.filter(|t| formats::targets(f).iter().any(|(x, _)| x.id == t)).unwrap_or_else(|| default_target(f).to_string());
            targets.insert(f, t);
        }
        let q = core::settings::get("convert.quality").and_then(|s| s.parse::<u8>().ok()).unwrap_or(1);
        let mut app = ConvApp {
            logo: filume_ui::texture_from_png(&cc.egui_ctx, "logo-convert", filume_ui::LOGO_CONVERT_PNG),
            runner: Runner::current().ok(),
            items: Vec::new(),
            next_id: 1,
            tab: Family::Video,
            targets,
            quality: match q {
                0 => Quality::Max,
                2 => Quality::Small,
                _ => Quality::Balanced,
            },
            max_video: 0,
            max_image: 0,
            pdfa: core::settings::get_bool("convert.pdfa", false),
            preset: None,
            strip_metadata: core::settings::get_bool("convert.strip", false),
            merge_pdf: core::settings::get_bool("convert.merge", true),
            docx_headers: core::settings::get_bool("convert.docx_headers", true),
            docx_images: core::settings::get_bool("convert.docx_images", true),
            same_folder: core::settings::get_bool("convert.same_folder", true),
            folder: core::settings::get("convert.folder").map(PathBuf::from).filter(|p| p.is_dir()),
            tx,
            rx,
            busy: false,
            cancel: Arc::new(AtomicBool::new(false)),
            toasts: Toasts::default(),
            options_open: false,
            installer: Default::default(),
            context_menu: false,
            office: convert::office::available(),
        };
        // a pasta do FiLume portátil pode ter mudado: atualiza o caminho
        let st = core::assoc::shell_verb_state(".mp4", SHELL_VERB);
        if st == 1 {
            let _ = core::assoc::shell_verb(SHELL_EXTS, SHELL_VERB, SHELL_LABEL, true);
        }
        app.context_menu = st > 0;
        app.add(&cc.egui_ctx, args);
        app
    }

    // ------------------------------------------------------------ fila

    fn add(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let mut files = Vec::new();
        for p in paths {
            if p.is_dir() {
                // uma pasta solta: os arquivos dela (sem subpastas)
                let mut v: Vec<PathBuf> = std::fs::read_dir(&p).map(|r| r.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file()).collect()).unwrap_or_default();
                v.sort();
                files.extend(v);
            } else {
                files.push(p);
            }
        }
        let mut refused: Vec<String> = Vec::new();
        let mut to_probe = Vec::new();
        let mut first_family = None;
        for p in files {
            if self.items.iter().any(|i| i.info.path == p && i.pending()) {
                continue;
            }
            match convert::inspect(&p) {
                Ok(info) => {
                    let id = self.next_id;
                    self.next_id += 1;
                    let media = matches!(info.family, Family::Video | Family::Audio);
                    if media {
                        to_probe.push((id, info.path.clone()));
                    }
                    first_family.get_or_insert(info.family);
                    self.items.push(Item { id, info, probe: None, probing: media, state: State::Waiting });
                }
                Err(e) => refused.push(e),
            }
        }
        if let Some(f) = first_family {
            if !self.families().contains(&self.tab) || self.items.iter().filter(|i| i.pending()).count() == self.items.iter().filter(|i| i.info.family == f && i.pending()).count() {
                self.tab = f;
            }
        }
        match refused.len() {
            0 => {}
            1 => self.toasts.warning(refused.remove(0)),
            n => self.toasts.warning(format!("{n} arquivos não podem ser convertidos (programas, pastas vazias ou formatos ainda sem rota).")),
        }
        if !to_probe.is_empty() {
            if let Some(r) = self.runner.clone() {
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    for (id, p) in to_probe {
                        let _ = tx.send(Msg::Probed(id, convert::probe(&r, &p)));
                        ctx.request_repaint();
                    }
                });
            }
        }
    }

    fn pick_files(&mut self, ctx: &egui::Context) {
        if let Some(files) = rfd::FileDialog::new().set_title("Escolher arquivos para converter").pick_files() {
            self.add(ctx, files);
        }
    }

    /// Famílias presentes na fila (na ordem fixa).
    fn families(&self) -> Vec<Family> {
        FAMILIES.into_iter().filter(|f| self.items.iter().any(|i| i.info.family == *f)).collect()
    }

    fn options(&self, fam: Family, target: &str) -> Options {
        Options {
            quality: self.quality as u8,
            max_side: if video_out(fam, target) { self.max_video } else { self.max_image },
            pdfa: self.pdfa,
            strip_metadata: self.strip_metadata,
            merge_pdf: self.merge_pdf,
            docx_headers: self.docx_headers,
            docx_images: self.docx_images,
            ..Options::default()
        }
    }

    fn dest_for(&self, input: &Path) -> Option<PathBuf> {
        if self.same_folder {
            input.parent().map(Path::to_path_buf)
        } else {
            self.folder.clone()
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        let Some(runner) = self.runner.clone() else {
            self.toasts.error("Não foi possível localizar o conversor.");
            return;
        };
        if !self.same_folder && self.folder.is_none() {
            self.toasts.warning("Escolha a pasta onde salvar.");
            return;
        }
        let mut jobs: Vec<Job> = Vec::new();
        let mut merged: HashMap<PathBuf, usize> = HashMap::new();
        let mut need_office = 0;
        for it in self.items.iter().filter(|i| i.pending()) {
            let f = it.info.family;
            if f.needs_office() && !self.office {
                need_office += 1;
                continue;
            }
            let target = self.targets[&f].clone();
            let Some(dest) = self.dest_for(&it.info.path) else { continue };
            let stem = it.info.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "convertido".into());
            // imagens para PDF juntadas: um PDF por pasta de destino
            if self.merge_pdf && target == "pdf" && matches!(f, Family::Image | Family::Animation) {
                if let Some(&j) = merged.get(&dest) {
                    jobs[j].ids.push(it.id);
                    jobs[j].inputs.push(it.info.path.clone());
                    continue;
                }
                merged.insert(dest.clone(), jobs.len());
            }
            jobs.push(Job { ids: vec![it.id], inputs: vec![it.info.path.clone()], family: f, options: self.options(f, &target), target, dest, stem });
        }
        if need_office > 0 {
            self.toasts.warning(format!(
                "{need_office} documento(s) do Office esperam o componente \"Documentos do Office\". Baixe-o no painel à direita."
            ));
        }
        if jobs.is_empty() {
            return;
        }
        let office = self.office;
        for it in self.items.iter_mut().filter(|i| i.pending() && (office || !i.info.family.needs_office())) {
            it.state = State::Waiting;
        }
        self.busy = true;
        self.cancel.store(false, Ordering::SeqCst);
        let (tx, cancel, ctx) = (self.tx.clone(), self.cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            for job in jobs {
                if cancel.load(Ordering::SeqCst) {
                    let _ = tx.send(Msg::Done(job.ids, Ok(None)));
                    continue;
                }
                let _ = tx.send(Msg::Start(job.ids.clone()));
                ctx.request_repaint();
                let mut last = std::time::Instant::now();
                let r = convert::convert(&runner, &job.inputs, job.family, &job.target, &job.options, &job.dest, &job.stem, &cancel, &mut |f| {
                    if last.elapsed().as_millis() >= 100 {
                        last = std::time::Instant::now();
                        let _ = tx.send(Msg::Progress(job.ids.clone(), f as f32));
                        ctx.request_repaint();
                    }
                });
                let _ = tx.send(Msg::Done(job.ids, r));
                ctx.request_repaint();
            }
            let _ = tx.send(Msg::Finished);
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Probed(id, r) => {
                    if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                        it.probing = false;
                        match r {
                            Ok(p) => {
                                // "vídeo" sem imagem (ex.: .mp4 só com áudio) vira áudio
                                if it.info.family == Family::Video && !p.has_video && p.has_audio {
                                    it.info.family = Family::Audio;
                                }
                                it.probe = Some(p);
                            }
                            Err(e) => it.state = State::Failed(e),
                        }
                    }
                }
                Msg::Start(ids) => self.set_state(&ids, State::Running(0.0)),
                Msg::Progress(ids, f) => self.set_state(&ids, State::Running(f)),
                Msg::Done(ids, r) => {
                    let st = match r {
                        Ok(Some(d)) => State::Done(d),
                        Ok(None) => State::Cancelled,
                        Err(e) => State::Failed(e),
                    };
                    self.set_state(&ids, st);
                }
                Msg::Finished => {
                    self.busy = false;
                    let done = self.items.iter().filter(|i| matches!(i.state, State::Done(_))).count();
                    let failed = self.items.iter().filter(|i| matches!(i.state, State::Failed(_))).count();
                    if self.cancel.load(Ordering::SeqCst) {
                        self.toasts.info("Conversão interrompida.");
                    } else if failed > 0 {
                        self.toasts.warning(format!("{failed} arquivo(s) não foram convertidos. Veja o motivo na fila."));
                    } else if done > 0 {
                        self.toasts.success("Conversão concluída.");
                    }
                }
            }
        }
    }

    fn set_state(&mut self, ids: &[u64], st: State) {
        for it in self.items.iter_mut().filter(|i| ids.contains(&i.id)) {
            it.state = st.clone();
        }
    }

    fn apply_preset(&mut self, pr: Preset) {
        for f in FAMILIES {
            if let Some(t) = pr.target(f) {
                if formats::targets(f).iter().any(|(x, _)| x.id == t) {
                    self.set_target(f, t);
                }
            }
        }
        let (q, video, image) = match pr {
            Preset::WhatsApp => (Quality::Balanced, 720, 1920),
            Preset::Print => (Quality::Max, 0, 0),
            Preset::Web => (Quality::Small, 720, 1920),
            Preset::Archive => (Quality::Max, 0, 0),
        };
        self.quality = q;
        let _ = core::settings::set("convert.quality", &(q as u8).to_string());
        self.max_video = video;
        self.max_image = image;
        self.pdfa = pr == Preset::Archive;
        let _ = core::settings::set_bool("convert.pdfa", self.pdfa);
        if pr == Preset::Print {
            self.merge_pdf = true;
            let _ = core::settings::set_bool("convert.merge", true);
        }
        if matches!(pr, Preset::WhatsApp | Preset::Web) {
            self.strip_metadata = true;
            let _ = core::settings::set_bool("convert.strip", true);
        }
        self.preset = Some(pr);
    }

    fn presets(&mut self, ui: &mut egui::Ui) {
        let mut clicked = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            for pr in Preset::ALL {
                let kind = if self.preset == Some(pr) { BtnKind::Filled } else { BtnKind::Outlined };
                let r = widgets::button_small(ui, kind, Some(pr.icon()), pr.label()).on_hover_text(pr.hint());
                if r.clicked() {
                    clicked = Some(pr);
                }
            }
        });
        if let Some(pr) = clicked {
            self.apply_preset(pr);
        }
        if let Some(pr) = self.preset {
            ui.add_space(2.0);
            ui.label(widgets::muted(ui, pr.hint()));
        }
        ui.add_space(6.0);
    }

    fn set_target(&mut self, f: Family, t: &str) {
        self.targets.insert(f, t.to_string());
        let _ = core::settings::set(&format!("convert.target.{}", family_key(f)), t);
    }

    // ------------------------------------------------------------ interface

    fn queue(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        if self.items.is_empty() {
            ui.add_space(8.0);
            let h = ui.available_height().clamp(260.0, 460.0);
            if widgets::drop_zone(ui, h, "Solte arquivos para converter", "Vídeos, músicas, imagens, PDFs e legendas — ou clique para escolher").clicked() {
                self.pick_files(ui.ctx());
            }
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::SHIELD_CHECK).font(font(18.0)).color(p.success));
                ui.label(widgets::muted(ui, "Cada conversão roda isolada do resto do computador. O arquivo original nunca é alterado."));
            });
            return;
        }
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            ui.label(widgets::title("Fila", 22.0));
            let n = self.items.len();
            ui.label(widgets::muted(ui, &format!("{n} arquivo{}", if n == 1 { "" } else { "s" })));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let can_clear = !self.busy && self.items.iter().any(|i| matches!(i.state, State::Done(_)));
                if widgets::button_enabled(ui, BtnKind::Text, Some(icons::CHECKS), "Limpar concluídos", can_clear).clicked() {
                    self.items.retain(|i| !matches!(i.state, State::Done(_)));
                }
                if widgets::button_enabled(ui, BtnKind::Text, Some(icons::TRASH), "Limpar tudo", !self.busy).clicked() {
                    self.items.clear();
                }
                if widgets::button(ui, BtnKind::Tonal, Some(icons::PLUS), "Adicionar").clicked() {
                    self.pick_files(&ctx);
                }
            });
        });
        ui.add_space(10.0);
        let mut remove = None;
        let mut retry = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for it in &self.items {
                let target = &self.targets[&it.info.family];
                match item_card(ui, it, target, self.busy, self.max_video) {
                    Some(CardAct::Remove) => remove = Some(it.id),
                    Some(CardAct::Retry) => retry = Some(it.id),
                    Some(CardAct::Select) => self.tab = it.info.family,
                    None => {}
                }
                ui.add_space(8.0);
            }
            ui.add_space(12.0);
        });
        if let Some(id) = remove {
            self.items.retain(|i| i.id != id);
        }
        if let Some(id) = retry {
            if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                it.state = State::Waiting;
            }
        }
    }

    fn panel(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let fams = self.families();
        if fams.is_empty() {
            ui.add_space(6.0);
            ui.label(widgets::title("Converter para", 19.0));
            ui.add_space(6.0);
            ui.label(widgets::muted(ui, "Adicione arquivos para ver os formatos disponíveis. O FiConverter mostra só os destinos que fazem sentido para cada tipo e avisa quando a conversão perde qualidade."));
            ui.add_space(14.0);
            for (f, ex) in [
                (Family::Video, "MP4, MKV, MOV, AVI, GIF ou só o áudio"),
                (Family::Audio, "MP3, M4A, Opus, OGG, FLAC, WAV, AIFF, WMA"),
                (Family::Image, "PNG, JPG, WebP, PDF, TIFF, ICO e outros"),
                (Family::Pdf, "Word (DOCX), imagens por página ou texto"),
                (Family::Subtitle, "SRT, WebVTT ou texto"),
                (Family::Text, "Markdown, HTML e TXT para PDF, Word e outros"),
                (Family::Spreadsheet, "Excel, ODS e CSV entre si, PDF ou HTML"),
                (Family::Archive, "ZIP, 7z, TAR.GZ e TAR.XZ entre si"),
                (Family::Document, "Word, ODT, RTF e WordPerfect para PDF, Word e outros"),
                (Family::Presentation, "PowerPoint e ODP para PDF, imagens e entre si"),
                (Family::Ebook, "EPUB e MOBI entre si, para PDF, Word e texto"),
            ] {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(family_icon(f)).font(font(18.0)).color(p.primary));
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(RichText::new(family_plural(f)).strong());
                        ui.label(widgets::muted(ui, ex));
                    });
                });
                ui.add_space(6.0);
            }
            return;
        }
        if !fams.contains(&self.tab) {
            self.tab = fams[0];
        }
        ui.label(widgets::title("Converter para", 19.0));
        ui.add_space(6.0);
        self.presets(ui);
        if fams.len() > 1 {
            let mut tab = self.tab;
            let opts: Vec<(Family, Option<&str>, &str, &str)> = fams.iter().map(|f| (*f, Some(family_icon(*f)), "", family_plural(*f))).collect();
            widgets::segmented_ex(ui, &mut tab, opts, 38.0, true);
            self.tab = tab;
            ui.add_space(2.0);
            ui.label(widgets::muted(ui, &format!("Destino para {}", family_plural(self.tab).to_lowercase())));
            ui.add_space(4.0);
        }
        let fam = self.tab;
        if fam.needs_office() && !self.office {
            self.office_card(ui);
        }
        // probe do primeiro arquivo da família (para dizer se é sem perda)
        let probe = self.items.iter().find(|i| i.info.family == fam).and_then(|i| i.probe.clone());
        let current = self.targets[&fam].clone();
        let mut chosen = None;
        let list = formats::targets(fam);
        let mut groups: Vec<Group> = Vec::new();
        for (f, _) in &list {
            if !groups.contains(&f.group) {
                groups.push(f.group);
            }
        }
        for g in groups {
            ui.add_space(4.0);
            ui.label(RichText::new(g.label()).font(font_semibold(12.5)).color(p.text_muted));
            ui.add_space(2.0);
            let in_group: Vec<_> = list.iter().filter(|(f, _)| f.group == g).collect();
            for pair in in_group.chunks(2) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let w = (ui.available_width() - 6.0) / 2.0;
                    for (f, _) in pair {
                        let fid = fidelity(fam, f.id, probe.as_ref(), self.max_video);
                        if target_cell(ui, f, fid, current == f.id, w).clicked() {
                            chosen = Some(f.id);
                        }
                    }
                });
            }
        }
        if let Some(t) = chosen {
            self.set_target(fam, t);
            self.preset = None;
        }
        ui.add_space(12.0);
        self.option_controls(ui, fam);
    }

    fn office_card(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        ui.add_space(4.0);
        widgets::tonal_frame(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::DOWNLOAD_SIMPLE).font(font(20.0)).color(p.primary));
                ui.label(RichText::new("Falta um componente").font(font_semibold(14.0)));
            });
            ui.add(
                egui::Label::new(RichText::new("Documentos e apresentações do Office usam o LibreOffice (cerca de 190 MB, baixado uma vez).").font(font(12.5)))
                    .wrap(),
            );
            ui.add_space(6.0);
            let label = if self.installer.fetching() { "Buscando…" } else { "Baixar o componente" };
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::DOWNLOAD_SIMPLE), label, 34.0, !self.installer.busy()).clicked() {
                self.installer.request_module(ui.ctx(), convert::office::ENGINE_MODULE, "Documentos do Office");
            }
        });
        ui.add_space(4.0);
    }

    fn option_controls(&mut self, ui: &mut egui::Ui, fam: Family) {
        let target = self.targets[&fam].clone();
        let fmt = formats::format(&target);
        let lossless_target = matches!(target.as_str(), "flac" | "alac" | "wav" | "aiff" | "png" | "webp" | "bmp" | "tiff" | "tga" | "qoi" | "srt" | "vtt" | "txt" | "md" | "html" | "rtf" | "mkv");
        ui.label(widgets::title("Opções", 17.0));
        ui.add_space(4.0);
        match fam {
            Family::Text | Family::Spreadsheet => {
                if let Some(f) = fmt {
                    ui.label(widgets::muted(ui, f.desc));
                }
                ui.add_space(4.0);
                ui.label(widgets::muted(
                    ui,
                    if fam == Family::Text {
                        "Títulos, listas, tabelas, negrito e links são mantidos. Imagens e endereços externos nunca são baixados."
                    } else {
                        "Valores, datas e todas as folhas são mantidos. Macros nunca são executadas nem copiadas."
                    },
                ));
                if fam == Family::Spreadsheet {
                    ui.add_space(8.0);
                    self.privacy_switch(ui, fam);
                }
                return;
            }
            Family::Ebook => {
                if let Some(f) = fmt {
                    ui.label(widgets::muted(ui, f.desc));
                }
                ui.add_space(4.0);
                let extra = match target.as_str() {
                    "pdf" | "docx" if self.office => "Paginado pelo LibreOffice, com a capa e as imagens.",
                    "pdf" | "docx" => "Sem o componente \"Documentos do Office\", só o texto.",
                    "mobi" => "Kindles atuais e o \"Enviar para o Kindle\" usam EPUB.",
                    _ => "",
                };
                ui.label(widgets::muted(
                    ui,
                    "Mantém capítulos, sumário, capa, imagens e links. Não aceita livros com DRM nem AZW3.",
                ));
                if !extra.is_empty() {
                    ui.add_space(4.0);
                    ui.label(widgets::muted(ui, extra));
                }
                return;
            }
            Family::Archive => {
                ui.label(RichText::new("Compactação").strong());
                let mut q = self.quality;
                if widgets::segmented(ui, &mut q, &[(Quality::Max, "Menor arquivo"), (Quality::Balanced, "Equilibrada"), (Quality::Small, "Mais rápida")]) {
                    self.quality = q;
                    let _ = core::settings::set("convert.quality", &(q as u8).to_string());
                }
                ui.add_space(8.0);
                if let Some(f) = fmt {
                    ui.label(widgets::muted(ui, f.desc));
                }
                ui.add_space(4.0);
                ui.label(widgets::muted(ui, "Os itens passam direto de um compactado para o outro, sem serem extraídos no disco. Atalhos e links simbólicos ficam de fora."));
                return;
            }
            _ => {}
        }
        if fam == Family::Pdf && target == "docx" {
            ui.label(RichText::new("Documento do Word").strong());
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                if widgets::switch(ui, &mut self.docx_headers).changed() {
                    let _ = core::settings::set_bool("convert.docx_headers", self.docx_headers);
                }
                ui.label("Cabeçalho e rodapé do Word");
            });
            ui.horizontal(|ui| {
                if widgets::switch(ui, &mut self.docx_images).changed() {
                    let _ = core::settings::set_bool("convert.docx_images", self.docx_images);
                }
                ui.label("Imagens e desenhos");
            });
            ui.add_space(6.0);
            ui.label(widgets::muted(
                ui,
                "Textos repetidos no alto e no pé das páginas viram cabeçalho e rodapé. Parágrafos, títulos, listas, tabelas, links, colunas e campos viram texto editável. PDF digitalizado precisa de \"Reconhecer texto\" no FiPDF antes.",
            ));
            return;
        }
        if fam.needs_office() && !matches!(target.as_str(), "png" | "jpg") {
            if let Some(f) = fmt {
                ui.label(widgets::muted(ui, f.desc));
            }
            ui.add_space(4.0);
            ui.label(widgets::muted(ui, "Convertido pelo LibreOffice, sem macros e sem acesso à internet. Fontes que faltam no computador são trocadas por outras de mesma largura quando possível."));
            ui.add_space(8.0);
            if target == "pdf" {
                ui.horizontal(|ui| {
                    if widgets::switch(ui, &mut self.pdfa).changed() {
                        let _ = core::settings::set_bool("convert.pdfa", self.pdfa);
                        self.preset = None;
                    }
                    ui.label("PDF/A para arquivamento");
                });
            }
            self.privacy_switch(ui, fam);
            return;
        }
        let pdf_pages = matches!(fam, Family::Pdf | Family::Presentation) && matches!(target.as_str(), "png" | "jpg");
        if !lossless_target || pdf_pages || matches!(fam, Family::Video) {
            ui.label(RichText::new(if pdf_pages { "Resolução das páginas" } else { "Qualidade" }).strong());
            let mut q = self.quality;
            let labels: [(Quality, &str); 3] = if pdf_pages {
                [(Quality::Max, "300 ppp"), (Quality::Balanced, "200 ppp"), (Quality::Small, "120 ppp")]
            } else {
                [(Quality::Max, "Máxima"), (Quality::Balanced, "Equilibrada"), (Quality::Small, "Menor arquivo")]
            };
            if widgets::segmented(ui, &mut q, &labels) {
                self.quality = q;
                let _ = core::settings::set("convert.quality", &(q as u8).to_string());
            }
            ui.add_space(8.0);
        }
        let video_out = video_out(fam, &target);
        if video_out || (matches!(fam, Family::Image | Family::Animation) && target != "ico") {
            ui.label(RichText::new("Tamanho máximo").strong());
            let opts: Vec<(u32, &str)> = if video_out {
                vec![(0, "Original"), (1080, "1080p"), (720, "720p"), (480, "480p")]
            } else {
                vec![(0, "Original"), (3840, "3840 px"), (1920, "1920 px"), (1080, "1080 px")]
            };
            let cur = if video_out { self.max_video } else { self.max_image };
            let mut s = if opts.iter().any(|o| o.0 == cur) { cur } else { 0 };
            if widgets::segmented(ui, &mut s, &opts) {
                if video_out {
                    self.max_video = s;
                } else {
                    self.max_image = s;
                }
                self.preset = None;
            }
            ui.add_space(8.0);
        }
        if matches!(fam, Family::Video | Family::Audio) && target != "gif" {
            self.privacy_switch(ui, fam);
        }
        if matches!(fam, Family::Image | Family::Animation) {
            ui.label(widgets::muted(ui, "Dados da câmera e localização (GPS) das fotos nunca vão para o arquivo convertido."));
            ui.add_space(4.0);
        }
        if matches!(fam, Family::Image | Family::Animation) && target == "pdf" {
            ui.horizontal(|ui| {
                if widgets::switch(ui, &mut self.merge_pdf).changed() {
                    let _ = core::settings::set_bool("convert.merge", self.merge_pdf);
                }
                ui.label("Juntar as imagens num PDF só");
            });
        }
        if let Some(f) = fmt {
            ui.add_space(6.0);
            ui.label(widgets::muted(ui, f.desc));
        }
    }

    fn privacy_switch(&mut self, ui: &mut egui::Ui, fam: Family) {
        ui.horizontal(|ui| {
            if widgets::switch(ui, &mut self.strip_metadata).changed() {
                let _ = core::settings::set_bool("convert.strip", self.strip_metadata);
            }
            ui.label("Remover dados pessoais");
        });
        let hint = match fam {
            Family::Video | Family::Audio => "Título, artista, comentários, data e local da gravação.",
            Family::Spreadsheet => "Autor e comentários das células.",
            _ => "Autor, comentários e histórico de revisões (as alterações pendentes são aceitas).",
        };
        ui.label(widgets::muted(ui, hint));
        ui.add_space(4.0);
    }

    fn footer(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        ui.label(RichText::new("Salvar em").strong());
        ui.horizontal(|ui| {
            let mut same = self.same_folder;
            if widgets::segmented(ui, &mut same, &[(true, "Pasta do original"), (false, "Outra pasta")]) {
                self.same_folder = same;
                let _ = core::settings::set_bool("convert.same_folder", same);
                if !same && self.folder.is_none() {
                    self.pick_folder();
                }
            }
        });
        if !self.same_folder {
            ui.horizontal(|ui| {
                let label = self.folder.as_ref().map(|f| f.display().to_string()).unwrap_or_else(|| "Nenhuma pasta escolhida".into());
                if widgets::button_small(ui, BtnKind::Text, Some(icons::FOLDER_OPEN), "Escolher").clicked() {
                    self.pick_folder();
                }
                ui.add(egui::Label::new(widgets::muted(ui, &label)).truncate());
            });
        }
        ui.add_space(10.0);
        let pending = self.items.iter().filter(|i| i.pending()).count();
        if self.busy {
            let stopping = self.cancel.load(Ordering::SeqCst);
            if widgets::button_sized(ui, BtnKind::Outlined, Some(icons::STOP), if stopping { "Parando…" } else { "Parar" }, 48.0, !stopping).clicked() {
                self.cancel.store(true, Ordering::SeqCst);
            }
        } else {
            let label = match pending {
                0 => "Converter".to_string(),
                1 => "Converter 1 arquivo".to_string(),
                n => format!("Converter {n} arquivos"),
            };
            let probing = self.items.iter().any(|i| i.probing);
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::ARROWS_EXCHANGE), &label, 48.0, pending > 0 && !probing).clicked() {
                let ctx = ui.ctx().clone();
                self.start(&ctx);
            }
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::SHIELD_CHECK).font(font(15.0)).color(p.success));
            ui.label(RichText::new("Conversão isolada · o original não é alterado").size(12.0).color(p.text_muted));
        });
    }

    fn pick_folder(&mut self) {
        if let Some(d) = rfd::FileDialog::new().set_title("Salvar as conversões em").pick_folder() {
            let _ = core::settings::set("convert.folder", &d.to_string_lossy());
            self.folder = Some(d);
        } else if self.folder.is_none() {
            self.same_folder = true;
        }
    }

    fn options_dialog(&mut self, ctx: &egui::Context) {
        let mut open = self.options_open;
        let mut menu = self.context_menu;
        let mut menu_changed = false;
        filume_ui::options::show(ctx, &mut open, APP_TITLE, |ui| {
            let p = theme::palette(ui.ctx());
            ui.label(RichText::new("Explorador de Arquivos").font(font(13.0)).strong().color(p.primary));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(cfg!(windows), |ui| {
                    if widgets::switch(ui, &mut menu).changed() {
                        menu_changed = true;
                    }
                });
                ui.label(SHELL_LABEL);
            });
            ui.label(widgets::muted(
                ui,
                if cfg!(windows) {
                    "Botão direito em vídeos, músicas, imagens, PDFs e documentos. No Windows 11 fica em \"Mostrar mais opções\". Vários arquivos selecionados entram juntos na mesma janela. Só para o seu usuário, sem administrador."
                } else {
                    "Disponível no Windows."
                },
            ));
            ui.add_space(10.0);
            ui.label(RichText::new("Segurança").font(font(13.0)).strong().color(p.primary));
            ui.add_space(4.0);
            for t in [
                "Programas, scripts e atalhos são recusados, mesmo com a extensão trocada.",
                "Cada arquivo é aberto por um processo separado, com memória limitada, sem permissão para gravar fora de uma pasta temporária e sem poder abrir outros programas.",
                "O resultado é conferido (duração, tamanho, páginas) antes de ir para a pasta de destino. Nada é sobrescrito: se o nome já existe, ganha (2), (3)…",
            ] {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(icons::CHECK).color(p.success));
                    ui.label(t);
                });
            }
            ui.add_space(10.0);
            ui.label(RichText::new("Motores").font(font(13.0)).strong().color(p.primary));
            ui.add_space(4.0);
            let line = |ui: &mut egui::Ui, ok: bool, name: &str, detail: &str| {
                ui.horizontal(|ui| {
                    let (i, c) = if ok { (icons::CHECK_CIRCLE, p.success) } else { (icons::WARNING_CIRCLE, p.warning) };
                    ui.label(RichText::new(i).font(font(17.0)).color(c));
                    ui.label(RichText::new(name).strong());
                    ui.add(egui::Label::new(widgets::muted(ui, detail)).truncate());
                });
            };
            match media::engine() {
                Ok(()) => line(ui, true, "Áudio e vídeo", "FFmpeg instalado"),
                Err(e) => line(ui, false, "Áudio e vídeo", &e),
            }
            match core::pdf_init() {
                Ok(_) => line(ui, true, "PDF", "PDFium instalado"),
                Err(e) => line(ui, false, "PDF", &e),
            }
        });
        self.options_open = open;
        if menu_changed {
            match core::assoc::shell_verb(SHELL_EXTS, SHELL_VERB, SHELL_LABEL, menu) {
                Ok(()) => {
                    self.context_menu = menu;
                    let _ = core::settings::set_bool("convert.context_menu", menu);
                    self.toasts.success(if menu { "Pronto: clique com o botão direito num arquivo." } else { "Removido do menu de contexto." });
                }
                Err(e) => self.toasts.error(format!("Não foi possível mudar o menu de contexto: {e}")),
            }
        }
    }
}

enum CardAct {
    Remove,
    Retry,
    Select,
}

fn target_cell(ui: &mut egui::Ui, f: &formats::Format, fid: Fidelity, selected: bool, w: f32) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 46.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
    let bg = if selected { p.secondary_container } else { theme::mix(p.surface_low, p.surface_high, hover) };
    ui.painter().rect_filled(rect, CornerRadius::same(12), bg);
    if selected {
        ui.painter().rect_stroke(rect, CornerRadius::same(12), Stroke::new(1.5_f32, p.primary), egui::StrokeKind::Inside);
    }
    let fg = if selected { p.on_secondary_container } else { p.text };
    ui.painter().text(rect.left_top() + Vec2::new(12.0, 8.0), Align2::LEFT_TOP, f.name, font_semibold(13.5), fg);
    let (txt, col) = match fid {
        Fidelity::Lossless => ("sem perda", p.success),
        Fidelity::Lossy => ("com perda", p.text_muted),
        Fidelity::Rebuild => ("reconstrução", p.warning),
    };
    ui.painter().text(rect.left_bottom() + Vec2::new(12.0, -8.0), Align2::LEFT_BOTTOM, txt, font(11.5), col);
    resp.on_hover_text(f.desc).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Como a conversão fica, contando a redução de resolução escolhida.
fn fidelity(fam: Family, target: &str, probe: Option<&convert::media::Probe>, max_video: u32) -> Fidelity {
    let f = convert::fidelity_for(fam, target, probe);
    match probe {
        Some(p) if f == Fidelity::Lossless && video_out(fam, target) && max_video > 0 && p.width.min(p.height) > max_video => Fidelity::Lossy,
        _ => f,
    }
}

fn item_card(ui: &mut egui::Ui, it: &Item, target: &str, busy: bool, max_video: u32) -> Option<CardAct> {
    let p = theme::palette(ui.ctx());
    let mut act = None;
    let fmt = formats::format(target);
    let fid = fidelity(it.info.family, target, it.probe.as_ref(), max_video);
    let accent = match &it.state {
        State::Done(_) => p.success,
        State::Failed(_) => p.danger,
        _ => p.primary,
    };
    let r = widgets::tonal_frame(&p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(13), theme::mix(p.surface, accent, 0.2));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, family_icon(it.info.family), font(22.0), accent);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let running = matches!(it.state, State::Running(_));
                    if !running && !busy && widgets::icon_button_sized(ui, icons::X, "Tirar da fila", 26.0, None).clicked() {
                        act = Some(CardAct::Remove);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(file_name(&it.info.path)).font(font_semibold(14.5))).truncate());
                    });
                });
                let mut meta = format!("{} · {}", it.info.format, core::human_size(it.info.size));
                if let Some(pr) = &it.probe {
                    meta.push_str(" · ");
                    meta.push_str(&probe_summary(pr));
                } else if it.probing {
                    meta.push_str(" · lendo…");
                }
                ui.add(egui::Label::new(RichText::new(meta).size(12.5).color(p.text_muted)).truncate());
                if let Some(w) = &it.info.warning {
                    ui.label(RichText::new(format!("{}  {w}", icons::WARNING)).size(12.5).color(p.warning));
                }
                match &it.state {
                    State::Waiting | State::Cancelled => {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(icons::ARROW_RIGHT).color(p.text_muted));
                            let name = fmt.map(|f| f.name).unwrap_or(target);
                            let (t, c) = match fid {
                                Fidelity::Lossless => ("sem perda", p.success),
                                Fidelity::Lossy => ("com perda", p.text_muted),
                                Fidelity::Rebuild => ("reconstrução", p.warning),
                            };
                            if ui.add(egui::Label::new(RichText::new(name).strong().color(p.primary)).sense(Sense::click())).on_hover_text("Trocar o destino no painel ao lado").clicked() {
                                act = Some(CardAct::Select);
                            }
                            ui.label(RichText::new(t).size(12.0).color(c));
                            if matches!(it.state, State::Cancelled) {
                                ui.label(RichText::new("· interrompido").size(12.0).color(p.text_muted));
                            }
                        });
                    }
                    State::Running(f) => {
                        ui.add_space(2.0);
                        widgets::linear_progress(ui, if *f > 0.0 { Some(*f) } else { None });
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
                    }
                    State::Done(d) => {
                        for f in &d.files {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(icons::CHECK_CIRCLE).color(p.success));
                                let size = std::fs::metadata(f).map(|m| core::human_size(m.len())).unwrap_or_default();
                                ui.add(egui::Label::new(RichText::new(format!("{}  ·  {size}", file_name(f))).strong()).truncate());
                            });
                        }
                        let mut notes = d.notes.clone();
                        if !d.check.is_empty() {
                            notes.push(d.check.clone());
                        }
                        if !notes.is_empty() {
                            ui.label(RichText::new(notes.join(" ")).size(12.0).color(p.text_muted));
                        }
                        ui.horizontal(|ui| {
                            if d.files.len() == 1 && widgets::button_small(ui, BtnKind::Tonal, Some(icons::ARROW_SQUARE_OUT), "Abrir").clicked() {
                                let _ = core::shell::open(&d.files[0]);
                            }
                            if let Some(f) = d.files.first() {
                                if widgets::button_small(ui, BtnKind::Text, Some(icons::FOLDER_OPEN), "Mostrar na pasta").clicked() {
                                    let _ = core::shell::reveal(f);
                                }
                            }
                        });
                    }
                    State::Failed(e) => {
                        ui.label(RichText::new(format!("{}  {}", icons::WARNING_CIRCLE, capitalize(e))).size(12.5).color(p.danger));
                        if !busy && widgets::button_small(ui, BtnKind::Text, Some(icons::ARROWS_CLOCKWISE), "Tentar de novo").clicked() {
                            act = Some(CardAct::Retry);
                        }
                    }
                }
            });
        });
    });
    let _ = r;
    act
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

impl eframe::App for ConvApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        chrome::clear_color()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        chrome::frame(ctx);
        chrome::paint_background(ctx);
        self.poll();
        let forwarded = instance::take();
        if !forwarded.is_empty() {
            self.add(ctx, forwarded);
        }
        let p = theme::palette(ctx);
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            self.add(ctx, dropped);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O)) {
            self.pick_files(ctx);
        }
        let clear = egui::Frame::new().fill(Color32::TRANSPARENT);
        egui::TopBottomPanel::top("caption")
            .exact_height(56.0)
            .show_separator_line(false)
            .frame(clear.inner_margin(egui::Margin { left: 18, right: 0, top: 10, bottom: 0 }))
            .show(ctx, |ui| {
                let r = ui.max_rect();
                chrome::drag_region(ui, r, "caption");
                ui.horizontal(|ui| {
                    filume_ui::brand(ui, self.logo.as_ref(), APP_TITLE, "Conversor de arquivos");
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        ui.add_space(4.0);
                        chrome::caption_buttons(ui);
                        ui.add_space(8.0);
                        if widgets::icon_button(ui, icons::GEAR_SIX, "Opções").clicked() {
                            self.options_open = true;
                        }
                    });
                });
            });

        egui::SidePanel::right("panel")
            .exact_width(PANEL_W)
            .resizable(false)
            .show_separator_line(false)
            .frame(clear.inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.layer)
                    .stroke(Stroke::new(1.0_f32, p.outline_soft))
                    .corner_radius(CornerRadius::same(24))
                    .inner_margin(egui::Margin::symmetric(18, 16))
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        let footer_h = if self.same_folder { 198.0 } else { 232.0 };
                        let body_h = (ui.available_height() - footer_h).max(120.0);
                        egui::ScrollArea::vertical().max_height(body_h).min_scrolled_height(body_h).auto_shrink([false, false]).show(ui, |ui| {
                            ui.set_max_width(ui.available_width() - 8.0);
                            self.panel(ui);
                        });
                        ui.add_space(10.0);
                        self.footer(ui);
                    });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 12, right: 12, top: 0, bottom: 12 }))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.layer)
                    .stroke(Stroke::new(1.0_f32, p.outline_soft))
                    .corner_radius(CornerRadius::same(24))
                    .inner_margin(egui::Margin::symmetric(22, 18))
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        self.queue(ui);
                    });
            });

        self.options_dialog(ctx);
        self.installer.show(ctx);
        if let Some(f) = self.installer.poll() {
            use filume_ui::modules_ui::Finished;
            self.office = convert::office::available();
            match f {
                Finished::Done(_) if self.office => self.toasts.success("Componente instalado. Já dá para converter documentos do Office."),
                Finished::Done(_) => {}
                Finished::Cancelled => self.toasts.info("Download cancelado. Ele continua de onde parou na próxima vez."),
                Finished::Failed(e) => self.toasts.error(e),
            }
        }
        filume_ui::drop_overlay_ex(ctx, "Solte para converter", "Os arquivos entram na fila");
        self.toasts.show(ctx);
    }
}

fn main() -> eframe::Result<()> {
    // o mesmo executável faz o trabalho pesado, isolado (ver convert::worker)
    if convert::worker::is_worker() {
        convert::worker::worker_main();
    }
    filume_ui::install_crash_handler("FiConverter");
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).filter(|a| !a.as_os_str().to_string_lossy().starts_with("--")).collect();
    // menu de contexto: um processo por arquivo; só o primeiro abre a janela
    let role = instance::elect(&args);
    if matches!(role, instance::Role::Forwarded) {
        return Ok(());
    }
    let primary = matches!(role, instance::Role::Primary(_));
    let r = filume_ui::run(
        filume_ui::WindowSpec {
            app_id: "ficonverter",
            title: APP_TITLE,
            icon_png: filume_ui::LOGO_CONVERT_PNG,
            size: [1120.0, 740.0],
            min_size: [820.0, 540.0],
        },
        move |cc| {
            instance::attach(&cc.egui_ctx);
            ConvApp::new(cc, args)
        },
    );
    if primary {
        instance::release();
    }
    drop(role);
    r
}
