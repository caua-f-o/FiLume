//! Editor de vídeo do FiMotion.
//!
//! O modelo (projeto, trilhas, itens) e o motor (compositor, mixagem,
//! exportação) ficam no núcleo (`filume_core::vedit`); aqui fica só a
//! interface: biblioteca de mídia, palco com alças, inspetor de propriedades,
//! linha do tempo com várias trilhas e a exportação.
//!
//! Todas as mudanças são feitas direto em `self.project`; no fim de cada quadro
//! o editor compara com o quadro anterior e, se mudou, publica a nova versão
//! para a prévia/áudio e guarda o estado anterior no histórico (desfazer) assim
//! que o gesto termina (botão do mouse solto e nenhum campo de texto em foco).

pub mod actions;
mod export;
pub mod home;
mod inspector;
mod keys_ui;
mod kframes;
mod maskui;
mod ops;
mod strip;
mod library;
mod stage;
mod timeline;
mod words;

use actions::{Action, Chord, Keymap};
use egui::{Align, Color32, Layout, Pos2, Rect, RichText, Vec2};
use filume_core::vedit::playback::{Playback, Previewer};
use filume_core::vedit::{History, Item, ItemKind, Project, SEC};
use filume_core::{self as core, vcompress, vsplit};
use filume_ui::modules_ui::{Finished as InstallFinished, Installer};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{chrome, icons, theme, theme::font, theme::font_semibold, Toasts};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const PROJECT_EXT: &str = "fimotion";
const CAPTION_H: f32 = 48.0;
const LEFT_W: f32 = 352.0;
const RIGHT_W: f32 = 304.0;
const RECENTS_KEY: &str = "motion.editor.recentes";
/// Extensões que o editor importa.
pub const MEDIA_EXTS: &[&str] = &[
    "mp4", "m4v", "mkv", "webm", "avi", "mov", "wmv", "flv", "mpg", "mpeg", "3gp", "ts", "m2ts", "mts", "ogv", "mp3", "m4a", "aac", "wav", "flac",
    "ogg", "opus", "wma", "png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff",
];
/// Espera depois da última mudança para gravar sozinho (s).
const AUTOSAVE_AFTER: f64 = 1.5;

#[derive(Clone, Copy, PartialEq)]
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

/// Categorias da barra da esquerda (como no CapCut).
#[derive(Clone, Copy, PartialEq)]
enum LeftTab {
    Media,
    Audio,
    Text,
    Elements,
    Effects,
    Filters,
    Transitions,
    Captions,
}

/// O que o editor pede ao app.
pub enum Event {
    /// Voltar para a tela inicial (o projeto já foi gravado).
    Home,
}

#[derive(Clone, Copy, PartialEq)]
enum InspTab {
    General,
    Color,
    Effects,
    Mask,
    Animate,
}

pub struct Editor {
    logo: Option<egui::TextureHandle>,
    project: Project,
    /// Estado no fim do quadro anterior (para perceber mudanças).
    last: Project,
    /// Estado antes do gesto em andamento (vai para o histórico quando ele termina).
    pending: Option<Project>,
    shared: Arc<Project>,
    history: History,
    path: PathBuf,
    dirty: bool,
    changed_at: f64,
    engine: Engine,
    installer: Installer,
    install_msg: Option<String>,
    playback: Option<Playback>,
    previewer: Option<Previewer>,
    preview: Option<egui::TextureHandle>,
    /// (instante, largura, altura, geração) do último quadro pedido.
    preview_key: Option<(i64, u32, u32, u64)>,
    gen: u64,
    playhead: i64,
    sel: Vec<u64>,
    clipboard: Vec<(usize, Item)>,
    magnet: bool,
    tl: timeline::View,
    stage: stage::State,
    lib: library::Library,
    left_tab: LeftTab,
    insp_tab: InspTab,
    export: export::Export,
    /// Tamanho (px da saída) de cada texto, pela chave do desenho.
    text_sizes: HashMap<String, (f32, f32)>,
    fonts: Vec<String>,
    /// Mensagens para o usuário (sucesso?, texto), entregues ao app.
    notes: Vec<(bool, String)>,
    /// Foco pedido no campo de texto do inspetor.
    focus_text: bool,
    pub keys: Keymap,
    /// Janela de atalhos aberta.
    keys_ui: keys_ui::State,
    /// Pedido para o app (voltar ao início).
    event: Option<Event>,
    /// Ferramenta da linha do tempo.
    tool: ops::Tool,
    /// J/L rápido: velocidade (negativa = para trás); 0 = parado.
    shuttle: f64,
    shuttle_t: Option<f64>,
    reverse_job: Option<ops::ReverseJob>,
    /// Quadros por posição e formas de onda da linha do tempo.
    strips: strip::Strips,
    /// Keyframes: chave escolhida, arraste e editor de curvas.
    kstate: kframes::KState,
    /// Contexto ◆ das linhas do inspetor (do quadro atual).
    kfc: kframes::Kf,
    /// Proxies prontos na última olhada (mudou: refaz a prévia).
    proxies_seen: usize,
    /// Aba Legendas: fala, legendas, texto e silêncios.
    words: words::Words,
}

/// Pasta onde ficam os projetos gravados sozinhos.
pub fn projects_dir() -> PathBuf {
    core::data_dir().join("Projetos")
}

fn fresh_path() -> (PathBuf, String) {
    let dir = projects_dir();
    let _ = std::fs::create_dir_all(&dir);
    for n in 1.. {
        let name = format!("Projeto {n}");
        let p = dir.join(format!("{name}.{PROJECT_EXT}"));
        if !p.exists() {
            return (p, name);
        }
    }
    unreachable!()
}

pub fn recents() -> Vec<PathBuf> {
    core::settings::get(RECENTS_KEY)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect()
}

fn add_recent(p: &Path) {
    let mut v = recents();
    v.retain(|x| x != p);
    v.insert(0, p.to_path_buf());
    v.truncate(10);
    let s: Vec<String> = v.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let _ = core::settings::set(RECENTS_KEY, &s.join("\n"));
}

/// Botões segmentados com ícone e rótulo.
pub fn seg_labeled<T: PartialEq + Clone>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str, &str)]) -> bool {
    widgets::segmented_ex(ui, value, options.iter().map(|(v, i, l)| (v.clone(), Some(*i), *l, "")).collect(), 36.0, true)
}

/// "1:02,5" (minutos:segundos,décimos) ou "1:02:03" acima de uma hora.
pub fn fmt_time(us: i64) -> String {
    let us = us.max(0);
    let total = us / 100_000; // décimos
    let (d, s) = (total % 10, total / 10);
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02},{d}")
    }
}

/// Duração curta para etiquetas ("5,0 s", "1:20").
pub fn fmt_len(us: i64) -> String {
    let s = us as f64 / SEC as f64;
    if s < 60.0 {
        format!("{:.1} s", s).replace('.', ",")
    } else {
        let s = s.round() as i64;
        format!("{}:{:02}", s / 60, s % 60)
    }
}

impl Editor {
    fn with_project(ctx: &egui::Context, project: Project, path: PathBuf) -> Editor {
        // opções de desempenho (valem para a prévia e a exportação)
        filume_core::vedit::gpu::set_enabled(core::settings::get_bool("motion.gpu", true));
        filume_core::vedit::proxy::set_enabled(core::settings::get_bool("motion.proxies", true));
        let shared = Arc::new(project.clone());
        let mut e = Editor {
            logo: filume_ui::texture_from_png(ctx, "logo-motion", filume_ui::LOGO_MOTION_PNG),
            last: project.clone(),
            project,
            pending: None,
            shared,
            history: History::default(),
            path,
            dirty: false,
            changed_at: 0.0,
            engine: engine_state(),
            installer: Installer::default(),
            install_msg: None,
            playback: None,
            previewer: None,
            preview: None,
            preview_key: None,
            gen: 0,
            playhead: 0,
            sel: Vec::new(),
            clipboard: Vec::new(),
            magnet: core::settings::get_bool("motion.editor.ima", true),
            tl: timeline::View::default(),
            stage: stage::State::new(),
            lib: library::Library::default(),
            left_tab: LeftTab::Media,
            insp_tab: InspTab::General,
            export: export::Export::default(),
            text_sizes: HashMap::new(),
            fonts: Vec::new(),
            notes: Vec::new(),
            focus_text: false,
            keys: Keymap::load(),
            keys_ui: keys_ui::State::default(),
            event: None,
            tool: ops::Tool::Select,
            shuttle: 0.0,
            shuttle_t: None,
            reverse_job: None,
            strips: strip::Strips::default(),
            proxies_seen: 0,
            words: Default::default(),
            kstate: Default::default(),
            kfc: Default::default(),
        };
        e.start_engine(ctx);
        e
    }

    /// Projeto novo; os arquivos de `media` já entram na linha do tempo.
    pub fn new(ctx: &egui::Context, media: &[PathBuf]) -> Editor {
        Editor::new_with(ctx, media, None)
    }

    /// Projeto novo com a proporção escolhida (largura, altura), que o
    /// primeiro vídeo importado não muda.
    pub fn new_with(ctx: &egui::Context, media: &[PathBuf], canvas: Option<(u32, u32)>) -> Editor {
        let (path, name) = fresh_path();
        let mut pr = Project::new(&name);
        if let Some((w, h)) = canvas {
            pr.canvas.width = w;
            pr.canvas.height = h;
            pr.canvas_fixed = true;
        }
        let mut e = Editor::with_project(ctx, pr, path);
        if !media.is_empty() {
            if e.engine == Engine::Ready {
                e.import_paths(media, true);
                e.mark_saved();
            } else {
                e.lib.queued.extend_from_slice(media);
            }
        }
        e.tl.fit_pending = true;
        e
    }

    pub fn open(ctx: &egui::Context, path: &Path) -> Result<Editor, String> {
        if engine_state() != Engine::Ready {
            // sem o motor não dá nem para ler os arquivos: abre vazio e pede o download
            let mut e = Editor::with_project(ctx, Project::new("Projeto"), path.to_path_buf());
            e.lib.reopen = Some(path.to_path_buf());
            return Ok(e);
        }
        let p = Project::load(path)?;
        add_recent(path);
        let mut e = Editor::with_project(ctx, p, path.to_path_buf());
        e.tl.fit_pending = true;
        Ok(e)
    }

    fn start_engine(&mut self, ctx: &egui::Context) {
        if self.engine != Engine::Ready || self.playback.is_some() {
            return;
        }
        let c = ctx.clone();
        self.previewer = Some(Previewer::new(move || c.request_repaint()));
        self.playback = Some(Playback::new(self.shared.clone()));
        self.fonts = filume_core::vedit::text::fonts();
        if let Some(p) = self.lib.reopen.take() {
            match Project::load(&p) {
                Ok(pr) => {
                    self.project = pr.clone();
                    self.last = pr;
                    self.publish();
                    add_recent(&p);
                }
                Err(e) => self.notes.push((false, e)),
            }
        }
        let q = std::mem::take(&mut self.lib.queued);
        if !q.is_empty() {
            self.import_paths(&q, true);
            self.mark_saved();
        }
        self.tl.fit_pending = true;
    }

    /// Começa limpo (sem desfazer) com o estado atual.
    fn mark_saved(&mut self) {
        self.last = self.project.clone();
        self.pending = None;
        self.publish();
    }

    fn publish(&mut self) {
        self.shared = Arc::new(self.project.clone());
        if let Some(pb) = &self.playback {
            pb.set_project(self.shared.clone());
        }
        self.gen += 1;
    }

    pub fn name(&self) -> &str {
        &self.project.name
    }

    /// Grava agora (se houver algo a gravar).
    pub fn save_now(&mut self) -> bool {
        if self.engine != Engine::Ready {
            return true;
        }
        if self.project.assets.is_empty() && self.project.is_empty() && !self.path.exists() {
            self.dirty = false;
            return true;
        }
        if let Some(d) = self.path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        match self.project.save(&self.path) {
            Ok(()) => {
                self.dirty = false;
                add_recent(&self.path);
                true
            }
            Err(e) => {
                self.notes.push((false, e));
                self.dirty = false;
                false
            }
        }
    }

    pub fn close(&mut self) {
        if let Some(pb) = &self.playback {
            pb.pause();
        }
        self.export.cancel();
        if self.dirty || self.pending.is_some() {
            self.commit();
            self.save_now();
        }
        if self.engine == Engine::Ready && self.path.exists() && !self.project.is_empty() {
            home::save_thumbnail(&self.path, &self.project, self.playhead);
        }
    }

    /// Grava e pede ao app a tela inicial.
    fn go_home(&mut self) {
        self.close();
        self.event = Some(Event::Home);
    }

    // ------------------------------------------------------------ edição

    /// Fecha o gesto em andamento (vai para o histórico).
    fn commit(&mut self) {
        if let Some(b) = self.pending.take() {
            self.history.push(&b);
        }
    }

    fn undo(&mut self) {
        self.commit();
        if self.history.undo(&mut self.project) {
            self.after_history();
        }
    }

    fn redo(&mut self) {
        self.commit();
        if self.history.redo(&mut self.project) {
            self.after_history();
        }
    }

    fn after_history(&mut self) {
        self.last = self.project.clone();
        self.sel.retain(|id| self.project.item(*id).is_some());
        self.publish();
        self.dirty = true;
    }

    /// Ao fim do quadro: percebe mudanças, publica e fecha gestos.
    fn track_changes(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if self.project.magnetic {
            self.project.compact_main();
        }
        if self.project != self.last {
            if self.pending.is_none() {
                self.pending = Some(self.last.clone());
            }
            self.last = self.project.clone();
            self.publish();
            self.dirty = true;
            self.changed_at = now;
            self.sel.retain(|id| self.project.item(*id).is_some());
        }
        let pointer_down = ctx.input(|i| i.pointer.any_down());
        let typing = ctx.memory(|m| m.focused().is_some()) && ctx.wants_keyboard_input();
        if self.pending.is_some() && !pointer_down && !typing {
            self.commit();
        }
        if self.dirty && self.pending.is_none() && now - self.changed_at > AUTOSAVE_AFTER {
            self.save_now();
        }
        if self.dirty {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
    }

    pub fn import_paths(&mut self, paths: &[PathBuf], add_to_timeline: bool) {
        let mut bad = Vec::new();
        let mut ids = Vec::new();
        for p in paths {
            if p.is_dir() {
                continue;
            }
            match self.project.import(p) {
                Ok(id) => ids.push(id),
                Err(e) => bad.push(format!("{}: {e}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())),
            }
        }
        if add_to_timeline {
            for id in &ids {
                if let Some(it) = self.project.item_for_asset(*id, 0) {
                    self.project.append(it);
                }
            }
        }
        match bad.len() {
            0 => {}
            1 => self.notes.push((false, format!("Não foi possível importar {}", bad[0]))),
            n => self.notes.push((false, format!("{n} arquivos não puderam ser importados ({})", bad[0]))),
        }
    }

    fn pick_import(&mut self) {
        if let Some(files) = rfd::FileDialog::new().set_title("Importar mídia").add_filter("Vídeos, áudios e imagens", MEDIA_EXTS).pick_files() {
            self.import_paths(&files, false);
        }
    }

    fn duration(&self) -> i64 {
        self.project.duration()
    }

    fn playing(&self) -> bool {
        self.playback.as_ref().is_some_and(|p| p.is_playing())
    }

    fn seek(&mut self, t: i64) {
        self.playhead = t.clamp(0, self.duration().max(0));
        if let Some(pb) = &self.playback {
            pb.seek(self.playhead);
        }
    }

    fn toggle_play(&mut self) {
        self.shuttle = 0.0;
        let Some(pb) = &self.playback else { return };
        if pb.is_playing() {
            pb.pause();
            self.playhead = pb.position();
        } else {
            let d = self.project.duration();
            if d == 0 {
                return;
            }
            let from = if self.playhead >= d - 1000 { 0 } else { self.playhead };
            pb.play_from(from);
            self.playhead = from;
        }
    }

    fn pause(&mut self) {
        if let Some(pb) = &self.playback {
            if pb.is_playing() {
                pb.pause();
                self.playhead = pb.position();
            }
        }
    }

    fn step_frames(&mut self, n: i64) {
        self.pause();
        let c = &self.project.canvas;
        let f = c.frame_at(self.playhead) + n;
        self.seek(c.frame_time(f.max(0)));
    }

    fn select(&mut self, id: u64, additive: bool) {
        if self.project.is_locked(id) {
            return;
        }
        let ids = self.project.with_groups(&[id]);
        if additive {
            if self.sel.contains(&id) {
                self.sel.retain(|x| !ids.contains(x));
            } else {
                for i in ids {
                    if !self.sel.contains(&i) {
                        self.sel.push(i);
                    }
                }
            }
        } else {
            self.sel = ids;
        }
    }

    /// O único item selecionado (inspetor e alças).
    fn single(&self) -> Option<&Item> {
        let mut it = self.sel.iter().filter_map(|id| self.project.item(*id));
        let first = it.next()?;
        if self.sel.len() == 1 {
            return Some(first);
        }
        // um grupo conta como um item: o de cima é o que recebe as alças
        let g = first.group?;
        if self.sel.iter().all(|id| self.project.item(*id).is_some_and(|i| i.group == Some(g))) {
            Some(first)
        } else {
            None
        }
    }

    fn split_at_playhead(&mut self) {
        let t = self.playhead;
        let targets: Vec<u64> = if self.sel.is_empty() {
            self.unlocked_items().filter(|i| i.start < t && t < i.end()).map(|i| i.id).collect()
        } else {
            self.sel.clone()
        };
        let mut any = false;
        for id in targets {
            if self.project.split(id, t).is_some() {
                any = true;
            }
        }
        if !any {
            self.notes.push((false, "Ponha o cursor sobre um clipe para dividir".into()));
        }
    }

    /// Divide no cursor e apaga um dos lados (Q/W do CapCut e do Premiere).
    /// Na trilha principal magnética o vão some sozinho.
    fn split_delete(&mut self, keep_right: bool) {
        let t = self.playhead;
        let targets: Vec<u64> = if self.sel.is_empty() {
            self.unlocked_items().filter(|i| i.start < t && t < i.end()).map(|i| i.id).collect()
        } else {
            self.sel.clone()
        };
        let mut any = false;
        for id in targets {
            let Some(it) = self.project.item(id) else { continue };
            if !(it.start < t && t < it.end()) {
                continue;
            }
            if let Some(right) = self.project.split(id, t) {
                self.project.delete(&[if keep_right { id } else { right }]);
                any = true;
            }
        }
        if any {
            self.sel.clear();
            if keep_right {
                // o cursor fica no começo do que sobrou
                let t = if self.project.magnetic { self.playhead.min(self.duration()) } else { self.playhead };
                self.seek(t);
            }
        } else {
            self.notes.push((false, "Ponha o cursor sobre um clipe para dividir".into()));
        }
    }

    /// Itens das trilhas que não estão travadas.
    fn unlocked_items(&self) -> impl Iterator<Item = &Item> {
        self.project.tracks.iter().filter(|t| !t.locked).flat_map(|t| t.items.iter())
    }

    fn delete_selected(&mut self) {
        if self.sel.is_empty() {
            return;
        }
        let ids: Vec<u64> = self.sel.iter().copied().filter(|id| !self.project.is_locked(*id)).collect();
        // na trilha principal magnética (e no modo ripple) o que vem depois encosta
        self.project.delete(&ids);
        self.sel.clear();
    }

    fn copy(&mut self) {
        self.clipboard = self.sel.iter().filter_map(|id| self.project.find(*id).map(|(t, i)| (t, self.project.tracks[t].items[i].clone()))).collect();
    }

    fn paste(&mut self) {
        if self.clipboard.is_empty() {
            return;
        }
        let origin = self.clipboard.iter().map(|(_, i)| i.start).min().unwrap_or(0);
        let items = self.clipboard.clone();
        self.sel = self.project.paste(&items, self.playhead, origin);
    }

    fn duplicate(&mut self) {
        if self.sel.is_empty() {
            return;
        }
        let ids = self.sel.clone();
        self.sel = self.project.duplicate(&ids);
    }

    fn select_all(&mut self) {
        self.sel = self.unlocked_items().map(|i| i.id).collect();
    }

    /// Fecha os vãos da trilha principal (a do vídeo). Textos e sobreposições
    /// nas outras trilhas ficam onde estão (fechar os vãos delas mudaria o
    /// momento em que aparecem).
    fn close_all_gaps(&mut self) {
        if self.project.tracks.is_empty() {
            return;
        }
        let main = self.project.main_track();
        let gaps = self.project.gaps(main);
        for (a, _) in gaps.iter().rev() {
            self.project.close_gap(main, *a);
        }
        if gaps.is_empty() {
            self.notes.push((true, "Não há vãos na trilha principal".into()));
        }
    }

    fn main_has_gaps(&self) -> bool {
        !self.project.tracks.is_empty() && !self.project.gaps(self.project.main_track()).is_empty()
    }

    /// Tamanho (px da saída) do texto de um item.
    fn text_size(&mut self, it: &Item) -> Option<(f32, f32)> {
        if let ItemKind::Shape { shape, .. } = &it.kind {
            let (w, h) = (self.project.canvas.width as f32, self.project.canvas.height as f32);
            let (sw, sh, _) = filume_core::vedit::compose::shape_size(shape, w, h, it.tf.scale);
            return Some((sw, sh));
        }
        let ItemKind::Text { text, style, .. } = &it.kind else { return None };
        let px = style.size * self.project.canvas.height as f32 * it.tf.scale.max(0.01);
        let k = filume_core::vedit::text::key(text, style, px);
        if let Some(s) = self.text_sizes.get(&k) {
            return Some(*s);
        }
        let f = filume_core::vedit::text::render(text, style, px);
        let s = (f.w as f32, f.h as f32);
        if self.text_sizes.len() > 200 {
            self.text_sizes.clear();
        }
        self.text_sizes.insert(k, s);
        Some(s)
    }

    /// Pede proxies dos vídeos do projeto e refaz a prévia quando um fica pronto.
    fn proxies_tick(&mut self, ctx: &egui::Context) {
        use filume_core::vedit::proxy;
        if proxy::enabled() {
            for a in &self.project.assets {
                if a.kind == filume_core::vedit::AssetKind::Video && a.has_video && !a.missing {
                    let c = ctx.clone();
                    proxy::request(&a.path, move || c.request_repaint());
                }
            }
        }
        let n = proxy::ready_count();
        if n != self.proxies_seen {
            self.proxies_seen = n;
            self.preview_key = None;
        }
    }

    fn set_magnet(&mut self, on: bool) {
        self.magnet = on;
        let _ = core::settings::set_bool("motion.editor.ima", on);
    }

    // ------------------------------------------------------------ arquivo

    fn new_project(&mut self, ctx: &egui::Context) {
        self.close();
        *self = Editor::new(ctx, &[]);
    }

    fn open_project(&mut self, ctx: &egui::Context, path: &Path) {
        match Editor::open(ctx, path) {
            Ok(e) => {
                self.close();
                let notes = std::mem::take(&mut self.notes);
                *self = e;
                self.notes.extend(notes);
            }
            Err(e) => self.notes.push((false, e)),
        }
    }

    fn pick_open(&mut self, ctx: &egui::Context) {
        if let Some(f) = rfd::FileDialog::new()
            .set_title("Abrir projeto")
            .set_directory(projects_dir())
            .add_filter("Projeto do FiMotion", &[PROJECT_EXT])
            .pick_file()
        {
            self.open_project(ctx, &f);
        }
    }

    fn save_as(&mut self) {
        let Some(f) = rfd::FileDialog::new()
            .set_title("Salvar projeto como")
            .set_directory(self.path.parent().map(|p| p.to_path_buf()).unwrap_or_else(projects_dir))
            .set_file_name(format!("{}.{PROJECT_EXT}", self.project.name))
            .add_filter("Projeto do FiMotion", &[PROJECT_EXT])
            .save_file()
        else {
            return;
        };
        let f = if f.extension().is_none() { f.with_extension(PROJECT_EXT) } else { f };
        self.commit();
        let old = self.path.clone();
        self.path = f;
        if let Some(stem) = self.path.file_stem() {
            self.project.name = stem.to_string_lossy().into_owned();
            self.last.name = self.project.name.clone();
        }
        if self.save_now() {
            // o rascunho automático vira o arquivo escolhido
            if old != self.path && old.starts_with(projects_dir()) {
                let _ = std::fs::remove_file(&old);
            }
            self.notes.push((true, "Projeto salvo".into()));
        }
    }

    /// Procura um arquivo ausente.
    fn relink(&mut self, asset: u64) {
        let Some(a) = self.project.asset(asset).cloned() else { return };
        let name = a.name();
        let ext = a.path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
        let mut dlg = rfd::FileDialog::new().set_title(format!("Onde está \"{name}\"?"));
        if !ext.is_empty() {
            dlg = dlg.add_filter(&ext.to_uppercase(), &[ext.as_str()]);
        }
        dlg = dlg.add_filter("Todos os arquivos", &["*"]);
        let Some(f) = dlg.pick_file() else { return };
        match self.project.relink(asset, &f) {
            Ok(()) => {
                // outros ausentes na mesma pasta nova são achados juntos
                let dir = f.parent().map(|d| d.to_path_buf());
                let mut found = 1;
                if let Some(dir) = dir {
                    for m in self.project.missing() {
                        let Some(fname) = self.project.asset(m).and_then(|a| a.path.file_name().map(|n| n.to_os_string())) else { continue };
                        let cand = dir.join(fname);
                        if cand.exists() && self.project.relink(m, &cand).is_ok() {
                            found += 1;
                            self.forget_asset(m);
                        }
                    }
                }
                self.forget_asset(asset);
                self.lib.forget(asset);
                let msg = if found > 1 { format!("{found} arquivos encontrados") } else { "Arquivo encontrado".to_string() };
                self.notes.push((true, msg));
            }
            Err(e) => self.notes.push((false, e)),
        }
    }

    fn forget_asset(&mut self, asset: u64) {
        if let Some(pb) = &self.playback {
            pb.forget(asset);
        }
        if let Some(pv) = &self.previewer {
            pv.forget(asset);
        }
        self.lib.forget(asset);
        self.strips.forget(asset);
        self.preview_key = None;
    }

    // ------------------------------------------------------------ quadro

    pub fn show(&mut self, ctx: &egui::Context, toasts: &mut Toasts) -> Option<Event> {
        let p = theme::palette(ctx);

        // motor (FFmpeg) baixado agora há pouco
        if let Some(f) = self.installer.poll() {
            self.install_msg = match f {
                InstallFinished::Done(_) => None,
                InstallFinished::Cancelled => Some("Download cancelado. Ele continua de onde parou na próxima vez.".into()),
                InstallFinished::Failed(e) => Some(e),
            };
            self.engine = engine_state();
            self.start_engine(ctx);
        }

        // posição de reprodução
        if let Some(pb) = &self.playback {
            if pb.is_playing() {
                self.playhead = pb.position();
                let d = self.project.duration();
                if self.playhead >= d {
                    pb.pause();
                    self.playhead = d;
                    pb.seek(d);
                }
                ctx.request_repaint();
            }
        }
        if let Some(pv) = &mut self.previewer {
            if let Some(c) = pv.take() {
                let img = egui::ColorImage::from_rgba_unmultiplied([c.frame.w as usize, c.frame.h as usize], &c.frame.px);
                match &mut self.preview {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => self.preview = Some(ctx.load_texture("editor-preview", img, egui::TextureOptions::LINEAR)),
                }
            }
        }

        if self.engine == Engine::Ready {
            self.shortcuts(ctx);
            self.shuttle_tick(ctx);
            self.reverse_tick(ctx);
            self.strips.begin(ctx);
            self.proxies_tick(ctx);
            let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
            if !dropped.is_empty() {
                let projects: Vec<&PathBuf> = dropped.iter().filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(PROJECT_EXT))).collect();
                if let Some(pr) = projects.first() {
                    let pr = (*pr).clone();
                    self.open_project(ctx, &pr);
                } else {
                    let over_timeline = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|pos| self.tl.rect.contains(pos));
                    self.import_paths(&dropped, over_timeline || self.project.is_empty());
                }
            }
        }

        let clear = egui::Frame::new().fill(Color32::TRANSPARENT);
        egui::TopBottomPanel::top("ed-caption").exact_height(CAPTION_H).show_separator_line(false).frame(clear).show(ctx, |ui| self.caption(ui));

        if self.engine != Engine::Ready {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 12, right: 12, top: 0, bottom: 12 }))
                .show(ctx, |ui| self.engine_card(ui, &p));
            self.installer.show(ctx);
            self.flush_notes(toasts);
            return self.event.take();
        }

        let side = egui::Frame::new().fill(Color32::TRANSPARENT);
        egui::TopBottomPanel::bottom("ed-timeline")
            .exact_height(timeline::height(&self.project, ctx, self.tl.track_h))
            .show_separator_line(false)
            .frame(side.inner_margin(egui::Margin { left: 12, right: 12, top: 0, bottom: 12 }))
            .show(ctx, |ui| self.timeline(ui));
        egui::SidePanel::left("ed-library")
            .exact_width(LEFT_W)
            .resizable(false)
            .show_separator_line(false)
            .frame(side.inner_margin(egui::Margin { left: 12, right: 0, top: 0, bottom: 10 }))
            .show(ctx, |ui| self.library(ui));
        egui::SidePanel::right("ed-inspector")
            .exact_width(RIGHT_W)
            .resizable(false)
            .show_separator_line(false)
            .frame(side.inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 10 }))
            .show(ctx, |ui| self.inspector(ui));
        egui::CentralPanel::default()
            .frame(side.inner_margin(egui::Margin { left: 10, right: 10, top: 0, bottom: 10 }))
            .show(ctx, |ui| self.stage(ui));

        self.export_ui(ctx);
        self.curve_window(ctx);
        self.shortcuts_window(ctx);
        self.installer.show(ctx);
        self.words_tick(ctx);
        self.track_changes(ctx);
        self.request_preview();
        self.flush_notes(toasts);
        if self.dirty || self.export.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        self.event.take()
    }

    fn flush_notes(&mut self, toasts: &mut Toasts) {
        for (ok, n) in self.notes.drain(..) {
            if ok {
                toasts.success(n);
            } else {
                toasts.error(n);
            }
        }
    }

    fn request_preview(&mut self) {
        let Some((w, h)) = self.stage.want else { return };
        let key = (self.playhead, w, h, self.gen);
        if self.preview_key == Some(key) {
            return;
        }
        if let Some(pv) = &mut self.previewer {
            pv.request(self.shared.clone(), self.playhead, w, h);
            self.preview_key = Some(key);
        }
    }

    /// Barra de título do editor.
    fn caption(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        chrome::drag_region(ui, full, "ed-caption");
        let mut caption = ui.new_child(egui::UiBuilder::new().max_rect(full).layout(Layout::right_to_left(Align::Min)));
        caption.add_space(4.0);
        chrome::caption_buttons(&mut caption);
        caption.add_space(8.0);
        caption.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let ready = self.engine == Engine::Ready;
            let can_export = ready && !self.project.is_empty() && !self.export.busy();
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::FILE_EXPORT), "Exportar", 34.0, can_export).clicked() {
                self.pause();
                self.export.open_dialog(&self.project);
            }
            ui.add_space(6.0);
            let menu = widgets::icon_button_sized(ui, icons::DOTS_THREE_OUTLINE, "Projeto", 36.0, None);
            egui::Popup::menu(&menu).show(|ui| {
                ui.set_min_width(240.0);
                if self.menu_action(ui, icons::HOUSE, "Início (todos os projetos)", Action::Home, true) {
                    self.go_home();
                }
                if self.menu_action(ui, icons::PLUS, "Novo projeto", Action::NewProject, true) {
                    self.new_project(&ctx);
                }
                if self.menu_action(ui, icons::FOLDER_OPEN, "Abrir projeto…", Action::OpenProject, true) {
                    self.pick_open(&ctx);
                }
                if self.menu_action(ui, icons::FLOPPY_DISK, "Salvar como…", Action::SaveAs, ready) {
                    self.save_as();
                }
                if widgets::menu_item(ui, icons::FOLDER, "Mostrar na pasta").clicked() {
                    let target = if self.path.exists() { self.path.clone() } else { projects_dir() };
                    let _ = core::shell::reveal(&target);
                }
                if self.menu_action(ui, icons::KEYBOARD, "Atalhos de teclado…", Action::Shortcuts, true) {
                    self.keys_ui.open = true;
                }
                let rec: Vec<PathBuf> = recents().into_iter().filter(|r| *r != self.path).take(6).collect();
                if !rec.is_empty() {
                    ui.separator();
                    ui.label(RichText::new("Recentes").font(font_semibold(12.0)).color(p.text_muted));
                    for r in rec {
                        let name = r.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                        if widgets::menu_item(ui, icons::MOVIE, &name).on_hover_text(r.to_string_lossy()).clicked() {
                            self.open_project(&ctx, &r);
                        }
                    }
                }
            });
            ui.add_space(4.0);
            let (tip_redo, tip_undo) = (self.keys.tip("Refazer", Action::Redo), self.keys.tip("Desfazer", Action::Undo));
            ui.add_enabled_ui(ready && self.history.can_redo(), |ui| {
                if widgets::icon_button_sized(ui, icons::ARROW_U_UP_RIGHT, &tip_redo, 36.0, None).clicked() {
                    self.redo();
                }
            });
            ui.add_enabled_ui(ready && (self.history.can_undo() || self.pending.is_some()), |ui| {
                if widgets::icon_button_sized(ui, icons::ARROW_U_UP_LEFT, &tip_undo, 36.0, None).clicked() {
                    self.undo();
                }
            });
        });
        let left = Rect::from_min_max(full.min + Vec2::new(10.0, 0.0), Pos2::new(full.center().x + 60.0, full.bottom()));
        let mut l = ui.new_child(egui::UiBuilder::new().max_rect(left).layout(Layout::left_to_right(Align::Center)));
        if widgets::icon_button_sized(&mut l, icons::HOUSE, &self.keys.tip("Início: todos os projetos", Action::Home), 34.0, None).clicked() {
            self.go_home();
        }
        l.add_space(2.0);
        if let Some(t) = &self.logo {
            l.add(egui::Image::new((t.id(), Vec2::splat(26.0))));
        }
        l.add_space(6.0);
        l.label(RichText::new("FiMotion").font(font_semibold(15.0)));
        l.add_space(8.0);
        l.label(RichText::new(icons::CARET_RIGHT).font(font(14.0)).color(p.text_muted));
        let mut name = self.project.name.clone();
        let r = l.add(
            egui::TextEdit::singleline(&mut name)
                .font(font(14.0))
                .frame(false)
                .desired_width(220.0)
                .text_color(p.text),
        );
        let r = r.on_hover_text("Nome do projeto (clique para mudar)");
        if r.changed() && !name.trim().is_empty() {
            self.project.name = name;
        }
        let status = if self.export.busy() {
            "Exportando…"
        } else if self.dirty || self.pending.is_some() {
            "Salvando…"
        } else if self.path.exists() {
            "Salvo"
        } else {
            ""
        };
        if !status.is_empty() {
            l.label(RichText::new(status).font(font(12.0)).color(p.text_muted));
        }
    }

    fn engine_card(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        egui::Frame::new()
            .fill(p.layer)
            .stroke(egui::Stroke::new(1.0_f32, p.outline_soft))
            .corner_radius(egui::CornerRadius::same(28))
            .inner_margin(egui::Margin::symmetric(28, 18))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.add_space((ui.available_height() / 2.0 - 140.0).max(10.0));
                ui.vertical_centered(|ui| {
                    ui.set_max_width(520.0);
                    let old = self.engine == Engine::Old;
                    ui.label(RichText::new(icons::MOVIE).font(font(48.0)).color(p.primary));
                    ui.add_space(6.0);
                    ui.label(widgets::title(if old { "Atualize o motor de vídeo" } else { "Editor de vídeo" }, 26.0));
                    ui.add_space(4.0);
                    let text = if old {
                        "O motor de vídeo instalado é de uma versão anterior. A atualização é baixada uma vez."
                    } else {
                        "O editor usa o FFmpeg para ler e gerar os vídeos. Ele é baixado uma vez e guardado na pasta do FiLume; depois tudo funciona sem internet."
                    };
                    ui.label(RichText::new(text).font(font(14.0)).color(p.text_muted));
                    ui.add_space(16.0);
                    let label = if self.installer.fetching() {
                        "Buscando…"
                    } else if old {
                        "Atualizar o motor"
                    } else {
                        "Baixar o motor"
                    };
                    if widgets::button_sized(ui, BtnKind::Filled, Some(icons::DOWNLOAD_SIMPLE), label, 40.0, !self.installer.busy()).clicked() {
                        let ctx = ui.ctx().clone();
                        self.install_msg = None;
                        self.installer.request_module(&ctx, vcompress::ENGINE_MODULE, "Motor de edição de vídeo");
                    }
                    if let Some(m) = &self.install_msg {
                        ui.add_space(8.0);
                        ui.label(RichText::new(m).font(font(12.5)).color(p.danger));
                    }
                });
            });
    }

    /// Item de menu com o atalho da ação à direita.
    fn menu_action(&self, ui: &mut egui::Ui, icon: &str, text: &str, a: Action, enabled: bool) -> bool {
        let h = self.keys.hint(a);
        let label = if h.is_empty() { text.to_string() } else { format!("{text}    {h}") };
        widgets::menu_item_enabled(ui, icon, &label, enabled).clicked()
    }

    /// Executa uma ação do registro (teclado, menu ou barra).
    pub fn run(&mut self, ctx: &egui::Context, a: Action) {
        match a {
            Action::Undo => self.undo(),
            Action::Redo => self.redo(),
            Action::Save => {
                self.commit();
                if self.save_now() {
                    self.notes.push((true, "Projeto salvo".into()));
                }
            }
            Action::SaveAs => self.save_as(),
            Action::NewProject => self.new_project(ctx),
            Action::OpenProject => self.pick_open(ctx),
            Action::Export => {
                if !self.project.is_empty() && !self.export.busy() {
                    self.pause();
                    self.export.open_dialog(&self.project);
                }
            }
            Action::Home => self.go_home(),
            Action::Copy => self.copy(),
            Action::Cut => {
                self.copy();
                self.delete_selected();
            }
            Action::Paste => self.paste(),
            Action::Duplicate => self.duplicate(),
            Action::Delete => {
                if self.words_have_selection() {
                    self.cut_selected_words();
                } else {
                    self.delete_selected();
                }
            }
            Action::SelectAll => self.select_all(),
            Action::Deselect => {
                self.sel.clear();
                self.stage.eyedrop = None;
            }
            Action::Group => {
                let s = self.sel.clone();
                self.project.group(&s);
            }
            Action::Ungroup => {
                let s = self.sel.clone();
                self.project.ungroup(&s);
            }
            Action::Split => self.split_at_playhead(),
            Action::SplitDeleteLeft => self.split_delete(true),
            Action::SplitDeleteRight => self.split_delete(false),
            Action::TogglePlay => self.toggle_play(),
            Action::FrameBack => self.step_frames(-1),
            Action::FrameForward => self.step_frames(1),
            Action::SecondBack => {
                self.pause();
                self.seek(self.playhead - SEC);
            }
            Action::SecondForward => {
                self.pause();
                self.seek(self.playhead + SEC);
            }
            Action::GoStart => {
                self.pause();
                self.seek(0);
            }
            Action::GoEnd => {
                let d = self.duration();
                self.pause();
                self.seek(d);
            }
            Action::ZoomIn => self.tl.zoom_by(1.25),
            Action::ZoomOut => self.tl.zoom_by(0.8),
            Action::ZoomFit => self.tl.fit_pending = true,
            Action::ToggleSnap => {
                let m = !self.magnet;
                self.set_magnet(m);
                self.notes.push((true, if m { "Encaixe ligado".into() } else { "Encaixe desligado".into() }));
            }
            Action::ToggleMagnetic => self.toggle_magnetic(),
            Action::Shortcuts => self.keys_ui.open = true,
            Action::ToolSelect => self.set_tool(ops::Tool::Select),
            Action::ToolRazor => self.set_tool(ops::Tool::Razor),
            Action::ToolRoll => self.set_tool(ops::Tool::Roll),
            Action::ToolSlip => self.set_tool(ops::Tool::Slip),
            Action::ToolSlide => self.set_tool(ops::Tool::Slide),
            Action::ToggleRipple => self.toggle_ripple(),
            Action::RippleDelete => self.ripple_delete(),
            Action::ShuttleBack => self.shuttle(-1),
            Action::ShuttleStop => self.shuttle(0),
            Action::ShuttleForward => self.shuttle(1),
            Action::MarkIn => self.mark(false),
            Action::MarkOut => self.mark(true),
            Action::ClearInOut => self.clear_marks(),
            Action::GoIn => self.go_mark(false),
            Action::GoOut => self.go_mark(true),
            Action::Lift => self.lift(false),
            Action::Extract => self.lift(true),
            Action::Insert => self.insert_asset(false),
            Action::Overwrite => self.insert_asset(true),
            Action::AddMarker => self.add_marker(),
            Action::ToggleKeyframe => self.toggle_keyframe(),
            Action::NextKeyframe => self.jump_key(true),
            Action::PrevKeyframe => self.jump_key(false),
            Action::NextMarker => self.jump_marker(true),
            Action::PrevMarker => self.jump_marker(false),
            Action::FreezeFrame => self.freeze_frame(),
            Action::Reverse => self.reverse(),
            Action::RestoreAudio => self.restore_audio(),
            Action::MakeCompound => self.make_compound(),
            Action::BreakCompound => self.break_compound(),
            Action::EnterCompound => self.enter_compound(None),
            Action::LeaveCompound => self.leave_compound(),
        }
    }

    // ------------------------------------------------------------ compostos

    fn make_compound(&mut self) {
        let ids = self.project.with_groups(&self.sel);
        if ids.is_empty() {
            self.notes.push((false, "Selecione os itens que vão formar o composto".into()));
            return;
        }
        let n = self.project.sequences.len() + 1;
        match self.project.make_compound(&ids, &format!("Composto {n}")) {
            Some(id) => {
                self.sel = vec![id];
                self.notes.push((true, "Composto criado. Clique duas vezes nele para editar o que tem dentro".into()));
            }
            None => self.notes.push((false, "Não foi possível criar o composto (itens travados?)".into())),
        }
    }

    fn break_compound(&mut self) {
        let ids: Vec<u64> = self.sel.iter().copied().filter(|id| self.project.item(*id).is_some_and(|i| i.compound().is_some())).collect();
        if ids.is_empty() {
            self.notes.push((false, "Selecione um composto".into()));
            return;
        }
        let mut back = Vec::new();
        for id in ids {
            back.extend(self.project.break_compound(id));
        }
        self.sel = back;
    }

    /// Abre o composto (o selecionado, ou `id`) para editar.
    pub(super) fn enter_compound(&mut self, id: Option<u64>) {
        let id = id.or_else(|| self.sel.iter().copied().find(|i| self.project.item(*i).is_some_and(|x| x.compound().is_some())));
        let Some(id) = id else {
            self.notes.push((false, "Selecione um composto".into()));
            return;
        };
        self.commit();
        let start = self.project.item(id).map(|i| i.start).unwrap_or(0);
        let src_in = match self.project.item(id).map(|i| &i.kind) {
            Some(filume_core::vedit::ItemKind::Compound { src_in, .. }) => *src_in,
            _ => 0,
        };
        if self.project.enter(id) {
            self.pause();
            self.sel.clear();
            // o cursor fica no mesmo ponto do conteúdo
            let t = (self.playhead - start + src_in).max(0);
            self.seek(t);
            self.tl.fit_pending = true;
        }
    }

    pub(super) fn leave_compound(&mut self) {
        if self.project.open.is_empty() {
            return;
        }
        self.commit();
        self.pause();
        let seq = self.project.open.last().copied();
        let inner_t = self.playhead;
        if self.project.leave() {
            self.sel.clear();
            self.tl.fit_pending = true;
            // o cursor volta para o mesmo ponto, agora no tempo de fora
            let outer = self.project.tracks.iter().flat_map(|t| t.items.iter()).find(|i| seq.is_some() && i.compound() == seq).map(|i| {
                let filume_core::vedit::ItemKind::Compound { src_in, .. } = i.kind else { return i.start };
                (i.start + ((inner_t - src_in) as f64 / i.speed.max(0.01)) as i64).clamp(i.start, i.end())
            });
            let d = self.project.duration();
            self.seek(outer.unwrap_or(self.playhead).min(d));
            if let Some(id) = self.project.tracks.iter().flat_map(|t| t.items.iter()).find(|i| seq.is_some() && i.compound() == seq).map(|i| i.id) {
                self.sel = vec![id];
            }
        }
    }

    /// Liga/desliga a trilha principal magnética (vai para o desfazer).
    fn toggle_magnetic(&mut self) {
        self.project.magnetic = !self.project.magnetic;
        if self.project.magnetic {
            self.project.compact_main();
        }
        let msg = if self.project.magnetic {
            "Trilha principal magnética: os clipes dela ficam sempre colados"
        } else {
            "Trilha principal livre: os clipes podem ter espaços entre si"
        };
        self.notes.push((true, msg.into()));
    }

    /// Teclas apertadas neste quadro viram ações, pelo mapa de atalhos.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        // com um menu (ou a janelinha do marcador) aberto, Esc e as setas são dele
        if ctx.wants_keyboard_input() || self.export.modal_open() || self.keys_ui.blocks_keys() || egui::Popup::is_any_open(ctx) || self.tl.marker_edit.is_some() || self.kstate.curve.is_some() {
            return;
        }
        let pressed: Vec<(egui::Key, egui::Modifiers, bool)> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key { key, pressed: true, repeat, modifiers, .. } => Some((*key, *modifiers, *repeat)),
                    _ => None,
                })
                .collect()
        });
        for (key, mods, repeat) in pressed {
            let chord = Chord::new(key, mods);
            let Some(a) = self.keys.lookup(chord) else { continue };
            if repeat && !actions::def(a).repeat {
                continue;
            }
            ctx.input_mut(|i| i.consume_key(chord.modifiers(), key));
            self.run(ctx, a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_labels() {
        assert_eq!(fmt_time(0), "0:00,0");
        assert_eq!(fmt_time(62_550_000), "1:02,5");
        assert_eq!(fmt_time(3_723_000_000), "1:02:03");
        assert_eq!(fmt_len(5 * SEC), "5,0 s");
        assert_eq!(fmt_len(80 * SEC), "1:20");
    }
}
