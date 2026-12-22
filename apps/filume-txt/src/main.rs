//! FiTXT — textos, Markdown, código e dados do ecossistema FiLume.
//!
//! Etapas em docs/plano-texto.md. Aqui ficam a janela, as abas e os diálogos;
//! o texto em si está em `buffer` (edição), `view` (tela), `doc` (leitura) e
//! `save` (gravação).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod assoc;
mod buffer;
mod clock;
mod doc;
mod draft;
mod fonts;
mod format;
mod hl;
mod lang;
mod print;
mod raster;
mod save;
mod search;
mod soft;
mod tab;
mod view;

use buffer::{Eol, Sel};
use egui::{pos2, vec2, Align, Align2, Color32, CornerRadius, Key, KeyboardShortcut, Layout, Modifiers, Rect, RichText, Sense, Stroke, Ui, ViewportCommand};
use filume_core as core;
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{chrome, icons, instance, options, panel, theme, theme::font, theme::font_semibold, Toasts};
use save::{Format, Stamp};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tab::{Saved, Tab};

const APP_ID: &str = "filume.text";
const SIZES: std::ops::RangeInclusive<f32> = 8.0..=48.0;
const SIZE: f32 = 14.0;

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            o.push('.');
        }
        o.push(c);
    }
    o
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", thousands(n), if n == 1 { one } else { many })
}

#[derive(Clone, Copy, PartialEq)]
enum Cmd {
    New,
    Open,
    Save,
    SaveAs,
    SaveAll,
    Reload,
    Print,
    Close,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Find,
    Replace,
    Next,
    Prev,
    GoTo,
    Wrap,
    Numbers,
    ZoomIn,
    ZoomOut,
    Zoom0,
    NextTab,
    PrevTab,
    Options,
    Comment,
    Format,
    Compact,
    Fold,
    Unfold,
    FoldAll,
    UnfoldAll,
    AddNext,
    AddAll,
}

const CTRL: Modifiers = Modifiers::COMMAND;
const CTRL_SHIFT: Modifiers = Modifiers { shift: true, ..Modifiers::COMMAND };

const ALT_SHIFT: Modifiers = Modifiers { shift: true, ..Modifiers::ALT };

/// Os que têm Shift vêm antes: o egui aceita Shift a mais no atalho sem ele.
const KEYS: &[(Modifiers, Key, Cmd)] = &[
    (CTRL_SHIFT, Key::S, Cmd::SaveAs),
    (CTRL_SHIFT, Key::Tab, Cmd::PrevTab),
    (Modifiers::SHIFT, Key::F3, Cmd::Prev),
    (CTRL_SHIFT, Key::L, Cmd::AddAll),
    (CTRL_SHIFT, Key::OpenBracket, Cmd::Fold),
    (CTRL_SHIFT, Key::OpenCurlyBracket, Cmd::Fold),
    (CTRL_SHIFT, Key::CloseBracket, Cmd::Unfold),
    (CTRL_SHIFT, Key::CloseCurlyBracket, Cmd::Unfold),
    (ALT_SHIFT, Key::F, Cmd::Format),
    (CTRL, Key::D, Cmd::AddNext),
    (CTRL, Key::Semicolon, Cmd::Comment),
    (CTRL, Key::Slash, Cmd::Comment),
    (CTRL, Key::N, Cmd::New),
    (CTRL, Key::T, Cmd::New),
    (CTRL, Key::O, Cmd::Open),
    (CTRL, Key::S, Cmd::Save),
    (CTRL, Key::P, Cmd::Print),
    (CTRL, Key::W, Cmd::Close),
    (CTRL, Key::F4, Cmd::Close),
    (CTRL, Key::F, Cmd::Find),
    (CTRL, Key::H, Cmd::Replace),
    (CTRL, Key::G, Cmd::GoTo),
    (CTRL, Key::Tab, Cmd::NextTab),
    (CTRL, Key::PageDown, Cmd::NextTab),
    (CTRL, Key::PageUp, Cmd::PrevTab),
    (Modifiers::NONE, Key::F3, Cmd::Next),
    (CTRL, Key::Equals, Cmd::ZoomIn),
    (CTRL, Key::Plus, Cmd::ZoomIn),
    (CTRL, Key::Minus, Cmd::ZoomOut),
    (CTRL, Key::Num0, Cmd::Zoom0),
];

enum Dialog {
    CloseTab(u64),
    CloseApp,
    Overwrite(u64),
    Unmappable(u64, char),
    Reload(u64),
    GoTo(String),
    Print(Box<PrintDlg>),
}

struct PrintDlg {
    tab: u64,
    o: print::Opts,
    printers: Vec<core::print::Printer>,
    preview: print::Preview,
    page: usize,
    job: Option<print::Progress>,
}

#[derive(Default)]
struct Find {
    open: bool,
    replace: bool,
    q: search::Query,
    with: String,
    finder: search::Finder,
    focus: bool,
    down: bool,
    /// Ir até a primeira ocorrência a partir daqui quando a busca terminar.
    jump: Option<usize>,
    origin: usize,
}

struct Prefs {
    size: f32,
    wrap: bool,
    numbers: bool,
    colors: bool,
    pairs: bool,
}

struct App {
    tabs: Vec<Tab>,
    cur: usize,
    next_id: u64,
    prefs: Prefs,
    find: Find,
    dialog: Option<Dialog>,
    options_open: bool,
    assoc: Option<(f64, assoc::Summary)>,
    toasts: Toasts,
    drafts: draft::Drafts,
    draft_at: Instant,
    /// Só a primeira janela recupera rascunhos.
    primary: bool,
    started: bool,
    quit: bool,
    /// Fechar o programa quando as gravações terminarem.
    closing: bool,
    check_at: Instant,
    checked: Arc<Mutex<Option<Vec<(u64, Option<Stamp>)>>>>,
    denied_at: f64,
    title: String,
    show_tab: bool,
    timed: bool,
}

fn same_file(a: &Path, b: &Path) -> bool {
    let f = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| p.into()).to_string_lossy().into_owned();
    if cfg!(windows) { f(a).to_lowercase() == f(b).to_lowercase() } else { f(a) == f(b) }
}

impl App {
    fn new(loaders: Vec<doc::Loader>, primary: bool) -> App {
        let get = core::settings::get;
        let mut a = App {
            tabs: vec![],
            cur: 0,
            next_id: 1,
            prefs: Prefs {
                size: get("txt.size").and_then(|s| s.parse().ok()).filter(|s| SIZES.contains(s)).unwrap_or(SIZE),
                wrap: core::settings::get_bool("txt.wrap", true),
                numbers: core::settings::get_bool("txt.numbers", true),
                colors: core::settings::get_bool("txt.colors", true),
                pairs: core::settings::get_bool("txt.pairs", true),
            },
            find: Find::default(),
            dialog: None,
            options_open: false,
            assoc: None,
            toasts: Toasts::default(),
            drafts: draft::Drafts::new(core::data_dir().join("fitxt-rascunhos")),
            draft_at: Instant::now(),
            primary,
            started: false,
            quit: false,
            closing: false,
            check_at: Instant::now(),
            checked: Arc::default(),
            denied_at: -10.0,
            title: String::new(),
            show_tab: true,
            timed: std::env::var_os("FITXT_TEMPO").is_none(),
        };
        for l in loaders {
            let id = a.id();
            a.tabs.push(Tab::load(id, l));
        }
        if a.tabs.is_empty() {
            a.blank();
        }
        a.cur = a.tabs.len() - 1;
        a
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id - 1
    }

    fn blank(&mut self) {
        let name = (1..).map(|n| if n == 1 { "Sem título".to_string() } else { format!("Sem título {n}") }).find(|n| !self.tabs.iter().any(|t| t.name == *n)).unwrap();
        let id = self.id();
        self.tabs.push(Tab::blank(id, name));
        self.cur = self.tabs.len() - 1;
        self.show_tab = true;
    }

    fn open(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.show_tab = true;
        if let Some(i) = self.tabs.iter().position(|t| t.path.as_ref().is_some_and(|p| same_file(p, &path))) {
            self.cur = i;
            return;
        }
        let l = doc::Loader::start(std::path::absolute(&path).unwrap_or(path), None);
        l.attach(ctx);
        let id = self.id();
        let t = Tab::load(id, l);
        // a aba vazia em que nada foi escrito dá lugar ao arquivo
        if self.tabs[self.cur].untouched() {
            self.tabs[self.cur] = t;
        } else {
            self.tabs.push(t);
            self.cur = self.tabs.len() - 1;
        }
    }

    fn pick_open(&mut self, ctx: &egui::Context) {
        let mut d = rfd::FileDialog::new().set_title("Abrir");
        if let Some(p) = self.tabs[self.cur].path.as_ref().and_then(|p| p.parent()) {
            d = d.set_directory(p);
        }
        for p in d.pick_files().unwrap_or_default() {
            self.open(ctx, p);
        }
    }

    fn pick_save(&self, i: usize) -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("FITXT_SALVAR_COMO") {
            return Some(p.into()); // testes: sem o diálogo do sistema
        }
        let t = &self.tabs[i];
        let name = if t.path.is_some() || t.name.contains('.') { t.name.clone() } else { format!("{}.txt", t.name) };
        let mut d = rfd::FileDialog::new().set_title("Salvar como").set_file_name(name).add_filter("Texto", &["txt"]).add_filter("Todos os arquivos", &["*"]);
        if let Some(p) = t.path.as_ref().and_then(|p| p.parent()) {
            d = d.set_directory(p);
        }
        d.save_file()
    }

    /// Começa a gravar. `false`: desistiu, falta uma resposta ou não dá.
    fn save(&mut self, ctx: &egui::Context, i: usize, new_name: bool, force: bool) -> bool {
        if self.tabs[i].saving.is_some() {
            return true;
        }
        if let Some(l) = self.tabs[i].lock {
            self.toasts.warning(l);
            return false;
        }
        let path = match self.tabs[i].path.clone().filter(|_| !new_name) {
            Some(p) => {
                let t = &self.tabs[i];
                let changed = t.disk.is_some() && save::stamp(&p).is_ok_and(|s| Some(s) != t.disk);
                if changed && !force {
                    self.dialog = Some(Dialog::Overwrite(t.id));
                    return false;
                }
                p
            }
            None => {
                let Some(p) = self.pick_save(i) else { return false };
                let id = self.tabs[i].id;
                if self.tabs.iter().any(|t| t.id != id && t.path.as_ref().is_some_and(|q| same_file(q, &p))) {
                    self.toasts.warning("Esse arquivo está aberto em outra aba. Escolha outro nome.");
                    return false;
                }
                p
            }
        };
        self.tabs[i].save_to(ctx, path);
        true
    }

    fn save_all(&mut self, ctx: &egui::Context, close: bool) -> bool {
        for i in 0..self.tabs.len() {
            if self.tabs[i].dirty() && self.tabs[i].saving.is_none() {
                self.cur = i;
                if !self.save(ctx, i, false, false) {
                    return false;
                }
            }
        }
        self.closing = close;
        true
    }

    fn close(&mut self, ctx: &egui::Context, i: usize) {
        if self.tabs[i].dirty() {
            self.cur = i;
            self.show_tab = true;
            self.dialog = Some(Dialog::CloseTab(self.tabs[i].id));
            return;
        }
        if self.tabs[i].saving.is_some() {
            self.tabs[i].then_close = true;
            return;
        }
        self.drop_tab(ctx, i);
    }

    /// Fecha sem perguntar.
    fn drop_tab(&mut self, ctx: &egui::Context, i: usize) {
        let was_blank = self.tabs[i].untouched();
        let t = self.tabs.remove(i);
        self.forget_draft(&t);
        if i < self.cur || self.cur >= self.tabs.len() {
            self.cur = self.cur.saturating_sub(1);
        }
        if self.tabs.is_empty() {
            self.blank();
            if was_blank {
                self.quit = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        self.show_tab = true;
    }

    fn forget_draft(&mut self, t: &Tab) {
        if t.draft.is_some() {
            let f = self.drafts.file(t.id);
            self.drafts.remove(f);
        }
        if let Some(f) = &t.old_draft {
            self.drafts.remove(f.clone());
        }
    }

    fn run(&mut self, ctx: &egui::Context, c: Cmd) {
        let i = self.cur;
        let editable = self.tabs[i].lock.is_none();
        match c {
            Cmd::New => self.blank(),
            Cmd::Open => self.pick_open(ctx),
            Cmd::Save | Cmd::SaveAs => {
                self.save(ctx, i, c == Cmd::SaveAs, false);
            }
            Cmd::SaveAll => {
                self.save_all(ctx, false);
                self.cur = i;
            }
            Cmd::Reload => {
                if self.tabs[i].dirty() {
                    self.dialog = Some(Dialog::Reload(self.tabs[i].id));
                } else {
                    self.tabs[i].reload(ctx, None);
                }
            }
            Cmd::Print => self.open_print(),
            Cmd::Close => self.close(ctx, i),
            Cmd::Undo | Cmd::Redo if editable => {
                let t = &mut self.tabs[i];
                if c == Cmd::Undo { t.buf.undo() } else { t.buf.redo() };
                t.view.reveal = true;
            }
            Cmd::Copy | Cmd::Cut => {
                let b = &mut self.tabs[i].buf;
                if b.any_selected() {
                    ctx.copy_text(b.selected());
                    if c == Cmd::Cut && editable {
                        b.cut();
                    }
                }
            }
            Cmd::Paste => ctx.send_viewport_cmd(ViewportCommand::RequestPaste),
            Cmd::SelectAll => {
                let b = &mut self.tabs[i].buf;
                b.select(Sel { anchor: 0, head: b.text().len_chars() });
            }
            Cmd::Find | Cmd::Replace => {
                let b = &self.tabs[i].buf;
                let r = b.sel.range();
                self.find.origin = r.start;
                if !r.is_empty() && r.len() < 200 && b.text().char_to_line(r.start) == b.text().char_to_line(r.end) {
                    self.find.q.text = b.text().slice(r.clone()).to_string();
                }
                self.find.open = true;
                self.find.replace = c == Cmd::Replace && editable;
                self.find.focus = true;
            }
            Cmd::Next => self.step(ctx, false),
            Cmd::Prev => self.step(ctx, true),
            Cmd::GoTo => self.dialog = Some(Dialog::GoTo(String::new())),
            Cmd::Wrap => {
                self.prefs.wrap = !self.prefs.wrap;
                self.tabs[i].view.reveal = true;
                let _ = core::settings::set_bool("txt.wrap", self.prefs.wrap);
            }
            Cmd::Numbers => {
                self.prefs.numbers = !self.prefs.numbers;
                let _ = core::settings::set_bool("txt.numbers", self.prefs.numbers);
            }
            Cmd::ZoomIn => self.zoom(self.prefs.size + 1.0),
            Cmd::ZoomOut => self.zoom(self.prefs.size - 1.0),
            Cmd::Zoom0 => self.zoom(SIZE),
            Cmd::NextTab => self.cur = (i + 1) % self.tabs.len(),
            Cmd::PrevTab => self.cur = (i + self.tabs.len() - 1) % self.tabs.len(),
            Cmd::Options => self.options_open = true,
            Cmd::Comment if editable => {
                let t = &mut self.tabs[i];
                if t.lang.is_some_and(|l| t.buf.comment(l.line, l.block)) {
                    t.view.reveal = true;
                } else {
                    self.toasts.info(match t.lang {
                        None => "Escolha a linguagem no rodapé para usar comentários.".to_string(),
                        Some(l) => format!("{} não tem comentários.", l.name),
                    });
                }
            }
            Cmd::Format | Cmd::Compact if editable => self.format(c == Cmd::Compact),
            Cmd::Fold | Cmd::Unfold => {
                let t = &mut self.tabs[i];
                t.view.fold_here(&mut t.buf, c == Cmd::Fold);
            }
            Cmd::FoldAll | Cmd::UnfoldAll => {
                let t = &mut self.tabs[i];
                t.view.fold_all(&mut t.buf, c == Cmd::FoldAll);
            }
            Cmd::AddNext => {
                let t = &mut self.tabs[i];
                if t.buf.add_next() {
                    t.view.reveal = true;
                } else if !t.buf.sel.is_empty() {
                    self.toasts.info("Não há outra igual.");
                }
            }
            Cmd::AddAll => {
                let n = self.tabs[i].buf.add_all();
                if n > 1 {
                    self.toasts.info(format!("{} ao mesmo tempo. Esc volta a um cursor.", plural(n, "seleção", "seleções")));
                }
            }
            Cmd::Undo | Cmd::Redo | Cmd::Comment | Cmd::Format | Cmd::Compact => {}
        }
        if self.cur != i {
            self.show_tab = true;
        }
    }

    /// JSON ou XML em ordem, ou numa linha só.
    fn format(&mut self, compact: bool) {
        let t = &mut self.tabs[self.cur];
        let text = t.buf.text().to_string();
        let json = match t.lang.map(|l| l.id) {
            Some("json") => true,
            Some("xml") => false,
            None if text.trim_start().starts_with(['{', '[']) => true,
            None if text.trim_start().starts_with('<') => false,
            _ => return self.toasts.info("Formatar funciona com JSON e XML."),
        };
        // um texto comum com JSON dentro passa a ser JSON
        if t.lang.is_none() {
            t.set_lang(lang::by_id(if json { "json" } else { "xml" }));
        }
        let unit = (!compact).then_some(t.buf.style.unit.as_str());
        match if json { format::json(&text, unit) } else { format::xml(&text, unit) } {
            Ok(new) => {
                let new = buffer::with_eol(&new, t.buf.eol);
                if new == text {
                    return self.toasts.info(if compact { "Já está compacto." } else { "Já está formatado." });
                }
                // o cursor fica junto do mesmo caractere
                let n = text.chars().take(t.buf.sel.head).filter(|c| !c.is_whitespace()).count();
                let at = new.chars().enumerate().filter(|(_, c)| !c.is_whitespace()).nth(n).map_or(new.chars().count(), |(i, _)| i);
                t.buf.replace_all(ropey::Rope::from_str(&new), Sel::at(at));
                t.view.reveal = true;
            }
            Err(e) => {
                let r = t.buf.text();
                let at = r.byte_to_char(e.at);
                let line = r.char_to_line(at) + 1;
                t.buf.select(Sel::at(at));
                t.view.reveal = true;
                self.toasts.warning(format!("Linha {}: {}.", thousands(line), e.why));
            }
        }
    }

    fn zoom(&mut self, s: f32) {
        self.prefs.size = s.clamp(*SIZES.start(), *SIZES.end());
        let _ = core::settings::set("txt.size", &format!("{:.1}", self.prefs.size));
    }

    // -------------------------------------------------------- localizar

    fn refind(&mut self, ctx: &egui::Context) {
        let t = &self.tabs[self.cur];
        self.find.finder.update(ctx, t.id, t.buf.rev(), t.buf.text(), &self.find.q);
    }

    fn select_hit(&mut self, n: usize) {
        let h = self.find.finder.hits[n].clone();
        let t = &mut self.tabs[self.cur];
        let r = t.buf.text();
        let (a, b) = (r.byte_to_char(h.start), r.byte_to_char(h.end));
        t.buf.select(Sel { anchor: a, head: b });
        t.view.reveal = true;
    }

    fn step(&mut self, ctx: &egui::Context, back: bool) {
        if self.find.q.text.is_empty() {
            return self.run(ctx, Cmd::Find);
        }
        self.refind(ctx);
        let hits = self.find.finder.hits.clone();
        if hits.is_empty() {
            return;
        }
        let b = &self.tabs[self.cur].buf;
        let s = b.sel.range();
        let (a, e) = (b.text().char_to_byte(s.start), b.text().char_to_byte(s.end));
        let n = if back {
            hits.partition_point(|h| h.end <= a).checked_sub(1).unwrap_or(hits.len() - 1)
        } else {
            let n = hits.partition_point(|h| h.start < e);
            if n == hits.len() { 0 } else { n }
        };
        self.find.jump = None;
        self.select_hit(n);
    }

    /// Ocorrência que está selecionada agora.
    fn current_hit(&self) -> Option<usize> {
        let b = &self.tabs[self.cur].buf;
        let s = b.sel.range();
        if s.is_empty() {
            return None;
        }
        let a = b.text().char_to_byte(s.start);
        let n = self.find.finder.hits.partition_point(|h| h.start < a);
        self.find.finder.hits.get(n).filter(|h| h.start == a && h.end == b.text().char_to_byte(s.end)).map(|_| n)
    }

    fn replace_one(&mut self, ctx: &egui::Context) {
        self.refind(ctx);
        if let (Some(n), Ok(re)) = (self.current_hit(), self.find.q.compile()) {
            let h = self.find.finder.hits[n].clone();
            let b = &mut self.tabs[self.cur].buf;
            let s = search::replacement(b.text(), &re, &self.find.q, &h, &self.find.with);
            b.replace(b.sel.range(), &s, buffer::Kind::Other);
            self.find.origin = b.sel.head;
        }
        self.step(ctx, false);
        if self.find.finder.busy {
            self.find.jump = Some(self.find.origin);
        }
    }

    fn replace_all(&mut self) {
        let Ok(re) = self.find.q.compile() else { return };
        let b = &mut self.tabs[self.cur].buf;
        let (t, n) = search::replace_all(b.text(), &re, &self.find.q, &self.find.with);
        if n > 0 {
            let s = b.sel;
            b.replace_all(t, s);
        }
        self.toasts.info(if n == 0 { "Nada para substituir.".to_string() } else { format!("{} feitas.", plural(n, "substituição", "substituições")).replace("substituição feitas", "substituição feita") });
    }

    fn find_bar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let (mut step, mut close, mut one, mut all) = (None, false, false, false);
        let before = self.find.q.clone();
        let editable = self.tabs[self.cur].lock.is_none();
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        ui.horizontal(|ui| {
            let r = panel::field(ui, &p, &mut self.find.q.text, "localizar", "Localizar", 280.0);
            if std::mem::take(&mut self.find.focus) {
                r.request_focus();
                if let Some(mut s) = egui::TextEdit::load_state(&ctx, r.id) {
                    let n = self.find.q.text.chars().count();
                    s.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
                    s.store(&ctx, r.id);
                }
            }
            // Tab vai direto para "Substituir por"
            if r.has_focus() && self.find.replace && editable {
                ctx.memory_mut(|m| m.set_focus_lock_filter(r.id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, ..Default::default() }));
                self.find.down = ui.input(|i| i.key_pressed(Key::Tab) && !i.modifiers.any());
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                step = Some(ui.input(|i| i.modifiers.shift));
                r.request_focus();
            }
            for (on, label, tip) in [
                (&mut self.find.q.case, "Aa", "Diferenciar maiúsculas e minúsculas"),
                (&mut self.find.q.word, "Palavra", "Só palavras inteiras"),
                (&mut self.find.q.regex, ".*", "Expressão regular"),
            ] {
                if toggle(ui, *on, label).on_hover_text(tip).clicked() {
                    *on = !*on;
                }
            }
            if widgets::icon_button_sized(ui, icons::ARROW_UP, "Anterior (Shift+F3)", 34.0, None).clicked() {
                step = Some(true);
            }
            if widgets::icon_button_sized(ui, icons::ARROW_DOWN, "Próxima (F3)", 34.0, None).clicked() {
                step = Some(false);
            }
            let n = self.find.finder.hits.len();
            let (text, bad) = match &self.find.finder.error {
                Some(e) => (e.clone(), true),
                None if self.find.q.text.is_empty() => (String::new(), false),
                None if self.find.finder.busy => ("Procurando…".into(), false),
                None if n == 0 => ("Nada encontrado".into(), true),
                None => {
                    let total = if n >= search::MAX_HITS { format!("mais de {}", thousands(n)) } else { thousands(n) };
                    (self.current_hit().map_or(total.clone(), |i| format!("{} de {total}", thousands(i + 1))), false)
                }
            };
            ui.label(RichText::new(text).font(font(13.0)).color(if bad { p.danger } else { p.text_muted }));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = widgets::icon_button_sized(ui, icons::X, "Fechar (Esc)", 34.0, None).clicked();
                if editable && !self.find.replace && widgets::button_small(ui, BtnKind::Text, Some(icons::REPLACE), "Substituir").clicked() {
                    self.find.replace = true;
                }
            });
        });
        if self.find.replace && editable {
            ui.horizontal(|ui| {
                let r = panel::field(ui, &p, &mut self.find.with, "substituir", "Substituir por", 280.0);
                if std::mem::take(&mut self.find.down) {
                    r.request_focus();
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    one = true;
                    r.request_focus();
                }
                let ok = !self.find.finder.hits.is_empty();
                one |= widgets::button_sized(ui, BtnKind::Tonal, None, "Substituir", 34.0, ok).clicked() && ok;
                all = widgets::button_sized(ui, BtnKind::Outlined, None, "Substituir tudo", 34.0, ok || self.find.finder.busy).clicked();
                if self.find.q.regex {
                    ui.label(RichText::new("$1, $2… usam os grupos da expressão").font(font(12.0)).color(p.text_muted));
                }
            });
        }
        if before != self.find.q {
            self.find.jump = Some(self.find.origin);
            self.refind(&ctx);
        }
        if let Some(back) = step {
            self.step(&ctx, back);
        }
        if one {
            self.replace_one(&ctx);
        }
        if all {
            self.replace_all();
        }
        if close || ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.close_find(&ctx);
        }
    }

    fn close_find(&mut self, ctx: &egui::Context) {
        self.find.open = false;
        ctx.memory_mut(|m| {
            if let Some(f) = m.focused() {
                m.surrender_focus(f);
            }
        });
    }

    // -------------------------------------------------------- a cada quadro

    fn background(&mut self, ctx: &egui::Context) {
        if !self.started {
            self.started = true;
            std::thread::spawn(assoc::refresh);
            if self.primary {
                for (f, d) in self.drafts.leftovers() {
                    let id = self.id();
                    let t = Tab::restore(id, f, d);
                    // o arquivo recém-aberto dá lugar à versão com as alterações
                    self.tabs.retain(|x| !(x.untouched() || x.path.is_some() && x.path == t.path));
                    self.tabs.push(t);
                    self.cur = self.tabs.len() - 1;
                }
            }
        }
        for p in instance::take() {
            self.open(ctx, p);
        }
        for i in (0..self.tabs.len()).rev() {
            if self.tabs[i].poll_load() && i == self.cur {
                ctx.request_repaint();
            }
            let t = &mut self.tabs[i];
            if t.error.is_none() && !t.loading() && t.disk.is_some() && !std::mem::replace(&mut t.recent, true) {
                if let Some(p) = t.path.clone() {
                    std::thread::spawn(move || core::recents::add(&p, APP_ID, core::Kind::Text));
                }
            }
            match self.tabs[i].poll_save() {
                Some(Saved::Done) => {
                    if self.tabs[i].then_close && !self.tabs[i].dirty() {
                        self.drop_tab(ctx, i);
                    }
                }
                Some(Saved::Failed(e)) => {
                    self.closing = false;
                    self.cur = i;
                    match e {
                        save::Error::Unmappable(c) => self.dialog = Some(Dialog::Unmappable(self.tabs[i].id, c)),
                        save::Error::Io(e) => self.toasts.error(format!("Não foi possível salvar {}: {}. O arquivo original não foi alterado.", self.tabs[i].name, io_text(&e))),
                    }
                }
                None => {}
            }
        }
        if self.closing && self.dialog.is_none() && self.tabs.iter().all(|t| t.saving.is_none()) {
            if self.tabs.iter().any(|t| t.dirty()) {
                // algo mudou enquanto gravava
                self.closing = false;
                self.dialog = Some(Dialog::CloseApp);
            } else {
                self.quit = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        fonts::poll(ctx);
        self.keep_drafts(ctx);
        self.check_disk(ctx);
    }

    fn keep_drafts(&mut self, ctx: &egui::Context) {
        const EVERY: Duration = Duration::from_secs(3);
        let now = |t: &Tab| (t.buf.rev(), t.format);
        for i in 0..self.tabs.len() {
            let t = &self.tabs[i];
            if !t.dirty() && t.saving.is_none() && (t.draft.is_some() || t.old_draft.is_some()) {
                let mut t = self.tabs.remove(i);
                self.forget_draft(&t);
                (t.draft, t.old_draft) = (None, None);
                self.tabs.insert(i, t);
            }
        }
        if !self.tabs.iter().any(|t| t.dirty() && t.draft != Some(now(t))) {
            return;
        }
        // em textos enormes, menos vezes
        let big = self.tabs.iter().filter(|t| t.dirty()).map(|t| t.buf.text().len_bytes()).max().unwrap_or(0);
        let every = if big > 20 << 20 { EVERY * 10 } else { EVERY };
        if let Some(left) = every.checked_sub(self.draft_at.elapsed()) {
            ctx.request_repaint_after(left);
            return;
        }
        self.draft_at = Instant::now();
        for t in &mut self.tabs {
            if t.dirty() && t.draft != Some(now(t)) {
                self.drafts.write(t.id, t.to_draft());
                t.draft = Some(now(t));
                if let Some(f) = t.old_draft.take() {
                    self.drafts.remove(f);
                }
            }
        }
    }

    /// Confere se os arquivos mudaram fora daqui. Em segundo plano: uma pasta
    /// de rede fora do ar pode levar segundos para responder.
    fn check_disk(&mut self, ctx: &egui::Context) {
        if let Some(v) = self.checked.lock().unwrap().take() {
            for (id, s) in v {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
                    t.check(s);
                }
            }
        }
        if !ctx.input(|i| i.focused) || self.check_at.elapsed() < Duration::from_secs(2) || Arc::strong_count(&self.checked) > 1 {
            return;
        }
        self.check_at = Instant::now();
        let v: Vec<_> = self.tabs.iter().filter(|t| t.disk.is_some() && t.saving.is_none()).filter_map(|t| Some((t.id, t.path.clone()?, t.disk))).collect();
        if v.is_empty() {
            return;
        }
        let (slot, ctx) = (self.checked.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut news = false;
            let r = v
                .into_iter()
                .map(|(id, p, old)| {
                    let s = save::stamp(&p).ok();
                    news |= s != old;
                    (id, s)
                })
                .collect();
            *slot.lock().unwrap() = Some(r);
            drop(slot);
            if news {
                ctx.request_repaint();
            }
        });
    }

    // -------------------------------------------------------- desenho

    fn tab_strip(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        chrome::drag_region(ui, ui.max_rect(), "abas");
        let (mut go, mut shut) = (None, None);
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            ui.add_space(4.0);
            chrome::caption_buttons(ui);
            ui.add_space(24.0);
            let w = ui.available_width() - 40.0;
            ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                egui::ScrollArea::horizontal()
                    .id_salt("abas")
                    .max_width(w)
                    .auto_shrink([true, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for (i, t) in self.tabs.iter().enumerate() {
                                let on = i == self.cur;
                                let mut job = egui::text::LayoutJob::simple_singleline(t.name.clone(), if on { font_semibold(13.5) } else { font(13.5) }, if on { p.text } else { p.text_muted });
                                job.wrap = egui::text::TextWrapping::truncate_at_width(180.0);
                                let g = ui.painter().layout_job(job);
                                let (r, resp) = ui.allocate_exact_size(vec2((g.size().x + 52.0).max(110.0), 34.0), Sense::click());
                                let hover = resp.contains_pointer();
                                let fill = if on { p.layer } else { theme::state_layer(p.text, if hover { 0.07 } else { 0.0 }) };
                                ui.painter().rect_filled(r, CornerRadius::same(12), fill);
                                ui.painter().galley(pos2(r.left() + 14.0, r.center().y - g.size().y / 2.0), g, p.text);
                                let x = Rect::from_center_size(pos2(r.right() - 18.0, r.center().y), vec2(24.0, 24.0));
                                let xr = ui.interact(x, resp.id.with("x"), Sense::click()).on_hover_text("Fechar aba (Ctrl+W)");
                                xr.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Fechar {}", t.name)));
                                if xr.hovered() {
                                    ui.painter().rect_filled(x, CornerRadius::same(12), theme::state_layer(p.text, 0.1));
                                }
                                if t.saving.is_some() || t.loading() {
                                    ui.painter().circle_stroke(x.center(), 4.0, Stroke::new(1.5_f32, p.primary));
                                } else if t.dirty() && !xr.hovered() {
                                    ui.painter().circle_filled(x.center(), 4.0, p.primary);
                                } else if on || hover {
                                    ui.painter().text(x.center(), Align2::CENTER_CENTER, icons::X, font(13.0), p.text_muted);
                                }
                                let tip = t.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "Ainda não foi salvo".into());
                                resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, on, format!("Aba {}{}", t.name, if t.dirty() { ", com alterações" } else { "" })));
                                if on && std::mem::take(&mut self.show_tab) {
                                    ui.scroll_to_rect(r, None);
                                }
                                if xr.clicked() || resp.middle_clicked() {
                                    shut = Some(i);
                                } else if resp.on_hover_text(tip).clicked() {
                                    go = Some(i);
                                }
                            }
                        });
                    });
                if widgets::icon_button_sized(ui, icons::PLUS, "Nova aba (Ctrl+N)", 34.0, None).clicked() {
                    self.blank();
                }
            });
        });
        if let Some(i) = go {
            self.cur = i;
            self.show_tab = true;
        }
        if let Some(i) = shut {
            self.close(&ctx, i);
        }
    }

    fn menus(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let mut cmd = None;
        let t = &self.tabs[self.cur];
        let (edit, some, disk) = (t.lock.is_none(), t.buf.any_selected(), t.path.is_some());
        let (fold, comment) = (t.view.can_fold(), edit && t.lang.is_some_and(|l| !l.line.is_empty() || l.block.is_some()));
        let data = edit && t.lang.is_none_or(|l| matches!(l.id, "json" | "xml"));
        let (undo, redo) = (edit && t.buf.can_undo(), edit && t.buf.can_redo());
        let mut item = |ui: &mut Ui, icon: &str, label: &str, key: &str, on: bool, c: Cmd| {
            let b = egui::Button::new(RichText::new(format!("{icon}   {label}"))).shortcut_text(RichText::new(key).font(font(12.0))).frame(false).min_size(vec2(270.0, 32.0));
            if ui.add_enabled(on, b).clicked() {
                cmd = Some(c);
                ui.close();
            }
        };
        ui.spacing_mut().item_spacing.x = 2.0;
        menu(ui, "Arquivo", |ui| {
            item(ui, icons::PLUS, "Novo", "Ctrl+N", true, Cmd::New);
            item(ui, icons::FOLDER_OPEN, "Abrir…", "Ctrl+O", true, Cmd::Open);
            ui.separator();
            item(ui, icons::FLOPPY_DISK, "Salvar", "Ctrl+S", edit, Cmd::Save);
            item(ui, icons::FILE_EXPORT, "Salvar como…", "Ctrl+Shift+S", edit, Cmd::SaveAs);
            item(ui, icons::CHECKS, "Salvar tudo", "", true, Cmd::SaveAll);
            item(ui, icons::ARROWS_CLOCKWISE, "Recarregar do disco", "", disk, Cmd::Reload);
            ui.separator();
            item(ui, icons::PRINTER, "Imprimir…", "Ctrl+P", true, Cmd::Print);
            item(ui, icons::X, "Fechar aba", "Ctrl+W", true, Cmd::Close);
        });
        menu(ui, "Editar", |ui| {
            item(ui, icons::ARROW_U_UP_LEFT, "Desfazer", "Ctrl+Z", undo, Cmd::Undo);
            item(ui, icons::ARROW_U_UP_RIGHT, "Refazer", "Ctrl+Y", redo, Cmd::Redo);
            ui.separator();
            item(ui, icons::CUT, "Recortar", "Ctrl+X", edit && some, Cmd::Cut);
            item(ui, icons::COPY, "Copiar", "Ctrl+C", some, Cmd::Copy);
            item(ui, icons::CLIPBOARD_TEXT, "Colar", "Ctrl+V", edit, Cmd::Paste);
            item(ui, icons::SELECT_ALL, "Selecionar tudo", "Ctrl+A", true, Cmd::SelectAll);
            ui.separator();
            item(ui, icons::SEARCH, "Localizar…", "Ctrl+F", true, Cmd::Find);
            item(ui, icons::REPLACE, "Substituir…", "Ctrl+H", edit, Cmd::Replace);
            item(ui, icons::LIST_NUMBERS, "Ir para a linha…", "Ctrl+G", true, Cmd::GoTo);
        });
        menu(ui, "Código", |ui| {
            let none = "\u{2003}";
            item(ui, none, "Comentar ou descomentar", "Ctrl+;", comment, Cmd::Comment);
            item(ui, none, "Formatar JSON ou XML", "Alt+Shift+F", data, Cmd::Format);
            item(ui, none, "Compactar JSON ou XML", "", data, Cmd::Compact);
            ui.separator();
            item(ui, none, "Selecionar próxima igual", "Ctrl+D", true, Cmd::AddNext);
            item(ui, none, "Selecionar todas iguais", "Ctrl+Shift+L", true, Cmd::AddAll);
            ui.separator();
            item(ui, icons::CARET_RIGHT, "Dobrar bloco", "Ctrl+Shift+[", fold, Cmd::Fold);
            item(ui, icons::CARET_DOWN, "Abrir bloco", "Ctrl+Shift+]", fold, Cmd::Unfold);
            item(ui, none, "Dobrar tudo", "", fold, Cmd::FoldAll);
            item(ui, none, "Abrir tudo", "", fold, Cmd::UnfoldAll);
        });
        let mark = |on: bool| if on { icons::CHECK } else { "\u{2003}" };
        menu(ui, "Exibir", |ui| {
            item(ui, mark(self.prefs.wrap), "Quebrar linhas na janela", "", true, Cmd::Wrap);
            item(ui, mark(self.prefs.numbers), "Números de linha", "", true, Cmd::Numbers);
            ui.separator();
            item(ui, icons::MAGNIFYING_GLASS_PLUS, "Aumentar letra", "Ctrl +", true, Cmd::ZoomIn);
            item(ui, icons::MAGNIFYING_GLASS_MINUS, "Diminuir letra", "Ctrl −", true, Cmd::ZoomOut);
            item(ui, icons::TEXT_SIZE, "Tamanho normal", "Ctrl+0", true, Cmd::Zoom0);
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            for (icon, tip, c) in [(icons::GEAR_SIX, "Opções", Cmd::Options), (icons::SEARCH, "Localizar (Ctrl+F)", Cmd::Find), (icons::FLOPPY_DISK, "Salvar (Ctrl+S)", Cmd::Save)] {
                if widgets::icon_button_sized(ui, icon, tip, 34.0, None).clicked() {
                    cmd = Some(c);
                }
            }
        });
        if let Some(c) = cmd {
            self.run(&ctx, c);
        }
    }

    fn status(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let (mut eol, mut format, mut reopen, mut lang, mut unit) = (None, None, None, None, None);
        let t = &self.tabs[self.cur];
        let edit = t.lock.is_none();
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().interact_size.y = 24.0;
        let small = |s: String| RichText::new(s).font(font(12.5)).color(p.text_muted);
        if t.error.is_none() {
            let r = t.buf.text();
            let l = r.char_to_line(t.buf.sel.head);
            ui.add_space(8.0);
            ui.label(small(format!("Linha {}, coluna {}", thousands(l + 1), thousands(t.buf.sel.head - r.line_to_char(l) + 1))));
            ui.label(small("·".into()));
            let n: usize = t.buf.sels().iter().map(|s| s.range().len()).sum();
            ui.label(small(if t.buf.many() { plural(t.buf.others().len() + 1, "cursor", "cursores") } else if n > 0 { format!("{} de {}", plural(n, "selecionado", "selecionados"), thousands(r.len_chars())) } else { plural(r.len_chars(), "caractere", "caracteres") }));
            ui.label(small("·".into()));
            ui.label(small(plural(r.len_lines(), "linha", "linhas")));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(4.0);
            menu_small(ui, &t.format.name(), "Codificação do arquivo", |ui| {
                ui.label(RichText::new("Salvar em").font(font_semibold(12.5)).color(p.text_muted));
                for f in [(encoding_rs::UTF_8, false), (encoding_rs::UTF_8, true), (encoding_rs::UTF_16LE, true), (encoding_rs::UTF_16BE, true), (encoding_rs::WINDOWS_1252, false)] {
                    let f = Format { enc: f.0, bom: f.1 };
                    if choice(ui, t.format == f, &f.name(), edit) {
                        format = Some(f);
                    }
                }
                ui.separator();
                ui.label(RichText::new("Reabrir como").font(font_semibold(12.5)).color(p.text_muted));
                let ok = t.path.is_some() && !t.dirty() && !t.loading();
                if choice(ui, false, "Detectar sozinho", ok) {
                    reopen = Some(None);
                }
                for (label, name) in [("utf-8", "UTF-8"), ("windows-1252", "ANSI ocidental (1252)"), ("windows-1250", "Europa central (1250)"), ("windows-1251", "Cirílico (1251)"), ("shift_jis", "Japonês (Shift-JIS)"), ("gb18030", "Chinês (GB18030)"), ("utf-16le", "UTF-16 LE")] {
                    let e = encoding_rs::Encoding::for_label(label.as_bytes());
                    if choice(ui, false, name, ok) {
                        reopen = Some(e);
                    }
                }
                if !ok && t.dirty() && t.path.is_some() {
                    ui.label(small("Salve antes de reabrir.".into()));
                }
            });
            menu_small(ui, t.buf.eol.name(), "Fim de linha", |ui| {
                for e in [Eol::Crlf, Eol::Lf, Eol::Cr] {
                    if choice(ui, t.buf.eol == e, e.name(), edit) {
                        eol = Some(e);
                    }
                }
            });
            let u = t.buf.style.unit.as_str();
            let name = if u == "\t" { "Tabulação".to_string() } else { format!("{} espaços", u.len()) };
            menu_small(ui, &name, "Recuo da tecla Tab", |ui| {
                for (n, label) in [(0, "Tabulação"), (2, "2 espaços"), (4, "4 espaços"), (8, "8 espaços")] {
                    if choice(ui, if n == 0 { u == "\t" } else { u != "\t" && u.len() == n }, label, edit) {
                        unit = Some(n);
                    }
                }
            });
            menu_small(ui, t.lang.map_or("Texto", |l| l.name), "Linguagem", |ui| {
                egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                    if choice(ui, t.lang.is_none(), "Texto", true) {
                        lang = Some(None);
                    }
                    let mut all: Vec<_> = lang::LANGS.iter().collect();
                    // a atual primeiro: a lista rola e ela poderia ficar fora de vista
                    all.sort_by_key(|l| (t.lang.is_none_or(|x| x.id != l.id), l.name.to_lowercase()));
                    for l in all {
                        if choice(ui, t.lang.is_some_and(|x| x.id == l.id), l.name, true) {
                            lang = Some(Some(l));
                        }
                    }
                });
            });
            if self.prefs.size != SIZE {
                ui.label(small(format!("{:.0}%", self.prefs.size / SIZE * 100.0)));
            }
        });
        let t = &mut self.tabs[self.cur];
        if let Some(e) = eol {
            t.buf.set_eol(e);
            t.view.reveal = true;
        }
        if let Some(f) = format {
            t.format = f;
        }
        if let Some(l) = lang {
            t.set_lang(l);
        }
        if let Some(n) = unit {
            t.set_unit(n);
        }
        if let Some(e) = reopen {
            t.reload(&ctx, e);
        }
    }

    /// Avisos sobre o arquivo, acima do texto.
    fn banner(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let t = &mut self.tabs[self.cur];
        let (icon, text) = match (t.outside, t.recovered, t.lock) {
            (Some(o), ..) => (icons::WARNING, o),
            (_, true, _) => (icons::CLOCK_COUNTER_CLOCKWISE, "Texto recuperado: o FiTXT foi interrompido antes de salvar. Confira e salve."),
            (.., Some(l)) if t.error.is_none() && !t.loading() => (icons::LOCK, l),
            _ => return,
        };
        let outside = t.outside.is_some();
        let gone = outside && t.path.as_ref().is_some_and(|p| !p.exists());
        let (mut reload, mut keep) = (false, false);
        egui::Frame::new().fill(p.secondary_container).corner_radius(CornerRadius::same(12)).inner_margin(egui::Margin::symmetric(14, 8)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon).font(font(17.0)).color(p.on_secondary_container));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if outside && !gone {
                        keep = widgets::button_small(ui, BtnKind::Text, None, "Manter o meu").clicked();
                        reload = widgets::button_small(ui, BtnKind::Filled, None, "Recarregar").clicked();
                    } else if outside || t.recovered {
                        keep = widgets::button_small(ui, BtnKind::Text, None, "Entendi").clicked();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(text).font(font(13.5)).color(p.on_secondary_container)).wrap());
                    });
                });
            });
        });
        ui.add_space(6.0);
        if keep {
            if outside {
                // passa a comparar com o que está lá agora; ao salvar, vale o daqui
                let now = t.path.as_ref().and_then(|p| save::stamp(p).ok());
                t.disk = now;
                t.buf.mark_unsaved();
            }
            (t.outside, t.recovered) = (None, false);
        }
        if reload {
            self.run(&ctx, Cmd::Reload);
        }
    }

    fn page(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        self.banner(ui);
        let hits = if self.find.open { self.find.finder.hits.clone() } else { Arc::default() };
        let idle = self.dialog.is_none() && !self.options_open;
        let t = &mut self.tabs[self.cur];
        if let Some(e) = &t.error {
            let msg = format!("Não foi possível abrir este arquivo.\n{}\n\n{e}", t.path.as_ref().map(|p| p.display().to_string()).unwrap_or_default());
            ui.centered_and_justified(|ui| ui.label(RichText::new(msg).color(p.text_muted)));
            return;
        }
        t.prepare(self.prefs.pairs);
        let look = view::Look {
            text: p.text,
            muted: theme::mix(p.layer, p.text_muted, 0.75),
            thumb: p.outline_soft,
            sel: theme::mix(p.layer, p.primary, if p.dark { 0.38 } else { 0.28 }),
            hit: theme::mix(p.layer, p.tertiary, 0.30),
            current: theme::mix(p.layer, p.text, 0.045),
            caret: p.primary,
            pair: theme::mix(p.layer, p.primary, if p.dark { 0.30 } else { 0.20 }),
            code: self.prefs.colors.then(|| code_colors(&p)),
            size: self.prefs.size,
            wrap: self.prefs.wrap,
            numbers: self.prefs.numbers,
            read_only: t.lock.is_some(),
            active: idle,
        };
        let r = ui.push_id(t.id, |ui| t.view.show(ui, &mut t.buf, &hits, &look)).inner;
        if r.denied {
            let now = ctx.input(|i| i.time);
            if now - self.denied_at > 4.0 {
                self.denied_at = now;
                let l = t.lock.unwrap_or_default();
                self.toasts.info(l);
            }
        }
        if r.zoom > 0.0 {
            self.zoom((self.prefs.size * r.zoom * 2.0).round() / 2.0 + if r.zoom > 1.0 { 0.5 } else { -0.5 });
        }
        if !self.timed && (!t_loading(&self.tabs[self.cur])) {
            self.timed = true;
            let ms = clock::elapsed().as_secs_f64() * 1e3;
            if let Some(p) = std::env::var_os("FITXT_TEMPO") {
                let _ = std::fs::write(p, format!("{ms:.1}\n"));
            }
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(d) = self.dialog.take() else { return };
        let of = |a: &App, id: u64| a.tabs.iter().position(|t| t.id == id);
        match d {
            Dialog::CloseTab(id) => {
                let Some(i) = of(self, id) else { return };
                let n = self.tabs[i].name.clone();
                match ask(ctx, icons::FLOPPY_DISK, "Salvar as alterações?", &format!("\"{n}\" tem alterações que ainda não foram salvas."), "Salvar", Some("Não salvar")) {
                    Answer::Yes => {
                        self.tabs[i].then_close = true;
                        if !self.save(ctx, i, false, false) {
                            self.tabs[i].then_close = matches!(self.dialog, Some(Dialog::Overwrite(_)));
                        }
                    }
                    Answer::Other => self.drop_tab(ctx, i),
                    Answer::No => {}
                    Answer::Wait => self.dialog = Some(d),
                }
            }
            Dialog::CloseApp => {
                let names: Vec<_> = self.tabs.iter().filter(|t| t.dirty()).map(|t| format!("\"{}\"", t.name)).collect();
                if names.is_empty() {
                    return self.closing = true;
                }
                let more = names.len().saturating_sub(5);
                let list = names[..names.len() - more].join(", ") + &if more > 0 { format!(" e mais {more}") } else { String::new() };
                let (title, text) = if names.len() == 1 { ("Salvar as alterações?", format!("{list} tem alterações que ainda não foram salvas.")) } else { ("Salvar as alterações?", format!("Estas abas têm alterações que ainda não foram salvas: {list}.")) };
                match ask(ctx, icons::FLOPPY_DISK, title, &text, if names.len() == 1 { "Salvar" } else { "Salvar tudo" }, Some("Não salvar")) {
                    Answer::Yes => {
                        self.save_all(ctx, true);
                    }
                    Answer::Other => {
                        self.quit = true;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    Answer::No => {}
                    Answer::Wait => self.dialog = Some(d),
                }
            }
            Dialog::Overwrite(id) => {
                let Some(i) = of(self, id) else { return };
                let n = self.tabs[i].name.clone();
                match ask(ctx, icons::WARNING, "O arquivo mudou no disco", &format!("Outro programa alterou \"{n}\" depois que ele foi aberto aqui. Se você substituir, a versão do outro programa se perde."), "Substituir", Some("Salvar como…")) {
                    Answer::Yes => {
                        self.save(ctx, i, false, true);
                    }
                    Answer::Other => {
                        if !self.save(ctx, i, true, false) {
                            self.tabs[i].then_close = false;
                        }
                    }
                    Answer::No => self.tabs[i].then_close = false,
                    Answer::Wait => self.dialog = Some(d),
                }
            }
            Dialog::Unmappable(id, c) => {
                let Some(i) = of(self, id) else { return };
                let f = self.tabs[i].format.name();
                match ask(ctx, icons::WARNING, "Este texto não cabe na codificação", &format!("O caractere \"{c}\" não existe em {f}. Nada foi gravado. Em UTF-8, todos os caracteres são mantidos."), "Salvar em UTF-8", None) {
                    Answer::Yes => {
                        self.tabs[i].format = Format::default();
                        self.save(ctx, i, false, false);
                    }
                    Answer::Wait => self.dialog = Some(d),
                    _ => {}
                }
            }
            Dialog::Reload(id) => {
                let Some(i) = of(self, id) else { return };
                let n = self.tabs[i].name.clone();
                match ask(ctx, icons::ARROWS_CLOCKWISE, "Descartar as alterações?", &format!("Recarregar \"{n}\" do disco apaga o que você mudou aqui."), "Recarregar", None) {
                    Answer::Yes => self.tabs[i].reload(ctx, None),
                    Answer::Wait => self.dialog = Some(d),
                    _ => {}
                }
            }
            Dialog::GoTo(mut s) => {
                let total = self.tabs[self.cur].buf.text().len_lines();
                let (mut go, mut close) = (false, false);
                let m = modal(ctx, 340.0, |ui| {
                    widgets::dialog_title(ui, "Ir para a linha", Some(&format!("De 1 a {}", thousands(total))));
                    ui.add_space(14.0);
                    let w = ui.available_width();
                    let r = widgets::text_field(ui, &mut s, "Número da linha", w);
                    if !r.has_focus() && !r.lost_focus() {
                        r.request_focus();
                    }
                    go = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    widgets::dialog_actions(ui, |ui| {
                        go |= widgets::button(ui, BtnKind::Filled, None, "Ir").clicked();
                        close = widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked();
                    });
                });
                let n = s.trim().replace('.', "").parse::<usize>().ok();
                match n {
                    Some(n) if go => {
                        let t = &mut self.tabs[self.cur];
                        let at = t.buf.text().line_to_char(n.clamp(1, total) - 1);
                        t.buf.move_to(at, false);
                        t.view.reveal = true;
                    }
                    _ if close || m => {}
                    _ => self.dialog = Some(Dialog::GoTo(s)),
                }
            }
            Dialog::Print(mut d) => {
                if !self.print_dialog(ctx, &mut d) {
                    self.dialog = Some(Dialog::Print(d));
                }
            }
        }
    }

    fn open_print(&mut self) {
        let t = &self.tabs[self.cur];
        if t.error.is_some() || t.loading() {
            return;
        }
        let printers = core::print::printers();
        let num = |k: &str| core::settings::get(k).and_then(|s| s.parse::<f32>().ok());
        let o = print::Opts {
            printer: printers.iter().find(|p| p.is_default).or(printers.first()).map(|p| p.name.clone()).unwrap_or_default(),
            size: num("txt.print.size").unwrap_or(10.0).clamp(6.0, 24.0),
            paper: num("txt.print.paper").unwrap_or(0.0).clamp(0.0, 3.0) as usize,
            header: core::settings::get_bool("txt.print.header", true),
            ..Default::default()
        };
        self.dialog = Some(Dialog::Print(Box::new(PrintDlg { tab: t.id, o, printers, preview: Default::default(), page: 0, job: None })));
    }

    /// `true` quando terminou.
    fn print_dialog(&mut self, ctx: &egui::Context, d: &mut PrintDlg) -> bool {
        let Some(t) = self.tabs.iter().find(|t| t.id == d.tab) else { return true };
        let p = theme::palette(ctx);
        if let Some(j) = &d.job {
            let (n, total, r) = j.get();
            if let Some(r) = r {
                match r {
                    Ok(n) => self.toasts.success(format!("{} para a impressora.", plural(n, "página enviada", "páginas enviadas"))),
                    Err(e) => self.toasts.error(e),
                }
                return true;
            }
            modal(ctx, 380.0, |ui| {
                widgets::dialog_title(ui, "Imprimindo", Some(&if total > 0 { format!("Página {n} de {total}") } else { "Preparando…".into() }));
                ui.add_space(14.0);
                widgets::linear_progress(ui, (total > 0).then(|| n as f32 / total as f32));
                widgets::dialog_actions(ui, |ui| {
                    if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                        j.1.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                });
            });
            return false;
        }
        d.preview.update(ctx, t.buf.text(), &t.name, &d.o, d.page);
        let (mut go, mut close) = (false, false);
        let total = d.preview.pages;
        let range = total.map(|n| print::parse_range(&d.o.range, n));
        let esc = modal(ctx, 760.0, |ui| {
            widgets::dialog_title(ui, "Imprimir", None);
            ui.add_space(12.0);
            widgets::dialog_body(ui, 150.0, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(330.0);
                        ui.spacing_mut().item_spacing.y = 8.0;
                        widgets::section_label(ui, "Impressora");
                        if d.printers.is_empty() {
                            ui.label(widgets::muted(ui, "Nenhuma impressora instalada neste computador."));
                        } else {
                            egui::ComboBox::from_id_salt("impressora").width(316.0).selected_text(&d.o.printer).show_ui(ui, |ui| {
                                for p in &d.printers {
                                    ui.selectable_value(&mut d.o.printer, p.name.clone(), &p.name);
                                }
                            });
                        }
                        widgets::section_label(ui, "Papel");
                        let papers: Vec<(usize, &str)> = core::print::PAPERS.iter().enumerate().map(|(i, p)| (i, p.0)).collect();
                        widgets::segmented(ui, &mut d.o.paper, &papers);
                        widgets::segmented(ui, &mut d.o.landscape, &[(false, "Em pé"), (true, "Deitado")]);
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                widgets::section_label(ui, "Letra");
                                stepper(ui, &mut d.o.size, 1.0, 6.0..=24.0, " pt");
                            });
                            ui.add_space(16.0);
                            ui.vertical(|ui| {
                                widgets::section_label(ui, "Cópias");
                                let mut c = d.o.copies as f32;
                                stepper(ui, &mut c, 1.0, 1.0..=99.0, "");
                                d.o.copies = c as i32;
                            });
                        });
                        widgets::section_label(ui, "Páginas");
                        panel::field(ui, &p, &mut d.o.range, "paginas", "Todas (ou 1-3, 5)", 316.0);
                        panel::toggle_row(ui, &p, &mut d.o.header, "Nome do arquivo e número da página", "No alto de cada folha");
                    });
                    ui.add_space(20.0);
                    ui.vertical(|ui| {
                        let area = vec2(ui.available_width().max(180.0), 380.0);
                        let (r, _) = ui.allocate_exact_size(area, Sense::hover());
                        ui.painter().rect_filled(r, CornerRadius::same(16), p.surface_low);
                        if let Some(tx) = &d.preview.texture {
                            let s = tx.size_vec2();
                            let k = ((r.width() - 24.0) / s.x).min((r.height() - 24.0) / s.y);
                            let img = Rect::from_center_size(r.center(), s * k);
                            ui.painter().rect_filled(img.expand(1.0), 2.0, p.outline_soft);
                            ui.painter().image(tx.id(), img, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                        }
                        ui.horizontal(|ui| {
                            let n = total.unwrap_or(1);
                            if widgets::icon_button_sized(ui, icons::CARET_LEFT, "Página anterior", 32.0, None).clicked() {
                                d.page = d.page.saturating_sub(1);
                            }
                            if widgets::icon_button_sized(ui, icons::CARET_RIGHT, "Próxima página", 32.0, None).clicked() {
                                d.page = (d.page + 1).min(n - 1);
                            }
                            d.page = d.page.min(n - 1);
                            ui.label(widgets::muted(ui, &total.map_or("Contando as páginas…".into(), |n| format!("Página {} de {}", thousands(d.page + 1), thousands(n)))));
                        });
                    });
                });
            });
            widgets::dialog_actions(ui, |ui| {
                let n = range.as_ref().and_then(|r| r.as_ref()).map(|v| v.len());
                let ok = n.is_some() && !d.o.printer.is_empty();
                go = widgets::button_enabled(ui, BtnKind::Filled, Some(icons::PRINTER), "Imprimir", ok).clicked() && ok;
                close = widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked();
                ui.add_space(8.0);
                match &range {
                    Some(None) => {
                        ui.label(RichText::new("Intervalo de páginas inválido").color(p.danger));
                    }
                    Some(Some(v)) => {
                        ui.label(widgets::muted(ui, &plural(v.len() * d.o.copies as usize, "folha", "folhas")));
                    }
                    None => {}
                }
            });
        });
        if go {
            for (k, v) in [("txt.print.size", d.o.size.to_string()), ("txt.print.paper", d.o.paper.to_string()), ("txt.print.header", (d.o.header as u8).to_string())] {
                let _ = core::settings::set(k, &v);
            }
            d.preview.stop();
            d.job = Some(print::start(ctx.clone(), t.buf.text().clone(), t.name.clone(), d.o.clone()));
        }
        if close || esc {
            d.preview.stop();
            return true;
        }
        false
    }

    fn options(&mut self, ctx: &egui::Context) {
        let mut open = self.options_open;
        if !open {
            return;
        }
        let p = theme::palette(ctx);
        let now = ctx.input(|i| i.time);
        let st = core::assoc::supported().then(|| match &self.assoc {
            Some((t, s)) if now - t < 2.0 => *s,
            _ => {
                let s = assoc::summary();
                self.assoc = Some((now, s));
                s
            }
        });
        let (mut wrap, mut numbers, mut size) = (self.prefs.wrap, self.prefs.numbers, self.prefs.size);
        let (mut colors, mut pairs) = (self.prefs.colors, self.prefs.pairs);
        let (mut set, mut settings) = (None, false);
        options::show(ctx, &mut open, assoc::APP, |ui| {
            let head = |ui: &mut Ui, s: &str| {
                ui.label(RichText::new(s).font(font_semibold(13.0)).color(p.primary));
                ui.add_space(4.0);
            };
            head(ui, "Texto");
            options::option_row(ui, "Quebrar linhas na janela", "Só na tela; o arquivo não muda", |ui| {
                widgets::switch(ui, &mut wrap);
            });
            options::option_row(ui, "Números de linha", "", |ui| {
                widgets::switch(ui, &mut numbers);
            });
            options::option_row(ui, "Tamanho da letra", "Também com Ctrl e a roda do mouse", |ui| stepper(ui, &mut size, 1.0, SIZES, ""));
            ui.add_space(10.0);
            head(ui, "Código");
            options::option_row(ui, "Cores por linguagem", "Reconhece pelo nome do arquivo; dá para trocar no rodapé", |ui| {
                widgets::switch(ui, &mut colors);
            });
            options::option_row(ui, "Fechar pares automaticamente", "Parênteses, colchetes, chaves e aspas", |ui| {
                widgets::switch(ui, &mut pairs);
            });
            ui.add_space(10.0);
            head(ui, "Arquivos de texto");
            match st {
                None => options::option_row(ui, "Abrir textos com o FiTXT", "Disponível no Windows", |_| {}),
                Some(st) => {
                    let mut on = st.registered;
                    options::option_row(ui, "Mostrar em \"Abrir com\"", "Para TXT, MD, JSON, código e outros. Em BAT, PS1, REG, HTML e legendas aparece \"Editar com o FiTXT\" no menu do botão direito", |ui| {
                        if widgets::switch(ui, &mut on).changed() {
                            set = Some(on);
                        }
                    });
                    let sub = match st.defaults {
                        0 => "O Windows pede que você confirme nas Configurações".to_string(),
                        n => format!("Padrão para {n} de {} tipos{}", st.total, if st.txt { ", incluindo TXT" } else { "; TXT ainda não" }),
                    };
                    options::option_row(ui, "App padrão para textos", &sub, |ui| {
                        settings = widgets::button(ui, BtnKind::Tonal, Some(icons::EXTERNAL_LINK), "Definir como padrão…").clicked();
                    });
                }
            }
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new("O FiTXT desenha sem usar a placa de vídeo, para abrir mais rápido. Por isso o fundo da janela é sempre sólido.").font(font(12.5)).color(p.text_muted)).wrap());
        });
        if wrap != self.prefs.wrap {
            self.run(ctx, Cmd::Wrap);
        }
        if numbers != self.prefs.numbers {
            self.run(ctx, Cmd::Numbers);
        }
        if (colors, pairs) != (self.prefs.colors, self.prefs.pairs) {
            (self.prefs.colors, self.prefs.pairs) = (colors, pairs);
            let _ = core::settings::set_bool("txt.colors", colors);
            let _ = core::settings::set_bool("txt.pairs", pairs);
        }
        if size != self.prefs.size {
            self.zoom(size);
        }
        if settings {
            set = Some(true);
        }
        if let Some(on) = set {
            if let Err(e) = assoc::set(on) {
                self.toasts.error(format!("Não foi possível alterar o registro: {e}"));
            }
            self.assoc = None;
        }
        if settings {
            match core::assoc::open_settings(assoc::APP) {
                Ok(()) => self.toasts.info("Escolha o FiTXT para os tipos que quiser e volte aqui."),
                Err(e) => self.toasts.error(format!("Não foi possível abrir as Configurações: {e}")),
            }
        }
        self.options_open = open;
    }
}

fn t_loading(t: &Tab) -> bool {
    t.loading() && t.buf.text().len_chars() == 0
}

fn io_text(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        PermissionDenied => "sem permissão, ou o arquivo é somente leitura".into(),
        NotFound => "a pasta não existe mais".into(),
        StorageFull => "o disco está cheio".into(),
        _ => e.to_string(),
    }
}

// ---------------------------------------------------------------- peças da interface

fn menu(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    let r = widgets::button_sized(ui, BtnKind::Text, None, label, 34.0, true);
    egui::Popup::menu(&r).show(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        add(ui)
    });
}

fn menu_small(ui: &mut Ui, label: &str, tip: &str, add: impl FnOnce(&mut Ui)) {
    let p = theme::palette(ui.ctx());
    let r = ui.add(egui::Button::new(RichText::new(label).font(font(12.5)).color(p.text_muted)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE).corner_radius(CornerRadius::same(10)));
    egui::Popup::menu(&r).show(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        add(ui)
    });
    r.on_hover_text(tip);
}

fn choice(ui: &mut Ui, on: bool, label: &str, enabled: bool) -> bool {
    let r = widgets::menu_item_enabled(ui, if on { icons::CHECK } else { "\u{2003}" }, label, enabled);
    if r.clicked() {
        ui.close();
    }
    r.clicked() && !on
}

fn toggle(ui: &mut Ui, on: bool, label: &str) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let g = ui.painter().layout_no_wrap(label.into(), font_semibold(13.0), Color32::WHITE);
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 20.0, 34.0), Sense::click());
    let (fill, fg) = if on { (p.primary, p.on_primary) } else { (theme::state_layer(p.text, if resp.hovered() { 0.08 } else { 0.0 }), p.text_muted) };
    ui.painter().rect_filled(r, CornerRadius::same(10), fill);
    if !on {
        ui.painter().rect_stroke(r, CornerRadius::same(10), Stroke::new(1.0_f32, p.outline_soft), egui::StrokeKind::Inside);
    }
    ui.painter().galley_with_override_text_color(r.center() - g.size() / 2.0, g, fg);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, on, label));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn stepper(ui: &mut Ui, v: &mut f32, by: f32, range: std::ops::RangeInclusive<f32>, unit: &str) {
    ui.allocate_ui_with_layout(vec2(120.0, 32.0), Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if widgets::icon_button_sized(ui, icons::MINUS, "Menos", 32.0, None).clicked() {
            *v = (*v - by).max(*range.start());
        }
        let (r, _) = ui.allocate_exact_size(vec2(48.0, 32.0), Sense::hover());
        ui.painter().text(r.center(), Align2::CENTER_CENTER, format!("{:.0}{unit}", *v), font_semibold(14.0), theme::palette(ui.ctx()).text);
        if widgets::icon_button_sized(ui, icons::PLUS, "Mais", 32.0, None).clicked() {
            *v = (*v + by).min(*range.end());
        }
    });
}

/// Tons 40 (claro) e 80 (escuro) do Material, puxados de leve para a cor do tema.
fn code_colors(p: &theme::Palette) -> [Color32; lang::CLASSES] {
    use lang::Class::*;
    let tone = |light: u32, dark: u32| {
        let c = if p.dark { dark } else { light };
        theme::mix(Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8), p.primary, 0.08)
    };
    let (green, teal, orange, violet) = (tone(0x2E6A1C, 0x9CD67D), tone(0x00696E, 0x4FD8D8), tone(0x8F4700, 0xFFB77C), tone(0x7A43A8, 0xCB9CFF));
    let (blue, red, pink, olive) = (tone(0x00609E, 0x84BDFF), tone(0xB3261E, 0xFFB4AB), tone(0x9A3A66, 0xFFB0CC), tone(0x675F00, 0xD7C863));
    let mut v = [p.text; lang::CLASSES];
    for (k, c) in [(Comment, theme::mix(p.layer, p.text_muted, 0.78)), (Keyword, violet), (Type, teal), (Text, green), (Number, orange), (Pre, pink), (Func, blue), (Tag, blue), (Attr, olive), (Var, orange), (Head, violet), (Add, green), (Del, red), (Error, red), (Strong, pink), (Em, teal)] {
        v[k as usize] = c;
    }
    v[Op as usize] = theme::mix(p.text, p.text_muted, 0.5);
    v
}

/// Devolve `true` se pediram para fechar (Esc ou clique fora).
fn modal(ctx: &egui::Context, width: f32, add: impl FnOnce(&mut Ui)) -> bool {
    egui::Modal::new(egui::Id::new("fitxt-dialogo"))
        .frame(widgets::dialog_frame(&theme::palette(ctx)))
        .backdrop_color(Color32::from_black_alpha(120))
        .show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, width));
            add(ui)
        })
        .should_close()
}

enum Answer {
    Wait,
    Yes,
    Other,
    No,
}

fn ask(ctx: &egui::Context, icon: &str, title: &str, text: &str, yes: &str, other: Option<&str>) -> Answer {
    let p = theme::palette(ctx);
    let mut a = Answer::Wait;
    let esc = modal(ctx, 460.0, |ui| {
        widgets::dialog_hero(ui, icon, p.primary, title, text);
        widgets::dialog_actions(ui, |ui| {
            if widgets::button(ui, BtnKind::Filled, None, yes).clicked() {
                a = Answer::Yes;
            }
            if other.is_some_and(|o| widgets::button(ui, BtnKind::Outlined, None, o).clicked()) {
                a = Answer::Other;
            }
            if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                a = Answer::No;
            }
        });
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            a = Answer::Yes;
        }
    });
    if esc && matches!(a, Answer::Wait) { Answer::No } else { a }
}

impl soft::SoftApp for App {
    fn clear(&self, ctx: &egui::Context) -> Color32 {
        theme::palette(ctx).bg
    }

    fn can_close(&mut self) -> bool {
        if self.quit {
            return true;
        }
        if self.tabs.iter().any(|t| t.dirty()) {
            if self.dialog.is_none() {
                self.options_open = false;
                self.dialog = Some(Dialog::CloseApp);
            }
            return false;
        }
        if self.tabs.iter().any(|t| t.saving.is_some()) {
            self.closing = true;
            return false;
        }
        true
    }

    fn closed(&mut self) {
        // saída normal: não sobra rascunho
        for t in std::mem::take(&mut self.tabs) {
            self.forget_draft(&t);
        }
        self.drafts.finish();
    }

    fn ui(&mut self, ctx: &egui::Context) {
        chrome::frame(ctx);
        self.background(ctx);
        for f in ctx.input(|i| i.raw.dropped_files.clone()) {
            if let Some(p) = f.path {
                self.open(ctx, p);
            }
        }
        if self.dialog.is_none() && !self.options_open {
            let cmds: Vec<Cmd> = ctx.input_mut(|i| KEYS.iter().filter(|k| i.consume_shortcut(&KeyboardShortcut::new(k.0, k.1))).map(|k| k.2).collect());
            // Alt+Shift+F também chega como a letra "F"
            if !cmds.is_empty() {
                ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(_))));
            }
            for c in cmds {
                self.run(ctx, c);
            }
        }
        if self.find.open {
            self.refind(ctx);
            if let (Some(from), false) = (self.find.jump, self.find.finder.busy) {
                self.find.jump = None;
                let hits = &self.find.finder.hits;
                if !hits.is_empty() {
                    let t = self.tabs[self.cur].buf.text();
                    let b = t.char_to_byte(from.min(t.len_chars()));
                    let n = hits.partition_point(|h| h.start < b);
                    let n = if n == hits.len() { 0 } else { n };
                    self.select_hit(n);
                }
            }
        }
        let t = &self.tabs[self.cur];
        let title = format!("{}{} · FiTXT", if t.dirty() { "• " } else { "" }, t.name);
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }

        chrome::paint_background(ctx);
        let p = theme::palette(ctx);
        let clear = egui::Frame::new().fill(Color32::TRANSPARENT);
        let m = |left, right, top, bottom| egui::Margin { left, right, top, bottom };
        egui::TopBottomPanel::top("abas").exact_height(46.0).show_separator_line(false).frame(clear.inner_margin(m(10, 0, 6, 4))).show(ctx, |ui| self.tab_strip(ui));
        egui::TopBottomPanel::top("menus").exact_height(40.0).show_separator_line(false).frame(clear.inner_margin(m(8, 10, 0, 4))).show(ctx, |ui| ui.horizontal_centered(|ui| self.menus(ui)));
        if self.find.open {
            egui::TopBottomPanel::top("localizar").show_separator_line(false).frame(clear.inner_margin(m(12, 10, 2, 8))).show(ctx, |ui| self.find_bar(ui));
        }
        egui::TopBottomPanel::bottom("rodape").exact_height(32.0).show_separator_line(false).frame(clear.inner_margin(m(8, 8, 0, 4))).show(ctx, |ui| ui.horizontal_centered(|ui| self.status(ui)));
        egui::CentralPanel::default().frame(clear.inner_margin(m(10, 10, 0, 2))).show(ctx, |ui| {
            egui::Frame::new().fill(p.layer).corner_radius(CornerRadius::same(18)).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                self.page(ui);
            });
        });
        self.dialogs(ctx);
        self.options(ctx);
        filume_ui::drop_overlay_ex(ctx, "Solte para abrir", "Cada arquivo abre em uma aba");
        self.toasts.show(ctx);
    }
}

fn main() {
    clock::start();
    let files: Vec<PathBuf> = std::env::args_os().skip(1).map(|a| std::path::absolute(&a).unwrap_or_else(|_| a.into())).collect();
    // arquivos e fontes são lidos enquanto o sistema cria a janela
    let loaders: Vec<_> = files.iter().cloned().map(|p| doc::Loader::start(p, None)).collect();
    let fonts = std::thread::spawn(fonts::current);
    let role = instance::elect("fitxt", &files);
    if matches!(role, instance::Role::Forwarded) {
        return;
    }
    let primary = matches!(role, instance::Role::Primary(_));
    filume_ui::install_crash_handler(assoc::APP);

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(assoc::APP)
        .with_app_id("fitxt")
        .with_inner_size([1100.0, 760.0])
        .with_min_inner_size([620.0, 400.0])
        .with_decorations(false)
        .with_drag_and_drop(true);
    if let Some(i) = filume_ui::icon_data(filume_ui::LOGO_TEXT_PNG) {
        viewport = viewport.with_icon(Arc::new(i));
    }
    let r = soft::run(viewport, |ctx, window| {
        ctx.set_fonts(fonts.join().unwrap_or_default());
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        theme::apply(ctx);
        use raw_window_handle::HasWindowHandle;
        chrome::attach_window(ctx, window.window_handle().ok());
        instance::attach(ctx);
        let app = App::new(loaders, primary);
        for t in &app.tabs {
            t.attach(ctx);
        }
        app
    });
    if primary {
        instance::release();
    }
    drop(role);
    if let Err(e) = r {
        rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title(assoc::APP).set_description(format!("Não foi possível abrir a janela.\n{e}")).show();
        std::process::exit(2);
    }
}
