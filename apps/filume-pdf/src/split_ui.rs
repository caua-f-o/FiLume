//! Ferramenta "Dividir PDF" do FiPDF: painel à direita com as mesmas opções do
//! PDFsam Basic (Dividir, Dividir por marcadores e Dividir por tamanho), nomes
//! dos arquivos com variáveis e opções de saída. A divisão é feita no núcleo C++
//! (qpdf), copiando as páginas sem rasterizar.

use crate::compress_ui::{option_card, original_of, panel_frame, panel_header, toggle_row};
use crate::jobs::{self, Job, Output};
use crate::PdfApp;
use egui::{Align, Align2, CornerRadius, Layout, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::{self as core, split, PdfDoc};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

pub const PANEL_W: f32 = 384.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ModeSel {
    After,
    EveryN,
    Predefined,
    Bookmarks,
    Size,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Predef {
    All,
    Even,
    Odd,
}

/// PDF a dividir.
struct SrcFile {
    path: PathBuf,
    password: Option<String>,
    /// Nome mostrado (e usado em [BASENAME]).
    name: String,
    pages: usize,
    size: u64,
    /// Pasta temporária a apagar (documento editado montado em PDF).
    temp_dir: Option<PathBuf>,
    /// Pasta do arquivo original (sugestão de destino).
    folder: Option<PathBuf>,
}

enum SrcState {
    Empty,
    Preparing(String),
    Ready(SrcFile),
    Locked { path: PathBuf, name: String, pw_input: String, error: Option<String> },
    Failed(String),
}

enum Msg {
    Source(u64, Result<SrcFile, (bool, String)>),
    Levels(u64, Result<Vec<i32>, String>),
    Plan(u64, Result<Vec<split::Part>, String>),
}

pub struct SplitDone {
    dir: PathBuf,
    stats: split::Stats,
    parts: Vec<split::Part>,
}

pub struct SplitPanel {
    src: SrcState,
    /// Arquivo sendo aberto (para pedir a senha, se precisar).
    opening: Option<(PathBuf, String)>,
    gen: u64,
    levels: Option<Result<Vec<i32>, String>>,
    mode: ModeSel,
    after: String,
    every: String,
    predef: Predef,
    level: i32,
    regex: String,
    size: String,
    size_mb: bool,
    prefix: String,
    out_dir: Option<PathBuf>,
    overwrite: i32,
    discard: i32,
    keep_forms: i32,
    compression: split::Compression,
    version: i32,
    advanced: bool,
    plan_sig: u64,
    plan: Option<Result<Vec<split::Part>, String>>,
    plan_pending: bool,
    job: Option<Job>,
    result: Option<Result<SplitDone, String>>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Drop for SplitPanel {
    fn drop(&mut self) {
        self.drop_source();
    }
}

fn setting(key: &str, default: &str) -> String {
    core::settings::get(key).unwrap_or_else(|| default.to_string())
}

fn flag(key: &str, default: bool) -> i32 {
    core::settings::get_bool(key, default) as i32
}

/// Variáveis aceitas no nome (as mesmas do PDFsam).
const VARS: [(&str, &str, &str, bool); 7] = [
    ("Página inicial", "[CURRENTPAGE]", "Número da primeira página da parte (use [CURRENTPAGE###] para 001)", false),
    ("Nº do arquivo", "[FILENUMBER]", "1, 2, 3… (use [FILENUMBER###] para 001)", false),
    ("Total", "[TOTAL_FILESNUMBER]", "Quantidade de arquivos gerados", false),
    ("Nome original", "[BASENAME]", "Nome do PDF de origem, sem extensão", false),
    ("Marcador", "[BOOKMARK_NAME]", "Título do marcador onde a parte começa", true),
    ("Marcador simples", "[BOOKMARK_NAME_STRICT]", "Título do marcador só com letras, números, espaço e _", true),
    ("Data e hora", "[TIMESTAMP]", "Momento da divisão (AAAAMMDD_HHMMSScc)", false),
];

impl SplitPanel {
    pub fn new() -> SplitPanel {
        let (tx, rx) = channel();
        let mode = match setting("pdf.split.mode", "after").as_str() {
            "every" => ModeSel::EveryN,
            "predef" => ModeSel::Predefined,
            "bookmarks" => ModeSel::Bookmarks,
            "size" => ModeSel::Size,
            _ => ModeSel::After,
        };
        let predef = match setting("pdf.split.predef", "all").as_str() {
            "even" => Predef::Even,
            "odd" => Predef::Odd,
            _ => Predef::All,
        };
        let compression = match setting("pdf.split.compression", "compress").as_str() {
            "neutral" => split::Compression::Neutral,
            "uncompress" => split::Compression::Uncompress,
            _ => split::Compression::Compress,
        };
        SplitPanel {
            src: SrcState::Empty,
            opening: None,
            gen: 0,
            levels: None,
            mode,
            after: String::new(),
            every: setting("pdf.split.every", "1"),
            predef,
            level: setting("pdf.split.level", "1").parse().unwrap_or(1),
            regex: String::new(),
            size: setting("pdf.split.size", "10"),
            size_mb: setting("pdf.split.unit", "mb") != "kb",
            prefix: setting("pdf.split.prefix", ""),
            out_dir: core::settings::get("pdf.split.dir").map(PathBuf::from).filter(|d| d.is_dir()),
            overwrite: flag("pdf.split.overwrite", false),
            discard: flag("pdf.split.discard_bookmarks", false),
            keep_forms: flag("pdf.split.keep_forms", true),
            compression,
            version: setting("pdf.split.version", "0").parse().unwrap_or(0),
            advanced: false,
            plan_sig: 0,
            plan: None,
            plan_pending: false,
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
        let mode = match self.mode {
            ModeSel::After => "after",
            ModeSel::EveryN => "every",
            ModeSel::Predefined => "predef",
            ModeSel::Bookmarks => "bookmarks",
            ModeSel::Size => "size",
        };
        let predef = match self.predef {
            Predef::All => "all",
            Predef::Even => "even",
            Predef::Odd => "odd",
        };
        let comp = match self.compression {
            split::Compression::Compress => "compress",
            split::Compression::Neutral => "neutral",
            split::Compression::Uncompress => "uncompress",
        };
        let _ = core::settings::set("pdf.split.mode", mode);
        let _ = core::settings::set("pdf.split.predef", predef);
        let _ = core::settings::set("pdf.split.every", &self.every);
        let _ = core::settings::set("pdf.split.level", &self.level.to_string());
        let _ = core::settings::set("pdf.split.size", &self.size);
        let _ = core::settings::set("pdf.split.unit", if self.size_mb { "mb" } else { "kb" });
        let _ = core::settings::set("pdf.split.prefix", &self.prefix);
        let _ = core::settings::set("pdf.split.compression", comp);
        let _ = core::settings::set("pdf.split.version", &self.version.to_string());
        let _ = core::settings::set_bool("pdf.split.overwrite", self.overwrite != 0);
        let _ = core::settings::set_bool("pdf.split.discard_bookmarks", self.discard != 0);
        let _ = core::settings::set_bool("pdf.split.keep_forms", self.keep_forms != 0);
        if let Some(d) = &self.out_dir {
            let _ = core::settings::set("pdf.split.dir", &d.display().to_string());
        }
    }

    fn drop_source(&mut self) {
        if let SrcState::Ready(s) = &self.src {
            if let Some(d) = &s.temp_dir {
                let _ = std::fs::remove_dir_all(d);
            }
        }
        self.src = SrcState::Empty;
    }

    fn ready(&self) -> Option<&SrcFile> {
        match &self.src {
            SrcState::Ready(s) => Some(s),
            _ => None,
        }
    }

    /// Abre um PDF do disco como origem.
    fn set_file(&mut self, ctx: &egui::Context, path: PathBuf, password: Option<String>) {
        self.drop_source();
        self.gen += 1;
        self.levels = None;
        self.plan = None;
        self.plan_sig = 0;
        self.result = None;
        let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        self.src = SrcState::Preparing(format!("Lendo {name}…"));
        self.opening = Some((path.clone(), name.clone()));
        let (tx, gen, ctx) = (self.tx.clone(), self.gen, ctx.clone());
        std::thread::spawn(move || {
            let r = match PdfDoc::open(&path, password.as_deref()) {
                Ok(d) => {
                    let n = d.page_count();
                    drop(d);
                    if n == 0 {
                        Err((false, "O PDF não tem páginas".to_string()))
                    } else {
                        Ok(SrcFile {
                            size: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
                            folder: path.parent().map(Path::to_path_buf),
                            path: path.clone(),
                            password: password.clone(),
                            name,
                            pages: n,
                            temp_dir: None,
                        })
                    }
                }
                Err(e) if e.needs_password => Err((true, if password.is_some() { "Senha incorreta".into() } else { String::new() })),
                Err(e) => Err((false, e.message)),
            };
            let ok = r.is_ok();
            let _ = tx.send(Msg::Source(gen, r));
            if ok {
                let _ = tx.send(Msg::Levels(gen, split::bookmark_levels(&path, password.as_deref())));
            }
            ctx.request_repaint();
        });
    }

    /// Documento da bandeja com alterações: monta um PDF temporário com o mesmo nome.
    fn set_edited(&mut self, ctx: &egui::Context, pages: Vec<crate::doc::Page>, name: String) {
        self.drop_source();
        self.gen += 1;
        self.levels = None;
        self.plan = None;
        self.result = None;
        self.src = SrcState::Preparing("Montando o documento atual…".into());
        let (tx, gen, ctx) = (self.tx.clone(), self.gen, ctx.clone());
        std::thread::spawn(move || {
            let tmp = jobs::temp_pdf("dividir");
            let dir = tmp.with_extension("d");
            let r = std::fs::create_dir_all(&dir).map_err(|e| e.to_string()).and_then(|_| {
                let file = dir.join(&name);
                jobs::write_pdf_progress(&pages, &file, 95, &|_, _| {})?;
                Ok(SrcFile {
                    size: std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0),
                    path: file,
                    password: None,
                    name: name.clone(),
                    pages: pages.len(),
                    temp_dir: Some(dir.clone()),
                    folder: None,
                })
            });
            if r.is_err() {
                let _ = std::fs::remove_dir_all(&dir);
            }
            let _ = tx.send(Msg::Source(gen, r.map_err(|e| (false, e))));
            let _ = tx.send(Msg::Levels(gen, Ok(Vec::new())));
            ctx.request_repaint();
        });
    }

    fn receive(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Source(g, r) if g == self.gen => {
                    self.src = match r {
                        Ok(s) => SrcState::Ready(s),
                        Err((true, e)) => {
                            let (path, name) = self.opening.clone().unwrap_or_default();
                            SrcState::Locked { path, name, pw_input: String::new(), error: (!e.is_empty()).then_some(e) }
                        }
                        Err((false, e)) => SrcState::Failed(e),
                    };
                }
                Msg::Levels(g, r) if g == self.gen => {
                    if let Ok(v) = &r {
                        if !v.is_empty() && (self.level < 1 || self.level as usize > v.len() || v[self.level as usize - 1] == 0) {
                            self.level = v.iter().position(|&c| c > 0).map_or(1, |i| i as i32 + 1);
                        }
                    }
                    self.levels = Some(r);
                }
                Msg::Plan(sig, r) if sig == self.plan_sig => {
                    self.plan = Some(r);
                    self.plan_pending = false;
                }
                _ => {}
            }
        }
    }

    /// Lê as opções da tela (com mensagens de erro iguais às do PDFsam, em pt-BR).
    fn mode(&self) -> Result<split::Mode, String> {
        Ok(match self.mode {
            ModeSel::After => split::Mode::After(split::parse_pages(&self.after).map_err(|e| {
                if self.after.trim().is_empty() {
                    "Informe as páginas após as quais dividir (ex.: 3, 8, 12)".to_string()
                } else {
                    e
                }
            })?),
            ModeSel::EveryN => match self.every.trim().parse::<i32>() {
                Ok(n) if n > 0 => split::Mode::EveryN(n),
                _ => return Err("Informe um número de páginas maior que zero".into()),
            },
            ModeSel::Predefined => match self.predef {
                Predef::All => split::Mode::EveryPage,
                Predef::Even => split::Mode::Even,
                Predef::Odd => split::Mode::Odd,
            },
            ModeSel::Bookmarks => {
                if let Err(e) = regex_check(&self.regex) {
                    return Err(e);
                }
                split::Mode::Bookmarks { level: self.level, regex: self.regex.trim().to_string() }
            }
            ModeSel::Size => {
                let v: f64 = self.size.trim().replace(',', ".").parse().map_err(|_| "O tamanho deve ser um número".to_string())?;
                let unit = if self.size_mb { 1024.0 * 1024.0 } else { 1024.0 };
                let b = (v * unit).round() as i64;
                if b < 1 {
                    return Err("Informe um tamanho maior que zero".into());
                }
                split::Mode::Size(b)
            }
        })
    }

    fn options(&self) -> Result<split::Options, String> {
        Ok(split::Options {
            mode: self.mode()?,
            name_pattern: self.prefix.clone(),
            compression: self.compression,
            pdf_version: self.version,
            discard_bookmarks: self.discard != 0,
            keep_forms: self.keep_forms != 0,
            overwrite: self.overwrite != 0,
        })
    }

    fn signature(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.gen.hash(&mut h);
        (self.mode as u8, &self.after, &self.every, self.predef as u8, self.level, &self.regex, &self.prefix).hash(&mut h);
        h.finish()
    }

    /// Pré-visualiza as partes (exceto no modo por tamanho, que depende de gravar).
    fn refresh_plan(&mut self, ctx: &egui::Context) {
        let sig = self.signature();
        if sig == self.plan_sig {
            return;
        }
        self.plan_sig = sig;
        self.plan = None;
        self.plan_pending = false;
        if self.mode == ModeSel::Size {
            return;
        }
        let Some(src) = self.ready() else { return };
        let o = match self.options() {
            Ok(o) => o,
            Err(e) => {
                self.plan = Some(Err(e));
                return;
            }
        };
        let (path, pw) = (src.path.clone(), src.password.clone());
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        self.plan_pending = true;
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Plan(sig, split::plan(&path, pw.as_deref(), &o)));
            ctx.request_repaint();
        });
    }
}

fn regex_check(r: &str) -> Result<(), String> {
    // validação simples de parênteses/colchetes; o núcleo valida o restante
    let mut depth = 0i32;
    let mut esc = false;
    let mut class = false;
    for c in r.chars() {
        if esc {
            esc = false;
            continue;
        }
        match c {
            '\\' => esc = true,
            '[' if !class => class = true,
            ']' if class => class = false,
            '(' if !class => depth += 1,
            ')' if !class => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            break;
        }
    }
    if depth != 0 || class {
        return Err("Expressão regular incompleta (verifique parênteses e colchetes)".into());
    }
    Ok(())
}

fn run(path: PathBuf, password: Option<String>, dir: PathBuf, o: split::Options, prog: &jobs::Progress) -> Result<Output, String> {
    std::fs::create_dir_all(&dir).map_err(|e| format!("Não foi possível usar a pasta de destino: {e}"))?;
    let (stats, parts) = split::pdf(&path, password.as_deref(), &dir, &o, |f, st| {
        let step = match st {
            split::Stage::Opening => "Abrindo o PDF…".to_string(),
            split::Stage::Planning => "Calculando as partes…".to_string(),
            split::Stage::Part { part, parts } if parts > 0 => format!("Gravando parte {part} de {parts}"),
            split::Stage::Part { part, .. } => format!("Gravando parte {part}"),
            split::Stage::Moving => "Finalizando…".to_string(),
            split::Stage::Done => "Concluído".to_string(),
        };
        prog.set(Some(f), step)
    })?;
    Ok(Output::Split { dir, stats, parts })
}

enum Act {
    Close,
    Pick,
    Unlock,
    ChooseDir,
    Run,
    OpenDir,
    Preview(PathBuf),
}

impl PdfApp {
    pub(crate) fn toggle_split(&mut self, ctx: &egui::Context) {
        if self.split.is_some() {
            if self.split.as_ref().is_some_and(|s| s.busy()) {
                self.toasts.info("A divisão continua em andamento.");
                return;
            }
            self.split = None;
            return;
        }
        if self.compress.as_ref().is_some_and(|c| c.busy()) || self.merge.as_ref().is_some_and(|m| m.busy()) || self.protect.as_ref().is_some_and(|m| m.busy()) || self.redact.as_ref().is_some_and(|m| m.busy()) {
            self.toasts.info("Aguarde a ferramenta aberta terminar.");
            return;
        }
        if !self.close_compare() {
            return;
        }
        self.compress = None;
        self.merge = None;
        self.protect = None;
        self.redact = None;
        self.extract = None;
        let mut s = SplitPanel::new();
        // começa pelo documento aberto: o arquivo original se não foi alterado,
        // senão as páginas atuais montadas num PDF
        if let Some((path, pw)) = original_of(&self.ws.pages) {
            s.set_file(ctx, path, pw);
        } else if !self.ws.is_empty() {
            let name = format!("{}.pdf", self.doc_name.clone().unwrap_or_else(|| "documento".into()));
            s.set_edited(ctx, self.ws.pages.clone(), name);
        }
        self.split = Some(s);
    }

    /// PDF solto na janela com o painel aberto vira a origem.
    pub(crate) fn split_drop(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let Some(s) = &mut self.split else { return };
        if s.busy() {
            return;
        }
        let pdf = paths.into_iter().find(|p| core::detect(p).map(|i| i.kind == core::Kind::Pdf).unwrap_or(false));
        match pdf {
            Some(p) => s.set_file(ctx, p, None),
            None => self.toasts.error("Solte um arquivo PDF para dividir."),
        }
    }

    fn start_split(&mut self, ctx: &egui::Context) {
        let default_dir = self.split_default_dir();
        let Some(s) = &mut self.split else { return };
        if s.job.is_some() {
            return;
        }
        let Some(src) = s.ready() else { return };
        let o = match s.options() {
            Ok(o) => o,
            Err(e) => {
                self.toasts.error(e);
                return;
            }
        };
        let dir = s.out_dir.clone().or(default_dir).unwrap_or_else(|| PathBuf::from("."));
        let (path, pw) = (src.path.clone(), src.password.clone());
        s.save_settings();
        s.result = None;
        s.job = Some(Job::spawn_progress(ctx, "Dividindo", move |prog| run(path, pw, dir, o, prog)));
    }

    fn poll_split(&mut self) {
        let Some(s) = &mut self.split else { return };
        let Some(job) = &s.job else { return };
        let Some(r) = job.poll() else { return };
        s.job = None;
        s.result = Some(match r {
            Ok(Output::Split { dir, stats, parts }) => Ok(SplitDone { dir, stats, parts }),
            Ok(_) => Err("Resposta inesperada".into()),
            Err(e) => Err(e),
        });
    }

    /// Pasta sugerida: a do PDF de origem, senão a última usada.
    fn split_default_dir(&self) -> Option<PathBuf> {
        let s = self.split.as_ref()?;
        s.ready().and_then(|f| f.folder.clone()).filter(|d| d.is_dir()).or_else(|| self.last_dir.clone())
    }

    pub(crate) fn split_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_split();
        let default_dir = self.split_default_dir();
        let p = theme::palette(&ctx);
        let Some(s) = self.split.as_mut() else { return };
        s.receive();
        s.refresh_plan(&ctx);
        let busy = s.job.is_some();
        let mut act: Option<Act> = None;

        panel_frame(&p).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if panel_header(ui, &p, icons::SCISSORS, "Dividir PDF", "Separe um PDF em vários arquivos") {
                act = Some(Act::Close);
            }
            ui.add_space(10.0);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                ui.spacing_mut().item_spacing.y = 6.0;

                // ---------------------------------------------------- origem
                widgets::section_label(ui, "PDF de origem");
                ui.add_enabled_ui(!busy, |ui| {
                    if let Some(a) = source_card(ui, &p, &mut s.src) {
                        act = Some(a);
                    }
                });
                let src_pages = s.ready().map(|f| f.pages);
                let edited = s.ready().is_some_and(|f| f.temp_dir.is_some());

                // ---------------------------------------------------- modo
                ui.add_space(10.0);
                widgets::section_label(ui, "Como dividir");
                ui.add_space(2.0);
                let levels = s.levels.as_ref().and_then(|r| r.as_ref().ok()).cloned().unwrap_or_default();
                let has_marks = levels.iter().any(|&c| c > 0);
                ui.add_enabled_ui(!busy, |ui| {
                    let modes: [(ModeSel, &str, &str, &str); 5] = [
                        (ModeSel::After, icons::SEPARATOR_HORIZONTAL, "Após páginas específicas", "Corta depois de cada página informada"),
                        (ModeSel::EveryN, icons::STACK, "A cada N páginas", "Arquivos com o mesmo número de páginas"),
                        (ModeSel::Predefined, icons::FILES, "Página a página, pares ou ímpares", "Um arquivo por página, ou corte após as pares/ímpares"),
                        (ModeSel::Bookmarks, icons::BOOKMARKS, "Por marcadores", "Um arquivo por capítulo, no nível escolhido do índice"),
                        (ModeSel::Size, icons::WEIGHT, "Por tamanho", "Arquivos que não passam do tamanho informado"),
                    ];
                    for (m, icon, name, desc) in modes {
                        let badge = if m == ModeSel::Bookmarks && s.levels.is_some() && !has_marks { Some("Sem marcadores") } else { None };
                        if option_card(ui, &p, icon, name, desc, s.mode == m, badge).clicked() {
                            s.mode = m;
                        }
                        if s.mode == m {
                            mode_controls(ui, &p, s, &levels, edited, src_pages);
                        }
                    }
                });

                // ---------------------------------------------------- prévia
                if s.ready().is_some() {
                    ui.add_space(4.0);
                    preview(ui, &p, s);
                }

                // ---------------------------------------------------- nomes
                ui.add_space(10.0);
                widgets::section_label(ui, "Nomes dos arquivos");
                ui.add_enabled_ui(!busy, |ui| names_card(ui, &p, s));

                // ---------------------------------------------------- saída
                ui.add_space(10.0);
                widgets::section_label(ui, "Saída");
                ui.add_enabled_ui(!busy, |ui| {
                    if output_card(ui, &p, s, default_dir.as_deref()) {
                        act = Some(Act::ChooseDir);
                    }
                });

                // ---------------------------------------------------- executar
                ui.add_space(12.0);
                if let Some(job) = &s.job {
                    let (f, step) = job.progress.get();
                    ui.label(RichText::new(if step.is_empty() { "Preparando…".to_string() } else { step }).font(font(13.5)).color(p.text));
                    ui.add_space(2.0);
                    widgets::linear_progress(ui, f);
                    ctx.request_repaint_after(std::time::Duration::from_millis(60));
                } else {
                    let valid = s.mode().err();
                    let can = s.ready().is_some() && valid.is_none() && !(s.mode == ModeSel::Bookmarks && !has_marks);
                    let label = if s.result.as_ref().is_some_and(|r| r.is_ok()) { "Dividir novamente" } else { "Dividir" };
                    let w = ui.available_width();
                    ui.allocate_ui_with_layout(Vec2::new(w, 44.0), Layout::top_down(Align::Center), |ui| {
                        if widgets::button_sized(ui, BtnKind::Filled, Some(icons::SCISSORS), label, 44.0, can).clicked() {
                            act = Some(Act::Run);
                        }
                    });
                    let hint = if s.ready().is_none() {
                        Some("Escolha um PDF para dividir.".to_string())
                    } else if s.mode == ModeSel::Bookmarks && !has_marks && s.levels.is_some() {
                        Some(if edited {
                            "Documentos editados não levam os marcadores; abra o PDF original para dividir por marcadores.".to_string()
                        } else {
                            "Este PDF não tem marcadores. Escolha outra forma de dividir.".to_string()
                        })
                    } else {
                        valid
                    };
                    if let Some(h) = hint {
                        ui.vertical_centered(|ui| ui.label(RichText::new(h).font(font(12.0)).color(p.text_muted)));
                    }
                }

                match &s.result {
                    Some(Ok(d)) => {
                        ui.add_space(12.0);
                        if let Some(a) = result_card(ui, &p, d) {
                            act = Some(a);
                        }
                    }
                    Some(Err(e)) => {
                        ui.add_space(12.0);
                        egui::Frame::new().fill(theme::mix(p.layer, p.danger, 0.12)).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(14)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new("Não foi possível dividir").font(font_semibold(14.0)).color(p.danger));
                            ui.label(RichText::new(e).font(font(13.0)).color(p.text));
                        });
                    }
                    None => {}
                }
                ui.add_space(8.0);
            });
        });

        let Some(a) = act else { return };
        match a {
            Act::Close => self.toggle_split(&ctx),
            Act::Pick => {
                let d = self.dialog_dir(rfd::FileDialog::new()).set_title("Escolher o PDF a dividir").add_filter("PDF", &["pdf"]);
                if let Some(f) = d.pick_file() {
                    self.remember_dir(&f);
                    if let Some(s) = &mut self.split {
                        s.set_file(&ctx, f, None);
                    }
                }
            }
            Act::Unlock => {
                if let Some(s) = &mut self.split {
                    if let SrcState::Locked { path, pw_input, .. } = &mut s.src {
                        let (path, pw) = (path.clone(), std::mem::take(pw_input));
                        s.set_file(&ctx, path, Some(pw));
                    }
                }
            }
            Act::ChooseDir => {
                let start = self.split.as_ref().and_then(|s| s.out_dir.clone()).or(default_dir);
                let mut d = rfd::FileDialog::new().set_title("Pasta onde salvar as partes");
                if let Some(dir) = start.filter(|d| d.is_dir()) {
                    d = d.set_directory(dir);
                }
                if let Some(dir) = d.pick_folder() {
                    if let Some(s) = &mut self.split {
                        s.out_dir = Some(dir);
                    }
                }
            }
            Act::Run => self.start_split(&ctx),
            Act::OpenDir => {
                if let Some(Some(Ok(d))) = self.split.as_ref().map(|s| &s.result) {
                    if let Err(e) = core::shell::open(&d.dir) {
                        self.toasts.error(format!("Não foi possível abrir a pasta: {e}"));
                    }
                }
            }
            Act::Preview(f) => self.preview_temp(&f),
        }
    }
}

fn source_card(ui: &mut egui::Ui, p: &theme::Palette, src: &mut SrcState) -> Option<Act> {
    let mut act = None;
    egui::Frame::new().fill(p.surface_low).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin { left: 12, right: 8, top: 10, bottom: 10 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(12), p.surface_highest);
            let icon = if matches!(src, SrcState::Locked { .. }) { icons::LOCK } else { icons::FILE_PDF };
            ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, font(20.0), p.text_muted);
            ui.add_space(4.0);
            let w = ui.available_width() - 104.0;
            ui.vertical(|ui| {
                ui.set_width(w);
                let (title, sub, danger) = match src {
                    SrcState::Empty => ("Nenhum PDF".to_string(), "Escolha um arquivo ou solte-o na janela".to_string(), false),
                    SrcState::Preparing(t) => ("Preparando…".to_string(), t.clone(), false),
                    SrcState::Ready(f) => {
                        let what = if f.temp_dir.is_some() { "Documento atual, com as alterações" } else { "Arquivo original" };
                        (f.name.clone(), format!("{} página{} · {}\n{what}", f.pages, if f.pages == 1 { "" } else { "s" }, core::human_size(f.size)), false)
                    }
                    SrcState::Locked { name, .. } => (name.clone(), "Protegido por senha".to_string(), false),
                    SrcState::Failed(e) => ("Não foi possível abrir".to_string(), e.clone(), true),
                };
                ui.add(egui::Label::new(RichText::new(title).font(font_semibold(13.5)).color(p.text)).truncate());
                ui.add(egui::Label::new(RichText::new(sub).font(font(12.0)).color(if danger { p.danger } else { p.text_muted })).wrap());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::FOLDER_OPEN), "Trocar", 32.0, !matches!(src, SrcState::Preparing(_))).clicked() {
                    act = Some(Act::Pick);
                }
            });
        });
        if let SrcState::Locked { pw_input, error, .. } = src {
            ui.horizontal(|ui| {
                let resp = field(ui, p, pw_input, "split-pw", "Senha do PDF", ui.available_width() - 100.0, true);
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (widgets::button_sized(ui, BtnKind::Tonal, Some(icons::LOCK_OPEN), "Abrir", 30.0, !pw_input.is_empty()).clicked() || enter) && !pw_input.is_empty() {
                    act = Some(Act::Unlock);
                }
            });
            if let Some(e) = error {
                ui.label(RichText::new(e.as_str()).font(font(11.5)).color(p.danger));
            }
        }
    });
    act
}

/// Campo de texto contornado compacto (mesmo estilo do campo M3 do FiLume).
pub(crate) fn field(ui: &mut egui::Ui, p: &theme::Palette, text: &mut String, salt: &str, hint: &str, width: f32, password: bool) -> egui::Response {
    let width = if width.is_finite() { width } else { ui.available_width() };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 38.0), Sense::hover());
    let inner = rect.shrink2(Vec2::new(12.0, 0.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)));
    let resp = child.add(
        egui::TextEdit::singleline(text)
            .id_salt(salt)
            .frame(false)
            .password(password)
            .font(font(14.0))
            .hint_text(RichText::new(hint).color(p.text_muted).font(font(14.0)))
            .desired_width(inner.width())
            .vertical_align(Align::Center),
    );
    let focus = ui.ctx().animate_bool_with_time(resp.id.with("f"), resp.has_focus(), 0.12);
    let stroke = if focus > 0.0 {
        Stroke::new(1.0 + focus, theme::mix(p.outline, p.primary, focus))
    } else {
        Stroke::new(1.0_f32, if resp.hovered() { p.text } else { p.outline })
    };
    ui.painter().rect_stroke(rect, CornerRadius::same(10), stroke, StrokeKind::Inside);
    resp
}

pub(crate) fn field_frame(p: &theme::Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.surface_low)
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin { left: 14, right: 12, top: 10, bottom: 10 })
}

fn mode_controls(ui: &mut egui::Ui, p: &theme::Palette, s: &mut SplitPanel, levels: &[i32], edited: bool, pages: Option<usize>) {
    field_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        match s.mode {
            ModeSel::After => {
                ui.label(RichText::new("Dividir após as páginas").font(font(12.5)).color(p.text_muted));
                field(ui, p, &mut s.after, "split-after", "ex.: 3, 8, 12", f32::INFINITY, false);
                if let Some(n) = pages {
                    if let Ok(v) = split::parse_pages(&s.after) {
                        let out: Vec<String> = v.iter().filter(|&&x| x as usize > n).map(|x| x.to_string()).collect();
                        if !out.is_empty() {
                            ui.label(RichText::new(format!("Ignoradas (o PDF tem {n} páginas): {}", out.join(", "))).font(font(11.5)).color(p.text_muted));
                        }
                    }
                }
            }
            ModeSel::EveryN => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Arquivos com").font(font(13.0)).color(p.text));
                    field(ui, p, &mut s.every, "split-every", "", 60.0, false);
                    ui.label(RichText::new("página(s) cada").font(font(13.0)).color(p.text));
                });
            }
            ModeSel::Predefined => {
                widgets::segmented(ui, &mut s.predef, &[(Predef::All, "Cada página"), (Predef::Even, "Após as pares"), (Predef::Odd, "Após as ímpares")]);
                let t = match s.predef {
                    Predef::All => "Um arquivo para cada página.",
                    Predef::Even => "Corta após 2, 4, 6…: arquivos com as páginas 1-2, 3-4…",
                    Predef::Odd => "Corta após 1, 3, 5…: a 1ª página sozinha, depois 2-3, 4-5…",
                };
                ui.label(RichText::new(t).font(font(11.5)).color(p.text_muted));
            }
            ModeSel::Bookmarks => {
                if levels.iter().all(|&c| c == 0) {
                    let t = if s.levels.is_none() {
                        "Lendo os marcadores…"
                    } else if edited {
                        "O documento foi editado na bandeja e os marcadores não são mantidos. Use “Trocar” para escolher o PDF original."
                    } else {
                        "Este PDF não tem marcadores (índice)."
                    };
                    ui.label(RichText::new(t).font(font(12.0)).color(p.text_muted));
                } else {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Nível").font(font(13.0)).color(p.text));
                        let cur = s.level;
                        egui::ComboBox::from_id_salt("split-level")
                            .selected_text(level_label(cur, levels))
                            .width(ui.available_width() - 4.0)
                            .show_ui(ui, |ui| {
                                for (i, &c) in levels.iter().enumerate() {
                                    if c > 0 {
                                        ui.selectable_value(&mut s.level, i as i32 + 1, level_label(i as i32 + 1, levels));
                                    }
                                }
                            });
                    });
                    ui.add_space(2.0);
                    ui.label(RichText::new("Só os marcadores cujo título corresponda a (opcional)").font(font(12.0)).color(p.text_muted));
                    field(ui, p, &mut s.regex, "split-regex", "ex.: .*Capítulo.*", f32::INFINITY, false);
                    ui.label(RichText::new("Cada parte começa na página de um marcador; páginas antes do primeiro formam a parte inicial.").font(font(11.5)).color(p.text_muted));
                }
            }
            ModeSel::Size => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("No máximo").font(font(13.0)).color(p.text));
                    field(ui, p, &mut s.size, "split-size", "", 70.0, false);
                    widgets::segmented(ui, &mut s.size_mb, &[(true, "MB"), (false, "KB")]);
                });
                ui.label(RichText::new("Uma página maior que o limite fica sozinha num arquivo.").font(font(11.5)).color(p.text_muted));
            }
        }
    });
}

fn level_label(level: i32, levels: &[i32]) -> String {
    let n = levels.get((level - 1).max(0) as usize).copied().unwrap_or(0);
    let what = if level == 1 { "1 (superior)".to_string() } else { level.to_string() };
    format!("Nível {what} · {n} marcador{}", if n == 1 { "" } else { "es" })
}

fn preview(ui: &mut egui::Ui, p: &theme::Palette, s: &SplitPanel) {
    let text = |ui: &mut egui::Ui, t: &str, c| ui.label(RichText::new(t).font(font(12.0)).color(c));
    if s.mode == ModeSel::Size {
        text(ui, "O número de arquivos depende do conteúdo das páginas; cada um fica dentro do limite.", p.text_muted);
        return;
    }
    match &s.plan {
        None if s.plan_pending => {
            text(ui, "Calculando as partes…", p.text_muted);
        }
        None => {}
        Some(Err(e)) => {
            text(ui, e, p.danger);
        }
        Some(Ok(parts)) => {
            egui::Frame::new().stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(14)).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(format!("Vai gerar {} arquivo{}", parts.len(), if parts.len() == 1 { "" } else { "s" })).font(font_semibold(13.0)).color(p.text));
                let show = if parts.len() > 6 { 4 } else { parts.len() };
                for part in &parts[..show] {
                    part_line(ui, p, part, None);
                }
                if parts.len() > show {
                    ui.label(RichText::new(format!("…  e mais {}", parts.len() - show)).font(font(11.5)).color(p.text_muted));
                    part_line(ui, p, parts.last().unwrap(), None);
                }
            });
        }
    }
}

fn pages_text(a: i32, b: i32) -> String {
    if a == b {
        format!("pág. {a}")
    } else {
        format!("págs. {a}–{b}")
    }
}

/// Linha de uma parte: nome · páginas [· tamanho]; devolve true se "conferir" foi clicado.
fn part_line(ui: &mut egui::Ui, p: &theme::Palette, part: &split::Part, size: Option<i64>) -> bool {
    let full = ui.available_width();
    let h = if size.is_some() { 28.0 } else { 22.0 };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(full, h), Sense::hover());
    let right = if size.is_some() { 160.0 } else { 84.0 };
    let name_rect = egui::Rect::from_min_max(rect.min, egui::pos2(rect.right() - right, rect.bottom()));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(name_rect).layout(Layout::left_to_right(Align::Center)));
    child.add(egui::Label::new(RichText::new(&part.name).font(font(12.5)).color(p.text)).truncate()).on_hover_text(&part.name);
    let mut clicked = false;
    let mut x = rect.right();
    if let Some(b) = size {
        let br = egui::Rect::from_center_size(egui::pos2(x - 13.0, rect.center().y), Vec2::splat(26.0));
        let mut c = ui.new_child(egui::UiBuilder::new().max_rect(br));
        clicked = widgets::icon_button_sized(&mut c, icons::EYE, "Conferir", 26.0, Some(p.text_muted)).clicked();
        x -= 32.0;
        let g = ui.painter().layout_no_wrap(core::human_size(b.max(0) as u64), font(11.5), p.text_muted);
        let w = g.size().x;
        ui.painter().galley(egui::pos2(x - w, rect.center().y - g.size().y / 2.0), g, p.text_muted);
        x -= 62.0;
    }
    ui.painter().text(egui::pos2(x, rect.center().y), Align2::RIGHT_CENTER, pages_text(part.first, part.last), font(11.5), p.text_muted);
    clicked
}

fn names_card(ui: &mut egui::Ui, p: &theme::Palette, s: &mut SplitPanel) {
    field_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Prefixo ou modelo do nome").font(font(12.5)).color(p.text_muted));
        field(ui, p, &mut s.prefix, "split-prefix", "vazio = nome original", f32::INFINITY, false);
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            for (label, token, tip, bookmark) in VARS {
                if bookmark && s.mode != ModeSel::Bookmarks {
                    continue;
                }
                if chip_button(ui, p, label).on_hover_text(format!("{token}\n{tip}")).clicked() {
                    s.prefix.push_str(token);
                }
            }
        });
        // exemplo com a primeira parte prevista
        let original = s.ready().map(|f| f.name.clone()).unwrap_or_else(|| "documento.pdf".into());
        let example = match &s.plan {
            Some(Ok(parts)) if !parts.is_empty() => parts[0].name.clone(),
            _ => split::name(&s.prefix, &original, 1, 1, None, 2),
        };
        ui.label(RichText::new(format!("Exemplo: {example}")).font(font(11.5)).color(p.text_muted));
        if !s.prefix.contains("[CURRENTPAGE") && !s.prefix.contains("[FILENUMBER") && !s.prefix.contains("[TIMESTAMP]") && !s.prefix.contains("[BOOKMARK_NAME") {
            ui.label(RichText::new("Sem variável de número, o nome ganha a página inicial na frente (como no PDFsam).").font(font(11.0)).color(p.text_muted));
        }
    });
}

fn chip_button(ui: &mut egui::Ui, p: &theme::Palette, label: &str) -> egui::Response {
    let g = ui.painter().layout_no_wrap(format!("+ {label}"), font(12.0), p.on_secondary_container);
    let size = g.size() + Vec2::new(18.0, 10.0);
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered() && ui.is_enabled(), 0.1);
    ui.painter().rect_filled(r, CornerRadius::same(8), theme::mix(p.surface_highest, p.secondary_container, 0.6 + 0.4 * hover));
    ui.painter().rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0_f32, p.outline_soft), StrokeKind::Inside);
    ui.painter().galley(r.center() - g.size() / 2.0, g, p.on_secondary_container);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Pasta de destino e opções avançadas. Devolve true quando "Alterar" é clicado.
fn output_card(ui: &mut egui::Ui, p: &theme::Palette, s: &mut SplitPanel, default_dir: Option<&Path>) -> bool {
    let mut choose = false;
    field_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let dir = s.out_dir.clone().or_else(|| default_dir.map(Path::to_path_buf));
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
        toggle_row(ui, p, &mut s.overwrite, "Substituir arquivos existentes", "Desligado: a divisão para se algum nome já existir na pasta");

        // avançado (opções de saída do PDFsam)
        let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::click());
        let chevron = if s.advanced { icons::CARET_UP } else { icons::CARET_DOWN };
        ui.painter().text(r.left_center(), Align2::LEFT_CENTER, "Opções avançadas", font_semibold(13.0), p.primary);
        ui.painter().text(r.right_center() - Vec2::new(6.0, 0.0), Align2::RIGHT_CENTER, chevron, font(16.0), p.primary);
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            s.advanced = !s.advanced;
        }
        if s.advanced {
            let half = (ui.available_width() - 10.0) / 2.0 - 8.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.vertical(|ui| {
                    ui.set_width(half);
                    ui.label(RichText::new("Compressão").font(font(12.0)).color(p.text_muted));
                    let label = |c: split::Compression| match c {
                        split::Compression::Compress => "Comprimir",
                        split::Compression::Neutral => "Manter como está",
                        split::Compression::Uncompress => "Descomprimir",
                    };
                    egui::ComboBox::from_id_salt("split-compression").selected_text(label(s.compression)).width(half).show_ui(ui, |ui| {
                        for c in [split::Compression::Compress, split::Compression::Neutral, split::Compression::Uncompress] {
                            ui.selectable_value(&mut s.compression, c, label(c));
                        }
                    });
                });
                ui.vertical(|ui| {
                    ui.set_width(half);
                    ui.label(RichText::new("Versão do PDF").font(font(12.0)).color(p.text_muted));
                    let label = |v: i32| if v == 0 { "Igual ao original".to_string() } else { format!("PDF {}.{}", v / 10, v % 10) };
                    egui::ComboBox::from_id_salt("split-version").selected_text(label(s.version)).width(half).show_ui(ui, |ui| {
                        for v in [0, 13, 14, 15, 16, 17, 20] {
                            ui.selectable_value(&mut s.version, v, label(v));
                        }
                    });
                });
            });
            ui.add_space(6.0);
            toggle_row(ui, p, &mut s.discard, "Descartar marcadores", "Os arquivos gerados saem sem índice");
            toggle_row(ui, p, &mut s.keep_forms, "Manter campos de formulário", "Campos e valores das páginas de cada parte");
        }
    });
    choose
}

fn result_card(ui: &mut egui::Ui, p: &theme::Palette, d: &SplitDone) -> Option<Act> {
    let s = &d.stats;
    let mut act = None;
    egui::Frame::new().fill(p.surface_low).stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(20)).inner_margin(egui::Margin::same(16)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::CHECK).font(font(20.0)).color(p.success));
            ui.label(RichText::new(format!("{} arquivo{} criado{}", s.files, if s.files == 1 { "" } else { "s" }, if s.files == 1 { "" } else { "s" })).font(font_semibold(17.0)).color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                widgets::chip(ui, &core::human_size(s.out_bytes.max(0) as u64), p.secondary_container, p.on_secondary_container);
            });
        });
        let folder = d.dir.display().to_string();
        ui.add(egui::Label::new(RichText::new(format!("em {folder}")).font(font(12.0)).color(p.text_muted)).truncate()).on_hover_text(&folder);
        let mut extra = Vec::new();
        if s.bookmarks > 0 {
            extra.push(format!("{} marcador(es) mantido(s)", s.bookmarks));
        }
        if s.fields > 0 {
            extra.push(format!("{} campo(s) de formulário", s.fields));
        }
        if !extra.is_empty() {
            ui.label(RichText::new(extra.join(" · ")).font(font(12.0)).color(p.text_muted));
        }
        ui.add_space(6.0);
        let max = 40;
        for part in d.parts.iter().take(max) {
            if part_line(ui, p, part, Some(part.bytes)) {
                act = Some(Act::Preview(d.dir.join(&part.name)));
            }
        }
        if d.parts.len() > max {
            ui.label(RichText::new(format!("…  e mais {} arquivo(s) na pasta", d.parts.len() - max)).font(font(11.5)).color(p.text_muted));
        }
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::FOLDER_OPEN), "Abrir pasta", 36.0, true).clicked() {
                act = Some(Act::OpenDir);
            }
        });
    });
    act
}
