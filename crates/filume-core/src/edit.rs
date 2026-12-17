//! Editor de texto de PDF (núcleo C++ `edit.cpp`).
//!
//! Uma [`Session`] mantém o documento aberto no qpdf. Cada parágrafo editado é
//! reescrito no próprio conteúdo da página; o resto fica como estava. Ao
//! salvar ([`Session::save_verified`]) o resultado é conferido antes de
//! substituir o destino: reabre no qpdf, o texto editado aparece na extração
//! do PDFium, e as páginas são idênticas pixel a pixel fora das áreas editadas.

use crate::{ffi, last_error, path_c, take_cstr, to_c, PdfDoc, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
}

impl Align {
    fn parse(s: &str) -> Align {
        match s {
            "center" => Align::Center,
            "right" => Align::Right,
            "justify" => Align::Justify,
            _ => Align::Left,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Align::Left => "left",
            Align::Center => "center",
            Align::Right => "right",
            Align::Justify => "justify",
        }
    }
}

/// Trecho de texto com a mesma formatação.
#[derive(Debug, Clone)]
pub struct Run {
    pub family: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub size: f32,
    /// 0xRRGGBB
    pub color: u32,
    /// Fonte do PDF de onde o trecho veio (reaproveitada se o estilo não mudar).
    pub src_font: Option<String>,
    /// Link do trecho: "a3" (link existente, índice em `PageInfo::links`),
    /// "U:https://…" (novo endereço) ou "P:2" (nova ida à página 3, base 0).
    pub link: Option<String>,
    pub text: String,
    /// Nome PostScript da fonte no PDF (sem o prefixo do subconjunto); vazio
    /// em trechos criados no editor.
    pub base_font: String,
}

// `base_font` é só informativo (exportação): não conta na comparação
impl PartialEq for Run {
    fn eq(&self, o: &Run) -> bool {
        self.same_style(o) && self.text == o.text
    }
}

impl Run {
    pub fn same_style(&self, o: &Run) -> bool {
        self.family == o.family
            && self.bold == o.bold
            && self.italic == o.italic
            && self.underline == o.underline
            && (self.size - o.size).abs() < 0.01
            && self.color == o.color
            && self.src_font == o.src_font
            && self.link == o.link
    }
}

#[derive(Debug, Clone)]
pub struct Block {
    pub id: usize,
    /// Caixa normalizada (0..1, y para baixo) na página exibida.
    pub rect: [f32; 4],
    pub editable: bool,
    /// Motivo quando não é editável ("girado", "sem-unicode", …).
    pub reason: String,
    pub align: Align,
    /// Entrelinha como múltiplo do tamanho da fonte.
    pub line_height: f32,
    /// Recuo da primeira linha (pt).
    pub indent: f32,
    /// Parágrafo já escrito pelo FiLume.
    pub ours: bool,
    pub runs: Vec<Run>,
    /// Célula de tabela que contém o parágrafo.
    pub cell: Option<CellPos>,
    /// Disposição detalhada (linhas e marcador de lista), para reconstruir o documento.
    pub layout: BlockLayout,
}

/// Linha de texto de um parágrafo (normalizado 0..1 na página exibida).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TextLine {
    pub x0: f32,
    pub x1: f32,
    /// Linha de base.
    pub base: f32,
    /// Tamanho da fonte (pt).
    pub size: f32,
    /// Termina em quebra de linha forçada.
    pub hard: bool,
    /// Caracteres (`char`) da linha no texto do parágrafo e do separador que
    /// vem depois dela (espaço ou quebra; 0 depois de hífen).
    pub chars: usize,
    pub sep: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BlockLayout {
    /// Item de lista: 0 nenhum, 1 marcador (•), 2 número/letra.
    pub list: u8,
    /// Texto do marcador ("•", "3.", "b)"); vazio se desenhado.
    pub marker: String,
    /// x do marcador e do texto (normalizados).
    pub marker_x: f32,
    pub text_x: f32,
    /// Texto girado (fora da linha horizontal).
    pub rotated: bool,
    /// Dentro de uma caixa de texto do FiLume.
    pub text_box: bool,
    pub lines: Vec<TextLine>,
}

/// Posição de um parágrafo numa tabela (índices da grade, inclusivos).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellPos {
    pub table: usize,
    pub r0: usize,
    pub r1: usize,
    pub c0: usize,
    pub c1: usize,
}

/// Tabela detectada pela grade de linhas.
#[derive(Debug, Clone, Default)]
pub struct TableInfo {
    pub id: usize,
    /// Caixa normalizada (0..1, y para baixo).
    pub rect: [f32; 4],
    pub rows: usize,
    pub cols: usize,
    /// Divisões das colunas (cols + 1 valores, 0..1 da largura).
    pub col_edges: Vec<f32>,
    /// Divisões das linhas (rows + 1 valores, 0..1 da altura, de cima para baixo).
    pub row_edges: Vec<f32>,
}

impl Block {
    pub fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }
    pub fn spec(&self) -> Spec {
        Spec { align: self.align, line_height: self.line_height, indent: self.indent, runs: self.runs.clone() }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PageInfo {
    /// Tamanho exibido em pontos.
    pub width: f32,
    pub height: f32,
    pub rotation: i32,
    /// O documento tem assinatura digital (a edição a invalida).
    pub signed: bool,
    /// Há formulários XObject (texto dentro deles não é editável nesta versão).
    pub forms: bool,
    pub error: bool,
    /// Anotações da página (links e outras).
    pub links: Vec<Annot>,
    /// Campos de formulário (AcroForm).
    pub fields: Vec<Field>,
    /// Tabelas da página.
    pub tables: Vec<TableInfo>,
}

/// Campo de formulário da página.
#[derive(Debug, Clone, Default)]
pub struct Field {
    /// Índice da anotação (em `PageInfo::links`).
    pub annot: usize,
    /// "text", "check", "radio", "choice", "button" ou "sig".
    pub kind: String,
    pub name: String,
    pub value: String,
    pub options: Vec<String>,
    /// Valor de "marcado" (caixas de seleção e botões de opção).
    pub on: String,
    pub read_only: bool,
}

/// Anotação da página.
#[derive(Debug, Clone, Default)]
pub struct Annot {
    pub id: usize,
    /// Caixa normalizada (0..1, y para baixo).
    pub rect: [f32; 4],
    pub subtype: String,
    /// "U:url", "P:página", "N:destino nomeado" ou "X".
    pub target: String,
    /// Parágrafo que contém o texto do link (-1 se nenhum).
    pub block: i32,
}

/// O que a interface manda para o motor.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub align: Align,
    pub line_height: f32,
    pub indent: f32,
    pub runs: Vec<Run>,
}

impl Spec {
    pub fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }
    /// Troca a primeira ocorrência de `find`; o texto novo herda a formatação
    /// do trecho onde a ocorrência começa.
    pub fn replace_first(&mut self, find: &str, with: &str) -> bool {
        let text = self.text();
        let Some(pos) = text.find(find) else { return false };
        let start = text[..pos].chars().count();
        let len = find.chars().count();
        self.replace_range(start, start + len, with);
        true
    }
    /// Substitui os caracteres [from, to) (índices de `char`).
    pub fn replace_range(&mut self, from: usize, to: usize, with: &str) {
        let mut out: Vec<Run> = Vec::new();
        let mut idx = 0usize;
        let mut inserted = with.is_empty();
        for r in &self.runs {
            let n = r.text.chars().count();
            let (a, b) = (idx, idx + n);
            let mut keep = String::new();
            for (k, c) in r.text.chars().enumerate() {
                let i = a + k;
                if i == from && !inserted {
                    keep.push_str(with);
                    inserted = true;
                }
                if i < from || i >= to {
                    keep.push(c);
                }
            }
            if !inserted && from == b && to == b && b > a {
                keep.push_str(with);
                inserted = true;
            }
            idx = b;
            if !keep.is_empty() {
                let mut nr = r.clone();
                nr.text = keep;
                out.push(nr);
            }
        }
        if !inserted {
            if let Some(last) = out.last_mut().or(None) {
                last.text.push_str(with);
            } else if let Some(r0) = self.runs.first() {
                let mut nr = r0.clone();
                nr.text = with.to_string();
                out.push(nr);
            }
        }
        if out.is_empty() {
            if let Some(r0) = self.runs.first() {
                let mut nr = r0.clone();
                nr.text.clear();
                out.push(nr);
            }
        }
        self.runs = out;
    }
    fn to_tsv(&self) -> String {
        let mut s = format!("A\t{}\t{}\t{}\n", self.align.name(), self.line_height, self.indent);
        for r in &self.runs {
            s += &format!(
                "R\t{}\t{}\t{}\t{}\t{}\t{:06X}\t{}\t{}\t{}\n",
                esc(&r.family),
                r.bold as u8,
                r.italic as u8,
                r.underline as u8,
                r.size,
                r.color & 0xFFFFFF,
                r.src_font.as_deref().map(esc).unwrap_or_else(|| "-".into()),
                esc(&r.text),
                r.link.as_deref().filter(|l| !l.is_empty()).map(esc).unwrap_or_else(|| "-".into())
            );
        }
        s
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CharBox {
    pub line: usize,
    pub rect: [f32; 4],
}

#[derive(Debug, Clone, Copy)]
pub struct LineBox {
    pub from: usize,
    pub to: usize,
    pub rect: [f32; 4],
}

/// Resultado de aplicar uma especificação a um parágrafo.
#[derive(Debug, Clone, Default)]
pub struct Applied {
    pub bbox: [f32; 4],
    /// Uma caixa por caractere do texto (`char`), na ordem.
    pub chars: Vec<CharBox>,
    pub lines: Vec<LineBox>,
    pub dirty: Vec<[f32; 4]>,
    pub warnings: Vec<String>,
    /// A página resultante (PDF de uma página).
    pub pdf: Vec<u8>,
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\t' => o.push_str("\\t"),
            '\n' => o.push_str("\\n"),
            '\\' => o.push_str("\\\\"),
            '\r' => {}
            c => o.push(c),
        }
    }
    o
}

fn unesc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('t') => o.push('\t'),
                Some('n') => o.push('\n'),
                Some(n) => o.push(n),
                None => {}
            }
        } else {
            o.push(c);
        }
    }
    o
}

fn rect(f: &[&str]) -> [f32; 4] {
    let g = |i: usize| f.get(i).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
    [g(0), g(1), g(2), g(3)]
}

pub fn parse_blocks(tsv: &str) -> (PageInfo, Vec<Block>) {
    let mut info = PageInfo::default();
    let mut blocks: Vec<Block> = Vec::new();
    for line in tsv.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f[0] {
            "P" if f.len() >= 6 => {
                info.width = f[1].parse().unwrap_or(0.0);
                info.height = f[2].parse().unwrap_or(0.0);
                info.rotation = f[3].parse().unwrap_or(0);
                info.signed = f[4] == "1";
                info.forms = f[5] == "1";
                info.error = f.get(6).is_some_and(|e| !e.is_empty());
            }
            "B" if f.len() >= 12 => blocks.push(Block {
                id: f[1].parse().unwrap_or(0),
                rect: rect(&f[2..6]),
                editable: f[6] == "1",
                reason: f[7].to_string(),
                align: Align::parse(f[8]),
                line_height: f[9].parse().unwrap_or(1.2),
                indent: f[10].parse().unwrap_or(0.0),
                ours: f[11] == "1",
                runs: Vec::new(),
                cell: None,
                layout: BlockLayout::default(),
            }),
            "X" if f.len() >= 7 => {
                if let Some(b) = blocks.last_mut() {
                    let n = |i: usize| f[i].parse::<f32>().unwrap_or(0.0);
                    b.layout.list = f[1].parse().unwrap_or(0);
                    b.layout.marker = unesc(f[2]);
                    b.layout.marker_x = n(3);
                    b.layout.text_x = n(4);
                    b.layout.rotated = f[5] == "1";
                    b.layout.text_box = f[6] == "1";
                }
            }
            "Y" if f.len() >= 6 => {
                if let Some(b) = blocks.last_mut() {
                    let n = |i: usize| f[i].parse::<f32>().unwrap_or(0.0);
                    let u = |i: usize| f.get(i).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                    b.layout.lines.push(TextLine { x0: n(1), x1: n(2), base: n(3), size: n(4), hard: f[5] == "1", chars: u(6), sep: u(7) });
                }
            }
            "T" if f.len() >= 6 => {
                if let Some(b) = blocks.last_mut() {
                    let n = |i: usize| f[i].parse::<usize>().unwrap_or(0);
                    b.cell = Some(CellPos { table: n(1), r0: n(2), r1: n(3), c0: n(4), c1: n(5) });
                }
            }
            "G" if f.len() >= 8 => info.tables.push(TableInfo {
                id: f[1].parse().unwrap_or(0),
                rect: rect(&f[2..6]),
                rows: f[6].parse().unwrap_or(0),
                cols: f[7].parse().unwrap_or(0),
                col_edges: f.get(8).map(|v| v.split(',').filter_map(|x| x.parse().ok()).collect()).unwrap_or_default(),
                row_edges: f.get(9).map(|v| v.split(',').filter_map(|x| x.parse().ok()).collect()).unwrap_or_default(),
            }),
            "R" if f.len() >= 9 => {
                if let Some(b) = blocks.last_mut() {
                    b.runs.push(Run {
                        family: unesc(f[1]),
                        bold: f[2] == "1",
                        italic: f[3] == "1",
                        underline: f[4] == "1",
                        size: f[5].parse().unwrap_or(12.0),
                        color: u32::from_str_radix(f[6], 16).unwrap_or(0),
                        src_font: Some(unesc(f[7])).filter(|s| !s.is_empty()),
                        text: unesc(f[8]),
                        link: f.get(9).filter(|l| **l != "-" && !l.is_empty()).map(|l| unesc(l)),
                        base_font: f.get(10).map(|v| unesc(v)).unwrap_or_default(),
                    });
                }
            }
            "F" if f.len() >= 8 => info.fields.push(Field {
                annot: f[1].parse().unwrap_or(0),
                kind: f[2].to_string(),
                name: unesc(f[3]),
                value: unesc(f[4]),
                options: if f[5].is_empty() { Vec::new() } else { unesc(f[5]).split('\u{1f}').map(String::from).collect() },
                on: unesc(f[6]),
                read_only: f[7] == "1",
            }),
            "A" if f.len() >= 9 => info.links.push(Annot {
                id: f[1].parse().unwrap_or(0),
                rect: rect(&f[2..6]),
                subtype: unesc(f[6]),
                target: unesc(f[7]),
                block: f[8].parse().unwrap_or(-1),
            }),
            _ => {}
        }
    }
    (info, blocks)
}

fn parse_applied(tsv: &str) -> Applied {
    let mut a = Applied::default();
    for line in tsv.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f[0] {
            "K" => a.bbox = rect(&f[1..]),
            "C" if f.len() >= 7 => a.chars.push(CharBox { line: f[2].parse().unwrap_or(0), rect: rect(&f[3..]) }),
            "L" if f.len() >= 8 => a.lines.push(LineBox {
                from: f[2].parse().unwrap_or(0),
                to: f[3].parse().unwrap_or(0),
                rect: rect(&f[4..]),
            }),
            "D" => a.dirty.push(rect(&f[1..])),
            "W" if f.len() >= 2 => a.warnings.push(unesc(f[1])),
            _ => {}
        }
    }
    a
}

/// Objeto gráfico da página (imagem, desenho vetorial, grupo ou forma).
#[derive(Debug, Clone, Default)]
pub struct PdfObject {
    /// Índice na página (muda depois de cada edição: use o devolvido pelas funções).
    pub id: usize,
    /// "imagem", "grupo" (XObject de formulário), "desenho" ou "forma".
    pub kind: String,
    /// Caixa envolvente normalizada (0..1, origem no canto superior esquerdo).
    pub rect: [f32; 4],
    /// Cantos da moldura visual (normalizados): sup. esq., sup. dir., inf. dir., inf. esq. antes do giro.
    pub quad: [[f32; 2]; 4],
    /// Moldura em pontos da tela: centro, tamanho, giro (graus, horário) e espelhamento.
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
    pub rot: f32,
    pub flip: bool,
    pub alpha: f32,
    /// Recorte (frações esq., baixo, dir., topo).
    pub crop: [f32; 4],
    /// "normal", "cinza", "sepia" ou "pb".
    pub mode: String,
    pub brightness: f32,
    pub contrast: f32,
    pub border: f32,
    pub border_color: Option<u32>,
    pub fill: Option<u32>,
    pub stroke: Option<u32>,
    pub line_width: f32,
    pub dashed: bool,
    /// Tipo de forma inserida ("rect", "ellipse"...).
    pub shape: Option<String>,
    pub px: (u32, u32),
    /// Já foi editado pelo FiLume.
    pub ours: bool,
    /// Quantas pinturas o desenho tem (gráficos e diagramas: várias).
    pub paints: usize,
    /// Disposição do texto guardada ("frente", "atras", "quadrado", "justo",
    /// "acima_abaixo") ou vazia se o objeto ainda não tem uma.
    pub wrap: String,
    /// Distância do texto (pt).
    pub wrap_dist: f32,
    /// Disposição que o PDF sugere (objeto sem disposição própria), ou vazia.
    pub wrap_guess: String,
    /// Motivo de restrição (ex.: sem ajustes de cor), vazio se não houver.
    pub reason: String,
}

impl PdfObject {
    pub fn is_image(&self) -> bool {
        self.kind == "imagem"
    }
    pub fn is_vector(&self) -> bool {
        self.kind == "desenho" || self.kind == "forma"
    }
    /// Cores de preenchimento/contorno editáveis (desenho simples ou forma inserida).
    pub fn recolorable(&self) -> bool {
        self.kind == "forma" || self.kind == "caixa" || (self.kind == "desenho" && self.paints <= 2)
    }
    /// Caixa de texto (o texto de dentro é editado com duplo clique).
    pub fn is_text_box(&self) -> bool {
        self.kind == "caixa"
    }
}

fn hex_color(s: &str) -> Option<u32> {
    (s.len() == 6).then(|| u32::from_str_radix(s, 16).ok()).flatten()
}

pub fn parse_objects(tsv: &str) -> Vec<PdfObject> {
    let mut v = Vec::new();
    for line in tsv.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        if f[0] != "O" || f.len() < 40 {
            continue;
        }
        let n = |i: usize| f[i].parse::<f32>().unwrap_or(0.0);
        let mut quad = [[0.0; 2]; 4];
        for (k, q) in quad.iter_mut().enumerate() {
            *q = [n(7 + 2 * k), n(8 + 2 * k)];
        }
        v.push(PdfObject {
            id: f[1].parse().unwrap_or(0),
            kind: f[2].to_string(),
            rect: rect(&f[3..]),
            quad,
            cx: n(15),
            cy: n(16),
            w: n(17),
            h: n(18),
            rot: n(19),
            flip: f[20] == "1",
            alpha: n(21),
            crop: [n(22), n(23), n(24), n(25)],
            mode: f[26].to_string(),
            brightness: n(27),
            contrast: n(28),
            border: n(29),
            border_color: hex_color(f[30]),
            fill: hex_color(f[31]),
            stroke: hex_color(f[32]),
            line_width: n(33),
            dashed: f[34] == "1",
            shape: (f[35] != "-").then(|| f[35].to_string()),
            px: (f[36].parse().unwrap_or(0), f[37].parse().unwrap_or(0)),
            ours: f[38] == "1",
            reason: if f[39] == "-" { String::new() } else { f[39].to_string() },
            paints: f.get(40).and_then(|x| x.parse().ok()).unwrap_or(1),
            wrap: f.get(41).filter(|x| **x != "-").map(|x| x.to_string()).unwrap_or_default(),
            wrap_dist: f.get(42).and_then(|x| x.parse().ok()).unwrap_or(9.0),
            wrap_guess: f.get(43).filter(|x| **x != "-").map(|x| x.to_string()).unwrap_or_default(),
        });
    }
    v
}

/// Alterações de um objeto (cada campo `Some` vira uma instrução).
#[derive(Debug, Clone, Default)]
pub struct ObjEdit {
    /// (cx, cy, largura, altura, giro, espelhado) em pontos da tela.
    pub frame: Option<(f32, f32, f32, f32, f32, bool)>,
    pub crop: Option<[f32; 4]>,
    pub alpha: Option<f32>,
    pub mode: Option<String>,
    /// (brilho, contraste), de -1 a 1.
    pub levels: Option<(f32, f32)>,
    /// (largura, cor) — largura 0 remove.
    pub border: Option<(f32, u32)>,
    /// Some(None) = sem preenchimento.
    pub fill: Option<Option<u32>>,
    pub stroke: Option<Option<u32>>,
    pub line_width: Option<f32>,
    pub dashed: Option<bool>,
    /// "frente" ou "tras".
    pub z: Option<String>,
    pub delete: bool,
    /// Disposição do texto e distância (pt).
    pub wrap: Option<(String, f32)>,
    pub replace_image: Option<PathBuf>,
    pub reset: bool,
}

fn esc_field(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n")
}

impl ObjEdit {
    pub fn to_spec(&self) -> String {
        let mut o = String::new();
        if self.reset {
            o += "0\n";
        }
        if let Some((cx, cy, w, h, r, fl)) = self.frame {
            o += &format!("F\t{cx}\t{cy}\t{w}\t{h}\t{r}\t{}\n", fl as u8);
        }
        if let Some(c) = self.crop {
            o += &format!("C\t{}\t{}\t{}\t{}\n", c[0], c[1], c[2], c[3]);
        }
        if let Some(a) = self.alpha {
            o += &format!("A\t{a}\n");
        }
        if let Some(m) = &self.mode {
            o += &format!("M\t{m}\n");
        }
        if let Some((b, c)) = self.levels {
            o += &format!("L\t{b}\t{c}\n");
        }
        if let Some((w, c)) = self.border {
            o += &format!("B\t{w}\t{c:06X}\n");
        }
        let col = |c: &Option<u32>| c.map_or("-".to_string(), |c| format!("{c:06X}"));
        if let Some(c) = &self.fill {
            o += &format!("P\t{}\n", col(c));
        }
        if let Some(c) = &self.stroke {
            o += &format!("S\t{}\n", col(c));
        }
        if let Some(w) = self.line_width {
            o += &format!("W\t{w}\n");
        }
        if let Some(d) = self.dashed {
            o += &format!("D\t{}\n", d as u8);
        }
        if let Some(p) = &self.replace_image {
            o += &format!("I\t{}\n", esc_field(&p.to_string_lossy()));
        }
        if let Some(z) = &self.z {
            o += &format!("Z\t{z}\n");
        }
        if let Some((w, d)) = &self.wrap {
            o += &format!("R\t{w}\t{d}\n");
        }
        if self.delete {
            o += "X\n";
        }
        o
    }
}

/// O que inserir numa página.
#[derive(Debug, Clone)]
pub enum Insert {
    /// Imagem de arquivo; centro (pontos da tela, 0 = centro da página) e largura/altura (0 = automático).
    Image { path: PathBuf, cx: f32, cy: f32, w: f32, h: f32 },
    /// Forma: "rect", "rrect", "ellipse", "triangle", "line", "arrow".
    Shape { kind: String, cx: f32, cy: f32, w: f32, h: f32 },
    /// Caixa de texto (parágrafo editável); devolve o índice do parágrafo.
    Text { cx: f32, cy: f32, w: f32 },
}

fn grow(r: [f32; 4], m: f32) -> [f32; 4] {
    [r[0] - m, r[1] - m, r[2] + m, r[3] + m]
}

/// Famílias de fontes instaladas que podem ser embutidas.
pub fn font_families() -> Vec<String> {
    take_cstr(unsafe { ffi::fl_edit_font_families() })
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

/// Estado da verificação ao salvar (volta junto com desfazer/refazer).
#[derive(Clone, Default)]
struct VState {
    dirty: BTreeMap<usize, Vec<[f32; 4]>>,
    written: BTreeMap<usize, BTreeSet<String>>,
    fields_set: BTreeMap<usize, BTreeMap<String, String>>,
    added: BTreeSet<usize>,
}

/// Sessão de edição de um PDF.
pub struct Session {
    ptr: NonNull<ffi::FlEdit>,
    path: PathBuf,
    password: Option<String>,
    /// Áreas alteradas por página (normalizadas), para a verificação.
    dirty: BTreeMap<usize, Vec<[f32; 4]>>,
    /// Textos gravados (normalizados) por página e pilhas de páginas das edições.
    written: BTreeMap<usize, BTreeSet<String>>,
    done: Vec<(usize, VState)>,
    undone: Vec<(usize, VState)>,
    /// Campos preenchidos por página: nome -> valor (conferidos ao salvar).
    fields_set: BTreeMap<usize, BTreeMap<String, String>>,
    /// Páginas criadas pelo fluxo (índices atuais; não existem no original).
    added: BTreeSet<usize>,
    /// Última operação: outras páginas que mudaram e se o número de páginas mudou.
    flow_pages: Vec<usize>,
    flow_count_changed: bool,
}

// SAFETY: a sessão só é usada por um dono de cada vez (&mut self nas mutações);
// o qpdf não guarda estado global.
unsafe impl Send for Session {}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { ffi::fl_edit_close(self.ptr.as_ptr()) }
    }
}

/// Relatório da verificação feita ao salvar.
#[derive(Debug, Clone, Default)]
pub struct SaveReport {
    pub pages_checked: usize,
    pub texts_checked: usize,
    pub pixels_compared: u64,
    /// O original não pôde ser lido pelo PDFium: só texto e estrutura foram conferidos.
    pub pixels_skipped: bool,
}

impl Session {
    pub fn open(path: &Path, password: Option<&str>) -> Result<Session> {
        let c = path_c(path)?;
        let pw = password.map(to_c);
        let p = unsafe { ffi::fl_edit_open(c.as_ptr(), pw.as_ref().map_or(std::ptr::null(), |p| p.as_ptr())) };
        let ptr = NonNull::new(p).ok_or_else(last_error)?;
        Ok(Session { ptr, path: path.to_path_buf(), password: password.map(String::from), dirty: BTreeMap::new(), written: BTreeMap::new(), done: Vec::new(), undone: Vec::new(), fields_set: BTreeMap::new(), added: BTreeSet::new(), flow_pages: Vec::new(), flow_count_changed: false })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn page_count(&self) -> usize {
        unsafe { ffi::fl_edit_page_count(self.ptr.as_ptr()) }.max(0) as usize
    }
    pub fn blocks(&self, page: usize) -> Result<(PageInfo, Vec<Block>)> {
        let s = take_cstr(unsafe { ffi::fl_edit_blocks(self.ptr.as_ptr(), page as i32) }).ok_or_else(last_error)?;
        Ok(parse_blocks(&s))
    }
    /// Aplica `spec` ao parágrafo. `commit = false` só simula (a página
    /// devolvida em `pdf` mostra o resultado, mas o documento não muda).
    pub fn apply(&mut self, page: usize, block: usize, spec: &Spec, commit: bool) -> Result<Applied> {
        let c = to_c(&spec.to_tsv());
        let mut pdf: *mut u8 = std::ptr::null_mut();
        let mut len = 0usize;
        let r = unsafe { ffi::fl_edit_apply(self.ptr.as_ptr(), page as i32, block as i32, c.as_ptr(), commit as i32, &mut pdf, &mut len) };
        let bytes = take_bytes(pdf, len);
        let tsv = take_cstr(r).ok_or_else(last_error)?;
        let mut a = parse_applied(&tsv);
        a.pdf = bytes;
        if commit {
            let st = self.vstate();
            self.take_flow_events();
            self.dirty.entry(page).or_default().extend(a.dirty.iter().copied());
            self.written.entry(page).or_default().insert(norm_text(&spec.text()));
            self.push_done(page, st);
        }
        Ok(a)
    }
    /// Preenche um campo de formulário (caixa de seleção: "1" marca, "0" desmarca).
    pub fn set_field(&mut self, page: usize, annot: usize, value: &str) -> Result<()> {
        let st = self.vstate();
        // áreas que mudam: todos os widgets do mesmo campo na página
        let (info, _) = self.blocks(page)?;
        let name = info.fields.iter().find(|f| f.annot == annot).map(|f| f.name.clone());
        let rects: Vec<[f32; 4]> = info
            .fields
            .iter()
            .filter(|f| f.annot == annot || (name.is_some() && Some(&f.name) == name.as_ref()))
            .filter_map(|f| info.links.get(f.annot).map(|a| a.rect))
            .collect();
        let c = to_c(value);
        if unsafe { ffi::fl_edit_set_field(self.ptr.as_ptr(), page as i32, annot as i32, c.as_ptr()) } == 0 {
            return Err(last_error());
        }
        self.dirty.entry(page).or_default().extend(rects);
        if let Some(n) = name {
            self.fields_set.entry(page).or_default().insert(n, value.to_string());
        }
        self.push_done(page, st);
        Ok(())
    }
    /// Objetos gráficos da página.
    pub fn objects(&self, page: usize) -> Result<Vec<PdfObject>> {
        let s = take_cstr(unsafe { ffi::fl_edit_objects(self.ptr.as_ptr(), page as i32) }).ok_or_else(last_error)?;
        Ok(parse_objects(&s))
    }
    /// Margem (fração da página) em volta das áreas alteradas: bordas e antisserrilhado.
    fn obj_margin(&self, page: usize, o: Option<&PdfObject>) -> f32 {
        let bw = o.map_or(0.0, |o| o.border.max(o.line_width));
        let (pw, _) = self.page_size(page);
        (bw + 2.0) / pw.max(1.0)
    }
    fn page_size(&self, page: usize) -> (f32, f32) {
        self.blocks(page).map(|(i, _)| (i.width.max(1.0), i.height.max(1.0))).unwrap_or((612.0, 792.0))
    }
    fn mark_objects(&mut self, page: usize, before: &[PdfObject], after: &[PdfObject], st: VState) {
        // tudo o que mudou entre as duas listas (posição, aparência ou existência)
        let key = |o: &PdfObject| format!("{:?}{:?}{:?}", (o.rect, o.quad, o.alpha, &o.mode, o.brightness, o.contrast), (o.border, o.border_color, o.fill, o.stroke, o.line_width, o.dashed), o.crop);
        let ka: BTreeSet<String> = after.iter().map(key).collect();
        let kb: BTreeSet<String> = before.iter().map(key).collect();
        let mut rects = Vec::new();
        for o in before.iter().filter(|o| !ka.contains(&key(o))).chain(after.iter().filter(|o| !kb.contains(&key(o)))) {
            rects.push(grow(o.rect, self.obj_margin(page, Some(o))));
        }
        self.dirty.entry(page).or_default().extend(rects);
        self.push_done(page, st);
    }
    /// Altera um objeto; devolve o novo índice (None se foi excluído).
    pub fn edit_object(&mut self, page: usize, id: usize, edit: &ObjEdit) -> Result<Option<usize>> {
        let st = self.vstate();
        let before = self.objects(page)?;
        let c = to_c(&edit.to_spec());
        let r = unsafe { ffi::fl_edit_object(self.ptr.as_ptr(), page as i32, id as i32, c.as_ptr()) };
        if r == -2 {
            return Err(last_error());
        }
        // parágrafos refeitos por dentro (caixa de texto, disposição do texto)
        if let Some(d) = take_cstr(unsafe { ffi::fl_edit_take_dirty(self.ptr.as_ptr(), page as i32) }) {
            for l in d.lines() {
                let f: Vec<&str> = l.split('\t').collect();
                if f.len() >= 5 && f[0] == "D" {
                    self.dirty.entry(page).or_default().push(rect(&f[1..]));
                }
            }
        }
        let after = self.objects(page)?;
        // a ordem (frente/trás) também muda pixels onde há sobreposição
        if edit.z.is_some() {
            if let Some(o) = before.get(id) {
                let m = self.obj_margin(page, Some(o));
                self.dirty.entry(page).or_default().push(grow(o.rect, m));
            }
        }
        self.mark_objects(page, &before, &after, st);
        Ok((r >= 0).then_some(r as usize))
    }
    /// Insere imagem, forma ou caixa de texto; devolve o índice do objeto (ou do parágrafo, para texto).
    pub fn insert(&mut self, page: usize, what: &Insert) -> Result<usize> {
        let st = self.vstate();
        let before = self.objects(page)?;
        let spec = match what {
            Insert::Image { path, cx, cy, w, h } => format!("image\t{}\t{cx}\t{cy}\t{w}\t{h}", esc_field(&path.to_string_lossy())),
            Insert::Shape { kind, cx, cy, w, h } => format!("shape\t{kind}\t{cx}\t{cy}\t{w}\t{h}"),
            Insert::Text { cx, cy, w } => format!("text\t{cx}\t{cy}\t{w}"),
        };
        let c = to_c(&spec);
        let r = unsafe { ffi::fl_edit_insert(self.ptr.as_ptr(), page as i32, c.as_ptr()) };
        if r < 0 {
            return Err(last_error());
        }
        if let Insert::Text { .. } = what {
            let (_, blocks) = self.blocks(page)?;
            if let Some(b) = blocks.get(r as usize) {
                let (pw, _) = self.page_size(page);
                self.dirty.entry(page).or_default().push(grow(b.rect, 4.0 / pw));
                self.written.entry(page).or_default().insert(norm_text(&b.text()));
            }
            self.push_done(page, st);
        } else {
            let after = self.objects(page)?;
            self.mark_objects(page, &before, &after, st);
        }
        Ok(r as usize)
    }
    /// Copia um objeto (para a mesma ou outra página), deslocado (dx, dy) em pontos da tela.
    pub fn copy_object(&mut self, page: usize, id: usize, dest: usize, dx: f32, dy: f32) -> Result<usize> {
        let st = self.vstate();
        let before = self.objects(dest)?;
        let r = unsafe { ffi::fl_edit_object_copy(self.ptr.as_ptr(), page as i32, id as i32, dest as i32, dx as f64, dy as f64) };
        if r < 0 {
            return Err(last_error());
        }
        let after = self.objects(dest)?;
        self.mark_objects(dest, &before, &after, st);
        Ok(r as usize)
    }
    /// Desfaz a última edição; devolve a página alterada.
    pub fn undo(&mut self) -> Option<usize> {
        let now = self.vstate();
        let p = unsafe { ffi::fl_edit_undo(self.ptr.as_ptr()) };
        self.take_flow_events();
        if p >= 0 {
            // a verificação volta ao estado de antes da edição
            if let Some((x, st)) = self.done.pop() {
                self.set_vstate(st);
                self.undone.push((x, now));
            }
        }
        (p >= 0).then_some(p as usize)
    }
    pub fn redo(&mut self) -> Option<usize> {
        let now = self.vstate();
        let p = unsafe { ffi::fl_edit_redo(self.ptr.as_ptr()) };
        self.take_flow_events();
        if p >= 0 {
            if let Some((x, st)) = self.undone.pop() {
                self.set_vstate(st);
                self.done.push((x, now));
            }
        }
        (p >= 0).then_some(p as usize)
    }
    fn vstate(&self) -> VState {
        VState { dirty: self.dirty.clone(), written: self.written.clone(), fields_set: self.fields_set.clone(), added: self.added.clone() }
    }
    fn set_vstate(&mut self, st: VState) {
        self.dirty = st.dirty;
        self.written = st.written;
        self.fields_set = st.fields_set;
        self.added = st.added;
    }
    fn push_done(&mut self, page: usize, before: VState) {
        self.done.push((page, before));
        self.undone.clear();
    }
    /// Liga/desliga o fluxo entre páginas (texto que passa do fim vai para a seguinte).
    pub fn set_flow(&mut self, on: bool) {
        unsafe { ffi::fl_edit_set_flow(self.ptr.as_ptr(), on as i32) };
    }
    /// O documento tem estrutura de documento (corpo de uma coluna, sem formulário)?
    pub fn flow_available(&self) -> bool {
        unsafe { ffi::fl_edit_flow_available(self.ptr.as_ptr()) == 1 }
    }
    /// Depois de aplicar/desfazer/refazer: outras páginas que mudaram (para
    /// redesenhar) e se o número de páginas mudou.
    pub fn flow_changes(&self) -> (&[usize], bool) {
        (&self.flow_pages, self.flow_count_changed)
    }
    /// Páginas criadas pelo fluxo (sem página correspondente no original).
    pub fn added_pages(&self) -> &BTreeSet<usize> {
        &self.added
    }
    fn shift_keys<T>(m: &mut BTreeMap<usize, T>, from: usize, up: bool) {
        let keys: Vec<usize> = m.keys().copied().filter(|&k| k >= from).collect();
        let mut moved = Vec::new();
        for k in keys {
            if let Some(v) = m.remove(&k) {
                moved.push((k, v));
            }
        }
        for (k, v) in moved {
            if up {
                m.insert(k + 1, v);
            } else if k > from {
                m.insert(k - 1, v);
            }
        }
    }
    fn take_flow_events(&mut self) {
        self.flow_pages.clear();
        self.flow_count_changed = false;
        let Some(ev) = take_cstr(unsafe { ffi::fl_edit_take_flow(self.ptr.as_ptr()) }) else { return };
        for l in ev.lines() {
            let f: Vec<&str> = l.split('\t').collect();
            let Some(p) = f.get(1).and_then(|x| x.parse::<usize>().ok()) else { continue };
            match f[0] {
                "N" => {
                    Self::shift_keys(&mut self.dirty, p, true);
                    Self::shift_keys(&mut self.written, p, true);
                    Self::shift_keys(&mut self.fields_set, p, true);
                    self.added = self.added.iter().map(|&k| if k >= p { k + 1 } else { k }).collect();
                    self.added.insert(p);
                    for x in self.flow_pages.iter_mut() {
                        if *x >= p {
                            *x += 1;
                        }
                    }
                    self.flow_pages.push(p);
                    self.flow_count_changed = true;
                }
                "X" => {
                    Self::shift_keys(&mut self.dirty, p, false);
                    Self::shift_keys(&mut self.written, p, false);
                    Self::shift_keys(&mut self.fields_set, p, false);
                    self.added = self.added.iter().filter(|&&k| k != p).map(|&k| if k > p { k - 1 } else { k }).collect();
                    self.flow_pages.retain(|&x| x != p);
                    for x in self.flow_pages.iter_mut() {
                        if *x > p {
                            *x -= 1;
                        }
                    }
                    self.flow_count_changed = true;
                }
                "P" => {
                    if let Some(d) = take_cstr(unsafe { ffi::fl_edit_take_dirty(self.ptr.as_ptr(), p as i32) }) {
                        for l in d.lines() {
                            let g: Vec<&str> = l.split('\t').collect();
                            if g.len() >= 5 && g[0] == "D" {
                                self.dirty.entry(p).or_default().push(rect(&g[1..]));
                            }
                        }
                    }
                    // texto que passou de página: conferido no motor (texto do corpo igual)
                    if let Ok((_, bl)) = self.blocks(p) {
                        let w = self.written.entry(p).or_default();
                        for b in bl.iter().filter(|b| b.ours) {
                            w.insert(norm_text(&b.text()));
                        }
                    }
                    if !self.flow_pages.contains(&p) {
                        self.flow_pages.push(p);
                    }
                }
                _ => {}
            }
        }
    }
    /// (passos para desfazer, passos para refazer)
    pub fn history(&self) -> (usize, usize) {
        let mut r = 0i32;
        let u = unsafe { ffi::fl_edit_history(self.ptr.as_ptr(), &mut r) };
        (u.max(0) as usize, r.max(0) as usize)
    }
    pub fn modified(&self) -> bool {
        self.history().0 > 0
    }
    /// Página atual como PDF de uma página (para mostrar).
    pub fn page_pdf(&self, page: usize) -> Result<Vec<u8>> {
        let mut len = 0usize;
        let p = unsafe { ffi::fl_edit_page_pdf(self.ptr.as_ptr(), page as i32, &mut len) };
        if p.is_null() {
            return Err(last_error());
        }
        Ok(take_bytes(p, len))
    }
    /// Grava sem verificar.
    pub fn save_raw(&self, out: &Path) -> Result<()> {
        let c = path_c(out)?;
        if unsafe { ffi::fl_edit_save(self.ptr.as_ptr(), c.as_ptr()) } == 0 {
            return Err(last_error());
        }
        Ok(())
    }

    /// Grava num arquivo temporário, confere e só então substitui `out`.
    pub fn save_verified(&self, out: &Path, progress: &mut dyn FnMut(f32)) -> Result<SaveReport> {
        let dir = out.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        let tmp = dir.join(format!(".filume-editado-{}.pdf", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let result = (|| -> Result<SaveReport> {
            self.save_raw(&tmp)?;
            progress(0.2);
            let rep = verify(&self.path, self.password.as_deref(), &tmp, self, progress)?;
            Ok(rep)
        })();
        match result {
            Ok(rep) => {
                if out.exists() {
                    std::fs::remove_file(out).map_err(|e| format!("Não foi possível substituir {}: {e}", out.display()))?;
                }
                std::fs::rename(&tmp, out).or_else(|_| std::fs::copy(&tmp, out).map(|_| ()).and_then(|_| std::fs::remove_file(&tmp)))
                    .map_err(|e| format!("Não foi possível gravar {}: {e}", out.display()))?;
                Ok(rep)
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }
}

fn take_bytes(p: *mut u8, len: usize) -> Vec<u8> {
    if p.is_null() {
        return Vec::new();
    }
    // SAFETY: buffer de `len` bytes alocado com malloc pela C++.
    let v = unsafe { std::slice::from_raw_parts(p, len) }.to_vec();
    unsafe { ffi::fl_free(p.cast()) };
    v
}

/// Radicais CJK -> ideograma comum (como o motor C++ faz na extração).
const RADICALS: &[(u32, u32)] = &[(0x2E8C, 0x5C0F), (0x2E8D, 0x5C0F), (0x2E95, 0x5F50), (0x2EA7, 0x725B), (0x2EAA, 0x758B), (0x2EAE, 0x7AF9), (0x2EB3, 0x7F51), (0x2EB7, 0x7F8A), (0x2EB9, 0x8001), (0x2EBB, 0x957F), (0x2EBC, 0x8089), (0x2EBE, 0x8279), (0x2EC4, 0x897F), (0x2EC5, 0x89C1), (0x2EC6, 0x89D2), (0x2EC8, 0x8BA0), (0x2EC9, 0x8D1D), (0x2ECB, 0x8F66), (0x2ECF, 0x9091), (0x2ED2, 0x957F), (0x2ED3, 0x957F), (0x2ED4, 0x95E8), (0x2ED6, 0x961D), (0x2ED8, 0x9752), (0x2EDA, 0x9875), (0x2EDB, 0x98CE), (0x2EDC, 0x98DE), (0x2EDD, 0x98DF), (0x2EDF, 0x98E0), (0x2EE0, 0x9963), (0x2EE2, 0x9A6C), (0x2EE3, 0x9AA8), (0x2EE4, 0x9B3C), (0x2EE5, 0x9C7C), (0x2EE6, 0x9E1F), (0x2EE7, 0x5364), (0x2EE8, 0x9EA6), (0x2EE9, 0x9EC4), (0x2EEA, 0x9EFE), (0x2EEB, 0x6589), (0x2EEC, 0x9F50), (0x2EED, 0x6B6F), (0x2EEE, 0x9F7F), (0x2EEF, 0x7ADC), (0x2EF0, 0x9F99), (0x2EF1, 0x9F9C), (0x2EF2, 0x4E80), (0x2EF3, 0x9F9F), (0x2F00, 0x4E00), (0x2F01, 0x4E28), (0x2F02, 0x4E36), (0x2F03, 0x4E3F), (0x2F04, 0x4E59), (0x2F05, 0x4E85), (0x2F06, 0x4E8C), (0x2F07, 0x4EA0), (0x2F08, 0x4EBA), (0x2F09, 0x513F), (0x2F0A, 0x5165), (0x2F0B, 0x516B), (0x2F0C, 0x5182), (0x2F0D, 0x5196), (0x2F0E, 0x51AB), (0x2F0F, 0x51E0), (0x2F10, 0x51F5), (0x2F11, 0x5200), (0x2F12, 0x529B), (0x2F13, 0x52F9), (0x2F14, 0x5315), (0x2F15, 0x531A), (0x2F16, 0x5338), (0x2F17, 0x5341), (0x2F18, 0x535C), (0x2F19, 0x5369), (0x2F1A, 0x5382), (0x2F1B, 0x53B6), (0x2F1C, 0x53C8), (0x2F1D, 0x53E3), (0x2F1E, 0x56D7), (0x2F1F, 0x571F), (0x2F20, 0x58EB), (0x2F21, 0x5902), (0x2F22, 0x590A), (0x2F23, 0x5915), (0x2F24, 0x5927), (0x2F25, 0x5973), (0x2F26, 0x5B50), (0x2F27, 0x5B80), (0x2F28, 0x5BF8), (0x2F29, 0x5C0F), (0x2F2A, 0x5C22), (0x2F2B, 0x5C38), (0x2F2C, 0x5C6E), (0x2F2D, 0x5C71), (0x2F2E, 0x5DDB), (0x2F2F, 0x5DE5), (0x2F30, 0x5DF1), (0x2F31, 0x5DFE), (0x2F32, 0x5E72), (0x2F33, 0x5E7A), (0x2F34, 0x5E7F), (0x2F35, 0x5EF4), (0x2F36, 0x5EFE), (0x2F37, 0x5F0B), (0x2F38, 0x5F13), (0x2F39, 0x5F50), (0x2F3A, 0x5F61), (0x2F3B, 0x5F73), (0x2F3C, 0x5FC3), (0x2F3D, 0x6208), (0x2F3E, 0x6236), (0x2F3F, 0x624B), (0x2F40, 0x652F), (0x2F41, 0x6534), (0x2F42, 0x6587), (0x2F43, 0x6597), (0x2F44, 0x65A4), (0x2F45, 0x65B9), (0x2F46, 0x65E0), (0x2F47, 0x65E5), (0x2F48, 0x66F0), (0x2F49, 0x6708), (0x2F4A, 0x6728), (0x2F4B, 0x6B20), (0x2F4C, 0x6B62), (0x2F4D, 0x6B79), (0x2F4E, 0x6BB3), (0x2F4F, 0x6BCB), (0x2F50, 0x6BD4), (0x2F51, 0x6BDB), (0x2F52, 0x6C0F), (0x2F53, 0x6C14), (0x2F54, 0x6C34), (0x2F55, 0x706B), (0x2F56, 0x722A), (0x2F57, 0x7236), (0x2F58, 0x723B), (0x2F59, 0x723F), (0x2F5A, 0x7247), (0x2F5B, 0x7259), (0x2F5C, 0x725B), (0x2F5D, 0x72AC), (0x2F5E, 0x7384), (0x2F5F, 0x7389), (0x2F60, 0x74DC), (0x2F61, 0x74E6), (0x2F62, 0x7518), (0x2F63, 0x751F), (0x2F64, 0x7528), (0x2F65, 0x7530), (0x2F66, 0x758B), (0x2F67, 0x7592), (0x2F68, 0x7676), (0x2F69, 0x767D), (0x2F6A, 0x76AE), (0x2F6B, 0x76BF), (0x2F6C, 0x76EE), (0x2F6D, 0x77DB), (0x2F6E, 0x77E2), (0x2F6F, 0x77F3), (0x2F70, 0x793A), (0x2F71, 0x79B8), (0x2F72, 0x79BE), (0x2F73, 0x7A74), (0x2F74, 0x7ACB), (0x2F75, 0x7AF9), (0x2F76, 0x7C73), (0x2F77, 0x7CF8), (0x2F78, 0x7F36), (0x2F79, 0x7F51), (0x2F7A, 0x7F8A), (0x2F7B, 0x7FBD), (0x2F7C, 0x8001), (0x2F7D, 0x800C), (0x2F7E, 0x8012), (0x2F7F, 0x8033), (0x2F80, 0x807F), (0x2F81, 0x8089), (0x2F82, 0x81E3), (0x2F83, 0x81EA), (0x2F84, 0x81F3), (0x2F85, 0x81FC), (0x2F86, 0x820C), (0x2F87, 0x821B), (0x2F88, 0x821F), (0x2F89, 0x826E), (0x2F8A, 0x8272), (0x2F8B, 0x8278), (0x2F8C, 0x864D), (0x2F8D, 0x866B), (0x2F8E, 0x8840), (0x2F8F, 0x884C), (0x2F90, 0x8863), (0x2F91, 0x897E), (0x2F92, 0x898B), (0x2F93, 0x89D2), (0x2F94, 0x8A00), (0x2F95, 0x8C37), (0x2F96, 0x8C46), (0x2F97, 0x8C55), (0x2F98, 0x8C78), (0x2F99, 0x8C9D), (0x2F9A, 0x8D64), (0x2F9B, 0x8D70), (0x2F9C, 0x8DB3), (0x2F9D, 0x8EAB), (0x2F9E, 0x8ECA), (0x2F9F, 0x8F9B), (0x2FA0, 0x8FB0), (0x2FA1, 0x8FB5), (0x2FA2, 0x9091), (0x2FA3, 0x9149), (0x2FA4, 0x91C6), (0x2FA5, 0x91CC), (0x2FA6, 0x91D1), (0x2FA7, 0x9577), (0x2FA8, 0x9580), (0x2FA9, 0x961C), (0x2FAA, 0x96B6), (0x2FAB, 0x96B9), (0x2FAC, 0x96E8), (0x2FAD, 0x9751), (0x2FAE, 0x975E), (0x2FAF, 0x9762), (0x2FB0, 0x9769), (0x2FB1, 0x97CB), (0x2FB2, 0x97ED), (0x2FB3, 0x97F3), (0x2FB4, 0x9801), (0x2FB5, 0x98A8), (0x2FB6, 0x98DB), (0x2FB7, 0x98DF), (0x2FB8, 0x9996), (0x2FB9, 0x9999), (0x2FBA, 0x99AC), (0x2FBB, 0x9AA8), (0x2FBC, 0x9AD8), (0x2FBD, 0x9ADF), (0x2FBE, 0x9B25), (0x2FBF, 0x9B2F), (0x2FC0, 0x9B32), (0x2FC1, 0x9B3C), (0x2FC2, 0x9B5A), (0x2FC3, 0x9CE5), (0x2FC4, 0x9E75), (0x2FC5, 0x9E7F), (0x2FC6, 0x9EA5), (0x2FC7, 0x9EBB), (0x2FC8, 0x9EC3), (0x2FC9, 0x9ECD), (0x2FCA, 0x9ED1), (0x2FCB, 0x9EF9), (0x2FCC, 0x9EFD), (0x2FCD, 0x9F0E), (0x2FCE, 0x9F13), (0x2FCF, 0x9F20), (0x2FD0, 0x9F3B), (0x2FD1, 0x9F4A), (0x2FD2, 0x9F52), (0x2FD3, 0x9F8D), (0x2FD4, 0x9F9C), (0x2FD5, 0x9FA0)];

fn unradical(c: char) -> char {
    let u = c as u32;
    if !(0x2E80..=0x2FDF).contains(&u) {
        return c;
    }
    RADICALS.binary_search_by_key(&u, |p| p.0).ok().and_then(|i| char::from_u32(RADICALS[i].1)).unwrap_or(c)
}

fn norm_text(s: &str) -> String {
    s.chars()
        .map(unradical)
        .filter(|c| !c.is_whitespace() && !c.is_control() && *c != '\u{AD}' && *c != '-' && *c != '\u{2010}')
        .flat_map(|c| match c {
            'ﬁ' => vec!['f', 'i'],
            'ﬂ' => vec!['f', 'l'],
            c => vec![c],
        })
        .collect()
}

/// Conferência independente do arquivo salvo.
fn verify(orig: &Path, password: Option<&str>, saved: &Path, sess: &Session, progress: &mut dyn FnMut(f32)) -> Result<SaveReport> {
    let mut rep = SaveReport::default();
    // 1) estrutura: o qpdf reabre e o número de páginas é o mesmo
    let re = Session::open(saved, password).map_err(|e| format!("Verificação: o arquivo salvo não reabre ({e})."))?;
    if re.page_count() != sess.page_count() {
        return Err("Verificação: o número de páginas mudou.".into());
    }
    let b = PdfDoc::open(saved, password).map_err(|e| format!("Verificação: o PDFium não abre o arquivo salvo ({}).", e.message))?;
    if b.page_count() != sess.page_count() {
        return Err("Verificação: o número de páginas mudou.".into());
    }
    // original danificado (o PDFium não o lê como o qpdf): sem comparação de pixels
    let a = PdfDoc::open(orig, password).ok().filter(|a| a.page_count() + sess.added.len() == b.page_count());
    // página atual -> página do original (as criadas pelo fluxo não têm)
    let orig_of = |p: usize| -> Option<usize> { (!sess.added.contains(&p)).then(|| p - sess.added.range(..p).count()) };
    rep.pixels_skipped = a.is_none();
    let edited: BTreeSet<usize> = sess.dirty.keys().copied().collect();
    let mut pages: Vec<usize> = edited.iter().copied().collect();
    // algumas páginas não editadas também
    let n = b.page_count();
    for p in [0, n / 2, n.saturating_sub(1)] {
        if p < n && !pages.contains(&p) {
            pages.push(p);
        }
    }
    let total = pages.len().max(1) as f32;
    let orig_sess = Session::open(orig, password).ok();
    for (k, &p) in pages.iter().enumerate() {
        // 2) texto: cada parágrafo escrito pelo FiLume aparece na extração do PDFium
        if edited.contains(&p) {
            let (rinfo, blocks) = re.blocks(p)?;
            // campos preenchidos: o valor gravado é o pedido
            if let Some(set) = sess.fields_set.get(&p) {
                for (name, val) in set {
                    let Some(f) = rinfo.fields.iter().find(|f| &f.name == name) else {
                        return Err(format!("Verificação: o campo \"{name}\" sumiu do arquivo salvo."));
                    };
                    let ok = if f.kind == "check" || f.kind == "radio" {
                        let off = val.is_empty() || val == "0" || val == "Off" || val == "false";
                        if off { f.value == "Off" || f.value.is_empty() } else { f.value != "Off" && !f.value.is_empty() }
                    } else {
                        &f.value == val
                    };
                    if !ok {
                        return Err(format!("Verificação: o campo \"{name}\" não ficou com o valor digitado."));
                    }
                }
            }
            let extracted: String = b.page_text(p)?.iter().map(|c| c.ch).collect();
            // palavras (a ordem de leitura do extrator varia em páginas giradas/colunas)
            let mut ext_words: BTreeMap<String, usize> = BTreeMap::new();
            for w in extracted.split_whitespace() {
                *ext_words.entry(norm_text(w)).or_default() += 1;
            }
            let ext_flat = norm_text(&extracted);
            let ours: Vec<&Block> = blocks.iter().filter(|b| b.ours).collect();
            if sess.written.contains_key(&p) && ours.is_empty() {
                return Err(format!("Verificação: o texto editado na página {} não foi encontrado no arquivo salvo.", p + 1));
            }
            let written = sess.written.get(&p);
            // parágrafos do FiLume que já estavam no arquivo original
            let before: BTreeSet<String> = orig_sess
                .as_ref()
                .and_then(|o| orig_of(p).and_then(|q| o.blocks(q).ok()))
                .map(|(_, bl)| bl.iter().filter(|b| b.ours).map(|b| norm_text(&b.text())).collect())
                .unwrap_or_default();
            for blk in ours {
                let want = norm_text(&blk.text());
                if want.is_empty() {
                    continue;
                }
                // parágrafos empurrados para baixo mantêm o texto original
                let known = written.is_some_and(|w| w.contains(&want)) || before.contains(&want) || blk.runs.iter().all(|r| r.src_font.as_deref().is_some_and(|f| !f.starts_with("FlEd")));
                if !known {
                    return Err(format!("Verificação: um parágrafo da página {} não corresponde ao texto digitado.", p + 1));
                }
                let mut need: BTreeMap<String, usize> = BTreeMap::new();
                for w in blk.text().split_whitespace() {
                    let n = norm_text(w);
                    if !n.is_empty() {
                        *need.entry(n).or_default() += 1;
                    }
                }
                // o extrator às vezes junta (espaço estreito) ou separa (quebra de
                // linha depois de "/") palavras: a palavra ainda vale se aparece
                // no texto extraído sem espaços
                let missing: Vec<&String> = need
                    .iter()
                    .filter(|(w, n)| ext_words.get(*w).copied().unwrap_or(0) < **n && !ext_flat.contains(w.as_str()))
                    .map(|(w, _)| w)
                    .collect();
                if want.contains('\u{FFFD}') || !missing.is_empty() {
                    if std::env::var_os("FILUME_EDIT_DEBUG").is_some() {
                        eprintln!("faltando: {missing:?}\nextraído: {extracted}");
                    }
                    return Err(format!(
                        "Verificação: o texto editado na página {} não foi encontrado no arquivo salvo (\"{}\").",
                        p + 1,
                        blk.text().chars().take(40).collect::<String>()
                    ));
                }
                rep.texts_checked += 1;
            }
        }
        // 3) pixels idênticos fora das áreas editadas
        let (Some(a), Some(op)) = (a.as_ref(), orig_of(p)) else {
            rep.pages_checked += 1;
            continue;
        };
        let ia = a.render_dpi(op, 72.0)?;
        let ib = b.render_dpi(p, 72.0)?;
        if ia.width() != ib.width() || ia.height() != ib.height() {
            return Err(format!("Verificação: a página {} mudou de tamanho.", p + 1));
        }
        let (w, h) = (ia.width() as usize, ia.height() as usize);
        let masks: Vec<[usize; 4]> = sess
            .dirty
            .get(&p)
            .map(|v| {
                v.iter()
                    .map(|r| {
                        let x0 = ((r[0] * w as f32).floor() as isize - 3).max(0) as usize;
                        let y0 = ((r[1] * h as f32).floor() as isize - 3).max(0) as usize;
                        let x1 = (((r[2] * w as f32).ceil() as usize) + 3).min(w);
                        let y1 = (((r[3] * h as f32).ceil() as usize) + 3).min(h);
                        [x0, y0, x1, y1]
                    })
                    .collect()
            })
            .unwrap_or_default();
        let (pa, pb) = (ia.pixels(), ib.pixels());
        let mut diff = 0u64;
        for y in 0..h {
            for x in 0..w {
                if masks.iter().any(|m| x >= m[0] && x < m[2] && y >= m[1] && y < m[3]) {
                    continue;
                }
                let i = (y * w + x) * 4;
                rep.pixels_compared += 1;
                if (0..3).any(|c| (pa[i + c] as i32 - pb[i + c] as i32).abs() > 24) {
                    diff += 1;
                }
            }
        }
        if diff > 0 {
            return Err(format!(
                "Verificação: {diff} pixels mudaram fora da área editada na página {} — o arquivo não foi salvo.",
                p + 1
            ));
        }
        rep.pages_checked += 1;
        progress(0.2 + 0.8 * (k + 1) as f32 / total);
    }
    Ok(rep)
}
