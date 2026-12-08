//! Copiar e salvar o que a ferramenta Extrair seleciona.
//!
//! [`Clip`] junta o mesmo conteúdo em vários formatos e grava todos de uma vez
//! na área de transferência do Windows; quem cola escolhe o melhor que entende
//! (Word pega RTF/HTML ou EMF, Paint pega DIB, Inkscape pega SVG, o Explorador
//! pega o arquivo). As funções `*_clip` montam o pacote de cada tipo de
//! elemento e as `save_*` gravam um formato escolhido em "Salvar como".
use crate::edit::PageInfo;
use crate::extract::{self, Piece};
use crate::{ffi, last_error, Image, ImageFormat, PdfDoc, Result};
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Conteúdo a copiar, em vários formatos.
#[derive(Default, Clone)]
pub struct Clip {
    items: Vec<(String, Vec<u8>)>,
}

impl Clip {
    pub fn new() -> Clip {
        Clip::default()
    }
    fn push(mut self, f: &str, d: Vec<u8>) -> Clip {
        if !d.is_empty() {
            self.items.retain(|(k, _)| k != f);
            self.items.push((f.to_string(), d));
        }
        self
    }
    /// Texto simples (CF_UNICODETEXT).
    pub fn text(self, s: &str) -> Clip {
        self.push("text", s.as_bytes().to_vec())
    }
    pub fn rtf(self, s: &str) -> Clip {
        self.push("rtf", s.as_bytes().to_vec())
    }
    /// Fragmento HTML (o cabeçalho CF_HTML é montado aqui).
    pub fn html(self, fragment: &str) -> Clip {
        self.push("html", extract::cf_html(fragment))
    }
    /// PNG; no Windows também vira DIBV5 (com alfa) e DIB (sobre branco).
    pub fn png(self, d: Vec<u8>) -> Clip {
        self.push("png", d)
    }
    pub fn emf(self, d: Vec<u8>) -> Clip {
        self.push("emf", d)
    }
    pub fn svg(self, s: &str) -> Clip {
        self.push("svg", s.as_bytes().to_vec())
    }
    /// Arquivos (colar no Explorador ou anexar no e-mail).
    pub fn files(self, paths: &[PathBuf]) -> Clip {
        let list: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        self.push("files", list.join("\n").into_bytes())
    }
    /// Formato registrado com nome próprio (por exemplo "Csv" do Excel).
    pub fn raw(self, name: &str, d: Vec<u8>) -> Clip {
        self.push(name, d)
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    /// Nomes dos formatos, na ordem em que vão para a área de transferência.
    pub fn formats(&self) -> Vec<&str> {
        self.items.iter().map(|(k, _)| k.as_str()).collect()
    }
    pub fn get(&self, format: &str) -> Option<&[u8]> {
        self.items.iter().find(|(k, _)| k == format).map(|(_, d)| d.as_slice())
    }
    fn call(&self, f: unsafe extern "C" fn(*const ffi::FlClipItem, i32) -> std::os::raw::c_int) -> std::os::raw::c_int {
        let names: Vec<CString> = self.items.iter().map(|(k, _)| CString::new(k.as_str()).unwrap_or_default()).collect();
        let raw: Vec<ffi::FlClipItem> = self
            .items
            .iter()
            .zip(&names)
            .map(|((_, d), n)| ffi::FlClipItem { format: n.as_ptr(), data: d.as_ptr(), len: d.len() })
            .collect();
        unsafe { f(raw.as_ptr(), raw.len() as i32) }
    }
    /// Grava na área de transferência (só Windows). Retorna quantos formatos entraram.
    pub fn copy(&self) -> Result<usize> {
        if self.items.is_empty() {
            return Err("Nada para copiar".into());
        }
        let r = self.call(ffi::fl_clipboard_set);
        if r > 0 {
            Ok(r as usize)
        } else {
            Err(last_error())
        }
    }
    /// Arrasta para outro programa (só Windows; chame na thread da janela com
    /// o botão do mouse pressionado). Bloqueia até soltar; `Ok(true)` se foi
    /// solto num programa que aceitou.
    pub fn drag(&self) -> Result<bool> {
        if self.items.is_empty() {
            return Err("Nada para arrastar".into());
        }
        match self.call(ffi::fl_drag_start) {
            r if r >= 0 => Ok(r == 1),
            _ => Err(last_error()),
        }
    }
    /// Só no Windows a área de transferência recebe vários formatos.
    pub fn supported() -> bool {
        cfg!(windows)
    }
}

/// Bytes de um formato como iriam para a área de transferência ("utf16",
/// "hdrop", "dibv5", "dib"). Para testes.
pub fn build(kind: &str, data: &[u8]) -> Result<Vec<u8>> {
    let k = CString::new(kind).map_err(|_| "formato inválido".to_string())?;
    let mut len = 0usize;
    let p = unsafe { ffi::fl_clip_build(k.as_ptr(), data.as_ptr(), data.len(), &mut len) };
    if p.is_null() {
        return Err(last_error());
    }
    let v = unsafe { std::slice::from_raw_parts(p, len) }.to_vec();
    unsafe { ffi::fl_free(p as *mut _) };
    Ok(v)
}

// ------------------------------------------------------------ arquivos temporários

/// Pasta dos arquivos que vão na área de transferência (o Explorador copia
/// deles quando o usuário cola). Arquivos com mais de um dia são apagados.
pub fn temp_dir() -> PathBuf {
    let d = std::env::temp_dir().join("FiPDF").join("Extrair");
    let _ = std::fs::create_dir_all(&d);
    if let Ok(rd) = std::fs::read_dir(&d) {
        let limit = SystemTime::now() - Duration::from_secs(24 * 3600);
        for e in rd.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).map(|t| t < limit).unwrap_or(false);
            if old {
                let p = e.path();
                let _ = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
            }
        }
    }
    d
}

/// Nome de arquivo seguro no Windows, a partir do nome do documento.
pub fn file_stem(doc_path: &Path, suffix: &str) -> String {
    let base = doc_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "documento".into());
    let clean: String = format!("{base} {suffix}")
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    let t = clean.trim().trim_end_matches('.').to_string();
    t.chars().take(120).collect()
}

/// Grava em `dir/stem.ext` sem sobrescrever (acrescenta " (2)", " (3)"...).
pub fn write_unique(dir: &Path, stem: &str, ext: &str, data: &[u8]) -> Result<PathBuf> {
    let mut p = dir.join(format!("{stem}.{ext}"));
    let mut k = 2;
    while p.exists() {
        p = dir.join(format!("{stem} ({k}).{ext}"));
        k += 1;
    }
    std::fs::write(&p, data).map_err(|e| format!("Não foi possível gravar {}: {e}", p.display()))?;
    Ok(p)
}

// ------------------------------------------------------------------ desenhos

/// Resolução da imagem de um desenho copiado (200 ppp, até ~40 Mpx).
const DRAW_DPI: f64 = 200.0;
const MAX_PIXELS: f64 = 40e6;

/// Desenho ou trecho só com os objetos escolhidos, renderizado com fundo
/// transparente (a partir do PDF do trecho, sem os vizinhos).
pub fn drawing_png(doc: &PdfDoc, page: usize, rect: [f32; 4], flags: i32, dpi: f64) -> Result<Image> {
    let pdf = doc.extract_pdf(page, rect, flags)?;
    let one = PdfDoc::open_memory(&pdf, None).map_err(|e| e.message)?;
    let (w, h) = one.page_size(0).ok_or_else(last_error)?;
    let px = (w * dpi / 72.0) * (h * dpi / 72.0);
    let dpi = if px > MAX_PIXELS { dpi * (MAX_PIXELS / px).sqrt() } else { dpi };
    one.render_region(0, [0.0, 0.0, 1.0, 1.0], dpi, false, true)
}

/// Pacote de um desenho, trecho ou grupo: SVG + EMF (vetoriais), PNG
/// transparente, o texto que houver e um arquivo PNG para o Explorador.
/// Se o desenho usa efeitos sem equivalente em SVG/EMF (degradês, padrões),
/// os vetoriais ficam de fora e o motivo volta em `notes`.
pub fn drawing_clip(doc: &PdfDoc, page: usize, rect: [f32; 4], flags: i32, name: &str) -> Result<(Clip, Vec<String>)> {
    let sc = doc.scene(page, rect, flags)?;
    if sc.is_empty() {
        return Err("Nada selecionado neste trecho".into());
    }
    let mut c = Clip::new();
    let mut notes = Vec::new();
    let (unsup, why) = sc.unsupported();
    if sc.paths() > 0 || sc.images() > 0 {
        if unsup == 0 {
            c = c.emf(sc.emf()).svg(&sc.svg());
        } else {
            notes.push(format!("Este desenho usa {} — sem equivalente vetorial no Word; vai como imagem.", why.join(", ")));
        }
    }
    let png = drawing_png(doc, page, rect, flags, DRAW_DPI)?.encode(ImageFormat::Png, 0)?;
    let file = write_unique(&temp_dir(), name, "png", &png)?;
    c = c.png(png);
    let t = sc.text();
    if !t.trim().is_empty() {
        c = c.text(t.trim_end());
    }
    Ok((c.files(&[file]), notes))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawingFormat {
    Svg,
    Emf,
    Pdf,
    Png,
}

impl DrawingFormat {
    pub fn ext(self) -> &'static str {
        match self {
            DrawingFormat::Svg => "svg",
            DrawingFormat::Emf => "emf",
            DrawingFormat::Pdf => "pdf",
            DrawingFormat::Png => "png",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            DrawingFormat::Svg => "SVG (vetorial, editável no Inkscape e navegadores)",
            DrawingFormat::Emf => "EMF (vetorial, Word e PowerPoint)",
            DrawingFormat::Pdf => "PDF (vetorial, idêntico ao original)",
            DrawingFormat::Png => "PNG (imagem com fundo transparente)",
        }
    }
}

/// Bytes do desenho no formato pedido.
pub fn drawing_bytes(doc: &PdfDoc, page: usize, rect: [f32; 4], flags: i32, fmt: DrawingFormat, dpi: f64) -> Result<Vec<u8>> {
    Ok(match fmt {
        DrawingFormat::Pdf => doc.extract_pdf(page, rect, flags)?,
        DrawingFormat::Png => drawing_png(doc, page, rect, flags, dpi)?.encode(ImageFormat::Png, 0)?,
        DrawingFormat::Svg => doc.scene(page, rect, flags)?.svg().into_bytes(),
        DrawingFormat::Emf => doc.scene(page, rect, flags)?.emf(),
    })
}

pub fn save_drawing(doc: &PdfDoc, page: usize, rect: [f32; 4], flags: i32, fmt: DrawingFormat, dpi: f64, path: &Path) -> Result<()> {
    let data = drawing_bytes(doc, page, rect, flags, fmt, dpi)?;
    std::fs::write(path, data).map_err(|e| format!("Não foi possível gravar {}: {e}", path.display()))
}

// ------------------------------------------------------------------- imagens

/// Pacote de uma imagem: PNG (com transparência, resolução própria) e o
/// arquivo original (JPEG como está, sem recompressão) para o Explorador.
pub fn image_clip(doc: &PdfDoc, page: usize, image: usize, name: &str) -> Result<Clip> {
    let (bytes, jpeg) = doc.image_file(page, image)?;
    let png = if jpeg { doc.image_pixels(page, image)?.encode(ImageFormat::Png, 0)? } else { bytes.clone() };
    let file = write_unique(&temp_dir(), name, if jpeg { "jpg" } else { "png" }, &bytes)?;
    Ok(Clip::new().png(png).files(&[file]))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageSave {
    /// Como está no PDF: JPEG original quando houver, senão PNG.
    Original,
    Png,
    Jpeg,
}

/// Grava a imagem; retorna a extensão usada (útil com `Original`).
pub fn save_image(doc: &PdfDoc, page: usize, image: usize, fmt: ImageSave, path: &Path) -> Result<&'static str> {
    let (data, ext) = match fmt {
        ImageSave::Original => {
            let (b, jpeg) = doc.image_file(page, image)?;
            (b, if jpeg { "jpg" } else { "png" })
        }
        ImageSave::Png => (doc.image_pixels(page, image)?.encode(ImageFormat::Png, 0)?, "png"),
        ImageSave::Jpeg => (doc.image_pixels(page, image)?.encode(ImageFormat::Jpeg, 92)?, "jpg"),
    };
    std::fs::write(path, data).map_err(|e| format!("Não foi possível gravar {}: {e}", path.display()))?;
    Ok(ext)
}

// --------------------------------------------------------------------- texto

/// Pacote de parágrafos e tabelas: texto, RTF e HTML com formatação e links;
/// o Excel separa as células pela tabela do HTML (o formato "Csv" da área de
/// transferência não entra: o Excel o lê na página de código ANSI e estraga acentos).
pub fn text_clip(info: &PageInfo, pieces: &[Piece]) -> Clip {
    Clip::new().text(&extract::to_text(pieces)).rtf(&extract::to_rtf(info, pieces)).html(&extract::to_html(info, pieces))
}

/// Só o texto, sem formatação.
pub fn plain_clip(text: &str) -> Clip {
    Clip::new().text(text)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextFormat {
    Txt,
    Rtf,
    Html,
    Md,
    Csv,
}

impl TextFormat {
    pub fn ext(self) -> &'static str {
        match self {
            TextFormat::Txt => "txt",
            TextFormat::Rtf => "rtf",
            TextFormat::Html => "html",
            TextFormat::Md => "md",
            TextFormat::Csv => "csv",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            TextFormat::Txt => "Texto (.txt)",
            TextFormat::Rtf => "Documento formatado (.rtf, abre no Word)",
            TextFormat::Html => "Página da web (.html)",
            TextFormat::Md => "Markdown (.md)",
            TextFormat::Csv => "Planilha (.csv, abre no Excel)",
        }
    }
}

/// Texto no formato escolhido. CSV só faz sentido com tabelas: cada tabela
/// vira um bloco separado por linha em branco; parágrafos viram uma célula.
pub fn text_bytes(info: &PageInfo, pieces: &[Piece], fmt: TextFormat) -> Vec<u8> {
    match fmt {
        TextFormat::Txt => extract::to_text(pieces).into_bytes(),
        TextFormat::Rtf => extract::to_rtf(info, pieces).into_bytes(),
        TextFormat::Html => extract::html_document("Extraído", &extract::to_html(info, pieces)).into_bytes(),
        TextFormat::Md => extract::to_markdown(info, pieces).into_bytes(),
        TextFormat::Csv => {
            let mut grid: Vec<Vec<String>> = Vec::new();
            for p in pieces {
                match p {
                    Piece::Table(t) => {
                        if !grid.is_empty() {
                            grid.push(Vec::new());
                        }
                        grid.extend(t.grid());
                    }
                    other => {
                        let t = extract::to_text(std::slice::from_ref(other));
                        if !t.trim().is_empty() {
                            grid.push(vec![t.trim().to_string()]);
                        }
                    }
                }
            }
            extract::csv(&grid, ';').into_bytes()
        }
    }
}

pub fn save_text(info: &PageInfo, pieces: &[Piece], fmt: TextFormat, path: &Path) -> Result<()> {
    std::fs::write(path, text_bytes(info, pieces, fmt)).map_err(|e| format!("Não foi possível gravar {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16s(b: &[u8]) -> Vec<u16> {
        b.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
    }

    #[test]
    fn utf16_crlf_and_surrogates() {
        let b = build("utf16", "a\nç😀\r\nb".as_bytes()).unwrap();
        assert_eq!(u16s(&b), vec![0x61, 0x0D, 0x0A, 0xE7, 0xD83D, 0xDE00, 0x0D, 0x0A, 0x62, 0]);
    }

    #[test]
    fn hdrop_layout() {
        let b = build("hdrop", "C:\\a.png\nC:\\pasta\\é.jpg\n".as_bytes()).unwrap();
        assert_eq!(&b[0..4], &20u32.to_le_bytes());
        assert_eq!(&b[16..20], &1u32.to_le_bytes()); // fWide
        let w = u16s(&b[20..]);
        let s: Vec<String> = w.split(|&c| c == 0).map(String::from_utf16_lossy).collect();
        assert_eq!(s, vec!["C:\\a.png", "C:\\pasta\\é.jpg", "", ""]);
    }

    #[test]
    fn dib_from_png() {
        // 2×1: vermelho opaco, azul meio transparente
        let img = Image::from_rgba(2, 1, &[255, 0, 0, 255, 0, 0, 255, 128]).unwrap();
        let png = img.encode(ImageFormat::Png, 0).unwrap();
        let v5 = build("dibv5", &png).unwrap();
        assert_eq!(v5.len(), 124 + 8);
        assert_eq!(&v5[0..4], &124u32.to_le_bytes());
        assert_eq!(&v5[124..], &[0, 0, 255, 255, 255, 0, 0, 128]); // BGRA
        let d = build("dib", &png).unwrap();
        assert_eq!(d.len(), 40 + 8); // linha de 6 bytes alinhada em 8
        assert_eq!(&d[40..43], &[0, 0, 255]);
        assert_eq!(&d[43..46], &[255, 127, 127]); // azul sobre branco
    }

    #[test]
    fn clip_builder() {
        let c = Clip::new().text("x").text("y").html("<b>a</b>").png(Vec::new());
        assert_eq!(c.formats(), vec!["text", "html"]);
        assert_eq!(c.get("text"), Some(&b"y"[..]));
        assert!(std::str::from_utf8(c.get("html").unwrap()).unwrap().starts_with("Version:"));
        if !Clip::supported() {
            assert!(c.copy().is_err());
        }
    }

    #[test]
    fn stem_is_safe() {
        assert_eq!(file_stem(Path::new("/x/Rel: 1?.pdf"), "p2 imagem 1"), "Rel_ 1_ p2 imagem 1");
    }
}
