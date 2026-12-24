//! Pasta lateral: os arquivos de uma pasta e a busca dentro dela. As pastas
//! são lidas em segundo plano e só quando a pessoa as abre.

use crate::grep::{Hit, Search};
use crate::search::Query;
use crate::{plural, thousands, toggle};
use egui::{pos2, vec2, Align, Color32, CornerRadius, Key, Layout, Rect, RichText, Sense, Ui};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, panel, theme, theme::font, theme::font_semibold};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(3);
const ROW: f32 = 28.0;

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Page {
    #[default]
    Files,
    Search,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub dir: bool,
}

type Listed = Result<Vec<Entry>, String>;

/// O que a janela deve fazer.
pub enum Act {
    Open(PathBuf),
    /// Abrir na ocorrência.
    Hit(PathBuf, Hit),
    Compare(PathBuf),
    Reveal(PathBuf),
    Copy(PathBuf),
    Pick,
    Search,
    Close,
}

#[derive(Default)]
pub struct Side {
    pub open: bool,
    pub page: Page,
    pub root: Option<PathBuf>,
    dirs: HashMap<PathBuf, Listed>,
    wide: HashSet<PathBuf>,
    job: Arc<Mutex<Option<Vec<(PathBuf, Listed)>>>>,
    at: Option<Instant>,
    rows: Option<Vec<Row>>,
    /// Arquivo a trazer à vista.
    show: Option<PathBuf>,
    pub q: Query,
    pub names: String,
    pub focus: bool,
    pub search: Option<Search>,
    pub error: Option<String>,
    /// Buscar só nesta pasta, dentro da que está aberta.
    pub scope: Option<PathBuf>,
    shut: HashSet<PathBuf>,
    lines: Option<(u64, Vec<Line>)>,
    /// Última ocorrência aberta.
    last: Option<(PathBuf, usize)>,
}

#[derive(Clone)]
struct Row {
    depth: usize,
    e: Entry,
    /// Texto no lugar de um arquivo: pasta vazia, sem acesso.
    note: bool,
}

/// Linha dos resultados: arquivo, e ocorrência dentro dele.
type Line = (usize, Option<usize>);

/// Ordem do Explorador: sem diferenciar maiúsculas e com números por valor.
pub fn order(a: &str, b: &str) -> Ordering {
    let (x, y) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (x.chars().peekable(), y.chars().peekable());
    loop {
        let (Some(p), Some(q)) = (x.peek().copied(), y.peek().copied()) else {
            return x.peek().is_some().cmp(&y.peek().is_some()).then_with(|| a.cmp(b));
        };
        if p.is_ascii_digit() && q.is_ascii_digit() {
            let num = |i: &mut std::iter::Peekable<std::str::Chars>| {
                let mut s = String::new();
                while let Some(c) = i.next_if(|c| c.is_ascii_digit()) {
                    s.push(c);
                }
                let t = s.trim_start_matches('0').to_string();
                (t.len(), t)
            };
            match num(&mut x).cmp(&num(&mut y)) {
                Ordering::Equal => continue,
                o => return o,
            }
        }
        if p != q {
            return p.cmp(&q);
        }
        (x.next(), y.next());
    }
}

fn list(d: &Path) -> Listed {
    let mut v: Vec<Entry> = std::fs::read_dir(d)
        .map_err(|e| crate::io_text(&e))?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = e.path();
            // um atalho de pasta aparece como pasta
            let t = e.file_type().ok()?;
            let dir = t.is_dir() || t.is_symlink() && path.is_dir();
            (!(name == ".git" || name.eq_ignore_ascii_case("desktop.ini") || name.eq_ignore_ascii_case("thumbs.db"))).then_some(Entry { name, path, dir })
        })
        .collect();
    v.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| order(&a.name, &b.name)));
    Ok(v)
}

fn icon(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|x| x.1.to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "pdf" => icons::FILE_PDF,
        "doc" | "docx" | "odt" | "rtf" => icons::FILE_DOC,
        "xls" | "xlsx" | "ods" => icons::FILE_XLS,
        "ppt" | "pptx" | "odp" => icons::FILE_PPT,
        "zip" | "rar" | "7z" | "gz" => icons::FILE_ZIP,
        "csv" | "tsv" => icons::TABLE,
        "txt" | "log" | "md" | "" | "nfo" => icons::FILE_TEXT,
        _ if crate::lang::detect(name, &ropey::Rope::new()).is_some() => icons::FILE_CODE,
        _ => icons::FILE,
    }
}

impl Side {
    pub fn set_root(&mut self, p: PathBuf) {
        if self.root.as_ref() != Some(&p) {
            self.dirs.clear();
            self.wide.clear();
            self.search = None;
            self.lines = None;
            self.scope = None;
            self.root = Some(p);
        }
        self.rows = None;
        self.at = None;
    }

    /// Abre as pastas até o arquivo e o traz à vista.
    pub fn reveal(&mut self, p: &Path) {
        if !self.root.as_ref().is_some_and(|r| p.starts_with(r)) {
            let Some(d) = p.parent() else { return };
            self.set_root(d.into());
        }
        let root = self.root.clone().unwrap();
        for d in p.ancestors().skip(1).take_while(|d| *d != root) {
            self.wide.insert(d.into());
        }
        (self.rows, self.at) = (None, None);
        self.show = Some(p.into());
    }

    fn list(&mut self, ctx: &egui::Context) {
        let news = self.job.lock().unwrap().take();
        for (d, l) in news.into_iter().flatten() {
            if self.dirs.get(&d) != Some(&l) {
                self.dirs.insert(d, l);
                self.rows = None;
            }
        }
        let Some(root) = self.root.clone() else { return };
        let missing = std::iter::once(&root).chain(&self.wide).any(|d| !self.dirs.contains_key(d));
        let due = self.at.is_none_or(|t| t.elapsed() >= EVERY);
        let focused = ctx.input(|i| i.focused);
        if focused {
            ctx.request_repaint_after(EVERY);
        }
        if Arc::strong_count(&self.job) > 1 || !(missing || due && (focused || self.at.is_none())) {
            return;
        }
        self.at = Some(Instant::now());
        let v: Vec<PathBuf> = std::iter::once(root).chain(self.wide.iter().cloned()).collect();
        // só avisa a tela quando algo muda
        let old = self.dirs.clone();
        let (slot, ctx) = (self.job.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r: Vec<_> = v.into_iter().map(|d| { let l = list(&d); (d, l) }).collect();
            let news = r.iter().any(|(d, l)| old.get(d) != Some(l));
            *slot.lock().unwrap() = Some(r);
            drop(slot);
            if news {
                ctx.request_repaint();
            }
        });
    }

    fn rows(&mut self) -> &[Row] {
        fn add(s: &Side, d: &Path, depth: usize, out: &mut Vec<Row>) {
            let note = |t: &str| Row { depth, e: Entry { name: t.into(), path: d.into(), dir: false }, note: true };
            match s.dirs.get(d) {
                None => {}
                Some(Err(e)) => out.push(note(e)),
                Some(Ok(v)) if v.is_empty() => out.push(note("Pasta vazia")),
                Some(Ok(v)) => {
                    for e in v {
                        out.push(Row { depth, e: e.clone(), note: false });
                        // atalhos em círculo param por aqui
                        if e.dir && depth < 40 && s.wide.contains(&e.path) {
                            add(s, &e.path, depth + 1, out);
                        }
                    }
                }
            }
        }
        if self.rows.is_none() {
            let mut v = vec![];
            if let Some(r) = self.root.clone() {
                add(self, &r, 0, &mut v);
            }
            self.rows = Some(v);
        }
        self.rows.as_deref().unwrap()
    }

    pub fn begin(&mut self, s: Search) {
        self.search = Some(s);
        (self.error, self.lines) = (None, None);
        self.shut.clear();
    }

    /// Ocorrências mudam enquanto a busca anda.
    pub fn poll(&mut self) {
        if let Some(s) = &mut self.search {
            s.poll();
        }
    }

    pub fn show(&mut self, ui: &mut Ui, now: Option<&Path>) -> Option<Act> {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let mut act = None;
        ui.spacing_mut().item_spacing = vec2(4.0, 6.0);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::icon_button_sized(ui, icons::X, "Fechar a pasta lateral (Ctrl+B)", 32.0, None).clicked() {
                    act = Some(Act::Close);
                }
                if widgets::icon_button_sized(ui, icons::FOLDER_OPEN, "Escolher outra pasta…", 32.0, None).clicked() {
                    act = Some(Act::Pick);
                }
                if let Some(f) = now.filter(|_| self.page == Page::Files) {
                    if widgets::icon_button_sized(ui, icons::TARGET, "Mostrar o arquivo atual", 32.0, None).clicked() {
                        self.reveal(f);
                    }
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add_space(6.0);
                    let name = self.root.as_ref().map(|r| crate::tab::file_name(r)).unwrap_or_else(|| "Pasta".into());
                    let r = ui.add(egui::Label::new(RichText::new(name).font(font_semibold(14.5)).color(p.text)).truncate().selectable(false));
                    if let Some(d) = &self.root {
                        r.on_hover_text(d.display().to_string());
                    }
                });
            });
        });
        ui.scope(|ui| {
            let w = ui.available_width();
            ui.set_max_width(w);
            let old = self.page;
            widgets::segmented_ex(ui, &mut self.page, vec![(Page::Files, Some(icons::FILES), "Arquivos", ""), (Page::Search, Some(icons::SEARCH), "Buscar", "")], 32.0, true);
            if old != self.page && self.page == Page::Search {
                self.focus = true;
            }
        });
        ui.add_space(2.0);
        if self.root.is_none() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Escolha uma pasta para ver os arquivos aqui e buscar dentro deles.").font(font(13.5)).color(p.text_muted));
                ui.add_space(8.0);
                if widgets::button(ui, BtnKind::Tonal, Some(icons::FOLDER_OPEN), "Abrir pasta…").clicked() {
                    act = Some(Act::Pick);
                }
            });
            return act;
        }
        match self.page {
            Page::Files => self.files(ui, &p, now, act),
            Page::Search => self.find(ui, &p, act),
        }
    }

    fn files(&mut self, ui: &mut Ui, p: &theme::Palette, now: Option<&Path>, mut act: Option<Act>) -> Option<Act> {
        self.list(ui.ctx());
        self.rows();
        let rows = self.rows.take().unwrap();
        if rows.is_empty() {
            ui.label(RichText::new("Lendo a pasta…").font(font(13.0)).color(p.text_muted));
        }
        let aim = self.show.as_ref().and_then(|s| rows.iter().position(|r| !r.note && r.e.path == *s));
        if aim.is_some() {
            self.show = None;
        }
        let mut turn = None;
        virtual_list(ui, "arquivos", rows.len(), ROW, aim, |ui, i, q| {
            let r = &rows[i];
            let x = q.left() + 6.0 + r.depth as f32 * 14.0;
            if r.note {
                line(ui, q, x + 18.0, "", &r.e.name, font(12.5), p.text_muted, p.text_muted);
                return;
            }
            let resp = ui.interact(q, ui.id().with(&r.e.path), Sense::click());
            let on = !r.e.dir && now == Some(r.e.path.as_path());
            fill(ui, q, p, on, resp.hovered());
            let ink = if on { p.on_secondary_container } else { p.text };
            let wide = r.e.dir && self.wide.contains(&r.e.path);
            if r.e.dir {
                ui.painter().text(pos2(x + 6.0, q.center().y), egui::Align2::CENTER_CENTER, if wide { icons::CARET_DOWN } else { icons::CARET_RIGHT }, font(12.0), p.text_muted);
            }
            let ic = if wide { icons::FOLDER_OPEN } else if r.e.dir { icons::FOLDER } else { icon(&r.e.name) };
            let cut = line(ui, q, x + 16.0, ic, &r.e.name, font(13.5), ink, if r.e.dir { p.primary } else if on { ink } else { p.text_muted });
            resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, on, &r.e.name));
            if resp.clicked() {
                if r.e.dir {
                    turn = Some(r.e.path.clone());
                } else {
                    act = Some(Act::Open(r.e.path.clone()));
                }
            }
            resp.context_menu(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let mut item = |ui: &mut Ui, icon: &str, label: &str, a: Act| {
                    if widgets::menu_item(ui, icon, label).clicked() {
                        act = Some(a);
                        ui.close();
                    }
                };
                if r.e.dir {
                    if widgets::menu_item(ui, icons::SEARCH, "Buscar nesta pasta").clicked() {
                        ui.close();
                        turn = None;
                        ui.data_mut(|d| d.insert_temp(egui::Id::new("buscar-em"), r.e.path.clone()));
                    }
                } else {
                    item(ui, icons::FILE_TEXT, "Abrir", Act::Open(r.e.path.clone()));
                    item(ui, icons::GIT_COMPARE, "Comparar com o atual", Act::Compare(r.e.path.clone()));
                }
                item(ui, icons::FOLDER_OPEN, "Mostrar na pasta", Act::Reveal(r.e.path.clone()));
                item(ui, icons::COPY, "Copiar caminho", Act::Copy(r.e.path.clone()));
            });
            if cut {
                resp.on_hover_text(&r.e.name);
            }
        });
        self.rows = Some(rows);
        if let Some(d) = turn {
            if !self.wide.remove(&d) {
                self.wide.insert(d);
            }
            self.rows = None;
            ui.ctx().request_repaint();
        }
        if let Some(d) = ui.data_mut(|m| m.remove_temp::<PathBuf>(egui::Id::new("buscar-em"))) {
            self.scope = Some(d);
            (self.page, self.focus) = (Page::Search, true);
            ui.ctx().request_repaint();
        }
        act
    }

    fn find(&mut self, ui: &mut Ui, p: &theme::Palette, mut act: Option<Act>) -> Option<Act> {
        let w = ui.available_width();
        let mut go = false;
        let enter = |ui: &Ui, r: &egui::Response| {
            let e = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if e {
                // sem foco aqui, o Enter iria parar no texto
                r.request_focus();
            }
            e
        };
        let r = panel::field(ui, p, &mut self.q.text, "buscar-pasta", "Buscar em todos os arquivos", w);
        if std::mem::take(&mut self.focus) {
            r.request_focus();
        }
        go |= enter(ui, &r);
        let r = panel::field(ui, p, &mut self.names, "buscar-nomes", "Só em: *.txt; *.md", w).on_hover_text("Nomes de arquivo, separados por ponto e vírgula. Com ! na frente, ficam de fora: !*.log");
        go |= enter(ui, &r);
        if let Some(d) = &self.scope {
            let name = format!("Só em {}   {}", crate::tab::file_name(d), icons::X);
            if widgets::button_small(ui, BtnKind::Tonal, None, &name).on_hover_text("Voltar a buscar na pasta toda").clicked() {
                self.scope = None;
            }
        }
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            for (on, label, tip) in [(&mut self.q.case, "Aa", "Diferenciar maiúsculas e minúsculas"), (&mut self.q.word, "Palavra", "Só palavras inteiras"), (&mut self.q.regex, ".*", "Expressão regular")] {
                if toggle(ui, *on, label).on_hover_text(tip).clicked() {
                    *on = !*on;
                    changed = true;
                }
            }
            let busy = self.search.as_ref().is_some_and(|s| !s.done);
            if busy {
                if widgets::button_sized(ui, BtnKind::Outlined, None, "Parar", 34.0, true).clicked() {
                    self.search.as_ref().unwrap().stop();
                }
            } else {
                go |= widgets::button_sized(ui, BtnKind::Filled, None, "Buscar", 34.0, !self.q.text.is_empty()).clicked();
            }
        });
        if !self.q.text.is_empty() && (go || changed && self.search.is_some()) {
            act = Some(Act::Search);
        }
        let small = |ui: &mut Ui, s: String, c: Color32| ui.add(egui::Label::new(RichText::new(s).font(font(12.5)).color(c)).wrap());
        if let Some(e) = &self.error {
            small(ui, e.clone(), p.danger);
        }
        let Some(s) = &self.search else { return act };
        let files = plural(s.files.len(), "arquivo", "arquivos");
        let seen = plural(s.seen(), "arquivo lido", "arquivos lidos");
        small(
            ui,
            match (s.total, s.done) {
                (0, true) => format!("Nada encontrado · {seen}"),
                (0, false) => format!("Procurando… {seen}"),
                (n, done) => format!("{}{} em {files}{}", if s.full() || s.files.iter().any(|f| f.more) { "Mais de " } else { "" }, thousands(n), if done { "" } else { "…" }),
            },
            p.text_muted,
        );
        if let Some(o) = s.left_out().filter(|_| s.done) {
            small(ui, o, p.text_muted);
        }
        if self.lines.as_ref().is_none_or(|l| l.0 != s.rev) {
            let mut v = vec![];
            for (i, f) in s.files.iter().enumerate() {
                v.push((i, None));
                if !self.shut.contains(&f.path) {
                    v.extend((0..f.hits.len()).map(|k| (i, Some(k))));
                }
            }
            self.lines = Some((s.rev, v));
        }
        let lines = &self.lines.as_ref().unwrap().1;
        let mut turn = None;
        virtual_list(ui, "resultados", lines.len(), ROW, None, |ui, i, q| {
            let (f, k) = lines[i];
            let file = &s.files[f];
            let resp = ui.interact(q, ui.id().with((&file.path, k)), Sense::click());
            let Some(k) = k else {
                fill(ui, q, p, false, resp.hovered());
                let shut = self.shut.contains(&file.path);
                ui.painter().text(pos2(q.left() + 10.0, q.center().y), egui::Align2::CENTER_CENTER, if shut { icons::CARET_RIGHT } else { icons::CARET_DOWN }, font(12.0), p.text_muted);
                let n = format!("{}{}", thousands(file.hits.len()), if file.more { "+" } else { "" });
                let g = ui.painter().layout_no_wrap(n, font_semibold(12.0), p.text_muted);
                let right = q.right() - g.size().x - 8.0;
                ui.painter().galley(pos2(right, q.center().y - g.size().y / 2.0), g, p.text_muted);
                let mut job = egui::text::LayoutJob::simple_singleline(file.name.clone(), font_semibold(13.0), p.text);
                if !file.dir.is_empty() {
                    job.append(&file.dir, 8.0, egui::TextFormat { font_id: font(12.0), color: p.text_muted, ..Default::default() });
                }
                job.wrap = egui::text::TextWrapping::truncate_at_width((right - q.left() - 28.0).max(20.0));
                let g = ui.painter().layout_job(job);
                ui.painter().galley(pos2(q.left() + 20.0, q.center().y - g.size().y / 2.0), g, p.text);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &file.name));
                if resp.clicked() {
                    turn = Some(file.path.clone());
                }
                resp.on_hover_text(file.path.display().to_string());
                return;
            };
            let h = &file.hits[k];
            let on = self.last.as_ref().is_some_and(|l| l.0 == file.path && l.1 == h.at);
            fill(ui, q, p, on, resp.hovered());
            let ink = if on { p.on_secondary_container } else { p.text };
            let num = ui.painter().layout_no_wrap(thousands(h.line + 1), font(12.0), if on { ink } else { p.text_muted });
            let x = q.left() + 24.0;
            let left = x + num.size().x.max(22.0) + 8.0;
            ui.painter().galley(pos2(x, q.center().y - num.size().y / 2.0), num, ink);
            // com pouco espaço, a ocorrência continua à vista
            let mut from = 0;
            let room = ((q.right() - left) / 7.0) as usize;
            let before = h.text[..h.mark.start].chars().count();
            if before + (h.mark.len()).min(20) > room {
                from = h.text.char_indices().nth(before.saturating_sub(room / 4)).map_or(0, |c| c.0);
            }
            let mut job = egui::text::LayoutJob { break_on_newline: false, ..Default::default() };
            let plain = egui::TextFormat { font_id: font(13.0), color: ink, ..Default::default() };
            if from > 0 {
                job.append("…", 0.0, plain.clone());
            }
            job.append(&h.text[from..h.mark.start], 0.0, plain.clone());
            job.append(&h.text[h.mark.clone()], 0.0, egui::TextFormat { font_id: font_semibold(13.0), color: ink, background: theme::mix(p.layer, p.tertiary, 0.35), ..Default::default() });
            job.append(&h.text[h.mark.end..], 0.0, plain);
            job.wrap = egui::text::TextWrapping::truncate_at_width((q.right() - left - 6.0).max(20.0));
            let g = ui.painter().layout_job(job);
            ui.painter().galley(pos2(left, q.center().y - g.size().y / 2.0), g, ink);
            resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, on, format!("Linha {}: {}", h.line + 1, h.text)));
            if resp.clicked() {
                act = Some(Act::Hit(file.path.clone(), h.clone()));
            }
        });
        if let Some(Act::Hit(f, h)) = &act {
            self.last = Some((f.clone(), h.at));
        }
        if let Some(f) = turn {
            if !self.shut.remove(&f) {
                self.shut.insert(f);
            }
            self.lines = None;
            ui.ctx().request_repaint();
        }
        act
    }
}

fn fill(ui: &Ui, q: Rect, p: &theme::Palette, on: bool, hover: bool) {
    let c = if on { p.secondary_container } else { theme::state_layer(p.text, if hover { 0.07 } else { 0.0 }) };
    ui.painter().rect_filled(q.shrink2(vec2(0.0, 1.0)), CornerRadius::same(10), c);
}

/// Ícone e texto numa linha; `true` se o texto foi cortado.
#[allow(clippy::too_many_arguments)]
fn line(ui: &Ui, q: Rect, x: f32, icon: &str, text: &str, f: egui::FontId, ink: Color32, tint: Color32) -> bool {
    let mut x = x;
    if !icon.is_empty() {
        ui.painter().text(pos2(x + 8.0, q.center().y), egui::Align2::CENTER_CENTER, icon, font(15.0), tint);
        x += 22.0;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), f, ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width((q.right() - x - 6.0).max(16.0));
    let g = ui.painter().layout_job(job);
    ui.painter().galley(pos2(x, q.center().y - g.size().y / 2.0), g.clone(), ink);
    g.elided
}

/// Só desenha o que está à vista.
fn virtual_list(ui: &mut Ui, id: &str, n: usize, row: f32, aim: Option<usize>, mut each: impl FnMut(&mut Ui, usize, Rect)) {
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show_viewport(ui, |ui, seen| {
        ui.set_height(row * n as f32);
        let o = ui.min_rect().min;
        let w = ui.available_width() - 6.0;
        if let Some(i) = aim {
            ui.scroll_to_rect(Rect::from_min_size(o + vec2(0.0, i as f32 * row), vec2(w, row)), Some(Align::Center));
        }
        let (a, b) = ((seen.top() / row).max(0.0) as usize, (seen.bottom() / row).ceil() as usize);
        for i in a..b.min(n) {
            each(ui, i, Rect::from_min_size(o + vec2(0.0, i as f32 * row), vec2(w, row)));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_order() {
        let mut v = vec!["cap 10.txt", "Cap 2.txt", "ábaco", "cap 02b", "zebra", "cap", "1"];
        v.sort_by(|a, b| order(a, b));
        assert_eq!(v, ["1", "cap", "Cap 2.txt", "cap 02b", "cap 10.txt", "zebra", "ábaco"]);
    }
}
