//! Ferramenta "Comparar" do FiPDF: escolhe dois PDFs (original e revisado),
//! roda o motor `filume_core::compare` em segundo plano e mostra o resultado
//! lado a lado, com destaques coloridos por tipo, lista filtrável e relatório HTML.

use crate::compress_ui::{original_of, panel_frame, panel_header, toggle_row};
use crate::doc::Page;
use crate::jobs;
use crate::split_ui::{field, field_frame};
use crate::PdfApp;
use egui::{Align, Align2, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, Vec2};
use filume_core::compare::{self as cmp, Category, Kind};
use filume_core::{self as core, Image, PdfDoc};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};

pub const PANEL_W: f32 = 400.0;
const LIST_ROW_H: f32 = 58.0;

// ------------------------------------------------------------------ cores

/// Cor de destaque de cada tipo de diferença.
pub fn kind_color(k: Kind) -> Color32 {
    match k {
        Kind::Inserted | Kind::PageInserted => Color32::from_rgb(0x2e, 0x9e, 0x4f),
        Kind::Deleted | Kind::PageDeleted => Color32::from_rgb(0xd9, 0x3a, 0x3a),
        Kind::Replaced => Color32::from_rgb(0xe0, 0x9a, 0x10),
        Kind::Moved | Kind::PageMoved => Color32::from_rgb(0x5c, 0x6b, 0xd6),
        Kind::Format => Color32::from_rgb(0xa2, 0x4c, 0xd0),
        Kind::Image => Color32::from_rgb(0x1e, 0x88, 0xe5),
        Kind::Color => Color32::from_rgb(0xf0, 0x6a, 0x1c),
        Kind::Graphic => Color32::from_rgb(0x00, 0x97, 0x8c),
        Kind::PageSize => Color32::from_rgb(0x78, 0x80, 0x8c),
    }
}

fn cat_color(c: Category) -> Color32 {
    match c {
        Category::Text => Color32::from_rgb(0xe0, 0x9a, 0x10),
        Category::Format => kind_color(Kind::Format),
        Category::Image => kind_color(Kind::Image),
        Category::Color => kind_color(Kind::Color),
        Category::Graphic => kind_color(Kind::Graphic),
        Category::Page => kind_color(Kind::PageSize),
    }
}

fn cat_icon(c: Category) -> &'static str {
    match c {
        Category::Text => icons::TEXT_T,
        Category::Format => icons::LETTER_CASE,
        Category::Image => icons::IMAGE,
        Category::Color => icons::PALETTE,
        Category::Graphic => icons::SHAPE,
        Category::Page => icons::FILE,
    }
}

fn cat_index(c: Category) -> usize {
    Category::ALL.iter().position(|&x| x == c).unwrap_or(0)
}

fn hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

// ------------------------------------------------------------- textos

fn clip(s: &str, n: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= n {
        flat
    } else {
        format!("{}…", flat.chars().take(n).collect::<String>())
    }
}

/// Resumo de uma linha da diferença.
pub fn excerpt(c: &cmp::Change) -> String {
    let q = |s: &str| format!("“{}”", clip(s, 90));
    match c.kind {
        Kind::Replaced => format!("{} → {}", q(&c.text_a), q(&c.text_b)),
        Kind::Inserted => q(&c.text_b),
        Kind::Deleted => q(&c.text_a),
        Kind::Moved => q(if c.text_a.is_empty() { &c.text_b } else { &c.text_a }),
        _ if !c.detail.is_empty() => clip(&c.detail, 140),
        _ => clip(if c.text_b.is_empty() { &c.text_a } else { &c.text_b }, 120),
    }
}

pub fn pages_label(c: &cmp::Change) -> String {
    match (c.page_a, c.page_b) {
        (Some(a), Some(b)) if a == b => format!("pág. {}", a + 1),
        (Some(a), Some(b)) => format!("pág. {} → {}", a + 1, b + 1),
        (Some(a), None) => format!("original, pág. {}", a + 1),
        (None, Some(b)) => format!("revisado, pág. {}", b + 1),
        (None, None) => String::new(),
    }
}

// ------------------------------------------------------------- estado

#[derive(Clone, PartialEq)]
enum Src {
    None,
    File { path: PathBuf, password: Option<String> },
    /// Páginas da bandeja com alterações (gravadas num PDF temporário ao comparar).
    Tray,
}

enum Info {
    Unknown,
    Pages(usize),
    NeedsPassword,
    Error(String),
}

struct Slot {
    picked: Option<(PathBuf, Option<String>)>,
    src: Src,
    info: Info,
    pw: String,
    pw_error: bool,
}

impl Slot {
    fn new() -> Slot {
        Slot { picked: None, src: Src::None, info: Info::Unknown, pw: String::new(), pw_error: false }
    }
    fn update(&mut self, src: Src, tray_pages: usize) {
        if src == self.src {
            return;
        }
        self.src = src;
        self.pw.clear();
        self.pw_error = false;
        self.info = match &self.src {
            Src::None => Info::Unknown,
            Src::Tray => Info::Pages(tray_pages),
            Src::File { path, password } => match PdfDoc::open(path, password.as_deref()) {
                Ok(d) => Info::Pages(d.page_count()),
                Err(e) if e.needs_password => Info::NeedsPassword,
                Err(e) => Info::Error(e.message),
            },
        };
    }
    fn ready(&self) -> bool {
        self.src != Src::None && matches!(self.info, Info::Pages(_))
    }
    fn name(&self, doc_name: Option<&str>) -> String {
        match &self.src {
            Src::File { path, .. } => path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            Src::Tray => doc_name.map(|s| format!("{s} (com alterações)")).unwrap_or_else(|| "Documento aberto".into()),
            Src::None => String::new(),
        }
    }
}

struct Running {
    cancel: Arc<AtomicBool>,
    prog: Arc<Mutex<(f32, String)>>,
    rx: mpsc::Receiver<Result<Done, String>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

struct Done {
    report: Arc<cmp::Report>,
    docs: [Arc<PdfDoc>; 2],
    sizes: [Vec<(f32, f32)>; 2],
    names: [String; 2],
    temp: Option<PathBuf>,
}

struct Export {
    prog: Arc<Mutex<(f32, String)>>,
    rx: mpsc::Receiver<Result<PathBuf, String>>,
}

// ------------------------------------------------------- renderização

type Key = (usize, usize);

#[derive(Default)]
struct RenderQ {
    want: Vec<(usize, usize, u32)>,
    current: Option<Key>,
    stop: bool,
}

struct Viewer {
    queue: Arc<(Mutex<RenderQ>, Condvar)>,
    rx: mpsc::Receiver<(usize, usize, u32, Option<Image>)>,
    tex: HashMap<Key, (TextureHandle, u32)>,
    failed: HashSet<Key>,
}

impl Viewer {
    fn new(ctx: &egui::Context, docs: [Arc<PdfDoc>; 2]) -> Viewer {
        let queue: Arc<(Mutex<RenderQ>, Condvar)> = Arc::default();
        let (tx, rx) = mpsc::channel();
        let q = queue.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || loop {
            let (side, page, w) = {
                let (m, cv) = &*q;
                let mut g = m.lock().unwrap();
                while g.want.is_empty() && !g.stop {
                    g = cv.wait(g).unwrap();
                }
                if g.stop {
                    return;
                }
                let it = g.want.remove(0);
                g.current = Some((it.0, it.1));
                it
            };
            let img = docs[side].render(page, w, w * 4).ok();
            if tx.send((side, page, w, img)).is_err() {
                return;
            }
            q.0.lock().unwrap().current = None;
            ctx.request_repaint();
        });
        Viewer { queue, rx, tex: HashMap::new(), failed: HashSet::new() }
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok((side, page, w, img)) = self.rx.try_recv() {
            match img {
                Some(img) => {
                    let t = filume_ui::texture(ctx, &format!("cmp-{side}-{page}"), &img);
                    self.tex.insert((side, page), (t, w));
                }
                None => {
                    self.failed.insert((side, page));
                }
            }
        }
    }

    /// Define o que precisa ser renderizado (em ordem de prioridade) e
    /// descarta texturas longe da área visível.
    fn want(&mut self, needed: Vec<(usize, usize, u32)>, keep: &HashSet<Key>) {
        self.tex.retain(|k, _| keep.contains(k));
        let (m, cv) = &*self.queue;
        let mut g = m.lock().unwrap();
        let cur = g.current;
        g.want = needed
            .into_iter()
            .filter(|&(s, p, w)| {
                Some((s, p)) != cur
                    && !self.failed.contains(&(s, p))
                    && !self.tex.get(&(s, p)).is_some_and(|(_, tw)| *tw * 10 >= w * 8 && *tw <= w * 2)
            })
            .collect();
        if !g.want.is_empty() {
            cv.notify_one();
        }
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let (m, cv) = &*self.queue;
        m.lock().unwrap().stop = true;
        cv.notify_all();
    }
}

// ------------------------------------------------------------- painel

pub struct ComparePanel {
    a: Slot,
    b: Slot,
    opts: cmp::Options,
    run: Option<Running>,
    done: Option<Done>,
    viewer: Option<Viewer>,
    error: Option<String>,
    filter: [bool; 6],
    sel: Option<usize>,
    scroll_view: bool,
    scroll_list: bool,
    only_diff: bool,
    highlights: bool,
    export: Option<Export>,
    show_opts: bool,
    /// Compara assim que os dois arquivos estiverem prontos (linha de comando).
    pub autorun: bool,
}

impl ComparePanel {
    pub fn new() -> ComparePanel {
        let get = |k: &str| core::settings::get(&format!("pdf.compare.{k}"));
        let flag = |k: &str, d: bool| get(k).map_or(d, |s| s == "1");
        let quality = match get("quality").as_deref() {
            Some("0") => cmp::Quality::Fast,
            Some("2") => cmp::Quality::High,
            _ => cmp::Quality::Normal,
        };
        let sensitivity = match get("sensitivity").as_deref() {
            Some("0") => cmp::Sensitivity::Low,
            Some("2") => cmp::Sensitivity::High,
            _ => cmp::Sensitivity::Normal,
        };
        ComparePanel {
            a: Slot::new(),
            b: Slot::new(),
            opts: cmp::Options {
                quality,
                sensitivity,
                text: flag("text", true),
                format: flag("format", true),
                visual: flag("visual", true),
                ignore_case: flag("case", false),
            },
            run: None,
            done: None,
            viewer: None,
            error: None,
            filter: [true; 6],
            sel: None,
            scroll_view: false,
            scroll_list: false,
            only_diff: flag("only_diff", false),
            highlights: true,
            export: None,
            show_opts: false,
            autorun: false,
        }
    }

    pub fn busy(&self) -> bool {
        self.run.is_some() || self.export.is_some()
    }

    /// Há um resultado para mostrar na área central.
    pub fn has_result(&self) -> bool {
        self.done.is_some()
    }

    fn save_settings(&self) {
        let set = |k: &str, v: &str| {
            let _ = core::settings::set(&format!("pdf.compare.{k}"), v);
        };
        let b = |v: bool| if v { "1" } else { "0" };
        set("quality", match self.opts.quality {
            cmp::Quality::Fast => "0",
            cmp::Quality::Normal => "1",
            cmp::Quality::High => "2",
        });
        set("sensitivity", match self.opts.sensitivity {
            cmp::Sensitivity::Low => "0",
            cmp::Sensitivity::Normal => "1",
            cmp::Sensitivity::High => "2",
        });
        set("text", b(self.opts.text));
        set("format", b(self.opts.format));
        set("visual", b(self.opts.visual));
        set("case", b(self.opts.ignore_case));
        set("only_diff", b(self.only_diff));
    }

    fn clear_result(&mut self) {
        self.viewer = None;
        if let Some(d) = self.done.take() {
            if let Some(t) = d.temp {
                drop(d.docs);
                let _ = std::fs::remove_file(t);
            }
        }
        self.sel = None;
        self.error = None;
    }

    /// Índices (em `report.changes`) das diferenças que passam no filtro.
    fn visible(&self) -> Vec<usize> {
        let Some(d) = &self.done else { return Vec::new() };
        d.report.changes.iter().enumerate().filter(|(_, c)| self.filter[cat_index(c.kind.category())]).map(|(i, _)| i).collect()
    }

    fn step(&mut self, dir: i32) {
        let vis = self.visible();
        if vis.is_empty() {
            return;
        }
        let pos = self.sel.and_then(|s| vis.iter().position(|&v| v == s));
        let next = match (pos, dir > 0) {
            (None, true) => 0,
            (None, false) => vis.len() - 1,
            (Some(p), true) => (p + 1) % vis.len(),
            (Some(p), false) => (p + vis.len() - 1) % vis.len(),
        };
        self.sel = Some(vis[next]);
        self.scroll_view = true;
        self.scroll_list = true;
    }
}

impl Drop for ComparePanel {
    fn drop(&mut self) {
        self.run = None;
        self.clear_result();
    }
}

/// Roda a comparação (em segundo plano).
fn run_job(srcs: [Src; 2], names: [String; 2], tray: Vec<Page>, opts: cmp::Options, prog: Arc<Mutex<(f32, String)>>, cancel: Arc<AtomicBool>) -> Result<Done, String> {
    let set = |f: f32, s: &str| *prog.lock().unwrap() = (f, s.to_string());
    let mut temp = None;
    let mut files: Vec<(PathBuf, Option<String>)> = Vec::new();
    for s in srcs {
        match s {
            Src::File { path, password } => files.push((path, password)),
            Src::Tray => {
                let t = jobs::temp_pdf("comparar");
                jobs::write_pdf_progress(&tray, &t, 95, &|i, n| set(0.0, &format!("Preparando o documento aberto ({}/{n})", i + 1)))?;
                temp = Some(t.clone());
                files.push((t, None));
            }
            Src::None => return Err("Escolha os dois PDFs.".into()),
        }
    }
    let cleanup = |e: String| {
        if let Some(t) = &temp {
            let _ = std::fs::remove_file(t);
        }
        e
    };
    let ia = cmp::Input { path: &files[0].0, password: files[0].1.as_deref() };
    let ib = cmp::Input { path: &files[1].0, password: files[1].1.as_deref() };
    let report = cmp::run(ia, ib, &opts, &mut |f, s| {
        set(f, s);
        !cancel.load(Ordering::Relaxed)
    })
    .map_err(cleanup)?;
    set(1.0, "Preparando a visualização…");
    let open = |i: usize| PdfDoc::open(&files[i].0, files[i].1.as_deref()).map(Arc::new).map_err(|e| e.message);
    let docs = [open(0).map_err(cleanup)?, open(1).map_err(cleanup)?];
    let sizes = [0, 1].map(|i| {
        (0..docs[i].page_count()).map(|p| docs[i].page_size(p).map(|(w, h)| (w as f32, h as f32)).unwrap_or((612.0, 792.0))).collect::<Vec<_>>()
    });
    Ok(Done { report: Arc::new(report), docs, sizes, names, temp })
}

impl PdfApp {
    /// Fecha o painel Comparar (se aberto); false se ele estiver ocupado.
    pub(crate) fn close_compare(&mut self) -> bool {
        if self.compare.as_ref().is_some_and(|c| c.busy()) {
            self.toasts.info("Aguarde a comparação terminar.");
            return false;
        }
        self.compare = None;
        true
    }

    pub(crate) fn toggle_compare(&mut self) {
        if self.compare.is_some() {
            self.close_compare();
            return;
        }
        if self.compress.as_ref().is_some_and(|c| c.busy())
            || self.merge.as_ref().is_some_and(|m| m.busy())
            || self.split.as_ref().is_some_and(|m| m.busy())
            || self.protect.as_ref().is_some_and(|m| m.busy())
            || self.redact.as_ref().is_some_and(|m| m.busy())
        {
            self.toasts.info("Aguarde a ferramenta aberta terminar.");
            return;
        }
        self.compress = None;
        self.merge = None;
        self.split = None;
        self.protect = None;
        self.redact = None;
        self.extract = None;
        self.compare = Some(ComparePanel::new());
    }

    /// PDFs soltos: dois viram original e revisado; um só preenche o que falta.
    pub(crate) fn compare_drop(&mut self, paths: Vec<PathBuf>) {
        let Some(s) = &mut self.compare else { return };
        if s.busy() {
            return;
        }
        let pdfs: Vec<PathBuf> = paths.into_iter().filter(|p| core::detect(p).map(|i| i.kind == core::Kind::Pdf).unwrap_or(false)).collect();
        match pdfs.len() {
            0 => self.toasts.error("Solte arquivos PDF para comparar."),
            1 => {
                let p = pdfs.into_iter().next().unwrap();
                if s.a.src == Src::None {
                    s.a.picked = Some((p, None));
                } else {
                    s.b.picked = Some((p, None));
                }
                s.clear_result();
            }
            _ => {
                let mut it = pdfs.into_iter();
                s.a.picked = it.next().map(|p| (p, None));
                s.b.picked = it.next().map(|p| (p, None));
                s.clear_result();
            }
        }
    }

    fn pick_compare_file(&mut self, side: usize) {
        let title = if side == 0 { "Escolher o PDF original" } else { "Escolher o PDF revisado" };
        let dlg = self.dialog_dir(rfd::FileDialog::new()).set_title(title).add_filter("PDF", &["pdf"]);
        if let Some(p) = dlg.pick_file() {
            self.remember_dir(&p);
            if let Some(s) = &mut self.compare {
                let slot = if side == 0 { &mut s.a } else { &mut s.b };
                slot.picked = Some((p, None));
                s.clear_result();
            }
        }
    }

    fn start_compare(&mut self, ctx: &egui::Context) {
        let tray = self.pages_for(crate::Scope::All);
        let doc_name = self.doc_name.clone();
        let Some(s) = &mut self.compare else { return };
        if s.run.is_some() || !s.a.ready() || !s.b.ready() {
            return;
        }
        if !s.opts.text && !s.opts.visual {
            self.toasts.error("Ative a comparação de texto e/ou a visual.");
            return;
        }
        s.save_settings();
        s.clear_result();
        let srcs = [s.a.src.clone(), s.b.src.clone()];
        let names = [s.a.name(doc_name.as_deref()), s.b.name(doc_name.as_deref())];
        let tray = if srcs.contains(&Src::Tray) { tray } else { Vec::new() };
        let opts = s.opts.clone();
        let prog: Arc<Mutex<(f32, String)>> = Arc::new(Mutex::new((0.0, "Abrindo os documentos…".into())));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let (p2, c2, ctx2) = (prog.clone(), cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = run_job(srcs, names, tray, opts, p2, c2);
            let _ = tx.send(r);
            ctx2.request_repaint();
        });
        s.run = Some(Running { cancel, prog, rx });
    }

    fn poll_compare(&mut self, ctx: &egui::Context) {
        let Some(s) = &mut self.compare else { return };
        if let Some(r) = s.run.as_ref().and_then(|r| r.rx.try_recv().ok()) {
            s.run = None;
            match r {
                Ok(d) => {
                    s.viewer = Some(Viewer::new(ctx, d.docs.clone()));
                    let n = d.report.changes.len();
                    s.done = Some(d);
                    s.filter = [true; 6];
                    if n > 0 {
                        s.sel = Some(0);
                        s.scroll_view = true;
                    }
                }
                Err(e) if e == cmp::CANCELLED => {}
                Err(e) => s.error = Some(e),
            }
        }
        if let Some(r) = s.export.as_ref().and_then(|x| x.rx.try_recv().ok()) {
            s.export = None;
            match r {
                Ok(p) => {
                    self.toasts.success("Relatório salvo");
                    let _ = core::shell::open(&p);
                }
                Err(e) => self.toasts.error(format!("Não foi possível exportar: {e}")),
            }
        }
    }

    fn export_compare(&mut self, ctx: &egui::Context) {
        let Some(s) = &self.compare else { return };
        let Some(d) = &s.done else { return };
        let stem = |n: &str| Path::new(n).file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|| n.to_string());
        let name = format!("Comparação - {} x {}.html", stem(&d.names[0]), stem(&d.names[1]));
        let dlg = self.dialog_dir(rfd::FileDialog::new()).set_title("Salvar relatório da comparação").set_file_name(&name).add_filter("Página HTML", &["html"]);
        let Some(mut dest) = dlg.save_file() else { return };
        if dest.extension().is_none() {
            dest.set_extension("html");
        }
        self.remember_dir(&dest);
        let s = self.compare.as_mut().unwrap();
        let d = s.done.as_ref().unwrap();
        let data = ExportData { report: d.report.clone(), docs: d.docs.clone(), names: d.names.clone(), filter: s.filter, opts: s.opts.clone() };
        let prog: Arc<Mutex<(f32, String)>> = Arc::new(Mutex::new((0.0, "Gerando o relatório…".into())));
        let (tx, rx) = mpsc::channel();
        let (p2, ctx2) = (prog.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = export_html(&data, &dest, &p2).map(|_| dest);
            let _ = tx.send(r);
            ctx2.request_repaint();
        });
        s.export = Some(Export { prog, rx });
    }

    /// Painel lateral direito.
    pub(crate) fn compare_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_compare(&ctx);
        let p = theme::palette(&ctx);
        let n_pages = self.ws.len();
        let doc_name = self.doc_name.clone();
        let doc_src = match original_of(&self.ws.pages) {
            Some((path, password)) => Src::File { path, password },
            None if n_pages > 0 => Src::Tray,
            None => Src::None,
        };
        let s = self.compare.as_mut().unwrap();
        let a_src = match &s.a.picked {
            Some((path, pw)) => Src::File { path: path.clone(), password: pw.clone() },
            None => doc_src,
        };
        let b_src = match &s.b.picked {
            Some((path, pw)) => Src::File { path: path.clone(), password: pw.clone() },
            None => Src::None,
        };
        s.a.update(a_src, n_pages);
        s.b.update(b_src, n_pages);
        let mut action = None::<&str>;
        if s.autorun && s.run.is_none() {
            s.autorun = false;
            if s.a.ready() && s.b.ready() {
                action = Some("run");
            }
        }

        // atalhos: F3 / Shift+F3 percorrem as diferenças
        if s.done.is_some() && !ctx.wants_keyboard_input() {
            let (next, prev) = ctx.input(|i| (i.key_pressed(egui::Key::F3) && !i.modifiers.shift, i.key_pressed(egui::Key::F3) && i.modifiers.shift));
            if next {
                s.step(1);
            }
            if prev {
                s.step(-1);
            }
        }

        panel_frame(&p).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if panel_header(ui, &p, icons::GIT_COMPARE, "Comparar PDFs", "Texto, formatação, imagens e cores") {
                action = Some("close");
            }
            ui.add_space(10.0);
            if s.done.is_some() && !s.show_opts {
                results_ui(ui, &p, s, &mut action);
                return;
            }
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                let busy = s.run.is_some();
                ui.add_enabled_ui(!busy, |ui| {
                    for side in 0..2 {
                        if side == 1 {
                            // trocar original e revisado
                            ui.horizontal(|ui| {
                                ui.add_space((ui.available_width() - 150.0) / 2.0);
                                let ok = s.a.src != Src::None && s.b.src != Src::None && s.a.src != Src::Tray;
                                if widgets::button_sized(ui, BtnKind::Text, Some(icons::ARROWS_EXCHANGE), "Inverter", 30.0, ok)
                                    .on_hover_text("Troca o original pelo revisado")
                                    .clicked()
                                {
                                    action = Some("swap");
                                }
                            });
                        }
                        let slot = if side == 0 { &mut s.a } else { &mut s.b };
                        if slot_card(ui, &p, slot, side, doc_name.as_deref()) {
                            action = Some(if side == 0 { "pick0" } else { "pick1" });
                        }
                    }
                    ui.add_space(8.0);
                    options_ui(ui, &p, &mut s.opts);
                });
                ui.add_space(10.0);
                if let Some(r) = &s.run {
                    let (f, step) = r.prog.lock().unwrap().clone();
                    ui.label(RichText::new(step).font(font(13.5)).color(p.text));
                    ui.add_space(2.0);
                    widgets::linear_progress(ui, Some(f));
                    ui.add_space(4.0);
                    let w = ui.available_width();
                    ui.allocate_ui_with_layout(Vec2::new(w, 40.0), Layout::top_down(Align::Center), |ui| {
                        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::X), "Cancelar", 38.0, true).clicked() {
                            action = Some("cancel");
                        }
                    });
                    ctx.request_repaint_after(std::time::Duration::from_millis(60));
                } else {
                    let ready = s.a.ready() && s.b.ready();
                    let w = ui.available_width();
                    ui.allocate_ui_with_layout(Vec2::new(w, 44.0), Layout::top_down(Align::Center), |ui| {
                        if widgets::button_sized(ui, BtnKind::Filled, Some(icons::GIT_COMPARE), "Comparar", 44.0, ready).clicked() {
                            action = Some("run");
                        }
                    });
                    if !ready {
                        ui.vertical_centered(|ui| ui.label(RichText::new("Escolha o original e o revisado (ou solte dois PDFs aqui).").font(font(12.0)).color(p.text_muted)));
                    }
                    if s.done.is_some() {
                        ui.vertical_centered(|ui| {
                            if widgets::button_sized(ui, BtnKind::Text, Some(icons::ARROW_LEFT), "Voltar ao resultado", 34.0, true).clicked() {
                                s.show_opts = false;
                            }
                        });
                    }
                }
                if let Some(e) = &s.error {
                    ui.add_space(10.0);
                    egui::Frame::new().fill(theme::mix(p.layer, p.danger, 0.12)).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(14)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("Não foi possível comparar").font(font_semibold(14.0)).color(p.danger));
                        ui.label(RichText::new(e).font(font(13.0)).color(p.text));
                    });
                }
                ui.add_space(8.0);
                note(ui, &p);
                ui.add_space(8.0);
            });
        });

        match action {
            Some("close") => self.toggle_compare(),
            Some("pick0") => self.pick_compare_file(0),
            Some("pick1") => self.pick_compare_file(1),
            Some("run") => {
                if let Some(s) = &mut self.compare {
                    s.show_opts = false;
                }
                self.start_compare(&ctx)
            }
            Some("cancel") => {
                if let Some(s) = &mut self.compare {
                    s.run = None;
                }
            }
            Some("swap") => {
                if let Some(s) = &mut self.compare {
                    let a = match &s.a.src {
                        Src::File { path, password } => Some((path.clone(), password.clone())),
                        _ => None,
                    };
                    let b = match &s.b.src {
                        Src::File { path, password } => Some((path.clone(), password.clone())),
                        _ => None,
                    };
                    s.a.picked = b;
                    s.b.picked = a;
                    s.clear_result();
                }
            }
            Some("new") => {
                if let Some(s) = &mut self.compare {
                    s.show_opts = true;
                }
            }
            Some("export") => self.export_compare(&ctx),
            _ => {}
        }
    }

    /// Área central: os dois documentos lado a lado com os destaques.
    pub(crate) fn compare_view(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let Some(s) = self.compare.as_mut() else { return };
        let vis_changes: Vec<usize> = s.visible();
        let (Some(d), Some(v)) = (s.done.as_ref(), s.viewer.as_mut()) else {
            intro(ui, &p, s.run.is_some());
            return;
        };
        v.receive(&ctx);
        let rep = &d.report;

        // barra superior: nomes e opções de exibição
        let gap = 18.0;
        let full_w = ui.available_width();
        let col_w = ((full_w - gap - 16.0) / 2.0).max(120.0);
        ui.horizontal(|ui| {
            ui.set_height(34.0);
            for side in 0..2 {
                let (r, _) = ui.allocate_exact_size(Vec2::new(col_w + if side == 0 { gap } else { 0.0 }, 30.0), Sense::hover());
                let tag = if side == 0 { "Original" } else { "Revisado" };
                let n = if side == 0 { rep.pages_a } else { rep.pages_b };
                let painter = ui.painter_at(r);
                let tag_r = Rect::from_min_size(r.left_center() - Vec2::new(0.0, 11.0), Vec2::new(74.0, 22.0));
                painter.rect_filled(tag_r, CornerRadius::same(11), if side == 0 { p.surface_highest } else { p.secondary_container });
                painter.text(tag_r.center(), Align2::CENTER_CENTER, tag, font_semibold(12.0), if side == 0 { p.text } else { p.on_secondary_container });
                let galley = painter.layout_no_wrap(format!("{}  ·  {n} pág.", d.names[side]), font(13.0), p.text_muted);
                painter.galley(Pos2::new(tag_r.right() + 8.0, r.center().y - galley.size().y / 2.0), galley, p.text_muted);
            }
        });
        ui.horizontal(|ui| {
            let mut od = s.only_diff;
            widgets::switch(ui, &mut od);
            ui.label(RichText::new("Só páginas com diferenças").font(font(13.0)).color(p.text));
            if od != s.only_diff {
                s.only_diff = od;
                s.scroll_view = s.sel.is_some();
                let _ = core::settings::set("pdf.compare.only_diff", if od { "1" } else { "0" });
            }
            ui.add_space(14.0);
            widgets::switch(ui, &mut s.highlights);
            ui.label(RichText::new("Destaques").font(font(13.0)).color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let st = &rep.stats;
                ui.label(
                    RichText::new(format!("{} de {} pares idênticos · {:.1} s", st.identical_pages, rep.pairs.len(), st.seconds).replace('.', ","))
                        .font(font(12.0))
                        .color(p.text_muted),
                );
            });
        });
        ui.add_space(6.0);

        // linhas (pares de páginas)
        let rows: Vec<usize> = (0..rep.pairs.len()).filter(|&i| !s.only_diff || rep.pairs[i].changes > 0 || rep.pairs[i].a.is_none() || rep.pairs[i].b.is_none()).collect();
        let size_of = |side: usize, pg: Option<usize>| pg.and_then(|i| d.sizes[side].get(i).copied());
        let label_h = 26.0;
        let row_gap = 22.0;
        let mut ys = Vec::with_capacity(rows.len() + 1);
        let mut y = 0.0;
        for &i in &rows {
            ys.push(y);
            let pr = &rep.pairs[i];
            let h = |sz: Option<(f32, f32)>| sz.map(|(w, h)| col_w * h / w.max(1.0));
            let (ha, hb) = (h(size_of(0, pr.a)), h(size_of(1, pr.b)));
            let hh = ha.unwrap_or(0.0).max(hb.unwrap_or(0.0)).max(60.0);
            y += label_h + hh + row_gap;
        }
        ys.push(y);
        let total = y;

        let mut by_pair: HashMap<usize, Vec<usize>> = HashMap::new();
        for &ci in &vis_changes {
            by_pair.entry(rep.changes[ci].pair).or_default().push(ci);
        }
        let sel = s.sel;
        let mut scroll_target: Option<f32> = None;
        if s.scroll_view {
            s.scroll_view = false;
            if let Some(ci) = sel {
                let c = &rep.changes[ci];
                if let Some(row) = rows.iter().position(|&r| r == c.pair) {
                    let pr = &rep.pairs[c.pair];
                    let (side, rects, pg) = if !c.rects_b.is_empty() { (1, &c.rects_b, pr.b) } else { (0, &c.rects_a, pr.a) };
                    let fy = rects.first().map_or(0.0, |r| r[1]);
                    let ph = size_of(side, pg).map_or(0.0, |(w, h)| col_w * h / w.max(1.0));
                    scroll_target = Some(ys[row] + label_h + fy * ph);
                }
            }
        }

        let ppp = ctx.pixels_per_point();
        let tex_w = (((col_w * ppp) / 128.0).ceil() * 128.0).clamp(256.0, 2400.0) as u32;
        let mut clicked: Option<usize> = None;
        let mut needed: Vec<(usize, usize, u32)> = Vec::new();
        let mut later: Vec<(usize, usize, u32)> = Vec::new();
        let mut keep: HashSet<Key> = HashSet::new();
        let mut sa = egui::ScrollArea::vertical().id_salt("cmp-view").auto_shrink([false, false]);
        if let Some(t) = scroll_target {
            let vh = ui.available_height();
            sa = sa.vertical_scroll_offset((t - vh / 3.0).clamp(0.0, (total - vh).max(0.0)));
        }
        sa.show_viewport(ui, |ui, viewport| {
            let origin = ui.max_rect().min;
            ui.allocate_rect(Rect::from_min_size(origin, Vec2::new(full_w - 16.0, total)), Sense::hover());
            let first = ys.partition_point(|&yy| yy < viewport.top() - 1.0).saturating_sub(1);
            let margin = viewport.height();
            for (k, &pi) in rows.iter().enumerate() {
                let (y0, y1) = (ys[k], ys[k + 1]);
                let near = y1 >= viewport.top() - margin && y0 <= viewport.bottom() + margin;
                let pr = &rep.pairs[pi];
                if near {
                    for (side, pg) in [(0, pr.a), (1, pr.b)] {
                        if let Some(pg) = pg {
                            keep.insert((side, pg));
                        }
                    }
                }
                if k < first || y0 > viewport.bottom() {
                    if near {
                        // pré-carrega a vizinhança depois das visíveis
                        for (side, pg) in [(0, pr.a), (1, pr.b)] {
                            if let Some(pg) = pg {
                                later.push((side, pg, tex_w));
                            }
                        }
                    }
                    continue;
                }
                let top = origin.y + y0;
                // rótulo da linha
                let lab = match (pr.a, pr.b) {
                    (Some(a), Some(b)) if a == b => format!("Página {}", a + 1),
                    (Some(a), Some(b)) => format!("Página {} ↔ {}", a + 1, b + 1),
                    (Some(a), None) => format!("Página {} (só no original)", a + 1),
                    (None, Some(b)) => format!("Página {} (só no revisado)", b + 1),
                    (None, None) => String::new(),
                };
                let painter = ui.painter();
                painter.text(Pos2::new(origin.x + 2.0, top + 10.0), Align2::LEFT_CENTER, lab, font_semibold(12.5), p.text_muted);
                let n = by_pair.get(&pi).map_or(0, |v| v.len());
                let badge = if pr.changes == 0 {
                    ("Idêntica".to_string(), p.text_muted)
                } else {
                    (format!("{n} diferença{}", if n == 1 { "" } else { "s" }), p.primary)
                };
                painter.text(Pos2::new(origin.x + col_w * 2.0 + gap, top + 10.0), Align2::RIGHT_CENTER, badge.0, font(12.0), badge.1);
                for (side, pg) in [(0usize, pr.a), (1usize, pr.b)] {
                    let x = origin.x + side as f32 * (col_w + gap);
                    let other = if side == 0 { size_of(1, pr.b) } else { size_of(0, pr.a) };
                    let sz = size_of(side, pg).or(other).unwrap_or((612.0, 792.0));
                    let rect = Rect::from_min_size(Pos2::new(x, top + label_h), Vec2::new(col_w, col_w * sz.1 / sz.0.max(1.0)));
                    let Some(pg) = pg else {
                        missing_page(ui, &p, rect, side);
                        continue;
                    };
                    needed.push((side, pg, tex_w));
                    let painter = ui.painter();
                    painter.rect_filled(rect.translate(Vec2::new(0.0, 2.0)).expand(1.0), CornerRadius::same(4), Color32::from_black_alpha(30));
                    painter.rect_filled(rect, CornerRadius::same(2), Color32::WHITE);
                    match v.tex.get(&(side, pg)) {
                        Some((t, _)) => {
                            painter.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                        }
                        None if v.failed.contains(&(side, pg)) => {
                            painter.text(rect.center(), Align2::CENTER_CENTER, "Falha ao exibir a página", font(13.0), p.danger);
                        }
                        None => {
                            widgets::paint_loading(painter, rect.center(), 28.0, p.primary_container, p.primary, ui.input(|i| i.time) as f32);
                            ctx.request_repaint_after(std::time::Duration::from_millis(30));
                        }
                    }
                    painter.rect_stroke(rect, CornerRadius::same(2), Stroke::new(1.0_f32, p.outline_soft), egui::StrokeKind::Outside);
                    // destaques
                    let resp = ui.interact(rect, ui.id().with(("cmp-page", side, pg)), Sense::click());
                    let hover = resp.hover_pos();
                    let mut hovered: Option<usize> = None;
                    if s.highlights {
                        if let Some(list) = by_pair.get(&pi) {
                            for &ci in list {
                                let c = &rep.changes[ci];
                                let rects = if side == 0 { &c.rects_a } else { &c.rects_b };
                                let col = kind_color(c.kind);
                                let is_sel = sel == Some(ci);
                                if rects.is_empty() {
                                    // mudança da página inteira: moldura
                                    if c.kind.category() == Category::Page && ((side == 0 && c.page_a.is_some()) || (side == 1 && c.page_b.is_some())) {
                                        ui.painter().rect_stroke(rect.expand(3.0), CornerRadius::same(4), Stroke::new(if is_sel { 3.5_f32 } else { 2.0 }, col), egui::StrokeKind::Outside);
                                    }
                                    continue;
                                }
                                for r in rects {
                                    let rr = Rect::from_min_max(
                                        Pos2::new(rect.left() + r[0] * rect.width(), rect.top() + r[1] * rect.height()),
                                        Pos2::new(rect.left() + r[2] * rect.width(), rect.top() + r[3] * rect.height()),
                                    )
                                    .expand(1.5);
                                    let painter = ui.painter_at(rect.expand(4.0));
                                    painter.rect_filled(rr, CornerRadius::same(2), col.gamma_multiply(if is_sel { 0.30 } else { 0.18 }));
                                    painter.rect_stroke(rr, CornerRadius::same(2), Stroke::new(if is_sel { 2.5_f32 } else { 1.2 }, col), egui::StrokeKind::Outside);
                                    if is_sel {
                                        painter.rect_stroke(rr.expand(3.0), CornerRadius::same(4), Stroke::new(2.0_f32, col.gamma_multiply(0.35)), egui::StrokeKind::Outside);
                                    }
                                    if hover.is_some_and(|h| rr.expand(2.0).contains(h)) {
                                        hovered = Some(ci);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(ci) = hovered {
                        let c = &rep.changes[ci];
                        let mut t = format!("{} · {}", c.kind.label(), pages_label(c));
                        let e = excerpt(c);
                        if !e.is_empty() {
                            t.push('\n');
                            t.push_str(&e);
                        }
                        if !c.detail.is_empty() && !e.contains(&c.detail) {
                            t.push('\n');
                            t.push_str(&clip(&c.detail, 160));
                        }
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text_at_pointer(t);
                        if resp.clicked() {
                            clicked = Some(ci);
                        }
                    }
                }
            }
        });
        // as visíveis primeiro, depois a vizinhança
        needed.extend(later);
        let mut seen = HashSet::new();
        needed.retain(|&(sd, pg, _)| seen.insert((sd, pg)));
        v.want(needed, &keep);
        if let Some(ci) = clicked {
            s.sel = Some(ci);
            s.scroll_list = true;
        }
    }
}

fn missing_page(ui: &egui::Ui, p: &theme::Palette, rect: Rect, side: usize) {
    let painter = ui.painter();
    let col = if side == 0 { kind_color(Kind::PageInserted) } else { kind_color(Kind::PageDeleted) };
    painter.rect_filled(rect, CornerRadius::same(6), theme::mix(p.layer, col, 0.06));
    // borda tracejada
    let pts = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom(), rect.left_top()];
    for w in pts.windows(2) {
        let shapes = egui::Shape::dashed_line(&[w[0], w[1]], Stroke::new(1.5_f32, col.gamma_multiply(0.7)), 8.0, 6.0);
        painter.extend(shapes);
    }
    let (icon, t1, t2) = if side == 0 {
        (icons::PLUS, "Página inserida", "Existe só no revisado")
    } else {
        (icons::TRASH, "Página excluída", "Existe só no original")
    };
    let c = Pos2::new(rect.center().x, rect.top() + (rect.height() * 0.35).min(160.0));
    painter.text(c, Align2::CENTER_CENTER, icon, font(30.0), col);
    painter.text(c + Vec2::new(0.0, 32.0), Align2::CENTER_CENTER, t1, font_semibold(14.0), p.text);
    painter.text(c + Vec2::new(0.0, 52.0), Align2::CENTER_CENTER, t2, font(12.5), p.text_muted);
}

/// Área central antes do resultado.
fn intro(ui: &mut egui::Ui, p: &theme::Palette, running: bool) {
    let r = ui.available_rect_before_wrap();
    ui.allocate_rect(r, Sense::hover());
    let c = r.center();
    let t = ui.input(|i| i.time) as f32;
    if running {
        widgets::paint_loading(ui.painter(), c - Vec2::new(0.0, 30.0), 48.0, p.primary_container, p.primary, t);
        ui.painter().text(c + Vec2::new(0.0, 26.0), Align2::CENTER_CENTER, "Comparando…", font_semibold(16.0), p.text);
        ui.ctx().request_repaint();
        return;
    }
    widgets::paint_drop_zone(ui.painter(), c, 1.0, t, 0.0, "Solte dois PDFs para comparar", "O primeiro é o original; o segundo, o revisado");
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
}

fn slot_card(ui: &mut egui::Ui, p: &theme::Palette, s: &mut Slot, side: usize, doc_name: Option<&str>) -> bool {
    let mut pick = false;
    let (tag, tag_bg, tag_fg) = if side == 0 { ("Original", p.surface_highest, p.text) } else { ("Revisado", p.secondary_container, p.on_secondary_container) };
    egui::Frame::new().fill(p.surface_low).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin { left: 14, right: 8, top: 10, bottom: 10 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            widgets::chip(ui, tag, tag_bg, tag_fg);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::button_sized(ui, BtnKind::Text, None, if s.src == Src::None { "Escolher" } else { "Trocar" }, 32.0, true).clicked() {
                    pick = true;
                }
                if s.picked.is_some() && side == 0 && doc_name.is_some() {
                    if widgets::icon_button_sized(ui, icons::X, "Usar o documento aberto", 30.0, None).clicked() {
                        s.picked = None;
                    }
                }
            });
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::FILE_PDF).font(font(22.0)).color(if s.src == Src::None { p.text_muted } else { p.primary }));
            let w = ui.available_width();
            ui.vertical(|ui| {
                ui.set_width(w);
                let (title, sub) = match (&s.src, &s.info) {
                    (Src::None, _) => ("Nenhum PDF".to_string(), if side == 0 { "Abra um documento ou escolha um arquivo" } else { "Escolha a outra versão do documento" }.to_string()),
                    (_, Info::Pages(n)) => {
                        let size = match &s.src {
                            Src::File { path, .. } => std::fs::metadata(path).map(|m| format!(" · {}", core::human_size(m.len()))).unwrap_or_default(),
                            _ => " · como está agora na bandeja".into(),
                        };
                        (s.name(doc_name), format!("{n} página(s){size}"))
                    }
                    (_, Info::NeedsPassword) => (s.name(doc_name), "Protegido por senha".into()),
                    (_, Info::Error(e)) => (s.name(doc_name), e.clone()),
                    (_, Info::Unknown) => (s.name(doc_name), String::new()),
                };
                ui.add(egui::Label::new(RichText::new(title).font(font_semibold(13.5)).color(p.text)).truncate());
                let col = if matches!(s.info, Info::Error(_)) { p.danger } else { p.text_muted };
                ui.add(egui::Label::new(RichText::new(sub).font(font(12.0)).color(col)).truncate());
            });
        });
        if matches!(s.info, Info::NeedsPassword) {
            ui.add_space(4.0);
            let mut go = false;
            ui.horizontal(|ui| {
                let w = ui.available_width() - 120.0;
                let before = s.pw.clone();
                let r = field(ui, p, &mut s.pw, &format!("cmp-pw-{side}"), "Senha para abrir", w, true);
                if s.pw != before {
                    s.pw_error = false;
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    go = true;
                }
                if widgets::button_sized(ui, BtnKind::Tonal, None, "Abrir", 38.0, !s.pw.is_empty()).clicked() {
                    go = true;
                }
            });
            if go && !s.pw.is_empty() {
                if let Src::File { path, .. } = s.src.clone() {
                    match PdfDoc::open(&path, Some(&s.pw)) {
                        Ok(_) => s.picked = Some((path, Some(s.pw.clone()))),
                        Err(_) => s.pw_error = true,
                    }
                }
            }
            if s.pw_error {
                ui.label(RichText::new("Senha incorreta.").font(font(11.5)).color(p.danger));
            }
        }
    });
    pick
}

fn options_ui(ui: &mut egui::Ui, p: &theme::Palette, o: &mut cmp::Options) {
    field_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Precisão da comparação visual").font(font(12.5)).color(p.text_muted));
        widgets::segmented(ui, &mut o.quality, &[(cmp::Quality::Fast, "Rápida"), (cmp::Quality::Normal, "Normal"), (cmp::Quality::High, "Alta")]);
        let q = match o.quality {
            cmp::Quality::Fast => "72 dpi. Bom para documentos grandes; detalhes pequenos podem escapar.",
            cmp::Quality::Normal => "100 dpi. Equilíbrio entre velocidade e detalhe.",
            cmp::Quality::High => "150 dpi e todas as páginas renderizadas, mesmo com o texto idêntico.",
        };
        ui.label(RichText::new(q).font(font(11.5)).color(p.text_muted));
        ui.add_space(6.0);
        ui.label(RichText::new("Sensibilidade a cores e pixels").font(font(12.5)).color(p.text_muted));
        widgets::segmented(ui, &mut o.sensitivity, &[(cmp::Sensitivity::Low, "Baixa"), (cmp::Sensitivity::Normal, "Normal"), (cmp::Sensitivity::High, "Alta")]);
        let s = match o.sensitivity {
            cmp::Sensitivity::Low => "Ignora variações sutis (digitalizações, recompressão).",
            cmp::Sensitivity::Normal => "Recomendado para a maioria dos documentos.",
            cmp::Sensitivity::High => "Aponta até mudanças de cor e pontos muito pequenos.",
        };
        ui.label(RichText::new(s).font(font(11.5)).color(p.text_muted));
        ui.add_space(6.0);
        let row = |ui: &mut egui::Ui, v: &mut bool, t: &str, sub: &str| {
            let mut i = *v as i32;
            if toggle_row(ui, p, &mut i, t, sub) {
                *v = i != 0;
            }
        };
        row(ui, &mut o.text, "Texto", "Palavras inseridas, excluídas, alteradas e movidas");
        ui.add_enabled_ui(o.text, |ui| {
            row(ui, &mut o.format, "Formatação", "Fonte, tamanho, negrito, itálico e cor do texto");
            row(ui, &mut o.ignore_case, "Ignorar maiúsculas", "“Contrato” e “CONTRATO” contam como iguais");
        });
        row(ui, &mut o.visual, "Visual", "Imagens, cores, linhas, tabelas, carimbos e assinaturas");
    });
}

fn note(ui: &mut egui::Ui, p: &theme::Palette) {
    egui::Frame::new().fill(theme::mix(p.layer, p.primary, 0.06)).corner_radius(CornerRadius::same(14)).inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            ui.label(RichText::new(icons::INFO).font(font(16.0)).color(p.primary));
            let w = ui.available_width();
            ui.vertical(|ui| {
                ui.set_width(w);
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "As páginas são alinhadas pelo conteúdo: páginas inseridas, excluídas ou movidas não bagunçam o resto. \
                             Páginas idênticas são reconhecidas sem renderizar, por isso documentos longos são rápidos. \
                             Em PDFs digitalizados (sem texto), só a comparação visual funciona.",
                        )
                        .font(font(11.5))
                        .color(p.text_muted),
                    )
                    .wrap(),
                );
            });
        });
    });
}

/// Parte do painel com o resultado: resumo, filtros, navegação e lista.
fn results_ui(ui: &mut egui::Ui, p: &theme::Palette, s: &mut ComparePanel, action: &mut Option<&'static str>) {
    let d = s.done.as_ref().unwrap();
    let rep = d.report.clone();
    let names = d.names.clone();
    // arquivos
    egui::Frame::new().fill(p.surface_low).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin { left: 12, right: 6, top: 8, bottom: 8 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let w = ui.available_width() - 104.0;
            ui.vertical(|ui| {
                ui.set_width(w);
                for (k, n) in names.iter().enumerate() {
                    let pages = if k == 0 { rep.pages_a } else { rep.pages_b };
                    ui.add(
                        egui::Label::new(RichText::new(format!("{}  {n}  ({pages} pág.)", if k == 0 { "A" } else { "B" })).font(font(12.5)).color(if k == 0 { p.text_muted } else { p.text }))
                            .truncate(),
                    );
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::button_sized(ui, BtnKind::Text, Some(icons::SLIDERS_HORIZONTAL), "Ajustar", 34.0, true).on_hover_text("Trocar arquivos ou opções e comparar de novo").clicked() {
                    *action = Some("new");
                }
            });
        });
    });
    ui.add_space(8.0);
    let total = rep.changes.len();
    if total == 0 {
        egui::Frame::new().fill(theme::mix(p.layer, p.success, 0.12)).corner_radius(CornerRadius::same(20)).inner_margin(egui::Margin::same(16)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::CHECK_CIRCLE).font(font(22.0)).color(p.success));
                ui.label(RichText::new("Nenhuma diferença encontrada").font(font_semibold(16.0)).color(p.text));
            });
            ui.label(
                RichText::new(format!("{} página(s) conferidas em {:.2} s com as opções escolhidas.", rep.pairs.len(), rep.stats.seconds).replace('.', ","))
                    .font(font(12.5))
                    .color(p.text_muted),
            );
        });
        return;
    }
    // resumo
    ui.horizontal(|ui| {
        ui.label(RichText::new(total.to_string()).font(font_semibold(30.0)).color(p.text));
        ui.vertical(|ui| {
            ui.add_space(4.0);
            ui.label(RichText::new(if total == 1 { "diferença" } else { "diferenças" }).font(font_semibold(14.0)).color(p.text));
            let pages_diff = rep.pairs.iter().filter(|x| x.changes > 0).count();
            ui.label(RichText::new(format!("em {pages_diff} página(s) · {:.2} s", rep.stats.seconds).replace('.', ",")).font(font(12.0)).color(p.text_muted));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let busy = s.export.is_some();
            if widgets::icon_button_sized(ui, icons::FILE_EXPORT, "Exportar relatório (HTML com as páginas marcadas)", 38.0, None).clicked() && !busy {
                *action = Some("export");
            }
        });
    });
    if let Some(x) = &s.export {
        let (f, step) = x.prog.lock().unwrap().clone();
        ui.label(RichText::new(step).font(font(12.0)).color(p.text_muted));
        widgets::linear_progress(ui, Some(f));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(80));
    }
    ui.add_space(6.0);
    // filtros por categoria
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for c in Category::ALL {
            let n = rep.count(c);
            if n == 0 {
                continue;
            }
            let i = cat_index(c);
            let on = s.filter[i];
            let col = cat_color(c);
            let text = format!("{} {}  {n}", cat_icon(c), c.label());
            let galley = ui.painter().layout_no_wrap(text.clone(), font(12.5), p.text);
            let (r, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 22.0, 30.0), Sense::click());
            let bg = if on { theme::mix(p.layer, col, 0.20) } else { Color32::TRANSPARENT };
            ui.painter().rect_filled(r, CornerRadius::same(10), bg);
            ui.painter().rect_stroke(r, CornerRadius::same(10), Stroke::new(1.0_f32, if on { col } else { p.outline_soft }), egui::StrokeKind::Inside);
            ui.painter().text(Pos2::new(r.left() + 11.0, r.center().y), Align2::LEFT_CENTER, text, font(12.5), if on { p.text } else { p.text_muted });
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Mostrar/ocultar esta categoria").clicked() {
                // clique com tudo ligado isola a categoria; com ela isolada, religa tudo
                let all_on = s.filter.iter().all(|&f| f);
                let only = s.filter.iter().enumerate().all(|(k, &f)| f == (k == i));
                if all_on {
                    s.filter = [false; 6];
                    s.filter[i] = true;
                } else if only {
                    s.filter = [true; 6];
                } else {
                    s.filter[i] = !s.filter[i];
                }
                if let Some(sel) = s.sel {
                    if !s.filter[cat_index(rep.changes[sel].kind.category())] {
                        s.sel = None;
                    }
                }
            }
        }
    });
    ui.add_space(6.0);
    let vis = s.visible();
    // navegação
    ui.horizontal(|ui| {
        let pos = s.sel.and_then(|x| vis.iter().position(|&v| v == x));
        if widgets::icon_button_sized(ui, icons::ARROW_UP, "Diferença anterior (Shift+F3)", 34.0, None).clicked() {
            s.step(-1);
        }
        if widgets::icon_button_sized(ui, icons::ARROW_DOWN, "Próxima diferença (F3)", 34.0, None).clicked() {
            s.step(1);
        }
        let t = match pos {
            Some(k) => format!("{} de {}", k + 1, vis.len()),
            None => format!("{} visíveis", vis.len()),
        };
        ui.label(RichText::new(t).font(font(13.0)).color(p.text));
    });
    ui.add_space(4.0);
    // lista
    let spacing = 4.0;
    ui.spacing_mut().item_spacing.y = spacing;
    let mut sa = egui::ScrollArea::vertical().id_salt("cmp-list").auto_shrink([false, false]);
    if s.scroll_list {
        s.scroll_list = false;
        if let Some(k) = s.sel.and_then(|x| vis.iter().position(|&v| v == x)) {
            let h = ui.available_height();
            sa = sa.vertical_scroll_offset((k as f32 * (LIST_ROW_H + spacing) - h / 2.0 + LIST_ROW_H).max(0.0));
        }
    }
    let mut pick = None;
    sa.show_rows(ui, LIST_ROW_H, vis.len(), |ui, range| {
        ui.set_width(ui.available_width() - 10.0);
        for k in range {
            let ci = vis[k];
            let c = &rep.changes[ci];
            let w = ui.available_width();
            let (r, resp) = ui.allocate_exact_size(Vec2::new(w, LIST_ROW_H), Sense::click());
            let is_sel = s.sel == Some(ci);
            let hov = resp.hovered();
            let col = kind_color(c.kind);
            let painter = ui.painter_at(r);
            if is_sel {
                painter.rect_filled(r, CornerRadius::same(14), p.secondary_container);
            } else if hov {
                painter.rect_filled(r, CornerRadius::same(14), theme::state_layer(p.text, 0.06));
            }
            let dot = Rect::from_center_size(Pos2::new(r.left() + 22.0, r.center().y), Vec2::splat(30.0));
            painter.rect_filled(dot, CornerRadius::same(10), theme::mix(p.layer, col, 0.22));
            painter.text(dot.center(), Align2::CENTER_CENTER, cat_icon(c.kind.category()), font(16.0), col);
            let tx = r.left() + 46.0;
            let maxw = r.right() - tx - 8.0;
            let fg = if is_sel { p.on_secondary_container } else { p.text };
            let title = painter.layout(format!("{}  ·  {}", c.kind.label(), pages_label(c)), font_semibold(12.5), fg, maxw);
            painter.galley(Pos2::new(tx, r.top() + 9.0), title, fg);
            let job = egui::text::LayoutJob {
                wrap: egui::text::TextWrapping { max_width: maxw, max_rows: 1, break_anywhere: true, overflow_character: Some('…') },
                ..egui::text::LayoutJob::single_section(excerpt(c), egui::TextFormat::simple(font(12.0), p.text_muted))
            };
            let g = ui.fonts_mut(|f| f.layout_job(job));
            painter.galley(Pos2::new(tx, r.top() + 30.0), g, p.text_muted);
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                pick = Some(ci);
            }
        }
    });
    if let Some(ci) = pick {
        s.sel = Some(ci);
        s.scroll_view = true;
    }
}

// --------------------------------------------------------- relatório HTML

struct ExportData {
    report: Arc<cmp::Report>,
    docs: [Arc<PdfDoc>; 2],
    names: [String; 2],
    filter: [bool; 6],
    opts: cmp::Options,
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for ch in data.chunks(3) {
        let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if ch.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if ch.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn page_jpeg(doc: &PdfDoc, page: usize) -> Result<String, String> {
    let img = doc.render(page, 760, 3000)?;
    let tmp = core::temp_dir().join(format!("cmp-rel-{}-{}.jpg", std::process::id(), crate::doc::next_id()));
    img.save(&tmp, core::ImageFormat::Jpeg, 80)?;
    let bytes = std::fs::read(&tmp).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&tmp);
    Ok(b64(&bytes?))
}

fn export_html(x: &ExportData, dest: &Path, prog: &Mutex<(f32, String)>) -> Result<(), String> {
    let rep = &x.report;
    let vis: Vec<usize> = (0..rep.changes.len()).filter(|&i| x.filter[cat_index(rep.changes[i].kind.category())]).collect();
    let num: HashMap<usize, usize> = vis.iter().enumerate().map(|(k, &ci)| (ci, k + 1)).collect();
    let mut by_pair: HashMap<usize, Vec<usize>> = HashMap::new();
    for &ci in &vis {
        by_pair.entry(rep.changes[ci].pair).or_default().push(ci);
    }
    let pairs: Vec<usize> = (0..rep.pairs.len()).filter(|i| by_pair.contains_key(i)).collect();
    let mut h = String::new();
    let now = {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let days = (t / 86400) as i64;
        // data civil (UTC) a partir de dias desde 1970
        let z = days + 719468;
        let era = z.div_euclid(146097);
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let dd = doy - (153 * mp + 2) / 5 + 1;
        let mm = if mp < 10 { mp + 3 } else { mp - 9 };
        let yy = yoe + era * 400 + if mm <= 2 { 1 } else { 0 };
        format!("{dd:02}/{mm:02}/{yy}")
    };
    h.push_str("<!doctype html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">");
    h.push_str(&format!("<title>Comparação — {} × {}</title>", esc(&x.names[0]), esc(&x.names[1])));
    h.push_str(
        "<style>
:root{--bg:#f6f7f9;--fg:#1d2127;--mut:#5f6773;--card:#fff;--line:#e2e5ea}
@media (prefers-color-scheme:dark){:root{--bg:#15171b;--fg:#e8eaee;--mut:#9aa3ae;--card:#1e2126;--line:#30343b}}
body{margin:0;background:var(--bg);color:var(--fg);font:14px/1.45 system-ui,'Segoe UI',Roboto,sans-serif}
main{max-width:1500px;margin:0 auto;padding:24px 16px 64px}
h1{font-size:22px;margin:0 0 4px}h2{font-size:16px;margin:28px 0 10px}
.mut{color:var(--mut)}.files{display:grid;grid-template-columns:1fr 1fr;gap:12px;margin:14px 0}
.card{background:var(--card);border:1px solid var(--line);border-radius:14px;padding:12px 14px}
.tag{display:inline-block;font-size:11px;font-weight:600;padding:2px 8px;border-radius:10px;background:var(--line);margin-right:6px}
.chips span{display:inline-block;margin:0 6px 6px 0;padding:4px 10px;border-radius:10px;border:1px solid var(--line);background:var(--card)}
table{border-collapse:collapse;width:100%;background:var(--card);border:1px solid var(--line);border-radius:14px;overflow:hidden}
td,th{padding:7px 10px;border-bottom:1px solid var(--line);text-align:left;vertical-align:top}th{font-size:12px;color:var(--mut)}
.n{font-weight:700;white-space:nowrap}.k{white-space:nowrap}.dot{display:inline-block;width:10px;height:10px;border-radius:3px;margin-right:6px}
.pair{margin:26px 0}.pair h3{font-size:14px;margin:0 0 8px}.cols{display:grid;grid-template-columns:1fr 1fr;gap:16px}
.page{position:relative;background:#fff;box-shadow:0 1px 4px rgba(0,0,0,.18);line-height:0}.page img{width:100%;height:auto}
.box{position:absolute;border:2px solid;border-radius:2px;box-sizing:border-box}
.box b{position:absolute;bottom:100%;left:-2px;margin-bottom:1px;min-width:14px;height:14px;border-radius:7px;color:#fff;font:600 9px/14px system-ui,sans-serif;text-align:center;padding:0 2px;opacity:.92}
.empty{border:2px dashed var(--line);border-radius:6px;display:flex;align-items:center;justify-content:center;min-height:200px;line-height:1.4}
@media (max-width:700px){.cols,.files{grid-template-columns:1fr}}
@media print{body{background:#fff}.pair{break-inside:avoid}}
</style></head><body><main>",
    );
    h.push_str("<h1>Relatório de comparação</h1>");
    let q = match x.opts.quality {
        cmp::Quality::Fast => "rápida",
        cmp::Quality::Normal => "normal",
        cmp::Quality::High => "alta",
    };
    h.push_str(&format!(
        "<div class=\"mut\">Gerado pelo FiPDF em {now} · precisão {q} · {} diferença(s) · {} s</div>",
        vis.len(),
        format!("{:.2}", rep.stats.seconds).replace('.', ",")
    ));
    h.push_str("<div class=\"files\">");
    for (k, n) in x.names.iter().enumerate() {
        let pages = if k == 0 { rep.pages_a } else { rep.pages_b };
        h.push_str(&format!("<div class=\"card\"><span class=\"tag\">{}</span><b>{}</b><div class=\"mut\">{pages} página(s)</div></div>", if k == 0 { "Original" } else { "Revisado" }, esc(n)));
    }
    h.push_str("</div><div class=\"chips\">");
    for c in Category::ALL {
        let n = vis.iter().filter(|&&i| rep.changes[i].kind.category() == c).count();
        if n > 0 {
            h.push_str(&format!("<span><i class=\"dot\" style=\"background:{}\"></i>{} · {n}</span>", hex(cat_color(c)), c.label()));
        }
    }
    h.push_str("</div>");
    if vis.is_empty() {
        h.push_str("<p>Nenhuma diferença encontrada.</p>");
    } else {
        h.push_str("<h2>Lista de diferenças</h2><table><tr><th>#</th><th>Tipo</th><th>Página</th><th>Descrição</th></tr>");
        for (k, &ci) in vis.iter().enumerate() {
            let c = &rep.changes[ci];
            let mut desc = esc(&excerpt(c));
            if !c.detail.is_empty() && !excerpt(c).contains(&c.detail) {
                desc.push_str(&format!("<br><span class=\"mut\">{}</span>", esc(&clip(&c.detail, 240))));
            }
            h.push_str(&format!(
                "<tr><td class=\"n\"><a href=\"#p{}\">{}</a></td><td class=\"k\"><i class=\"dot\" style=\"background:{}\"></i>{}</td><td class=\"k\">{}</td><td>{desc}</td></tr>",
                c.pair,
                k + 1,
                hex(kind_color(c.kind)),
                c.kind.label(),
                esc(&pages_label(c))
            ));
        }
        h.push_str("</table><h2>Páginas com diferenças</h2>");
    }
    for (k, &pi) in pairs.iter().enumerate() {
        *prog.lock().unwrap() = (k as f32 / pairs.len().max(1) as f32, format!("Exportando página {} de {}…", k + 1, pairs.len()));
        let pr = &rep.pairs[pi];
        let lab = match (pr.a, pr.b) {
            (Some(a), Some(b)) if a == b => format!("Página {}", a + 1),
            (Some(a), Some(b)) => format!("Página {} (original) ↔ {} (revisado)", a + 1, b + 1),
            (Some(a), None) => format!("Página {} — só no original", a + 1),
            (None, Some(b)) => format!("Página {} — só no revisado", b + 1),
            (None, None) => String::new(),
        };
        h.push_str(&format!("<section class=\"pair\" id=\"p{pi}\"><h3>{}</h3><div class=\"cols\">", esc(&lab)));
        for (side, pg) in [(0usize, pr.a), (1usize, pr.b)] {
            let Some(pg) = pg else {
                h.push_str(&format!("<div class=\"empty mut\">{}</div>", if side == 0 { "Página inserida (não existe no original)" } else { "Página excluída (não existe no revisado)" }));
                continue;
            };
            let img = page_jpeg(&x.docs[side], pg)?;
            h.push_str(&format!("<div class=\"page\"><img alt=\"\" src=\"data:image/jpeg;base64,{img}\">"));
            for &ci in by_pair.get(&pi).map(|v| v.as_slice()).unwrap_or(&[]) {
                let c = &rep.changes[ci];
                let col = hex(kind_color(c.kind));
                let rects = if side == 0 { &c.rects_a } else { &c.rects_b };
                for (j, r) in rects.iter().enumerate() {
                    let label = if j == 0 { format!("<b style=\"background:{col}\">{}</b>", num[&ci]) } else { String::new() };
                    h.push_str(&format!(
                        "<div class=\"box\" title=\"{}\" style=\"left:{:.3}%;top:{:.3}%;width:{:.3}%;height:{:.3}%;border-color:{col};background:{col}22\">{label}</div>",
                        esc(c.kind.label()),
                        r[0] * 100.0,
                        r[1] * 100.0,
                        (r[2] - r[0]) * 100.0,
                        (r[3] - r[1]) * 100.0
                    ));
                }
            }
            h.push_str("</div>");
        }
        h.push_str("</div></section>");
    }
    h.push_str("<p class=\"mut\" style=\"margin-top:40px\">Destaques: <i class=\"dot\" style=\"background:#2e9e4f\"></i>inserido <i class=\"dot\" style=\"background:#d93a3a\"></i>excluído <i class=\"dot\" style=\"background:#e09a10\"></i>alterado <i class=\"dot\" style=\"background:#5c6bd6\"></i>movido <i class=\"dot\" style=\"background:#a24cd0\"></i>formatação <i class=\"dot\" style=\"background:#1e88e5\"></i>imagem <i class=\"dot\" style=\"background:#f06a1c\"></i>cor <i class=\"dot\" style=\"background:#00978c\"></i>gráfico</p>");
    h.push_str("</main></body></html>");
    *prog.lock().unwrap() = (1.0, "Gravando…".into());
    std::fs::write(dest, h).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(b64(b""), "");
        assert_eq!(b64(b"f"), "Zg==");
        assert_eq!(b64(b"fo"), "Zm8=");
        assert_eq!(b64(b"foo"), "Zm9v");
        assert_eq!(b64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn excerpt_and_pages() {
        let c = cmp::Change {
            kind: Kind::Replaced,
            page_a: Some(1),
            page_b: Some(2),
            rects_a: vec![],
            rects_b: vec![],
            text_a: "R$ 1.250.000".into(),
            text_b: "R$  1.320.000".into(),
            detail: String::new(),
            pair: 0,
        };
        assert_eq!(excerpt(&c), "“R$ 1.250.000” → “R$ 1.320.000”");
        assert_eq!(pages_label(&c), "pág. 2 → 3");
    }

    /// Gera o relatório de dois PDFs reais (só roda com FILUME_CMP_A/B/OUT definidos).
    #[test]
    fn export_report_from_env() {
        let (Ok(a), Ok(b), Ok(out)) = (std::env::var("FILUME_CMP_A"), std::env::var("FILUME_CMP_B"), std::env::var("FILUME_CMP_OUT")) else { return };
        core::pdf_init().unwrap();
        let opts = cmp::Options::default();
        let rep = cmp::run(cmp::Input { path: Path::new(&a), password: None }, cmp::Input { path: Path::new(&b), password: None }, &opts, &mut |_, _| true).unwrap();
        let open = |p: &str| Arc::new(PdfDoc::open(Path::new(p), None).map_err(|e| e.message).unwrap());
        let x = ExportData { report: Arc::new(rep), docs: [open(&a), open(&b)], names: ["a.pdf".into(), "b.pdf".into()], filter: [true; 6], opts };
        export_html(&x, Path::new(&out), &Mutex::new((0.0, String::new()))).unwrap();
        assert!(std::fs::metadata(&out).unwrap().len() > 1000);
    }
}
