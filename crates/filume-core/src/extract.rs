//! Ferramenta Extrair: o que vai para a área de transferência e para os
//! arquivos.
//!
//! - Desenhos e áreas: [`Scene`] (pdfium no núcleo C++) gera SVG e EMF vetoriais
//!   e o texto do trecho.
//! - Parágrafos e tabelas: vêm da análise do editor ([`crate::edit`]) e viram
//!   texto, RTF, HTML, Markdown, TSV e CSV aqui, com fonte, tamanho, estilo,
//!   cor, alinhamento e links.

use crate::edit::{Align, Block, PageInfo, Run};
use crate::{ffi, take_cstr};
use std::fmt::Write as _;
use std::ptr::NonNull;

/// Caminhos (desenhos vetoriais).
pub const PATHS: i32 = 1;
/// Imagens.
pub const IMAGES: i32 = 2;
/// Texto.
pub const TEXT: i32 = 4;
/// Área: tudo que toca o trecho, recortado na borda (sem isto, só o que está dentro).
pub const AREA: i32 = 8;

/// Desenho extraído de um trecho da página.
pub struct Scene {
    ptr: NonNull<ffi::FlScene>,
}

// SAFETY: a cena é imutável depois de criada e não usa a pdfium.
unsafe impl Send for Scene {}
unsafe impl Sync for Scene {}

impl Drop for Scene {
    fn drop(&mut self) {
        unsafe { ffi::fl_scene_free(self.ptr.as_ptr()) }
    }
}

fn take_bytes(p: *mut u8, len: usize) -> Vec<u8> {
    if p.is_null() {
        return Vec::new();
    }
    // SAFETY: `len` bytes alocados com malloc pelo núcleo.
    let v = unsafe { std::slice::from_raw_parts(p, len) }.to_vec();
    unsafe { ffi::fl_free(p.cast()) };
    v
}

impl Scene {
    pub(crate) fn from_raw(ptr: NonNull<ffi::FlScene>) -> Scene {
        Scene { ptr }
    }
    pub fn paths(&self) -> usize {
        unsafe { ffi::fl_scene_count(self.ptr.as_ptr(), 0) }.max(0) as usize
    }
    pub fn texts(&self) -> usize {
        unsafe { ffi::fl_scene_count(self.ptr.as_ptr(), 1) }.max(0) as usize
    }
    pub fn images(&self) -> usize {
        unsafe { ffi::fl_scene_count(self.ptr.as_ptr(), 2) }.max(0) as usize
    }
    pub fn is_empty(&self) -> bool {
        (unsafe { ffi::fl_scene_count(self.ptr.as_ptr(), -1) }) <= 0
    }
    /// Efeitos sem equivalente em SVG/EMF (quantidade e motivos). Com algum,
    /// o desenho vetorial não é idêntico à página.
    pub fn unsupported(&self) -> (usize, Vec<String>) {
        let mut n = 0i32;
        let s = take_cstr(unsafe { ffi::fl_scene_notes(self.ptr.as_ptr(), &mut n) }).unwrap_or_default();
        (n.max(0) as usize, s.lines().filter(|l| !l.is_empty()).map(String::from).collect())
    }
    pub fn svg(&self) -> String {
        let mut len = 0usize;
        let b = take_bytes(unsafe { ffi::fl_scene_svg(self.ptr.as_ptr(), &mut len) }, len);
        String::from_utf8(b).unwrap_or_default()
    }
    pub fn emf(&self) -> Vec<u8> {
        let mut len = 0usize;
        take_bytes(unsafe { ffi::fl_scene_emf(self.ptr.as_ptr(), &mut len) }, len)
    }
    /// Texto do trecho, linha a linha.
    pub fn text(&self) -> String {
        take_cstr(unsafe { ffi::fl_scene_text(self.ptr.as_ptr()) }).unwrap_or_default()
    }
}

/// Imagem de uma página.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageImage {
    /// Ordem de desenho (o índice usado por `PdfDoc::image_file`).
    pub index: usize,
    /// Caixa normalizada (0..1, y para baixo).
    pub rect: [f32; 4],
    pub pixel_w: u32,
    pub pixel_h: u32,
    /// Os bytes originais são um JPEG que pode ser salvo sem recompressão.
    pub jpeg: bool,
    /// Igual para a mesma imagem repetida (logotipo em todas as páginas etc.).
    pub hash: u64,
}

// ------------------------------------------------------------------ conteúdo

/// Célula de tabela com os parágrafos que ela contém.
#[derive(Debug, Clone, Default)]
pub struct Cell {
    pub paras: Vec<Block>,
    pub rowspan: usize,
    pub colspan: usize,
    /// Coberta por outra célula mesclada (não é emitida).
    pub covered: bool,
}

#[derive(Debug, Clone)]
pub struct Table {
    pub rows: Vec<Vec<Cell>>,
    /// Largura de cada coluna em pontos.
    pub widths: Vec<f32>,
}

impl Table {
    /// Texto de cada célula (linhas da célula unidas por espaço).
    pub fn grid(&self) -> Vec<Vec<String>> {
        self.rows
            .iter()
            .map(|r| {
                r.iter()
                    .map(|c| c.paras.iter().map(|p| p.text().replace('\n', " ")).collect::<Vec<_>>().join(" ").trim().to_string())
                    .collect()
            })
            .collect()
    }
}

/// Pedaço do conteúdo selecionado, na ordem da página.
#[derive(Debug, Clone)]
pub enum Piece {
    Para(Block),
    Table(Table),
    /// Imagem (PNG) com tamanho de exibição em pontos.
    Image { png: Vec<u8>, w: f32, h: f32 },
    /// Quebra de página (exportação do documento inteiro).
    PageBreak,
}

/// Monta os pedaços a partir dos parágrafos selecionados (`selected`: índices
/// em `blocks`). Parágrafos de uma mesma tabela viram uma única tabela, com as
/// linhas e colunas que a seleção alcança.
pub fn pieces(info: &PageInfo, blocks: &[Block], selected: &[usize]) -> Vec<Piece> {
    let mut sel: Vec<usize> = selected.iter().copied().filter(|&i| i < blocks.len()).collect();
    sel.sort_unstable();
    sel.dedup();
    let mut out = Vec::new();
    let mut done_tables: Vec<usize> = Vec::new();
    for &i in &sel {
        let b = &blocks[i];
        let Some(cell) = b.cell else {
            out.push(Piece::Para(b.clone()));
            continue;
        };
        if done_tables.contains(&cell.table) {
            continue;
        }
        done_tables.push(cell.table);
        let members: Vec<&Block> = sel.iter().map(|&k| &blocks[k]).filter(|k| k.cell.is_some_and(|c| c.table == cell.table)).collect();
        let (mut r0, mut r1, mut c0, mut c1) = (usize::MAX, 0, usize::MAX, 0);
        for m in &members {
            let c = m.cell.unwrap();
            r0 = r0.min(c.r0);
            r1 = r1.max(c.r1);
            c0 = c0.min(c.c0);
            c1 = c1.max(c.c1);
        }
        let mut rows = vec![vec![Cell { rowspan: 1, colspan: 1, ..Default::default() }; c1 - c0 + 1]; r1 - r0 + 1];
        for m in &members {
            let c = m.cell.unwrap();
            let cell = &mut rows[c.r0 - r0][c.c0 - c0];
            cell.paras.push((*m).clone());
            cell.rowspan = c.r1 - c.r0 + 1;
            cell.colspan = c.c1 - c.c0 + 1;
        }
        // células cobertas por mesclagens
        for r in 0..rows.len() {
            for c in 0..rows[r].len() {
                if rows[r][c].covered {
                    continue;
                }
                let (rs, cs) = (rows[r][c].rowspan, rows[r][c].colspan);
                for rr in r..(r + rs).min(rows.len()) {
                    for cc in c..(c + cs).min(rows[rr].len()) {
                        if (rr, cc) != (r, c) {
                            rows[rr][cc].covered = true;
                        }
                    }
                }
            }
        }
        let t = info.tables.iter().find(|t| t.id == cell.table);
        let widths = (c0..=c1)
            .map(|c| match t {
                Some(t) if t.col_edges.len() == t.cols + 1 && c + 1 < t.col_edges.len() => {
                    (t.col_edges[c + 1] - t.col_edges[c]) * (t.rect[2] - t.rect[0]) * info.width
                }
                Some(t) if t.cols > 0 => (t.rect[2] - t.rect[0]) * info.width / t.cols as f32,
                _ => 72.0,
            })
            .collect();
        out.push(Piece::Table(Table { rows, widths }));
    }
    out
}

/// URL de um trecho com link para endereço (links internos ficam de fora).
pub fn run_url(info: &PageInfo, r: &Run) -> Option<String> {
    let l = r.link.as_deref()?;
    if let Some(u) = l.strip_prefix("U:") {
        return Some(u.to_string());
    }
    let k: usize = l.strip_prefix('a')?.parse().ok()?;
    info.links.get(k)?.target.strip_prefix("U:").map(String::from)
}

// ------------------------------------------------------------------ texto

pub fn to_text(pieces: &[Piece]) -> String {
    let mut out = String::new();
    for p in pieces {
        match p {
            Piece::Para(b) => {
                out.push_str(&b.text());
                out.push('\n');
            }
            Piece::Table(t) => out.push_str(&tsv(&t.grid())),
            Piece::Image { .. } => {}
            Piece::PageBreak => out.push('\n'),
        }
    }
    out
}

/// Valores separados por tabulação (o que o Excel espera ao colar).
pub fn tsv(grid: &[Vec<String>]) -> String {
    let mut out = String::new();
    for row in grid {
        let cells: Vec<String> = row.iter().map(|c| c.replace(['\t', '\n', '\r'], " ")).collect();
        out.push_str(&cells.join("\t"));
        out.push('\n');
    }
    out
}

/// CSV (RFC 4180). Com `sep = ';'` e BOM abre direto no Excel em português.
pub fn csv(grid: &[Vec<String>], sep: char) -> String {
    let mut out = String::from("\u{FEFF}");
    for row in grid {
        let cells: Vec<String> = row
            .iter()
            .map(|c| {
                if c.contains(sep) || c.contains('"') || c.contains('\n') || c.contains('\r') {
                    format!("\"{}\"", c.replace('"', "\"\""))
                } else {
                    c.clone()
                }
            })
            .collect();
        out.push_str(&cells.join(&sep.to_string()));
        out.push_str("\r\n");
    }
    out
}

// ------------------------------------------------------------------ HTML

fn html_esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\n' => o.push_str("<br>"),
            c => o.push(c),
        }
    }
    o
}

fn css_family(f: &str) -> String {
    let l = f.to_lowercase();
    let generic = if l.contains("mono") || l.contains("courier") || l.contains("consol") {
        "monospace"
    } else if (l.contains("serif") && !l.contains("sans")) || l.contains("times") || l.contains("georgia") || l.contains("cambria") || l.contains("garamond") {
        "serif"
    } else {
        "sans-serif"
    };
    format!("'{}', {generic}", f.replace(['\'', '"', ';'], ""))
}

fn html_para(info: &PageInfo, b: &Block, out: &mut String) {
    let align = match b.align {
        Align::Left => "left",
        Align::Center => "center",
        Align::Right => "right",
        Align::Justify => "justify",
    };
    let _ = write!(out, "<p style=\"margin:0 0 6pt 0;text-align:{align};line-height:{:.2}", b.line_height.clamp(0.8, 3.0));
    if b.indent.abs() > 0.1 {
        let _ = write!(out, ";text-indent:{:.1}pt", b.indent);
    }
    out.push_str("\">");
    for r in &b.runs {
        let url = run_url(info, r);
        if let Some(u) = &url {
            let _ = write!(out, "<a href=\"{}\">", html_esc(u));
        }
        let _ = write!(
            out,
            "<span style=\"font-family:{};font-size:{:.1}pt;color:#{:06x}",
            html_esc(&css_family(&r.family)),
            r.size,
            r.color & 0xFFFFFF
        );
        if r.bold {
            out.push_str(";font-weight:bold");
        }
        if r.italic {
            out.push_str(";font-style:italic");
        }
        if r.underline {
            out.push_str(";text-decoration:underline");
        }
        let _ = write!(out, "\">{}</span>", html_esc(&r.text));
        if url.is_some() {
            out.push_str("</a>");
        }
    }
    out.push_str("</p>\n");
}

/// Fragmento HTML (para a área de transferência use [`cf_html`]).
pub fn to_html(info: &PageInfo, pieces: &[Piece]) -> String {
    let mut out = String::new();
    for p in pieces {
        match p {
            Piece::Para(b) => html_para(info, b, &mut out),
            Piece::Table(t) => {
                out.push_str("<table style=\"border-collapse:collapse\">\n");
                for row in &t.rows {
                    out.push_str("<tr>");
                    for (ci, c) in row.iter().enumerate() {
                        if c.covered {
                            continue;
                        }
                        let w: f32 = t.widths.iter().skip(ci).take(c.colspan.max(1)).sum();
                        out.push_str("<td");
                        if c.colspan > 1 {
                            let _ = write!(out, " colspan=\"{}\"", c.colspan);
                        }
                        if c.rowspan > 1 {
                            let _ = write!(out, " rowspan=\"{}\"", c.rowspan);
                        }
                        let _ = write!(out, " style=\"border:0.75pt solid #000;padding:2pt 4pt;vertical-align:top;width:{w:.1}pt\">");
                        for b in &c.paras {
                            html_para(info, b, &mut out);
                        }
                        out.push_str("</td>");
                    }
                    out.push_str("</tr>\n");
                }
                out.push_str("</table>\n");
            }
            Piece::Image { png, w, h } => {
                let _ = writeln!(
                    out,
                    "<p><img width=\"{:.0}\" height=\"{:.0}\" style=\"width:{w:.1}pt;height:{h:.1}pt\" src=\"data:image/png;base64,{}\"></p>",
                    w * 96.0 / 72.0,
                    h * 96.0 / 72.0,
                    base64(png)
                );
            }
            Piece::PageBreak => out.push_str("<hr style=\"page-break-after:always\">\n"),
        }
    }
    out
}

/// Formato "HTML Format" da área de transferência do Windows (UTF-8 com
/// cabeçalho de deslocamentos).
pub fn cf_html(fragment: &str) -> Vec<u8> {
    const HEAD: &str = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n";
    let pre = "<html><head><meta charset=\"utf-8\"></head><body>\r\n<!--StartFragment-->";
    let post = "<!--EndFragment-->\r\n</body></html>";
    let start_html = HEAD.len();
    let start_frag = start_html + pre.len();
    let end_frag = start_frag + fragment.len();
    let end_html = end_frag + post.len();
    let head = format!(
        "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\nStartFragment:{start_frag:010}\r\nEndFragment:{end_frag:010}\r\n"
    );
    debug_assert_eq!(head.len(), HEAD.len());
    let mut v = Vec::with_capacity(end_html);
    v.extend_from_slice(head.as_bytes());
    v.extend_from_slice(pre.as_bytes());
    v.extend_from_slice(fragment.as_bytes());
    v.extend_from_slice(post.as_bytes());
    v
}

/// Documento HTML completo (para salvar em arquivo).
pub fn html_document(title: &str, fragment: &str) -> String {
    format!(
        "<!DOCTYPE html>\n<html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><title>{}</title></head><body>\n{}</body></html>\n",
        html_esc(title),
        fragment
    )
}

pub fn base64(d: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(d.len().div_ceil(3) * 4);
    for ch in d.chunks(3) {
        let v = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
        o.push(T[(v >> 18) as usize & 63] as char);
        o.push(T[(v >> 12) as usize & 63] as char);
        o.push(if ch.len() > 1 { T[(v >> 6) as usize & 63] as char } else { '=' });
        o.push(if ch.len() > 2 { T[v as usize & 63] as char } else { '=' });
    }
    o
}

// ------------------------------------------------------------------ RTF

struct RtfTables {
    fonts: Vec<String>,
    colors: Vec<u32>,
}

impl RtfTables {
    fn font(&mut self, f: &str) -> usize {
        if let Some(i) = self.fonts.iter().position(|x| x == f) {
            return i;
        }
        self.fonts.push(f.to_string());
        self.fonts.len() - 1
    }
    fn color(&mut self, c: u32) -> usize {
        let c = c & 0xFFFFFF;
        if let Some(i) = self.colors.iter().position(|&x| x == c) {
            return i + 1;
        }
        self.colors.push(c);
        self.colors.len()
    }
}

fn rtf_esc(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            '\n' => out.push_str("\\line "),
            '\t' => out.push_str("\\tab "),
            c if (c as u32) < 0x80 => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{}?", *u as i16);
                }
            }
        }
    }
}

fn rtf_para(info: &PageInfo, b: &Block, t: &mut RtfTables, in_table: bool, out: &mut String) {
    out.push_str("\\pard\\plain");
    if in_table {
        out.push_str("\\intbl");
    }
    out.push_str(match b.align {
        Align::Left => "\\ql",
        Align::Center => "\\qc",
        Align::Right => "\\qr",
        Align::Justify => "\\qj",
    });
    // entrelinha: múltiplo da linha simples do Word (~1,17 × o tamanho da fonte)
    let mult = (b.line_height / 1.17).clamp(0.7, 3.0);
    let _ = write!(out, "\\sl{}\\slmult1\\sa{}", (240.0 * mult).round() as i32, if in_table { 0 } else { 120 });
    if b.indent.abs() > 0.1 {
        let _ = write!(out, "\\fi{}", (b.indent * 20.0).round() as i32);
    }
    out.push(' ');
    for r in &b.runs {
        let url = run_url(info, r);
        if let Some(u) = &url {
            out.push_str("{\\field{\\*\\fldinst HYPERLINK \"");
            rtf_esc(&u.replace('"', "%22"), out);
            out.push_str("\"}{\\fldrslt ");
        }
        let _ = write!(out, "{{\\f{}\\fs{}\\cf{}", t.font(&r.family), (r.size * 2.0).round() as i32, t.color(r.color));
        if r.bold {
            out.push_str("\\b");
        }
        if r.italic {
            out.push_str("\\i");
        }
        if r.underline {
            out.push_str("\\ul");
        }
        out.push(' ');
        rtf_esc(&r.text, out);
        out.push('}');
        if url.is_some() {
            out.push_str("}}");
        }
    }
}

/// Documento RTF (abre no Word com fontes, estilos, cores, alinhamento, links,
/// tabelas e imagens).
pub fn to_rtf(info: &PageInfo, pieces: &[Piece]) -> String {
    let mut t = RtfTables { fonts: Vec::new(), colors: Vec::new() };
    let mut body = String::new();
    for p in pieces {
        match p {
            Piece::Para(b) => {
                rtf_para(info, b, &mut t, false, &mut body);
                body.push_str("\\par\n");
            }
            Piece::Table(tab) => {
                // definição da linha (repetida em cada linha, como o Word faz)
                for (ri, row) in tab.rows.iter().enumerate() {
                    body.push_str("\\trowd\\trgaph80\\trleft0");
                    let mut x = 0.0f32;
                    for (ci, c) in row.iter().enumerate() {
                        // mesclagem: horizontal com \clmgf/\clmrg, vertical com \clvmgf/\clvmrg
                        let mut head_v = false;
                        let mut cont_v = false;
                        let mut cont_h = false;
                        if c.covered {
                            // de onde vem a cobertura?
                            let above = (0..ri).rev().any(|r| {
                                let o = &tab.rows[r][ci];
                                !o.covered && r + o.rowspan > ri
                            });
                            if above {
                                cont_v = true;
                            } else {
                                cont_h = true;
                            }
                        } else if c.rowspan > 1 {
                            head_v = true;
                        }
                        if c.colspan > 1 && !c.covered {
                            body.push_str("\\clmgf");
                        }
                        if cont_h {
                            body.push_str("\\clmrg");
                        }
                        if head_v {
                            body.push_str("\\clvmgf");
                        }
                        if cont_v {
                            body.push_str("\\clvmrg");
                        }
                        body.push_str("\\clvertalt\\clbrdrt\\brdrs\\brdrw10\\clbrdrl\\brdrs\\brdrw10\\clbrdrb\\brdrs\\brdrw10\\clbrdrr\\brdrs\\brdrw10");
                        x += tab.widths.get(ci).copied().unwrap_or(72.0);
                        let _ = write!(body, "\\cellx{}", (x * 20.0).round() as i32);
                    }
                    body.push('\n');
                    for c in row {
                        if c.paras.is_empty() {
                            body.push_str("\\pard\\plain\\intbl ");
                        }
                        for (k, b) in c.paras.iter().enumerate() {
                            if k > 0 {
                                body.push_str("\\par ");
                            }
                            rtf_para(info, b, &mut t, true, &mut body);
                        }
                        body.push_str("\\cell\n");
                    }
                    body.push_str("\\row\n");
                }
                body.push_str("\\pard\\plain\\par\n");
            }
            Piece::Image { png, w, h } => {
                let (pw, ph) = png_size(png).unwrap_or((1, 1));
                let _ = write!(
                    body,
                    "\\pard\\plain{{\\pict\\pngblip\\picw{pw}\\pich{ph}\\picwgoal{}\\pichgoal{}\n",
                    (w * 20.0).round() as i32,
                    (h * 20.0).round() as i32
                );
                for chunk in png.chunks(64) {
                    for b in chunk {
                        let _ = write!(body, "{b:02x}");
                    }
                    body.push('\n');
                }
                body.push_str("}\\par\n");
            }
            Piece::PageBreak => body.push_str("\\pard\\plain\\page\n"),
        }
    }
    let mut out = String::from("{\\rtf1\\ansi\\ansicpg1252\\deff0\\uc1\n{\\fonttbl");
    if t.fonts.is_empty() {
        t.fonts.push("Arial".into());
    }
    for (i, f) in t.fonts.iter().enumerate() {
        let _ = write!(out, "{{\\f{i}\\fnil\\fcharset0 ");
        rtf_esc(f, &mut out);
        out.push_str(";}");
    }
    out.push_str("}\n{\\colortbl;");
    for c in &t.colors {
        let _ = write!(out, "\\red{}\\green{}\\blue{};", (c >> 16) & 255, (c >> 8) & 255, c & 255);
    }
    out.push_str("}\n");
    out.push_str(&body);
    out.push('}');
    out
}

fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[1..4] != b"PNG" {
        return None;
    }
    Some((
        u32::from_be_bytes([png[16], png[17], png[18], png[19]]),
        u32::from_be_bytes([png[20], png[21], png[22], png[23]]),
    ))
}

// ------------------------------------------------------------------ Markdown

fn md_esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '#' | '|' | '<' | '>') {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

fn md_para(info: &PageInfo, b: &Block) -> String {
    let mut o = String::new();
    for r in &b.runs {
        // espaços nas bordas ficam fora das marcas (senão o Markdown não reconhece)
        let t = r.text.replace('\n', "  \n");
        let lead = t.len() - t.trim_start().len();
        let trail = t.len() - t.trim_end().len();
        let core = t.trim();
        if core.is_empty() {
            o.push_str(&t);
            continue;
        }
        let mut s = md_esc(core);
        if r.bold && r.italic {
            s = format!("***{s}***");
        } else if r.bold {
            s = format!("**{s}**");
        } else if r.italic {
            s = format!("*{s}*");
        }
        if let Some(u) = run_url(info, r) {
            s = format!("[{s}]({})", u.replace(' ', "%20").replace(')', "%29"));
        }
        o.push_str(&t[..lead]);
        o.push_str(&s);
        o.push_str(&t[t.len() - trail..]);
    }
    o
}

pub fn to_markdown(info: &PageInfo, pieces: &[Piece]) -> String {
    let mut out = String::new();
    for p in pieces {
        match p {
            Piece::Para(b) => {
                let t = md_para(info, b);
                if !t.trim().is_empty() {
                    out.push_str(t.trim_end());
                    out.push_str("\n\n");
                }
            }
            Piece::Table(t) => {
                let g = t.grid();
                for (i, row) in g.iter().enumerate() {
                    out.push('|');
                    for c in row {
                        let _ = write!(out, " {} |", md_esc(c));
                    }
                    out.push('\n');
                    if i == 0 {
                        out.push('|');
                        for _ in row {
                            out.push_str(" --- |");
                        }
                        out.push('\n');
                    }
                }
                out.push('\n');
            }
            Piece::Image { .. } => {}
            Piece::PageBreak => out.push_str("---\n\n"),
        }
    }
    out
}

// ------------------------------------------------------------ trecho de texto

/// Nome de família legível a partir do nome da fonte no PDF
/// ("ABCDEF+Arial-BoldMT" -> "Arial", "TimesNewRomanPS-ItalicMT" -> "Times New Roman").
pub fn clean_family(name: &str) -> String {
    let n = match name.split_once('+') {
        Some((pre, rest)) if pre.len() == 6 && pre.chars().all(|c| c.is_ascii_uppercase()) => rest,
        _ => name,
    };
    let mut base = n.split([',', '-']).next().unwrap_or(n).to_string();
    for suf in ["MT", "PS", "Std", "Pro"] {
        if base.len() > suf.len() + 2 && base.ends_with(suf) {
            base.truncate(base.len() - suf.len());
        }
    }
    for st in ["Bold", "Italic", "Oblique", "Regular", "Medium", "Semibold", "Light"] {
        if base.len() > st.len() + 2 && base.ends_with(st) {
            base.truncate(base.len() - st.len());
        }
    }
    if base.contains(' ') {
        return base.trim().to_string();
    }
    // separa "TimesNewRoman" em palavras; pedaço curto ("Vu" de "DejaVuSans") fica junto do anterior
    let mut words: Vec<String> = Vec::new();
    for c in base.chars() {
        let start = c.is_uppercase() && words.last().is_some_and(|w| w.chars().last().is_some_and(|l| l.is_lowercase()));
        match words.last_mut() {
            Some(w) if !start => w.push(c),
            _ => words.push(c.to_string()),
        }
    }
    let mut merged: Vec<String> = Vec::new();
    for w in words {
        match merged.last_mut() {
            Some(prev) if w.chars().filter(|c| c.is_lowercase()).count() <= 1 => prev.push_str(&w),
            _ => merged.push(w),
        }
    }
    let words = merged;
    words.join(" ")
}

/// Parágrafos com formatação a partir de um trecho de caracteres da página
/// (índices `a..=b` de [`crate::PdfDoc::page_rich_text`]). Linhas de um mesmo
/// parágrafo são unidas por espaço; espaço vertical maior ou linha curta
/// terminam o parágrafo.
const OCR_FONT: &str = "\u{0}ocr";

/// Texto de OCR: cada palavra vem com um tamanho de fonte diferente (o que
/// faz a largura bater com a imagem). Usa o tamanho mediano e uma fonte comum.
fn ocr_runs(runs: Vec<Run>) -> Vec<Run> {
    let mut sizes: Vec<f32> = runs.iter().filter(|r| r.family == OCR_FONT && r.text.trim().chars().count() > 1).map(|r| r.size).collect();
    if sizes.is_empty() {
        sizes = runs.iter().map(|r| r.size).collect();
    }
    sizes.sort_by(f32::total_cmp);
    let size = sizes.get(sizes.len() / 2).copied().unwrap_or(11.0).clamp(6.0, 72.0).round();
    let mut out: Vec<Run> = Vec::new();
    for mut r in runs {
        if r.family == OCR_FONT {
            r.family = "Arial".into();
            r.size = size;
            r.color = 0;
        }
        match out.last_mut() {
            Some(l) if l.same_style(&r) => l.text.push_str(&r.text),
            _ => out.push(r),
        }
    }
    out
}

pub fn range_pieces(chars: &[crate::RichChar], fonts: &[String], a: usize, b: usize) -> Vec<Piece> {
    struct Line {
        chars: Vec<crate::RichChar>,
        top: f32,
        bottom: f32,
        left: f32,
        right: f32,
    }
    let end = b.min(chars.len().saturating_sub(1));
    let mut lines: Vec<Line> = Vec::new();
    let mut cur: Vec<crate::RichChar> = Vec::new();
    let flush = |cur: &mut Vec<crate::RichChar>, lines: &mut Vec<Line>| {
        if cur.iter().all(|c| c.ch.is_whitespace()) {
            cur.clear();
            return;
        }
        let rs: Vec<[f32; 4]> = cur.iter().filter_map(|c| c.rect).filter(|r| r[3] > r[1]).collect();
        let f = |k: usize, min: bool| rs.iter().map(|r| r[k]).fold(if min { f32::MAX } else { f32::MIN }, |m, v| if min { m.min(v) } else { m.max(v) });
        lines.push(Line { chars: std::mem::take(cur), top: f(1, true), bottom: f(3, false), left: f(0, true), right: f(2, false) });
    };
    if a <= end {
        for c in &chars[a..=end] {
            match c.ch {
                '\n' => flush(&mut cur, &mut lines),
                '\r' | '\u{2}' | '\u{0}' => {}
                _ => cur.push(*c),
            }
        }
    }
    flush(&mut cur, &mut lines);
    // margem direita do trecho: a linha que termina bem antes dela fecha o parágrafo
    let max_right = lines.iter().map(|l| l.right).fold(f32::MIN, f32::max);
    let first_word_w = |l: &Line| -> f32 {
        let mut x1 = l.left;
        for c in l.chars.iter().skip_while(|c| c.ch.is_whitespace()) {
            if c.ch.is_whitespace() {
                break;
            }
            if let Some(r) = c.rect {
                x1 = x1.max(r[2]);
            }
        }
        x1 - l.left
    };
    let style = |c: &crate::RichChar| -> Run {
        let name = usize::try_from(c.font).ok().and_then(|k| fonts.get(k)).map(String::as_str).unwrap_or("");
        let lower = name.to_lowercase();
        Run {
            // camada de OCR (Tesseract/NAPS2): fonte invisível, o tamanho é acertado depois
            family: if lower.contains("glyphless") { OCR_FONT.into() } else if name.is_empty() { "Arial".into() } else { clean_family(name) },
            bold: c.weight >= 600 || lower.contains("bold") || lower.contains("black") || lower.contains("heavy"),
            italic: lower.contains("italic") || lower.contains("oblique"),
            underline: false,
            size: if c.size > 0.5 { (c.size * 2.0).round() / 2.0 } else { 11.0 },
            color: c.color >> 8,
            src_font: None,
            link: None,
            text: String::new(),
            base_font: name.to_string(),
        }
    };
    let mut out = Vec::new();
    let mut runs: Vec<Run> = Vec::new();
    let mut rect = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    let push_char = |runs: &mut Vec<Run>, st: Run, ch: char| match runs.last_mut() {
        Some(r) if r.same_style(&st) => r.text.push(ch),
        _ => runs.push(Run { text: ch.to_string(), ..st }),
    };
    for (i, l) in lines.iter().enumerate() {
        for c in &l.chars {
            push_char(&mut runs, style(c), c.ch);
        }
        rect = [rect[0].min(l.left), rect[1].min(l.top), rect[2].max(l.right), rect[3].max(l.bottom)];
        let next = lines.get(i + 1);
        let h = (l.bottom - l.top).max(1e-4);
        let ends = match next {
            None => true,
            // a primeira palavra da próxima linha caberia aqui: a quebra foi de parágrafo
            Some(n) => n.top - l.bottom > 0.6 * h || max_right - l.right > first_word_w(n) + 0.35 * h || n.bottom <= l.top,
        };
        if ends {
            if runs.iter().any(|r| r.family == OCR_FONT) {
                runs = ocr_runs(std::mem::take(&mut runs));
            }
            if !runs.is_empty() {
                out.push(Piece::Para(Block {
                    id: out.len(),
                    rect,
                    editable: false,
                    reason: String::new(),
                    align: Align::Left,
                    line_height: 1.15,
                    indent: 0.0,
                    ours: false,
                    runs: std::mem::take(&mut runs),
                    cell: None,
                    layout: Default::default(),
                }));
            }
            rect = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        } else if let Some(last) = runs.last_mut() {
            // quebra de linha dentro do parágrafo: hífen de separação some, senão vira espaço
            if last.text.ends_with('-') && next.and_then(|n| n.chars.first()).is_some_and(|c| c.ch.is_lowercase()) {
                last.text.pop();
            } else if !last.text.ends_with(' ') {
                last.text.push(' ');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{CellPos, TableInfo};

    fn run(t: &str, bold: bool) -> Run {
        Run { family: "Arial".into(), bold, italic: false, underline: false, size: 11.0, color: 0x112233, src_font: None, link: None, text: t.into(), base_font: String::new() }
    }
    fn blk(id: usize, runs: Vec<Run>, cell: Option<CellPos>) -> Block {
        Block { id, rect: [0.0; 4], editable: true, reason: String::new(), align: Align::Justify, line_height: 1.2, indent: 0.0, ours: false, runs, cell, layout: Default::default() }
    }

    #[test]
    fn table_pieces_and_formats() {
        let info = PageInfo {
            width: 600.0,
            height: 800.0,
            tables: vec![TableInfo { id: 0, rect: [0.1, 0.1, 0.5, 0.3], rows: 2, cols: 2, col_edges: vec![0.0, 0.25, 1.0], row_edges: vec![0.0, 0.5, 1.0] }],
            ..Default::default()
        };
        let c = |r, c| Some(CellPos { table: 0, r0: r, r1: r, c0: c, c1: c });
        let blocks = vec![
            blk(0, vec![run("Antes ", false), run("negrito", true)], None),
            blk(1, vec![run("Nome", true)], c(0, 0)),
            blk(2, vec![run("Valor; com \"aspas\"", false)], c(0, 1)),
            blk(3, vec![run("Ação", false)], c(1, 0)),
        ];
        let p = pieces(&info, &blocks, &[3, 0, 1, 2]);
        assert_eq!(p.len(), 2);
        let Piece::Table(t) = &p[1] else { panic!() };
        assert_eq!(t.grid(), vec![vec!["Nome".to_string(), "Valor; com \"aspas\"".into()], vec!["Ação".into(), String::new()]]);
        assert!((t.widths[0] - 60.0).abs() < 0.1 && (t.widths[1] - 180.0).abs() < 0.1);
        assert_eq!(to_text(&p), "Antes negrito\nNome\tValor; com \"aspas\"\nAção\t\n");
        assert_eq!(csv(&t.grid(), ';'), "\u{FEFF}Nome;\"Valor; com \"\"aspas\"\"\"\r\nAção;\r\n");
        let rtf = to_rtf(&info, &p);
        assert!(rtf.contains("\\cellx1200") && rtf.contains("\\cellx4800") && rtf.contains("A\\u231?\\u227?o"));
        assert!(rtf.contains("{\\f0\\fs22\\cf1\\b negrito}"));
        let html = to_html(&info, &p);
        assert!(html.contains("<td style=") && html.contains("font-weight:bold\">negrito</span>"));
        let md = to_markdown(&info, &p);
        assert!(md.starts_with("Antes **negrito**\n\n| Nome | Valor; com \"aspas\" |\n| --- | --- |\n"));
        let cf = cf_html("<b>x</b>");
        let s = String::from_utf8(cf.clone()).unwrap();
        let num = |k: &str| -> usize { s[s.find(k).unwrap() + k.len()..][..10].parse().unwrap() };
        assert_eq!(&s[num("StartFragment:")..num("EndFragment:")], "<b>x</b>");
        assert_eq!(num("EndHTML:"), cf.len());
    }

    #[test]
    fn links_in_html_rtf_md() {
        let info = PageInfo {
            links: vec![crate::edit::Annot { id: 0, rect: [0.0; 4], subtype: "Link".into(), target: "U:https://exemplo.org/a b".into(), block: 0 }],
            ..Default::default()
        };
        let mut r = run("site", false);
        r.link = Some("a0".into());
        let p = vec![Piece::Para(blk(0, vec![run("Veja o ", false), r], None))];
        assert!(to_html(&info, &p).contains("<a href=\"https://exemplo.org/a b\">"));
        assert!(to_rtf(&info, &p).contains("HYPERLINK \"https://exemplo.org/a b\""));
        assert!(to_markdown(&info, &p).contains("[site](https://exemplo.org/a%20b)"));
    }

    #[test]
    fn range_into_paragraphs() {
        assert_eq!(clean_family("ABCDEF+TimesNewRomanPS-BoldItalicMT"), "Times New Roman");
        assert_eq!(clean_family("DejaVuSans-Bold"), "DejaVu Sans");
        assert_eq!(clean_family("Arial,Bold"), "Arial");
        let mk = |ch: char, x: f32, y: f32, w: i32| crate::RichChar { ch, rect: Some([x, y, x + 0.01, y + 0.02]), size: 11.0, color: 0x000000ff, weight: w, font: 0 };
        let mut v = Vec::new();
        let line = |v: &mut Vec<crate::RichChar>, s: &str, y: f32, w: i32| {
            for (k, ch) in s.chars().enumerate() {
                v.push(mk(ch, 0.1 + k as f32 * 0.01, y, w));
            }
        };
        // a primeira linha começa no meio (seleção parcial) mas vai até a margem
        for (k, ch) in "linha que con-".chars().enumerate() {
            v.push(mk(ch, 0.19 + k as f32 * 0.01, 0.10, 400));
        }
        v.push(crate::RichChar { ch: '\r', rect: None, size: 0.0, color: 0, weight: 0, font: -1 });
        v.push(crate::RichChar { ch: '\n', rect: None, size: 0.0, color: 0, weight: 0, font: -1 });
        line(&mut v, "tinua aqui e vai ate", 0.125, 700);
        v.push(crate::RichChar { ch: '\n', rect: None, size: 0.0, color: 0, weight: 0, font: -1 });
        line(&mut v, "linha.", 0.15, 700);
        v.push(crate::RichChar { ch: '\n', rect: None, size: 0.0, color: 0, weight: 0, font: -1 });
        line(&mut v, "Outro paragrafo", 0.20, 400);
        let p = range_pieces(&v, &["ABCDEF+ArialMT".to_string()], 0, v.len() - 1);
        assert_eq!(p.len(), 2);
        let Piece::Para(b) = &p[0] else { panic!() };
        assert_eq!(b.text(), "linha que continua aqui e vai ate linha.");
        assert!(b.runs.len() == 2 && b.runs[1].bold && b.runs[0].family == "Arial");
        assert_eq!(to_text(&p).trim_end(), "linha que continua aqui e vai ate linha.\nOutro paragrafo");
    }
}
