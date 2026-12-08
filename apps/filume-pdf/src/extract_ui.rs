//! Ferramenta "Extrair" do FiPDF: copiar e salvar qualquer elemento da página
//! (parágrafos, tabelas, imagens, desenhos, áreas e trechos de texto) para
//! colar em outro programa, sem alterar o PDF.
//!
//! O documento é aberto numa thread própria (sessão do editor para achar os
//! elementos e PdfDoc para gerar os formatos). A área central mostra as
//! páginas com os elementos contornados; o painel à direita tem as ações.

use crate::compress_ui::{original_of, panel_frame, panel_header};
use crate::doc::Page;
use crate::edit_ui::{dashed_rect, hover_tip, note, section};
use crate::jobs::{self, PageText};
use crate::{nearest_char, selection_lines, word_bounds, PdfApp};
use egui::{Align, Color32, CornerRadius, Key, Layout, Modifiers, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::clip::{self, Clip, DrawingFormat, ImageSave, TextFormat};
use filume_core::edit::{Block, PageInfo, PdfObject, Session};
use filume_core::extract::{self, Piece};
use filume_core::{Image, ImageFormat, PdfDoc};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

pub const PANEL_W: f32 = 344.0;
/// Resolução de "Copiar como imagem" e do PNG salvo.
const IMAGE_DPI: f64 = 200.0;
const SAVE_DPI: f64 = 300.0;

// ------------------------------------------------------------------ seleção

/// Elemento selecionado (sempre numa página só).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Item {
    /// Parágrafo (índice em `blocks`).
    Block(usize),
    /// Tabela inteira (id em `PageInfo::tables`).
    Table(usize),
    /// Imagem, desenho ou grupo (id do editor).
    Object(usize),
    /// Área livre (normalizada).
    Area([f32; 4]),
    /// Trecho de texto (índices de caractere, inclusive).
    Range(usize, usize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    /// Todos os formatos.
    Normal,
    Image,
    Text,
}

#[derive(Clone, Debug)]
struct Job {
    page: usize,
    items: Vec<Item>,
}

/// O que a seleção é, para escolher formatos e textos de ajuda.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Nothing,
    Text,
    Image,
    Drawing,
    Mixed,
}

// ------------------------------------------------------------------ thread

enum Req {
    Page(usize),
    Render { page: usize, px: u32 },
    Copy { seq: u64, job: Job, mode: Mode },
    Save { seq: u64, job: Job, path: PathBuf },
    /// Documento inteiro (roda numa thread à parte: as páginas continuam carregando).
    Export { seq: u64, what: Export },
    /// Reconhece o texto das páginas e troca-as na cópia de trabalho.
    OcrPages { seq: u64, pages: Vec<usize>, lang: String },
    /// Reconhece o texto da seleção e copia.
    OcrSelection { seq: u64, job: Job, lang: String },
    /// Prepara os formatos da seleção para arrastar (antes do gesto começar).
    Prepare { seq: u64, job: Job },
}

/// O que exportar do documento inteiro.
#[derive(Clone, Debug)]
enum Export {
    Images { dir: PathBuf, skip_small: bool },
    Drawings { dir: PathBuf, fmt: DrawingFormat, skip_small: bool },
    Text { path: PathBuf },
    Tables { dir: PathBuf },
}

enum Resp {
    Opened { sizes: Vec<(f32, f32)>, can_copy: bool },
    Failed(String),
    Page { page: usize, info: PageInfo, blocks: Vec<Block>, objs: Vec<PdfObject>, text: PageText, images: Vec<extract::PageImage> },
    Image { page: usize, px: u32, img: Image },
    Copied { seq: u64, result: Result<(Clip, Vec<String>), String> },
    Saved { seq: u64, result: Result<PathBuf, String> },
    /// Páginas sem texto (digitalizadas), achadas logo depois de abrir.
    NoText(Vec<usize>),
    Progress { seq: u64, frac: f32, msg: String },
    Exported { seq: u64, result: Result<String, String> },
    /// Páginas trocadas pela versão com OCR (recarregar).
    Reloaded { seq: u64, pages: Vec<usize>, result: Result<String, String> },
    Prepared { seq: u64, clip: Option<Clip> },
}

enum LoadFrom {
    File(PathBuf, Option<String>),
    Pages(Vec<Page>),
}

struct Ctx {
    doc: PdfDoc,
    ses: Session,
    /// Nome base dos arquivos ("relatório p2 imagem").
    stem_of: PathBuf,
    /// Páginas com texto de OCR: os parágrafos vêm do agrupador de linhas
    /// (o editor veria cada linha reconhecida como um parágrafo).
    ocr: Vec<usize>,
}

const ALL: i32 = extract::PATHS | extract::IMAGES | extract::TEXT;

fn union(rs: impl IntoIterator<Item = [f32; 4]>) -> Option<[f32; 4]> {
    rs.into_iter().fold(None, |acc: Option<[f32; 4]>, r| {
        Some(match acc {
            None => r,
            Some(a) => [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])],
        })
    })
}

/// Imagem da lista da pdfium que corresponde ao objeto do editor (maior sobreposição).
fn image_index(images: &[extract::PageImage], r: [f32; 4]) -> Option<usize> {
    let area = |a: [f32; 4]| (a[2] - a[0]).max(0.0) * (a[3] - a[1]).max(0.0);
    images
        .iter()
        .map(|im| {
            let i = [im.rect[0].max(r[0]), im.rect[1].max(r[1]), im.rect[2].min(r[2]), im.rect[3].min(r[3])];
            let inter = area(i);
            (inter / (area(im.rect) + area(r) - inter).max(1e-9), im.index)
        })
        .filter(|(iou, _)| *iou > 0.6)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, k)| k)
}

impl Ctx {
    fn stem(&self, page: usize, what: &str) -> String {
        clip::file_stem(&self.stem_of, &format!("p{} {what}", page + 1))
    }

    /// Pedaços na ordem da página (y de cima para baixo). Imagens e desenhos
    /// entram como imagem quando misturados com texto.
    fn pieces(&self, job: &Job, with_images: bool) -> Result<(PageInfo, Vec<Piece>), String> {
        let (info, blocks) = self.blocks(job.page)?;
        let objs = self.ses.objects(job.page).unwrap_or_default();
        let mut parts: Vec<(f32, Piece)> = Vec::new();
        let mut rich: Option<(Vec<filume_core::RichChar>, Vec<String>)> = None;
        for it in &job.items {
            match *it {
                Item::Block(i) => {
                    if let Some(b) = blocks.get(i) {
                        parts.extend(extract::pieces(&info, &blocks, &[i]).into_iter().map(|p| (b.rect[1], p)));
                    }
                }
                Item::Table(t) => {
                    let sel: Vec<usize> = (0..blocks.len()).filter(|&k| blocks[k].cell.is_some_and(|c| c.table == t)).collect();
                    let y = sel.iter().map(|&k| blocks[k].rect[1]).fold(f32::MAX, f32::min);
                    parts.extend(extract::pieces(&info, &blocks, &sel).into_iter().map(|p| (y, p)));
                }
                Item::Range(a, b) => {
                    if rich.is_none() {
                        rich = Some(self.doc.page_rich_text(job.page)?);
                    }
                    let (chars, fonts) = rich.as_ref().unwrap();
                    for p in extract::range_pieces(chars, fonts, a, b) {
                        let y = if let Piece::Para(b) = &p { b.rect[1] } else { 0.0 };
                        parts.push((y, p));
                    }
                }
                Item::Object(id) if with_images => {
                    if let Some(o) = objs.iter().find(|o| o.id == id) {
                        parts.push((o.rect[1], self.image_piece(job.page, &info, o.rect, ALL)?));
                    }
                }
                Item::Area(r) if with_images => parts.push((r[1], self.image_piece(job.page, &info, r, ALL | extract::AREA)?)),
                _ => {}
            }
        }
        parts.sort_by(|a, b| a.0.total_cmp(&b.0));
        Ok((info, parts.into_iter().map(|(_, p)| p).collect()))
    }

    fn image_piece(&self, page: usize, info: &PageInfo, r: [f32; 4], flags: i32) -> Result<Piece, String> {
        let png = clip::drawing_png(&self.doc, page, r, flags, IMAGE_DPI)?.encode(ImageFormat::Png, 0)?;
        Ok(Piece::Image { png, w: (r[2] - r[0]) * info.width, h: (r[3] - r[1]) * info.height })
    }

    fn rect_of(&self, job: &Job, it: &Item) -> Option<[f32; 4]> {
        match *it {
            Item::Area(r) => Some(r),
            Item::Object(id) => self.ses.objects(job.page).ok()?.into_iter().find(|o| o.id == id).map(|o| o.rect),
            Item::Block(i) => self.blocks(job.page).ok()?.1.get(i).map(|b| b.rect),
            Item::Table(t) => self.blocks(job.page).ok()?.0.tables.iter().find(|x| x.id == t).map(|x| x.rect),
            Item::Range(a, b) => {
                let t = self.doc.page_text(job.page).ok()?;
                union(t.get(a.min(b)..=a.max(b).min(t.len().saturating_sub(1)))?.iter().filter_map(|c| c.rect).filter(|r| r[3] > r[1]))
            }
        }
    }

    fn bbox(&self, job: &Job) -> Option<[f32; 4]> {
        union(job.items.iter().filter_map(|it| self.rect_of(job, it)))
    }

    /// Objeto do editor que é uma imagem: índice na lista da pdfium.
    fn single_image(&self, job: &Job) -> Option<usize> {
        let [Item::Object(id)] = job.items[..] else { return None };
        let o = self.ses.objects(job.page).ok()?.into_iter().find(|o| o.id == id)?;
        if o.kind != "imagem" {
            return None;
        }
        image_index(&self.doc.page_images(job.page).ok()?, o.rect)
    }

    fn copy(&self, job: &Job, mode: Mode) -> Result<(Clip, Vec<String>), String> {
        let page = job.page;
        match mode {
            Mode::Text => {
                let (_, p) = self.pieces(job, false)?;
                let mut text = extract::to_text(&p);
                for it in &job.items {
                    let (r, flags) = match *it {
                        Item::Area(r) => (r, ALL | extract::AREA),
                        Item::Object(_) => (self.rect_of(job, it).unwrap_or_default(), ALL),
                        _ => continue,
                    };
                    let t = self.doc.scene(page, r, flags)?.text();
                    if !t.trim().is_empty() {
                        text.push_str(t.trim_end());
                        text.push('\n');
                    }
                }
                if text.trim().is_empty() {
                    return Err("A seleção não tem texto. Se for uma imagem com texto, use \"Reconhecer texto da seleção\".".into());
                }
                Ok((clip::plain_clip(text.trim_end()), Vec::new()))
            }
            Mode::Image => {
                let r = self.bbox(job).ok_or("Nada selecionado")?;
                let img = self.doc.render_region(page, r, IMAGE_DPI, false, false)?;
                let png = img.encode(ImageFormat::Png, 0)?;
                let file = clip::write_unique(&clip::temp_dir(), &self.stem(page, "recorte"), "png", &png)?;
                Ok((Clip::new().png(png).files(&[file]), Vec::new()))
            }
            Mode::Normal => {
                if let Some(k) = self.single_image(job) {
                    return Ok((clip::image_clip(&self.doc, page, k, &self.stem(page, "imagem"))?, Vec::new()));
                }
                match job.items[..] {
                    [Item::Object(_)] => {
                        let r = self.rect_of(job, &job.items[0]).ok_or("Objeto não encontrado")?;
                        return clip::drawing_clip(&self.doc, page, r, ALL, &self.stem(page, "desenho"));
                    }
                    [Item::Area(r)] => return clip::drawing_clip(&self.doc, page, r, ALL | extract::AREA, &self.stem(page, "área")),
                    _ => {}
                }
                let textual = job.items.iter().all(|i| matches!(i, Item::Block(_) | Item::Table(_) | Item::Range(..)));
                let (info, p) = self.pieces(job, true)?;
                let mut c = clip::text_clip(&info, &p);
                if !textual {
                    // para programas de imagem (Paint): a seleção como aparece na página
                    if let Some(r) = self.bbox(job) {
                        let png = self.doc.render_region(page, r, IMAGE_DPI, false, false)?.encode(ImageFormat::Png, 0)?;
                        c = c.png(png);
                    }
                }
                Ok((c, Vec::new()))
            }
        }
    }

    fn save(&self, job: &Job, path: &Path) -> Result<PathBuf, String> {
        let page = job.page;
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let write = |d: Vec<u8>| std::fs::write(path, d).map_err(|e| format!("Não foi possível gravar {}: {e}", path.display())).map(|_| path.to_path_buf());
        if let Some(k) = self.single_image(job) {
            let orig_jpeg = self.doc.page_images(page)?.iter().find(|i| i.index == k).is_some_and(|i| i.jpeg);
            let fmt = match ext.as_str() {
                "jpg" | "jpeg" if orig_jpeg => ImageSave::Original,
                "jpg" | "jpeg" => ImageSave::Jpeg,
                _ if !orig_jpeg => ImageSave::Original,
                _ => ImageSave::Png,
            };
            clip::save_image(&self.doc, page, k, fmt, path)?;
            return Ok(path.to_path_buf());
        }
        let drawing = match job.items[..] {
            [Item::Object(_)] => self.rect_of(job, &job.items[0]).map(|r| (r, ALL)),
            [Item::Area(r)] => Some((r, ALL | extract::AREA)),
            _ => None,
        };
        let dfmt = match ext.as_str() {
            "svg" => Some(DrawingFormat::Svg),
            "emf" => Some(DrawingFormat::Emf),
            "pdf" => Some(DrawingFormat::Pdf),
            "png" => Some(DrawingFormat::Png),
            _ => None,
        };
        if let (Some((r, flags)), Some(f)) = (drawing, dfmt) {
            clip::save_drawing(&self.doc, page, r, flags, f, SAVE_DPI, path)?;
            return Ok(path.to_path_buf());
        }
        if ext == "png" || ext == "jpg" || ext == "jpeg" {
            let r = self.bbox(job).ok_or("Nada selecionado")?;
            let img = self.doc.render_region(page, r, SAVE_DPI, false, false)?;
            return write(img.encode(if ext == "png" { ImageFormat::Png } else { ImageFormat::Jpeg }, 92)?);
        }
        if ext == "pdf" {
            let r = self.bbox(job).ok_or("Nada selecionado")?;
            return write(self.doc.extract_pdf(page, r, ALL | extract::AREA)?);
        }
        let tfmt = match ext.as_str() {
            "rtf" => TextFormat::Rtf,
            "html" | "htm" => TextFormat::Html,
            "md" => TextFormat::Md,
            "csv" => TextFormat::Csv,
            _ => TextFormat::Txt,
        };
        let with_images = matches!(tfmt, TextFormat::Rtf | TextFormat::Html);
        let (info, p) = self.pieces(job, with_images)?;
        write(clip::text_bytes(&info, &p, tfmt))
    }
}

/// Imagem pequena demais para interessar (ícones, marcadores, fios).
fn tiny_image(im: &extract::PageImage) -> bool {
    im.pixel_w.min(im.pixel_h) < 16 || (im.pixel_w as u64 * im.pixel_h as u64) < 64 * 64
}

/// Desenho pequeno (fio, marcador) ou fundo da página inteira.
fn tiny_drawing(r: [f32; 4], (pw, ph): (f32, f32)) -> bool {
    let (w, h) = ((r[2] - r[0]) * pw, (r[3] - r[1]) * ph);
    w.min(h) < 6.0 || w * h < 400.0 || (r[2] - r[0]) * (r[3] - r[1]) > 0.9
}

fn hash_bytes(d: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    d.hash(&mut h);
    h.finish()
}

/// Links internos ("aN", índice na lista da página) viram endereço ("U:…") ou
/// somem, para o texto de várias páginas poder ir junto.
fn resolve_links(info: &PageInfo, p: &mut Piece) {
    let fix = |b: &mut Block| {
        for r in &mut b.runs {
            if r.link.is_some() {
                r.link = extract::run_url(info, r).map(|u| format!("U:{u}"));
            }
        }
    };
    match p {
        Piece::Para(b) => fix(b),
        Piece::Table(t) => t.rows.iter_mut().flatten().flat_map(|c| c.paras.iter_mut()).for_each(fix),
        _ => {}
    }
}

fn plural(n: usize, um: &str, varios: &str) -> String {
    if n == 1 { format!("1 {um}") } else { format!("{n} {varios}") }
}

impl Ctx {
    fn open(path: &Path, pw: Option<&str>, stem_of: PathBuf) -> Result<Ctx, String> {
        let doc = PdfDoc::open(path, pw).map_err(|e| e.message)?;
        let ses = Session::open(path, pw)?;
        Ok(Ctx { doc, ses, stem_of, ocr: Vec::new() })
    }

    /// Parágrafos e tabelas da página.
    fn blocks(&self, page: usize) -> Result<(PageInfo, Vec<Block>), String> {
        let (mut info, blocks) = self.ses.blocks(page)?;
        if !self.ocr.contains(&page) {
            return Ok((info, blocks));
        }
        let (chars, fonts) = self.doc.page_rich_text(page)?;
        info.tables.clear();
        info.links.clear();
        let blocks = extract::range_pieces(&chars, &fonts, 0, chars.len().saturating_sub(1))
            .into_iter()
            .filter_map(|p| if let Piece::Para(b) = p { Some(b) } else { None })
            .collect();
        Ok((info, blocks))
    }

    fn size(&self, page: usize) -> (f32, f32) {
        self.doc.page_size(page).map(|(w, h)| (w as f32, h as f32)).unwrap_or((612.0, 792.0))
    }

    /// Exporta do documento inteiro; devolve o resumo.
    fn export(&self, what: &Export, prog: &dyn Fn(f32, String), cancel: &AtomicBool) -> Result<String, String> {
        let n = self.doc.page_count();
        let check = |i: usize, what: &str| -> Result<(), String> {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelado.".into());
            }
            prog(i as f32 / n.max(1) as f32, format!("{what}: página {} de {n}", i + 1));
            Ok(())
        };
        let mkdir = |d: &Path| std::fs::create_dir_all(d).map_err(|e| format!("Não foi possível criar a pasta {}: {e}", d.display()));
        match what {
            Export::Images { dir, skip_small } => {
                mkdir(dir)?;
                let (mut saved, mut skipped) = (0, 0);
                let mut seen = std::collections::HashSet::new();
                for page in 0..n {
                    check(page, "Imagens")?;
                    for (k, im) in self.doc.page_images(page).unwrap_or_default().iter().enumerate() {
                        if *skip_small && (tiny_image(im) || !seen.insert(im.hash)) {
                            skipped += 1;
                            continue;
                        }
                        let (bytes, jpeg) = self.doc.image_file(page, im.index)?;
                        clip::write_unique(dir, &self.stem(page, &format!("imagem {}", k + 1)), if jpeg { "jpg" } else { "png" }, &bytes)?;
                        saved += 1;
                    }
                }
                if saved == 0 && skipped > 0 {
                    return Err(format!("Só há imagens repetidas ou muito pequenas ({skipped}). Desmarque \"Ignorar repetidas e muito pequenas\" para salvá-las."));
                }
                let mut msg = format!("{} em {}", plural(saved, "imagem salva", "imagens salvas"), dir.display());
                if skipped > 0 {
                    msg += &format!(" ({} ignorada(s): repetida(s) ou muito pequena(s))", skipped);
                }
                if saved == 0 && skipped == 0 {
                    return Err("O documento não tem imagens.".into());
                }
                Ok(msg)
            }
            Export::Drawings { dir, fmt, skip_small } => {
                mkdir(dir)?;
                let (mut saved, mut skipped) = (0, 0);
                let mut seen = std::collections::HashSet::new();
                for page in 0..n {
                    check(page, "Desenhos")?;
                    let size = self.size(page);
                    let objs = self.ses.objects(page).unwrap_or_default();
                    let mut k = 0;
                    for o in objs.iter().filter(|o| o.kind != "imagem") {
                        if *skip_small && tiny_drawing(o.rect, size) {
                            skipped += 1;
                            continue;
                        }
                        let data = clip::drawing_bytes(&self.doc, page, o.rect, ALL, *fmt, SAVE_DPI)?;
                        if *skip_small && !seen.insert(hash_bytes(&data)) {
                            skipped += 1;
                            continue;
                        }
                        k += 1;
                        clip::write_unique(dir, &self.stem(page, &format!("desenho {k}")), fmt.ext(), &data)?;
                        saved += 1;
                    }
                }
                if saved == 0 && skipped == 0 {
                    return Err("O documento não tem desenhos (gráficos, formas, logotipos vetoriais).".into());
                }
                if saved == 0 {
                    return Err(format!("Só há fios, fundos ou desenhos repetidos ({skipped}). Desmarque \"Ignorar repetidas e muito pequenas\" para salvá-los."));
                }
                let mut msg = format!("{} em {}", plural(saved, "desenho salvo", "desenhos salvos"), dir.display());
                if skipped > 0 {
                    msg += &format!(" ({} ignorado(s): repetido(s), fio(s) ou fundo(s))", skipped);
                }
                Ok(msg)
            }
            Export::Text { path } => {
                let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                let fmt = match ext.as_str() {
                    "rtf" => TextFormat::Rtf,
                    "html" | "htm" => TextFormat::Html,
                    "md" => TextFormat::Md,
                    _ => TextFormat::Txt,
                };
                let with_images = matches!(fmt, TextFormat::Rtf | TextFormat::Html);
                let mut all: Vec<Piece> = Vec::new();
                let mut first: Option<PageInfo> = None;
                let mut empty = Vec::new();
                for page in 0..n {
                    check(page, "Texto")?;
                    let job = self.whole_page(page, with_images);
                    let (info, mut p) = self.pieces(&job, with_images)?;
                    if !p.iter().any(|x| matches!(x, Piece::Para(_) | Piece::Table(_))) {
                        empty.push(page + 1);
                    }
                    p.iter_mut().for_each(|x| resolve_links(&info, x));
                    if page > 0 {
                        all.push(Piece::PageBreak);
                    }
                    all.extend(p);
                    first.get_or_insert(PageInfo { width: info.width, height: info.height, ..Default::default() });
                }
                if empty.len() == n {
                    return Err("O documento não tem texto. Se for digitalizado, use \"Reconhecer texto\" primeiro.".into());
                }
                prog(1.0, "Gravando…".into());
                clip::save_text(&first.unwrap_or_default(), &all, fmt, path)?;
                let mut msg = format!("Texto de {} salvo: {}", plural(n, "página", "páginas"), path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
                if !empty.is_empty() {
                    msg += &format!(". Sem texto (digitalizadas?): {}", pages_list(&empty));
                }
                Ok(msg)
            }
            Export::Tables { dir } => {
                mkdir(dir)?;
                let mut saved = 0;
                for page in 0..n {
                    check(page, "Tabelas")?;
                    let Ok((info, blocks)) = self.blocks(page) else { continue };
                    for (k, t) in info.tables.iter().enumerate() {
                        let sel: Vec<usize> = (0..blocks.len()).filter(|&i| blocks[i].cell.is_some_and(|c| c.table == t.id)).collect();
                        // uma célula só não é tabela (moldura, caixa de destaque)
                        if sel.iter().filter(|&&i| !blocks[i].text().trim().is_empty()).count() < 2 {
                            continue;
                        }
                        let p = extract::pieces(&info, &blocks, &sel);
                        let data = clip::text_bytes(&info, &p, TextFormat::Csv);
                        clip::write_unique(dir, &self.stem(page, &format!("tabela {}", k + 1)), "csv", &data)?;
                        saved += 1;
                    }
                }
                if saved == 0 {
                    return Err("Nenhuma tabela encontrada no documento.".into());
                }
                Ok(format!("{} (CSV, abre no Excel) em {}", plural(saved, "tabela salva", "tabelas salvas"), dir.display()))
            }
        }
    }

    /// A página inteira como seleção: parágrafos soltos, tabelas e (com
    /// `with_images`) as imagens.
    fn whole_page(&self, page: usize, with_images: bool) -> Job {
        let mut items = Vec::new();
        let objs = if with_images { self.ses.objects(page).unwrap_or_default() } else { Vec::new() };
        let size = self.size(page);
        // gráficos e desenhos entram como imagem, já com os seus rótulos
        let drawings: Vec<&PdfObject> = objs.iter().filter(|o| o.kind != "imagem" && !tiny_drawing(o.rect, size)).collect();
        let inside = |r: [f32; 4]| drawings.iter().any(|o| r[0] >= o.rect[0] - 0.005 && r[1] >= o.rect[1] - 0.005 && r[2] <= o.rect[2] + 0.005 && r[3] <= o.rect[3] + 0.005);
        if let Ok((info, blocks)) = self.blocks(page) {
            let mut tables = Vec::new();
            for (i, b) in blocks.iter().enumerate() {
                match b.cell {
                    None if !inside(b.rect) => items.push(Item::Block(i)),
                    Some(c) if !tables.contains(&c.table) => {
                        tables.push(c.table);
                        if !info.tables.iter().find(|t| t.id == c.table).is_some_and(|t| inside(t.rect)) {
                            items.push(Item::Table(c.table));
                        }
                    }
                    _ => {}
                }
            }
        }
        for o in &objs {
            if o.kind == "imagem" && !tiny_drawing(o.rect, size) {
                items.push(Item::Object(o.id));
            }
        }
        for o in drawings {
            items.push(Item::Object(o.id));
        }
        Job { page, items }
    }

    /// OCR da seleção: recorte a 300 ppp → PDF de uma página → OCR → texto.
    fn ocr_selection(&self, job: &Job, lang: &str, cancel: &AtomicBool) -> Result<(Clip, Vec<String>), String> {
        let r = self.bbox(job).ok_or("Nada selecionado")?;
        let img = self.doc.render_region(job.page, r, 300.0, false, false)?;
        let (tin, tout) = (jobs::temp_pdf("ocr-sel-in"), jobs::temp_pdf("ocr-sel-out"));
        let run = || -> Result<String, String> {
            let mut w = filume_core::PdfWriter::new()?;
            w.add_image(&img, 300.0, 92, 0)?;
            w.save(&tin)?;
            jobs::ocr_pdf(&tin, &tout, lang, &|_, _| {}, cancel)?;
            let d = PdfDoc::open(&tout, None).map_err(|e| e.message)?;
            let (chars, fonts) = d.page_rich_text(0)?;
            let p = extract::range_pieces(&chars, &fonts, 0, chars.len().saturating_sub(1));
            Ok(extract::to_text(&p))
        };
        let r = run();
        let _ = std::fs::remove_file(&tin);
        let _ = std::fs::remove_file(&tout);
        let text = r?;
        if text.trim().is_empty() {
            return Err("Nenhum texto reconhecido na seleção.".into());
        }
        Ok((clip::plain_clip(text.trim_end()), Vec::new()))
    }
}

/// "1, 3, 5–8"
fn pages_list(p: &[usize]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < p.len() {
        let mut j = i;
        while j + 1 < p.len() && p[j + 1] == p[j] + 1 {
            j += 1;
        }
        out.push(if j > i + 1 { format!("{}–{}", p[i], p[j]) } else if j == i + 1 { format!("{}, {}", p[i], p[j]) } else { p[i].to_string() });
        i = j + 1;
    }
    out.join(", ")
}

/// Troca as páginas `pages` da cópia de trabalho pela versão com OCR; grava
/// uma nova cópia e devolve o caminho.
fn ocr_pages(c: &Ctx, pages: &[usize], lang: &str, prog: &dyn Fn(f32, String), cancel: &AtomicBool) -> Result<PathBuf, String> {
    let n = c.doc.page_count();
    let (tin, tout) = (jobs::temp_pdf("ocr-in"), jobs::temp_pdf("ocr-out"));
    let run = || -> Result<PathBuf, String> {
        let mut w = filume_core::PdfWriter::new()?;
        for &p in pages {
            w.add_page(&c.doc, p, 0)?;
        }
        w.save(&tin)?;
        prog(0.0, format!("Reconhecendo texto em {}…", plural(pages.len(), "página", "páginas")));
        jobs::ocr_pdf(&tin, &tout, lang, &|i, t| prog(i as f32 / t.max(1) as f32, format!("Reconhecendo texto: página {} de {t}", i + 1)), cancel)?;
        let ocr = PdfDoc::open(&tout, None).map_err(|e| e.message)?;
        if ocr.page_count() != pages.len() {
            return Err("O OCR devolveu um número diferente de páginas.".into());
        }
        let mut w = filume_core::PdfWriter::new()?;
        for i in 0..n {
            match pages.iter().position(|&p| p == i) {
                Some(k) => w.add_page(&ocr, k, 0)?,
                None => w.add_page(&c.doc, i, 0)?,
            }
        }
        let out = jobs::temp_pdf("extrair");
        w.save(&out)?;
        Ok(out)
    };
    let r = run();
    let _ = std::fs::remove_file(&tin);
    let _ = std::fs::remove_file(&tout);
    r
}

fn worker(from: LoadFrom, stem_of: PathBuf, rx: Receiver<Req>, tx: Sender<Resp>, ctx: egui::Context, cancel: Arc<AtomicBool>) {
    let send = |r: Resp| {
        let _ = tx.send(r);
        ctx.request_repaint();
    };
    // trabalha numa cópia: o arquivo do usuário pode mudar enquanto o painel está aberto
    let mut tmp = jobs::temp_pdf("extrair");
    let prepared = match &from {
        LoadFrom::File(p, pw) => std::fs::copy(p, &tmp).map(|_| pw.clone()).map_err(|e| format!("Não foi possível ler o arquivo: {e}")),
        LoadFrom::Pages(pages) => jobs::write_pdf(pages, &tmp, 95).map(|_| None),
    };
    drop(from);
    let opened = prepared.and_then(|pw| {
        let c = Ctx::open(&tmp, pw.as_deref(), stem_of.clone())?;
        let info = filume_core::protect::info(&tmp, pw.as_deref()).ok();
        // o autor pode proibir a cópia; quem abriu com a senha de permissões pode tudo
        let can_copy = info.is_none_or(|i| i.perms.copy != 0 || i.owner != 0);
        Ok((c, pw, can_copy))
    });
    let (c, mut pw, can_copy) = match opened {
        Ok(x) => x,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            send(Resp::Failed(e));
            return;
        }
    };
    let mut c = Some(c);
    let sizes = {
        let c = c.as_ref().unwrap();
        (0..c.doc.page_count()).map(|i| c.size(i)).collect()
    };
    send(Resp::Opened { sizes, can_copy });
    let scan = |c: &Ctx| (0..c.doc.page_count()).filter(|&i| !PageText { chars: c.doc.page_text(i).unwrap_or_default() }.has_text()).collect::<Vec<_>>();
    send(Resp::NoText(scan(c.as_ref().unwrap())));
    // exportação em andamento (thread própria, com o seu próprio documento aberto)
    let mut export: Option<std::thread::JoinHandle<()>> = None;
    let mut ocr_done: Vec<usize> = Vec::new();
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        while let Ok(r) = rx.try_recv() {
            batch.push(r);
        }
        for r in batch {
            let cx = c.as_ref().unwrap();
            match r {
                Req::Page(page) => {
                    let (info, blocks) = cx.blocks(page).unwrap_or_else(|_| (PageInfo { error: true, ..Default::default() }, Vec::new()));
                    let objs = cx.ses.objects(page).unwrap_or_default();
                    let text = PageText { chars: cx.doc.page_text(page).unwrap_or_default() };
                    let images = cx.doc.page_images(page).unwrap_or_default();
                    send(Resp::Page { page, info, blocks, objs, text, images });
                }
                Req::Render { page, px } => {
                    if let Ok(img) = cx.doc.render(page, px, px * 4) {
                        send(Resp::Image { page, px, img });
                    }
                }
                Req::Copy { seq, job, mode } => {
                    let result = if can_copy { cx.copy(&job, mode) } else { Err(NO_COPY.into()) };
                    send(Resp::Copied { seq, result });
                }
                Req::Save { seq, job, path } => {
                    let result = if can_copy { cx.save(&job, &path) } else { Err(NO_COPY.into()) };
                    send(Resp::Saved { seq, result });
                }
                Req::Export { seq, what } => {
                    if !can_copy {
                        send(Resp::Exported { seq, result: Err(NO_COPY.into()) });
                        continue;
                    }
                    if let Some(h) = export.take() {
                        let _ = h.join();
                    }
                    cancel.store(false, Ordering::Relaxed);
                    let (path, pw, stem_of, tx, ctx, cancel, ocr) = (tmp.clone(), pw.clone(), stem_of.clone(), tx.clone(), ctx.clone(), cancel.clone(), ocr_done.clone());
                    export = std::thread::Builder::new()
                        .name("extrair-doc".into())
                        .spawn(move || {
                            let send = |r: Resp| {
                                let _ = tx.send(r);
                                ctx.request_repaint();
                            };
                            let prog = |frac: f32, msg: String| send(Resp::Progress { seq, frac, msg });
                            let result = Ctx::open(&path, pw.as_deref(), stem_of).and_then(|mut c| {
                                c.ocr = ocr;
                                c.export(&what, &prog, &cancel)
                            });
                            send(Resp::Exported { seq, result });
                        })
                        .ok();
                }
                Req::OcrPages { seq, pages, lang } => {
                    if let Some(h) = export.take() {
                        let _ = h.join(); // a exportação usa a cópia atual
                    }
                    cancel.store(false, Ordering::Relaxed);
                    let prog = |frac: f32, msg: String| send(Resp::Progress { seq, frac, msg });
                    let result = match ocr_pages(cx, &pages, &lang, &prog, &cancel) {
                        Ok(new) => {
                            // troca a cópia de trabalho (a nova não tem senha)
                            c.take(); // fecha a cópia antiga antes de apagá-la
                            match Ctx::open(&new, None, stem_of.clone()) {
                                Ok(mut nc) => {
                                    let _ = std::fs::remove_file(&tmp);
                                    tmp = new;
                                    pw = None;
                                    let still = scan(&nc);
                                    let got = pages.iter().filter(|p| !still.contains(p)).count();
                                    ocr_done.extend(pages.iter().filter(|p| !still.contains(p)));
                                    nc.ocr = ocr_done.clone();
                                    c = Some(nc);
                                    send(Resp::NoText(still));
                                    if got == 0 {
                                        Err("Nenhum texto foi reconhecido. A página pode estar em branco, ser só imagem ou estar em outro idioma.".into())
                                    } else {
                                        Ok(format!("Texto reconhecido em {}. Agora dá para selecionar e copiar.", plural(got, "página", "páginas")))
                                    }
                                }
                                Err(e) => {
                                    // volta para a cópia anterior
                                    c = Ctx::open(&tmp, pw.as_deref(), stem_of.clone()).ok();
                                    let _ = std::fs::remove_file(&new);
                                    Err(e)
                                }
                            }
                        }
                        Err(e) => Err(e),
                    };
                    if c.is_none() {
                        send(Resp::Failed("Não foi possível reabrir o documento depois do OCR.".into()));
                        break;
                    }
                    send(Resp::Reloaded { seq, pages, result });
                }
                Req::Prepare { seq, job } => {
                    let clip = if can_copy { cx.copy(&job, Mode::Normal).ok().map(|(c, _)| c) } else { None };
                    send(Resp::Prepared { seq, clip });
                }
                Req::OcrSelection { seq, job, lang } => {
                    cancel.store(false, Ordering::Relaxed);
                    let result = if can_copy { cx.ocr_selection(&job, &lang, &cancel) } else { Err(NO_COPY.into()) };
                    send(Resp::Copied { seq, result });
                }
            }
        }
        if c.is_none() {
            break;
        }
    }
    cancel.store(true, Ordering::Relaxed);
    if let Some(h) = export.take() {
        let _ = h.join();
    }
    drop(c);
    let _ = std::fs::remove_file(&tmp);
}

const NO_COPY: &str = "O autor deste PDF não permite copiar o conteúdo. Abra-o com a senha de permissões (Proteger PDF) para extrair.";

// ------------------------------------------------------------------ painel

#[derive(Default)]
struct PageState {
    info: Option<PageInfo>,
    blocks: Vec<Block>,
    objs: Vec<PdfObject>,
    text: Option<PageText>,
    images: Vec<extract::PageImage>,
    asked: bool,
    tex: Option<(u32, egui::TextureHandle)>,
    tex_asked: Option<u32>,
    size: (f32, f32),
}

enum Load {
    Loading,
    Ready,
    Failed(String),
}

#[derive(Clone, Copy)]
enum Drag {
    Range { page: usize, anchor: usize, head: usize },
    Area { page: usize, from: (f32, f32), to: (f32, f32) },
    /// Arrastando a seleção para fora (outro programa).
    Out { page: usize },
}

pub struct ExtractPanel {
    tx: Sender<Req>,
    rx: Receiver<Resp>,
    load: Load,
    can_copy: bool,
    pages: Vec<PageState>,
    page: usize,
    items: Vec<Item>,
    drag: Option<Drag>,
    seq: u64,
    /// Operação em andamento (seq, descrição).
    running: Option<(u64, &'static str)>,
    /// Resultado da última operação (ícone, cor de aviso?, texto).
    last: Option<(bool, String)>,
    notes: Vec<String>,
    /// Seleção a que `last` se refere (o aviso some quando ela muda).
    last_items: Vec<Item>,
    current: usize,
    cancel: Arc<AtomicBool>,
    /// Progresso da operação longa (documento inteiro, OCR).
    progress: Option<(f32, String)>,
    /// Páginas sem texto (None até o worker terminar de verificar).
    no_text: Option<Vec<usize>>,
    skip_small: bool,
    draw_fmt: DrawingFormat,
    ocr_ok: bool,
    /// Resultado da última operação no documento inteiro.
    doc_last: Option<(bool, String)>,
    /// Formatos prontos para arrastar: (seq do pedido, seleção a que se referem, pacote).
    prep: Option<(u64, Job, Option<Clip>)>,
    /// O arraste do Windows engoliu a soltura do botão: avisar o egui.
    pub(crate) release_pointer: Option<egui::Pos2>,
}

impl ExtractPanel {
    fn new(ctx: &egui::Context, pages: Vec<Page>, stem_of: PathBuf) -> ExtractPanel {
        let (tx, wrx) = channel();
        let (wtx, rx) = channel();
        let from = match original_of(&pages) {
            Some((path, pw)) => LoadFrom::File(path, pw),
            None => LoadFrom::Pages(pages),
        };
        let c = ctx.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let wc = cancel.clone();
        std::thread::Builder::new().name("extrair".into()).spawn(move || worker(from, stem_of, wrx, wtx, c, wc)).expect("thread");
        let mut e = ExtractPanel {
            tx,
            rx,
            load: Load::Loading,
            can_copy: true,
            pages: Vec::new(),
            page: 0,
            items: Vec::new(),
            drag: None,
            seq: 0,
            running: None,
            last: None,
            notes: Vec::new(),
            last_items: Vec::new(),
            current: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            progress: None,
            no_text: None,
            skip_small: true,
            draw_fmt: DrawingFormat::Svg,
            ocr_ok: jobs::ocr_available(),
            doc_last: None,
            prep: None,
            release_pointer: None,
        };
        e.cancel = cancel;
        e
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    #[cfg(test)]
    fn dummy() -> ExtractPanel {
        let (tx, _) = channel();
        let (_, rx) = channel();
        ExtractPanel {
            tx,
            rx,
            load: Load::Ready,
            can_copy: true,
            pages: Vec::new(),
            page: 0,
            items: Vec::new(),
            drag: None,
            seq: 0,
            running: None,
            last: None,
            notes: Vec::new(),
            last_items: Vec::new(),
            current: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            progress: None,
            no_text: None,
            skip_small: true,
            draw_fmt: DrawingFormat::Svg,
            ocr_ok: false,
            doc_last: None,
            prep: None,
            release_pointer: None,
        }
    }

    fn send(&self, r: Req) {
        let _ = self.tx.send(r);
    }

    fn poll(&mut self, ctx: &egui::Context) -> Vec<(bool, String)> {
        let mut toasts = Vec::new();
        while let Ok(r) = self.rx.try_recv() {
            match r {
                Resp::Opened { sizes, can_copy } => {
                    self.load = Load::Ready;
                    self.can_copy = can_copy;
                    self.pages = sizes.into_iter().map(|size| PageState { size, ..Default::default() }).collect();
                }
                Resp::Failed(e) => self.load = Load::Failed(e),
                Resp::Page { page, info, blocks, objs, text, images } => {
                    if let Some(ps) = self.pages.get_mut(page) {
                        ps.info = Some(info);
                        ps.blocks = blocks;
                        ps.objs = objs;
                        ps.text = Some(text);
                        ps.images = images;
                    }
                }
                Resp::Image { page, px, img } => {
                    if let Some(ps) = self.pages.get_mut(page) {
                        if ps.tex.as_ref().is_none_or(|t| t.0 <= px) {
                            let ci = egui::ColorImage::from_rgba_unmultiplied(img.size(), img.pixels());
                            ps.tex = Some((px, ctx.load_texture(format!("extrair-{page}-{px}"), ci, egui::TextureOptions::LINEAR)));
                        }
                    }
                }
                Resp::Copied { seq, result } => {
                    if self.running.is_some_and(|r| r.0 == seq) {
                        self.running = None;
                    }
                    match result {
                        Ok((c, notes)) => {
                            let (ok, msg) = put_on_clipboard(ctx, &c);
                            self.notes = notes;
                            self.last = Some((ok, msg.clone()));
                            toasts.push((ok, msg));
                        }
                        Err(e) => {
                            self.last = Some((false, e.clone()));
                            toasts.push((false, e));
                        }
                    }
                }
                Resp::Saved { seq, result } => {
                    if self.running.is_some_and(|r| r.0 == seq) {
                        self.running = None;
                    }
                    let (ok, msg) = match result {
                        Ok(p) => (true, format!("Salvo: {}", p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())),
                        Err(e) => (false, e),
                    };
                    self.last = Some((ok, msg.clone()));
                    toasts.push((ok, msg));
                }
                Resp::NoText(v) => self.no_text = Some(v),
                Resp::Prepared { seq, clip } => {
                    if let Some(p) = self.prep.as_mut().filter(|p| p.0 == seq) {
                        p.2 = clip;
                    }
                }
                Resp::Progress { seq, frac, msg } => {
                    if self.running.is_some_and(|r| r.0 == seq) {
                        self.progress = Some((frac, msg));
                    }
                }
                Resp::Exported { seq, result } => {
                    if self.running.is_some_and(|r| r.0 == seq) {
                        self.running = None;
                        self.progress = None;
                    }
                    let (ok, msg) = match result {
                        Ok(m) => (true, m),
                        Err(e) => (false, e),
                    };
                    self.doc_last = Some((ok, msg.clone()));
                    toasts.push((ok, msg));
                }
                Resp::Reloaded { seq, pages, result } => {
                    if self.running.is_some_and(|r| r.0 == seq) {
                        self.running = None;
                        self.progress = None;
                    }
                    if result.is_ok() {
                        for &pg in &pages {
                            if let Some(ps) = self.pages.get_mut(pg) {
                                let size = ps.size;
                                *ps = PageState { size, ..Default::default() };
                            }
                        }
                        if pages.contains(&self.page) {
                            self.items.clear();
                        }
                    }
                    let (ok, msg) = match result {
                        Ok(m) => (true, m),
                        Err(e) => (false, e),
                    };
                    self.doc_last = Some((ok, msg.clone()));
                    toasts.push((ok, msg));
                }
            }
        }
        toasts
    }

    fn job(&self) -> Option<Job> {
        (!self.items.is_empty()).then(|| Job { page: self.page, items: self.items.clone() })
    }

    /// Começa uma operação longa (documento inteiro ou OCR).
    fn start_long(&mut self, what: &'static str) -> Option<u64> {
        if self.running.is_some() || !matches!(self.load, Load::Ready) {
            return None;
        }
        self.seq += 1;
        self.running = Some((self.seq, what));
        self.progress = Some((0.0, what.to_string()));
        self.doc_last = None;
        Some(self.seq)
    }

    fn ocr_pages(&mut self, pages: Vec<usize>, lang: String) {
        if pages.is_empty() {
            return;
        }
        if let Some(seq) = self.start_long("Reconhecendo texto…") {
            self.send(Req::OcrPages { seq, pages, lang });
        }
    }

    fn ocr_selection(&mut self, lang: String) {
        let Some(job) = self.job() else { return };
        if self.running.is_some() {
            return;
        }
        self.seq += 1;
        self.last_items = self.items.clone();
        self.notes.clear();
        self.running = Some((self.seq, "Reconhecendo o texto da seleção…"));
        self.send(Req::OcrSelection { seq: self.seq, job, lang });
    }

    /// Pede os formatos da seleção atual (para o arraste começar sem espera).
    fn prepare_drag(&mut self) {
        if !Clip::supported() || !self.can_copy || !matches!(self.load, Load::Ready) {
            return;
        }
        let Some(job) = self.job() else {
            self.prep = None;
            return;
        };
        if self.prep.as_ref().is_some_and(|p| p.1.page == job.page && p.1.items == job.items) {
            return;
        }
        self.seq += 1;
        self.prep = Some((self.seq, job.clone(), None));
        self.send(Req::Prepare { seq: self.seq, job });
    }

    /// Pacote pronto para a seleção atual.
    fn ready_clip(&self) -> Option<&Clip> {
        let p = self.prep.as_ref()?;
        (p.1.page == self.page && p.1.items == self.items).then_some(p.2.as_ref()).flatten()
    }

    /// O ponto (normalizado) está sobre algo selecionado nesta página?
    fn on_selection(&self, page: usize, (x, y): (f32, f32)) -> bool {
        self.page == page && self.items.iter().any(|it| self.item_rects(page, it).iter().any(|r| x >= r[0] - 0.003 && x <= r[2] + 0.003 && y >= r[1] - 0.003 && y <= r[3] + 0.003))
    }

    fn run_copy(&mut self, mode: Mode) {
        let Some(job) = self.job() else { return };
        if self.running.is_some() {
            return;
        }
        self.seq += 1;
        self.last_items = self.items.clone();
        self.notes.clear();
        self.running = Some((self.seq, "Preparando a cópia…"));
        self.send(Req::Copy { seq: self.seq, job, mode });
    }

    fn kind(&self) -> Kind {
        let Some(ps) = self.pages.get(self.page) else { return Kind::Nothing };
        let mut text = false;
        let mut image = false;
        let mut drawing = false;
        for it in &self.items {
            match *it {
                Item::Block(_) | Item::Table(_) | Item::Range(..) => text = true,
                Item::Object(id) => match ps.objs.iter().find(|o| o.id == id).map(|o| o.kind.as_str()) {
                    Some("imagem") => image = true,
                    _ => drawing = true,
                },
                Item::Area(_) => drawing = true,
            }
        }
        match (text, image, drawing, self.items.len()) {
            (_, _, _, 0) => Kind::Nothing,
            (true, false, false, _) => Kind::Text,
            (false, true, false, 1) => Kind::Image,
            (false, _, _, 1) => Kind::Drawing,
            _ => Kind::Mixed,
        }
    }

    fn summary(&self) -> String {
        let Some(ps) = self.pages.get(self.page) else { return String::new() };
        let (mut para, mut tab, mut img, mut draw, mut area, mut range) = (0, 0, 0, 0, 0, 0);
        for it in &self.items {
            match *it {
                Item::Block(_) => para += 1,
                Item::Table(_) => tab += 1,
                Item::Range(..) => range += 1,
                Item::Area(_) => area += 1,
                Item::Object(id) => match ps.objs.iter().find(|o| o.id == id).map(|o| o.kind.as_str()) {
                    Some("imagem") => img += 1,
                    _ => draw += 1,
                },
            }
        }
        let mut parts = Vec::new();
        let mut add = |n: usize, one: &str, many: &str| {
            if n == 1 {
                parts.push(format!("1 {one}"));
            } else if n > 1 {
                parts.push(format!("{n} {many}"));
            }
        };
        add(range, "trecho de texto", "trechos de texto");
        add(para, "parágrafo", "parágrafos");
        add(tab, "tabela", "tabelas");
        add(img, "imagem", "imagens");
        add(draw, "desenho", "desenhos");
        add(area, "área", "áreas");
        format!("Página {} · {}", self.page + 1, parts.join(", "))
    }

    /// Elemento sob o ponto (normalizado): o menor que o contém.
    fn hit(&self, page: usize, (x, y): (f32, f32)) -> Option<(Item, [f32; 4], &'static str)> {
        let ps = self.pages.get(page)?;
        let inside = |r: [f32; 4], pad: f32| x >= r[0] - pad && x <= r[2] + pad && y >= r[1] - pad && y <= r[3] + pad;
        let area = |r: [f32; 4]| (r[2] - r[0]) * (r[3] - r[1]);
        let mut best: Option<(f32, Item, [f32; 4], &'static str)> = None;
        let mut consider = |it: Item, r: [f32; 4], label: &'static str, bias: f32| {
            let a = area(r) * bias;
            if best.as_ref().is_none_or(|b| a < b.0) {
                best = Some((a, it, r, label));
            }
        };
        for (i, b) in ps.blocks.iter().enumerate() {
            if !inside(b.rect, 0.004) {
                continue;
            }
            match b.cell {
                Some(c) => {
                    if let Some(t) = ps.info.as_ref().and_then(|inf| inf.tables.iter().find(|t| t.id == c.table)) {
                        consider(Item::Table(t.id), t.rect, "Tabela", 1.0);
                    }
                }
                None => consider(Item::Block(i), b.rect, "Parágrafo", 1.0),
            }
        }
        // tabela: qualquer ponto dentro dela (inclusive bordas e células vazias)
        for t in ps.info.iter().flat_map(|inf| inf.tables.iter()) {
            // grade sem texto (fundo de gráfico, moldura) não é tabela
            let has_text = ps.blocks.iter().any(|b| b.cell.is_some_and(|c| c.table == t.id));
            if has_text && inside(t.rect, 0.002) {
                consider(Item::Table(t.id), t.rect, "Tabela", 1.0);
            }
        }
        for o in &ps.objs {
            if inside(o.rect, 0.0) {
                let label = match o.kind.as_str() {
                    "imagem" => "Imagem",
                    "grupo" => "Grupo",
                    _ => "Desenho",
                };
                // texto sobre uma imagem grande vence a imagem
                consider(Item::Object(o.id), o.rect, label, 1.05);
            }
        }
        best.map(|(_, it, r, l)| (it, r, l))
    }

    /// Todos os elementos da página.
    fn select_all(&mut self, page: usize) {
        let Some(ps) = self.pages.get(page) else { return };
        let mut items = Vec::new();
        for (i, b) in ps.blocks.iter().enumerate() {
            match b.cell {
                Some(c) => {
                    if !items.contains(&Item::Table(c.table)) {
                        items.push(Item::Table(c.table));
                    }
                }
                None => items.push(Item::Block(i)),
            }
        }
        items.extend(ps.objs.iter().map(|o| Item::Object(o.id)));
        if items.is_empty() {
            items.push(Item::Area([0.0, 0.0, 1.0, 1.0]));
        }
        self.page = page;
        self.items = items;
    }

    fn select(&mut self, page: usize, it: Item, add: bool) {
        if add && page == self.page {
            if let Some(k) = self.items.iter().position(|x| *x == it) {
                self.items.remove(k);
            } else {
                self.items.push(it);
            }
        } else {
            self.page = page;
            self.items = vec![it];
        }
    }

    /// Caixas de tela de um item (trechos: uma por linha).
    fn item_rects(&self, page: usize, it: &Item) -> Vec<[f32; 4]> {
        let Some(ps) = self.pages.get(page) else { return Vec::new() };
        match *it {
            Item::Block(i) => ps.blocks.get(i).map(|b| vec![b.rect]).unwrap_or_default(),
            Item::Table(t) => ps.info.as_ref().and_then(|inf| inf.tables.iter().find(|x| x.id == t)).map(|t| vec![t.rect]).unwrap_or_default(),
            Item::Object(id) => ps.objs.iter().find(|o| o.id == id).map(|o| vec![o.rect]).unwrap_or_default(),
            Item::Area(r) => vec![r],
            Item::Range(a, b) => ps.text.as_ref().map(|t| selection_lines(t, a.min(b), a.max(b))).unwrap_or_default(),
        }
    }
}

/// Caractere sob o ponto normalizado (dentro da caixa dele, com pequena folga).
fn char_under(t: Option<&PageText>, (nx, ny): (f32, f32)) -> Option<usize> {
    let t = t?;
    let k = nearest_char(t, (nx, ny))?;
    let r = t.chars[k].rect?;
    (nx >= r[0] - 0.006 && nx <= r[2] + 0.006 && ny >= r[1] - 0.004 && ny <= r[3] + 0.004).then_some(k)
}

/// Grava na área de transferência; fora do Windows, só o texto (via egui).
/// Nome do idioma do OCR para mostrar.
fn lang_name(code: &str) -> String {
    code.split('+')
        .map(|c| match c {
            "por" => "português",
            "eng" => "inglês",
            "spa" => "espanhol",
            "fra" => "francês",
            "deu" => "alemão",
            "ita" => "italiano",
            o => o,
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

fn put_on_clipboard(ctx: &egui::Context, c: &Clip) -> (bool, String) {
    let what = describe(c);
    // diagnóstico: FIPDF_CLIP_DUMP=pasta grava cada formato copiado num arquivo
    if let Some(dir) = std::env::var_os("FIPDF_CLIP_DUMP") {
        let dir = PathBuf::from(dir);
        let n = std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0);
        let _ = std::fs::create_dir_all(&dir);
        for f in c.formats() {
            let _ = std::fs::write(dir.join(format!("{n:03}.{f}")), c.get(f).unwrap_or_default());
        }
    }
    if Clip::supported() {
        match c.copy() {
            Ok(_) => (true, format!("Copiado: {what}. Cole com Ctrl+V.")),
            Err(e) => (false, e),
        }
    } else if let Some(t) = c.get("text") {
        ctx.copy_text(String::from_utf8_lossy(t).into_owned());
        (true, "Copiado como texto (nesta plataforma só o texto vai para a área de transferência).".into())
    } else {
        (false, "Nesta plataforma só é possível copiar texto. Use \"Salvar como…\".".into())
    }
}

fn describe(c: &Clip) -> String {
    let f = c.formats();
    let has = |k: &str| f.contains(&k);
    let mut parts = Vec::new();
    if has("rtf") || has("html") {
        parts.push("texto formatado");
    } else if has("text") {
        parts.push("texto");
    }
    if has("emf") || has("svg") {
        parts.push("desenho vetorial");
    }
    if has("png") {
        parts.push("imagem");
    }
    if has("files") {
        parts.push("arquivo");
    }
    parts.join(", ")
}

/// Formatos do "Salvar como" para o tipo de seleção: (rótulo, extensões).
fn save_filters(kind: Kind, orig_jpeg: bool, has_table: bool) -> Vec<(&'static str, &'static [&'static str])> {
    match kind {
        Kind::Image if orig_jpeg => vec![("Imagem original (JPEG, sem recompressão)", &["jpg"]), ("PNG", &["png"])],
        Kind::Image => vec![("Imagem original (PNG, com transparência)", &["png"]), ("JPEG", &["jpg"])],
        Kind::Drawing => vec![
            (DrawingFormat::Svg.label(), &["svg"]),
            (DrawingFormat::Emf.label(), &["emf"]),
            (DrawingFormat::Pdf.label(), &["pdf"]),
            (DrawingFormat::Png.label(), &["png"]),
        ],
        Kind::Text => {
            let mut v: Vec<(&'static str, &'static [&'static str])> = vec![
                (TextFormat::Rtf.label(), &["rtf"]),
                (TextFormat::Txt.label(), &["txt"]),
                (TextFormat::Html.label(), &["html"]),
                (TextFormat::Md.label(), &["md"]),
            ];
            if has_table {
                v.insert(0, (TextFormat::Csv.label(), &["csv"]));
            }
            v
        }
        Kind::Mixed | Kind::Nothing => vec![
            ("Documento formatado com imagens (.rtf, abre no Word)", &["rtf"]),
            ("Página da web com imagens (.html)", &["html"]),
            ("Imagem do trecho (.png)", &["png"]),
            ("PDF só com a seleção (.pdf)", &["pdf"]),
            (TextFormat::Txt.label(), &["txt"]),
        ],
    }
}

impl PdfApp {
    pub(crate) fn toggle_extract(&mut self, ctx: &egui::Context) {
        if let Some(e) = &self.extract {
            if e.busy() {
                self.toasts.info("Aguarde a cópia terminar.");
                return;
            }
            self.extract = None;
            return;
        }
        if self.ws.is_empty() {
            self.toasts.info("Abra um PDF para extrair texto, imagens e desenhos.");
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
        if !self.close_compare() {
            return;
        }
        self.compress = None;
        self.merge = None;
        self.split = None;
        self.protect = None;
        self.redact = None;
        self.sel = None;
        let pages = self.pages_for(crate::Scope::All);
        let stem = original_of(&pages).map(|(p, _)| p).unwrap_or_else(|| PathBuf::from(format!("{}.pdf", self.doc_name.clone().unwrap_or_else(|| "documento".into()))));
        self.extract = Some(ExtractPanel::new(ctx, pages, stem));
    }

    fn extract_toasts(&mut self, v: Vec<(bool, String)>) {
        for (ok, m) in v {
            if ok {
                self.toasts.success(m);
            } else {
                self.toasts.error(m);
            }
        }
    }

    fn extract_save(&mut self) {
        let Some(e) = &self.extract else { return };
        let Some(job) = e.job() else { return };
        if e.running.is_some() {
            return;
        }
        let kind = e.kind();
        let ps = &e.pages[e.page];
        let orig_jpeg = match job.items[..] {
            [Item::Object(id)] => ps.objs.iter().find(|o| o.id == id).and_then(|o| image_index(&ps.images, o.rect)).and_then(|k| ps.images.iter().find(|i| i.index == k)).is_some_and(|i| i.jpeg),
            _ => false,
        };
        let has_table = job.items.iter().any(|i| matches!(i, Item::Table(_)));
        let what = match kind {
            Kind::Image => "imagem",
            Kind::Drawing => "desenho",
            Kind::Text => "texto",
            _ => "seleção",
        };
        let filters = save_filters(kind, orig_jpeg, has_table);
        let base = self.doc_name.clone().unwrap_or_else(|| "documento".into());
        let name = format!("{base} p{} {what}.{}", job.page + 1, filters[0].1[0]);
        let mut d = self.dialog_dir(rfd::FileDialog::new()).set_title("Salvar como").set_file_name(&name);
        for (label, exts) in &filters {
            d = d.add_filter(*label, exts);
        }
        let Some(path) = d.save_file() else { return };
        // sem extensão: a do primeiro formato
        let path = if path.extension().is_none() { path.with_extension(filters[0].1[0]) } else { path };
        self.remember_dir(&path);
        let Some(e) = &mut self.extract else { return };
        e.seq += 1;
        e.last_items = e.items.clone();
        e.notes.clear();
        e.running = Some((e.seq, "Salvando…"));
        e.send(Req::Save { seq: e.seq, job, path });
    }

    /// "Documento inteiro": escolhe a pasta (ou o arquivo) e manda exportar.
    fn extract_export(&mut self, what: &str) {
        let Some(e) = &self.extract else { return };
        if e.running.is_some() {
            return;
        }
        let base = self.doc_name.clone().unwrap_or_else(|| "documento".into());
        let req = match what {
            "doc-text" => {
                let d = self
                    .dialog_dir(rfd::FileDialog::new())
                    .set_title("Salvar todo o texto")
                    .set_file_name(format!("{base}.rtf"))
                    .add_filter("Documento formatado (.rtf, abre no Word)", &["rtf"])
                    .add_filter("Página da web (.html)", &["html"])
                    .add_filter("Markdown (.md)", &["md"])
                    .add_filter("Texto (.txt)", &["txt"]);
                let Some(path) = d.save_file() else { return };
                let path = if path.extension().is_none() { path.with_extension("rtf") } else { path };
                self.remember_dir(&path);
                Export::Text { path }
            }
            _ => {
                let title = match what {
                    "images" => "Pasta para as imagens",
                    "drawings" => "Pasta para os desenhos",
                    _ => "Pasta para as tabelas",
                };
                let Some(dir) = self.dialog_dir(rfd::FileDialog::new()).set_title(title).pick_folder() else { return };
                self.remember_dir(&dir);
                let e = self.extract.as_ref().unwrap();
                match what {
                    "images" => Export::Images { dir, skip_small: e.skip_small },
                    "drawings" => Export::Drawings { dir, fmt: e.draw_fmt, skip_small: e.skip_small },
                    _ => Export::Tables { dir },
                }
            }
        };
        let Some(e) = &mut self.extract else { return };
        if let Some(seq) = e.start_long("Exportando…") {
            e.send(Req::Export { seq, what: req });
        }
    }

    // ------------------------------------------------------------ visualização

    pub(crate) fn extract_view(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let t = match self.extract.as_mut() {
            Some(e) => e.poll(&ctx),
            None => return,
        };
        self.extract_toasts(t);
        let p = theme::palette(&ctx);
        let zoom = &mut self.reader_zoom;
        let Some(e) = self.extract.as_mut() else { return };
        match &e.load {
            Load::Loading => {
                ui.centered_and_justified(|ui| widgets::loading_indicator(ui, 40.0));
                return;
            }
            Load::Failed(err) => {
                let err = err.clone();
                ui.centered_and_justified(|ui| ui.label(RichText::new(format!("Não foi possível abrir: {err}")).color(p.danger)));
                return;
            }
            Load::Ready => {}
        }
        // teclado
        let mut save = false;
        let mut drag_toast: Option<(bool, String)> = None;
        let popup = egui::Popup::is_any_open(&ctx);
        if !ctx.wants_keyboard_input() && !popup {
            let (copy, all, esc) = ctx.input_mut(|i| {
                (
                    i.consume_key(Modifiers::COMMAND, Key::C) || i.events.iter().any(|ev| matches!(ev, egui::Event::Copy)),
                    i.consume_key(Modifiers::COMMAND, Key::A),
                    i.consume_key(Modifiers::NONE, Key::Escape),
                )
            });
            if copy {
                e.run_copy(Mode::Normal);
            }
            if all {
                let cur = e.current;
                e.select_all(cur);
            }
            if esc {
                e.items.clear();
                e.drag = None;
            }
            save = ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S));
        }
        // barra superior
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            let hint = "Clique num elemento · Ctrl+clique soma · arraste no texto para um trecho, fora dele para uma área · Ctrl+C copia";
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::icon_button_sized(ui, icons::MAGNIFYING_GLASS_PLUS, "Aumentar", 32.0, None).clicked() {
                    *zoom = (*zoom * 1.15).min(3.0);
                }
                ui.label(RichText::new(format!("{:.0}%", *zoom * 100.0)).font(font(12.5)).color(p.text_muted));
                if widgets::icon_button_sized(ui, icons::MAGNIFYING_GLASS_MINUS, "Diminuir", 32.0, None).clicked() {
                    *zoom = (*zoom / 1.15).max(0.4);
                }
                ui.add_space(8.0);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(hint).font(font(12.5)).color(p.text_muted)).truncate()).on_hover_text(hint);
                });
            });
        });
        ui.add_space(4.0);
        let zoom_delta = ctx.input(|i| if i.modifiers.command { i.raw_scroll_delta.y } else { 0.0 });
        if zoom_delta != 0.0 && ui.rect_contains_pointer(ui.max_rect()) {
            *zoom = (*zoom * (1.0 + zoom_delta * 0.0015)).clamp(0.4, 3.0);
        }
        let zoom = *zoom;
        let pointer = ctx.input(|i| i.pointer.interact_pos());
        // modificadores do próprio clique (a tecla pode ser solta no mesmo quadro)
        let mods = ctx.input(|i| {
            i.events
                .iter()
                .rev()
                .find_map(|ev| match ev {
                    egui::Event::PointerButton { modifiers, .. } => Some(*modifiers),
                    _ => None,
                })
                .unwrap_or(i.modifiers)
        });
        let mut menu: Option<Mode> = None;
        let mut menu_save = false;
        let mut scroll = egui::ScrollArea::both().id_salt("extract-pages").auto_shrink([false, false]);
        if zoom_delta != 0.0 {
            scroll = scroll.scroll_source(egui::scroll_area::ScrollSource { mouse_wheel: false, ..Default::default() });
        }
        scroll.show(ui, |ui| {
            let avail = ui.available_width();
            let page_w = (avail - 48.0).clamp(200.0, 880.0) * zoom;
            let content_w = (page_w + 48.0).max(avail);
            let viewport = ui.clip_rect();
            let mut y = ui.cursor().top() + 12.0;
            let x0 = ui.cursor().left();
            let mut best = f32::MAX;
            let px = ((page_w * ctx.pixels_per_point()) as u32).clamp(256, 3000).div_ceil(128) * 128;
            for i in 0..e.pages.len() {
                let (w, h0) = e.pages[i].size;
                let h = page_w * h0.max(1.0) / w.max(1.0);
                let rect = Rect::from_min_size(egui::pos2(x0 + (content_w - page_w) / 2.0, y), Vec2::new(page_w, h));
                y += h + 18.0;
                let d = (rect.center().y.clamp(viewport.top(), viewport.bottom()) - viewport.center().y).abs() + if rect.intersects(viewport) { 0.0 } else { 1e6 };
                if d < best {
                    best = d;
                    e.current = i;
                }
                if !rect.intersects(viewport.expand(h)) {
                    continue;
                }
                {
                    let ps = &mut e.pages[i];
                    if !ps.asked {
                        ps.asked = true;
                        let _ = e.tx.send(Req::Page(i));
                    }
                    if ps.tex.as_ref().is_none_or(|t| t.0 < px) && ps.tex_asked.is_none_or(|a| a < px) {
                        ps.tex_asked = Some(px);
                        let _ = e.tx.send(Req::Render { page: i, px });
                    }
                }
                let painter = ui.painter().clone();
                painter.rect_filled(rect.translate(Vec2::new(0.0, 4.0)).expand(2.0), CornerRadius::same(6), Color32::from_black_alpha(if p.dark { 110 } else { 40 }));
                match &e.pages[i].tex {
                    Some((_, t)) => {
                        painter.image(t.id(), rect, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                    }
                    None => {
                        painter.rect_filled(rect, CornerRadius::same(2), Color32::from_gray(235));
                    }
                }
                let resp = ui.interact(rect, egui::Id::new(("extract-page", i)), Sense::click_and_drag());
                let to_screen = |r: [f32; 4]| Rect::from_min_max(egui::pos2(rect.left() + r[0] * rect.width(), rect.top() + r[1] * rect.height()), egui::pos2(rect.left() + r[2] * rect.width(), rect.top() + r[3] * rect.height()));
                let norm = |pos: egui::Pos2| (((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0), ((pos.y - rect.top()) / rect.height()).clamp(0.0, 1.0));
                let over = pointer.filter(|pt| rect.contains(*pt));
                // caractere sob o ponteiro (dentro da caixa dele)
                let char_at = |e: &ExtractPanel, pos: egui::Pos2| char_under(e.pages[i].text.as_ref(), norm(pos));
                let hit = over.and_then(|pt| e.hit(i, norm(pt)));
                // arrastar: trecho de texto (começando sobre texto) ou área
                if resp.drag_started() {
                    let origin = ctx.input(|inp| inp.pointer.press_origin()).unwrap_or_default();
                    e.drag = if Clip::supported() && !mods.shift && !mods.command && e.on_selection(i, norm(origin)) {
                        // sobre a seleção: leva para outro programa
                        Some(Drag::Out { page: i })
                    } else {
                        match (mods.shift, char_at(e, origin)) {
                            (false, Some(k)) => Some(Drag::Range { page: i, anchor: k, head: k }),
                            _ => Some(Drag::Area { page: i, from: norm(origin), to: norm(origin) }),
                        }
                    };
                }
                if let Some(Drag::Out { page }) = e.drag {
                    if page == i && resp.dragged() {
                        match e.ready_clip().cloned() {
                            Some(clip) => {
                                // laço do Windows até soltar; o egui não vê a soltura
                                e.drag = None;
                                e.release_pointer = Some(pointer.unwrap_or_default());
                                match clip.drag() {
                                    Ok(true) => drag_toast = Some((true, "Solto no outro programa.".to_string())),
                                    Ok(false) => {}
                                    Err(err) => drag_toast = Some((false, err)),
                                }
                            }
                            None => {
                                ctx.set_cursor_icon(egui::CursorIcon::Progress);
                                if e.prep.as_ref().is_some_and(|p| p.2.is_none() && p.1.items == e.items) {
                                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                                } else {
                                    e.prepare_drag();
                                }
                            }
                        }
                    }
                }
                if let (true, Some(pt)) = (resp.dragged(), pointer) {
                    let near = e.pages[i].text.as_ref().and_then(|t| nearest_char(t, norm(pt)));
                    match &mut e.drag {
                        Some(Drag::Range { page, head, .. }) if *page == i => {
                            if let Some(k) = near {
                                *head = k;
                            }
                        }
                        Some(Drag::Area { page, to, .. }) if *page == i => *to = norm(pt),
                        _ => {}
                    }
                }
                if resp.drag_stopped() {
                    match e.drag.take() {
                        // soltou antes de os formatos ficarem prontos
                        Some(Drag::Out { .. }) => {}
                        Some(Drag::Range { page, anchor, head }) if page == i => {
                            let it = Item::Range(anchor.min(head), anchor.max(head));
                            e.select(i, it, mods.command);
                        }
                        Some(Drag::Area { page, from, to }) if page == i => {
                            let r = [from.0.min(to.0), from.1.min(to.1), from.0.max(to.0), from.1.max(to.1)];
                            if (r[2] - r[0]) * rect.width() > 6.0 && (r[3] - r[1]) * rect.height() > 6.0 {
                                e.select(i, Item::Area(r), mods.command);
                            }
                        }
                        _ => {}
                    }
                }
                if resp.clicked() {
                    match hit {
                        Some((it, _, _)) => e.select(i, it, mods.command),
                        None if !mods.command => e.items.clear(),
                        None => {}
                    }
                }
                if resp.double_clicked() {
                    let word = pointer.and_then(|pt| char_at(e, pt)).and_then(|k| e.pages[i].text.as_ref().map(|t| word_bounds(t, k)));
                    if let Some((a, b)) = word {
                        e.select(i, Item::Range(a, b), false);
                    }
                }
                if resp.secondary_clicked() {
                    if let Some((it, _, _)) = hit {
                        let selected_here = e.page == i && e.items.iter().any(|x| *x == it || matches!(x, Item::Range(..) | Item::Area(_)));
                        if !selected_here {
                            e.select(i, it, false);
                        }
                    }
                }
                // cursor
                if e.drag.is_none() && resp.hovered() {
                    if Clip::supported() && !mods.shift && over.is_some_and(|pt| e.on_selection(i, norm(pt))) {
                        ctx.set_cursor_icon(egui::CursorIcon::Grab);
                    } else if over.and_then(|pt| char_at(e, pt)).is_some() && !mods.shift {
                        ctx.set_cursor_icon(egui::CursorIcon::Text);
                    } else if hit.is_some() {
                        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                    } else {
                        ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
                    }
                }
                // seleção
                let sel_fill = theme::mix(Color32::TRANSPARENT, p.primary, 0.16);
                let sel_stroke = Stroke::new(2.0_f32, p.primary);
                if e.page == i {
                    for it in &e.items {
                        for r in e.item_rects(i, it) {
                            let sr = to_screen(r);
                            match it {
                                Item::Range(..) => {
                                    painter.rect_filled(sr.expand2(Vec2::new(1.0, 2.0)), CornerRadius::same(2), theme::mix(Color32::TRANSPARENT, p.primary, 0.35));
                                }
                                Item::Area(_) => {
                                    painter.rect_filled(sr, CornerRadius::ZERO, sel_fill);
                                    dashed_rect(&painter, sr, sel_stroke);
                                }
                                _ => {
                                    painter.rect_filled(sr.expand(3.0), CornerRadius::same(4), sel_fill);
                                    painter.rect_stroke(sr.expand(3.0), CornerRadius::same(4), sel_stroke, StrokeKind::Outside);
                                }
                            }
                        }
                    }
                }
                // arraste em andamento
                match e.drag {
                    Some(Drag::Range { page, anchor, head }) if page == i => {
                        if let Some(t) = e.pages[i].text.as_ref() {
                            for r in selection_lines(t, anchor.min(head), anchor.max(head)) {
                                painter.rect_filled(to_screen(r).expand2(Vec2::new(1.0, 2.0)), CornerRadius::same(2), theme::mix(Color32::TRANSPARENT, p.primary, 0.35));
                            }
                        }
                    }
                    Some(Drag::Area { page, from, to }) if page == i => {
                        let r = to_screen([from.0.min(to.0), from.1.min(to.1), from.0.max(to.0), from.1.max(to.1)]);
                        painter.rect_filled(r, CornerRadius::ZERO, sel_fill);
                        dashed_rect(&painter, r, sel_stroke);
                    }
                    _ => {}
                }
                // contorno do elemento sob o ponteiro
                if e.drag.is_none() && !popup {
                    if let (Some((it, r, label)), Some(pt)) = (hit, over) {
                        let already = e.page == i && e.items.contains(&it);
                        if !already {
                            painter.rect_stroke(to_screen(r).expand(3.0), CornerRadius::same(4), Stroke::new(1.5_f32, theme::mix(Color32::TRANSPARENT, p.primary, 0.8)), StrokeKind::Outside);
                        }
                        let extra = match it {
                            Item::Table(t) => e.pages[i].info.as_ref().and_then(|inf| inf.tables.iter().find(|x| x.id == t)).map(|t| format!(" · {}×{}", t.rows, t.cols)).unwrap_or_default(),
                            Item::Object(id) => e.pages[i]
                                .objs
                                .iter()
                                .find(|o| o.id == id && o.kind == "imagem")
                                .and_then(|o| image_index(&e.pages[i].images, o.rect))
                                .and_then(|k| e.pages[i].images.iter().find(|im| im.index == k))
                                .map(|im| format!(" · {}×{} px", im.pixel_w, im.pixel_h))
                                .unwrap_or_default(),
                            _ => String::new(),
                        };
                        hover_tip(&ctx, &p, pt, &format!("{label}{extra}"));
                    }
                }
                let has_sel = e.page == i && !e.items.is_empty();
                resp.context_menu(|ui| {
                    if widgets::menu_item_enabled(ui, icons::COPY, "Copiar (Ctrl+C)", has_sel).clicked() {
                        menu = Some(Mode::Normal);
                        ui.close();
                    }
                    if widgets::menu_item_enabled(ui, icons::IMAGE, "Copiar como imagem", has_sel).clicked() {
                        menu = Some(Mode::Image);
                        ui.close();
                    }
                    if widgets::menu_item_enabled(ui, icons::CLIPBOARD_TEXT, "Copiar só o texto", has_sel).clicked() {
                        menu = Some(Mode::Text);
                        ui.close();
                    }
                    ui.separator();
                    if widgets::menu_item_enabled(ui, icons::FLOPPY_DISK, "Salvar como…", has_sel).clicked() {
                        menu_save = true;
                        ui.close();
                    }
                    if widgets::menu_item(ui, icons::SELECT_ALL, "Selecionar tudo da página").clicked() {
                        e.select_all(i);
                        ui.close();
                    }
                });
            }
            ui.allocate_rect(Rect::from_min_size(egui::pos2(x0, ui.cursor().top()), Vec2::new(content_w, (y - ui.cursor().top()).max(10.0))), Sense::hover());
        });
        if let Some(m) = menu {
            e.run_copy(m);
        }
        // formatos prontos antes de o usuário começar a arrastar
        e.prepare_drag();
        if let Some(t) = drag_toast {
            self.extract_toasts(vec![t]);
        }
        if menu_save || save {
            self.extract_save();
        }
    }

    // ------------------------------------------------------------------ painel

    pub(crate) fn extract_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let t = match self.extract.as_mut() {
            Some(e) => e.poll(&ctx),
            None => return,
        };
        self.extract_toasts(t);
        let p = theme::palette(&ctx);
        let mut close = false;
        let mut action: Option<&str> = None;
        panel_frame(&p).show(ui, |ui| {
            ui.set_min_height(ui.available_height());
            close = panel_header(ui, &p, icons::FILE_EXPORT, "Extrair", "Texto, imagens e desenhos");
            ui.add_space(10.0);
            let Some(e) = self.extract.as_mut() else { return };
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                match &e.load {
                    Load::Loading => {
                        ui.horizontal(|ui| {
                            widgets::loading_indicator(ui, 22.0);
                            ui.label(RichText::new("Analisando o documento…").font(font(13.5)).color(p.text_muted));
                        });
                        return;
                    }
                    Load::Failed(err) => {
                        note(ui, &p, icons::WARNING, p.danger, &format!("Não foi possível abrir: {err}"));
                        return;
                    }
                    Load::Ready => {}
                }
                if !e.can_copy {
                    note(ui, &p, icons::LOCK, p.warning, NO_COPY);
                    ui.add_space(8.0);
                }
                // página atual sem texto (digitalizada): só área e imagens
                let no_text = e.pages.get(e.current).and_then(|ps| ps.text.as_ref()).is_some_and(|t| !t.has_text());
                if no_text {
                    note(ui, &p, icons::SCAN, p.text_muted, "Esta página não tem texto (parece digitalizada). Dá para copiar áreas e imagens; para copiar o texto, use \"Reconhecer texto\" abaixo.");
                    ui.add_space(8.0);
                }
                // operação no documento inteiro / OCR: progresso e resultado no topo
                if let (Some(_), Some((frac, msg))) = (e.running, e.progress.clone()) {
                    ui.label(RichText::new(msg).font(font(13.0)).color(p.text));
                    ui.add_space(4.0);
                    widgets::linear_progress(ui, Some(frac));
                    ui.add_space(2.0);
                    if widgets::button_sized(ui, BtnKind::Text, None, "Cancelar", 32.0, !e.cancel.load(Ordering::Relaxed)).clicked() {
                        e.cancel.store(true, Ordering::Relaxed);
                    }
                    ui.add_space(8.0);
                } else if let Some((good, msg)) = e.doc_last.clone() {
                    ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width() - 30.0);
                            note(ui, &p, if good { icons::CHECK_CIRCLE } else { icons::WARNING }, if good { p.success } else { p.danger }, &msg);
                        });
                        if ui.add(egui::Button::new(RichText::new(icons::X).font(font(15.0)).color(p.text_muted)).frame(false)).on_hover_text("Fechar aviso").clicked() {
                            e.doc_last = None;
                        }
                    });
                    ui.add_space(10.0);
                }
                let kind = e.kind();
                section(ui, &p, "Seleção");
                if kind == Kind::Nothing {
                    ui.label(RichText::new("Nada selecionado.").font(font(13.0)).color(p.text_muted));
                } else {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(e.summary()).font(font(13.0)).color(p.text)).wrap());
                    });
                }
                ui.add_space(8.0);
                let ok = kind != Kind::Nothing && e.can_copy && e.running.is_none();
                let w = ui.available_width() - 8.0;
                ui.scope(|ui| {
                    ui.set_width(w);
                    if widgets::button_sized(ui, BtnKind::Filled, Some(icons::COPY), "Copiar", 40.0, ok).on_hover_text("Ctrl+C").clicked() {
                        action = Some("copy");
                    }
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::IMAGE), "Como imagem", 34.0, ok).on_hover_text("Copia a seleção como aparece na página (PNG, 200 ppp)").clicked() {
                        action = Some("image");
                    }
                    if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::CLIPBOARD_TEXT), "Só o texto", 34.0, ok).on_hover_text("Texto sem formatação").clicked() {
                        action = Some("text");
                    }
                    if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::FLOPPY_DISK), "Salvar como…", 34.0, ok).on_hover_text("Ctrl+S").clicked() {
                        action = Some("save");
                    }
                });
                if let Some((_, what)) = e.running.filter(|_| e.progress.is_none()) {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        widgets::loading_indicator(ui, 18.0);
                        ui.label(RichText::new(what).font(font(12.5)).color(p.text_muted));
                    });
                } else if let Some((good, msg)) = e.last.as_ref().filter(|_| e.last_items == e.items) {
                    ui.add_space(8.0);
                    note(ui, &p, if *good { icons::CHECK_CIRCLE } else { icons::WARNING }, if *good { p.success } else { p.danger }, msg);
                    for n in &e.notes {
                        ui.add_space(4.0);
                        note(ui, &p, icons::INFO, p.warning, n);
                    }
                }
                ui.add_space(14.0);
                // ---------------------------------------------- reconhecer texto
                let scanned = e.no_text.clone().unwrap_or_default();
                let free = e.running.is_none() && e.can_copy;
                let sel_visual = matches!(kind, Kind::Image | Kind::Drawing | Kind::Mixed) || (no_text && kind != Kind::Nothing);
                if !scanned.is_empty() || sel_visual {
                    section(ui, &p, "Reconhecer texto");
                    if !e.ocr_ok {
                        note(ui, &p, icons::WARNING, p.warning, "O motor de OCR não foi encontrado. Ele vem no pacote do FiLume (pasta NAPS2).");
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            if no_text && widgets::button_sized(ui, BtnKind::Tonal, Some(icons::SCAN), "Nesta página", 34.0, free).on_hover_text("Reconhece o texto desta página para poder selecionar e copiar").clicked() {
                                action = Some("ocr-page");
                            }
                            if scanned.len() > 1 || (scanned.len() == 1 && !no_text) {
                                let label = format!("Em todas sem texto ({})", scanned.len());
                                if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::SCAN), &label, 34.0, free).on_hover_text(format!("Páginas {}", pages_list(&scanned.iter().map(|p| p + 1).collect::<Vec<_>>()))).clicked() {
                                    action = Some("ocr-all");
                                }
                            }
                            if sel_visual && widgets::button_sized(ui, BtnKind::Tonal, Some(icons::CLIPBOARD_TEXT), "Da seleção", 34.0, free && kind != Kind::Nothing).on_hover_text("Lê o texto da imagem ou área selecionada e copia").clicked() {
                                action = Some("ocr-sel");
                            }
                        });
                        ui.add_space(4.0);
                        ui.add(egui::Label::new(RichText::new(format!("Idioma: {}. O texto reconhecido vale só aqui, para copiar; para gravá-lo no PDF use Salvar com OCR.", lang_name(&PdfApp::ocr_lang()))).font(font(12.0)).color(p.text_muted)).wrap());
                    }
                    ui.add_space(14.0);
                }
                // ---------------------------------------------- documento inteiro
                section(ui, &p, "Documento inteiro");
                let free = e.running.is_none() && e.can_copy;
                let w = ui.available_width() - 8.0;
                ui.scope(|ui| {
                    ui.set_width(w);
                    for (id, icon, label, tip) in [
                        ("images", icons::IMAGES, "Todas as imagens…", "Cada imagem no arquivo original (JPEG sem recompressão) numa pasta"),
                        ("drawings", icons::SHAPE, "Todos os desenhos…", "Gráficos, formas e logotipos vetoriais, um arquivo por desenho"),
                        ("doc-text", icons::FILE_TEXT, "Todo o texto…", "Um documento com o texto de todas as páginas, com formatação"),
                        ("tables", icons::TABLE, "Todas as tabelas…", "Uma planilha CSV por tabela"),
                    ] {
                        if widgets::button_sized(ui, BtnKind::Outlined, Some(icon), label, 36.0, free).on_hover_text(tip).clicked() {
                            action = Some(id);
                        }
                        ui.add_space(4.0);
                    }
                });
                ui.add_space(2.0);
                ui.label(RichText::new("Desenhos em").font(font(12.5)).color(p.text_muted));
                ui.add_space(2.0);
                widgets::segmented_ex(
                    ui,
                    &mut e.draw_fmt,
                    vec![
                        (DrawingFormat::Svg, None, "SVG", "Inkscape, Figma, navegadores"),
                        (DrawingFormat::Emf, None, "EMF", "Word, PowerPoint, LibreOffice"),
                        (DrawingFormat::Pdf, None, "PDF", "Vetorial, abre em qualquer leitor"),
                        (DrawingFormat::Png, None, "PNG", "Imagem com fundo transparente, 300 ppp"),
                    ],
                    32.0,
                    free,
                );
                ui.add_space(6.0);
                widgets::checkbox(ui, &mut e.skip_small, "Ignorar repetidas e muito pequenas", Some("Logotipos repetidos em todas as páginas, ícones, fios e fundos"));
                ui.add_space(14.0);
                section(ui, &p, "Ao colar");
                let paste = match kind {
                    Kind::Text => "Word e Outlook recebem fonte, tamanho, negrito, cor e links; o Excel recebe cada célula da tabela numa célula; o Bloco de Notas, o texto puro.",
                    Kind::Image => "A imagem vai na resolução original (não a da tela), com transparência. No Explorador, cole para criar o arquivo (o JPEG original, sem recompressão).",
                    Kind::Drawing => "Word, PowerPoint e LibreOffice recebem um desenho vetorial (EMF), que amplia sem serrilhar; Inkscape e navegadores recebem SVG; programas simples, PNG transparente.",
                    Kind::Mixed => "O Word recebe texto e imagens intercalados, na ordem da página; programas de imagem recebem o trecho como aparece na página.",
                    Kind::Nothing => "Selecione algo na página. Cada programa pega o melhor formato que entende.",
                };
                ui.add(egui::Label::new(RichText::new(paste).font(font(12.0)).color(p.text_muted)).wrap());
                if !Clip::supported() {
                    ui.add_space(6.0);
                    note(ui, &p, icons::INFO, p.text_muted, "Nesta plataforma a área de transferência recebe só texto. Imagens e desenhos: use \"Salvar como…\".");
                }
                ui.add_space(14.0);
                section(ui, &p, "Como selecionar");
                for (icon, t) in [
                    (icons::SELECTION, "Clique num parágrafo, tabela, imagem ou desenho."),
                    (icons::COPY_PLUS, "Ctrl+clique soma ou retira da seleção."),
                    (icons::CURSOR_TEXT, "Arraste sobre o texto para pegar só um trecho; duplo clique pega a palavra."),
                    (icons::MARQUEE, "Arraste fora do texto (ou com Shift) para recortar uma área."),
                    (icons::SELECT_ALL, "Ctrl+A seleciona tudo da página; Esc limpa."),
                ]
                .into_iter()
                .chain(Clip::supported().then_some((icons::HAND_GRAB, "Arraste o que já está selecionado para o Word, o Explorador ou outro programa.")))
                {
                    ui.horizontal_top(|ui| {
                        ui.label(RichText::new(icon).font(font(16.0)).color(p.text_muted));
                        ui.add(egui::Label::new(RichText::new(t).font(font(12.0)).color(p.text)).wrap());
                    });
                    ui.add_space(2.0);
                }
                ui.add_space(8.0);
                ui.label(RichText::new("O PDF não é alterado.").font(font_semibold(12.0)).color(p.text_muted));
            });
        });
        match action {
            Some("copy") => self.extract.as_mut().map(|e| e.run_copy(Mode::Normal)).unwrap_or(()),
            Some("image") => self.extract.as_mut().map(|e| e.run_copy(Mode::Image)).unwrap_or(()),
            Some("text") => self.extract.as_mut().map(|e| e.run_copy(Mode::Text)).unwrap_or(()),
            Some("save") => self.extract_save(),
            Some(w @ ("images" | "drawings" | "doc-text" | "tables")) => self.extract_export(w),
            Some("ocr-page") => {
                let lang = Self::ocr_lang();
                if let Some(e) = self.extract.as_mut() {
                    let pg = e.current;
                    e.ocr_pages(vec![pg], lang);
                }
            }
            Some("ocr-all") => {
                let lang = Self::ocr_lang();
                if let Some(e) = self.extract.as_mut() {
                    let v = e.no_text.clone().unwrap_or_default();
                    e.ocr_pages(v, lang);
                }
            }
            Some("ocr-sel") => {
                let lang = Self::ocr_lang();
                if let Some(e) = self.extract.as_mut() {
                    e.ocr_selection(lang);
                }
            }
            _ => {}
        }
        if close {
            self.toggle_extract(&ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_matching() {
        let imgs = vec![
            extract::PageImage { index: 0, rect: [0.1, 0.1, 0.3, 0.3], pixel_w: 10, pixel_h: 10, jpeg: false, hash: 0 },
            extract::PageImage { index: 1, rect: [0.5, 0.5, 0.9, 0.8], pixel_w: 10, pixel_h: 10, jpeg: true, hash: 1 },
        ];
        assert_eq!(image_index(&imgs, [0.5, 0.5, 0.9, 0.81]), Some(1));
        assert_eq!(image_index(&imgs, [0.0, 0.0, 1.0, 1.0]), None);
        assert_eq!(union([[0.1, 0.2, 0.3, 0.4], [0.0, 0.3, 0.2, 0.5]]), Some([0.0, 0.2, 0.3, 0.5]));
    }

    #[test]
    fn filters_by_kind() {
        assert_eq!(save_filters(Kind::Image, true, false)[0].1, &["jpg"]);
        assert_eq!(save_filters(Kind::Text, false, true)[0].1, &["csv"]);
        assert_eq!(save_filters(Kind::Drawing, false, false).len(), 4);
    }

    /// Copia e salva cada tipo de elemento de um PDF real (FIPDF_TEST_PDF);
    /// sem a variável o teste não faz nada.
    #[test]
    fn copy_and_save_real_pdf() {
        let Some(pdf) = std::env::var_os("FIPDF_TEST_PDF") else { return };
        let pdf = PathBuf::from(pdf);
        let out = std::env::temp_dir().join(format!("fipdf-extrair-teste-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let c = Ctx { doc: PdfDoc::open(&pdf, None).unwrap(), ses: Session::open(&pdf, None).unwrap(), stem_of: pdf.clone(), ocr: Vec::new() };
        let (info, blocks) = c.ses.blocks(0).unwrap();
        let objs = c.ses.objects(0).unwrap();
        let mut jobs: Vec<(&str, Vec<Item>)> = Vec::new();
        if let Some(i) = blocks.iter().position(|b| b.cell.is_none()) {
            jobs.push(("paragrafo", vec![Item::Block(i)]));
        }
        if let Some(t) = info.tables.iter().find(|t| blocks.iter().any(|b| b.cell.is_some_and(|c| c.table == t.id))) {
            jobs.push(("tabela", vec![Item::Table(t.id)]));
        }
        for o in &objs {
            jobs.push((if o.kind == "imagem" { "imagem" } else { "desenho" }, vec![Item::Object(o.id)]));
        }
        jobs.push(("area", vec![Item::Area([0.1, 0.1, 0.6, 0.5])]));
        jobs.push(("trecho", vec![Item::Range(3, 40)]));
        let mut all: Vec<Item> = jobs.iter().flat_map(|j| j.1.clone()).collect();
        all.dedup();
        jobs.push(("misto", all));
        for (k, (name, items)) in jobs.iter().enumerate() {
            let job = Job { page: 0, items: items.clone() };
            for mode in [Mode::Normal, Mode::Image, Mode::Text] {
                let r = c.copy(&job, mode);
                let fmts = r.as_ref().map(|(cl, _)| cl.formats().join(",")).unwrap_or_else(|e| format!("ERRO {e}"));
                println!("{k:02} {name:9} {mode:?}: {fmts}");
                // "só o texto" de imagem ou desenho sem texto avisa em vez de copiar nada
                let no_text = mode == Mode::Text && r.as_ref().err().is_some_and(|e| e.contains("não tem texto"));
                assert!(r.is_ok() || no_text, "{name} {mode:?}");
            }
            let mut kinds = PageState::default();
            kinds.objs = objs.clone();
            let kind = {
                let mut e = ExtractPanel::dummy();
                e.pages = vec![kinds];
                e.items = items.clone();
                e.kind()
            };
            for (_, exts) in save_filters(kind, false, *name == "tabela") {
                let p = out.join(format!("{k:02}_{name}.{}", exts[0]));
                let r = c.save(&job, &p);
                let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                println!("     salvar {:?} -> {:?} {len} bytes", p.file_name().unwrap(), r.as_ref().err());
                assert!(r.is_ok() && len > 0, "{name} {}", exts[0]);
            }
        }
        println!("arquivos em {}", out.display());
    }

    /// PDF com cópia proibida: o worker recusa copiar e salvar.
    #[test]
    fn respects_copy_permission() {
        let Some(pdf) = std::env::var_os("FIPDF_TEST_PDF") else { return };
        let out = std::env::temp_dir().join(format!("fipdf-protegido-{}.pdf", std::process::id()));
        let mut o = filume_core::protect::Options { owner_password: "dono-123".into(), ..Default::default() };
        o.perms.copy = 0;
        filume_core::protect::pdf(Path::new(&pdf), None, &out, &o, |_| {}).unwrap();
        let ctx = egui::Context::default();
        let (tx, wrx) = channel();
        let (wtx, rx) = channel();
        let from = LoadFrom::File(out.clone(), None);
        let h = std::thread::spawn(move || worker(from, out, wrx, wtx, ctx, Arc::new(AtomicBool::new(false))));
        let Resp::Opened { can_copy, .. } = rx.recv().unwrap() else { panic!("não abriu") };
        assert!(!can_copy);
        tx.send(Req::Copy { seq: 1, job: Job { page: 0, items: vec![Item::Area([0.0, 0.0, 1.0, 1.0])] }, mode: Mode::Normal }).unwrap();
        let Resp::Copied { result, .. } = wait(&rx) else { panic!() };
        assert!(result.err().is_some_and(|e| e.contains("não permite copiar")));
        drop(tx);
        h.join().unwrap();
    }
    /// Liga o worker num arquivo e devolve os canais.
    fn start(pdf: &Path) -> (Sender<Req>, Receiver<Resp>, std::thread::JoinHandle<()>, Vec<usize>) {
        let ctx = egui::Context::default();
        let (tx, wrx) = channel();
        let (wtx, rx) = channel();
        let (from, stem) = (LoadFrom::File(pdf.to_path_buf(), None), pdf.to_path_buf());
        let h = std::thread::spawn(move || worker(from, stem, wrx, wtx, ctx, Arc::new(AtomicBool::new(false))));
        let Resp::Opened { .. } = rx.recv().unwrap() else { panic!("não abriu") };
        let Resp::NoText(v) = rx.recv().unwrap() else { panic!() };
        (tx, rx, h, v)
    }

    /// Espera a resposta final de `seq` (ignora progresso).
    fn wait(rx: &Receiver<Resp>) -> Resp {
        loop {
            match rx.recv().unwrap() {
                Resp::Progress { .. } | Resp::NoText(_) => {}
                r => return r,
            }
        }
    }

    #[test]
    fn export_whole_document() {
        let Some(pdf) = std::env::var_os("FIPDF_TEST_PDF") else { return };
        let pdf = PathBuf::from(pdf);
        let out = std::env::temp_dir().join(format!("fipdf-doc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&out);
        let (tx, rx, h, _) = start(&pdf);
        let reqs = vec![
            Export::Images { dir: out.join("imagens"), skip_small: true },
            Export::Drawings { dir: out.join("desenhos"), fmt: DrawingFormat::Svg, skip_small: true },
            Export::Drawings { dir: out.join("desenhos-todos"), fmt: DrawingFormat::Emf, skip_small: false },
            Export::Tables { dir: out.join("tabelas") },
            Export::Text { path: out.join("texto.rtf") },
            Export::Text { path: out.join("texto.html") },
            Export::Text { path: out.join("texto.md") },
            Export::Text { path: out.join("texto.txt") },
        ];
        for (k, what) in reqs.into_iter().enumerate() {
            tx.send(Req::Export { seq: k as u64, what: what.clone() }).unwrap();
            let Resp::Exported { result, .. } = wait(&rx) else { panic!() };
            println!("{what:?}\n  -> {result:?}");
        }
        drop(tx);
        h.join().unwrap();
    }

    #[test]
    fn ocr_scanned() {
        let Some(pdf) = std::env::var_os("FIPDF_TEST_SCAN") else { return };
        if !jobs::ocr_available() {
            return;
        }
        let pdf = PathBuf::from(pdf);
        let (tx, rx, h, no_text) = start(&pdf);
        println!("sem texto: {no_text:?}");
        assert!(!no_text.is_empty());
        // seleção (área no meio da primeira página sem texto)
        let pg = no_text[0];
        tx.send(Req::OcrSelection { seq: 1, job: Job { page: pg, items: vec![Item::Area([0.05, 0.05, 0.95, 0.5])] }, lang: "por".into() }).unwrap();
        let Resp::Copied { result, .. } = wait(&rx) else { panic!() };
        let (c, _) = result.unwrap();
        let t = String::from_utf8_lossy(c.get("text").unwrap()).into_owned();
        println!("seleção: {} caracteres\n{}", t.len(), t.chars().take(300).collect::<String>());
        assert!(t.split_whitespace().count() > 3);
        // páginas
        tx.send(Req::OcrPages { seq: 2, pages: no_text.clone(), lang: "por".into() }).unwrap();
        let mut still = None;
        let r = loop {
            match rx.recv().unwrap() {
                Resp::NoText(v) => still = Some(v),
                Resp::Progress { msg, .. } => println!("  {msg}"),
                r => break r,
            }
        };
        let Resp::Reloaded { result, pages, .. } = r else { panic!() };
        println!("{pages:?} -> {result:?}; ainda sem texto: {still:?}");
        assert!(result.is_ok());
        // agora a página tem parágrafos e o texto do documento sai
        tx.send(Req::Page(pg)).unwrap();
        let Resp::Page { blocks, text, .. } = wait(&rx) else { panic!() };
        assert!(text.has_text());
        println!("{} parágrafos depois do OCR", blocks.len());
        let out = std::env::temp_dir().join(format!("fipdf-ocr-{}.rtf", std::process::id()));
        tx.send(Req::Export { seq: 3, what: Export::Text { path: out.clone() } }).unwrap();
        let Resp::Exported { result, .. } = wait(&rx) else { panic!() };
        println!("{result:?}");
        assert!(result.is_ok());
        drop(tx);
        h.join().unwrap();
    }

    #[test]
    fn page_lists() {
        assert_eq!(pages_list(&[1, 2, 3, 5, 7, 8]), "1–3, 5, 7, 8");
        assert!(tiny_drawing([0.1, 0.5, 0.9, 0.501], (612.0, 792.0)));
        assert!(tiny_drawing([0.0, 0.0, 1.0, 1.0], (612.0, 792.0)));
        assert!(!tiny_drawing([0.1, 0.1, 0.4, 0.3], (612.0, 792.0)));
    }
}
