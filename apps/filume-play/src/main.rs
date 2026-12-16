//! FiPlay — player de vídeo do ecossistema FiLume, com as ferramentas rápidas
//! (Dividir, Comprimir, legendas automáticas). O editor de vídeo é outro app,
//! o FiMotion; o botão "Editar" abre o vídeo nele.
//!
//! O motor (libmpv, no núcleo C++) decodifica, toca o áudio e desenha cada
//! quadro no tamanho da área do vídeo; a interface (egui) mostra o quadro numa
//! textura e desenha os controles por cima, que somem sozinhos durante a
//! reprodução.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod autosub;
mod split;
mod compress;

use egui::{Align, Align2, Color32, CornerRadius, Key, Layout, Modifiers, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use filume_core::video::{self as vid, format_time, Chapter, Player, State, Track, TrackKind};
use filume_core::{self as core, Kind};
use filume_ui::modules_ui::{Finished as InstallFinished, Installer};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{chrome, icons, theme, theme::font, theme::font_semibold, Toasts};
use std::path::{Path, PathBuf};
use std::time::Duration;

const APP_TITLE: &str = "FiPlay";
const APP_ID: &str = "filume.video";
/// O editor de vídeo (outro app do ecossistema).
const MOTION_ID: &str = "filume.motion";
const MOTION_MODULE: &str = "fimotion";
/// Projetos do editor (abertos no FiMotion).
const MOTION_PROJECT_EXT: &str = "fimotion";
const CAPTION_H: f32 = 48.0;
const PLAYLIST_W: f32 = 300.0;
/// Tempo parado até os controles sumirem (s).
const HIDE_AFTER: f64 = 2.6;
const SPEEDS: [f64; 9] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0];
const SUB_EXTS: [&str; 6] = ["srt", "ass", "ssa", "vtt", "sub", "sup"];

/// Recurso do ícone do primeiro formato de VIDEO_TYPES (ver app.rc).
const VIDEO_ICON_BASE: i32 = 10;

/// Formatos de vídeo que o FiPlay oferece abrir pelo Explorador.
const VIDEO_TYPES: [(&str, &str); 15] = [
    (".mp4", "Vídeo MP4"),
    (".m4v", "Vídeo M4V"),
    (".mkv", "Vídeo Matroska"),
    (".webm", "Vídeo WebM"),
    (".avi", "Vídeo AVI"),
    (".mov", "Vídeo QuickTime"),
    (".wmv", "Vídeo do Windows Media"),
    (".flv", "Vídeo Flash"),
    (".mpg", "Vídeo MPEG"),
    (".mpeg", "Vídeo MPEG"),
    (".3gp", "Vídeo 3GP"),
    (".ts", "Vídeo MPEG-TS"),
    (".m2ts", "Vídeo MPEG-TS"),
    (".mts", "Vídeo MPEG-TS"),
    (".ogv", "Vídeo Ogg"),
];

fn assoc_specs() -> Vec<core::assoc::Spec<'static>> {
    VIDEO_TYPES
        .iter()
        .enumerate()
        .map(|(i, (ext, name))| core::assoc::Spec {
            ext,
            // um ProgID por extensão: o Explorador mostra o nome certo de cada tipo.
            // O nome continua o do tempo em que o player era o FiMotion: assim a
            // escolha de app padrão que o usuário já fez continua valendo
            progid: Box::leak(format!("FiLume.FiMotion{ext}").into_boxed_str()),
            app_name: APP_TITLE,
            type_name: name,
            description: "Assistir a vídeos",
            // ícone próprio de cada formato: recursos 10.. do app.rc (mesma ordem)
            icon: VIDEO_ICON_BASE + i as i32,
        })
        .collect()
}

/// Situação da associação somando todos os formatos de vídeo.
#[derive(Clone, Default)]
struct AssocSummary {
    registered: bool,
    defaults: usize,
    total: usize,
    /// Formatos cujo padrão veio do "Abrir com > Procurar" (ícone do app).
    open_with: Vec<&'static str>,
}

fn assoc_summary() -> AssocSummary {
    let specs = assoc_specs();
    let mut a = AssocSummary { total: specs.len(), ..Default::default() };
    for (i, s) in specs.iter().enumerate() {
        let st = core::assoc::state(s);
        if i == 0 {
            a.registered = st.registered;
        }
        if st.is_default {
            a.defaults += 1;
        }
        if st.via_open_with {
            a.open_with.push(s.ext);
        }
    }
    a
}

/// Uma vez só: assume o registro de vídeo de versões anteriores. O player já
/// se chamou FiVideo (ProgIDs FiLume.FiVideo.*), depois FiMotion, nome que
/// hoje é do editor, e depois FiVID (até a V1.1). Os ProgIDs FiLume.FiMotion.* continuam (são os de
/// `assoc_specs`, para não desfazer o app padrão escolhido pelo usuário); o
/// que muda é o executável, o nome do app e a entrada nas Configurações.
fn migrate_assoc() {
    const DONE: &str = "video.assoc_fiplay";
    if core::settings::get_bool(DONE, false) {
        return;
    }
    if core::assoc::supported() {
        let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
        let mut migrated = false;
        for (s, (ext, name)) in assoc_specs().iter().zip(VIDEO_TYPES.iter()) {
            let fivideo = format!("FiLume.FiVideo{ext}");
            let old = core::assoc::Spec { ext, progid: &fivideo, app_name: "FiVideo", type_name: name, description: "", icon: s.icon };
            if core::assoc::state(&old).registered {
                core::assoc::unregister_exe(&old, &dir.join("FiVideo.exe").display().to_string());
                migrated = true;
            }
            for prev in ["FiMotion", "FiVID"] {
                let old = core::assoc::Spec { app_name: prev, ..*s };
                let st = core::assoc::state(&old);
                if st.registered && !st.current_exe {
                    // apaga também "Aplicativos padrão > FiMotion/FiVID"; o ProgID volta já abaixo
                    core::assoc::unregister_exe(&old, &dir.join(format!("{prev}.exe")).display().to_string());
                    migrated = true;
                }
            }
        }
        if migrated {
            for s in assoc_specs() {
                let _ = core::assoc::register(&s);
            }
            let _ = core::settings::set_bool("video.assoc", true);
            apply_thumbnails();
        }
    }
    let _ = core::settings::set_bool(DONE, true);
}

/// Miniaturas no Explorador: true = quadro do vídeo; false = ícone do formato.
fn thumbs_frame() -> bool {
    core::settings::get("video.thumbs").as_deref() == Some("frame")
}

fn apply_thumbnails() {
    let frame = thumbs_frame();
    for s in assoc_specs() {
        core::assoc::thumbnails(&s, frame);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Repeat {
    Off,
    One,
    All,
}

impl Repeat {
    fn next(self) -> Repeat {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }
    fn key(self) -> &'static str {
        match self {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        }
    }
    fn from_key(k: &str) -> Repeat {
        match k {
            "all" => Repeat::All,
            "one" => Repeat::One,
            _ => Repeat::Off,
        }
    }
    fn icon(self) -> &'static str {
        match self {
            Repeat::Off => icons::REPEAT_OFF,
            Repeat::All => icons::REPEAT,
            Repeat::One => icons::REPEAT_ONCE,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Repeat::Off => "Repetir: desligado",
            Repeat::All => "Repetir: a lista toda",
            Repeat::One => "Repetir: este vídeo",
        }
    }
}

/// Chave das preferências com a posição salva de um arquivo.
fn resume_key(path: &Path) -> String {
    // FNV-1a do caminho: a chave fica curta e sem caracteres especiais
    let mut h: u64 = 0xcbf29ce484222325;
    for b in path.to_string_lossy().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("video.resume.{h:016x}")
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

fn is_subtitle(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| SUB_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Velocidade no formato brasileiro ("1,5×").
fn speed_label(s: f64) -> String {
    let t = format!("{s:.2}");
    let t = t.trim_end_matches('0').trim_end_matches('.');
    format!("{}×", t.replace('.', ","))
}

struct VideoApp {
    logo: Option<egui::TextureHandle>,
    engine: Result<PathBuf, String>,
    player: Option<Player>,
    /// Quadro atual na GPU.
    tex: Option<egui::TextureHandle>,
    frame_serial: u64,
    buf: Vec<u8>,
    st: State,

    playlist: Vec<PathBuf>,
    current: Option<usize>,
    tracks: Vec<Track>,
    chapters: Vec<Chapter>,
    tracks_serial: u32,
    file_serial: u32,
    end_serial: u32,
    was_eof: bool,
    media_title: String,

    repeat: Repeat,
    fullscreen: bool,
    playlist_open: bool,
    options_open: bool,
    keys_open: bool,
    show_remaining: bool,
    /// Último movimento do ponteiro (para esconder os controles).
    last_activity: f64,
    last_pointer: Option<Pos2>,
    /// Posição sendo arrastada na barra de tempo.
    scrub: Option<f64>,
    last_scrub_seek: f64,
    /// Mensagem breve sobre o vídeo ("Volume 80%").
    osd: Option<(String, f64)>,
    /// Posição a retomar assim que o arquivo carregar.
    resume_at: Option<f64>,
    last_save: f64,
    /// Posição vertical das legendas aplicada (sobe quando os controles aparecem).
    sub_pos: i32,
    toasts: Toasts,
    title_shown: String,
    assoc: Option<(f64, AssocSummary)>,
    recents: Vec<core::Recent>,
    autosub: autosub::AutoSub,
    /// Painel "Dividir vídeo" (aberto).
    split: Option<split::SplitPanel>,
    compress: Option<compress::CompressPanel>,
    /// Visualização simples: aberto com um arquivo (duplo clique, "Abrir
    /// com"). Só o vídeo e os controles de reprodução; o restante do FiPlay
    /// (ferramentas, lista, opções, registro no Windows) só é preparado quando
    /// o usuário pede "Abrir no FiPlay".
    simple: bool,
    /// Motor e player chegando da thread de partida.
    boot: Option<std::sync::mpsc::Receiver<(Result<PathBuf, String>, Option<Result<Player, String>>)>>,
    /// Arquivos pedidos antes de o motor ficar pronto.
    boot_args: Vec<PathBuf>,
    /// Baixa o FiMotion quando o usuário pede "Editar" e ele não está instalado.
    motion_installer: Installer,
    /// O que abrir no FiMotion quando o download terminar.
    motion_wait: Option<Vec<PathBuf>>,
    /// Projeto do FiMotion pedido aqui (solto na janela), a repassar a ele.
    project_pending: Option<PathBuf>,
}

impl VideoApp {
    fn new(cc: &eframe::CreationContext<'_>, mut args: Vec<PathBuf>) -> VideoApp {
        let ctx = cc.egui_ctx.clone();
        // "--completo" força a interface inteira mesmo abrindo um arquivo
        let forced_full = args.iter().any(|a| a.as_os_str() == "--completo");
        args.retain(|a| a.as_os_str() != "--completo");
        let simple = !args.is_empty() && !forced_full;
        // o motor (libmpv, uma DLL grande) carrega numa thread: a janela aparece
        // na hora e o vídeo entra assim que o motor fica pronto
        let (boot_tx, boot_rx) = std::sync::mpsc::channel();
        {
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let engine = core::perf::timed("carregar libmpv", vid::engine);
                let player = engine.as_ref().ok().map(|_| {
                    let hw = core::settings::get_bool("video.hwdec", true);
                    let mut opts: Vec<(&str, &str)> = Vec::new();
                    if !hw {
                        opts.push(("hwdec", "no"));
                    }
                    let ao = std::env::var("FIVIDEO_AO").ok();
                    if let Some(a) = &ao {
                        // testes sem placa de som
                        opts.push(("ao", a.as_str()));
                    }
                    core::perf::timed("iniciar o player", || Player::new(&opts)).map(|mut p| {
                        let c = ctx.clone();
                        p.on_wake(move || c.request_repaint());
                        let vol = core::settings::get("video.volume").and_then(|v| v.parse::<f64>().ok()).unwrap_or(100.0);
                        let _ = p.set_volume(vol);
                        p
                    })
                });
                let _ = boot_tx.send((engine, player));
                ctx.request_repaint();
            });
        }
        let toasts = Toasts::default();
        let mut app = VideoApp {
            logo: filume_ui::texture_from_png(&ctx, "logo-video", filume_ui::LOGO_VIDEO_PNG),
            engine: Ok(PathBuf::new()),
            player: None,
            boot: Some(boot_rx),
            boot_args: Vec::new(),
            tex: None,
            frame_serial: 0,
            buf: Vec::new(),
            st: State::default(),
            playlist: Vec::new(),
            current: None,
            tracks: Vec::new(),
            chapters: Vec::new(),
            tracks_serial: 0,
            file_serial: 0,
            end_serial: 0,
            was_eof: false,
            media_title: String::new(),
            repeat: Repeat::from_key(&core::settings::get("video.repeat").unwrap_or_default()),
            fullscreen: false,
            playlist_open: false,
            options_open: false,
            keys_open: false,
            show_remaining: false,
            last_activity: 0.0,
            last_pointer: None,
            scrub: None,
            last_scrub_seek: 0.0,
            osd: None,
            resume_at: None,
            last_save: 0.0,
            sub_pos: 100,
            toasts,
            title_shown: String::new(),
            assoc: None,
            recents: Vec::new(),
            autosub: autosub::AutoSub::default(),
            split: None,
            compress: None,
            motion_installer: Installer::default(),
            motion_wait: None,
            project_pending: None,
            simple,
        };
        // antes de tudo, mesmo na visualização simples: quem chega aqui pela
        // primeira vez pode ter vindo de um duplo clique repassado pelo FiMotion
        migrate_assoc();
        if !simple {
            app.full_init();
        }
        if !args.is_empty() {
            app.open(args, true);
        }
        app
    }

    /// Recebe o motor carregado na thread de partida e abre o que esperava.
    fn poll_boot(&mut self) {
        let Some(rx) = &self.boot else { return };
        let (engine, player) = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(_) => (Err("o motor de vídeo falhou ao carregar".to_string()), None),
        };
        self.boot = None;
        self.engine = engine;
        self.player = match player {
            Some(Ok(p)) => Some(p),
            Some(Err(e)) => {
                self.toasts.error(format!("Não foi possível iniciar o motor de vídeo: {e}"));
                None
            }
            None => None,
        };
        let args = std::mem::take(&mut self.boot_args);
        if !args.is_empty() {
            self.open(args, true);
        }
        core::perf::mark("FiPlay: motor pronto");
    }

    /// O que só a interface completa usa: manutenção do registro no Windows e
    /// a lista de recentes.
    fn full_init(&mut self) {
        core::perf::timed("FiPlay: preparar a interface completa", || {
            // a pasta portátil pode ter mudado de lugar, ou os ícones dos formatos
            // serem de uma versão anterior: reaponta o registro em silêncio
            if core::assoc::supported() && core::settings::get_bool("video.assoc", false) {
                for s in assoc_specs() {
                    let st = core::assoc::state(&s);
                    if st.registered && (!st.current_exe || !st.current_icon) {
                        let _ = core::assoc::register(&s);
                    }
                }
                // sem isto o Explorador mostra um quadro do vídeo no lugar do ícone
                apply_thumbnails();
            }
            });
        self.refresh_recents();
    }

    /// "Editar": abre o vídeo atual (ou um projeto vazio) no FiMotion, o
    /// editor; se ele ainda não estiver instalado, oferece o download.
    fn open_editor(&mut self, ctx: &egui::Context) {
        if let Some(p) = &self.player {
            let _ = p.set_pause(true);
        }
        if self.fullscreen {
            self.set_fullscreen(ctx, false);
        }
        let mut args = Vec::new();
        if let Some(v) = self.current.and_then(|i| self.playlist.get(i)).cloned() {
            args.push(PathBuf::from("--editar"));
            args.push(v);
        }
        self.launch_motion(ctx, args);
    }

    fn launch_motion(&mut self, ctx: &egui::Context, args: Vec<PathBuf>) {
        if core::app(MOTION_ID).is_some_and(|a| a.available) {
            if let Err(e) = core::launch_app(MOTION_ID, &args) {
                self.toasts.error(format!("Não foi possível abrir o FiMotion: {e}"));
            }
        } else {
            self.motion_wait = Some(args);
            self.motion_installer.request_module(ctx, MOTION_MODULE, "FiMotion — editor de vídeo");
        }
    }

    fn poll_motion_installer(&mut self, ctx: &egui::Context) {
        if let Some(f) = self.motion_installer.poll() {
            match f {
                InstallFinished::Done(_) => {
                    if let Some(args) = self.motion_wait.take() {
                        self.launch_motion(ctx, args);
                    }
                }
                InstallFinished::Cancelled => self.motion_wait = None,
                InstallFinished::Failed(e) => {
                    self.motion_wait = None;
                    self.toasts.error(e);
                }
            }
        }
        self.motion_installer.show(ctx);
    }

    /// "Abrir no FiPlay": sai da visualização simples sem parar o vídeo.
    fn leave_simple(&mut self) {
        if self.simple {
            self.simple = false;
            self.full_init();
        }
    }

    fn refresh_recents(&mut self) {
        self.recents = core::recents::list().into_iter().filter(|r| r.app_id == APP_ID || r.kind == Kind::Video).take(8).collect();
    }

    fn loaded(&self) -> bool {
        self.current.is_some()
    }

    // ------------------------------------------------------------ arquivos

    /// Acrescenta arquivos à lista; `play` começa pelo primeiro deles.
    fn open(&mut self, mut paths: Vec<PathBuf>, play: bool) {
        // projeto do editor: vai para o FiMotion em vez de tocar
        let is_project = |p: &PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(MOTION_PROJECT_EXT));
        if let Some(pr) = paths.iter().find(|p| is_project(p)).cloned() {
            paths.retain(|p| !is_project(p));
            self.project_pending = Some(pr);
            if paths.is_empty() {
                return;
            }
        }
        if self.boot.is_some() {
            // o motor ainda está carregando: abre assim que ficar pronto
            if self.boot_args.is_empty() {
                if let Some(f) = paths.iter().find(|p| !p.is_dir() && !is_subtitle(p)) {
                    self.media_title = file_name(f);
                }
            }
            self.boot_args.extend(paths);
            return;
        }
        let mut subs = Vec::new();
        let mut media = Vec::new();
        for p in paths {
            if p.is_dir() {
                media.extend(folder_media(&p));
            } else if is_subtitle(&p) {
                subs.push(p);
            } else {
                media.push(p);
            }
        }
        if !media.is_empty() {
            let first = self.playlist.len();
            self.playlist.extend(media);
            if play || self.current.is_none() {
                self.play_index(first);
            } else {
                let n = self.playlist.len() - first;
                self.toasts.info(if n == 1 { "1 arquivo adicionado à lista".to_string() } else { format!("{n} arquivos adicionados à lista") });
            }
        }
        for s in subs {
            match (&self.player, self.current) {
                (Some(p), Some(_)) => match p.add_subtitle(&s) {
                    Ok(()) => self.osd(format!("Legenda: {}", file_name(&s))),
                    Err(e) => self.toasts.error(format!("Não foi possível carregar a legenda: {e}")),
                },
                _ => self.toasts.info("Abra um vídeo antes de carregar a legenda."),
            }
        }
    }

    fn pick_files(&mut self, play: bool) {
        let dlg = rfd::FileDialog::new()
            .set_title(if play { "Abrir vídeo" } else { "Adicionar à lista" })
            .add_filter(
                "Vídeos",
                &["mp4", "m4v", "mkv", "webm", "avi", "mov", "wmv", "flv", "mpg", "mpeg", "3gp", "ts", "m2ts", "mts", "ogv", "vob"],
            )
            .add_filter("Áudio", &["mp3", "m4a", "aac", "flac", "wav", "ogg", "opus", "wma"])
            .add_filter("Todos os arquivos", &["*"]);
        if let Some(files) = dlg.pick_files() {
            self.open(files, play);
        }
    }

    fn pick_subtitle(&mut self) {
        if let Some(f) = rfd::FileDialog::new().set_title("Carregar legenda").add_filter("Legendas", &SUB_EXTS).pick_file() {
            self.open(vec![f], false);
        }
    }

    fn play_index(&mut self, i: usize) {
        let Some(path) = self.playlist.get(i).cloned() else { return };
        self.save_position();
        let Some(p) = &self.player else {
            self.toasts.error("O motor de vídeo não está disponível. Veja Opções > Motor de vídeo.");
            return;
        };
        if !path.exists() {
            self.toasts.error(format!("Arquivo não encontrado: {}", file_name(&path)));
            return;
        }
        match p.load(&path) {
            Ok(()) => {
                let _ = p.set_pause(false);
                let _ = p.set("loop-file", if self.repeat == Repeat::One { "inf" } else { "no" });
                self.current = Some(i);
                self.was_eof = false;
                self.resume_at = if core::settings::get_bool("video.resume", true) {
                    core::settings::get(&resume_key(&path)).and_then(|v| v.parse().ok())
                } else {
                    None
                };
                self.media_title = file_name(&path);
                core::recents::add(&path, APP_ID, Kind::Video);
                self.refresh_recents();
            }
            Err(e) => self.toasts.error(format!("Não foi possível abrir {}: {e}", file_name(&path))),
        }
    }

    fn next(&mut self, wrap: bool) -> bool {
        let Some(c) = self.current else { return false };
        if c + 1 < self.playlist.len() {
            self.play_index(c + 1);
            true
        } else if wrap && !self.playlist.is_empty() {
            self.play_index(0);
            true
        } else {
            false
        }
    }

    fn prev(&mut self) {
        let Some(c) = self.current else { return };
        // como nos players comuns: depois de 3 s, volta ao início do vídeo atual
        if self.st.pos > 3.0 || c == 0 {
            self.seek_to(0.0);
        } else {
            self.play_index(c - 1);
        }
    }

    /// Guarda onde o vídeo atual parou (para continuar depois).
    fn save_position(&mut self) {
        let Some(path) = self.current.and_then(|c| self.playlist.get(c)) else { return };
        let key = resume_key(path);
        let (pos, dur) = (self.st.pos, self.st.duration);
        if dur > 120.0 && pos > 20.0 && pos < dur - 20.0 {
            let _ = core::settings::set(&key, &format!("{pos:.1}"));
        } else if dur > 0.0 {
            let _ = core::settings::remove(&key);
        }
    }

    fn remove_from_playlist(&mut self, i: usize) {
        if i >= self.playlist.len() {
            return;
        }
        let playing = self.current == Some(i);
        self.playlist.remove(i);
        match self.current {
            Some(c) if c > i => self.current = Some(c - 1),
            _ => {}
        }
        if playing {
            if self.playlist.is_empty() {
                self.close_media();
            } else {
                self.play_index(i.min(self.playlist.len() - 1));
            }
        }
    }

    fn close_media(&mut self) {
        self.save_position();
        if let Some(p) = &self.player {
            let _ = p.stop();
        }
        self.current = None;
        self.tex = None;
        self.frame_serial = 0;
        self.tracks.clear();
        self.chapters.clear();
        self.media_title.clear();
        if self.fullscreen {
            self.fullscreen = false;
        }
    }

    // ------------------------------------------------------------ controle

    fn osd(&mut self, text: impl Into<String>) {
        self.osd = Some((text.into(), 0.0));
    }

    fn toggle_pause(&mut self) {
        let Some(p) = &self.player else { return };
        if !self.loaded() {
            return;
        }
        if self.st.eof {
            // no fim: tocar de novo do começo
            let _ = p.seek(0.0, true);
            let _ = p.set_pause(false);
            return;
        }
        let _ = p.set_pause(!self.st.paused);
    }

    fn seek_to(&mut self, t: f64) {
        if let Some(p) = &self.player {
            let max = (self.st.duration - 0.05).max(0.0);
            let _ = p.seek(t.clamp(0.0, max), true);
        }
    }

    fn seek_by(&mut self, d: f64) {
        if let Some(p) = &self.player {
            if self.loaded() {
                let _ = p.seek_relative(d);
                let t = (self.st.pos + d).clamp(0.0, self.st.duration.max(0.0));
                self.osd(format!("{}{} s  ·  {}", if d > 0.0 { "+" } else { "−" }, d.abs() as i64, format_time(t)));
            }
        }
    }

    fn set_volume(&mut self, v: f64) {
        if let Some(p) = &self.player {
            let v = v.clamp(0.0, 150.0);
            let _ = p.set_volume(v);
            if self.st.mute && v > 0.0 {
                let _ = p.set_mute(false);
            }
            self.st.volume = v;
            let _ = core::settings::set("video.volume", &format!("{v:.0}"));
            self.osd(format!("Volume {v:.0}%"));
        }
    }

    fn toggle_mute(&mut self) {
        if let Some(p) = &self.player {
            let m = !self.st.mute;
            let _ = p.set_mute(m);
            self.osd(if m { "Som desligado".to_string() } else { format!("Volume {:.0}%", self.st.volume) });
        }
    }

    fn set_speed(&mut self, s: f64) {
        if let Some(p) = &self.player {
            let _ = p.set_speed(s);
            self.osd(format!("Velocidade {}", speed_label(s)));
        }
    }

    fn step_speed(&mut self, dir: i32) {
        let cur = self.st.speed;
        let i = SPEEDS.iter().position(|s| (s - cur).abs() < 0.01);
        let next = match (i, dir) {
            (Some(i), 1) => SPEEDS.get(i + 1).copied(),
            (Some(i), _) => i.checked_sub(1).map(|j| SPEEDS[j]),
            (None, 1) => SPEEDS.iter().copied().find(|s| *s > cur),
            (None, _) => SPEEDS.iter().rev().copied().find(|s| *s < cur),
        };
        if let Some(s) = next {
            self.set_speed(s);
        }
    }

    fn set_repeat(&mut self, r: Repeat) {
        self.repeat = r;
        let _ = core::settings::set("video.repeat", r.key());
        if let Some(p) = &self.player {
            let _ = p.set("loop-file", if r == Repeat::One { "inf" } else { "no" });
        }
        self.osd(r.label());
    }

    fn select_track(&mut self, kind: TrackKind, id: Option<i64>) {
        let Some(p) = &self.player else { return };
        match p.select_track(kind, id) {
            Ok(()) => {
                let name = id.and_then(|i| self.tracks.iter().find(|t| t.kind == kind && t.id == i)).map(|t| t.label());
                let what = if kind == TrackKind::Sub { "Legenda" } else { "Áudio" };
                p.redraw();
                self.osd(format!("{what}: {}", name.unwrap_or_else(|| "desligado".into())));
            }
            Err(e) => self.toasts.error(e),
        }
    }

    /// Próxima faixa do tipo (com "desligado" no ciclo das legendas).
    fn cycle_track(&mut self, kind: TrackKind) {
        let list: Vec<i64> = self.tracks.iter().filter(|t| t.kind == kind).map(|t| t.id).collect();
        if list.is_empty() {
            self.osd(if kind == TrackKind::Sub { "Sem legendas" } else { "Sem outras faixas de áudio" });
            return;
        }
        let cur = self.tracks.iter().find(|t| t.kind == kind && t.selected).map(|t| t.id);
        let mut opts: Vec<Option<i64>> = list.into_iter().map(Some).collect();
        if kind == TrackKind::Sub {
            opts.push(None);
        }
        let i = opts.iter().position(|o| *o == cur).map(|i| (i + 1) % opts.len()).unwrap_or(0);
        self.select_track(kind, opts[i]);
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        if self.fullscreen != on {
            self.fullscreen = on;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
        }
    }

    // ------------------------------------------------------------ estado

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(p) = &self.player else { return };
        let st = p.state();
        let now = ctx.input(|i| i.time);
        if st.file_serial != self.file_serial {
            self.file_serial = st.file_serial;
            let t = p.title();
            if !t.is_empty() {
                self.media_title = t;
            }
            if let Some(t) = self.resume_at.take() {
                if st.duration > 120.0 && t > 20.0 && t < st.duration - 20.0 {
                    let _ = p.seek(t, false);
                    self.osd = Some((format!("Continuando de {}  ·  Home volta ao início", format_time(t)), now + 1.5));
                }
            }
        }
        if st.tracks_serial != self.tracks_serial {
            self.tracks_serial = st.tracks_serial;
            self.tracks = p.tracks();
            self.chapters = p.chapters();
        }
        if st.end_serial != self.end_serial {
            self.end_serial = st.end_serial;
            if st.end_reason == 4 {
                let name = self.current.and_then(|c| self.playlist.get(c)).map(|p| file_name(p)).unwrap_or_default();
                let msg = if st.error.is_empty() { "erro desconhecido".to_string() } else { st.error.clone() };
                self.toasts.error(format!("Não foi possível reproduzir {name}: {msg}"));
                let more = self.current.is_some_and(|c| c + 1 < self.playlist.len());
                self.st = st;
                if more {
                    self.next(false);
                } else {
                    self.current = None;
                    self.tex = None;
                }
                return;
            }
        }
        // fim do arquivo (o motor para no último quadro)
        if st.eof && !self.was_eof && self.repeat != Repeat::One {
            let _ = core::settings::remove(&self.current.and_then(|c| self.playlist.get(c)).map(|p| resume_key(p)).unwrap_or_default());
            self.st = st.clone();
            self.was_eof = true;
            if self.next(self.repeat == Repeat::All) {
                return;
            }
        }
        self.was_eof = st.eof;
        if !st.paused && now - self.last_save > 15.0 {
            self.last_save = now;
            self.st = st.clone();
            self.save_position();
        }
        self.st = st;
    }

    fn upload_frame(&mut self, ctx: &egui::Context) {
        let Some(p) = &self.player else { return };
        if let Some((serial, w, h)) = p.frame(self.frame_serial, &mut self.buf) {
            self.frame_serial = serial;
            let img = egui::ColorImage::from_rgba_premultiplied([w as usize, h as usize], &self.buf);
            match &mut self.tex {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => self.tex = Some(ctx.load_texture("video-frame", img, egui::TextureOptions::LINEAR)),
            }
        }
    }

    // ------------------------------------------------------------ teclado

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let ev: Vec<(Key, Modifiers)> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                    _ => None,
                })
                .collect()
        });
        for (key, m) in ev {
            if m.command {
                if key == Key::O {
                    self.pick_files(true);
                } else if key == Key::W && self.loaded() {
                    self.close_media();
                }
                continue;
            }
            match key {
                Key::Space | Key::K => self.toggle_pause(),
                Key::ArrowLeft => self.seek_by(if m.shift { -1.0 } else { -5.0 }),
                Key::ArrowRight => self.seek_by(if m.shift { 1.0 } else { 5.0 }),
                Key::J => self.seek_by(-10.0),
                Key::L => self.seek_by(10.0),
                Key::ArrowUp => self.set_volume(self.st.volume + 5.0),
                Key::ArrowDown => self.set_volume(self.st.volume - 5.0),
                Key::M => self.toggle_mute(),
                Key::F | Key::F11 => {
                    if self.loaded() || self.fullscreen {
                        let f = !self.fullscreen;
                        self.set_fullscreen(ctx, f);
                    }
                }
                Key::Escape => {
                    if self.fullscreen {
                        self.set_fullscreen(ctx, false);
                    }
                }
                Key::Home => self.seek_to(0.0),
                Key::Comma => {
                    if let Some(p) = &self.player {
                        let _ = p.frame_step(false);
                    }
                }
                Key::Period => {
                    if let Some(p) = &self.player {
                        let _ = p.frame_step(true);
                    }
                }
                Key::OpenBracket => self.step_speed(-1),
                Key::CloseBracket => self.step_speed(1),
                Key::Backspace => self.set_speed(1.0),
                Key::PageDown | Key::N => {
                    self.next(self.repeat == Repeat::All);
                }
                Key::PageUp | Key::P => self.prev(),
                Key::C => self.cycle_track(TrackKind::Sub),
                Key::A => self.cycle_track(TrackKind::Audio),
                Key::R => {
                    let r = self.repeat.next();
                    self.set_repeat(r);
                }
                Key::F1 | Key::Questionmark => self.keys_open = true,
                Key::X if !self.simple => self.mark_cut(ctx),
                Key::Num0 | Key::Num1 | Key::Num2 | Key::Num3 | Key::Num4 | Key::Num5 | Key::Num6 | Key::Num7 | Key::Num8 | Key::Num9 => {
                    let d = key.name().parse::<f64>().unwrap_or(0.0);
                    if self.st.duration > 0.0 {
                        self.seek_to(self.st.duration * d / 10.0);
                    }
                }
                _ => {}
            }
        }
    }

    // ------------------------------------------------------------ interface

    fn caption(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let full = ui.max_rect();
        chrome::drag_region(ui, full, "caption");
        let mut caption = ui.new_child(egui::UiBuilder::new().max_rect(full).layout(Layout::right_to_left(Align::Min)));
        caption.add_space(4.0);
        chrome::caption_buttons(&mut caption);
        caption.add_space(8.0);
        if self.simple {
            caption.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::button_small(ui, BtnKind::Filled, Some(icons::APP_WINDOW), "Abrir no FiPlay")
                    .on_hover_text("Lista de reprodução, Dividir, Comprimir, legendas automáticas e opções")
                    .clicked()
                {
                    self.leave_simple();
                }
            });
        } else { caption.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if widgets::icon_button_sized(ui, icons::GEAR_SIX, "Opções", 36.0, None).clicked() {
                self.options_open = true;
            }
            if widgets::icon_button_sized(ui, icons::KEYBOARD, "Atalhos do teclado (F1)", 36.0, None).clicked() {
                self.keys_open = true;
            }
            let pl_col = if self.playlist_open { Some(p.primary) } else { None };
            let n = self.playlist.len();
            let tip = if n == 0 { "Lista de reprodução".to_string() } else { format!("Lista de reprodução ({n})") };
            if widgets::icon_button_sized(ui, icons::PLAYLIST, &tip, 36.0, pl_col).clicked() {
                self.toggle_playlist();
            }
            if self.loaded() || self.split.is_some() {
                let col = if self.split.is_some() { Some(p.primary) } else { None };
                if widgets::icon_button_sized(ui, icons::SCISSORS, "Dividir vídeo", 36.0, col).clicked() {
                    let ctx = ui.ctx().clone();
                    self.toggle_split(&ctx);
                }
            }
            if self.loaded() || self.compress.is_some() {
                let col = if self.compress.is_some() { Some(p.primary) } else { None };
                if widgets::icon_button_sized(ui, icons::ARCHIVE, "Comprimir vídeo", 36.0, col).clicked() {
                    let ctx = ui.ctx().clone();
                    self.toggle_compress(&ctx);
                }
            }
            ui.add_space(4.0);
            if widgets::button_small(ui, BtnKind::Tonal, Some(icons::FOLDER_OPEN), "Abrir").clicked() {
                self.pick_files(true);
            }
            let tip = if self.loaded() { "Editar este vídeo no FiMotion: cortar, juntar, textos, música e exportar" } else { "Abrir o FiMotion, o editor de vídeo: cortar, juntar, textos, música e exportar" };
            if widgets::button_small(ui, BtnKind::Tonal, Some(icons::MOVIE), "Editar").on_hover_text(tip).clicked() {
                let ctx = ui.ctx().clone();
                self.open_editor(&ctx);
            }
        }); }
        // marca à esquerda e título do arquivo
        let left = Rect::from_min_max(full.min + Vec2::new(16.0, 0.0), Pos2::new(full.center().x + 120.0, full.bottom()));
        let mut l = ui.new_child(egui::UiBuilder::new().max_rect(left).layout(Layout::left_to_right(Align::Center)));
        if let Some(t) = &self.logo {
            l.add(egui::Image::new((t.id(), Vec2::splat(26.0))));
        }
        l.add_space(6.0);
        l.label(RichText::new(APP_TITLE).font(font_semibold(15.0)));
        if !self.loaded() && self.boot.is_some() && !self.media_title.is_empty() {
            l.add_space(10.0);
            l.label(RichText::new(icons::CARET_RIGHT).font(font(14.0)).color(p.text_muted));
            l.add(egui::Label::new(RichText::new(&self.media_title).font(font(14.0)).color(p.text_muted)).truncate());
        }
        if self.loaded() {
            l.add_space(10.0);
            l.label(RichText::new(icons::CARET_RIGHT).font(font(14.0)).color(p.text_muted));
            l.add(egui::Label::new(RichText::new(&self.media_title).font(font(14.0)).color(p.text_muted)).truncate());
            l.add_space(2.0);
            if !self.simple && widgets::icon_button_sized(&mut l, icons::X, "Fechar vídeo (Ctrl + W)", 26.0, None).clicked() {
                self.close_media();
            }
        }
    }

    fn empty_state(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let avail = ui.available_size();
        let content_w = avail.x.min(760.0);
        ui.add_space(((avail.y - 600.0) / 2.0).clamp(8.0, 80.0));
        ui.vertical_centered(|ui| {
            ui.set_max_width(content_w);
            ui.label(widgets::title("O que vamos assistir?", 28.0));
            ui.label(RichText::new("Abra um vídeo ou solte arquivos na janela. Vários arquivos viram uma lista de reprodução.").color(p.text_muted).size(14.5));
            ui.add_space(14.0);
            if let (Err(e), None) = (&self.engine, &self.boot) {
                widgets::tonal_frame(&p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(icons::WARNING_CIRCLE).font(font(22.0)).color(p.warning));
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Motor de vídeo não encontrado").font(font_semibold(14.5)));
                            ui.label(widgets::muted(
                                ui,
                                &format!("{e}. Ele fica em engines\\mpv\\libmpv-2.dll, ao lado do FiPlay.exe; extraia o pacote do FiLume inteiro."),
                            ));
                        });
                    });
                });
                ui.add_space(12.0);
            }
            let zone_h = (avail.y - 330.0).clamp(220.0, 360.0);
            let r = widgets::drop_zone(ui, zone_h, "Solte vídeos aqui", "MP4, MKV, WebM, AVI, MOV e outros. Legendas .srt soltas sobre o vídeo são carregadas junto.");
            if r.clicked() {
                self.pick_files(true);
            }
            ui.add_space(10.0);
            if widgets::button(ui, BtnKind::Filled, Some(icons::FOLDER_OPEN), "Abrir vídeo").clicked() {
                self.pick_files(true);
            }
        });
        if !self.recents.is_empty() {
            ui.add_space(18.0);
            let w = content_w;
            let x0 = (ui.available_width() - w) / 2.0;
            ui.horizontal(|ui| {
                ui.add_space(x0.max(0.0));
                ui.label(widgets::title("Assistidos recentemente", 17.0));
            });
            ui.add_space(4.0);
            let mut open = None;
            for r in self.recents.clone() {
                ui.horizontal(|ui| {
                    ui.add_space(x0.max(0.0));
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 48.0), Sense::click());
                    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(rect, CornerRadius::same(14), theme::mix(p.layer, p.surface_high, 0.3 + hover * 0.7));
                    let exists = r.path.exists();
                    painter.text(rect.left_center() + Vec2::new(24.0, 0.0), Align2::CENTER_CENTER, icons::FILM_STRIP, font(20.0), p.primary);
                    painter.text(
                        rect.left_center() + Vec2::new(48.0, -8.0),
                        Align2::LEFT_CENTER,
                        file_name(&r.path),
                        font_semibold(13.5),
                        if exists { p.text } else { p.text_muted },
                    );
                    let pos = core::settings::get(&resume_key(&r.path)).and_then(|v| v.parse::<f64>().ok());
                    let sub = match (exists, pos) {
                        (false, _) => "Arquivo não encontrado".to_string(),
                        (true, Some(t)) => format!("Parou em {}  ·  {}", format_time(t), r.path.parent().map(|d| d.display().to_string()).unwrap_or_default()),
                        (true, None) => r.path.parent().map(|d| d.display().to_string()).unwrap_or_default(),
                    };
                    painter.text(rect.left_center() + Vec2::new(48.0, 9.0), Align2::LEFT_CENTER, sub, font(11.5), p.text_muted);
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && exists {
                        open = Some(r.path.clone());
                    }
                });
                ui.add_space(2.0);
            }
            if let Some(path) = open {
                self.open(vec![path], true);
            }
        }
    }

    /// Área do vídeo com os controles por cima.
    fn video_view(&mut self, ui: &mut egui::Ui, area: Rect, radius: u8) {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        let painter = ui.painter_at(area);
        painter.rect_filled(area, CornerRadius::same(radius), Color32::BLACK);

        // atividade do ponteiro (mostra os controles)
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        if pointer != self.last_pointer {
            if pointer.is_some_and(|p| area.contains(p)) {
                self.last_activity = now;
            }
            self.last_pointer = pointer;
        }

        // quadro: ocupa o máximo da área mantendo a proporção
        let (vw, vh) = (self.st.width as f32, self.st.height as f32);
        let fit = if vw > 0.0 && vh > 0.0 {
            let s = (area.width() / vw).min(area.height() / vh);
            Rect::from_center_size(area.center(), Vec2::new(vw * s, vh * s))
        } else {
            area
        };
        if let Some(p) = &self.player {
            if self.st.has_video && vw > 0.0 {
                let ppp = ctx.pixels_per_point();
                // desenha no tamanho da tela, sem passar do tamanho original (a GPU amplia)
                let k = ((fit.width() * ppp) / vw).min(1.0);
                p.set_target((vw * k).round().max(2.0) as u32, (vh * k).round().max(2.0) as u32);
            }
        }
        if let (Some(tex), true) = (&self.tex, self.st.has_video) {
            let r = radius as f32;
            let near = |a: f32, b: f32| (a - b).abs() < 1.5;
            let cr = CornerRadius {
                nw: if near(fit.left(), area.left()) && near(fit.top(), area.top()) { radius } else { 0 },
                ne: if near(fit.right(), area.right()) && near(fit.top(), area.top()) { radius } else { 0 },
                sw: if near(fit.left(), area.left()) && near(fit.bottom(), area.bottom()) { radius } else { 0 },
                se: if near(fit.right(), area.right()) && near(fit.bottom(), area.bottom()) { radius } else { 0 },
            };
            let _ = r;
            painter.add(egui::epaint::RectShape::filled(fit, cr, Color32::WHITE).with_texture(tex.id(), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))));
        } else if self.loaded() && !self.st.has_video && self.st.has_audio {
            // só áudio
            painter.text(area.center() - Vec2::new(0.0, 20.0), Align2::CENTER_CENTER, icons::MUSIC_NOTES, font(72.0), Color32::from_white_alpha(160));
            painter.text(area.center() + Vec2::new(0.0, 46.0), Align2::CENTER_CENTER, &self.media_title, font(16.0), Color32::from_white_alpha(200));
        }
        if self.st.buffering || (self.loaded() && self.tex.is_none() && self.st.has_video) {
            widgets::paint_loading(&painter, area.center(), 56.0, Color32::from_black_alpha(140), Color32::WHITE, now as f32);
            ctx.request_repaint();
        }

        // cliques no vídeo: um pausa, dois alternam a tela cheia; a roda muda o volume
        let resp = ui.interact(area, ui.id().with("video-area"), Sense::click());
        if resp.double_clicked() {
            let f = !self.fullscreen;
            self.set_fullscreen(&ctx, f);
        } else if resp.clicked() {
            self.toggle_pause();
        }
        if resp.hovered() {
            let dy = ctx.input(|i| i.smooth_scroll_delta.y);
            if dy.abs() > 0.5 {
                self.set_volume(self.st.volume + (dy as f64 / 40.0).clamp(-5.0, 5.0));
                self.last_activity = now;
            }
        }
        resp.context_menu(|ui| self.context_menu(ui));

        // controles
        let bar_h = 104.0;
        let bar = Rect::from_min_max(Pos2::new(area.left(), area.bottom() - bar_h), area.max);
        let over_bar = pointer.is_some_and(|p| bar.contains(p));
        let menu_open = egui::Popup::is_any_open(&ctx);
        let visible = !self.loaded()
            || self.st.paused
            || self.st.eof
            || over_bar
            || menu_open
            || self.scrub.is_some()
            || now - self.last_activity < HIDE_AFTER;
        let t = ctx.animate_bool_with_time(egui::Id::new("controls-visible"), visible, 0.22);
        if !visible && pointer.is_some_and(|p| area.contains(p)) {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        } else if visible && !self.st.paused && self.loaded() {
            ctx.request_repaint_after(Duration::from_secs_f64((HIDE_AFTER - (now - self.last_activity)).max(0.05)));
        }
        // as legendas sobem para não ficarem atrás dos controles
        let covered = if visible && self.loaded() { (fit.bottom() - bar.top() + 6.0).max(0.0) } else { 0.0 };
        let sub_pos = if fit.height() > 0.0 { (100.0 - covered / fit.height() * 100.0).round().clamp(50.0, 100.0) as i32 } else { 100 };
        if sub_pos != self.sub_pos {
            self.sub_pos = sub_pos;
            if let Some(p) = &self.player {
                let _ = p.set("sub-pos", &sub_pos.to_string());
            }
        }
        self.paint_osd(&painter, area, now);
        if t > 0.01 && self.loaded() {
            // degradê para os controles ficarem legíveis sobre qualquer imagem
            let steps = 24;
            for i in 0..steps {
                let f0 = i as f32 / steps as f32;
                let y0 = bar.top() - 40.0 + (bar.height() + 40.0) * f0;
                let y1 = bar.top() - 40.0 + (bar.height() + 40.0) * (f0 + 1.0 / steps as f32);
                let a = (f0.powf(1.4) * 190.0 * t) as u8;
                let r = Rect::from_min_max(Pos2::new(area.left(), y0), Pos2::new(area.right(), y1));
                let cr = if i == steps - 1 { CornerRadius { nw: 0, ne: 0, sw: radius, se: radius } } else { CornerRadius::ZERO };
                painter.rect_filled(r, cr, Color32::from_black_alpha(a));
            }
            let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(Vec2::new(18.0, 10.0))).layout(Layout::top_down(Align::Min)));
            cui.set_opacity(t);
            self.controls(&mut cui);
        }
    }

    fn paint_osd(&mut self, painter: &egui::Painter, area: Rect, now: f64) {
        let Some((text, born)) = &mut self.osd else { return };
        if *born == 0.0 {
            *born = now;
        }
        let age = now - *born;
        let life = 1.6;
        if age > life {
            self.osd = None;
            return;
        }
        let a = ((life - age) / 0.3).min(1.0) as f32;
        let g = painter.layout_no_wrap(text.clone(), font_semibold(15.0), Color32::WHITE);
        let r = Rect::from_min_size(area.min + Vec2::new(22.0, 20.0), g.size() + Vec2::new(28.0, 16.0));
        painter.rect_filled(r, CornerRadius::same(14), Color32::from_black_alpha((170.0 * a) as u8));
        painter.galley(r.min + Vec2::new(14.0, 8.0), g, Color32::from_white_alpha((255.0 * a) as u8));
        painter.ctx().request_repaint();
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.seek_bar(ui);
        ui.add_space(4.0);
        let white = Color32::from_rgb(245, 245, 245);
        ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 48.0), Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let playing = !self.st.paused && !self.st.eof;
            if play_button(ui, if playing { icons::PAUSE } else { icons::PLAY }, if playing { "Pausar (Espaço)" } else { "Reproduzir (Espaço)" }).clicked() {
                self.toggle_pause();
            }
            if ctl_button(ui, icons::STOP, "Fechar vídeo (Ctrl + W)", white).clicked() {
                self.close_media();
                return;
            }
            ui.add_space(4.0);
            if self.playlist.len() > 1 {
                if ctl_button(ui, icons::SKIP_BACK, "Anterior (Page Up)", white).clicked() {
                    self.prev();
                }
                if ctl_button(ui, icons::SKIP_FORWARD, "Próximo (Page Down)", white).clicked() {
                    self.next(self.repeat == Repeat::All);
                }
            }
            if ctl_button(ui, icons::REWIND_10, "Voltar 10 s (J)", white).clicked() {
                self.seek_by(-10.0);
            }
            if ctl_button(ui, icons::FORWARD_10, "Avançar 10 s (L)", white).clicked() {
                self.seek_by(10.0);
            }
            ui.add_space(6.0);
            let vol_icon = if self.st.mute || self.st.volume <= 0.0 {
                icons::VOLUME_OFF
            } else if self.st.volume < 50.0 {
                icons::VOLUME_LOW
            } else {
                icons::VOLUME
            };
            if ctl_button(ui, vol_icon, if self.st.mute { "Ligar o som (M)" } else { "Desligar o som (M)" }, white).clicked() {
                self.toggle_mute();
            }
            let mut v = if self.st.mute { 0.0 } else { self.st.volume as f32 };
            if volume_slider(ui, &mut v, 100.0).changed() {
                self.set_volume(v as f64);
            }
            ui.add_space(10.0);
            let (pos, dur) = (self.scrub.unwrap_or(self.st.pos), self.st.duration);
            let t = if self.show_remaining && dur > 0.0 {
                format!("−{} / {}", format_time(dur - pos), format_time(dur))
            } else {
                format!("{} / {}", format_time(pos), format_time(dur))
            };
            let r = ui.add(egui::Label::new(RichText::new(t).font(font(13.5)).color(white)).sense(Sense::click()));
            if r.on_hover_text("Alternar entre tempo decorrido e restante").clicked() {
                self.show_remaining = !self.show_remaining;
            }
            if let Some(ch) = current_chapter(&self.chapters, pos) {
                if !ch.title.is_empty() {
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(RichText::new(format!("·  {}", ch.title)).font(font(13.0)).color(Color32::from_white_alpha(170))).truncate());
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let fs_icon = if self.fullscreen { icons::FULLSCREEN_EXIT } else { icons::FULLSCREEN };
                if ctl_button(ui, fs_icon, if self.fullscreen { "Sair da tela cheia (Esc)" } else { "Tela cheia (F)" }, white).clicked() {
                    let f = !self.fullscreen;
                    self.set_fullscreen(&ctx, f);
                }
                let rep_col = if self.repeat == Repeat::Off { Color32::from_white_alpha(150) } else { white };
                if ctl_button(ui, self.repeat.icon(), &format!("{} (R)", self.repeat.label()), rep_col).clicked() {
                    let r = self.repeat.next();
                    self.set_repeat(r);
                }
                // legendas
                let subs: Vec<Track> = self.tracks.iter().filter(|t| t.kind == TrackKind::Sub).cloned().collect();
                let sub_on = subs.iter().any(|t| t.selected);
                let r = ctl_button(ui, icons::SUBTITLES, "Legendas (C)", if sub_on { white } else { Color32::from_white_alpha(150) });
                egui::Popup::menu(&r).show(|ui| {
                    ui.set_min_width(240.0);
                    if menu_check(ui, !sub_on, "Desligadas").clicked() {
                        self.select_track(TrackKind::Sub, None);
                    }
                    for t in &subs {
                        if menu_check(ui, t.selected, &t.label()).clicked() {
                            self.select_track(TrackKind::Sub, Some(t.id));
                        }
                    }
                    ui.separator();
                    if widgets::menu_item(ui, icons::FOLDER_OPEN, "Carregar legenda…").clicked() {
                        self.pick_subtitle();
                    }
                    if !self.simple {
                        self.autosub_menu_item(ui);
                    }
                });
                // faixas de áudio
                let auds: Vec<Track> = self.tracks.iter().filter(|t| t.kind == TrackKind::Audio).cloned().collect();
                if auds.len() > 1 {
                    let r = ctl_button(ui, icons::HEADPHONES, "Faixa de áudio (A)", white);
                    egui::Popup::menu(&r).show(|ui| {
                        ui.set_min_width(240.0);
                        for t in &auds {
                            if menu_check(ui, t.selected, &t.label()).clicked() {
                                self.select_track(TrackKind::Audio, Some(t.id));
                            }
                        }
                    });
                }
                // velocidade
                let r = speed_button(ui, &speed_label(self.st.speed));
                egui::Popup::menu(&r).show(|ui| {
                    ui.set_min_width(150.0);
                    for s in SPEEDS {
                        let label = if s == 1.0 { "Normal".to_string() } else { speed_label(s) };
                        if menu_check(ui, (self.st.speed - s).abs() < 0.01, &label).clicked() {
                            self.set_speed(s);
                        }
                    }
                });
                // capítulos
                if !self.chapters.is_empty() {
                    let r = ctl_button(ui, icons::BOOKMARKS, "Capítulos", white);
                    let chapters = self.chapters.clone();
                    egui::Popup::menu(&r).show(|ui| {
                        ui.set_min_width(260.0);
                        let cur = current_chapter(&chapters, self.st.pos).map(|c| c.time);
                        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                            for (i, c) in chapters.iter().enumerate() {
                                let title = if c.title.is_empty() { format!("Capítulo {}", i + 1) } else { c.title.clone() };
                                if menu_check(ui, cur == Some(c.time), &format!("{}   {title}", format_time(c.time))).clicked() {
                                    self.seek_to(c.time);
                                }
                            }
                        });
                    });
                }
            });
        });
    }

    /// Barra de tempo: lido à frente, capítulos, prévia do tempo e arrastar.
    fn seek_bar(&mut self, ui: &mut egui::Ui) {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::click_and_drag());
        let dur = self.st.duration;
        let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered() || resp.dragged(), 0.12);
        let painter = ui.painter_at(rect.expand2(Vec2::new(4.0, 30.0)));
        let cy = rect.center().y;
        let th = 4.0 + 3.0 * hover;
        let track = Rect::from_min_max(Pos2::new(rect.left(), cy - th / 2.0), Pos2::new(rect.right(), cy + th / 2.0));
        let x_of = |t: f64| rect.left() + rect.width() * if dur > 0.0 { (t / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let t_of = |x: f32| if dur > 0.0 { ((x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64 * dur } else { 0.0 };
        let p = theme::palette(ui.ctx());
        let accent = theme::mix(p.primary, Color32::WHITE, 0.15);
        painter.rect_filled(track, CornerRadius::same(4), Color32::from_white_alpha(60));
        if self.st.cache_end > self.st.pos {
            let r = Rect::from_min_max(Pos2::new(x_of(self.st.pos), track.top()), Pos2::new(x_of(self.st.cache_end), track.bottom()));
            painter.rect_filled(r, CornerRadius::same(4), Color32::from_white_alpha(70));
        }
        let pos = self.scrub.unwrap_or(self.st.pos);
        let played = Rect::from_min_max(track.min, Pos2::new(x_of(pos), track.bottom()));
        painter.rect_filled(played, CornerRadius::same(4), accent);
        for c in &self.chapters {
            if c.time > 0.5 {
                let x = x_of(c.time);
                painter.rect_filled(Rect::from_center_size(Pos2::new(x, cy), Vec2::new(2.0, th + 2.0)), CornerRadius::ZERO, Color32::from_black_alpha(150));
            }
        }
        // cortes do "Dividir"
        if let Some(sp) = &mut self.split {
            let col = theme::mix(p.tertiary, Color32::WHITE, 0.25);
            for t in sp.cut_times() {
                let x = x_of(t);
                painter.rect_filled(Rect::from_center_size(Pos2::new(x, cy), Vec2::new(3.0, th + 10.0)), CornerRadius::same(1), col);
                painter.circle_filled(Pos2::new(x, cy - th / 2.0 - 6.0), 3.0, col);
            }
        }
        let knob = 5.0 + 3.0 * hover;
        painter.circle_filled(Pos2::new(x_of(pos), cy), knob, accent);

        let now = ui.input(|i| i.time);
        if let Some(pp) = resp.interact_pointer_pos() {
            if resp.dragged() || resp.drag_started() {
                let t = t_of(pp.x);
                self.scrub = Some(t);
                // durante o arraste, busca rápida pelos quadros-chave, no máximo ~12 por segundo
                if now - self.last_scrub_seek > 0.08 {
                    self.last_scrub_seek = now;
                    if let Some(p) = &self.player {
                        let _ = p.seek(t, false);
                    }
                }
            }
        }
        if resp.drag_stopped() || resp.clicked() {
            if let Some(pp) = resp.interact_pointer_pos().or(ui.input(|i| i.pointer.hover_pos())) {
                let t = t_of(pp.x);
                self.scrub = None;
                self.seek_to(t);
                self.st.pos = t;
            } else {
                self.scrub = None;
            }
        }
        // balão com o tempo sob o ponteiro
        if let Some(hp) = resp.hover_pos().or(if self.scrub.is_some() { ui.input(|i| i.pointer.hover_pos()) } else { None }) {
            if dur > 0.0 {
                let t = t_of(hp.x);
                let mut txt = format_time(t);
                if let Some(ch) = current_chapter(&self.chapters, t) {
                    if !ch.title.is_empty() {
                        txt = format!("{txt}  ·  {}", ch.title);
                    }
                }
                let g = painter.layout_no_wrap(txt, font_semibold(12.5), Color32::WHITE);
                let w = g.size().x + 16.0;
                let x = hp.x.clamp(rect.left() + w / 2.0, rect.right() - w / 2.0);
                let b = Rect::from_center_size(Pos2::new(x, rect.top() - 14.0), Vec2::new(w, g.size().y + 8.0));
                ui.ctx()
                    .layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("seek-tip")))
                    .rect_filled(b, CornerRadius::same(8), Color32::from_black_alpha(200));
                ui.ctx()
                    .layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("seek-tip")))
                    .galley(b.min + Vec2::new(8.0, 4.0), g, Color32::WHITE);
            }
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }

    /// Fecha o painel de ferramenta aberto (Dividir/Comprimir). false se ele
    /// estiver trabalhando e não puder fechar agora.
    fn close_tool_panels(&mut self) -> bool {
        if self.split.as_ref().is_some_and(|s| s.busy()) {
            self.toasts.info("A divisão continua em andamento.");
            return false;
        }
        if self.compress.as_ref().is_some_and(|s| s.busy()) {
            self.toasts.info("A compressão continua em andamento.");
            return false;
        }
        self.split = None;
        self.compress = None;
        true
    }

    fn toggle_playlist(&mut self) {
        if !self.playlist_open && (self.split.is_some() || self.compress.is_some()) && !self.close_tool_panels() {
            return;
        }
        self.playlist_open = !self.playlist_open;
    }

    fn toggle_compress(&mut self, ctx: &egui::Context) {
        if self.compress.is_some() {
            self.close_tool_panels();
            return;
        }
        if !self.close_tool_panels() {
            return;
        }
        let mut cp = compress::CompressPanel::new();
        cp.set_source(ctx, self.current.and_then(|i| self.playlist.get(i)).cloned());
        self.compress = Some(cp);
        self.playlist_open = false;
    }

    fn toggle_split(&mut self, ctx: &egui::Context) {
        if self.split.is_some() {
            self.close_tool_panels();
            return;
        }
        if !self.close_tool_panels() {
            return;
        }
        let mut sp = split::SplitPanel::new();
        sp.set_source(ctx, self.current.and_then(|i| self.playlist.get(i)).cloned());
        self.split = Some(sp);
        self.playlist_open = false;
    }

    /// Tecla X: marca um corte no quadro atual (abre o Dividir, se preciso).
    fn mark_cut(&mut self, ctx: &egui::Context) {
        if !self.loaded() {
            return;
        }
        if let Some(p) = &self.player {
            let _ = p.set_pause(true);
        }
        let t = split::us(self.st.pos);
        if self.split.is_none() {
            if !self.close_tool_panels() {
                return;
            }
            let mut sp = split::SplitPanel::new();
            sp.set_source(ctx, self.current.and_then(|i| self.playlist.get(i)).cloned());
            self.split = Some(sp);
            self.playlist_open = false;
        }
        if let Some(sp) = &mut self.split {
            sp.mark(ctx, t);
        }
        self.osd("Corte marcado");
    }

    fn split_panel(&mut self, ui: &mut egui::Ui) {
        let pos = self.st.pos;
        let Some(sp) = &mut self.split else { return };
        let acts = sp.ui(ui, pos);
        for a in acts {
            match a {
                split::Act::Close => {
                    let ctx = ui.ctx().clone();
                    self.toggle_split(&ctx);
                }
                split::Act::Seek(t) => {
                    if let Some(p) = &self.player {
                        let _ = p.set_pause(true);
                    }
                    self.seek_to(t);
                }
                split::Act::FrameStep(fwd) => {
                    if let Some(p) = &self.player {
                        let _ = p.frame_step(fwd);
                    }
                }
                split::Act::Pause => {
                    if let Some(p) = &self.player {
                        let _ = p.set_pause(true);
                    }
                }
            }
        }
    }

    fn compress_panel(&mut self, ui: &mut egui::Ui) {
        let Some(cp) = &mut self.compress else { return };
        let acts = cp.ui(ui);
        for a in acts {
            match a {
                compress::Act::Close => {
                    let ctx = ui.ctx().clone();
                    self.toggle_compress(&ctx);
                }
                compress::Act::OpenVideo(path) => self.open(vec![path], true),
            }
        }
    }

    fn context_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(220.0);
        let playing = !self.st.paused && !self.st.eof;
        if widgets::menu_item_enabled(ui, if playing { icons::PAUSE } else { icons::PLAY }, if playing { "Pausar" } else { "Reproduzir" }, self.loaded()).clicked() {
            self.toggle_pause();
        }
        if self.simple {
            let fs = if self.fullscreen { "Sair da tela cheia" } else { "Tela cheia" };
            if widgets::menu_item(ui, if self.fullscreen { icons::FULLSCREEN_EXIT } else { icons::FULLSCREEN }, fs).clicked() {
                let f = !self.fullscreen;
                let ctx = ui.ctx().clone();
                self.set_fullscreen(&ctx, f);
            }
            ui.separator();
            if widgets::menu_item(ui, icons::APP_WINDOW, "Abrir no FiPlay").clicked() {
                self.leave_simple();
            }
            return;
        }
        if widgets::menu_item(ui, icons::FOLDER_OPEN, "Abrir vídeo…").clicked() {
            self.pick_files(true);
        }
        if widgets::menu_item(ui, icons::PLUS, "Adicionar à lista…").clicked() {
            self.pick_files(false);
        }
        if widgets::menu_item_enabled(ui, icons::SUBTITLES, "Carregar legenda…", self.loaded()).clicked() {
            self.pick_subtitle();
        }
        if self.loaded() {
            self.autosub_menu_item(ui);
            if widgets::menu_item(ui, icons::SCISSORS, "Dividir vídeo…").clicked() && self.split.is_none() {
                let ctx = ui.ctx().clone();
                self.toggle_split(&ctx);
            }
            if widgets::menu_item(ui, icons::ARCHIVE, "Comprimir vídeo…").clicked() && self.compress.is_none() {
                let ctx = ui.ctx().clone();
                self.toggle_compress(&ctx);
            }
            if widgets::menu_item(ui, icons::MOVIE, "Editar no FiMotion…").clicked() {
                let ctx = ui.ctx().clone();
                self.open_editor(&ctx);
            }
        }
        ui.separator();
        let fs = if self.fullscreen { "Sair da tela cheia" } else { "Tela cheia" };
        if widgets::menu_item(ui, if self.fullscreen { icons::FULLSCREEN_EXIT } else { icons::FULLSCREEN }, fs).clicked() {
            let f = !self.fullscreen;
            let ctx = ui.ctx().clone();
            self.set_fullscreen(&ctx, f);
        }
        if widgets::menu_item_enabled(ui, icons::STOP, "Fechar vídeo", self.loaded()).clicked() {
            self.close_media();
        }
    }

    fn playlist_panel(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        egui::Frame::new()
            .fill(p.layer)
            .stroke(Stroke::new(1.0_f32, p.outline_soft))
            .corner_radius(CornerRadius::same(24))
            .inner_margin(egui::Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.horizontal(|ui| {
                    ui.label(widgets::title("Lista de reprodução", 17.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::icon_button_sized(ui, icons::X, "Fechar a lista", 32.0, None).clicked() {
                            self.playlist_open = false;
                        }
                    });
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if widgets::button_small(ui, BtnKind::Tonal, Some(icons::PLUS), "Adicionar").clicked() {
                        self.pick_files(false);
                    }
                    if !self.playlist.is_empty() && widgets::button_small(ui, BtnKind::Text, Some(icons::BROOM), "Limpar").clicked() {
                        self.close_media();
                        self.playlist.clear();
                    }
                });
                ui.add_space(8.0);
                if self.playlist.is_empty() {
                    ui.label(widgets::muted(ui, "Vazia. Abra ou solte vários vídeos para assistir em sequência."));
                    return;
                }
                let mut play = None;
                let mut remove = None;
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    for (i, path) in self.playlist.iter().enumerate() {
                        let cur = self.current == Some(i);
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::click());
                        let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
                        let painter = ui.painter_at(rect);
                        let bg = if cur { theme::mix(p.layer, p.primary_container, 0.8) } else { theme::mix(p.layer, p.surface_high, hover) };
                        painter.rect_filled(rect, CornerRadius::same(12), bg);
                        let lead = if cur { if self.st.paused { icons::PAUSE } else { icons::PLAY } } else { "" };
                        if cur {
                            painter.text(rect.left_center() + Vec2::new(18.0, 0.0), Align2::CENTER_CENTER, lead, font(15.0), p.primary);
                        } else {
                            painter.text(rect.left_center() + Vec2::new(18.0, 0.0), Align2::CENTER_CENTER, format!("{}", i + 1), font(12.0), p.text_muted);
                        }
                        let name = file_name(path);
                        let g = painter.layout(name, if cur { font_semibold(13.0) } else { font(13.0) }, p.text, rect.width() - 76.0);
                        let gy = rect.center().y - g.size().y.min(34.0) / 2.0;
                        painter.galley(Pos2::new(rect.left() + 36.0, gy), g, p.text);
                        let x_rect = Rect::from_center_size(rect.right_center() - Vec2::new(20.0, 0.0), Vec2::splat(28.0));
                        if hover > 0.3 {
                            let xr = ui.interact(x_rect, resp.id.with("x"), Sense::click());
                            painter.text(x_rect.center(), Align2::CENTER_CENTER, icons::X, font(15.0), if xr.hovered() { p.text } else { p.text_muted });
                            if xr.on_hover_text("Tirar da lista").clicked() {
                                remove = Some(i);
                                continue;
                            }
                        }
                        if resp.on_hover_text(path.display().to_string()).clicked() && !cur {
                            play = Some(i);
                        }
                        ui.add_space(2.0);
                    }
                });
                if let Some(i) = remove {
                    self.remove_from_playlist(i);
                } else if let Some(i) = play {
                    self.play_index(i);
                }
            });
    }

    /// "Gerar legenda automática…" (ou o andamento, se já estiver gerando).
    fn autosub_menu_item(&mut self, ui: &mut egui::Ui) {
        if let Some(f) = self.autosub.progress() {
            let _ = widgets::menu_item_enabled(ui, icons::SPARKLE, &format!("Gerando legenda… {:.0}%", f * 100.0), false);
        } else if widgets::menu_item_enabled(ui, icons::SPARKLE, "Gerar legenda automática…", self.loaded()).clicked() {
            if let Some(path) = self.current.and_then(|i| self.playlist.get(i)).cloned() {
                self.autosub.open_for(&path, &self.tracks);
            }
        }
    }

    /// Fim da geração: carrega a legenda no vídeo (se ainda for o mesmo) e avisa.
    fn autosub_finished(&mut self, r: autosub::Finished) {
        use autosub::Finished;
        match r {
            Finished::Ready { media, path, cues, language } => {
                let same = self.current.and_then(|i| self.playlist.get(i)).is_some_and(|p| *p == media);
                let lang = if language.is_empty() { String::new() } else { format!(" · {}", vid::lang_name(&language)) };
                if same {
                    if let Some(p) = &self.player {
                        match p.add_subtitle(&path) {
                            Ok(()) => {
                                self.toasts.success(format!("Legenda automática pronta{lang}: {cues} legendas. Salva em {}", file_name(&path)));
                                return;
                            }
                            Err(e) => self.toasts.error(format!("A legenda foi salva, mas não carregou: {e}")),
                        }
                    }
                }
                self.toasts.success(format!("Legenda de \"{}\" pronta{lang}: salva em {}", file_name(&media), path.display()));
            }
            Finished::NoSpeech { media } => self.toasts.info(format!("Nenhuma fala encontrada em \"{}\".", file_name(&media))),
            Finished::Cancelled => self.toasts.info("Geração da legenda cancelada."),
            Finished::Failed(e) => self.toasts.error(format!("Não foi possível gerar a legenda: {e}")),
        }
    }

    fn keys_dialog(&mut self, ctx: &egui::Context) {
        if !self.keys_open {
            return;
        }
        let p = theme::palette(ctx);
        let modal = egui::Modal::new(egui::Id::new("keys")).frame(widgets::dialog_frame(&p)).backdrop_color(Color32::from_black_alpha(130)).show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, 520.0));
            ui.horizontal(|ui| {
                ui.label(widgets::title("Atalhos do teclado", 24.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::icon_button(ui, icons::X, "Fechar").clicked() {
                        self.keys_open = false;
                    }
                });
            });
            ui.add_space(8.0);
            widgets::dialog_body(ui, 100.0, |ui| {
                let rows = [
                    ("Espaço  ou  K", "Reproduzir / pausar"),
                    ("←  →", "Voltar / avançar 5 s (com Shift: 1 s)"),
                    ("J  L", "Voltar / avançar 10 s"),
                    (",  .", "Quadro anterior / próximo (pausa)"),
                    ("↑  ↓  ou roda do mouse", "Volume"),
                    ("M", "Desligar / ligar o som"),
                    ("F, F11 ou clique duplo", "Tela cheia"),
                    ("Esc", "Sair da tela cheia"),
                    ("[  ]", "Mais devagar / mais rápido"),
                    ("Backspace", "Velocidade normal"),
                    ("0 a 9", "Ir para 0%, 10%… 90% do vídeo"),
                    ("Home", "Voltar ao início"),
                    ("Page Up / Page Down  ou  P / N", "Vídeo anterior / próximo da lista"),
                    ("C", "Trocar a legenda"),
                    ("A", "Trocar a faixa de áudio"),
                    ("R", "Repetir: desligado, lista, este vídeo"),
                    ("Ctrl + O", "Abrir vídeo"),
                    ("Ctrl + W", "Fechar o vídeo (volta à tela inicial)"),
                    ("X", "Dividir: marcar um corte no quadro atual"),
                ];
                egui::Grid::new("keys-grid").num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
                    for (k, d) in rows {
                        ui.label(RichText::new(k).font(font_semibold(13.0)).color(p.primary));
                        ui.label(RichText::new(d).font(font(13.0)));
                        ui.end_row();
                    }
                });
            });
        });
        if modal.should_close() {
            self.keys_open = false;
        }
    }

    fn options(&mut self, ctx: &egui::Context) {
        if !self.options_open {
            return;
        }
        let mut open = self.options_open;
        let p = theme::palette(ctx);
        let mut hw = core::settings::get_bool("video.hwdec", true);
        let mut resume = core::settings::get_bool("video.resume", true);
        let engine = self.engine.clone();
        let mut hw_changed = false;
        let mut assoc_action: Option<bool> = None;
        let mut open_settings = false;
        let mut thumbs_changed = false;
        let st = if core::assoc::supported() {
            let now = ctx.input(|i| i.time);
            match &self.assoc {
                Some((t, st)) if now - *t < 2.0 => Some(st.clone()),
                _ => {
                    let st = assoc_summary();
                    self.assoc = Some((now, st.clone()));
                    Some(st)
                }
            }
        } else {
            None
        };
        filume_ui::options::show(ctx, &mut open, APP_TITLE, |ui| {
            ui.label(RichText::new("Reprodução").font(font(13.0)).strong().color(p.primary));
            ui.add_space(4.0);
            filume_ui::options::option_row(ui, "Continuar de onde parou", "Vídeos com mais de 2 minutos voltam ao ponto em que você parou", |ui| {
                if widgets::switch(ui, &mut resume).changed() {
                    let _ = core::settings::set_bool("video.resume", resume);
                }
            });
            filume_ui::options::option_row(ui, "Decodificação pela placa de vídeo", "Usa menos processador. Desligue se a imagem aparecer com falhas", |ui| {
                if widgets::switch(ui, &mut hw).changed() {
                    let _ = core::settings::set_bool("video.hwdec", hw);
                    hw_changed = true;
                }
            });
            ui.add_space(10.0);
            ui.label(RichText::new("Arquivos de vídeo").font(font(13.0)).strong().color(p.primary));
            ui.add_space(4.0);
            match st {
                None => filume_ui::options::option_row(ui, "Abrir vídeos com o FiPlay", "Disponível no Windows", |_| {}),
                Some(st) => {
                    let mut on = st.registered;
                    filume_ui::options::option_row(ui, "Mostrar em \"Abrir com\"", "O FiPlay aparece no \"Abrir com\" do Explorador para MP4, MKV, AVI e outros", |ui| {
                        if widgets::switch(ui, &mut on).changed() {
                            assoc_action = Some(on);
                        }
                    });
                    let all = st.defaults == st.total;
                    let sub = if all {
                        "O FiPlay abre todos os formatos de vídeo".to_string()
                    } else if st.defaults == 0 {
                        "O Windows pede que você confirme nas Configurações".to_string()
                    } else {
                        format!("Padrão para {} de {} formatos. Escolha o FiPlay para os outros nas Configurações", st.defaults, st.total)
                    };
                    filume_ui::options::option_row(ui, "App padrão para vídeos", &sub, |ui| {
                        if all && st.open_with.is_empty() {
                            ui.label(RichText::new(format!("{}  Padrão", icons::CHECK)).font(font(13.0)).color(p.success));
                        } else if widgets::button(ui, BtnKind::Tonal, Some(icons::EXTERNAL_LINK), "Definir como padrão…").clicked() {
                            open_settings = true;
                        }
                    });
                    if !st.open_with.is_empty() {
                        let list = st.open_with.iter().map(|e| e.trim_start_matches('.').to_uppercase()).collect::<Vec<_>>().join(", ");
                        ui.label(
                            RichText::new(format!(
                                "{} {list} foi escolhido pelo \"Abrir com > Procurar\", e por isso esses arquivos mostram o ícone do FiPlay em vez do ícone do formato. Clique em \"Definir como padrão…\" e escolha o FiPlay de novo nas Configurações.",
                                icons::INFO
                            ))
                            .font(font(12.0))
                            .color(p.warning),
                        );
                    }
                    if st.registered {
                        let mut frame = thumbs_frame();
                        filume_ui::options::option_row(ui, "No Explorador, os vídeos mostram", "Ícone do formato (MP4, MKV...) ou uma miniatura com um quadro do vídeo", |ui| {
                            if widgets::segmented(ui, &mut frame, &[(false, "Ícone"), (true, "Quadro")]) {
                                let _ = core::settings::set("video.thumbs", if frame { "frame" } else { "icon" });
                                apply_thumbnails();
                                thumbs_changed = true;
                            }
                        });
                    }
                }
            }
            ui.add_space(10.0);
            self.autosub.options_section(ui, &mut self.toasts);
            ui.add_space(10.0);
            ui.label(RichText::new("Motor de vídeo").font(font(13.0)).strong().color(p.primary));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let (i, c, t) = match &engine {
                    Ok(path) => (icons::CHECK_CIRCLE, p.success, format!("libmpv · {}", path.display())),
                    Err(e) => (icons::WARNING_CIRCLE, p.warning, e.clone()),
                };
                ui.label(RichText::new(i).font(font(18.0)).color(c));
                ui.add(egui::Label::new(widgets::muted(ui, &t)).truncate());
            });
        });
        if hw_changed {
            if let Some(pl) = &self.player {
                let _ = pl.set("hwdec", if hw { "auto-copy-safe" } else { "no" });
            }
        }
        if thumbs_changed {
            self.toasts.info("Pronto. O Explorador pode levar alguns instantes para trocar o que já estava na tela.");
        }
        if let Some(on) = assoc_action {
            let mut err = None;
            for s in assoc_specs() {
                let r = if on { core::assoc::register(&s) } else { core::assoc::unregister(&s) };
                if let Err(e) = r {
                    err = Some(e);
                }
            }
            let _ = core::settings::set_bool("video.assoc", on);
            if on {
                apply_thumbnails();
            }
            if let Some(e) = err {
                self.toasts.error(format!("Não foi possível alterar o registro: {e}"));
            }
            self.assoc = None;
        }
        if open_settings {
            for s in assoc_specs() {
                let _ = core::assoc::register(&s);
            }
            let _ = core::settings::set_bool("video.assoc", true);
            apply_thumbnails();
            match core::assoc::open_settings(APP_TITLE) {
                Ok(()) => self.toasts.info("Escolha FiPlay para os tipos de vídeo e volte aqui."),
                Err(e) => self.toasts.error(format!("Não foi possível abrir as Configurações: {e}")),
            }
            self.assoc = None;
        }
        self.options_open = open;
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let t = if self.loaded() { format!("{} — {APP_TITLE}", self.media_title) } else { APP_TITLE.to_string() };
        if t != self.title_shown {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(t.clone()));
            self.title_shown = t;
        }
    }
}

impl Drop for VideoApp {
    fn drop(&mut self) {
        self.save_position();
        self.autosub.cancel();
    }
}

/// Vídeos de uma pasta solta na janela, em ordem de nome.
fn folder_media(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file() && core::detect(p).is_ok_and(|i| i.kind == Kind::Video))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|p| p.file_name().map(|s| s.to_string_lossy().to_lowercase()));
    v
}

fn current_chapter(chapters: &[Chapter], t: f64) -> Option<&Chapter> {
    chapters.iter().rev().find(|c| c.time <= t + 0.05)
}

/// Botão de ícone claro, para usar sobre o vídeo.
fn ctl_button(ui: &mut egui::Ui, icon: &str, tip: &str, color: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let down = resp.is_pointer_button_down_on();
    let bg = if open { 0.22 } else { hover * 0.14 + down as u8 as f32 * 0.08 };
    if bg > 0.0 {
        ui.painter().circle_filled(rect.center(), 20.0, Color32::from_white_alpha((bg * 255.0) as u8));
    }
    ui.painter().text(rect.center() + Vec2::new(0.0, down as u8 as f32), Align2::CENTER_CENTER, icon, font(22.0), color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

/// Botão principal (reproduzir/pausar): círculo cheio.
fn play_button(ui: &mut egui::Ui, icon: &str, tip: &str) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(46.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
    let down = resp.is_pointer_button_down_on();
    let r = 23.0 - down as u8 as f32 * 1.5;
    ui.painter().circle_filled(rect.center(), r, theme::mix(Color32::WHITE, p.primary_container, hover * 0.35));
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, font(22.0), Color32::from_rgb(20, 20, 24));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

fn speed_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let g = ui.painter().layout_no_wrap(label.to_owned(), font_semibold(13.0), Color32::WHITE);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 22.0, 32.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let a = if open { 0.24 } else { 0.1 + hover * 0.12 };
    ui.painter().rect_filled(rect, CornerRadius::same(16), Color32::from_white_alpha((a * 255.0) as u8));
    ui.painter().galley(rect.center() - g.size() / 2.0, g, Color32::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Velocidade ([ e ])")
}

fn volume_slider(ui: &mut egui::Ui, value: &mut f32, width: f32) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::click_and_drag());
    let max = 100.0;
    if let Some(pos) = resp.interact_pointer_pos() {
        if resp.dragged() || resp.clicked() {
            let t = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            let nv = (t * max).round();
            if (nv - *value).abs() > f32::EPSILON {
                *value = nv;
                resp.mark_changed();
            }
        }
    }
    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered() || resp.dragged(), 0.1);
    let cy = rect.center().y;
    let th = 4.0 + hover * 2.0;
    let t = (*value / max).clamp(0.0, 1.0);
    let x = rect.left() + t * rect.width();
    let full = Rect::from_min_max(Pos2::new(rect.left(), cy - th / 2.0), Pos2::new(rect.right(), cy + th / 2.0));
    ui.painter().rect_filled(full, CornerRadius::same(3), Color32::from_white_alpha(70));
    ui.painter().rect_filled(Rect::from_min_max(full.min, Pos2::new(x, full.bottom())), CornerRadius::same(3), Color32::WHITE);
    ui.painter().circle_filled(Pos2::new(x, cy), 5.0 + hover * 2.0, Color32::WHITE);
    let tip = format!("Volume {:.0}%", *value);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

/// Item de menu com marca de seleção.
fn menu_check(ui: &mut egui::Ui, checked: bool, label: &str) -> egui::Response {
    // a marca invisível mantém os rótulos alinhados
    let text_col = ui.visuals().text_color();
    let mut job = egui::text::LayoutJob::default();
    let f = egui::TextStyle::Button.resolve(ui.style());
    job.append(icons::CHECK, 0.0, egui::TextFormat::simple(f.clone(), if checked { text_col } else { Color32::TRANSPARENT }));
    job.append(&format!("   {label}"), 0.0, egui::TextFormat::simple(f, text_col));
    ui.add(egui::Button::new(job).frame(false).min_size(Vec2::new(230.0, 34.0)))
}

impl eframe::App for VideoApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.fullscreen {
            [0.0, 0.0, 0.0, 1.0]
        } else {
            chrome::clear_color()
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        chrome::frame(ctx);
        if !self.fullscreen {
            chrome::paint_background(ctx);
        }
        let p = theme::palette(ctx);
        self.poll_boot();
        if let Some(pr) = self.project_pending.take() {
            self.launch_motion(ctx, vec![pr]);
        }
        self.poll(ctx);
        self.upload_frame(ctx);
        // sem vídeo não há o que visualizar: mostra o FiPlay completo
        if self.simple && self.current.is_none() && self.boot.is_none() {
            self.leave_simple();
        }
        if self.split.is_some() {
            let cur = self.current.and_then(|i| self.playlist.get(i)).cloned();
            if let Some(sp) = &mut self.split {
                sp.set_source(ctx, cur);
            }
        }
        if self.compress.is_some() {
            let cur = self.current.and_then(|i| self.playlist.get(i)).cloned();
            if let Some(cp) = &mut self.compress {
                cp.set_source(ctx, cur);
            }
        }
        // a tela cheia pode ter saído pelo sistema (Win+seta, por exemplo)
        let sys_fs = ctx.input(|i| i.viewport().fullscreen).unwrap_or(self.fullscreen);
        if sys_fs != self.fullscreen && !ctx.input(|i| i.viewport().focused.is_none()) {
            self.fullscreen = sys_fs;
        }

        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            self.open(dropped, true);
        }
        self.shortcuts(ctx);

        if self.fullscreen && self.loaded() {
            egui::CentralPanel::default().frame(egui::Frame::new().fill(Color32::BLACK)).show(ctx, |ui| {
                let area = ui.max_rect();
                self.video_view(ui, area, 0);
            });
        } else {
            let clear = egui::Frame::new().fill(Color32::TRANSPARENT);
            egui::TopBottomPanel::top("caption").exact_height(CAPTION_H).show_separator_line(false).frame(clear).show(ctx, |ui| self.caption(ui));
            if self.split.is_some() {
                egui::SidePanel::right("split")
                    .exact_width(split::PANEL_W)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                    .show(ctx, |ui| self.split_panel(ui));
            } else if self.compress.is_some() {
                egui::SidePanel::right("compress")
                    .exact_width(compress::PANEL_W)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                    .show(ctx, |ui| self.compress_panel(ui));
            } else if self.playlist_open {
                egui::SidePanel::right("playlist")
                    .exact_width(PLAYLIST_W)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                    .show(ctx, |ui| self.playlist_panel(ui));
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 12, right: 12, top: 0, bottom: 12 }))
                .show(ctx, |ui| {
                    if self.loaded() {
                        let area = ui.max_rect();
                        self.video_view(ui, area, 24);
                    } else if self.boot.is_some() && !self.boot_args.is_empty() {
                        // abrindo um arquivo enquanto o motor carrega
                        let area = ui.max_rect();
                        let painter = ui.painter_at(area);
                        painter.rect_filled(area, CornerRadius::same(24), Color32::BLACK);
                        let now = ui.input(|i| i.time) as f32;
                        widgets::paint_loading(&painter, area.center(), 56.0, Color32::from_black_alpha(140), Color32::WHITE, now);
                        ui.ctx().request_repaint();
                    } else {
                        egui::Frame::new()
                            .fill(p.layer)
                            .stroke(Stroke::new(1.0_f32, p.outline_soft))
                            .corner_radius(CornerRadius::same(28))
                            .inner_margin(egui::Margin::symmetric(28, 18))
                            .show(ui, |ui| {
                                ui.set_min_size(ui.available_size());
                                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.empty_state(ui));
                            });
                    }
                });
        }

        self.options(ctx);
        self.keys_dialog(ctx);
        self.autosub.dialog(ctx);
        if let Some(sp) = &mut self.split {
            sp.installer(ctx);
        }
        if let Some(cp) = &mut self.compress {
            cp.installer(ctx);
        }
        if let Some(r) = self.autosub.poll() {
            self.autosub_finished(r);
        }
        self.poll_motion_installer(ctx);
        let cr = ctx.content_rect();
        let anchor = if self.fullscreen { cr.right_top() + Vec2::new(-20.0, 20.0) } else { cr.right_top() + Vec2::new(-28.0, CAPTION_H + 14.0) };
        self.autosub.progress_card(ctx, anchor);
        filume_ui::drop_overlay_ex(
            ctx,
            "Solte para assistir",
            if self.loaded() { "Vídeos entram na lista e começam a tocar. Legendas (.srt, .ass, .vtt) são carregadas no vídeo atual." } else { "Vários vídeos viram uma lista de reprodução." },
        );
        self.toasts.show(ctx);
        self.update_title(ctx);
    }
}

fn main() -> eframe::Result<()> {
    filume_ui::install_crash_handler(APP_TITLE);
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    filume_ui::run(
        filume_ui::WindowSpec {
            app_id: "filume-play",
            title: APP_TITLE,
            icon_png: filume_ui::LOGO_VIDEO_PNG,
            size: [1280.0, 780.0],
            min_size: [640.0, 420.0],
        },
        move |cc| VideoApp::new(cc, args),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(speed_label(1.0), "1×");
        assert_eq!(speed_label(1.5), "1,5×");
        assert_eq!(speed_label(0.25), "0,25×");
        assert_eq!(Repeat::Off.next(), Repeat::All);
        assert_eq!(Repeat::from_key(Repeat::One.key()), Repeat::One);
        assert!(is_subtitle(Path::new("a/b.SRT")));
        assert!(!is_subtitle(Path::new("a/b.mp4")));
        assert_ne!(resume_key(Path::new("/a.mp4")), resume_key(Path::new("/b.mp4")));
    }

    #[test]
    fn chapters_lookup() {
        let c = vec![Chapter { title: "A".into(), time: 0.0 }, Chapter { title: "B".into(), time: 60.0 }];
        assert_eq!(current_chapter(&c, 30.0).unwrap().title, "A");
        assert_eq!(current_chapter(&c, 60.0).unwrap().title, "B");
        assert!(current_chapter(&[], 1.0).is_none());
    }

    #[test]
    fn assoc_list() {
        let s = assoc_specs();
        assert_eq!(s.len(), VIDEO_TYPES.len());
        assert!(s.iter().all(|x| x.progid.starts_with("FiLume.FiMotion.") && x.ext.starts_with('.')));
        // cada formato tem seu ícone no app.rc, com o número certo, e o .ico existe
        let rc = include_str!("../app.rc");
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for x in &s {
            let file = format!("filetype_video_{}.ico", &x.ext[1..]);
            assert!(rc.contains(&format!("{} ICON \"../../assets/{file}\"", x.icon)), "{file}");
            assert!(dir.join("../../assets").join(&file).exists(), "{file}");
        }
    }
}
