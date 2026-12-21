//! Preencher e destacar (núcleo C++ `edit_annot.inl`): campos de formulário e
//! anotações padrão do PDF.
//!
//! As coordenadas são frações (0..1) da página como é exibida, y para baixo;
//! espessuras e tamanhos de letra, em pontos.

use crate::{ffi, last_error, path_c, take_cstr, to_c, PdfDoc, Result};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Highlight,
    Underline,
    Strike,
    Ink,
    Line,
    Arrow,
    Rect,
    Ellipse,
    Text,
    Check,
    Cross,
    Dot,
}

const KINDS: [(Kind, char); 12] = [
    (Kind::Highlight, 'H'),
    (Kind::Underline, 'U'),
    (Kind::Strike, 'S'),
    (Kind::Ink, 'I'),
    (Kind::Line, 'L'),
    (Kind::Arrow, 'A'),
    (Kind::Rect, 'R'),
    (Kind::Ellipse, 'E'),
    (Kind::Text, 'T'),
    (Kind::Check, 'C'),
    (Kind::Cross, 'X'),
    (Kind::Dot, 'D'),
];

/// Uma anotação do FiPDF.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub kind: Kind,
    /// 0xRRGGBB
    pub color: u32,
    /// Espessura do traço; em textos, o tamanho da letra.
    pub width: f32,
    pub alpha: f32,
    pub fill: Option<u32>,
    /// Texto: "sans", "serif" ou "mono", com ":b", ":i" ou ":bi". Caneta: "m" = marca-texto.
    /// Sublinhado e tachado: sentido do texto na tela ("" normal, "v" desce, "^" sobe, "a" invertido).
    pub font: String,
    /// `\n` = quebra digitada; `\u{b}` = quebra automática.
    pub text: String,
    /// Pontos (u, v). Marca-texto: pares de cantos, um retângulo por linha.
    /// Texto: canto superior esquerdo e, opcional, (largura da caixa, 0).
    pub points: Vec<[f32; 2]>,
}

impl Mark {
    fn to_line(&self) -> String {
        let k = KINDS.iter().find(|k| k.0 == self.kind).unwrap().1;
        let text = self.text.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n");
        let pts: Vec<String> = self.points.iter().map(|p| format!("{:.6} {:.6}", p[0], p[1])).collect();
        format!(
            "{k}\t{:06X}\t{:.3}\t{:.3}\t{}\t{}\t{text}\t{}",
            self.color,
            self.width,
            self.alpha,
            self.fill.map_or("-".to_string(), |f| format!("{f:06X}")),
            self.font,
            pts.join(" ")
        )
    }
    fn parse(f: &[&str]) -> Option<Mark> {
        if f.len() < 8 {
            return None;
        }
        let c = f[0].chars().next()?;
        let nums: Vec<f32> = f[7].split_whitespace().filter_map(|n| n.parse().ok()).collect();
        Some(Mark {
            kind: KINDS.iter().find(|k| k.1 == c)?.0,
            color: u32::from_str_radix(f[1], 16).ok()?,
            width: f[2].parse().ok()?,
            alpha: f[3].parse().ok()?,
            fill: u32::from_str_radix(f[4], 16).ok(),
            font: f[5].to_string(),
            text: unesc(f[6]),
            points: nums.chunks_exact(2).map(|p| [p[0], p[1]]).collect(),
        })
    }
}

fn unesc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some('t') => o.push('\t'),
                Some('n') => o.push('\n'),
                Some(c) => o.push(c),
                None => {}
            },
            c => o.push(c),
        }
    }
    o
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Check,
    Radio,
    Choice,
    Signature,
    Button,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub id: usize,
    pub page: usize,
    pub rect: [f32; 4],
    pub kind: FieldKind,
    pub name: String,
    /// Rótulo para leitura (dica do autor do formulário).
    pub label: String,
    /// Texto; para caixas e opções, o estado ligado ("" = desligado).
    pub value: String,
    /// (valor gravado, texto mostrado)
    pub options: Vec<(String, String)>,
    /// Estado que esta caixa ou opção liga.
    pub on: String,
    pub read_only: bool,
    pub multiline: bool,
    pub password: bool,
    pub required: bool,
    pub combo: bool,
    /// Lista que também aceita texto digitado.
    pub editable: bool,
    pub max_len: usize,
    /// Tamanho da letra em pontos (0 = automático).
    pub font_size: f32,
}

impl Field {
    pub fn is_on(&self) -> bool {
        !self.value.is_empty() && self.value == self.on
    }
    pub fn fillable(&self) -> bool {
        !self.read_only && !matches!(self.kind, FieldKind::Signature | FieldKind::Button)
    }
}

/// Anotação feita em outro programa.
#[derive(Clone, Debug)]
pub struct Foreign {
    pub id: usize,
    pub page: usize,
    pub rect: [f32; 4],
    pub subtype: String,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct Info {
    pub signed: bool,
    pub xfa: bool,
    /// Só XFA (formulário dinâmico do LiveCycle): não há campos para preencher.
    pub xfa_only: bool,
    /// Tem cálculos em JavaScript, que o FiPDF não executa.
    pub calculations: bool,
    pub form_rebuilt: bool,
    /// Páginas que mudam de aparência sem as marcas do FiPDF.
    pub changed: Vec<usize>,
    pub marks: Vec<(usize, Mark)>,
    pub fields: Vec<Field>,
    pub foreign: Vec<Foreign>,
}

fn parse_info(s: &str) -> Info {
    let mut i = Info::default();
    let n = |s: &str| s.parse::<usize>().unwrap_or(0);
    let rect = |f: &[&str]| -> [f32; 4] { std::array::from_fn(|k| f[k].parse().unwrap_or(0.0)) };
    for l in s.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        match f[0] {
            "D" if f.len() >= 6 => {
                i.signed = f[1] == "1";
                i.xfa = f[2] == "1";
                i.xfa_only = f[3] == "1";
                i.calculations = f[4] == "1";
                i.form_rebuilt = f[5] == "1";
            }
            "C" if f.len() >= 2 => i.changed.push(n(f[1])),
            "M" if f.len() >= 10 => i.marks.extend(Mark::parse(&f[2..]).map(|m| (n(f[1]), m))),
            "F" if f.len() >= 17 => {
                let flags = n(f[14]);
                i.fields.push(Field {
                    id: n(f[1]),
                    page: n(f[2]),
                    rect: rect(&f[3..7]),
                    kind: match f[7] {
                        "text" => FieldKind::Text,
                        "check" => FieldKind::Check,
                        "radio" => FieldKind::Radio,
                        "choice" => FieldKind::Choice,
                        "sig" => FieldKind::Signature,
                        _ => FieldKind::Button,
                    },
                    name: unesc(f[8]),
                    label: unesc(f[9]),
                    value: unesc(f[10]),
                    options: if f[11].is_empty() {
                        Vec::new()
                    } else {
                        unesc(f[11]).split('\u{1f}').map(|o| o.split_once('\u{1e}').map_or((o.to_string(), o.to_string()), |(a, b)| (a.to_string(), b.to_string()))).collect()
                    },
                    on: unesc(f[12]),
                    read_only: f[13] == "1",
                    required: flags & 2 != 0,
                    multiline: flags & (1 << 12) != 0,
                    password: f[7] == "text" && flags & (1 << 13) != 0,
                    combo: flags & (1 << 17) != 0,
                    editable: flags & (1 << 17) != 0 && flags & (1 << 18) != 0,
                    max_len: n(f[15]),
                    font_size: f[16].parse().unwrap_or(0.0),
                });
            }
            "N" if f.len() >= 9 => i.foreign.push(Foreign { id: n(f[1]), page: n(f[2]), rect: rect(&f[3..7]), subtype: f[7].to_string(), text: unesc(f[8]) }),
            _ => {}
        }
    }
    i
}

/// Conferência feita antes de entregar o arquivo.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub marks: usize,
    pub fields: usize,
    /// Caracteres sem fonte instalada (saíram como "?").
    pub missing: String,
}

pub struct Session {
    ptr: NonNull<ffi::FlAnnot>,
    path: PathBuf,
    password: Option<String>,
}

// SAFETY: usada por um dono de cada vez; o qpdf não guarda estado global.
unsafe impl Send for Session {}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { ffi::fl_annot_close(self.ptr.as_ptr()) }
    }
}

fn pages_of(s: &str) -> Vec<usize> {
    s.lines().filter_map(|l| l.strip_prefix("C\t")?.parse().ok()).collect()
}

impl Session {
    pub fn open(path: &Path, password: Option<&str>) -> Result<Session> {
        let c = path_c(path)?;
        let pw = password.map(to_c);
        let p = unsafe { ffi::fl_annot_open(c.as_ptr(), pw.as_ref().map_or(std::ptr::null(), |p| p.as_ptr())) };
        Ok(Session { ptr: NonNull::new(p).ok_or_else(last_error)?, path: path.to_path_buf(), password: password.map(String::from) })
    }
    pub fn info(&self) -> Result<Info> {
        take_cstr(unsafe { ffi::fl_annot_info(self.ptr.as_ptr()) }).map(|s| parse_info(&s)).ok_or_else(last_error)
    }
    /// Preenche um campo; devolve as páginas que mudaram. Caixas e opções:
    /// qualquer texto liga, "" desliga. Listas: o valor gravado da opção.
    pub fn set_field(&mut self, id: usize, value: &str) -> Result<Vec<usize>> {
        let v = to_c(value);
        take_cstr(unsafe { ffi::fl_annot_set_field(self.ptr.as_ptr(), id as i32, v.as_ptr()) }).map(|s| pages_of(&s)).ok_or_else(last_error)
    }
    /// Exclui (ou devolve) uma anotação de outro programa.
    pub fn hide(&mut self, id: usize, hidden: bool) -> Result<usize> {
        let p = unsafe { ffi::fl_annot_hide(self.ptr.as_ptr(), id as i32, hidden as i32) };
        usize::try_from(p).map_err(|_| last_error())
    }
    /// A página, com as marcas dadas, como PDF de uma folha (para mostrar).
    pub fn page_pdf(&self, page: usize, marks: &[Mark]) -> Result<Vec<u8>> {
        let mut len = 0usize;
        let lines: String = marks.iter().map(|m| format!("{page}\t{}\n", m.to_line())).collect();
        let l = to_c(&lines);
        let p = unsafe { ffi::fl_annot_page_pdf(self.ptr.as_ptr(), page as i32, l.as_ptr(), &mut len) };
        if p.is_null() {
            return Err(last_error());
        }
        // SAFETY: `len` bytes alocados com malloc pelo núcleo.
        let v = unsafe { std::slice::from_raw_parts(p, len) }.to_vec();
        unsafe { ffi::fl_free(p.cast()) };
        Ok(v)
    }
    /// Grava sem conferir.
    pub fn save_raw(&self, out: &Path, marks: &[(usize, Mark)], flatten: bool) -> Result<String> {
        let c = path_c(out)?;
        let lines: String = marks.iter().map(|(p, m)| format!("{p}\t{}\n", m.to_line())).collect();
        let l = to_c(&lines);
        let mut warn = std::ptr::null_mut();
        if unsafe { ffi::fl_annot_save(self.ptr.as_ptr(), c.as_ptr(), l.as_ptr(), flatten as i32, &mut warn) } == 0 {
            return Err(last_error());
        }
        Ok(take_cstr(warn).unwrap_or_default())
    }
    /// Grava num arquivo ao lado, reabre e confere (páginas, valores dos campos
    /// e anotações) e só então põe no destino.
    pub fn save(&self, out: &Path, marks: &[(usize, Mark)], flatten: bool) -> Result<Report> {
        let mut name = out.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{}.tmp", std::process::id()));
        let tmp = out.with_file_name(name);
        let r = self.save_checked(&tmp, marks, flatten);
        let r = r.and_then(|rep| {
            // rename troca o arquivo de uma vez; no Windows falha se o destino estiver aberto em outro programa
            std::fs::rename(&tmp, out).or_else(|_| std::fs::copy(&tmp, out).map(|_| ())).map_err(|e| format!("Não foi possível gravar o arquivo: {e}"))?;
            Ok(rep)
        });
        let _ = std::fs::remove_file(&tmp);
        r
    }
    fn save_checked(&self, tmp: &Path, marks: &[(usize, Mark)], flatten: bool) -> Result<Report> {
        let missing = self.save_raw(tmp, marks, flatten)?;
        let fail = |m: String| format!("O arquivo gravado não passou na conferência ({m}). Nada foi alterado.");
        let want = self.info()?;
        // achatado sai sem senha
        let pw = if flatten { None } else { self.password.as_deref() };
        let doc = PdfDoc::open(tmp, pw).map_err(|e| fail(e.message))?;
        let orig = PdfDoc::open(&self.path, self.password.as_deref()).map_err(|e| fail(e.message))?;
        if doc.page_count() != orig.page_count() {
            return Err(fail("número de páginas diferente".into()));
        }
        drop(doc);
        let got = Session::open(tmp, pw)?.info()?;
        if flatten {
            if !got.marks.is_empty() || !got.fields.is_empty() {
                return Err(fail("restaram campos ou anotações".into()));
            }
            return Ok(Report { marks: marks.len(), fields: 0, missing });
        }
        if got.marks.len() != marks.len() {
            return Err(fail(format!("{} de {} anotações", got.marks.len(), marks.len())));
        }
        if got.fields.len() != want.fields.len() {
            return Err(fail("campos perdidos".into()));
        }
        for (a, b) in want.fields.iter().zip(&got.fields) {
            if a.name != b.name || a.value != b.value {
                return Err(fail(format!("campo \"{}\"", a.name)));
            }
        }
        Ok(Report { marks: marks.len(), fields: got.fields.len(), missing })
    }
}

/// Fonte das anotações de texto ("sans", "serif:b"…): a prévia usa a mesma.
pub fn font_path(font: &str) -> Option<PathBuf> {
    let f = to_c(font);
    take_cstr(unsafe { ffi::fl_annot_font(f.as_ptr()) }).map(PathBuf::from)
}

/// Páginas copiadas entre PDFs perdem o formulário (os campos ficam, mas nenhum
/// programa deixa preencher): refaz. `Ok(true)` = havia o que refazer.
pub fn fix_forms(path: &Path) -> Result<bool> {
    let c = path_c(path)?;
    match unsafe { ffi::fl_pdf_fix_forms(c.as_ptr()) } {
        1 => Ok(true),
        0 => Ok(false),
        _ => Err(last_error()),
    }
}
