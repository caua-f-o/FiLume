//! Trabalho em segundo plano: miniaturas e tarefas longas (importar, salvar,
//! digitalizar, OCR...). A interface nunca bloqueia esperando o núcleo C++.

use crate::doc::{Page, Source};
use filume_core::{self as core, Image, ImageFormat, Kind, PdfDoc, PdfWriter};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Instant;

// ------------------------------------------------------------- miniaturas

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct ThumbKey {
    pub content: u64,
    pub rotation: u8,
    pub px: u32,
}

struct ThumbJob {
    key: ThumbKey,
    source: Source,
}

pub struct Thumbnailer {
    tx: Sender<ThumbJob>,
    rx: Receiver<(ThumbKey, Result<Image, String>)>,
    pending: HashSet<ThumbKey>,
}

impl Thumbnailer {
    pub fn new(ctx: egui::Context) -> Thumbnailer {
        let (tx, job_rx) = channel::<ThumbJob>();
        let (res_tx, rx) = channel();
        std::thread::Builder::new()
            .name("filume-thumbs".into())
            .spawn(move || {
                while let Ok(first) = job_rx.recv() {
                    // Processa primeiro os pedidos mais recentes (o que está visível agora).
                    let mut batch = vec![first];
                    while let Ok(j) = job_rx.try_recv() {
                        batch.push(j);
                    }
                    for job in batch.into_iter().rev() {
                        let out = render_thumb(&job.source, job.key);
                        if res_tx.send((job.key, out)).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                }
            })
            .expect("thread de miniaturas");
        Thumbnailer { tx, rx, pending: HashSet::new() }
    }

    pub fn request(&mut self, key: ThumbKey, source: &Source) {
        if self.pending.insert(key) {
            let _ = self.tx.send(ThumbJob { key, source: source.clone() });
        }
    }

    pub fn poll(&mut self) -> Vec<(ThumbKey, Result<Image, String>)> {
        let mut out = Vec::new();
        while let Ok(r) = self.rx.try_recv() {
            self.pending.remove(&r.0);
            out.push(r);
        }
        out
    }
}

fn render_thumb(source: &Source, key: ThumbKey) -> Result<Image, String> {
    let base = match source {
        Source::Pdf { doc, index } => doc.render(*index, key.px, key.px)?,
        Source::Image { img, .. } => {
            if img.width() > key.px || img.height() > key.px {
                img.resize_fit(key.px, key.px)?
            } else {
                (**img).clone()
            }
        }
    };
    if key.rotation % 4 == 0 {
        Ok(base)
    } else {
        base.rotate(key.rotation as i32)
    }
}

// ----------------------------------------------------------- tarefas longas

pub enum Output {
    Imported { pages: Vec<Page>, errors: Vec<String>, locked: Vec<PathBuf> },
    SavedPdf { path: PathBuf, pages: usize, ocr: OcrNote },
    SavedImages { dir: PathBuf, count: usize },
    PrintSent { sheets: usize, copies: u32, target: String },
    PrinterCaps { name: String, caps: core::print::Caps },
    NetPrinter(core::print::NetPrinter),
    Emailed,
    Scanned { pages: Vec<Page> },
    Devices { driver: String, devices: Vec<String> },
    NetScanner(core::escl::Device),
    Installed { component: String },
    Edited(Vec<(u64, Source)>),
    Compressed { file: PathBuf, stats: core::compress::Stats, level: &'static str },
    Merged { file: PathBuf, stats: core::merge::Stats },
    Split { dir: PathBuf, stats: core::split::Stats, parts: Vec<core::split::Part> },
    Protected { file: PathBuf, removed: bool, lines: Vec<String> },
    Redacted { file: PathBuf, lines: Vec<String>, leaks: usize },
}

/// Resultado do OCR ao salvar.
#[derive(Clone, Debug, PartialEq)]
pub enum OcrNote {
    /// Desativado nas opções ou nenhuma página precisava.
    NotNeeded,
    /// Texto reconhecido em N páginas.
    Done(usize),
    /// Não foi possível; o PDF foi salvo sem OCR.
    Skipped(String),
}

/// Progresso compartilhado entre a tarefa e a interface.
#[derive(Clone, Default)]
pub struct Progress(Arc<Mutex<(Option<f32>, String)>>);

impl Progress {
    /// `fraction` = None para progresso indeterminado.
    pub fn set(&self, fraction: Option<f32>, step: impl Into<String>) {
        if let Ok(mut g) = self.0.lock() {
            *g = (fraction.map(|f| f.clamp(0.0, 1.0)), step.into());
        }
    }
    pub fn get(&self) -> (Option<f32>, String) {
        self.0.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

pub struct Job {
    pub title: String,
    pub started: Instant,
    pub progress: Progress,
    rx: Receiver<Result<Output, String>>,
}

impl Job {
    pub fn spawn<F>(ctx: &egui::Context, title: impl Into<String>, f: F) -> Job
    where
        F: FnOnce() -> Result<Output, String> + Send + 'static,
    {
        Self::spawn_progress(ctx, title, move |_| f())
    }

    /// Como `spawn`, mas a tarefa informa o progresso.
    pub fn spawn_progress<F>(ctx: &egui::Context, title: impl Into<String>, f: F) -> Job
    where
        F: FnOnce(&Progress) -> Result<Output, String> + Send + 'static,
    {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let progress = Progress::default();
        let prog = progress.clone();
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&prog)))
                .unwrap_or_else(|_| Err("Erro interno durante a operação".into()));
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        Job { title: title.into(), started: Instant::now(), progress, rx }
    }

    pub fn poll(&self) -> Option<Result<Output, String>> {
        match self.rx.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("A operação foi interrompida".into())),
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// DPI para imagens sem metadados: o lado maior ocupa uma página A4 (11,69").
pub fn guess_dpi(img: &Image) -> f64 {
    let long = img.width().max(img.height()) as f64;
    (long / 11.69).clamp(72.0, 1200.0)
}

pub fn import(paths: Vec<PathBuf>, password: Option<String>) -> Result<Output, String> {
    let mut pages = Vec::new();
    let mut errors = Vec::new();
    let mut locked = Vec::new();
    for path in paths {
        let name = file_name(&path);
        let info = match core::detect(&path) {
            Ok(i) => i,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        match info.kind {
            Kind::Pdf => match PdfDoc::open(&path, password.as_deref()) {
                Ok(doc) => {
                    let doc = Arc::new(doc);
                    let n = doc.page_count();
                    for i in 0..n {
                        pages.push(Page::new(
                            Source::Pdf { doc: doc.clone(), index: i },
                            format!("{name} · pág. {}", i + 1),
                        ));
                    }
                    if n == 0 {
                        errors.push(format!("{name}: o PDF não tem páginas"));
                    }
                    core::recents::add(&path, "filume.pdf", Kind::Pdf);
                }
                Err(e) if e.needs_password => locked.push(path.clone()),
                Err(e) => errors.push(e.message),
            },
            Kind::Image => {
                let frames = Image::frame_count(&path);
                for f in 0..frames {
                    match Image::load_frame(&path, f) {
                        Ok(img) => {
                            let dpi = guess_dpi(&img);
                            let label = if frames > 1 { format!("{name} · quadro {}", f + 1) } else { name.clone() };
                            pages.push(Page::new(Source::Image { img: Arc::new(img), dpi }, label));
                        }
                        Err(e) => {
                            errors.push(e);
                            break;
                        }
                    }
                }
            }
            _ if info.is_dir => errors.push(format!("{name}: pastas não podem ser importadas")),
            _ => errors.push(format!("{name}: {} não é suportado pelo FiPDF", info.label)),
        }
    }
    Ok(Output::Imported { pages, errors, locked })
}

pub fn write_pdf(pages: &[Page], path: &Path, jpeg_quality: i32) -> Result<usize, String> {
    write_pdf_progress(pages, path, jpeg_quality, &|_, _| {})
}

/// Uma página a gravar: de um PDF (copiada sem perdas) ou imagem.
enum Item<'a> {
    Pdf(&'a PdfDoc, usize, i32),
    Image(&'a Image, f64, i32),
}

fn item(p: &Page) -> Item<'_> {
    match &p.source {
        Source::Pdf { doc, index } => Item::Pdf(doc, *index, p.rotation as i32),
        Source::Image { img, dpi } => Item::Image(img, *dpi, p.rotation as i32),
    }
}

/// Grava as páginas na ordem dada. As páginas de cada PDF de origem são
/// copiadas numa importação só: assim imagens, fontes e dicionários de
/// recursos compartilhados entre páginas entram uma única vez no arquivo
/// (copiar página por página os duplicava a cada página — um PDF de 12 MB
/// chegava a centenas de MB). Depois tudo é posto na ordem da bandeja.
fn assemble(w: &mut PdfWriter, items: &[Item], jpeg_quality: i32, on_page: &dyn Fn(usize, usize)) -> Result<(), String> {
    let n = items.len();
    let mut pos = vec![0usize; n];
    let mut groups: Vec<(*const PdfDoc, Vec<usize>)> = Vec::new();
    for (i, it) in items.iter().enumerate() {
        if let Item::Pdf(d, ..) = it {
            let key = *d as *const PdfDoc;
            match groups.iter_mut().find(|g| g.0 == key) {
                Some(g) => g.1.push(i),
                None => groups.push((key, vec![i])),
            }
        }
    }
    let mut done = 0;
    for (_, list) in &groups {
        on_page(done, n);
        let Item::Pdf(doc, ..) = items[list[0]] else { unreachable!() };
        let pages: Vec<(usize, i32)> = list
            .iter()
            .map(|&i| match items[i] {
                Item::Pdf(_, index, q) => (index, q),
                Item::Image(..) => unreachable!(),
            })
            .collect();
        let base = w.page_count();
        w.add_pages(doc, &pages)?;
        for (k, &i) in list.iter().enumerate() {
            pos[i] = base + k;
        }
        done += list.len();
    }
    for (i, it) in items.iter().enumerate() {
        if let Item::Image(img, dpi, q) = it {
            on_page(done, n);
            pos[i] = w.page_count();
            w.add_image(img, *dpi, jpeg_quality, *q)?;
            done += 1;
        }
    }
    w.order(&pos)
}

pub fn write_pdf_progress(pages: &[Page], path: &Path, jpeg_quality: i32, on_page: &dyn Fn(usize, usize)) -> Result<usize, String> {
    let mut w = PdfWriter::new()?;
    let items: Vec<Item> = pages.iter().map(item).collect();
    assemble(&mut w, &items, jpeg_quality, on_page)?;
    w.save(path)?;
    Ok(w.page_count())
}

/// A página já tem texto (camada de OCR ou PDF digital)?
pub fn page_has_text(source: &Source) -> bool {
    match source {
        Source::Pdf { doc, index } => {
            doc.page_text(*index).map(|t| t.iter().filter(|c| !c.ch.is_whitespace()).count() >= 4).unwrap_or(false)
        }
        Source::Image { .. } => false,
    }
}

/// A página tem anotações ou campos? O OCR a trocaria por uma imagem deles.
fn page_has_annots(source: &Source) -> bool {
    match source {
        Source::Pdf { doc, index } => doc.has_annotations(*index),
        Source::Image { .. } => false,
    }
}

/// Salva o PDF; com `ocr_lang`, reconhece o texto (Tesseract do NAPS2) somente
/// nas páginas que ainda não têm texto — as demais são copiadas sem perdas.
pub fn save_pdf(pages: Vec<Page>, path: PathBuf, jpeg_quality: i32, ocr_lang: Option<String>, prog: &Progress) -> Result<Output, String> {
    let n = pages.len();
    let page_step = |i: usize, total: usize| prog.set(Some(i as f32 / total.max(1) as f32 * 0.35), format!("Montando página {} de {total}", i + 1));
    let plain = |prog: &Progress, ocr: OcrNote| -> Result<Output, String> {
        // documento aberto e não mexido nas páginas: o próprio arquivo, com
        // formulários, marcadores, links e anotações como estão
        if let Some((src, None)) = crate::compress_ui::original_of(&pages) {
            if core::protect::info(&src, None).is_ok_and(|i| i.encrypted == 0) {
                if let Ok(data) = std::fs::read(&src) {
                    std::fs::write(&path, data).map_err(|e| format!("Não foi possível salvar: {e}"))?;
                    prog.set(Some(1.0), "Concluído");
                    return Ok(Output::SavedPdf { path: path.clone(), pages: n, ocr });
                }
            }
        }
        let count = write_pdf_progress(&pages, &path, jpeg_quality, &|i, t| {
            prog.set(Some(i as f32 / t.max(1) as f32), format!("Gravando página {} de {t}", i + 1))
        })?;
        prog.set(Some(1.0), "Concluído");
        Ok(Output::SavedPdf { path: path.clone(), pages: count, ocr })
    };
    let Some(lang) = ocr_lang else { return plain(prog, OcrNote::NotNeeded) };
    if !ocr_available() {
        return plain(prog, OcrNote::Skipped("motor de OCR (NAPS2) não encontrado".into()));
    }
    prog.set(Some(0.0), "Verificando quais páginas já têm texto…");
    let need: Vec<usize> = (0..n).filter(|&i| !page_has_text(&pages[i].source) && !page_has_annots(&pages[i].source)).collect();
    if need.is_empty() {
        return plain(prog, OcrNote::NotNeeded);
    }
    // 1) só as páginas sem texto, já giradas, num PDF temporário
    let tmp_in = temp_pdf("ocr-in");
    let tmp_out = temp_pdf("ocr-out");
    let subset: Vec<Page> = need.iter().map(|&i| pages[i].clone()).collect();
    write_pdf_progress(&subset, &tmp_in, jpeg_quality, &page_step)?;
    // 2) OCR (instala o idioma automaticamente na primeira vez)
    prog.set(None, format!("Reconhecendo texto em {} página(s)…", need.len()));
    let never = std::sync::atomic::AtomicBool::new(false);
    let r = ocr_pdf(&tmp_in, &tmp_out, &lang, &|i, t| prog.set(Some(0.35 + 0.5 * i as f32 / t.max(1) as f32), format!("Reconhecendo texto: página {} de {t}", i + 1)), &never);
    let _ = std::fs::remove_file(&tmp_in);
    let ocr_doc = match r.and_then(|_| PdfDoc::open(&tmp_out, None).map_err(|e| e.message)) {
        Ok(d) if d.page_count() == need.len() => d,
        Ok(_) => return plain(prog, OcrNote::Skipped("o OCR devolveu um número diferente de páginas".into())),
        Err(e) => return plain(prog, OcrNote::Skipped(e)),
    };
    // 3) documento final, na ordem original
    let mut w = PdfWriter::new()?;
    let mut k = 0;
    let items: Vec<Item> = pages
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if need.get(k) == Some(&i) {
                k += 1;
                Item::Pdf(&ocr_doc, k - 1, 0)
            } else {
                item(p)
            }
        })
        .collect();
    assemble(&mut w, &items, jpeg_quality, &|i, t| prog.set(Some(0.85 + 0.15 * i as f32 / t.max(1) as f32), format!("Gravando página {} de {t}", i + 1)))?;
    drop(items);
    w.save(&path)?;
    drop(ocr_doc);
    let _ = std::fs::remove_file(&tmp_out);
    prog.set(Some(1.0), "Concluído");
    Ok(Output::SavedPdf { path, pages: w.page_count(), ocr: OcrNote::Done(need.len()) })
}

/// Há algum motor de OCR? NAPS2 (Windows, o que vai no pacote) ou, na falta
/// dele, um `tesseract` no PATH.
pub fn ocr_available() -> bool {
    core::naps2::console_path().is_some() || tesseract_path().is_some()
}

fn tesseract_path() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "tesseract.exe" } else { "tesseract" };
    std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(exe)).find(|f| f.is_file()))
}

/// Reconhece o texto de todas as páginas de `in_pdf` e grava `out_pdf` com
/// as mesmas páginas (imagem + texto invisível selecionável). `step(i, n)` é
/// chamado antes de cada página quando o motor permite acompanhar; `cancel`
/// interrompe entre páginas.
pub fn ocr_pdf(in_pdf: &Path, out_pdf: &Path, lang: &str, step: &dyn Fn(usize, usize), cancel: &std::sync::atomic::AtomicBool) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    if core::naps2::console_path().is_some() {
        let mut r = core::naps2::ocr(in_pdf, out_pdf, lang);
        if r.is_err() && core::naps2::install(&format!("ocr-{lang}")).is_ok() {
            r = core::naps2::ocr(in_pdf, out_pdf, lang);
        }
        return r.map(|_| ()).map_err(|e| {
            // a última linha diz o motivo (as primeiras são o progresso: "Importing...")
            e.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("falha no OCR").trim().to_string()
        });
    }
    let Some(tess) = tesseract_path() else { return Err("motor de OCR não encontrado".into()) };
    let src = PdfDoc::open(in_pdf, None).map_err(|e| e.message)?;
    let n = src.page_count();
    let dir = core::temp_dir().join(format!("ocr-{}-{}", std::process::id(), crate::doc::next_id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let run = || -> Result<(), String> {
        let mut parts = Vec::new();
        for i in 0..n {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelado.".into());
            }
            step(i, n);
            let img = src.render_dpi(i, 300.0)?;
            let png = dir.join(format!("p{i}.png"));
            img.save(&png, ImageFormat::Png, 0)?;
            let base = dir.join(format!("p{i}"));
            let mut cmd = std::process::Command::new(&tess);
            cmd.arg(&png).arg(&base).args(["--dpi", "300", "-l", lang, "pdf"]);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            let out = cmd.output().map_err(|e| format!("não foi possível executar o Tesseract: {e}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                return Err(err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("falha no OCR").trim().to_string());
            }
            parts.push(PdfDoc::open(&base.with_extension("pdf"), None).map_err(|e| e.message)?);
        }
        let mut w = PdfWriter::new()?;
        for p in &parts {
            w.add_page(p, 0, 0)?;
        }
        w.save(out_pdf)?;
        Ok(())
    };
    let r = run();
    let _ = std::fs::remove_dir_all(&dir);
    r
}

// ------------------------------------------------------------- texto

/// Texto de uma página, já na orientação exibida (rotação da bandeja aplicada).
pub struct PageText {
    pub chars: Vec<core::TextChar>,
}

impl PageText {
    pub fn has_text(&self) -> bool {
        self.chars.iter().filter(|c| !c.ch.is_whitespace()).count() >= 4
    }
    /// Texto dos caracteres `a..=b` (normalizando quebras de linha).
    pub fn slice(&self, a: usize, b: usize) -> String {
        let (a, b) = (a.min(b), a.max(b).min(self.chars.len().saturating_sub(1)));
        let s: String = self.chars.get(a..=b).map(|c| c.iter().map(|c| c.ch).collect()).unwrap_or_default();
        s.replace("\r\n", "\n").replace('\r', "\n").replace('\u{2}', "")
    }
    pub fn all(&self) -> String {
        if self.chars.is_empty() {
            String::new()
        } else {
            self.slice(0, self.chars.len() - 1)
        }
    }
}

/// Gira uma caixa normalizada `q` quartos de volta no sentido horário.
pub fn rotate_rect(r: [f32; 4], q: u8) -> [f32; 4] {
    let pt = |x: f32, y: f32| match q % 4 {
        1 => (1.0 - y, x),
        2 => (1.0 - x, 1.0 - y),
        3 => (y, 1.0 - x),
        _ => (x, y),
    };
    let (ax, ay) = pt(r[0], r[1]);
    let (bx, by) = pt(r[2], r[3]);
    [ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)]
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct TextKey {
    pub content: u64,
    pub rotation: u8,
}

/// Carrega o texto das páginas em segundo plano.
pub struct TextLoader {
    tx: Sender<(TextKey, Source)>,
    rx: Receiver<(TextKey, PageText)>,
    pending: HashSet<TextKey>,
}

impl TextLoader {
    pub fn new(ctx: egui::Context) -> TextLoader {
        let (tx, job_rx) = channel::<(TextKey, Source)>();
        let (res_tx, rx) = channel();
        std::thread::Builder::new()
            .name("filume-text".into())
            .spawn(move || {
                while let Ok((key, src)) = job_rx.recv() {
                    let chars = match &src {
                        Source::Pdf { doc, index } => doc.page_text(*index).unwrap_or_default(),
                        Source::Image { .. } => Vec::new(),
                    };
                    let chars = chars
                        .into_iter()
                        .map(|c| core::TextChar { ch: c.ch, rect: c.rect.map(|r| rotate_rect(r, key.rotation)) })
                        .collect();
                    if res_tx.send((key, PageText { chars })).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            })
            .expect("thread de texto");
        TextLoader { tx, rx, pending: HashSet::new() }
    }

    pub fn request(&mut self, key: TextKey, source: &Source) {
        if self.pending.insert(key) {
            let _ = self.tx.send((key, source.clone()));
        }
    }

    pub fn poll(&mut self) -> Vec<(TextKey, PageText)> {
        let mut out = Vec::new();
        while let Ok(r) = self.rx.try_recv() {
            self.pending.remove(&r.0);
            out.push(r);
        }
        out
    }
}

pub fn temp_pdf(prefix: &str) -> PathBuf {
    core::temp_dir().join(format!("{prefix}-{}-{}.pdf", std::process::id(), crate::doc::next_id()))
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn export_images(pages: &[Page], dir: &Path, base: &str, fmt: ImageFormat, dpi: f64) -> Result<usize, String> {
    let mut n = 0;
    for (i, p) in pages.iter().enumerate() {
        n += export_images_one(p, i, pages.len(), dir, base, fmt, dpi)?;
    }
    Ok(n)
}

/// Exporta a página `i` de `total` (nome numerado quando há várias).
pub fn export_images_one(p: &Page, i: usize, total: usize, dir: &Path, base: &str, fmt: ImageFormat, dpi: f64) -> Result<usize, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Não foi possível criar a pasta: {e}"))?;
    let digits = total.to_string().len().max(2);
    let (img, _) = p.source.rasterize(dpi)?;
    let img = if p.rotation % 4 != 0 { img.rotate(p.rotation as i32)? } else { img };
    let path = if total == 1 {
        dir.join(format!("{base}.{}", fmt.ext()))
    } else {
        dir.join(format!("{base}_{:0digits$}.{}", i + 1, fmt.ext()))
    };
    img.save(&path, fmt, 92)?;
    Ok(1)
}

// ------------------------------------------------------- edição de imagem

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ImageOp {
    Adjust { brightness: f32, contrast: f32 },
    Grayscale,
    Threshold(u8),
    Invert,
    Sharpen(f32),
    /// Margens a remover (frações 0..1) na orientação exibida: [topo, direita, base, esquerda].
    Crop([f32; 4]),
    FlipH,
    FlipV,
    /// Endireitar (corrige a inclinação detectada nas linhas de texto).
    Deskew,
}

impl ImageOp {
    pub fn name(&self) -> &'static str {
        match self {
            ImageOp::Adjust { .. } => "Brilho e contraste",
            ImageOp::Grayscale => "Escala de cinza",
            ImageOp::Threshold(_) => "Preto e branco",
            ImageOp::Invert => "Inverter cores",
            ImageOp::Sharpen(_) => "Nitidez",
            ImageOp::Crop(_) => "Recortar",
            ImageOp::FlipH => "Espelhar horizontalmente",
            ImageOp::FlipV => "Espelhar verticalmente",
            ImageOp::Deskew => "Endireitar",
        }
    }

    /// Aplica na imagem-fonte (não rotacionada); `rotation` traduz a orientação exibida.
    pub fn apply(&self, img: &Image, rotation: u8) -> Result<Image, String> {
        let q = (rotation % 4) as usize;
        match *self {
            ImageOp::Adjust { brightness, contrast } => img.adjust(brightness, contrast),
            ImageOp::Grayscale => img.grayscale(),
            ImageOp::Threshold(t) => img.threshold(t),
            ImageOp::Invert => img.invert(),
            ImageOp::Sharpen(a) => img.sharpen(a),
            ImageOp::FlipH => img.flip(q % 2 == 0),
            ImageOp::FlipV => img.flip(q % 2 == 1),
            ImageOp::Deskew => {
                // com giro de 90°, o texto fica na vertical na imagem-fonte
                if q % 2 == 1 {
                    let upright = img.rotate(1)?;
                    upright.deskew()?.0.rotate(3)
                } else {
                    Ok(img.deskew()?.0)
                }
            }
            ImageOp::Crop(d) => {
                // margem da fonte i = margem exibida (i + q) % 4
                let s = [d[q % 4], d[(1 + q) % 4], d[(2 + q) % 4], d[(3 + q) % 4]];
                let (w, h) = (img.width() as f32, img.height() as f32);
                let x = (s[3] * w).round() as u32;
                let y = (s[0] * h).round() as u32;
                let cw = ((1.0 - s[1] - s[3]) * w).round().max(1.0) as u32;
                let ch = ((1.0 - s[0] - s[2]) * h).round().max(1.0) as u32;
                img.crop(x, y, cw, ch)
            }
        }
    }
}

pub const EDIT_DPI: f64 = 200.0;

/// Digitaliza num scanner de rede pelo IP (eSCL) e importa as páginas.
pub fn scan_network(host: String, source: String, color: String, dpi: i32, pagesize: String, deskew: bool) -> Result<Output, String> {
    let dir = std::env::temp_dir().join("FiLume").join(format!("escl-{}", crate::doc::next_id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let src = if source == "auto" { "glass".to_string() } else { source };
    let files = core::escl::scan(&host, &src, &color, dpi, &pagesize, &dir)?;
    let Output::Imported { mut pages, errors, .. } = import(files, None)? else {
        return Err("Resultado inesperado".into());
    };
    if pages.is_empty() {
        return Err(errors.join("\n"));
    }
    for (i, pg) in pages.iter_mut().enumerate() {
        pg.label = format!("Digitalização (rede) · pág. {}", i + 1).into();
        if deskew {
            if let Source::Image { img, dpi } = &pg.source {
                if let Ok((fixed, angle)) = img.deskew() {
                    if angle != 0.0 {
                        let s = Source::Image { img: Arc::new(fixed), dpi: *dpi };
                        pg.original = s.clone();
                        pg.source = s;
                    }
                }
            }
        }
    }
    Ok(Output::Scanned { pages })
}

pub fn apply_op(targets: Vec<(u64, Source, u8)>, op: ImageOp) -> Result<Output, String> {
    let mut out = Vec::with_capacity(targets.len());
    for (uid, src, rot) in targets {
        let (img, dpi) = src.rasterize(EDIT_DPI)?;
        let edited = op.apply(&img, rot)?;
        out.push((uid, Source::Image { img: Arc::new(edited), dpi }));
    }
    Ok(Output::Edited(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotate_rect_quarter_turns() {
        let r = [0.1, 0.2, 0.3, 0.4];
        assert_eq!(rotate_rect(r, 0), r);
        let q1 = rotate_rect(r, 1);
        assert!((q1[0] - 0.6).abs() < 1e-6 && (q1[1] - 0.1).abs() < 1e-6 && (q1[2] - 0.8).abs() < 1e-6 && (q1[3] - 0.3).abs() < 1e-6);
        // quatro quartos de volta voltam ao início
        let back = rotate_rect(rotate_rect(rotate_rect(q1, 1), 1), 1);
        assert!(back.iter().zip(r.iter()).all(|(a, b)| (a - b).abs() < 1e-6));
    }

    #[test]
    fn page_text_slice_normalizes_breaks() {
        let chars = "Oi\r\nmundo".chars().map(|ch| core::TextChar { ch, rect: None }).collect();
        let t = PageText { chars };
        assert_eq!(t.all(), "Oi\nmundo");
        assert_eq!(t.slice(5, 2), "\nmu");
        assert!(t.has_text());
    }

    /// PDF de `n` páginas que compartilham UM dicionário de recursos com
    /// imagens grandes; a largura da página i é 300 + i (identifica a ordem).
    fn shared_resources_pdf(path: &Path, n: usize) {
        let mut objs: Vec<Vec<u8>> = Vec::new();
        objs.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
        let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 6 + 2 * i)).collect();
        objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" ")).into_bytes());
        objs.push(b"<< /XObject << /Im0 4 0 R /Im1 5 0 R >> >>".to_vec());
        for k in 0..2u32 {
            let mut x = 0x9e3779b9u32.wrapping_mul(k + 1);
            let data: Vec<u8> = (0..400 * 400)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as u8
                })
                .collect();
            let mut o = format!("<< /Type /XObject /Subtype /Image /Width 400 /Height 400 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length {} >>\nstream\n", data.len()).into_bytes();
            o.extend_from_slice(&data);
            o.extend_from_slice(b"\nendstream");
            objs.push(o);
        }
        for i in 0..n {
            let c = format!("q 200 0 0 200 50 50 cm /Im{} Do Q", i % 2);
            objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} 500] /Resources 3 0 R /Contents {} 0 R >>", 300 + i, 7 + 2 * i).into_bytes());
            objs.push(format!("<< /Length {} >>\nstream\n{c}\nendstream", c.len()).into_bytes());
        }
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(o);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        std::fs::write(path, out).unwrap();
    }

    /// Regressão: salvar páginas que compartilham recursos não pode duplicá-los
    /// (antes, 65 de 68 páginas de um PDF de 12 MB viravam mais de 700 MB).
    /// Também confere ordem, giro e uma imagem intercalada.
    #[test]
    fn save_keeps_shared_resources_once() {
        if core::pdf_init().is_err() {
            return;
        }
        let dir = std::env::temp_dir();
        let src = dir.join(format!("filume-shared-{}.pdf", std::process::id()));
        let out = dir.join(format!("filume-shared-out-{}.pdf", std::process::id()));
        shared_resources_pdf(&src, 30);
        let doc = Arc::new(PdfDoc::open(&src, None).map_err(|e| e.message).unwrap());
        // remove 3 páginas, inverte a ordem, gira uma e intercala uma imagem
        let mut pages: Vec<Page> = (0..30)
            .rev()
            .filter(|i| ![3, 10, 20].contains(i))
            .map(|i| Page::new(Source::Pdf { doc: doc.clone(), index: i }, format!("p{i}")))
            .collect();
        pages[1].rotation = 1;
        let px: Vec<u8> = (0..60 * 40).flat_map(|_| [10u8, 120, 200, 255]).collect();
        let img = Image::from_rgba(60, 40, &px).unwrap();
        pages.insert(5, Page::new(Source::Image { img: Arc::new(img), dpi: 72.0 }, "img".into()));
        assert_eq!(write_pdf(&pages, &out, 85).unwrap(), 28);
        let (a, b) = (std::fs::metadata(&src).unwrap().len(), std::fs::metadata(&out).unwrap().len());
        assert!(b < a + a / 4, "duplicou recursos: {a} -> {b} bytes");
        let r = PdfDoc::open(&out, None).map_err(|e| e.message).unwrap();
        let widths: Vec<i32> = (0..r.page_count()).map(|i| r.page_size(i).unwrap().0.round() as i32).collect();
        let mut want: Vec<i32> = (0..30).rev().filter(|i| ![3, 10, 20].contains(i)).map(|i| 300 + i).collect();
        want[1] = 500; // girada: largura e altura trocam
        want.insert(5, 60);
        assert_eq!(widths, want);
        drop(r);
        let _ = std::fs::remove_file(src);
        let _ = std::fs::remove_file(out);
    }

    /// Salvar com OCR sem o NAPS2: grava assim mesmo e avisa que pulou o OCR.
    #[test]
    fn save_with_ocr_falls_back() {
        if core::pdf_init().is_err() || ocr_available() {
            return;
        }
        let px: Vec<u8> = (0..60 * 40).flat_map(|_| [200u8, 200, 200, 255]).collect();
        let img = Image::from_rgba(60, 40, &px).unwrap();
        let pages = vec![Page::new(Source::Image { img: Arc::new(img), dpi: 72.0 }, "img".to_string())];
        let out = std::env::temp_dir().join(format!("filume-ocr-{}.pdf", std::process::id()));
        let prog = Progress::default();
        let Output::SavedPdf { pages: n, ocr, .. } = save_pdf(pages, out.clone(), 85, Some("por".into()), &prog).unwrap() else { panic!() };
        assert_eq!(n, 1);
        assert!(matches!(ocr, OcrNote::Skipped(_)));
        assert_eq!(prog.get().0, Some(1.0));
        assert!(out.exists());
        let _ = std::fs::remove_file(out);
    }

    /// Fluxo completo: gerar PDF → importar → editar → girar → salvar → reabrir.
    #[test]
    fn import_edit_save_roundtrip() {
        if core::pdf_init().is_err() {
            eprintln!("pdfium ausente: teste ignorado");
            return;
        }
        let dir = std::env::temp_dir().join(format!("filume-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // PDF de origem com 3 páginas (imagens)
        let src = dir.join("origem.pdf");
        let mut w = PdfWriter::new().unwrap();
        for i in 0..3u8 {
            let px: Vec<u8> = (0..200 * 100).flat_map(|_| [i * 80, 120, 200, 255]).collect();
            let img = Image::from_rgba(200, 100, &px).unwrap();
            w.add_image(&img, 72.0, 80, 0).unwrap();
        }
        w.save(&src).unwrap();

        let Output::Imported { mut pages, errors, locked } = import(vec![src.clone()], None).unwrap() else { panic!() };
        assert!(errors.is_empty() && locked.is_empty());
        assert_eq!(pages.len(), 3);

        // recorte de 10% em cada lado na página 2
        let Output::Edited(edits) =
            apply_op(vec![(pages[1].uid, pages[1].source.clone(), 0)], ImageOp::Crop([0.1, 0.1, 0.1, 0.1])).unwrap()
        else {
            panic!()
        };
        let (_, new_src) = edits.into_iter().next().unwrap();
        if let Source::Image { img, .. } = &new_src {
            // 200pt a 200 dpi ≈ 556 px; 80% ≈ 444 px
            assert!((img.width() as i32 - 444).abs() <= 2, "largura {}", img.width());
        } else {
            panic!("esperava imagem");
        }
        pages[1] = pages[1].with_source(new_src);
        pages[2].rotation = 1;

        let out = dir.join("saida.pdf");
        assert_eq!(write_pdf(&pages, &out, 85).unwrap(), 3);
        let doc = PdfDoc::open(&out, None).unwrap();
        assert_eq!(doc.page_count(), 3);
        // página girada renderiza em retrato (100x200 pt)
        let r = doc.render(2, 100, 100).unwrap();
        assert!(r.height() > r.width());

        let n = export_images(&pages, &dir.join("imgs"), "pag", ImageFormat::Png, 72.0).unwrap();
        assert_eq!(n, 3);
        assert!(dir.join("imgs/pag_01.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
