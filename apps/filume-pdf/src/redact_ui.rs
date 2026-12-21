//! Ferramenta "Tarjar" do FiPDF: marca áreas, trechos de texto, resultados de
//! busca (CPF, e-mail…) ou páginas inteiras no modo de leitura e grava um PDF em
//! que o conteúdo sob as tarjas foi apagado de verdade — o resto do texto
//! continua no lugar e selecionável. Também limpa metadados, anexos, scripts…

use crate::compress_ui::{original_of, panel_frame, panel_header, toggle_row};
use crate::doc::Page;
use crate::jobs::{self, Job, Output, PageText};
use crate::split_ui::{field, field_frame};
use crate::PdfApp;
use egui::{Align, Align2, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::{self as core, redact};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

pub const PANEL_W: f32 = 384.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// Arrastar um retângulo.
    Area,
    /// Selecionar texto (cada linha vira uma tarja).
    Text,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Area,
    Text,
    Search,
    Page,
}

/// Tarja marcada numa página da bandeja, em coordenadas normalizadas (0..1)
/// da página como era exibida com a rotação `rot`.
#[derive(Clone, Debug)]
pub struct Mark {
    id: u64,
    uid: u64,
    content: u64,
    rot: u8,
    rect: [f32; 4],
    kind: Kind,
}

impl Mark {
    /// Retângulo na orientação atual da página.
    fn display(&self, page: &Page) -> [f32; 4] {
        jobs::rotate_rect(self.rect, (page.rotation + 4 - self.rot) % 4)
    }
}

/// Aparência das tarjas.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Black,
    White,
    Hatch,
    Cross,
    Gray,
}

impl Look {
    fn all() -> [Look; 5] {
        [Look::Black, Look::White, Look::Hatch, Look::Cross, Look::Gray]
    }
    fn name(self) -> &'static str {
        match self {
            Look::Black => "Preta",
            Look::White => "Branca",
            Look::Hatch => "Linhas",
            Look::Cross => "Xadrez",
            Look::Gray => "Cinza",
        }
    }
    fn code(self) -> &'static str {
        match self {
            Look::Black => "black",
            Look::White => "white",
            Look::Hatch => "hatch",
            Look::Cross => "cross",
            Look::Gray => "gray",
        }
    }
    fn from_code(s: &str) -> Look {
        Look::all().into_iter().find(|l| l.code() == s).unwrap_or(Look::Black)
    }
    /// (preenchimento, tinta, padrão, contorno)
    fn spec(self) -> ([u8; 3], [u8; 3], redact::Pattern, bool) {
        match self {
            Look::Black => ([0, 0, 0], [255, 255, 255], redact::Pattern::Solid, false),
            Look::White => ([255, 255, 255], [0, 0, 0], redact::Pattern::Solid, true),
            Look::Hatch => ([255, 255, 255], [0, 0, 0], redact::Pattern::Hatch, true),
            Look::Cross => ([255, 255, 255], [0, 0, 0], redact::Pattern::Cross, true),
            Look::Gray => ([128, 128, 128], [255, 255, 255], redact::Pattern::Solid, false),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LabelMode {
    None,
    Redacted,
    Custom,
}

/// Padrões prontos de busca (dados pessoais brasileiros).
const PRESETS: [(&str, &str); 8] = [
    ("CPF", r"\b\d{3}\.?\d{3}\.?\d{3}-?\d{2}\b"),
    ("CNPJ", r"\b\d{2}\.?\d{3}\.?\d{3}/?\d{4}-?\d{2}\b"),
    ("E-mail", r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+"),
    ("Telefone", r"(?:\+55\s?)?\(?\b\d{2}\)?\s?9?\d{4}-\d{4}\b"),
    ("CEP", r"\b\d{5}-\d{3}\b"),
    ("Datas", r"\b\d{1,2}/\d{1,2}/\d{2,4}\b"),
    ("Valores R$", r"R\$\s?\d{1,3}(?:\.\d{3})*(?:,\d{2})?"),
    ("Cartão", r"\b(?:\d{4}[ -]?){3}\d{4}\b"),
];

/// Ocorrências encontradas (ainda não marcadas).
struct Hits {
    items: Vec<Mark>,
    /// Textos encontrados (vão para a limpeza de metadados/marcadores).
    words: BTreeSet<String>,
    per_label: Vec<(String, usize)>,
}

pub struct Done {
    file: PathBuf,
    lines: Vec<String>,
    leaks: usize,
}

pub struct RedactPanel {
    pub tool: Tool,
    marks: Vec<Mark>,
    next_id: u64,
    /// Arrasto da ferramenta Área: (página, início normalizado).
    drawing: Option<(u64, [f32; 2])>,
    query: String,
    use_regex: bool,
    match_case: bool,
    presets: BTreeSet<usize>,
    hits: Option<Hits>,
    search_err: Option<String>,
    /// Textos procurados e marcados (limpeza de metadados/marcadores).
    terms: BTreeSet<String>,
    pages_input: String,
    look: Look,
    label_mode: LabelMode,
    label: String,
    scrub_terms: i32,
    meta: i32,
    structure: i32,
    js: i32,
    attachments: i32,
    annots: i32,
    forms: i32,
    bookmarks: i32,
    vectors: i32,
    cleanup_open: bool,
    job: Option<Job>,
    result: Option<Result<Done, String>>,
    sig: u64,
}

impl RedactPanel {
    pub fn new() -> RedactPanel {
        let get = |k: &str| core::settings::get(&format!("pdf.redact.{k}"));
        let flag = |k: &str, d: bool| get(k).map_or(d as i32, |s| (s == "1") as i32);
        RedactPanel {
            tool: if get("tool").as_deref() == Some("text") { Tool::Text } else { Tool::Area },
            marks: Vec::new(),
            next_id: 1,
            drawing: None,
            query: String::new(),
            use_regex: false,
            match_case: false,
            presets: BTreeSet::new(),
            hits: None,
            search_err: None,
            terms: BTreeSet::new(),
            pages_input: String::new(),
            look: Look::from_code(&get("look").unwrap_or_default()),
            label_mode: match get("label_mode").as_deref() {
                Some("redacted") => LabelMode::Redacted,
                Some("custom") => LabelMode::Custom,
                _ => LabelMode::None,
            },
            label: get("label").unwrap_or_default(),
            scrub_terms: flag("scrub", true),
            meta: flag("meta", true),
            structure: flag("structure", true),
            js: flag("js", true),
            attachments: flag("attachments", false),
            annots: flag("annots", false),
            forms: flag("forms", false),
            bookmarks: flag("bookmarks", false),
            vectors: flag("vectors", false),
            cleanup_open: false,
            job: None,
            result: None,
            sig: 0,
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn save_settings(&self) {
        let set = |k: &str, v: &str| {
            let _ = core::settings::set(&format!("pdf.redact.{k}"), v);
        };
        set("tool", if self.tool == Tool::Text { "text" } else { "area" });
        set("look", self.look.code());
        set(
            "label_mode",
            match self.label_mode {
                LabelMode::None => "none",
                LabelMode::Redacted => "redacted",
                LabelMode::Custom => "custom",
            },
        );
        set("label", &self.label);
        for (k, v) in [
            ("scrub", self.scrub_terms),
            ("meta", self.meta),
            ("structure", self.structure),
            ("js", self.js),
            ("attachments", self.attachments),
            ("annots", self.annots),
            ("forms", self.forms),
            ("bookmarks", self.bookmarks),
            ("vectors", self.vectors),
        ] {
            set(k, if v != 0 { "1" } else { "0" });
        }
    }

    fn clear_result(&mut self) {
        if let Some(Ok(d)) = self.result.take() {
            let _ = std::fs::remove_file(&d.file);
        }
    }

    fn add(&mut self, page: &Page, rect: [f32; 4], kind: Kind) {
        let r = [rect[0].clamp(0.0, 1.0), rect[1].clamp(0.0, 1.0), rect[2].clamp(0.0, 1.0), rect[3].clamp(0.0, 1.0)];
        if r[2] - r[0] < 0.001 || r[3] - r[1] < 0.001 {
            return;
        }
        // repetida (mesma página, mesmo retângulo)? ignora
        if self.marks.iter().any(|m| m.uid == page.uid && m.display(page).iter().zip(r.iter()).all(|(a, b)| (a - b).abs() < 1e-4)) {
            return;
        }
        self.marks.push(Mark { id: self.next_id, uid: page.uid, content: page.content, rot: page.rotation, rect: r, kind });
        self.next_id += 1;
    }

    /// Tarjas das linhas de texto `a..=b` (com folga para cobrir acentos e pontuação).
    fn add_text_range(&mut self, page: &Page, t: &PageText, a: usize, b: usize, kind: Kind) {
        for r in text_rects(t, a, b) {
            self.add(page, r, kind);
        }
    }

    /// Esquece marcas de páginas removidas ou editadas (conteúdo mudou).
    fn prune(&mut self, pages: &[Page]) {
        let live: std::collections::HashMap<u64, u64> = pages.iter().map(|p| (p.uid, p.content)).collect();
        let ok = |m: &Mark| live.get(&m.uid) == Some(&m.content);
        let before = self.marks.len();
        self.marks.retain(ok);
        if self.marks.len() != before {
            self.clear_result();
        }
        if let Some(h) = &mut self.hits {
            h.items.retain(ok);
        }
    }

    fn label_text(&self) -> String {
        match self.label_mode {
            LabelMode::None => String::new(),
            LabelMode::Redacted => "TARJADO".into(),
            LabelMode::Custom => self.label.trim().to_string(),
        }
    }

    fn options(&self) -> redact::Options {
        let (fill, ink, pattern, border) = self.look.spec();
        redact::Options {
            areas: Vec::new(),
            fill,
            ink,
            pattern,
            border,
            label: self.label_text(),
            terms: if self.scrub_terms != 0 { self.terms.iter().cloned().collect() } else { Vec::new() },
            remove_vectors: self.vectors != 0,
            remove_metadata: self.meta != 0,
            remove_attachments: self.attachments != 0,
            remove_javascript: self.js != 0,
            remove_annotations: self.annots != 0,
            remove_forms: self.forms != 0,
            remove_bookmarks: self.bookmarks != 0,
            remove_structure: self.structure != 0,
        }
    }

    fn signature(&self, pages: &[Page]) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for p in pages {
            (p.uid, p.content, p.rotation).hash(&mut h);
        }
        for m in &self.marks {
            m.id.hash(&mut h);
        }
        let o = self.options();
        (o.fill, o.ink, o.border, &o.label, &o.terms, o.remove_vectors, o.remove_metadata, o.remove_attachments).hash(&mut h);
        (o.remove_javascript, o.remove_annotations, o.remove_forms, o.remove_bookmarks, o.remove_structure, self.look.code()).hash(&mut h);
        h.finish()
    }
}

impl Drop for RedactPanel {
    fn drop(&mut self) {
        self.clear_result();
    }
}

/// Retângulos das linhas de texto `a..=b`, com folga para acentos e pontuação.
pub(crate) fn text_rects(t: &PageText, a: usize, b: usize) -> Vec<[f32; 4]> {
    crate::selection_lines(t, a, b)
        .into_iter()
        .map(|r| {
            let h = r[3] - r[1];
            [(r[0] - h * 0.04).max(0.0), (r[1] - h * 0.18).max(0.0), (r[2] + h * 0.04).min(1.0), (r[3] + h * 0.18).min(1.0)]
        })
        .filter(|r| r[2] > r[0] && r[3] > r[1])
        .collect()
}

/// "1, 3-5, 8" -> índices 0.. (dentro de 1..=n).
fn parse_pages(s: &str, n: usize) -> Result<Vec<usize>, String> {
    let mut out = BTreeSet::new();
    for part in s.split([',', ';', ' ']).map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.trim(), b.trim()),
            None => (part, part),
        };
        let a: usize = a.parse().map_err(|_| format!("“{part}” não é uma página válida"))?;
        let b: usize = if b.is_empty() { n } else { b.parse().map_err(|_| format!("“{part}” não é uma página válida"))? };
        if a == 0 || b < a || b > n {
            return Err(format!("“{part}” fora de 1–{n}"));
        }
        out.extend(a - 1..b);
    }
    if out.is_empty() {
        return Err("Informe as páginas, ex.: 2, 5-7".into());
    }
    Ok(out.into_iter().collect())
}

/// Texto de uma página para busca, com o índice de caractere de cada byte.
fn searchable(t: &PageText) -> (String, Vec<usize>) {
    let mut s = String::new();
    let mut idx = Vec::new();
    for (k, c) in t.chars.iter().enumerate() {
        let ch = if c.ch == '\r' || c.ch == '\u{2}' { ' ' } else { c.ch };
        let before = s.len();
        s.push(ch);
        idx.extend(std::iter::repeat_n(k, s.len() - before));
    }
    idx.push(t.chars.len());
    (s, idx)
}

fn build_regexes(p: &RedactPanel) -> Result<Vec<(String, regex::Regex)>, String> {
    let mut v = Vec::new();
    let q = p.query.trim();
    if !q.is_empty() {
        let pat = if p.use_regex { q.to_string() } else { regex::escape(q) };
        let re = regex::RegexBuilder::new(&pat).case_insensitive(!p.match_case).size_limit(1 << 22).build().map_err(|e| {
            let msg = e.to_string();
            format!("Expressão inválida: {}", msg.lines().last().unwrap_or(&msg))
        })?;
        v.push((format!("“{q}”"), re));
    }
    for &k in &p.presets {
        let (name, pat) = PRESETS[k];
        v.push((name.to_string(), regex::Regex::new(pat).expect("padrão")));
    }
    Ok(v)
}

/// Resultado do trabalho em segundo plano.
fn run(
    pages: Vec<Page>,
    original: Option<(PathBuf, Option<String>)>,
    marks: Vec<(usize, [f32; 4])>,
    mut opts: redact::Options,
    prog: &jobs::Progress,
) -> Result<Output, String> {
    let out = jobs::temp_pdf("tarjado");
    let (input, password, temp_in, base) = match original {
        Some((p, pw)) => (p, pw, None, 0.0),
        None => {
            let tmp = jobs::temp_pdf("tarjar-in");
            jobs::write_pdf_progress(&pages, &tmp, 95, &|i, n| prog.set(Some(i as f32 / n.max(1) as f32 * 0.4), format!("Montando página {} de {n}", i + 1)))?;
            (tmp.clone(), None, Some(tmp), 0.4)
        }
    };
    let cleanup = |e: String| {
        if let Some(t) = &temp_in {
            let _ = std::fs::remove_file(t);
        }
        let _ = std::fs::remove_file(&out);
        e
    };
    // coordenadas exibidas -> pontos do PDF
    {
        let doc = core::PdfDoc::open(&input, password.as_deref()).map_err(|e| cleanup(e.message))?;
        for (i, r) in &marks {
            if let Some(rect) = doc.display_rect_to_page(*i, *r) {
                opts.areas.push(redact::Area { page: *i, rect });
            }
        }
    }
    if opts.areas.is_empty() {
        return Err(cleanup("Não foi possível posicionar as tarjas nas páginas.".into()));
    }
    let span = 0.9 - base;
    let stats = redact::pdf(&input, password.as_deref(), &out, &opts, |f| prog.set(Some(base + f * span), "Removendo o conteúdo e gravando…".to_string()))
        .map_err(|e| cleanup(if e == "senha" { "Informe a senha do PDF (abra-o novamente com a senha).".into() } else { e }))?;
    if let Some(t) = &temp_in {
        let _ = std::fs::remove_file(t);
    }
    // conferência: nenhum caractere pode sobrar sob as tarjas (o rótulo não conta)
    prog.set(Some(0.95), "Conferindo o resultado…".to_string());
    let label: String = opts.label.chars().filter(|c| !c.is_whitespace()).collect();
    let mut leaks = 0usize;
    if let Ok(doc) = core::PdfDoc::open(&out, None) {
        let mut by_page: BTreeMap<usize, Vec<[f32; 4]>> = BTreeMap::new();
        for (i, r) in &marks {
            by_page.entry(*i).or_default().push(*r);
        }
        for (i, rects) in by_page {
            let chars = doc.page_text(i).unwrap_or_default();
            let mut inside = String::new();
            for c in chars {
                let Some(b) = c.rect else { continue };
                if c.ch.is_whitespace() {
                    continue;
                }
                let (cx, cy) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
                if rects.iter().any(|r| cx >= r[0] && cx <= r[2] && cy >= r[1] && cy <= r[3]) {
                    inside.push(c.ch);
                }
            }
            if !label.is_empty() {
                inside = inside.replace(&label, "");
            }
            leaks += inside.chars().count();
        }
    }
    let mut lines = Vec::new();
    lines.push(format!("{} tarja(s) em {} página(s)", stats.rects, stats.pages));
    if stats.glyphs > 0 {
        lines.push(format!("{} caractere(s) de texto apagados", stats.glyphs));
    }
    if stats.text_ops > 0 {
        lines.push(format!("{} trecho(s) inteiros removidos (fonte sem medidas)", stats.text_ops));
    }
    if stats.images_edited + stats.images_removed > 0 {
        lines.push(format!("{} imagem(ns) com pixels apagados, {} removida(s)", stats.images_edited, stats.images_removed));
    }
    if stats.paths_removed > 0 {
        lines.push(format!("{} desenho(s) removido(s)", stats.paths_removed));
    }
    if stats.annots_removed + stats.fields_removed > 0 {
        lines.push(format!("{} anotação(ões)/campo(s) removidos", stats.annots_removed + stats.fields_removed));
    }
    if stats.items_scrubbed > 0 {
        lines.push(format!("{} item(ns) de metadados, marcadores ou scripts limpos", stats.items_scrubbed));
    }
    Ok(Output::Redacted { file: out, lines, leaks })
}

impl PdfApp {
    pub(crate) fn toggle_redact(&mut self) {
        if self.redact.is_some() {
            if self.redact.as_ref().is_some_and(|c| c.busy()) {
                self.toasts.info("A tarja continua em andamento.");
                return;
            }
            self.redact = None;
            return;
        }
        if self.compress.as_ref().is_some_and(|c| c.busy())
            || self.merge.as_ref().is_some_and(|m| m.busy())
            || self.split.as_ref().is_some_and(|m| m.busy())
            || self.protect.as_ref().is_some_and(|m| m.busy())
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
        self.extract = None;
        self.redact = Some(RedactPanel::new());
        // as marcas são feitas sobre as páginas em tamanho de leitura
        self.view = crate::ViewMode::Reader;
        self.sel = None;
    }

    fn poll_redact(&mut self) {
        let Some(s) = &mut self.redact else { return };
        let Some(job) = &s.job else { return };
        let Some(r) = job.poll() else { return };
        s.job = None;
        s.clear_result();
        s.result = Some(match r {
            Ok(Output::Redacted { file, lines, leaks }) => Ok(Done { file, lines, leaks }),
            Ok(_) => Err("Resposta inesperada".into()),
            Err(e) => Err(e),
        });
    }

    fn start_redact(&mut self, ctx: &egui::Context) {
        let pages = self.pages_for(crate::Scope::All);
        let Some(s) = &mut self.redact else { return };
        if s.job.is_some() || s.marks.is_empty() {
            return;
        }
        let index: std::collections::HashMap<u64, usize> = pages.iter().enumerate().map(|(i, p)| (p.uid, i)).collect();
        let marks: Vec<(usize, [f32; 4])> = s.marks.iter().filter_map(|m| index.get(&m.uid).map(|&i| (i, m.display(&pages[i])))).collect();
        s.save_settings();
        s.sig = s.signature(&pages);
        s.clear_result();
        let opts = s.options();
        let original = original_of(&pages);
        s.job = Some(Job::spawn_progress(ctx, "Tarjando", move |prog| run(pages, original, marks, opts, prog)));
    }

    fn save_redacted(&mut self) {
        let Some(Some(Ok(d))) = self.redact.as_ref().map(|c| &c.result) else { return };
        let src = d.file.clone();
        let base = self.doc_name.clone().unwrap_or_else(|| "documento".into());
        let base = base.strip_suffix(".pdf").unwrap_or(&base).to_string();
        self.save_temp_as(&src, &format!("{base} (tarjado).pdf"), "Salvar PDF tarjado", "PDF tarjado salvo");
    }

    fn redact_search(&mut self) {
        let pages = self.ws.pages.clone();
        let Some(s) = self.redact.as_ref() else { return };
        let res = build_regexes(s);
        let res = match res {
            Ok(r) if r.is_empty() => {
                self.redact.as_mut().unwrap().search_err = Some("Digite um texto ou escolha um padrão.".into());
                return;
            }
            Ok(r) => r,
            Err(e) => {
                let s = self.redact.as_mut().unwrap();
                s.search_err = Some(e);
                s.hits = None;
                return;
            }
        };
        let mut hits = Hits { items: Vec::new(), words: BTreeSet::new(), per_label: res.iter().map(|(l, _)| (l.clone(), 0)).collect() };
        for page in &pages {
            let t = self.page_text_now(page);
            if t.chars.is_empty() {
                continue;
            }
            let (text, idx) = searchable(&t);
            for (k, (_, re)) in res.iter().enumerate() {
                for m in re.find_iter(&text) {
                    if m.as_str().trim().is_empty() {
                        continue;
                    }
                    let (a, b) = (idx[m.start()], idx[m.end().saturating_sub(1).max(m.start())]);
                    let rects = text_rects(&t, a, b);
                    if !rects.is_empty() {
                        for rect in rects {
                            hits.items.push(Mark { id: 0, uid: page.uid, content: page.content, rot: page.rotation, rect, kind: Kind::Search });
                        }
                        hits.per_label[k].1 += 1;
                        hits.words.insert(m.as_str().trim().to_string());
                    }
                }
            }
        }
        let s = self.redact.as_mut().unwrap();
        s.search_err = None;
        s.hits = Some(hits);
    }

    /// Painel lateral direito da ferramenta.
    pub(crate) fn redact_panel(&mut self, ui: &mut egui::Ui) {
        self.poll_redact();
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let n_pages = self.ws.len();
        let pages = self.ws.pages.clone();
        let in_reader = self.view == crate::ViewMode::Reader;
        let s = self.redact.as_mut().unwrap();
        s.prune(&pages);
        let sig = s.signature(&pages);
        if s.job.is_none() && s.result.is_some() && s.sig != sig {
            s.clear_result();
        }
        let busy = s.job.is_some();
        let mut action = None::<&str>;
        let mut jump = None::<u64>;
        let mut toast = None::<String>;

        panel_frame(&p).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if panel_header(ui, &p, icons::HIGHLIGHT_OFF, "Tarjar", "Apagar de verdade o que fica sob as tarjas") {
                action = Some("close");
            }
            ui.add_space(10.0);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                if n_pages == 0 {
                    hint(ui, &p, icons::FILE_PDF, "Abra ou solte um PDF para marcar o que deve ser tarjado.");
                    return;
                }
                ui.add_enabled_ui(!busy, |ui| {
                    // ---- marcar
                    section(ui, &p, "Marcar no documento");
                    if !in_reader {
                        hint(ui, &p, icons::BOOK_READER, "As marcas são feitas no modo de leitura.");
                        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::BOOK_READER), "Ir para o modo de leitura", 36.0, true).clicked() {
                            action = Some("reader");
                        }
                    }
                    let w = ui.available_width();
                    ui.set_width(w);
                    widgets::segmented_ex(
                        ui,
                        &mut s.tool,
                        vec![(Tool::Area, Some(icons::MARQUEE), "Área", "Arrastar um retângulo"), (Tool::Text, Some(icons::CURSOR_TEXT), "Texto", "Selecionar texto")],
                        40.0,
                        true,
                    );
                    ui.label(
                        RichText::new(match s.tool {
                            Tool::Area => "Arraste sobre a página para cobrir uma região (texto, imagens, assinaturas…).",
                            Tool::Text => "Selecione o texto: cada linha selecionada vira uma tarja. Duplo clique marca a palavra.",
                        })
                        .font(font(11.5))
                        .color(p.text_muted),
                    );
                    ui.add_space(6.0);

                    // ---- buscar
                    section(ui, &p, "Buscar e tarjar");
                    field_frame(&p).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let fw = ui.available_width() - 44.0;
                            let r = field(ui, &p, &mut s.query, "redact-q", if s.use_regex { "Expressão regular" } else { "Texto a encontrar" }, fw, false);
                            if r.changed() {
                                s.search_err = None;
                            }
                            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                action = Some("search");
                            }
                            if widgets::icon_button_sized(ui, icons::SEARCH, "Buscar em todas as páginas", 36.0, Some(p.primary)).clicked() {
                                action = Some("search");
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            if filter_chip(ui, &p, Some(icons::REGEX), "Regex", s.use_regex).clicked() {
                                s.use_regex = !s.use_regex;
                                s.search_err = None;
                            }
                            if filter_chip(ui, &p, None, "Aa  Diferenciar maiúsculas", s.match_case).clicked() {
                                s.match_case = !s.match_case;
                            }
                        });
                        ui.add_space(2.0);
                        ui.label(RichText::new("Dados pessoais").font(font(12.0)).color(p.text_muted));
                        ui.horizontal_wrapped(|ui| {
                            for (k, (name, _)) in PRESETS.iter().enumerate() {
                                let on = s.presets.contains(&k);
                                if filter_chip(ui, &p, None, name, on).clicked() {
                                    if on {
                                        s.presets.remove(&k);
                                    } else {
                                        s.presets.insert(k);
                                        action = Some("search");
                                    }
                                }
                            }
                        });
                        if let Some(e) = &s.search_err {
                            ui.label(RichText::new(e).font(font(11.5)).color(p.danger));
                        }
                        if let Some(h) = &s.hits {
                            ui.add_space(4.0);
                            let total = h.items.len();
                            let detail: Vec<String> = h.per_label.iter().map(|(l, n)| format!("{l}: {n}")).collect();
                            ui.label(RichText::new(detail.join(" · ")).font(font(12.0)).color(p.text));
                            if total == 0 {
                                ui.label(RichText::new("Nada encontrado. Páginas digitalizadas sem OCR não têm texto pesquisável.").font(font(11.5)).color(p.text_muted));
                            } else {
                                ui.horizontal(|ui| {
                                    if widgets::button_sized(ui, BtnKind::Filled, Some(icons::CHECKS), &format!("Marcar {total} ocorrência(s)"), 34.0, true).clicked() {
                                        action = Some("mark-hits");
                                    }
                                    if widgets::button_sized(ui, BtnKind::Text, None, "Descartar", 34.0, true).clicked() {
                                        action = Some("drop-hits");
                                    }
                                });
                                ui.label(RichText::new("As ocorrências aparecem destacadas em amarelo nas páginas.").font(font(11.0)).color(p.text_muted));
                            }
                        }
                    });
                    ui.add_space(6.0);

                    // ---- páginas inteiras
                    section(ui, &p, "Páginas inteiras");
                    ui.horizontal(|ui| {
                        let fw = ui.available_width() - 96.0;
                        let r = field(ui, &p, &mut s.pages_input, "redact-pages", "Ex.: 2, 5-7", fw, false);
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if widgets::button_sized(ui, BtnKind::Tonal, None, "Tarjar", 38.0, !s.pages_input.trim().is_empty()).clicked() || enter {
                            action = Some("pages");
                        }
                    });
                    ui.add_space(6.0);

                    // ---- lista de marcas
                    marks_card(ui, &p, s, &pages, &mut jump, &mut action);
                    ui.add_space(6.0);

                    // ---- aparência
                    section(ui, &p, "Aparência");
                    look_picker(ui, &p, &mut s.look);
                    ui.add_space(4.0);
                    ui.label(RichText::new("Texto sobre a tarja").font(font(12.5)).color(p.text_muted));
                    widgets::segmented(ui, &mut s.label_mode, &[(LabelMode::None, "Nenhum"), (LabelMode::Redacted, "TARJADO"), (LabelMode::Custom, "Outro")]);
                    if s.label_mode == LabelMode::Custom {
                        let fw = ui.available_width();
                        field(ui, &p, &mut s.label, "redact-label", "Ex.: SIGILOSO, LGPD", fw, false);
                    }
                    ui.add_space(6.0);

                    // ---- limpeza
                    let r = ui.add(
                        egui::Label::new(
                            RichText::new(format!("{}  Limpeza do documento", if s.cleanup_open { icons::CARET_UP } else { icons::CARET_DOWN }))
                                .font(font_semibold(13.0))
                                .color(p.primary),
                        )
                        .sense(Sense::click()),
                    );
                    if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        s.cleanup_open = !s.cleanup_open;
                    }
                    if s.cleanup_open {
                        field_frame(&p).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            toggle_row(ui, &p, &mut s.scrub_terms, "Ocultar os termos buscados", "Substitui por blocos nos marcadores, metadados e comentários");
                            toggle_row(ui, &p, &mut s.meta, "Remover metadados", "Título, autor, datas, XMP e programa de origem");
                            toggle_row(ui, &p, &mut s.structure, "Remover estrutura de acessibilidade", "Tags podem repetir o texto apagado");
                            toggle_row(ui, &p, &mut s.js, "Remover JavaScript e ações", "Scripts, abrir arquivos, enviar formulários");
                            toggle_row(ui, &p, &mut s.attachments, "Remover anexos", "Arquivos embutidos no PDF");
                            toggle_row(ui, &p, &mut s.annots, "Remover todos os comentários", "Notas, destaques e carimbos (links ficam)");
                            toggle_row(ui, &p, &mut s.forms, "Remover formulários", "Campos e seus valores preenchidos");
                            toggle_row(ui, &p, &mut s.bookmarks, "Remover marcadores", "O índice lateral do documento");
                            toggle_row(ui, &p, &mut s.vectors, "Remover desenhos que tocam a tarja", "Linhas e formas parcialmente cobertas");
                        });
                    }
                });
                ui.add_space(6.0);
                note(ui, &p);
                ui.add_space(10.0);
                // ---- ação / progresso
                if let Some(job) = &s.job {
                    let (f, step) = job.progress.get();
                    ui.label(RichText::new(if step.is_empty() { "Preparando…".to_string() } else { step }).font(font(13.5)).color(p.text));
                    ui.add_space(2.0);
                    widgets::linear_progress(ui, f);
                    ctx.request_repaint_after(std::time::Duration::from_millis(60));
                } else {
                    let n = s.marks.len();
                    let w = ui.available_width();
                    ui.allocate_ui_with_layout(Vec2::new(w, 44.0), Layout::top_down(Align::Center), |ui| {
                        let label = if n == 0 { "Aplicar tarjas".to_string() } else { format!("Aplicar {n} tarja(s)") };
                        if widgets::button_sized(ui, BtnKind::Filled, Some(icons::SHREDDER), &label, 44.0, n > 0).clicked() {
                            action = Some("run");
                        }
                    });
                    if n == 0 {
                        ui.vertical_centered(|ui| ui.label(RichText::new("Marque ao menos uma área.").font(font(12.0)).color(p.text_muted)));
                    }
                }
                match &s.result {
                    Some(Ok(d)) => {
                        ui.add_space(12.0);
                        if let Some(a) = result_card(ui, &p, d) {
                            action = Some(a);
                        }
                    }
                    Some(Err(e)) => {
                        ui.add_space(12.0);
                        egui::Frame::new().fill(theme::mix(p.layer, p.danger, 0.12)).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(14)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new("Não foi possível tarjar").font(font_semibold(14.0)).color(p.danger));
                            ui.label(RichText::new(e).font(font(13.0)).color(p.text));
                        });
                    }
                    None => {}
                }
                ui.add_space(8.0);
            });
        });

        if let Some(u) = jump {
            self.reader_jump = Some(u);
            self.view = crate::ViewMode::Reader;
        }
        match action {
            Some("close") => self.toggle_redact(),
            Some("reader") => self.view = crate::ViewMode::Reader,
            Some("search") => self.redact_search(),
            Some("mark-hits") => {
                let s = self.redact.as_mut().unwrap();
                if let Some(h) = s.hits.take() {
                    let n = h.items.len();
                    for m in h.items {
                        if let Some(page) = pages.iter().find(|p| p.uid == m.uid) {
                            s.add(page, m.display(page), Kind::Search);
                        }
                    }
                    s.terms.extend(h.words);
                    toast = Some(format!("{n} ocorrência(s) marcada(s)"));
                }
            }
            Some("drop-hits") => self.redact.as_mut().unwrap().hits = None,
            Some("pages") => {
                let s = self.redact.as_mut().unwrap();
                match parse_pages(&s.pages_input, pages.len()) {
                    Ok(v) => {
                        for &i in &v {
                            s.add(&pages[i], [0.0, 0.0, 1.0, 1.0], Kind::Page);
                        }
                        s.pages_input.clear();
                        toast = Some(format!("{} página(s) marcada(s) por inteiro", v.len()));
                    }
                    Err(e) => self.toasts.error(e),
                }
            }
            Some("clear") => {
                let s = self.redact.as_mut().unwrap();
                s.marks.clear();
                s.terms.clear();
            }
            Some("undo") => {
                self.redact.as_mut().unwrap().marks.pop();
            }
            Some("run") => self.start_redact(&ctx),
            Some("save") => self.save_redacted(),
            Some("open") => {
                if let Some(Some(Ok(d))) = self.redact.as_ref().map(|c| &c.result) {
                    let f = d.file.clone();
                    self.preview_temp(&f);
                }
            }
            _ => {}
        }
        if let Some(t) = toast {
            self.toasts.success(t);
        }
    }

    /// Ferramenta Área no leitor: arrastar desenha uma tarja. Devolve true se tratou o arrasto.
    pub(crate) fn redact_area_input(&mut self, ui: &egui::Ui, page: &Page, rect: Rect, resp: &egui::Response) {
        let Some(s) = &mut self.redact else { return };
        if s.tool != Tool::Area || s.busy() {
            return;
        }
        let to_norm = |pos: Pos2| [((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0), ((pos.y - rect.top()) / rect.height()).clamp(0.0, 1.0)];
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if resp.drag_started() {
            if let Some(o) = ui.ctx().input(|i| i.pointer.press_origin()) {
                s.drawing = Some((page.uid, to_norm(o)));
            }
        }
        let Some((uid, a)) = s.drawing else { return };
        if uid != page.uid {
            return;
        }
        let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos()) else { return };
        let b = to_norm(pos);
        let r = [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])];
        if resp.drag_stopped() {
            s.drawing = None;
            s.add(page, r, Kind::Area);
        } else if resp.dragged() {
            let p = theme::palette(ui.ctx());
            let sr = to_screen(rect, r);
            ui.painter().rect_filled(sr, CornerRadius::ZERO, Color32::from_black_alpha(90));
            ui.painter().rect_stroke(sr, CornerRadius::ZERO, Stroke::new(1.5_f32, p.danger), StrokeKind::Inside);
        } else if !ui.ctx().input(|i| i.pointer.any_down()) {
            s.drawing = None;
        }
    }

    /// Desenha as tarjas marcadas (e as ocorrências da busca) sobre a página do
    /// leitor; trata a ferramenta Texto e o botão de excluir de cada tarja.
    pub(crate) fn redact_page_overlay(&mut self, ui: &mut egui::Ui, page: &Page, rect: Rect, resp: &egui::Response, text: Option<&PageText>) {
        let p = theme::palette(ui.ctx());
        // ferramenta Texto: ao soltar a seleção, vira tarja
        if self.redact.as_ref().is_some_and(|s| s.tool == Tool::Text && !s.busy()) {
            if let (Some(sel), Some(t)) = (self.sel, text) {
                if sel.uid == page.uid && (resp.drag_stopped() || resp.double_clicked()) {
                    let (a, b) = (sel.anchor.min(sel.head), sel.anchor.max(sel.head));
                    if a != b || resp.double_clicked() {
                        self.redact.as_mut().unwrap().add_text_range(page, t, a, b, Kind::Text);
                        self.sel = None;
                    }
                }
            }
        }
        let Some(s) = &mut self.redact else { return };
        let (fill, ink, pattern, _) = s.look.spec();
        let fill = Color32::from_rgba_unmultiplied(fill[0], fill[1], fill[2], 150);
        let ink = Color32::from_rgba_unmultiplied(ink[0], ink[1], ink[2], 170);
        let step = 6.0 * rect.width() / 600.0;
        if let Some(h) = &s.hits {
            for m in h.items.iter().filter(|m| m.uid == page.uid) {
                let r = to_screen(rect, m.display(page));
                ui.painter().rect_filled(r, CornerRadius::same(2), Color32::from_rgba_unmultiplied(255, 200, 0, 90));
                ui.painter().rect_stroke(r, CornerRadius::same(2), Stroke::new(1.0_f32, Color32::from_rgb(230, 160, 0)), StrokeKind::Outside);
            }
        }
        let pointer = ui.ctx().input(|i| i.pointer.hover_pos());
        let mut remove = None;
        for m in s.marks.iter().filter(|m| m.uid == page.uid) {
            let r = to_screen(rect, m.display(page));
            ui.painter().rect_filled(r, CornerRadius::ZERO, fill);
            paint_pattern(ui.painter(), r, pattern, ink, step.max(3.0));
            if s.look != Look::Black && s.look != Look::Gray {
                ui.painter().rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.0_f32, ink), StrokeKind::Inside);
            }
            ui.painter().rect_stroke(r.expand(1.0), CornerRadius::same(1), Stroke::new(1.5_f32, p.danger), StrokeKind::Outside);
            let hovered = pointer.is_some_and(|q| r.expand(10.0).contains(q));
            if hovered && !s.busy() {
                let c = Pos2::new(r.right(), r.top());
                let b = Rect::from_center_size(c, Vec2::splat(20.0));
                let br = ui.interact(b, egui::Id::new(("redact-del", m.id)), Sense::click());
                ui.painter().circle_filled(c, 10.0, if br.hovered() { p.danger } else { theme::mix(p.danger, Color32::BLACK, 0.15) });
                ui.painter().text(c, Align2::CENTER_CENTER, icons::X, font(12.0), Color32::WHITE);
                if br.on_hover_text("Remover esta tarja").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    remove = Some(m.id);
                }
            }
        }
        if let Some(id) = remove {
            s.marks.retain(|m| m.id != id);
        }
    }
}

fn to_screen(rect: Rect, r: [f32; 4]) -> Rect {
    Rect::from_min_max(
        Pos2::new(rect.left() + r[0] * rect.width(), rect.top() + r[1] * rect.height()),
        Pos2::new(rect.left() + r[2] * rect.width(), rect.top() + r[3] * rect.height()),
    )
}

fn section(ui: &mut egui::Ui, p: &theme::Palette, title: &str) {
    ui.label(RichText::new(title).font(font_semibold(13.5)).color(p.text));
}

fn hint(ui: &mut egui::Ui, p: &theme::Palette, icon: &str, text: &str) {
    ui.horizontal_top(|ui| {
        ui.label(RichText::new(icon).font(font(16.0)).color(p.primary));
        let w = ui.available_width();
        ui.vertical(|ui| {
            ui.set_width(w);
            ui.add(egui::Label::new(RichText::new(text).font(font(12.0)).color(p.text_muted)).wrap());
        });
    });
}

/// Chip de filtro (selecionável) do Material 3.
fn filter_chip(ui: &mut egui::Ui, p: &theme::Palette, icon: Option<&str>, label: &str, selected: bool) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(label.to_string(), font(12.5), p.text);
    let lead = if selected || icon.is_some() { 20.0 } else { 0.0 };
    let size = Vec2::new(galley.size().x + 24.0 + lead, 30.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
    let bg = if selected { p.secondary_container } else { Color32::TRANSPARENT };
    ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
    if hover > 0.0 {
        ui.painter().rect_filled(rect, CornerRadius::same(8), theme::state_layer(p.text, hover * 0.08));
    }
    if !selected {
        ui.painter().rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0_f32, p.outline), StrokeKind::Inside);
    }
    let fg = if selected { p.on_secondary_container } else { p.text };
    let mut x = rect.left() + 12.0;
    if lead > 0.0 {
        let ic = if selected { icons::CHECK } else { icon.unwrap_or(icons::CHECK) };
        ui.painter().text(Pos2::new(x + 7.0, rect.center().y), Align2::CENTER_CENTER, ic, font(15.0), fg);
        x += lead;
    }
    ui.painter().galley(Pos2::new(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Linhas a 45° (e -45° no xadrez), recortadas no retângulo.
fn paint_pattern(painter: &egui::Painter, r: Rect, pattern: redact::Pattern, ink: Color32, step: f32) {
    if pattern == redact::Pattern::Solid || r.width() <= 0.0 || r.height() <= 0.0 {
        return;
    }
    let painter = painter.with_clip_rect(r.intersect(painter.clip_rect()));
    let mut t = 0.0;
    while t <= r.width() + r.height() {
        let a = Pos2::new(r.left() + t - r.height(), r.bottom());
        let b = Pos2::new(r.left() + t, r.top());
        painter.line_segment([a, b], Stroke::new(1.0_f32, ink));
        if pattern == redact::Pattern::Cross {
            painter.line_segment([Pos2::new(a.x, r.top()), Pos2::new(b.x, r.bottom())], Stroke::new(1.0_f32, ink));
        }
        t += step;
    }
}

/// Amostras das aparências, desenhadas com o padrão real.
fn look_picker(ui: &mut egui::Ui, p: &theme::Palette, look: &mut Look) {
    let n = Look::all().len() as f32;
    let gap = 6.0;
    let w = ((ui.available_width() - gap * (n - 1.0)) / n).floor();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for l in Look::all() {
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 62.0), Sense::click());
            let sel = *look == l;
            let sw = Rect::from_min_size(rect.min + Vec2::new(6.0, 6.0), Vec2::new(w - 12.0, 30.0));
            if sel {
                ui.painter().rect_filled(rect, CornerRadius::same(12), p.secondary_container);
            } else if resp.hovered() {
                ui.painter().rect_filled(rect, CornerRadius::same(12), theme::state_layer(p.text, 0.08));
            }
            let (fill, ink, pattern, border) = l.spec();
            let ink = Color32::from_rgb(ink[0], ink[1], ink[2]);
            ui.painter().rect_filled(sw, CornerRadius::same(3), Color32::from_rgb(fill[0], fill[1], fill[2]));
            paint_pattern(ui.painter(), sw, pattern, ink, 6.0);
            if border {
                ui.painter().rect_stroke(sw, CornerRadius::same(3), Stroke::new(1.0_f32, ink), StrokeKind::Inside);
            } else {
                ui.painter().rect_stroke(sw, CornerRadius::same(3), Stroke::new(1.0_f32, p.outline_soft), StrokeKind::Inside);
            }
            ui.painter().text(
                Pos2::new(rect.center().x, rect.bottom() - 13.0),
                Align2::CENTER_CENTER,
                l.name(),
                if sel { font_semibold(12.0) } else { font(12.0) },
                if sel { p.on_secondary_container } else { p.text },
            );
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                *look = l;
            }
        }
    });
}

/// Resumo das marcas por página, com ir para a página e excluir.
fn marks_card(ui: &mut egui::Ui, p: &theme::Palette, s: &mut RedactPanel, pages: &[Page], jump: &mut Option<u64>, action: &mut Option<&str>) {
    let mut per_page: BTreeMap<usize, (u64, usize)> = BTreeMap::new();
    for m in &s.marks {
        if let Some(i) = pages.iter().position(|p| p.uid == m.uid) {
            let e = per_page.entry(i).or_insert((m.uid, 0));
            e.1 += 1;
        }
    }
    egui::Frame::new().fill(p.surface_low).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin { left: 14, right: 8, top: 10, bottom: 10 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::HIGHLIGHT_OFF).font(font(18.0)).color(p.primary));
            let title = match s.marks.len() {
                0 => "Nenhuma tarja marcada".to_string(),
                n => format!("{n} tarja(s) em {} página(s)", per_page.len()),
            };
            ui.label(RichText::new(title).font(font_semibold(13.5)).color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !s.marks.is_empty() {
                    if widgets::icon_button_sized(ui, icons::TRASH, "Remover todas", 32.0, None).clicked() {
                        *action = Some("clear");
                    }
                    if widgets::icon_button_sized(ui, icons::ARROW_U_UP_LEFT, "Desfazer a última", 32.0, None).clicked() {
                        *action = Some("undo");
                    }
                }
            });
        });
        if per_page.is_empty() {
            ui.label(RichText::new("As tarjas aparecem nas páginas com contorno vermelho; passe o mouse para removê-las.").font(font(11.5)).color(p.text_muted));
            return;
        }
        let kinds: Vec<String> = [(Kind::Area, "área"), (Kind::Text, "texto"), (Kind::Search, "busca"), (Kind::Page, "página inteira")]
            .iter()
            .filter_map(|(k, name)| {
                let n = s.marks.iter().filter(|m| m.kind == *k).count();
                (n > 0).then(|| format!("{n} {name}"))
            })
            .collect();
        ui.label(RichText::new(kinds.join(" · ")).font(font(11.5)).color(p.text_muted));
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            for (i, (uid, n)) in &per_page {
                let r = filter_chip(ui, p, None, &format!("Pág. {} · {n}", i + 1), false).on_hover_text("Ir para a página");
                if r.clicked() {
                    *jump = Some(*uid);
                }
                let uid = *uid;
                r.context_menu(|ui| {
                    if widgets::menu_item(ui, icons::TRASH, "Remover as tarjas desta página").clicked() {
                        s.marks.retain(|m| m.uid != uid);
                        ui.close();
                    }
                });
            }
        });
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
                            "O texto, os pixels das imagens e os campos sob as tarjas são apagados do arquivo — não apenas cobertos. \
                             O restante do texto continua selecionável. O resultado é gravado como uma cópia nova, sem versões anteriores.",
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

fn result_card(ui: &mut egui::Ui, p: &theme::Palette, d: &Done) -> Option<&'static str> {
    let mut action = None;
    egui::Frame::new().fill(p.surface_low).stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(20)).inner_margin(egui::Margin::same(16)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::SHIELD_CHECK).font(font(20.0)).color(p.success));
            ui.label(RichText::new("PDF tarjado").font(font_semibold(18.0)).color(p.text));
        });
        ui.add_space(4.0);
        for t in &d.lines {
            ui.label(RichText::new(format!("•  {t}")).font(font(12.0)).color(p.text_muted));
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if d.leaks == 0 {
                ui.label(RichText::new(icons::CHECK_CIRCLE).font(font(16.0)).color(p.success));
                ui.label(RichText::new("Conferido: nenhum texto sob as tarjas").font(font_semibold(12.5)).color(p.success));
            } else {
                ui.label(RichText::new(icons::WARNING).font(font(16.0)).color(p.danger));
                ui.label(RichText::new(format!("Atenção: {} caractere(s) ainda sob as tarjas", d.leaks)).font(font_semibold(12.5)).color(p.danger));
            }
        });
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::FLOPPY_DISK), "Salvar…", 36.0, true).clicked() {
                action = Some("save");
            }
            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::EYE), "Conferir", 36.0, true).on_hover_text("Abre o resultado numa nova janela").clicked() {
                action = Some("open");
            }
        });
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_parse() {
        assert_eq!(parse_pages("1, 3-4", 5).unwrap(), vec![0, 2, 3]);
        assert_eq!(parse_pages("4-", 5).unwrap(), vec![3, 4]);
        assert!(parse_pages("0", 5).is_err());
        assert!(parse_pages("6", 5).is_err());
        assert!(parse_pages("", 5).is_err());
    }

    #[test]
    fn presets_match() {
        let re = |k: usize| regex::Regex::new(PRESETS[k].1).unwrap();
        assert!(re(0).is_match("CPF 123.456.789-09."));
        assert!(re(1).is_match("CNPJ 12.345.678/0001-90"));
        assert!(re(2).is_match("x maria.santos@exemplo.com.br y"));
        assert!(re(3).is_match("telefone (11) 98765-4321"));
        assert!(re(4).is_match("CEP 01310-100"));
        assert!(re(5).is_match("em 10/03/2026"));
        assert_eq!(re(6).find("total R$ 12.500,00, pago").unwrap().as_str(), "R$ 12.500,00");
        assert!(re(7).is_match("4111 1111 1111 1111"));
        assert!(!re(0).is_match("12345"));
    }
}
