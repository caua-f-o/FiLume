//! FiPDF — digitalize, importe, organize, edite e salve PDFs.
//! Funções e barra de ferramentas inspiradas no NAPS2; visual Material 3
//! Expressive com Mica, barra lateral para ferramentas futuras e janela sem a
//! barra de título do sistema.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod compress_ui;
mod edit_ui;
mod extract_ui;
mod doc;
mod jobs;
mod merge_ui;
mod split_ui;
mod compare_ui;
mod protect_ui;
mod annot_ui;
mod redact_ui;
mod print_ui;
mod printing;
mod profiles;
mod profiles_ui;
mod viewer;

use doc::{Reorder, Source, Workspace};
use egui::{Align, Align2, Color32, CornerRadius, Key, Layout, Modifiers, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::{self as core, ImageFormat, Kind};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{chrome, icons, theme, theme::font, theme::font_semibold, Toasts};
use jobs::{ImageOp, Job, OcrNote, Output, PageText, TextKey, TextLoader, ThumbKey, Thumbnailer};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

const APP_TITLE: &str = "FiPDF";

/// Cor de um ícone da barra: variação da cor principal do tema (mesma família,
/// matiz deslocado e tom ajustado), como pede o Material 3 com cor dinâmica.
fn tool_tint(p: &theme::Palette, hue_shift: f32, tone_shift: f32) -> Color32 {
    let (_, _, h) = theme::oklch_of([p.primary.r(), p.primary.g(), p.primary.b()]);
    let base = if p.dark { 80.0 } else { 42.0 };
    let t = if p.dark { base + tone_shift } else { base - tone_shift };
    theme::tone((h + hue_shift).rem_euclid(360.0), 58.0, t)
}

/// Associação de .pdf com o FiPDF (opcional; o usuário escolhe nas Opções).
const PDF_ASSOC: core::assoc::Spec<'static> = core::assoc::Spec {
    ext: ".pdf",
    progid: "FiLume.FiPDF.pdf",
    app_name: "FiPDF",
    type_name: "Documento PDF",
    description: "Ver, digitalizar e organizar PDFs",
    icon: 2,
};

const OCR_LANGS: [(&str, &str); 7] = [
    ("por", "Português"),
    ("eng", "Inglês"),
    ("spa", "Espanhol"),
    ("fra", "Francês"),
    ("deu", "Alemão"),
    ("ita", "Italiano"),
    ("jpn", "Japonês"),
];

const FUTURE_TOOLS: [(&str, &str, &str); 4] = [
    (icons::SIGNATURE, "Assinar", "Assinatura digital e desenhada"),
    (icons::DROP, "Marca d'água", "Texto ou imagem sobre as páginas"),
    (icons::LIST_NUMBERS, "Numerar páginas", "Cabeçalhos, rodapés e numeração"),
    (icons::ARROWS_CLOCKWISE, "Converter", "PDF para Word, imagens e mais"),
];

const SIDEBAR_OPEN_W: f32 = 236.0;
const SIDEBAR_CLOSED_W: f32 = 80.0;
const TOOLBAR_H: f32 = 76.0;

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    All,
    Selected,
}

#[derive(Clone, Copy, PartialEq)]
enum ViewMode {
    Grid,
    List,
    /// Leitura: páginas em rolagem contínua, com texto selecionável.
    Reader,
}

/// Seleção de texto numa página (índices de caractere, inclusive).
#[derive(Clone, Copy)]
struct TextSel {
    uid: u64,
    anchor: usize,
    head: usize,
}

struct CacheEntry {
    tex: egui::TextureHandle,
    /// Cópia na CPU (só das miniaturas pequenas: prévia das edições).
    img: Option<Arc<core::Image>>,
    used: u64,
}

/// Diálogo de salvamento com progresso.
pub(crate) struct SaveView {
    title: String,
    done: Option<Result<SaveDone, String>>,
    /// Ícone do cabeçalho (disquete, impressora…).
    icon: &'static str,
    /// Título quando falha.
    fail: &'static str,
}

struct SaveDone {
    headline: String,
    detail: String,
    note: Option<String>,
    /// Destino a abrir no fim (arquivo ou pasta), se houver.
    open: Option<PathBuf>,
    open_label: &'static str,
}


/// Itens da barra de ferramentas (os que não cabem vão para o menu "Mais").
#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Scan,
    Import,
    SavePdf,
    SaveImages,
    Email,
    Print,
    Sep,
    Ocr,
    Image,
    Rotate,
    MoveUp,
    MoveDown,
    Reorder,
    Delete,
    Clear,
}

const TOOLS: [Tool; 17] = [
    Tool::Scan,
    Tool::Import,
    Tool::SavePdf,
    Tool::SaveImages,
    Tool::Email,
    Tool::Print,
    Tool::Sep,
    Tool::Ocr,
    Tool::Image,
    Tool::Rotate,
    Tool::MoveUp,
    Tool::MoveDown,
    Tool::Reorder,
    Tool::Sep,
    Tool::Delete,
    Tool::Clear,
    Tool::Sep,
];

impl Tool {
    fn look(self, p: &theme::Palette) -> (&'static str, &'static str, Color32, bool) {
        let c = |h: f32, t: f32| tool_tint(p, h, t);
        match self {
            Tool::Scan => (icons::SCAN, "Digitalizar", c(0.0, 0.0), true),
            Tool::Import => (icons::FOLDER_OPEN, "Importar", c(28.0, -4.0), false),
            Tool::SavePdf => (icons::FILE_PDF, "Salvar PDF", c(-24.0, 2.0), true),
            Tool::SaveImages => (icons::IMAGES, "Salvar imagens", c(48.0, 4.0), true),
            Tool::Email => (icons::ENVELOPE, "E-mail PDF", c(-46.0, 6.0), false),
            Tool::Print => (icons::PRINTER, "Imprimir", c(14.0, 10.0), true),
            Tool::Ocr => (icons::TEXT_AA, "OCR", c(-12.0, -6.0), false),
            Tool::Image => (icons::MAGIC_WAND, "Imagem", c(36.0, -8.0), true),
            Tool::Rotate => (icons::ARROW_CLOCKWISE, "Girar", c(-34.0, -2.0), true),
            Tool::MoveUp => (icons::ARROW_UP, "Subir", c(20.0, 6.0), false),
            Tool::MoveDown => (icons::ARROW_DOWN, "Descer", c(20.0, 6.0), false),
            Tool::Reorder => (icons::SHUFFLE, "Reordenar", c(20.0, 6.0), true),
            Tool::Delete => (icons::TRASH, "Excluir", p.danger, false),
            Tool::Clear => (icons::BROOM, "Limpar tudo", p.danger, false),
            Tool::Sep => ("", "", Color32::TRANSPARENT, false),
        }
    }
}

enum Dialog {
    None,
    Print(Box<print_ui::PrintUi>),
    ScanProfile(Box<profiles_ui::ScanEdit>),
    Profiles { kind: profiles_ui::ProfileKind, selected: Option<String> },
    Ocr { lang: String, scope: Scope },
    SaveImages { fmt: ImageFormat, dpi: u32, scope: Scope },
    ImageOp { op: ImageOp, preview: Option<egui::TextureHandle>, preview_for: Option<ImageOp> },
    Password { paths: Vec<PathBuf>, input: String },
    ConfirmClear,
    ConfirmClose,
    About,
}

struct Drag {
    moving: Vec<usize>,
    insert_at: Option<usize>,
}

struct ScanState {
    /// Dispositivos encontrados por driver (wia, twain, escl).
    devices: HashMap<String, Vec<String>>,
    searched: std::collections::HashSet<String>,
}

/// Digitalização direta em andamento: as páginas chegam aos poucos.
#[derive(Default)]
pub(crate) struct ScanLive {
    pub pages: Arc<std::sync::Mutex<Vec<doc::Page>>>,
    pub cancel: Arc<std::sync::atomic::AtomicI32>,
    pub received: Arc<std::sync::atomic::AtomicUsize>,
}

/// Busca de scanners/conexão em segundo plano (não bloqueia a janela).
struct Search {
    job: Job,
    what: &'static str,
}

struct PdfApp {
    ws: Workspace,
    thumbs: Thumbnailer,
    cache: HashMap<ThumbKey, CacheEntry>,
    frame: u64,
    texts: HashMap<TextKey, Arc<PageText>>,
    text_loader: TextLoader,
    sel: Option<TextSel>,
    reader_zoom: f32,
    reader_jump: Option<u64>,
    /// Página onde abrir o leitor depois de importar (vindo da visualização rápida).
    start_page: Option<usize>,
    /// Abrir a ferramenta Preencher e destacar depois de importar.
    start_annot: bool,
    reader_current: usize,
    save_view: Option<SaveView>,
    thumb_size: f32,
    view: ViewMode,
    sidebar_open: bool,
    job: Option<Job>,
    scan_live: Option<ScanLive>,
    search: Option<Search>,
    close_after_save: bool,
    dialog: Dialog,
    options_open: bool,
    /// Estado da associação de PDFs (lido do registro de tempos em tempos).
    assoc: Option<(f64, core::assoc::State)>,
    drag: Option<Drag>,
    toasts: Toasts,
    logo_pdf: Option<egui::TextureHandle>,
    scan: ScanState,
    profiles: profiles::Profiles,
    printing: print_ui::PrinterInfo,
    picker: Option<profiles_ui::Picker>,
    confirm_delete: Option<profiles_ui::ConfirmDelete>,
    /// Diálogo a abrir quando o atual fechar (ex.: voltar à lista de perfis).
    after_close: Option<Dialog>,
    naps2: Option<PathBuf>,
    pdfium: Result<PathBuf, String>,
    doc_name: Option<String>,
    last_dir: Option<PathBuf>,
    title_shown: String,
    allow_close: bool,
    egui_ctx: egui::Context,
    /// Painel da ferramenta Comprimir (lado direito), quando aberto.
    compress: Option<compress_ui::CompressPanel>,
    /// Painel da ferramenta Mesclar (lado direito), quando aberto.
    merge: Option<merge_ui::MergePanel>,
    split: Option<split_ui::SplitPanel>,
    protect: Option<protect_ui::ProtectPanel>,
    redact: Option<redact_ui::RedactPanel>,
    /// Ferramenta Preencher e destacar (painel + páginas próprias no centro).
    annot: Option<annot_ui::AnnotPanel>,
    compare: Option<compare_ui::ComparePanel>,
    /// Ferramenta Editar texto (painel à direita + páginas da sessão no centro).
    edit: Option<edit_ui::EditPanel>,
    extract: Option<extract_ui::ExtractPanel>,
    /// Repetir a busca do editor quando os parágrafos da página chegarem.
    edit_refind: bool,
}

fn setting_or(key: &str, default: &str) -> String {
    core::settings::get(key).unwrap_or_else(|| default.to_string())
}

impl PdfApp {
    fn new(ctx: &egui::Context, args: Vec<PathBuf>, start_page: Option<usize>) -> PdfApp {
        let pdfium = core::perf::timed("carregar PDFium", core::pdf_init);
        // a pasta portátil pode ter mudado de lugar, ou o ícone dos arquivos .pdf
        // ser de uma versão anterior: reaponta o registro em silêncio
        if core::assoc::supported() && core::settings::get_bool("pdf.assoc", false) {
            let st = core::assoc::state(&PDF_ASSOC);
            if !st.current_exe || !st.current_icon {
                let _ = core::assoc::register(&PDF_ASSOC);
            }
        }
        let scan = ScanState { devices: HashMap::new(), searched: Default::default() };
        let profiles = core::perf::timed("perfis", profiles::Profiles::load_or_migrate);
        core::perf::mark("criando estado");
        let mut app = PdfApp {
            ws: Workspace::default(),
            thumbs: Thumbnailer::new(ctx.clone()),
            cache: HashMap::new(),
            frame: 0,
            texts: HashMap::new(),
            text_loader: TextLoader::new(ctx.clone()),
            sel: None,
            reader_zoom: setting_or("pdf.reader_zoom", "1").parse().unwrap_or(1.0f32).clamp(0.4, 3.0),
            reader_jump: None,
            start_annot: false,
            reader_current: 0,
            save_view: None,
            thumb_size: setting_or("pdf.thumb_size", "170").parse().unwrap_or(170.0f32).clamp(90.0, 420.0),
            view: if setting_or("pdf.view", "grid") == "list" { ViewMode::List } else { ViewMode::Grid },
            sidebar_open: core::settings::get_bool("pdf.sidebar_open", true),
            job: None,
            scan_live: None,
            search: None,
            close_after_save: false,
            dialog: Dialog::None,
            options_open: false,
            assoc: None,
            drag: None,
            toasts: Toasts::default(),
            logo_pdf: filume_ui::texture_from_png(ctx, "logo-pdf", filume_ui::LOGO_PDF_PNG),
            scan,
            profiles,
            printing: Default::default(),
            picker: None,
            confirm_delete: None,
            after_close: None,
            naps2: core::naps2::console_path(),
            pdfium,
            doc_name: None,
            last_dir: core::settings::get("pdf.last_dir").map(PathBuf::from),
            title_shown: String::new(),
            allow_close: false,
            egui_ctx: ctx.clone(),
            compress: None,
            merge: None,
            split: None,
            protect: None,
            redact: None,
            annot: None,
            compare: None,
            edit: None,
            extract: None,
            edit_refind: false,
            start_page,
        };
        core::perf::mark("estado criado");
        if let Err(e) = &app.pdfium {
            app.toasts.error(format!("Motor PDF indisponível: {e}"));
        }
        // Em segundo plano: deixa impressoras e o NAPS2 prontos para o primeiro uso.
        app.prefetch_printers();
        if let Some(p) = app.profiles.default_scan() {
            if p.has_device() && !(p.driver == "escl" && p.device.trim().is_empty()) {
                core::naps2::prewarm(&p.driver);
            }
        }
        if args.first().is_some_and(|a| a.as_os_str() == "--comparar") {
            // FiPDF --comparar original.pdf revisado.pdf
            app.toggle_compare();
            app.compare_drop(args[1..].to_vec());
            if let Some(c) = &mut app.compare {
                c.autorun = args.len() >= 3;
            }
        } else if !args.is_empty() {
            // PDFs abertos no FiPDF começam no modo de leitura.
            if args.iter().any(|a| core::detect(a).map(|i| i.kind == Kind::Pdf).unwrap_or(false)) {
                app.view = ViewMode::Reader;
            }
            app.import(ctx, args, None);
        }
        app
    }

    fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn start(&mut self, ctx: &egui::Context, title: &str, f: impl FnOnce() -> Result<Output, String> + Send + 'static) {
        if self.job.is_some() {
            self.toasts.warning("Aguarde a operação atual terminar.");
            return;
        }
        self.job = Some(Job::spawn(ctx, title, f));
    }

    fn start_search(&mut self, ctx: &egui::Context, what: &'static str, f: impl FnOnce() -> Result<Output, String> + Send + 'static) {
        if self.search.is_some() {
            return;
        }
        self.search = Some(Search { job: Job::spawn(ctx, what, f), what });
    }

    fn remember_dir(&mut self, p: &std::path::Path) {
        let dir = if p.is_dir() { p.to_path_buf() } else { p.parent().map(|d| d.to_path_buf()).unwrap_or_default() };
        let _ = core::settings::set("pdf.last_dir", &dir.display().to_string());
        self.last_dir = Some(dir);
    }

    fn dialog_dir(&self, d: rfd::FileDialog) -> rfd::FileDialog {
        match &self.last_dir {
            Some(dir) if dir.is_dir() => d.set_directory(dir),
            _ => d,
        }
    }

    // ----------------------------------------------------------- ações

    fn import(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, password: Option<String>) {
        if paths.is_empty() {
            return;
        }
        if self.doc_name.is_none() {
            self.doc_name = paths[0].file_stem().map(|s| s.to_string_lossy().into_owned());
        }
        let n = paths.len();
        self.start(ctx, if n == 1 { "Importando arquivo…" } else { "Importando arquivos…" }, move || {
            jobs::import(paths, password)
        });
    }

    fn pick_import(&mut self, ctx: &egui::Context) {
        let d = self
            .dialog_dir(rfd::FileDialog::new())
            .set_title("Importar PDFs e imagens")
            .add_filter("PDFs e imagens", &["pdf", "png", "jpg", "jpeg", "jfif", "bmp", "gif", "tif", "tiff", "webp", "heic", "heif", "hif", "avif", "tga", "psd"])
            .add_filter("Todos os arquivos", &["*"]);
        if let Some(files) = d.pick_files() {
            if let Some(f) = files.first() {
                self.remember_dir(f);
            }
            self.import(ctx, files, None);
        }
    }

    fn pages_for(&self, scope: Scope) -> Vec<doc::Page> {
        let idx = if scope == Scope::Selected { self.ws.selected_indices() } else { (0..self.ws.len()).collect() };
        idx.into_iter().map(|i| self.ws.pages[i].clone()).collect()
    }

    fn jpeg_quality() -> i32 {
        setting_or("pdf.jpeg_quality", "85").parse().unwrap_or(85)
    }

    pub(crate) fn ocr_lang() -> String {
        setting_or("ocr.lang", "por")
    }

    /// Inicia uma gravação mostrada no diálogo de progresso.
    fn start_save(&mut self, ctx: &egui::Context, title: &str, f: impl FnOnce(&jobs::Progress) -> Result<Output, String> + Send + 'static) {
        if self.job.is_some() {
            self.toasts.warning("Aguarde a operação atual terminar.");
            return;
        }
        self.job = Some(Job::spawn_progress(ctx, title, f));
        if !self.close_after_save {
            self.save_view = Some(SaveView::new(title));
        }
    }

    fn save_pdf(&mut self, ctx: &egui::Context, scope: Scope) {
        let pages = self.pages_for(scope);
        if pages.is_empty() {
            self.toasts.info(if scope == Scope::Selected { "Nenhuma página selecionada." } else { "Não há páginas para salvar." });
            self.close_after_save = false;
            return;
        }
        let name = format!("{}.pdf", self.doc_name.clone().unwrap_or_else(|| "documento".into()));
        let d = self.dialog_dir(rfd::FileDialog::new()).set_title("Salvar PDF").set_file_name(&name).add_filter("PDF", &["pdf"]);
        let Some(mut path) = d.save_file() else {
            self.close_after_save = false;
            return;
        };
        if path.extension().is_none() {
            path.set_extension("pdf");
        }
        self.remember_dir(&path);
        let q = Self::jpeg_quality();
        let ocr = core::settings::get_bool("pdf.ocr_on_save", true).then(Self::ocr_lang);
        self.start_save(ctx, "Salvando PDF", move |prog| {
            let out = jobs::save_pdf(pages, path.clone(), q, ocr, prog)?;
            core::recents::add(&path, "filume.pdf", Kind::Pdf);
            Ok(out)
        });
    }

    fn save_images(&mut self, ctx: &egui::Context, fmt: ImageFormat, dpi: u32, scope: Scope) {
        let pages = self.pages_for(scope);
        if pages.is_empty() {
            self.toasts.info("Não há páginas para exportar.");
            return;
        }
        let Some(dir) = self.dialog_dir(rfd::FileDialog::new()).set_title("Escolha a pasta para as imagens").pick_folder() else {
            return;
        };
        self.remember_dir(&dir);
        let base = self.doc_name.clone().unwrap_or_else(|| "pagina".into());
        self.start_save(ctx, "Salvando imagens", move |prog| {
            let n = pages.len();
            let mut count = 0;
            for (i, pg) in pages.iter().enumerate() {
                prog.set(Some(i as f32 / n as f32), format!("Imagem {} de {n}", i + 1));
                count += jobs::export_images_one(pg, i, n, &dir, &base, fmt, dpi as f64)?;
            }
            prog.set(Some(1.0), "Concluído");
            Ok(Output::SavedImages { dir, count })
        });
    }


    fn email(&mut self, ctx: &egui::Context) {
        let pages = self.pages_for(Scope::All);
        if pages.is_empty() {
            self.toasts.info("Não há páginas para enviar.");
            return;
        }
        let name = format!("{}.pdf", self.doc_name.clone().unwrap_or_else(|| "documento".into()));
        let q = Self::jpeg_quality();
        self.start(ctx, "Preparando e-mail…", move || {
            let tmp = jobs::temp_pdf("email");
            jobs::write_pdf(&pages, &tmp, q)?;
            core::naps2::email(&tmp, &name)?;
            Ok(Output::Emailed)
        });
    }

    fn run_ocr(&mut self, ctx: &egui::Context, lang: String, scope: Scope) {
        let pages = self.pages_for(scope);
        if pages.is_empty() {
            self.toasts.info("Não há páginas para o OCR.");
            return;
        }
        let name = format!("{} (pesquisável).pdf", self.doc_name.clone().unwrap_or_else(|| "documento".into()));
        let Some(mut out) =
            self.dialog_dir(rfd::FileDialog::new()).set_title("Salvar PDF pesquisável").set_file_name(&name).add_filter("PDF", &["pdf"]).save_file()
        else {
            return;
        };
        if out.extension().is_none() {
            out.set_extension("pdf");
        }
        self.remember_dir(&out);
        let q = Self::jpeg_quality();
        self.start_save(ctx, "Salvando PDF pesquisável", move |prog| {
            let r = jobs::save_pdf(pages, out.clone(), q, Some(lang), prog)?;
            core::recents::add(&out, "filume.pdf", Kind::Pdf);
            Ok(r)
        });
    }






    fn apply_image_op(&mut self, ctx: &egui::Context, op: ImageOp) {
        if self.ws.is_empty() {
            return;
        }
        let targets: Vec<(u64, Source, u8)> =
            self.ws.targets().into_iter().map(|i| (self.ws.pages[i].uid, self.ws.pages[i].source.clone(), self.ws.pages[i].rotation)).collect();
        let n = targets.len();
        let title = if op == ImageOp::Deskew { format!("Endireitando {n} página(s)…") } else { format!("{} em {n} página(s)…", op.name()) };
        self.start(ctx, &title, move || jobs::apply_op(targets, op));
    }

    fn open_hub(&mut self) {
        let exe = core::exe_dir().join(if cfg!(windows) { "FiLume.exe" } else { "FiLume" });
        if std::process::Command::new(&exe).spawn().is_err() {
            self.toasts.error("FiLume (central) não encontrado nesta pasta.");
        }
    }

    fn handle_search(&mut self) {
        let Some(s) = &self.search else { return };
        let Some(result) = s.job.poll() else { return };
        let what = s.what;
        self.search = None;
        match result {
            Err(e) => match what {
                "Conectando…" => {
                    if let Some(pk) = &mut self.picker {
                        pk.net = None;
                        pk.error = Some(e);
                    }
                }
                "Conectando à impressora…" => {
                    self.printing.net = None;
                    self.printing.net_error = Some(e);
                }
                "Consultando impressora…" => {}
                _ => {
                    if let Some(pk) = &self.picker {
                        self.scan.searched.insert(pk.driver.clone());
                    }
                    self.toasts.error(e);
                }
            },
            Ok(Output::Devices { driver, devices }) => {
                self.scan.searched.insert(driver.clone());
                if let Some(pk) = &mut self.picker {
                    if pk.driver == driver && pk.device.is_empty() && pk.ip.trim().is_empty() {
                        if let Some(d) = devices.first() {
                            pk.device = d.clone();
                        }
                    }
                }
                self.scan.devices.insert(driver, devices);
            }
            Ok(Output::NetScanner(dev)) => {
                if let Some(pk) = &mut self.picker {
                    pk.device.clear();
                    pk.error = None;
                    pk.net = Some(dev);
                }
            }
            Ok(Output::PrinterCaps { name, caps }) => self.printing.caps = Some((name, caps)),
            Ok(Output::NetPrinter(n)) => {
                self.printing.net_error = None;
                self.printing.net = Some(n);
            }
            Ok(_) => {}
        }
    }

    /// Leva para a bandeja as páginas digitalizadas que já ficaram prontas.
    fn drain_scan(&mut self) -> usize {
        let Some(live) = &self.scan_live else { return 0 };
        let new: Vec<doc::Page> = live.pages.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default();
        if !new.is_empty() {
            if self.doc_name.is_none() {
                self.doc_name = Some("Digitalização".into());
            }
            self.ws.append(new);
        }
        live.received.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn handle_job(&mut self, ctx: &egui::Context) {
        self.drain_scan();
        let Some(job) = &self.job else { return };
        let Some(result) = job.poll() else { return };
        self.job = None;
        let live_total = self.scan_live.take().map(|l| {
            let n = l.received.load(std::sync::atomic::Ordering::SeqCst);
            let cancelled = l.cancel.load(std::sync::atomic::Ordering::SeqCst) != 0;
            (n, cancelled)
        });
        let result = match (result, live_total) {
            (Ok(Output::Scanned { pages }), Some((n, cancelled))) if pages.is_empty() => {
                if cancelled {
                    self.toasts.info(format!("Digitalização cancelada: {n} página(s) mantida(s)"));
                } else if n == 0 {
                    self.toasts.warning("Nenhuma página foi digitalizada");
                } else {
                    self.toasts.success(format!("{n} página(s) digitalizada(s)"));
                }
                return;
            }
            (r, _) => r,
        };
        match result {
            Err(e) => {
                self.close_after_save = false;
                if let Some(v) = &mut self.save_view {
                    v.done = Some(Err(e));
                } else {
                    self.toasts.error(e)
                }
            }
            Ok(Output::Imported { pages, errors, locked }) => {
                let n = pages.len();
                let was_empty = self.ws.is_empty();
                self.ws.append(pages);
                if let Some(i) = self.start_page.take() {
                    if let Some(pg) = self.ws.pages.get(i) {
                        self.reader_jump = Some(pg.uid);
                    }
                }
                if was_empty {
                    // Abrir um documento numa área vazia não é uma alteração.
                    self.ws.dirty = false;
                }
                if std::mem::take(&mut self.start_annot) && n > 0 && locked.is_empty() {
                    if let Some(i) = self.reader_jump.take().and_then(|u| self.ws.index_of(u)) {
                        self.ws.select_only(i);
                    }
                    self.toggle_annot(ctx);
                } else if n > 0 {
                    self.toasts.success(format!("{n} página(s) importada(s)"));
                }
                for e in errors {
                    self.toasts.error(e);
                }
                if !locked.is_empty() {
                    self.dialog = Dialog::Password { paths: locked, input: String::new() };
                }
            }
            Ok(Output::Scanned { pages }) => {
                let n = pages.len();
                if self.doc_name.is_none() {
                    self.doc_name = Some("Digitalização".into());
                }
                self.ws.append(pages);
                self.toasts.success(format!("{n} página(s) digitalizada(s)"));
            }
            Ok(Output::SavedPdf { path, pages, ocr }) => {
                self.ws.dirty = false;
                self.doc_name = path.file_stem().map(|s| s.to_string_lossy().into_owned());
                if self.close_after_save {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let note = match &ocr {
                    OcrNote::Done(n) => Some(format!("Texto reconhecido (OCR) em {n} página(s): o PDF é pesquisável.")),
                    OcrNote::Skipped(why) => Some(format!("Salvo sem OCR: {why}.")),
                    OcrNote::NotNeeded => None,
                };
                if let Some(v) = &mut self.save_view {
                    v.done = Some(Ok(SaveDone {
                        headline: "PDF salvo".into(),
                        detail: format!("{name} · {pages} página(s)\n{}", path.parent().map(|d| d.display().to_string()).unwrap_or_default()),
                        note,
                        open: Some(path),
                        open_label: "Abrir",
                    }));
                }
            }
            Ok(Output::SavedImages { dir, count }) => {
                if let Some(v) = &mut self.save_view {
                    v.done = Some(Ok(SaveDone {
                        headline: "Imagens salvas".into(),
                        detail: format!("{count} imagem(ns) em\n{}", dir.display()),
                        note: None,
                        open: Some(dir),
                        open_label: "Abrir pasta",
                    }));
                }
            }
            Ok(Output::PrintSent { sheets, copies, target }) => {
                if let Some(v) = &mut self.save_view {
                    let copies = if copies > 1 { format!(" · {copies} cópias") } else { String::new() };
                    v.done = Some(Ok(SaveDone {
                        headline: "Enviado para a impressora".into(),
                        detail: format!("{sheets} folha(s){copies}\n{target}"),
                        note: None,
                        open: None,
                        open_label: "",
                    }));
                } else {
                    self.toasts.success(format!("Enviado para {target}"));
                }
            }
            Ok(Output::Emailed) => self.toasts.success("Mensagem de e-mail preparada com o PDF anexado."),
            Ok(Output::Installed { component }) => self.toasts.success(format!("Componente {component} instalado.")),
            Ok(Output::Edited(edits)) => {
                let n = edits.len();
                self.ws.replace_sources(edits);
                self.toasts.success(format!("{n} página(s) editada(s)"));
            }
            Ok(Output::Compressed { .. }) | Ok(Output::Merged { .. }) | Ok(Output::Split { .. }) | Ok(Output::Protected { .. }) | Ok(Output::Redacted { .. }) | Ok(Output::Devices { .. }) | Ok(Output::NetScanner(_)) | Ok(Output::PrinterCaps { .. }) | Ok(Output::NetPrinter(_)) => {}
        }
    }

    // ------------------------------------------------------ atalhos

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.busy() || !matches!(self.dialog, Dialog::None) || self.options_open || self.edit.is_some() || self.extract.is_some() || self.annot.is_some() {
            return;
        }
        let typing = ctx.wants_keyboard_input();
        let (cmd, shift) = (Modifiers::COMMAND, Modifiers::COMMAND | Modifiers::SHIFT);
        let consume = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        if consume(cmd, Key::O) {
            self.pick_import(ctx);
        } else if consume(shift, Key::S) {
            self.save_pdf(ctx, Scope::Selected);
        } else if consume(cmd, Key::S) {
            self.save_pdf(ctx, Scope::All);
        } else if consume(cmd, Key::P) {
            let def = self.profiles.default_print().map(|p| p.id.clone());
            self.open_print(ctx, def);
        } else if consume(shift, Key::Z) || consume(cmd, Key::Y) {
            if self.ws.redo() {
                self.toasts.info("Refeito");
            }
        } else if consume(cmd, Key::Z) {
            if self.ws.undo() {
                self.toasts.info("Desfeito");
            }
        } else if !typing && (consume(cmd, Key::C) || ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)))) {
            if !self.copy_selection(ctx) {
                if let Some(&i) = self.ws.selected_indices().last() {
                    self.copy_page_text(ctx, i);
                }
            }
        } else if consume(cmd, Key::A) && !typing {
            if self.view == ViewMode::Reader {
                let i = self.reader_current.min(self.ws.len().saturating_sub(1));
                if let Some(page) = self.ws.pages.get(i).cloned() {
                    let t = self.page_text_now(&page);
                    if !t.chars.is_empty() {
                        self.sel = Some(TextSel { uid: page.uid, anchor: 0, head: t.chars.len() - 1 });
                    }
                }
            } else {
                self.ws.select_all();
            }
        } else if !typing && consume(Modifiers::NONE, Key::Delete) {
            self.ws.delete_selected();
        } else if consume(cmd, Key::ArrowUp) || consume(cmd, Key::ArrowLeft) {
            self.ws.shift(-1);
        } else if consume(cmd, Key::ArrowDown) || consume(cmd, Key::ArrowRight) {
            self.ws.shift(1);
        } else if consume(cmd, Key::D) {
            self.apply_image_op(ctx, ImageOp::Deskew);
        } else if self.view != ViewMode::Reader && !typing {
            let sel = self.ws.selected_indices();
            let cur = sel.last().copied();
            let (next, prev) = if self.view == ViewMode::List { (Key::ArrowDown, Key::ArrowUp) } else { (Key::ArrowRight, Key::ArrowLeft) };
            if consume(Modifiers::NONE, next) {
                if let Some(c) = cur {
                    self.ws.select_only((c + 1).min(self.ws.len().saturating_sub(1)));
                } else if !self.ws.is_empty() {
                    self.ws.select_only(0);
                }
            } else if consume(Modifiers::NONE, prev) {
                if let Some(c) = cur {
                    self.ws.select_only(c.saturating_sub(1));
                }
            } else if consume(Modifiers::NONE, Key::Enter) {
                if let Some(c) = cur {
                    let uid = self.ws.pages[c].uid;
                    self.open_reader_at(uid);
                }
            } else if consume(Modifiers::NONE, Key::Escape) {
                self.ws.select_none();
            }
        } else if self.view == ViewMode::Reader && consume(Modifiers::NONE, Key::Escape) {
            if self.sel.take().is_none() {
                self.set_view(ViewMode::Grid);
            }
        }
    }

    // ------------------------------------------------- barra de ferramentas

    fn tool_enabled(&self, t: Tool) -> bool {
        let has = !self.ws.is_empty();
        let has_sel = !self.ws.selected.is_empty();
        let idle = !self.busy();
        let naps2 = self.naps2.is_some();
        match t {
            Tool::Scan => idle,
            Tool::Import => idle && self.pdfium.is_ok(),
            Tool::Print => idle,
            Tool::SavePdf | Tool::SaveImages | Tool::Image | Tool::Rotate | Tool::Clear => idle && has,
            Tool::Email | Tool::Ocr => idle && has && naps2,
            Tool::MoveUp | Tool::MoveDown | Tool::Delete => idle && has_sel,
            Tool::Reorder => idle && self.ws.len() > 1,
            Tool::Sep => true,
        }
    }

    fn tool_tip(t: Tool) -> &'static str {
        match t {
            Tool::Scan => "Digitalizar com o scanner",
            Tool::Import => "Importar PDFs e imagens (Ctrl+O)",
            Tool::Email => "Anexar o PDF a um novo e-mail",
            Tool::Print => "Imprimir (Ctrl+P)",
            Tool::Ocr => "Reconhecer texto e gerar PDF pesquisável",
            Tool::MoveUp => "Mover para cima (Ctrl+↑)",
            Tool::MoveDown => "Mover para baixo (Ctrl+↓)",
            Tool::Delete => "Excluir selecionadas (Del)",
            _ => "",
        }
    }

    /// Ação de um item sem submenu.
    fn tool_action(&mut self, ctx: &egui::Context, t: Tool) {
        let has_sel = !self.ws.selected.is_empty();
        match t {
            Tool::Import => self.pick_import(ctx),
            Tool::Email => self.email(ctx),
            Tool::Ocr => {
                self.dialog = Dialog::Ocr {
                    lang: setting_or("ocr.lang", "por"),
                    scope: if has_sel { Scope::Selected } else { Scope::All },
                }
            }
            Tool::MoveUp => self.ws.shift(-1),
            Tool::MoveDown => self.ws.shift(1),
            Tool::Delete => {
                self.ws.delete_selected();
            }
            Tool::Clear => self.dialog = Dialog::ConfirmClear,
            _ => {}
        }
    }

    /// Conteúdo do submenu de um item com seta.
    fn tool_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, t: Tool) {
        let has_sel = !self.ws.selected.is_empty();
        match t {
            Tool::Scan => self.scan_menu(ui, ctx),
            Tool::Print => self.print_menu(ui, ctx),
            Tool::SavePdf => {
                if widgets::menu_item(ui, icons::FLOPPY_DISK, "Salvar todas (Ctrl+S)").clicked() {
                    self.save_pdf(ctx, Scope::All);
                }
                if widgets::menu_item_enabled(ui, icons::SELECTION, "Salvar selecionadas (Ctrl+Shift+S)", has_sel).clicked() {
                    self.save_pdf(ctx, Scope::Selected);
                }
            }
            Tool::SaveImages => {
                if widgets::menu_item(ui, icons::IMAGES, "Salvar todas…").clicked() {
                    self.dialog = Dialog::SaveImages { fmt: ImageFormat::Png, dpi: 200, scope: Scope::All };
                }
                if widgets::menu_item_enabled(ui, icons::SELECTION, "Salvar selecionadas…", has_sel).clicked() {
                    self.dialog = Dialog::SaveImages { fmt: ImageFormat::Png, dpi: 200, scope: Scope::Selected };
                }
            }
            Tool::Image => {
                let open = |op: ImageOp| Dialog::ImageOp { op, preview: None, preview_for: None };
                if widgets::menu_item(ui, icons::ALIGN_CENTER_HORIZONTAL_SIMPLE, "Endireitar (Ctrl+D)").clicked() {
                    self.apply_image_op(ctx, ImageOp::Deskew);
                }
                ui.separator();
                if widgets::menu_item(ui, icons::SUN_DIM, "Brilho e contraste…").clicked() {
                    self.dialog = open(ImageOp::Adjust { brightness: 0.0, contrast: 0.0 });
                }
                if widgets::menu_item(ui, icons::CROP, "Recortar…").clicked() {
                    self.dialog = open(ImageOp::Crop([0.05, 0.05, 0.05, 0.05]));
                }
                if widgets::menu_item(ui, icons::CIRCLE_HALF, "Preto e branco…").clicked() {
                    self.dialog = open(ImageOp::Threshold(150));
                }
                if widgets::menu_item(ui, icons::SPARKLE, "Nitidez…").clicked() {
                    self.dialog = open(ImageOp::Sharpen(1.0));
                }
                ui.separator();
                if widgets::menu_item(ui, icons::PAINT_BRUSH, "Escala de cinza").clicked() {
                    self.apply_image_op(ctx, ImageOp::Grayscale);
                }
                if widgets::menu_item(ui, icons::SELECTION_INVERSE, "Inverter cores").clicked() {
                    self.apply_image_op(ctx, ImageOp::Invert);
                }
                if widgets::menu_item(ui, icons::FLIP_HORIZONTAL, "Espelhar horizontalmente").clicked() {
                    self.apply_image_op(ctx, ImageOp::FlipH);
                }
                if widgets::menu_item(ui, icons::FLIP_VERTICAL, "Espelhar verticalmente").clicked() {
                    self.apply_image_op(ctx, ImageOp::FlipV);
                }
                ui.separator();
                if widgets::menu_item(ui, icons::ARROW_U_UP_LEFT, "Restaurar original").clicked() {
                    let n = self.ws.restore_originals();
                    self.toasts.info(if n == 0 { "Nenhuma página editada.".to_string() } else { format!("{n} página(s) restaurada(s)") });
                }
            }
            Tool::Rotate => {
                if widgets::menu_item(ui, icons::ARROW_COUNTER_CLOCKWISE, "Girar à esquerda").clicked() {
                    self.ws.rotate(-1);
                }
                if widgets::menu_item(ui, icons::ARROW_CLOCKWISE, "Girar à direita").clicked() {
                    self.ws.rotate(1);
                }
                if widgets::menu_item(ui, icons::ARROWS_CLOCKWISE, "Virar (180°)").clicked() {
                    self.ws.rotate(2);
                }
                ui.separator();
                if widgets::menu_item(ui, icons::ALIGN_CENTER_HORIZONTAL_SIMPLE, "Endireitar").clicked() {
                    self.apply_image_op(ctx, ImageOp::Deskew);
                }
            }
            Tool::Reorder => {
                ui.label(widgets::muted(ui, if has_sel { "Aplica às páginas selecionadas" } else { "Aplica a todas as páginas" }));
                for (icon, label, kind) in [
                    (icons::ROWS, "Intercalar", Reorder::Interleave),
                    (icons::SQUARE_SPLIT_VERTICAL, "Desintercalar", Reorder::Deinterleave),
                    (icons::ROWS, "Intercalar alternado (verso invertido)", Reorder::AltInterleave),
                    (icons::SQUARE_SPLIT_VERTICAL, "Desintercalar alternado", Reorder::AltDeinterleave),
                    (icons::ARROWS_DOWN_UP, "Inverter ordem", Reorder::Reverse),
                ] {
                    if widgets::menu_item(ui, icon, label).clicked() {
                        self.ws.reorder(kind);
                    }
                }
            }
            _ => {}
        }
    }

    fn tool_width(ui: &egui::Ui, t: Tool) -> f32 {
        if t == Tool::Sep {
            return 11.0 + 2.0;
        }
        let (_, label, _, dd) = t.look(&theme::palette(ui.ctx()));
        let w = ui.painter().layout_no_wrap(label.to_owned(), font(12.5), Color32::WHITE).size().x;
        (w + if dd { 24.0 } else { 16.0 }).max(60.0) + 2.0
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let full = ui.max_rect();
        // toda a faixa vazia arrasta a janela (os botões vêm depois e têm prioridade)
        chrome::drag_region(ui, full, "toolbar");

        // canto direito: botões da janela em cima, desfazer/refazer/sobre embaixo
        let cluster_w = 132.0;
        let right = Rect::from_min_max(egui::pos2(full.right() - cluster_w, full.top()), full.max);
        let mut caption = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(right.min, Vec2::new(cluster_w, 36.0)))
                .layout(Layout::right_to_left(Align::Min)),
        );
        chrome::caption_buttons(&mut caption);
        let idle = !self.busy();
        let mut small = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_max(egui::pos2(right.left(), right.bottom() - 36.0), right.max))
                .layout(Layout::right_to_left(Align::Center)),
        );
        small.spacing_mut().item_spacing.x = 0.0;
        small.add_space(6.0);
        if widgets::icon_button_sized(&mut small, icons::INFO, "Sobre o FiPDF", 34.0, Some(p.text_muted)).clicked() {
            self.dialog = Dialog::About;
        }
        let (undo, redo) = if self.annot.is_some() { self.annot_can_undo() } else { (self.ws.can_undo(), self.ws.can_redo()) };
        small.add_enabled_ui(idle && redo, |ui| {
            if widgets::icon_button_sized(ui, icons::ARROW_U_UP_RIGHT, "Refazer (Ctrl+Y)", 34.0, Some(p.text_muted)).clicked() {
                if self.annot.is_some() {
                    self.annot_undo(true);
                } else {
                    self.ws.redo();
                }
            }
        });
        small.add_enabled_ui(idle && undo, |ui| {
            if widgets::icon_button_sized(ui, icons::ARROW_U_UP_LEFT, "Desfazer (Ctrl+Z)", 34.0, Some(p.text_muted)).clicked() {
                if self.annot.is_some() {
                    self.annot_undo(false);
                } else {
                    self.ws.undo();
                }
            }
        });

        // ferramentas: o que não couber vai para "Mais"
        let main = Rect::from_min_max(full.min, egui::pos2(right.left() - 4.0, full.bottom()));
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(main).layout(Layout::left_to_right(Align::Center)));
        let ui = &mut ui;
        ui.set_clip_rect(main.intersect(ui.clip_rect()));
        ui.spacing_mut().item_spacing.x = 2.0;
        let more_w = 64.0;
        let mut used = 0.0;
        let total: f32 = TOOLS.iter().map(|t| Self::tool_width(ui, *t)).sum();
        let mut cut = TOOLS.len();
        if total > main.width() {
            for (i, t) in TOOLS.iter().enumerate() {
                let w = Self::tool_width(ui, *t);
                if used + w > main.width() - more_w {
                    cut = i;
                    break;
                }
                used += w;
            }
        }
        for (i, t) in TOOLS.iter().enumerate().take(cut) {
            if *t == Tool::Sep {
                if i + 1 < cut {
                    widgets::toolbar_separator(ui);
                }
                continue;
            }
            let (icon, label, color, dd) = t.look(&theme::palette(ui.ctx()));
            let enabled = self.tool_enabled(*t);
            let mut r = widgets::toolbar_button(ui, icon, label, color, enabled, dd);
            let tip = Self::tool_tip(*t);
            if !tip.is_empty() {
                r = r.on_hover_text(tip);
            }
            if self.annot.is_some() {
                if r.clicked() {
                    self.annot_tool(&ctx, *t);
                }
            } else if dd {
                egui::Popup::menu(&r).show(|ui| self.tool_menu(ui, &ctx, *t));
            } else if r.clicked() {
                self.tool_action(&ctx, *t);
            }
        }
        if cut < TOOLS.len() {
            let rest: Vec<Tool> = TOOLS[cut..].iter().copied().filter(|t| *t != Tool::Sep).collect();
            if !rest.is_empty() {
                let r = widgets::toolbar_button(ui, icons::DOTS_THREE_OUTLINE, "Mais", p.text_muted, true, false);
                egui::Popup::menu(&r).show(|ui| {
                    for t in rest {
                        let (icon, label, _, dd) = t.look(&p);
                        let enabled = self.tool_enabled(t);
                        if self.annot.is_some() {
                            if widgets::menu_item_enabled(ui, icon, label, enabled).clicked() {
                                self.annot_tool(&ctx, t);
                            }
                        } else if dd {
                            ui.add_enabled_ui(enabled, |ui| {
                                ui.menu_button(format!("{icon}   {label}"), |ui| self.tool_menu(ui, &ctx, t));
                            });
                        } else if widgets::menu_item_enabled(ui, icon, label, enabled).clicked() {
                            self.tool_action(&ctx, t);
                        }
                    }
                });
            }
        }
    }

    // ------------------------------------------------------ barra lateral

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let open = self.sidebar_open;
        // cabeçalho (marca) — também arrasta a janela
        let head = Rect::from_min_size(ui.max_rect().min, Vec2::new(ui.max_rect().width(), TOOLBAR_H));
        chrome::drag_region(ui, head, "sidebar-head");
        let mut hui = ui.new_child(egui::UiBuilder::new().max_rect(head.shrink2(Vec2::new(16.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
        if open {
            let sub = match &self.doc_name {
                Some(n) if !self.ws.is_empty() => format!("{}{n}", if self.ws.dirty { "• " } else { "" }),
                _ => "Ecossistema FiLume".to_string(),
            };
            filume_ui::brand(&mut hui, self.logo_pdf.as_ref(), "FiPDF", &sub);
        } else if let Some(t) = &self.logo_pdf {
            hui.add_space(4.0);
            hui.add(egui::Image::new((t.id(), Vec2::splat(40.0))));
        }
        ui.allocate_space(Vec2::new(ui.available_width(), TOOLBAR_H));
        ui.add_space(6.0);
        if open {
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                ui.label(RichText::new("Ferramentas").font(font_semibold(13.0)).color(p.text_muted));
            });
            ui.add_space(6.0);
        }
        egui::ScrollArea::vertical().auto_shrink([false, true]).max_height((ui.available_height() - 140.0).max(60.0)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            // ferramentas disponíveis (abrem um painel à direita)
            let tools = [
                (icons::HIGHLIGHT, "Preencher e destacar", "Formulários, textos, marca-texto, setas e desenhos", self.annot.is_some(), 8),
                (icons::ARROWS_MERGE, "Mesclar PDFs", "Juntar vários PDFs e imagens com marcadores", self.merge.is_some(), 0),
                (icons::SCISSORS, "Dividir PDF", "Separar por páginas, tamanho ou marcadores", self.split.is_some(), 1),
                (icons::ARCHIVE, "Comprimir", "Reduzir o tamanho do PDF", self.compress.is_some(), 2),
                (icons::LOCK, "Proteger PDF", "Senha para abrir e permissões", self.protect.is_some(), 3),
                (icons::HIGHLIGHT_OFF, "Tarjar", "Apagar dados sensíveis de verdade", self.redact.is_some(), 4),
                (icons::GIT_COMPARE, "Comparar", "Achar diferenças entre duas versões", self.compare.is_some(), 5),
                (icons::PENCIL, "Editar", "Alterar texto, imagens, desenhos e formulários do PDF", self.edit.is_some(), 6),
                (icons::FILE_EXPORT, "Extrair", "Texto, imagens e desenhos: copiar e colar em outro programa", self.extract.is_some(), 7),
            ];
            let mut clicked = None;
            for (icon, label, desc, active, which) in tools {
                let w = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 44.0), Sense::click());
                let sel = ui.ctx().animate_bool_with_time(resp.id.with("sel"), active, 0.15);
                let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
                let r = rect.shrink2(Vec2::new(12.0, 2.0));
                if sel > 0.0 {
                    ui.painter().rect_filled(r, CornerRadius::same(20), theme::mix(Color32::TRANSPARENT, p.secondary_container, sel));
                }
                if hover > 0.0 {
                    ui.painter().rect_filled(r, CornerRadius::same(20), theme::state_layer(p.text, hover * 0.08));
                }
                let icol = theme::mix(p.text_muted, p.on_secondary_container, sel);
                if open {
                    ui.painter().text(r.left_center() + Vec2::new(22.0, 0.0), Align2::CENTER_CENTER, icon, font(20.0), icol);
                    ui.painter().text(r.left_center() + Vec2::new(46.0, 0.0), Align2::LEFT_CENTER, label, if active { font_semibold(14.0) } else { font(14.0) }, p.text);
                } else {
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, font(21.0), icol);
                }
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("{label} — {desc}")).clicked() {
                    clicked = Some(which);
                }
            }
            let rect = ui.min_rect();
            // outra ferramenta: fecha o editor antes (pede confirmação se houver edições)
            if clicked.is_some_and(|c| c != 6) && self.edit.is_some() {
                self.toggle_edit(&ui.ctx().clone());
                if self.edit.is_some() {
                    clicked = None;
                }
            }
            // outra ferramenta: fecha o Extrair (se não estiver copiando)
            if clicked.is_some_and(|c| c != 7) && self.extract.is_some() {
                if self.extract.as_ref().is_some_and(|e| e.busy()) {
                    self.toasts.info("Aguarde a cópia terminar.");
                    clicked = None;
                } else {
                    self.extract = None;
                }
            }
            if let Some(c) = clicked {
                let ctx = ui.ctx().clone();
                if c != 8 && self.annot.is_some() {
                    // leva o que foi preenchido para a bandeja antes de abrir a outra
                    self.annot_leave(&ctx, annot_ui::After::Side(c));
                } else {
                    self.open_side(&ctx, c);
                }
            }
            if open {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add_space(20.0);
                    ui.label(RichText::new("Próximas").font(font_semibold(13.0)).color(p.text_muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_space(12.0);
                        widgets::chip(ui, "Em breve", p.tertiary_container, p.on_tertiary_container);
                    });
                });
                ui.add_space(4.0);
            } else {
                ui.add_space(6.0);
                let y = ui.cursor().top();
                ui.painter().hline(rect.x_range().shrink(22.0), y, Stroke::new(1.0_f32, p.outline_soft));
                ui.add_space(6.0);
            }
            for (icon, label, desc) in FUTURE_TOOLS {
                let w = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 44.0), Sense::click());
                let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
                let r = rect.shrink2(Vec2::new(12.0, 2.0));
                if hover > 0.0 {
                    ui.painter().rect_filled(r, CornerRadius::same(20), theme::state_layer(p.text, hover * 0.08));
                }
                if open {
                    ui.painter().text(r.left_center() + Vec2::new(22.0, 0.0), Align2::CENTER_CENTER, icon, font(20.0), p.text_muted);
                    ui.painter().text(r.left_center() + Vec2::new(46.0, 0.0), Align2::LEFT_CENTER, label, font(14.0), p.text);
                } else {
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, font(21.0), p.text_muted);
                }
                let resp = resp.on_hover_text(format!("{label} — {desc}\nEm breve"));
                if resp.clicked() {
                    self.toasts.info(format!("{label}: ferramenta prevista para as próximas versões."));
                }
            }
        });
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add_space(12.0);
            let row = |ui: &mut egui::Ui, icon: &str, label: &str| -> egui::Response {
                let w = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 44.0), Sense::click());
                let r = rect.shrink2(Vec2::new(12.0, 2.0));
                let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
                if hover > 0.0 {
                    ui.painter().rect_filled(r, CornerRadius::same(20), theme::state_layer(p.text, hover * 0.08));
                }
                if open {
                    ui.painter().text(r.left_center() + Vec2::new(22.0, 0.0), Align2::CENTER_CENTER, icon, font(20.0), p.text_muted);
                    ui.painter().text(r.left_center() + Vec2::new(46.0, 0.0), Align2::LEFT_CENTER, label, font(14.0), p.text);
                } else {
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, font(21.0), p.text_muted);
                }
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if open {
                    resp
                } else {
                    resp.on_hover_text(label)
                }
            };
            let (icon, label) = if open { (icons::SIDEBAR_SIMPLE, "Recolher painel") } else { (icons::SIDEBAR_SIMPLE, "Expandir painel") };
            if row(ui, icon, label).clicked() {
                self.sidebar_open = !self.sidebar_open;
                let _ = core::settings::set_bool("pdf.sidebar_open", self.sidebar_open);
            }
            if row(ui, icons::GEAR_SIX, "Opções").clicked() {
                self.options_open = true;
            }
            if row(ui, icons::HOUSE, "Abrir FiLume").clicked() {
                self.open_hub();
            }
        });
    }

    /// Abre (ou fecha) uma ferramenta da barra lateral.
    pub(crate) fn open_side(&mut self, ctx: &egui::Context, which: usize) {
        match which {
            0 => self.toggle_merge(ctx),
            1 => self.toggle_split(ctx),
            2 => self.toggle_compress(),
            3 => self.toggle_protect(),
            4 => self.toggle_redact(),
            5 => self.toggle_compare(),
            6 => self.toggle_edit(ctx),
            7 => self.toggle_extract(ctx),
            _ => self.toggle_annot(ctx),
        }
    }

    // ------------------------------------------------------ miniaturas

    fn bucket(px: f32) -> u32 {
        [128u32, 160, 256, 384, 512, 768].into_iter().find(|&b| b as f32 >= px).unwrap_or(768)
    }

    fn texture_for(&mut self, page: &doc::Page, px: u32) -> Option<egui::TextureHandle> {
        let key = ThumbKey { content: page.content, rotation: page.rotation, px };
        let frame = self.frame;
        if let Some(e) = self.cache.get_mut(&key) {
            e.used = frame;
            return Some(e.tex.clone());
        }
        self.thumbs.request(key, &page.source);
        // Enquanto carrega, usa qualquer resolução já disponível.
        self.cache
            .iter_mut()
            .filter(|(k, _)| k.content == page.content && k.rotation == page.rotation)
            .max_by_key(|(k, _)| k.px)
            .map(|(_, e)| {
                e.used = frame;
                e.tex.clone()
            })
    }

    fn cpu_thumb(&self, page: &doc::Page) -> Option<Arc<core::Image>> {
        self.cache
            .iter()
            .filter(|(k, e)| k.content == page.content && k.rotation == page.rotation && e.img.is_some())
            .max_by_key(|(k, _)| k.px)
            .and_then(|(_, e)| e.img.clone())
    }

    fn receive_thumbs(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        for (key, res) in self.thumbs.poll() {
            match res {
                Ok(img) => {
                    let tex = filume_ui::texture(ctx, &format!("thumb-{}-{}-{}", key.content, key.rotation, key.px), &img);
                    let img = (key.px <= 512).then(|| Arc::new(img));
                    self.cache.insert(key, CacheEntry { tex, img, used: self.frame });
                }
                Err(e) => self.toasts.error(format!("Falha ao renderizar página: {e}")),
            }
        }
        for (key, text) in self.text_loader.poll() {
            self.texts.insert(key, Arc::new(text));
        }
        // Libera páginas grandes fora da tela e miniaturas de páginas excluídas.
        if self.frame % 30 == 0 {
            let frame = self.frame;
            self.cache.retain(|k, e| k.px <= 512 || frame - e.used < 90);
            if self.cache.len() > 600 {
                let alive: std::collections::HashSet<u64> = self.ws.pages.iter().map(|p| p.content).collect();
                self.cache.retain(|k, _| alive.contains(&k.content));
                self.texts.retain(|k, _| alive.contains(&k.content));
            }
        }
    }

    /// Texto da página (carregado em segundo plano; `None` enquanto carrega).
    fn page_text(&mut self, page: &doc::Page) -> Option<Arc<PageText>> {
        let key = TextKey { content: page.content, rotation: page.rotation };
        if let Some(t) = self.texts.get(&key) {
            return Some(t.clone());
        }
        if matches!(page.source, Source::Image { .. }) {
            let t = Arc::new(PageText { chars: Vec::new() });
            self.texts.insert(key, t.clone());
            return Some(t);
        }
        self.text_loader.request(key, &page.source);
        None
    }

    /// Texto da página agora (carrega de forma síncrona se preciso).
    fn page_text_now(&mut self, page: &doc::Page) -> Arc<PageText> {
        if let Some(t) = self.page_text(page) {
            return t;
        }
        let chars = match &page.source {
            Source::Pdf { doc, index } => doc.page_text(*index).unwrap_or_default(),
            Source::Image { .. } => Vec::new(),
        };
        let chars = chars.into_iter().map(|c| core::TextChar { ch: c.ch, rect: c.rect.map(|r| jobs::rotate_rect(r, page.rotation)) }).collect();
        let t = Arc::new(PageText { chars });
        self.texts.insert(TextKey { content: page.content, rotation: page.rotation }, t.clone());
        t
    }

    fn copy_selection(&mut self, ctx: &egui::Context) -> bool {
        let Some(sel) = self.sel else { return false };
        let Some(i) = self.ws.index_of(sel.uid) else { return false };
        let page = self.ws.pages[i].clone();
        let t = self.page_text_now(&page);
        let text = t.slice(sel.anchor, sel.head);
        if text.trim().is_empty() {
            return false;
        }
        ctx.copy_text(text);
        self.toasts.info("Texto copiado");
        true
    }

    fn copy_page_text(&mut self, ctx: &egui::Context, i: usize) {
        let page = self.ws.pages[i].clone();
        let t = self.page_text_now(&page);
        if t.has_text() {
            ctx.copy_text(t.all());
            self.toasts.info(format!("Texto da página {} copiado", i + 1));
        } else {
            self.toasts.info("Esta página não tem texto. Salve o PDF com OCR para torná-la pesquisável.");
        }
    }

    fn open_reader_at(&mut self, uid: u64) {
        self.view = ViewMode::Reader;
        self.reader_jump = Some(uid);
    }

    fn empty_state(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let avail = ui.available_height();
        let zone_h = (avail - 80.0).clamp(260.0, 470.0);
        ui.add_space(((avail - zone_h - 64.0) / 2.0).max(0.0));
        let r = widgets::drop_zone(
            ui,
            zone_h,
            "Solte arquivos aqui",
            "PDFs e imagens viram páginas na bandeja. PDFs abertos no FiPDF aparecem no modo de leitura, com texto selecionável.",
        );
        if r.clicked() && !self.busy() {
            self.pick_import(&ctx);
        }
        let bw = 330.0;
        ui.add_space(8.0);
        ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 44.0), Layout::left_to_right(Align::Center), |ui| {
            ui.add_space(((ui.available_width() - bw) / 2.0).max(0.0));
            if widgets::button_enabled(ui, BtnKind::Tonal, Some(icons::SCAN), "Digitalizar", !self.busy()).clicked() {
                self.scan_with(&ctx, None);
            }
            if widgets::button_enabled(ui, BtnKind::Filled, Some(icons::FOLDER_OPEN), "Importar arquivos", !self.busy()).clicked() {
                self.pick_import(&ctx);
            }
        });
    }

    fn page_menu(&mut self, ui: &mut egui::Ui, i: usize, uid: u64, action: &mut Option<Box<dyn FnOnce(&mut PdfApp)>>) {
        if !self.ws.is_selected(uid) {
            self.ws.select_only(i);
        }
        if widgets::menu_item(ui, icons::BOOK_READER, "Ler (modo de leitura)").clicked() {
            *action = Some(Box::new(move |a: &mut PdfApp| a.open_reader_at(uid)));
        }
        if widgets::menu_item(ui, icons::COPY, "Copiar texto da página").clicked() {
            *action = Some(Box::new(move |a: &mut PdfApp| {
                let ctx = a.ctx_handle();
                a.copy_page_text(&ctx, i)
            }));
        }
        ui.separator();
        if widgets::menu_item(ui, icons::ARROW_COUNTER_CLOCKWISE, "Girar à esquerda").clicked() {
            *action = Some(Box::new(|a: &mut PdfApp| a.ws.rotate(-1)));
        }
        if widgets::menu_item(ui, icons::ARROW_CLOCKWISE, "Girar à direita").clicked() {
            *action = Some(Box::new(|a: &mut PdfApp| a.ws.rotate(1)));
        }
        if widgets::menu_item(ui, icons::ALIGN_CENTER_HORIZONTAL_SIMPLE, "Endireitar").clicked() {
            *action = Some(Box::new(|a: &mut PdfApp| {
                let ctx = a.ctx_handle();
                a.apply_image_op(&ctx, ImageOp::Deskew)
            }));
        }
        if widgets::menu_item(ui, icons::ARROW_UP, "Mover acima").clicked() {
            *action = Some(Box::new(|a: &mut PdfApp| a.ws.shift(-1)));
        }
        if widgets::menu_item(ui, icons::ARROW_DOWN, "Mover abaixo").clicked() {
            *action = Some(Box::new(|a: &mut PdfApp| a.ws.shift(1)));
        }
        ui.separator();
        if widgets::menu_item(ui, icons::TRASH, "Excluir").clicked() {
            *action = Some(Box::new(|a: &mut PdfApp| {
                a.ws.delete_selected();
            }));
        }
    }

    fn ctx_handle(&self) -> egui::Context {
        self.egui_ctx.clone()
    }

    /// Grade ou lista de páginas (seleção, menu, arrastar para reordenar).
    fn pages_view(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let list = self.view == ViewMode::List;
        let ts = self.thumb_size;
        let row_h = (ts * 0.42).clamp(56.0, 170.0);
        let thumb_px = if list { row_h - 14.0 } else { ts };
        let px = Self::bucket(thumb_px * ctx.pixels_per_point());
        let gap = if list { 4.0 } else { 14.0 };
        let pointer = ctx.input(|i| i.pointer.interact_pos());
        let released = ctx.input(|i| i.pointer.any_released());

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let avail = ui.available_width();
            let cell = if list { Vec2::new(avail - 24.0, row_h) } else { Vec2::new(ts + 20.0, ts + 46.0) };
            let cols = if list { 1 } else { (((avail - 24.0 + gap) / (cell.x + gap)).floor() as usize).max(1) };
            let rows = self.ws.len().div_ceil(cols);
            let total_w = cols as f32 * (cell.x + gap) - gap;
            let left_pad = ((avail - total_w) / 2.0).max(0.0);
            let total_h = rows as f32 * (cell.y + gap) + 24.0;
            let (area, bg) = ui.allocate_exact_size(Vec2::new(avail, total_h.max(ui.available_height())), Sense::click());
            let origin = area.min + Vec2::new(left_pad, 8.0);
            let cell_rect = |i: usize| {
                let (r, c) = (i / cols, i % cols);
                Rect::from_min_size(origin + Vec2::new(c as f32 * (cell.x + gap), r as f32 * (cell.y + gap)), cell)
            };

            let mut clicked: Option<(usize, Modifiers)> = None;
            let mut dbl: Option<usize> = None;
            let mut drag_start: Option<usize> = None;
            let mut context_action: Option<Box<dyn FnOnce(&mut PdfApp)>> = None;

            let n = self.ws.len();
            for i in 0..n {
                let rect = cell_rect(i);
                if !ui.is_rect_visible(rect.expand(cell.y)) {
                    continue;
                }
                let page = self.ws.pages[i].clone();
                let resp = ui.interact(rect, egui::Id::new(("page", page.uid)), Sense::click_and_drag());
                if resp.clicked() {
                    clicked = Some((i, ctx.input(|inp| inp.modifiers)));
                }
                if resp.double_clicked() {
                    dbl = Some(i);
                }
                if resp.drag_started() {
                    drag_start = Some(i);
                }
                resp.context_menu(|ui| self.page_menu(ui, i, page.uid, &mut context_action));

                let selected = self.ws.is_selected(page.uid);
                let hover = ctx.animate_bool_with_time(resp.id, resp.hovered(), 0.12);
                let sel_t = ctx.animate_bool_with_time(resp.id.with("sel"), selected, 0.14);
                let painter = ui.painter();
                let radius = CornerRadius::same(if list { 18 } else { 20 });
                if sel_t > 0.0 {
                    painter.rect_filled(rect, radius, theme::mix(Color32::TRANSPARENT, p.secondary_container, sel_t));
                }
                if hover > 0.0 {
                    painter.rect_filled(rect, radius, theme::state_layer(p.text, hover * 0.06));
                }
                if sel_t > 0.0 {
                    painter.rect_stroke(rect, radius, Stroke::new(2.0_f32, theme::mix(Color32::TRANSPARENT, p.primary, sel_t)), StrokeKind::Inside);
                }
                let img_area = if list {
                    Rect::from_min_size(rect.min + Vec2::new(10.0, 7.0), Vec2::new(thumb_px * 0.85, thumb_px))
                } else {
                    Rect::from_min_size(rect.min + Vec2::new(10.0, 10.0), Vec2::splat(ts))
                };
                let aspect = page.aspect();
                let (bw, bh) = (img_area.width(), img_area.height());
                let (w, h) = if aspect >= bw / bh { (bw, bw / aspect) } else { (bh * aspect, bh) };
                let page_rect = Rect::from_center_size(img_area.center(), Vec2::new(w, h));
                painter.rect_filled(page_rect.translate(Vec2::new(0.0, 3.0)).expand(1.5), CornerRadius::same(4), Color32::from_black_alpha(if p.dark { 90 } else { 30 }));
                match self.texture_for(&page, px) {
                    Some(tex) => {
                        painter.image(tex.id(), page_rect, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                    }
                    None => {
                        painter.rect_filled(page_rect, CornerRadius::same(3), if p.dark { Color32::from_gray(225) } else { Color32::WHITE });
                        let t = ctx.input(|i| i.time) as f32;
                        let a = ((t * 3.0 + i as f32 * 0.4).sin() * 0.5 + 0.5) * 40.0 + 20.0;
                        painter.rect_filled(page_rect.shrink(w.min(h) * 0.18), CornerRadius::same(3), Color32::from_black_alpha(a as u8));
                        ctx.request_repaint();
                    }
                }
                painter.rect_stroke(page_rect, CornerRadius::same(2), Stroke::new(1.0_f32, Color32::from_black_alpha(60)), StrokeKind::Outside);
                let tcol = if selected { p.on_secondary_container } else { p.text };
                if list {
                    let x = img_area.right() + 16.0;
                    let cy = rect.center().y;
                    painter.text(egui::pos2(x, cy - 10.0), Align2::LEFT_CENTER, format!("Página {}", i + 1), font_semibold(14.5), tcol);
                    painter.text(egui::pos2(x, cy + 11.0), Align2::LEFT_CENTER, &*page.label, font(12.5), p.text_muted);
                    let (wpt, hpt) = page.source.size_pt();
                    let (wpt, hpt) = if page.rotation % 2 == 1 { (hpt, wpt) } else { (wpt, hpt) };
                    let dims = format!("{:.0} × {:.0} mm", wpt / 72.0 * 25.4, hpt / 72.0 * 25.4);
                    let mut rx = rect.right() - 18.0;
                    let g = painter.layout_no_wrap(dims, font(12.5), p.text_muted);
                    painter.galley(egui::pos2(rx - g.size().x, cy - g.size().y / 2.0), g.clone(), p.text_muted);
                    rx -= g.size().x + 14.0;
                    if page.is_edited() {
                        painter.text(egui::pos2(rx, cy), Align2::RIGHT_CENTER, icons::MAGIC_WAND, font(16.0), p.tertiary);
                        rx -= 24.0;
                    }
                    if page.rotation != 0 {
                        painter.text(egui::pos2(rx, cy), Align2::RIGHT_CENTER, icons::ARROW_CLOCKWISE, font(15.0), p.primary);
                    }
                } else {
                    let label_y = rect.bottom() - 18.0;
                    painter.text(egui::pos2(rect.center().x, label_y), Align2::CENTER_CENTER, format!("{}", i + 1), font_semibold(13.0), if selected { tcol } else { p.text_muted });
                    if page.is_edited() {
                        painter.text(egui::pos2(page_rect.right() - 2.0, page_rect.top() + 2.0), Align2::RIGHT_TOP, icons::MAGIC_WAND, font(14.0), p.tertiary);
                    }
                    if page.rotation != 0 {
                        painter.text(egui::pos2(page_rect.left() + 3.0, page_rect.top() + 2.0), Align2::LEFT_TOP, icons::ARROW_CLOCKWISE, font(13.0), p.primary);
                    }
                }
                resp.on_hover_text(format!("Página {} · {}", i + 1, page.label));
            }

            if let Some(f) = context_action {
                f(self);
            }
            if let Some((i, m)) = clicked {
                if m.command {
                    self.ws.toggle(i);
                } else if m.shift {
                    self.ws.select_range(i, false);
                } else {
                    self.ws.select_only(i);
                }
            } else if bg.clicked() {
                self.ws.select_none();
            }
            if let Some(i) = dbl {
                let uid = self.ws.pages[i].uid;
                self.open_reader_at(uid);
            }
            if let Some(i) = drag_start {
                if !self.ws.is_selected(self.ws.pages[i].uid) {
                    self.ws.select_only(i);
                }
                self.drag = Some(Drag { moving: self.ws.selected_indices(), insert_at: None });
            }

            // arrastar para reordenar
            if let (Some(drag), Some(pos)) = (&mut self.drag, pointer) {
                if n > 0 {
                    let mut best: Option<(f32, usize)> = None;
                    for i in 0..n {
                        let d = cell_rect(i).center().distance_sq(pos);
                        if best.is_none_or(|(bd, _)| d < bd) {
                            best = Some((d, i));
                        }
                    }
                    if let Some((_, i)) = best {
                        let r = cell_rect(i);
                        let after = if list { pos.y > r.center().y } else { pos.x > r.center().x };
                        let at = if after { i + 1 } else { i };
                        drag.insert_at = Some(at);
                        let stroke = Stroke::new(4.0_f32, p.primary);
                        if list {
                            let y = if at < n { cell_rect(at).top() - gap / 2.0 } else { cell_rect(n - 1).bottom() + gap / 2.0 };
                            ui.painter().line_segment([egui::pos2(r.left() + 8.0, y), egui::pos2(r.right() - 8.0, y)], stroke);
                        } else {
                            let (x, rr) = if at < n { (cell_rect(at).left() - gap / 2.0, cell_rect(at)) } else { (cell_rect(n - 1).right() + gap / 2.0, cell_rect(n - 1)) };
                            ui.painter().line_segment([egui::pos2(x, rr.top() + 6.0), egui::pos2(x, rr.bottom() - 6.0)], stroke);
                        }
                    }
                }
                let badge = Rect::from_center_size(pos + Vec2::new(24.0, 24.0), Vec2::new(52.0, 32.0));
                let lp = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("drag-ghost")));
                lp.rect_filled(badge, CornerRadius::same(16), p.primary);
                lp.text(badge.center(), Align2::CENTER_CENTER, format!("{} {}", icons::FILES, drag.moving.len()), font_semibold(13.0), p.on_primary);
                let clip = ui.clip_rect();
                if pos.y < clip.top() + 40.0 {
                    ui.scroll_with_delta(Vec2::new(0.0, 12.0));
                } else if pos.y > clip.bottom() - 40.0 {
                    ui.scroll_with_delta(Vec2::new(0.0, -12.0));
                }
                ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            }
        });

        if released {
            if let Some(drag) = self.drag.take() {
                if let Some(at) = drag.insert_at {
                    self.ws.move_to(&drag.moving, at);
                }
            }
        }
    }

    // ------------------------------------------- barra superior do conteúdo

    fn set_view(&mut self, v: ViewMode) {
        self.view = v;
        self.sel = None;
        match v {
            ViewMode::Grid => {
                let _ = core::settings::set("pdf.view", "grid");
            }
            ViewMode::List => {
                let _ = core::settings::set("pdf.view", "list");
            }
            ViewMode::Reader => {
                // ao entrar na leitura, começa pela página selecionada
                if let Some(&i) = self.ws.selected_indices().first() {
                    self.reader_jump = Some(self.ws.pages[i].uid);
                }
            }
        }
    }

    /// Modo de visualização (grade/lista/leitura) e zoom, na barra do topo.
    fn content_bar(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let reader = self.view == ViewMode::Reader;
        ui.horizontal(|ui| {
            ui.set_height(48.0);
            let mut v = self.view;
            if widgets::segmented_icons(
                ui,
                &mut v,
                &[
                    (ViewMode::Grid, icons::SQUARES_FOUR, "Páginas (grade)"),
                    (ViewMode::List, icons::LIST_BULLETS, "Lista"),
                    (ViewMode::Reader, icons::BOOK_READER, "Leitura (texto selecionável)"),
                ],
            ) {
                self.set_view(v);
            }
            ui.add_space(10.0);
            if reader {
                let n = self.ws.len();
                if widgets::icon_button_sized(ui, icons::CARET_UP, "Página anterior (PgUp)", 40.0, Some(p.text)).clicked() && n > 0 {
                    let i = self.reader_current.saturating_sub(1);
                    self.reader_jump = Some(self.ws.pages[i].uid);
                }
                ui.label(RichText::new(format!("{} / {n}", (self.reader_current + 1).min(n))).font(font_semibold(14.0)));
                if widgets::icon_button_sized(ui, icons::CARET_DOWN, "Próxima página (PgDn)", 40.0, Some(p.text)).clicked() && n > 0 {
                    let i = (self.reader_current + 1).min(n - 1);
                    self.reader_jump = Some(self.ws.pages[i].uid);
                }
                ui.add_space(8.0);
            }
            let (val, range, step): (&mut f32, std::ops::RangeInclusive<f32>, f32) =
                if reader { (&mut self.reader_zoom, 0.4..=3.0, 0.2) } else { (&mut self.thumb_size, 90.0..=420.0, 30.0) };
            let old = *val;
            if widgets::icon_button_sized(ui, icons::MAGNIFYING_GLASS_MINUS, "Diminuir", 40.0, Some(p.text)).clicked() {
                *val = (*val - step).max(*range.start());
            }
            let label_w = if reader { 52.0 } else { 0.0 };
            let w = (ui.available_width() - 48.0 - label_w).max(80.0);
            widgets::slider(ui, val, range.clone(), w);
            if widgets::icon_button_sized(ui, icons::MAGNIFYING_GLASS_PLUS, "Aumentar", 40.0, Some(p.text)).clicked() {
                *val = (*val + step).min(*range.end());
            }
            if reader {
                ui.label(RichText::new(format!("{:.0}%", *val * 100.0)).color(p.text_muted));
            }
            if (old - *val).abs() > 0.001 {
                let (k, v) = if reader { ("pdf.reader_zoom", format!("{:.2}", *val)) } else { ("pdf.thumb_size", format!("{:.0}", *val)) };
                let _ = core::settings::set(k, &v);
            }
        });
    }

    // ------------------------------------------------------ modo de leitura

    fn reader_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let n = self.ws.len();
        // PgUp/PgDn e Ctrl+roda (zoom)
        if !ctx.wants_keyboard_input() && matches!(self.dialog, Dialog::None) && n > 0 {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::PageDown)) {
                self.reader_jump = Some(self.ws.pages[(self.reader_current + 1).min(n - 1)].uid);
            }
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::PageUp)) {
                self.reader_jump = Some(self.ws.pages[self.reader_current.saturating_sub(1)].uid);
            }
        }
        let zoom_delta = ctx.input(|i| if i.modifiers.command { i.raw_scroll_delta.y } else { 0.0 });
        if zoom_delta != 0.0 && ui.rect_contains_pointer(ui.max_rect()) {
            self.reader_zoom = (self.reader_zoom * (1.0 + zoom_delta * 0.0015)).clamp(0.4, 3.0);
        }
        let pointer = ctx.input(|i| i.pointer.interact_pos());
        let jump = self.reader_jump.take();
        let mut scroll = egui::ScrollArea::both().id_salt("reader").auto_shrink([false, false]);
        if zoom_delta != 0.0 {
            scroll = scroll.scroll_source(egui::scroll_area::ScrollSource { mouse_wheel: false, ..Default::default() });
        }
        scroll.show(ui, |ui| {
            let avail = ui.available_width();
            let base_w = (avail - 48.0).clamp(200.0, 880.0);
            let page_w = base_w * self.reader_zoom;
            let gap = 18.0;
            let content_w = (page_w + 48.0).max(avail);
            let viewport = ui.clip_rect();
            let mut y = ui.cursor().top() + 12.0;
            let x0 = ui.cursor().left();
            let mut best_center = f32::MAX;
            let mut press: Option<(u64, usize, bool)> = None;
            let mut menu_action: Option<u8> = None;
            for i in 0..n {
                let page = self.ws.pages[i].clone();
                let aspect = page.aspect().max(0.05);
                let h = page_w / aspect;
                let rect = Rect::from_min_size(egui::pos2(x0 + (content_w - page_w) / 2.0, y), Vec2::new(page_w, h));
                y += h + gap;
                if Some(page.uid) == jump {
                    ui.scroll_to_rect(rect.with_max_y(rect.top() + 10.0).translate(Vec2::new(0.0, -12.0)), Some(Align::Min));
                }
                // página "atual" = a mais perto do centro da área visível
                let d = (rect.center().y.clamp(viewport.top(), viewport.bottom()) - viewport.center().y).abs()
                    + if rect.intersects(viewport) { 0.0 } else { 1e6 };
                if d < best_center {
                    best_center = d;
                    self.reader_current = i;
                }
                if !rect.intersects(viewport.expand(h)) {
                    continue;
                }
                let resp = ui.interact(rect, egui::Id::new(("reader-page", page.uid)), Sense::click_and_drag());
                let painter = ui.painter();
                painter.rect_filled(rect.translate(Vec2::new(0.0, 4.0)).expand(2.0), CornerRadius::same(6), Color32::from_black_alpha(if p.dark { 110 } else { 40 }));
                let px = ((page_w.max(h * aspect) * ctx.pixels_per_point()) as u32).clamp(256, 2600).div_ceil(256) * 256;
                match self.texture_for(&page, px) {
                    Some(t) => {
                        ui.painter().image(t.id(), rect, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                    }
                    None => {
                        ui.painter().rect_filled(rect, CornerRadius::same(2), Color32::from_gray(235));
                    }
                }
                if self.ws.is_selected(page.uid) && self.ws.selected.len() < n {
                    ui.painter().rect_stroke(rect.expand(3.0), CornerRadius::same(6), Stroke::new(2.0_f32, p.primary), StrokeKind::Outside);
                }
                // texto: cursor de texto, seleção e cópia
                let text = self.page_text(&page);
                let to_norm = |pos: egui::Pos2| ((pos.x - rect.left()) / rect.width(), (pos.y - rect.top()) / rect.height());
                let mut over_text = false;
                if let (Some(t), Some(pos)) = (&text, pointer) {
                    if rect.contains(pos) {
                        let (nx, ny) = to_norm(pos);
                        over_text = t.chars.iter().any(|c| c.rect.is_some_and(|r| nx >= r[0] - 0.004 && nx <= r[2] + 0.004 && ny >= r[1] - 0.003 && ny <= r[3] + 0.003));
                    }
                }
                let area_tool = self.redact.as_ref().is_some_and(|r| r.tool == redact_ui::Tool::Area);
                if area_tool {
                    self.redact_area_input(ui, &page, rect, &resp);
                }
                if !area_tool && (over_text || self.sel.is_some_and(|s| s.uid == page.uid && resp.dragged())) {
                    ctx.set_cursor_icon(egui::CursorIcon::Text);
                }
                if let (false, Some(t), Some(pos)) = (area_tool, &text, pointer) {
                    if resp.drag_started() {
                        let origin = ctx.input(|i| i.pointer.press_origin()).unwrap_or(pos);
                        if let Some(k) = nearest_char(t, to_norm(origin)) {
                            press = Some((page.uid, k, true));
                        }
                        if let Some(k) = nearest_char(t, to_norm(pos)) {
                            press = press.map(|(u, a, _)| (u, a, true)).or(Some((page.uid, k, true)));
                            self.sel = press.map(|(u, a, _)| TextSel { uid: u, anchor: a, head: k });
                            press = None;
                        }
                    } else if resp.dragged() {
                        if let Some(k) = nearest_char(t, to_norm(pos)) {
                            press = Some((page.uid, k, false));
                        }
                    }
                }
                if resp.clicked() {
                    self.sel = None;
                    self.ws.select_only(i);
                }
                if resp.double_clicked() && !area_tool {
                    // duplo clique seleciona a palavra
                    if let (Some(t), Some(pos)) = (&text, pointer) {
                        if let Some(k) = nearest_char(t, to_norm(pos)) {
                            let (a, b) = word_bounds(t, k);
                            self.sel = Some(TextSel { uid: page.uid, anchor: a, head: b });
                        }
                    }
                }
                if let (Some(sel), Some(t)) = (self.sel, &text) {
                    if sel.uid == page.uid && sel.anchor != sel.head || sel.uid == page.uid && resp.double_clicked() {
                        let (a, b) = (sel.anchor.min(sel.head), sel.anchor.max(sel.head));
                        let hl = theme::mix(Color32::TRANSPARENT, p.primary, 0.35);
                        for r in selection_lines(t, a, b) {
                            let rr = Rect::from_min_max(
                                egui::pos2(rect.left() + r[0] * rect.width(), rect.top() + r[1] * rect.height()),
                                egui::pos2(rect.left() + r[2] * rect.width(), rect.top() + r[3] * rect.height()),
                            )
                            .expand2(Vec2::new(1.0, 2.0));
                            ui.painter().rect_filled(rr, CornerRadius::same(2), hl);
                        }
                    }
                }
                if self.redact.is_some() {
                    self.redact_page_overlay(ui, &page, rect, &resp, text.as_deref());
                }
                let has_sel = self.sel.is_some_and(|s| s.uid == page.uid && s.anchor != s.head);
                let has_text = text.as_ref().is_some_and(|t| t.has_text());
                resp.context_menu(|ui| {
                    if widgets::menu_item_enabled(ui, icons::COPY, "Copiar (Ctrl+C)", has_sel).clicked() {
                        menu_action = Some(1);
                        ui.close();
                    }
                    if widgets::menu_item_enabled(ui, icons::SELECT_ALL, "Selecionar todo o texto da página", has_text).clicked() {
                        menu_action = Some(2);
                        self.reader_current = i;
                        ui.close();
                    }
                    if widgets::menu_item_enabled(ui, icons::CLIPBOARD_TEXT, "Copiar texto da página", has_text).clicked() {
                        menu_action = Some(3);
                        self.reader_current = i;
                        ui.close();
                    }
                    if !has_text {
                        ui.label(widgets::muted(ui, "Sem texto: salve com OCR para torná-la pesquisável."));
                    }
                    ui.separator();
                    if widgets::menu_item(ui, icons::ARROW_CLOCKWISE, "Girar à direita").clicked() {
                        self.ws.select_only(i);
                        self.ws.rotate(1);
                        ui.close();
                    }
                    if widgets::menu_item(ui, icons::ALIGN_CENTER_HORIZONTAL_SIMPLE, "Endireitar").clicked() {
                        self.ws.select_only(i);
                        menu_action = Some(4);
                        ui.close();
                    }
                });
            }
            ui.allocate_rect(Rect::from_min_size(egui::pos2(x0, ui.cursor().top()), Vec2::new(content_w, (y - ui.cursor().top()).max(10.0))), Sense::hover());
            match press {
                Some((uid, k, true)) => self.sel = Some(TextSel { uid, anchor: k, head: k }),
                Some((uid, k, false)) => {
                    if let Some(s) = &mut self.sel {
                        if s.uid == uid {
                            s.head = k;
                        }
                    }
                }
                None => {}
            }
            match menu_action {
                Some(1) => {
                    self.copy_selection(&ctx);
                }
                Some(2) => {
                    let i = self.reader_current;
                    let page = self.ws.pages[i].clone();
                    let t = self.page_text_now(&page);
                    if !t.chars.is_empty() {
                        self.sel = Some(TextSel { uid: page.uid, anchor: 0, head: t.chars.len() - 1 });
                    }
                }
                Some(3) => {
                    let i = self.reader_current;
                    self.copy_page_text(&ctx, i);
                }
                Some(4) => self.apply_image_op(&ctx, ImageOp::Deskew),
                _ => {}
            }
        });
    }

    // ---------------------------------------------------------- diálogos


    fn dialogs(&mut self, ctx: &egui::Context) {
        if matches!(self.dialog, Dialog::None) {
            return;
        }
        let p = theme::palette(ctx);
        let mut dialog = std::mem::replace(&mut self.dialog, Dialog::None);
        let mut keep = true;
        let modal = egui::Modal::new(egui::Id::new("pdf-dialog")).frame(widgets::dialog_frame(&p)).backdrop_color(Color32::from_black_alpha(120)).show(ctx, |ui| {
            match &mut dialog {
                Dialog::None => {}
                Dialog::Print(u) => self.print_dialog(ui, ctx, u, &mut keep),
                Dialog::ScanProfile(e) => self.scan_profile_dialog(ui, ctx, e, &mut keep),
                Dialog::Profiles { kind, selected } => self.profiles_dialog(ui, ctx, kind, selected, &mut keep),
                Dialog::ConfirmClear => {
                    ui.set_width(widgets::modal_width(ctx, 420.0));
                    widgets::dialog_hero(ui, icons::BROOM, p.danger, "Limpar tudo?", "Todas as páginas serão removidas. Você ainda pode desfazer com Ctrl+Z.");
                    widgets::dialog_actions(ui, |ui| {
                        if widgets::button(ui, BtnKind::Danger, Some(icons::TRASH), "Limpar").clicked() {
                            self.ws.clear();
                            self.doc_name = None;
                            keep = false;
                        }
                        if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::ConfirmClose => {
                    ui.set_width(widgets::modal_width(ctx, 460.0));
                    widgets::dialog_hero(ui, icons::WARNING, p.warning, "Salvar alterações?", "Há páginas que ainda não foram salvas em PDF.");
                    widgets::dialog_actions(ui, |ui| {
                        if widgets::button(ui, BtnKind::Filled, Some(icons::FLOPPY_DISK), "Salvar PDF").clicked() {
                            keep = false;
                            self.close_after_save = true;
                            self.save_pdf(ctx, Scope::All);
                        }
                        if widgets::button(ui, BtnKind::Outlined, None, "Descartar").clicked() {
                            keep = false;
                            self.allow_close = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::About => {
                    ui.set_width(widgets::modal_width(ctx, 480.0));
                    ui.horizontal(|ui| {
                        if let Some(t) = &self.logo_pdf {
                            ui.add(egui::Image::new((t.id(), Vec2::splat(64.0))));
                        }
                        ui.vertical(|ui| {
                            ui.label(RichText::new("FiPDF").font(font(26.0)));
                            ui.label(widgets::muted(ui, &format!("FiPDF {}", core::modules::app_version())));
                            ui.label(widgets::muted(ui, "Parte do ecossistema FiLume (file + lume)"));
                        });
                    });
                    ui.add_space(14.0);
                    widgets::tonal_frame(&p).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let line = |ui: &mut egui::Ui, ok: bool, t: &str, d: String| {
                            ui.horizontal(|ui| {
                                let (i, c) = if ok { (icons::CHECK_CIRCLE, p.success) } else { (icons::WARNING_CIRCLE, p.warning) };
                                ui.label(RichText::new(i).color(c));
                                ui.label(RichText::new(t).strong());
                                ui.add(egui::Label::new(widgets::muted(ui, &d)).truncate());
                            });
                        };
                        match &self.pdfium {
                            Ok(path) => line(ui, true, "PDFium", path.display().to_string()),
                            Err(e) => line(ui, false, "PDFium", e.clone()),
                        }
                        match &self.naps2 {
                            Some(path) => line(ui, true, "NAPS2", path.display().to_string()),
                            None => line(ui, false, "NAPS2", "não encontrado (digitalização USB, OCR e e-mail indisponíveis)".into()),
                        }
                    });
                    ui.add_space(10.0);
                    ui.label(widgets::muted(
                        ui,
                        "Núcleo em C++ e interface em Rust. Digitalização, OCR e e-mail via NAPS2 (GPLv2); scanners de rede via eSCL; renderização via PDFium (BSD-3); ícones Tabler (MIT); fonte Inter (OFL).",
                    ));
                    ui.add_space(10.0);
                    ui.label(widgets::muted(ui, "Atalhos: Ctrl+O importar · Ctrl+S salvar · Ctrl+P imprimir · Ctrl+Z/Y desfazer/refazer · Ctrl+D endireitar · Del excluir · Ctrl+↑/↓ mover · Enter visualizar"));
                    widgets::dialog_actions(ui, |ui| {
                        if widgets::button(ui, BtnKind::Filled, None, "Fechar").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Password { paths, input } => {
                    ui.set_width(widgets::modal_width(ctx, 440.0));
                    widgets::dialog_hero(ui, icons::LOCK, p.primary, "PDF protegido", "Digite a senha para abrir:");
                    ui.add_space(6.0);
                    for path in paths.iter() {
                        ui.label(RichText::new(path.file_name().unwrap_or_default().to_string_lossy()).strong());
                    }
                    ui.add_space(8.0);
                    let r = ui.add(egui::TextEdit::singleline(input).password(true).hint_text("Senha").desired_width(f32::INFINITY).margin(Vec2::new(12.0, 10.0)));
                    r.request_focus();
                    widgets::dialog_actions(ui, |ui| {
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        if widgets::button(ui, BtnKind::Filled, Some(icons::LOCK_OPEN), "Abrir").clicked() || enter {
                            let paths = std::mem::take(paths);
                            let pw = std::mem::take(input);
                            keep = false;
                            self.import(ctx, paths, Some(pw));
                        }
                        if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::SaveImages { fmt, dpi, scope } => {
                    ui.set_width(widgets::modal_width(ctx, 460.0));
                    widgets::dialog_hero(ui, icons::IMAGES, p.primary, "Salvar imagens", "Cada página vira um arquivo de imagem.");
                    ui.add_space(14.0);
                    widgets::section_label(ui, "Formato");
                    widgets::segmented(ui, fmt, &[(ImageFormat::Png, "PNG"), (ImageFormat::Jpeg, "JPG"), (ImageFormat::Bmp, "BMP")]);
                    ui.add_space(10.0);
                    widgets::section_label(ui, "Resolução");
                    widgets::segmented(ui, dpi, &[(150u32, "150 dpi"), (200, "200 dpi"), (300, "300 dpi"), (600, "600 dpi")]);
                    ui.add_space(10.0);
                    widgets::section_label(ui, "Páginas");
                    let nsel = self.ws.selected.len();
                    let sel_label = format!("Selecionadas ({nsel})");
                    if nsel > 0 {
                        widgets::segmented(ui, scope, &[(Scope::All, "Todas"), (Scope::Selected, sel_label.as_str())]);
                    } else {
                        *scope = Scope::All;
                        ui.label(widgets::muted(ui, "Todas as páginas"));
                    }
                    widgets::dialog_actions(ui, |ui| {
                        if widgets::button(ui, BtnKind::Filled, Some(icons::FOLDER_OPEN), "Escolher pasta e salvar").clicked() {
                            keep = false;
                            let (f, d, s) = (*fmt, *dpi, *scope);
                            self.save_images(ctx, f, d, s);
                        }
                        if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Ocr { lang, scope } => {
                    ui.set_width(widgets::modal_width(ctx, 480.0));
                    widgets::dialog_hero(ui, icons::TEXT_AA, p.primary, "Reconhecimento de texto (OCR)", "Gera um PDF pesquisável usando o Tesseract do NAPS2.");
                    ui.add_space(14.0);
                    widgets::section_label(ui, "Idioma");
                    let cur = OCR_LANGS.iter().find(|l| l.0 == lang.as_str()).map(|l| l.1).unwrap_or("?");
                    egui::ComboBox::from_id_salt("ocr-lang").width(240.0).selected_text(cur).show_ui(ui, |ui| {
                        for (code, name) in OCR_LANGS {
                            ui.selectable_value(lang, code.to_string(), name);
                        }
                    });
                    ui.add_space(10.0);
                    widgets::section_label(ui, "Páginas");
                    let nsel = self.ws.selected.len();
                    let sel_label = format!("Selecionadas ({nsel})");
                    if nsel > 0 {
                        widgets::segmented(ui, scope, &[(Scope::All, "Todas"), (Scope::Selected, sel_label.as_str())]);
                    } else {
                        *scope = Scope::All;
                        ui.label(widgets::muted(ui, "Todas as páginas"));
                    }
                    ui.add_space(8.0);
                    let installed = core::naps2::ocr_installed(lang);
                    if installed {
                        ui.label(widgets::muted(ui, "Pacote do idioma instalado: funciona sem internet."));
                    } else {
                        ui.label(widgets::muted(ui, "Na primeira vez, baixe o pacote do idioma (requer internet)."));
                    }
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        if !installed && widgets::button_small(ui, BtnKind::Text, Some(icons::DOWNLOAD_SIMPLE), "Baixar idioma").clicked() {
                            let comp = format!("ocr-{lang}");
                            keep = false;
                            self.start(ctx, &format!("Baixando {comp}…"), move || {
                                core::naps2::install(&comp)?;
                                Ok(Output::Installed { component: comp })
                            });
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::button(ui, BtnKind::Filled, Some(icons::TEXT_AA), "Gerar PDF pesquisável").clicked() {
                                keep = false;
                                let _ = core::settings::set("ocr.lang", lang);
                                let (l, s) = (lang.clone(), *scope);
                                self.run_ocr(ctx, l, s);
                            }
                            if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                                keep = false;
                            }
                        });
                    });
                }
                Dialog::ImageOp { op, preview, preview_for } => {
                    ui.set_width(widgets::modal_width(ctx, 580.0));
                    let targets = self.ws.targets();
                    widgets::dialog_hero(ui, icons::MAGIC_WAND, p.primary, op.name(), &format!("Aplicar em {} página(s). Páginas de PDF serão convertidas em imagem.", targets.len()));
                    ui.add_space(14.0);
                    ui.horizontal_top(|ui| {
                        let first = targets.first().map(|&i| self.ws.pages[i].clone());
                        let (prev_rect, _) = ui.allocate_exact_size(Vec2::new(230.0, 270.0), Sense::hover());
                        ui.painter().rect_filled(prev_rect, CornerRadius::same(20), p.surface_highest);
                        if let Some(pg) = &first {
                            if preview_for.as_ref() != Some(op) {
                                if let Some(base) = self.cpu_thumb(pg) {
                                    if let Ok(img) = op.apply(&base, 0) {
                                        *preview = Some(filume_ui::texture(ctx, "op-preview", &img));
                                        *preview_for = Some(*op);
                                    }
                                }
                            }
                            if let Some(t) = preview {
                                let s = t.size_vec2();
                                let scale = ((prev_rect.width() - 24.0) / s.x).min((prev_rect.height() - 24.0) / s.y);
                                let r = Rect::from_center_size(prev_rect.center(), s * scale);
                                ui.painter().image(t.id(), r, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                            }
                        }
                        ui.add_space(14.0);
                        ui.vertical(|ui| {
                            let sw = 260.0;
                            match op {
                                ImageOp::Adjust { brightness, contrast } => {
                                    ui.label(format!("Brilho: {:+.0}", brightness));
                                    widgets::slider(ui, brightness, -100.0..=100.0, sw);
                                    ui.add_space(6.0);
                                    ui.label(format!("Contraste: {:+.0}", contrast));
                                    widgets::slider(ui, contrast, -100.0..=100.0, sw);
                                    *brightness = brightness.round();
                                    *contrast = contrast.round();
                                }
                                ImageOp::Threshold(t) => {
                                    ui.label(format!("Limiar: {t} (mais alto = mais escuro)"));
                                    let mut v = *t as f32;
                                    widgets::slider(ui, &mut v, 1.0..=254.0, sw);
                                    *t = v.round() as u8;
                                }
                                ImageOp::Sharpen(a) => {
                                    ui.label(format!("Intensidade: {:.1}", a));
                                    widgets::slider(ui, a, 0.1..=4.0, sw);
                                    *a = (*a * 10.0).round() / 10.0;
                                }
                                ImageOp::Crop(m) => {
                                    for (k, label) in ["Topo", "Direita", "Base", "Esquerda"].iter().enumerate() {
                                        let mut v = m[k] * 100.0;
                                        ui.label(format!("{label}: {:.0}%", v));
                                        widgets::slider(ui, &mut v, 0.0..=45.0, sw);
                                        m[k] = v.round() / 100.0;
                                    }
                                }
                                _ => {}
                            }
                        });
                    });
                    widgets::dialog_actions(ui, |ui| {
                        if widgets::button(ui, BtnKind::Filled, Some(icons::CHECK), "Aplicar").clicked() {
                            keep = false;
                            let o = *op;
                            self.apply_image_op(ctx, o);
                        }
                        if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                            keep = false;
                        }
                    });
                }
            }
        });
        // com um diálogo sobreposto aberto (escolher dispositivo, excluir), o de baixo fica
        let overlay = self.picker.is_some() || self.confirm_delete.is_some();
        if modal.should_close() && !overlay && !matches!(dialog, Dialog::ConfirmClose) {
            keep = false;
        }
        if keep && matches!(self.dialog, Dialog::None) {
            self.dialog = dialog;
        }
    }

    fn options(&mut self, ctx: &egui::Context) {
        let mut open = self.options_open;
        let mut manage = false;
        filume_ui::options::show(ctx, &mut open, "FiPDF", |ui| {
            let mut q = Self::jpeg_quality() as f32;
            filume_ui::options::option_row(ui, "Qualidade JPEG", "Ao salvar páginas digitalizadas/editadas em PDF", |ui| {
                ui.label(format!("{:.0}", q));
                if widgets::slider(ui, &mut q, 50.0..=100.0, 160.0).changed() {
                    let _ = core::settings::set("pdf.jpeg_quality", &format!("{:.0}", q));
                }
            });
            let mut ocr = core::settings::get_bool("pdf.ocr_on_save", true);
            filume_ui::options::option_row(ui, "Reconhecer texto (OCR) ao salvar", "PDFs salvos ficam pesquisáveis; páginas que já têm texto são mantidas", |ui| {
                if widgets::switch(ui, &mut ocr).changed() {
                    let _ = core::settings::set_bool("pdf.ocr_on_save", ocr);
                }
            });
            let mut confirm = core::settings::get_bool("pdf.confirm_close", true);
            filume_ui::options::option_row(ui, "Avisar ao fechar sem salvar", "Pergunta antes de descartar páginas", |ui| {
                if widgets::switch(ui, &mut confirm).changed() {
                    let _ = core::settings::set_bool("pdf.confirm_close", confirm);
                }
            });
            let mut lang = setting_or("ocr.lang", "por");
            filume_ui::options::option_row(ui, "Idioma do OCR", "Padrão do reconhecimento de texto", |ui| {
                let cur = OCR_LANGS.iter().find(|l| l.0 == lang.as_str()).map(|l| l.1).unwrap_or("?");
                egui::ComboBox::from_id_salt("opt-ocr").width(160.0).selected_text(cur).show_ui(ui, |ui| {
                    for (code, name) in OCR_LANGS {
                        if ui.selectable_value(&mut lang, code.to_string(), name).changed() {
                            let _ = core::settings::set("ocr.lang", code);
                        }
                    }
                });
            });
            filume_ui::options::option_row(ui, "Perfis de digitalização e impressão", "Scanners (WIA, TWAIN, eSCL), impressoras e ajustes salvos", |ui| {
                if widgets::button(ui, BtnKind::Tonal, Some(icons::ID_BADGE), "Gerenciar perfis…").clicked() {
                    manage = true;
                }
            });

            ui.add_space(8.0);
            self.assoc_options(ui);
        });
        if manage {
            open = false;
            self.open_profiles(profiles_ui::ProfileKind::Scan);
        }
        self.options_open = open;
        if !open {
            self.assoc = None;
        }
    }

    /// Seção "Arquivos PDF": aparecer em "Abrir com" e ser o app padrão.
    fn assoc_options(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        ui.label(RichText::new("Arquivos PDF").font(font(13.0)).strong().color(p.primary));
        ui.add_space(4.0);
        if !core::assoc::supported() {
            filume_ui::options::option_row(ui, "Abrir PDFs com o FiPDF", "Disponível no Windows", |_| {});
            return;
        }
        let now = ui.input(|i| i.time);
        // relê a cada 2 s: o usuário pode ter mudado o padrão nas Configurações do Windows
        let st = match self.assoc {
            Some((t, st)) if now - t < 2.0 => st,
            _ => {
                let st = core::assoc::state(&PDF_ASSOC);
                self.assoc = Some((now, st));
                st
            }
        };
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(2));
        let mut on = st.registered;
        filume_ui::options::option_row(ui, "Mostrar em \"Abrir com\"", "O FiPDF aparece no \"Abrir com\" do Explorador e em Aplicativos padrão", |ui| {
            if widgets::switch(ui, &mut on).changed() {
                let r = if on { core::assoc::register(&PDF_ASSOC) } else { core::assoc::unregister(&PDF_ASSOC) };
                let _ = core::settings::set_bool("pdf.assoc", on);
                if let Err(e) = r {
                    self.toasts.error(format!("Não foi possível alterar o registro: {e}"));
                }
                self.assoc = None;
            }
        });
        let (sub, icon, color) = if st.is_default {
            ("O FiPDF é o app padrão para PDFs", icons::CHECK, p.success)
        } else {
            ("O Windows pede que você confirme nas Configurações", icons::INFO, p.text_muted)
        };
        filume_ui::options::option_row(ui, "App padrão para PDFs", sub, |ui| {
            if st.is_default {
                ui.label(RichText::new(format!("{icon}  Padrão")).font(font(13.0)).color(color));
            } else if widgets::button(ui, BtnKind::Tonal, Some(icons::EXTERNAL_LINK), "Definir como padrão…").clicked() {
                if !st.registered || !st.current_exe || !st.current_icon {
                    let _ = core::assoc::register(&PDF_ASSOC);
                    let _ = core::settings::set_bool("pdf.assoc", true);
                }
                match core::assoc::open_settings("FiPDF") {
                    Ok(()) => self.toasts.info("Escolha FiPDF para \".pdf\" e volte aqui."),
                    Err(e) => self.toasts.error(format!("Não foi possível abrir as Configurações: {e}")),
                }
                self.assoc = None;
            }
        });
    }

    fn busy_overlay(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        if self.save_view.is_some() {
            return;
        }
        if job.started.elapsed().as_millis() < 150 {
            ctx.request_repaint();
            return;
        }
        let p = theme::palette(ctx);
        let title = job.title.clone();
        let secs = job.started.elapsed().as_secs();
        let live = self.scan_live.as_ref().map(|l| (l.received.load(std::sync::atomic::Ordering::SeqCst), l.cancel.clone()));
        egui::Modal::new(egui::Id::new("busy")).frame(widgets::dialog_frame(&p)).backdrop_color(Color32::from_black_alpha(100)).show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, 380.0));
            ui.horizontal(|ui| {
                widgets::loading_indicator(ui, 52.0);
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.add_space(4.0);
                    ui.label(RichText::new(&title).font(font(17.0)));
                    ui.label(widgets::muted(ui, &if secs >= 2 { format!("{secs} s") } else { "Aguarde…".into() }));
                    if let Some((n, _)) = &live {
                        if *n > 0 {
                            ui.label(widgets::muted(ui, &format!("{n} página(s) já na bandeja")));
                        }
                    }
                });
            });
            if let Some((_, cancel)) = &live {
                let stopping = cancel.load(std::sync::atomic::Ordering::SeqCst) != 0;
                widgets::dialog_actions(ui, |ui| {
                    let label = if stopping { "Parando…" } else { "Cancelar" };
                    if widgets::button(ui, BtnKind::Text, None, label).clicked() {
                        cancel.store(1, std::sync::atomic::Ordering::SeqCst);
                    }
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        });
    }

    /// Diálogo de salvamento: progresso e, no fim, Abrir / Concluir.
    fn save_dialog(&mut self, ctx: &egui::Context) {
        let Some(view) = &self.save_view else { return };
        let p = theme::palette(ctx);
        let progress = self.job.as_ref().map(|j| j.progress.get());
        let mut close = false;
        let mut open: Option<PathBuf> = None;
        egui::Modal::new(egui::Id::new("save-progress")).frame(widgets::dialog_frame(&p)).backdrop_color(Color32::from_black_alpha(120)).show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, 440.0));
            match &view.done {
                None => {
                    let (frac, step) = progress.unwrap_or((None, String::new()));
                    widgets::dialog_hero(ui, view.icon, p.primary, &view.title, "");
                    ui.add_space(22.0);
                    widgets::linear_progress(ui, frac);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(widgets::muted(ui, if step.is_empty() { "Preparando…" } else { &step }));
                        if let Some(f) = frac {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(format!("{:.0}%", f * 100.0)).font(font_semibold(13.0)).color(p.text_muted));
                            });
                        }
                    });
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                }
                Some(Ok(done)) => {
                    widgets::dialog_hero(ui, icons::CHECK_CIRCLE, p.success, &done.headline, &done.detail);
                    if let Some(note) = &done.note {
                        ui.add_space(14.0);
                        widgets::tonal_frame(&p).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                let ok = note.starts_with("Texto");
                                ui.label(RichText::new(if ok { icons::TEXT_AA } else { icons::INFO }).font(font(18.0)).color(if ok { p.primary } else { p.warning }));
                                ui.label(note.as_str());
                            });
                        });
                    }
                    widgets::dialog_actions(ui, |ui| {
                        if widgets::button(ui, BtnKind::Filled, None, "Concluir").clicked() || ui.input(|i| i.key_pressed(Key::Enter)) {
                            close = true;
                        }
                        if let Some(target) = &done.open {
                            if widgets::button(ui, BtnKind::Tonal, Some(icons::EXTERNAL_LINK), done.open_label).clicked() {
                                open = Some(target.clone());
                                close = true;
                            }
                        }
                    });
                }
                Some(Err(e)) => {
                    widgets::dialog_hero(ui, icons::WARNING_CIRCLE, p.danger, view.fail, e);
                    widgets::dialog_actions(ui, |ui| {
                        if widgets::button(ui, BtnKind::Filled, None, "Fechar").clicked() {
                            close = true;
                        }
                    });
                }
            }
        });
        if let Some(path) = open {
            // abre no app padrão do sistema (pode ser o próprio FiPDF)
            if let Err(e) = core::shell::open(&path) {
                self.toasts.error(e);
            }
        }
        if close {
            self.save_view = None;
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let name = self.doc_name.clone().unwrap_or_else(|| "Sem título".into());
        let t = if self.ws.is_empty() {
            APP_TITLE.to_string()
        } else {
            format!("{}{name} — {APP_TITLE}", if self.ws.dirty { "• " } else { "" })
        };
        if t != self.title_shown {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(t.clone()));
            self.title_shown = t;
        }
    }
}

impl eframe::App for PdfApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        // depois de arrastar para outro programa o Windows fica com a soltura do
        // botão; sem ela o egui acharia que o botão continua pressionado
        if let Some(pos) = self.extract.as_mut().and_then(|e| e.release_pointer.take()) {
            raw.events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: raw.modifiers });
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        chrome::clear_color()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        static FIRST_FRAME: std::sync::Once = std::sync::Once::new();
        FIRST_FRAME.call_once(|| core::perf::mark("primeiro quadro desenhado"));
        chrome::frame(ctx);
        chrome::paint_background(ctx);
        let p = theme::palette(ctx);
        self.handle_job(ctx);
        self.poll_printer_prefetch();
        self.handle_search();
        self.receive_thumbs(ctx);

        // Fechar com alterações não salvas
        let confirm = core::settings::get_bool("pdf.confirm_close", true);
        let pending = self.annot.as_ref().is_some_and(|a| a.changed() || a.busy());
        if ctx.input(|i| i.viewport().close_requested()) && confirm && (self.ws.dirty || pending) && !self.ws.is_empty() && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if pending {
                self.annot_leave(ctx, annot_ui::After::CloseApp);
            } else if matches!(self.dialog, Dialog::None) {
                self.dialog = Dialog::ConfirmClose;
            }
        }

        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            if self.merge.is_some() {
                self.merge_drop(ctx, dropped);
            } else if self.split.is_some() {
                self.split_drop(ctx, dropped);
            } else if self.protect.is_some() {
                self.protect_drop(dropped);
            } else if self.annot.is_some() {
                self.annot_leave(ctx, annot_ui::After::Import(dropped));
            } else if self.compare.is_some() {
                self.compare_drop(dropped);
            } else {
                self.import(ctx, dropped, None);
            }
        }
        self.shortcuts(ctx);

        let clear = egui::Frame::new().fill(Color32::TRANSPARENT);
        egui::SidePanel::left("tools")
            .exact_width(if self.sidebar_open { SIDEBAR_OPEN_W } else { SIDEBAR_CLOSED_W })
            .resizable(false)
            .show_separator_line(false)
            .frame(clear)
            .show(ctx, |ui| self.sidebar(ui));

        egui::TopBottomPanel::top("toolbar")
            .exact_height(TOOLBAR_H)
            .show_separator_line(false)
            .frame(clear)
            .show(ctx, |ui| self.toolbar(ui));

        if self.merge.is_some() {
            egui::SidePanel::right("merge")
                .exact_width(merge_ui::PANEL_W)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                .show(ctx, |ui| self.merge_panel(ui));
        } else if self.split.is_some() {
            egui::SidePanel::right("split")
                .exact_width(split_ui::PANEL_W)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                .show(ctx, |ui| self.split_panel(ui));
        } else if self.compress.is_some() {
            egui::SidePanel::right("compress")
                .exact_width(compress_ui::PANEL_W)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                .show(ctx, |ui| self.compress_panel(ui));
        } else if self.protect.is_some() {
            egui::SidePanel::right("protect")
                .exact_width(protect_ui::PANEL_W)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                .show(ctx, |ui| self.protect_panel(ui));
        } else if self.annot.is_some() {
            egui::SidePanel::right("annot")
                .exact_width(annot_ui::PANEL_W)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                .show(ctx, |ui| self.annot_panel(ui));
        } else if self.redact.is_some() {
            egui::SidePanel::right("redact")
                .exact_width(redact_ui::PANEL_W)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                .show(ctx, |ui| self.redact_panel(ui));
        } else if self.edit.is_some() {
            egui::SidePanel::right("edit")
                .exact_width(edit_ui::PANEL_W)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                .show(ctx, |ui| self.edit_panel(ui));
        } else if self.extract.is_some() {
            egui::SidePanel::right("extract")
                .exact_width(extract_ui::PANEL_W)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                .show(ctx, |ui| self.extract_panel(ui));
        } else if self.compare.is_some() {
            egui::SidePanel::right("compare")
                .exact_width(compare_ui::PANEL_W)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                .show(ctx, |ui| self.compare_panel(ui));
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.layer)
                    .stroke(Stroke::new(1.0_f32, p.outline_soft))
                    .corner_radius(CornerRadius::same(28))
                    .inner_margin(egui::Margin { left: 14, right: 14, top: 10, bottom: 6 })
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        if self.compare.as_ref().is_some_and(|c| c.has_result() || self.ws.is_empty()) {
                            self.compare_view(ui);
                            return;
                        }
                        if self.annot.is_some() {
                            self.annot_view(ui);
                            return;
                        }
                        if self.edit.is_some() {
                            self.edit_view(ui);
                            return;
                        }
                        if self.extract.is_some() {
                            self.extract_view(ui);
                            return;
                        }
                        if !self.ws.is_empty() {
                            self.content_bar(ui);
                            ui.add_space(4.0);
                        }
                        if self.ws.is_empty() {
                            self.empty_state(ui);
                        } else if self.view == ViewMode::Reader {
                            self.reader_ui(ui);
                        } else {
                            self.pages_view(ui);
                        }
                    });
            });

        self.dialogs(ctx);
        self.picker_dialog(ctx);
        self.confirm_delete_dialog(ctx);
        if matches!(self.dialog, Dialog::None) {
            if let Some(d) = self.after_close.take() {
                self.dialog = d;
            }
        }
        self.options(ctx);
        self.save_dialog(ctx);
        self.busy_overlay(ctx);
        if self.merge.is_some() {
            filume_ui::drop_overlay(ctx, "PDFs e imagens entram na lista de arquivos a mesclar.");
        } else if self.split.is_some() {
            filume_ui::drop_overlay(ctx, "Solte um PDF para dividi-lo.");
        } else if self.protect.is_some() {
            filume_ui::drop_overlay(ctx, "Solte um PDF para protegê-lo.");
        } else if self.compare.is_some() {
            filume_ui::drop_overlay(ctx, "Solte dois PDFs: o primeiro é o original, o segundo o revisado.");
        } else if !self.ws.is_empty() {
            filume_ui::drop_overlay(ctx, "PDFs e imagens entram na bandeja, depois das páginas atuais.");
        }
        self.toasts.show(ctx);
        self.update_title(ctx);
    }
}

/// Visualização rápida (um PDF aberto pelo Explorador) ou o FiPDF completo.
enum Root {
    View(viewer::PdfViewer),
    Full(Box<PdfApp>),
}

impl eframe::App for Root {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if let Root::Full(a) = self {
            a.raw_input_hook(ctx, raw);
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        chrome::clear_color()
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        match self {
            Root::Full(a) => a.update(ctx, frame),
            Root::View(v) => {
                v.update(ctx);
                if v.open_full {
                    // só agora carrega o restante do FiPDF
                    let (path, page) = (v.path.clone(), v.current_page());
                    let app = core::perf::timed("abrir o FiPDF completo", || PdfApp::new(ctx, vec![path], Some(page)));
                    let app = PdfApp { start_annot: v.open_annot, ..app };
                    *self = Root::Full(Box::new(app));
                    ctx.request_repaint();
                }
            }
        }
    }
}

fn main() -> eframe::Result<()> {
    filume_ui::install_crash_handler("FiPDF");
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    filume_ui::run(
        filume_ui::WindowSpec {
            app_id: "filume-pdf",
            title: APP_TITLE,
            icon_png: filume_ui::LOGO_PDF_PNG,
            size: [1320.0, 840.0],
            min_size: [900.0, 600.0],
        },
        move |cc| match viewer::wants_viewer(&args) {
            Some(path) => Root::View(viewer::PdfViewer::new(&cc.egui_ctx, path)),
            None => Root::Full(Box::new(PdfApp::new(&cc.egui_ctx, args.into_iter().filter(|a| a.as_os_str() != "--completo").collect(), None))),
        },
    )
}

/// Caractere mais próximo de um ponto normalizado (para seleção de texto).
pub(crate) fn nearest_char(t: &PageText, (x, y): (f32, f32)) -> Option<usize> {
    let mut best: Option<(f32, usize)> = None;
    for (k, c) in t.chars.iter().enumerate() {
        let Some(r) = c.rect else { continue };
        // distância com peso maior no eixo vertical (prioriza a linha)
        let dx = if x < r[0] { r[0] - x } else if x > r[2] { x - r[2] } else { 0.0 };
        let dy = if y < r[1] { r[1] - y } else if y > r[3] { y - r[3] } else { 0.0 };
        let d = dx + dy * 6.0;
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, k));
        }
    }
    best.map(|(_, k)| k)
}

pub(crate) fn word_bounds(t: &PageText, k: usize) -> (usize, usize) {
    let is_word = |i: usize| t.chars.get(i).is_some_and(|c| c.ch.is_alphanumeric() || c.ch == '-' || c.ch == '_');
    if !is_word(k) {
        return (k, k);
    }
    let mut a = k;
    while a > 0 && is_word(a - 1) {
        a -= 1;
    }
    let mut b = k;
    while is_word(b + 1) {
        b += 1;
    }
    (a, b)
}

/// Retângulos da seleção, um por linha de texto (caixas dos caracteres unidas).
pub(crate) fn selection_lines(t: &PageText, a: usize, b: usize) -> Vec<[f32; 4]> {
    let mut out: Vec<[f32; 4]> = Vec::new();
    let end = b.min(t.chars.len().saturating_sub(1));
    for c in t.chars.get(a..=end).unwrap_or(&[]) {
        let Some(r) = c.rect else { continue };
        if c.ch.is_whitespace() || r[3] - r[1] <= 0.0 {
            continue;
        }
        if let Some(cur) = out.last_mut() {
            let overlap = cur[3].min(r[3]) - cur[1].max(r[1]);
            let min_h = (cur[3] - cur[1]).min(r[3] - r[1]).max(1e-4);
            if overlap > 0.4 * min_h && r[0] >= cur[0] - 0.01 {
                *cur = [cur[0].min(r[0]), cur[1].min(r[1]), cur[2].max(r[2]), cur[3].max(r[3])];
                continue;
            }
        }
        out.push(r);
    }
    out
}
