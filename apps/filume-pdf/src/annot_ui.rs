//! Ferramenta "Preencher e destacar" do FiPDF: preenche formulários, escreve
//! textos, realça, sublinha, risca, desenha setas e formas e põe marcas ✓ ✗ ●,
//! como nos navegadores. As páginas mostram os campos desenhados pelo próprio
//! motor que grava o arquivo; as marcas usam a mesma geometria e as mesmas
//! fontes da gravação (core/src/edit_annot.inl).

use crate::compress_ui::{original_of, panel_frame, panel_header, toggle_row};
use crate::doc::{Page, Source};
use crate::edit_ui::{dashed_rect, hover_tip, note, section};
use crate::jobs::{self, PageText};
use crate::PdfApp;
use egui::{Align, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Key, Layout, Modifiers, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Vec2};
use filume_core::annot::{self, Field, FieldKind, Info, Kind, Mark, Session};
use filume_core::{self as core, PdfDoc};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

pub const PANEL_W: f32 = 360.0;
/// Entrelinha dos textos (a mesma da gravação).
const LEAD: f32 = 1.149;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pick {
    Select,
    Text,
    Eraser,
    Check,
    Cross,
    Dot,
    Highlight,
    Underline,
    Strike,
    Pen,
    Arrow,
    Line,
    Rect,
    Ellipse,
}

type PickItem = (Pick, &'static str, &'static str, &'static str);
const FILL: [PickItem; 6] = [
    (Pick::Select, icons::POINTER, "Selecionar", "Preencher campos e mover, ajustar ou excluir o que foi feito (Esc)"),
    (Pick::Text, icons::TEXT_T, "Texto", "Clique na página e escreva"),
    (Pick::Eraser, icons::ERASER, "Borracha", "Clique ou arraste sobre uma marca para apagá-la"),
    (Pick::Check, icons::CHECK, "Certo", "Clique para marcar com ✓ (arraste para escolher o tamanho)"),
    (Pick::Cross, icons::X, "Xis", "Clique para marcar com um X (arraste para escolher o tamanho)"),
    (Pick::Dot, icons::POINT, "Ponto", "Clique para marcar com ● (arraste para escolher o tamanho)"),
];
const MARKUP: [PickItem; 3] = [
    (Pick::Highlight, icons::HIGHLIGHT, "Realçar", "Marca-texto: arraste sobre o texto; fora do texto, pinta à mão livre"),
    (Pick::Underline, icons::UNDERLINE, "Sublinhar", "Arraste sobre o texto"),
    (Pick::Strike, icons::STRIKETHROUGH, "Tachar", "Arraste sobre o texto"),
];
const DRAW: [PickItem; 5] = [
    (Pick::Pen, icons::BALLPEN, "Caneta", "Desenho à mão livre"),
    (Pick::Arrow, icons::ARROW_UP_RIGHT, "Seta", "Arraste até onde a seta deve apontar (Shift: ângulos de 45°)"),
    (Pick::Line, icons::LINE, "Linha", "Arraste de uma ponta à outra (Shift: ângulos de 45°)"),
    (Pick::Rect, icons::SQUARE, "Retângulo", "Arraste de um canto ao outro (Shift: quadrado)"),
    (Pick::Ellipse, icons::CIRCLE, "Elipse", "Arraste de um canto ao outro (Shift: círculo)"),
];

const MARKER_COLORS: [u32; 6] = [0xFFEB3B, 0xA5F28B, 0x90CAF9, 0xF8A5C2, 0xFFCC80, 0xCE93D8];
const INK_COLORS: [u32; 8] = [0x000000, 0x616161, 0xD32F2F, 0xF57C00, 0x2E7D32, 0x1565C0, 0x6A1B9A, 0xFFFFFF];

/// Aparência de uma ferramenta (lembrada entre as sessões).
#[derive(Clone, Copy, PartialEq, Debug)]
struct Style {
    color: u32,
    /// Espessura; em textos, tamanho da letra; em ✓ ✗ ●, tamanho da marca.
    width: f32,
    alpha: f32,
    /// 0 = sem preenchimento, 1 = tom claro da cor, 2 = branco.
    fill: u8,
}

impl Style {
    fn default_for(k: Pick) -> Style {
        let (color, width, alpha) = match k {
            Pick::Highlight => (0xFFEB3B, 14.0, 1.0),
            Pick::Underline => (0x1565C0, 1.0, 1.0),
            Pick::Strike => (0xD32F2F, 1.0, 1.0),
            Pick::Pen => (0x1565C0, 2.0, 1.0),
            Pick::Arrow => (0xD32F2F, 2.5, 1.0),
            Pick::Line => (0x000000, 1.5, 1.0),
            Pick::Rect | Pick::Ellipse => (0xD32F2F, 2.0, 1.0),
            Pick::Text => (0x000000, 12.0, 1.0),
            _ => (0x000000, 14.0, 1.0),
        };
        Style { color, width, alpha, fill: 0 }
    }
    fn load(k: Pick) -> Style {
        let d = Style::default_for(k);
        let Some(s) = core::settings::get(&format!("pdf.annot.{k:?}")) else { return d };
        let v: Vec<&str> = s.split(',').collect();
        if v.len() != 4 {
            return d;
        }
        Style {
            color: u32::from_str_radix(v[0], 16).unwrap_or(d.color) & 0xFFFFFF,
            width: v[1].parse().unwrap_or(d.width).clamp(0.5, 96.0),
            alpha: v[2].parse().unwrap_or(d.alpha).clamp(0.1, 1.0),
            fill: v[3].parse().unwrap_or(0).min(2),
        }
    }
    fn store(&self, k: Pick) {
        let _ = core::settings::set(&format!("pdf.annot.{k:?}"), &format!("{:06X},{:.1},{:.2},{}", self.color, self.width, self.alpha, self.fill));
    }
    fn fill_color(&self) -> Option<u32> {
        match self.fill {
            1 => Some(lighten(self.color)),
            2 => Some(0xFFFFFF),
            _ => None,
        }
    }
}

fn lighten(c: u32) -> u32 {
    let f = |s: u32| {
        let v = (c >> s) & 255;
        (v + (255 - v) * 78 / 100) << s
    };
    f(16) | f(8) | f(0)
}

fn rgb(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn rgba(c: u32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied((c >> 16) as u8, (c >> 8) as u8, c as u8, (a * 255.0).round() as u8)
}

fn pick_of(k: Kind) -> Pick {
    match k {
        Kind::Highlight => Pick::Highlight,
        Kind::Underline => Pick::Underline,
        Kind::Strike => Pick::Strike,
        Kind::Ink => Pick::Pen,
        Kind::Line => Pick::Line,
        Kind::Arrow => Pick::Arrow,
        Kind::Rect => Pick::Rect,
        Kind::Ellipse => Pick::Ellipse,
        Kind::Text => Pick::Text,
        Kind::Check => Pick::Check,
        Kind::Cross => Pick::Cross,
        Kind::Dot => Pick::Dot,
    }
}

fn is_stamp(k: Kind) -> bool {
    matches!(k, Kind::Check | Kind::Cross | Kind::Dot)
}

/// Marcas que multiplicam a cor do papel: só o motor as mostra como saem.
fn multiplies(m: &Mark) -> bool {
    m.kind == Kind::Highlight || (m.kind == Kind::Ink && m.font == "m")
}

fn kind_name(m: &Mark) -> &'static str {
    match m.kind {
        Kind::Highlight => "Realce",
        Kind::Underline => "Sublinhado",
        Kind::Strike => "Tachado",
        Kind::Ink if m.font == "m" => "Realce livre",
        Kind::Ink => "Desenho",
        Kind::Line => "Linha",
        Kind::Arrow => "Seta",
        Kind::Rect => "Retângulo",
        Kind::Ellipse => "Elipse",
        Kind::Text => "Texto",
        Kind::Check => "Certo",
        Kind::Cross => "Xis",
        Kind::Dot => "Ponto",
    }
}

fn foreign_name(s: &str) -> &'static str {
    match s {
        "Highlight" => "Realce",
        "Underline" | "Squiggly" => "Sublinhado",
        "StrikeOut" => "Tachado",
        "Ink" => "Desenho",
        "FreeText" => "Texto",
        "Line" | "PolyLine" => "Linha",
        "Square" => "Retângulo",
        "Circle" => "Elipse",
        "Polygon" => "Polígono",
        "Text" => "Nota",
        "Stamp" => "Carimbo",
        _ => "Anotação",
    }
}

// ------------------------------------------------------------------ estado

#[derive(Clone, Debug, PartialEq)]
struct Item {
    id: u64,
    page: usize,
    m: Mark,
}

/// O que o usuário fez (a unidade do desfazer).
#[derive(Clone, Debug, Default, PartialEq)]
struct State {
    marks: Vec<Item>,
    /// Campos com valor diferente do que veio no arquivo.
    values: BTreeMap<String, String>,
    hidden: BTreeSet<usize>,
}

fn field_key(f: &Field) -> String {
    format!("{:?}:{}", f.kind, f.name)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Sel {
    Mark(u64),
    Foreign(usize),
}

struct DragState {
    page: usize,
    id: u64,
    handle: Option<usize>,
    points: Vec<[f32; 2]>,
    from: [f32; 2],
    moved: bool,
}

struct TextEditing {
    /// Marca que está sendo reescrita (None = nova).
    id: Option<u64>,
    page: usize,
    at: [f32; 2],
    /// Largura da caixa (fração da página).
    w: f32,
    text: String,
    style: Style,
    font: String,
    rows: String,
    focus: bool,
}

struct FieldEditing {
    idx: usize,
    text: String,
    focus: bool,
}

struct View {
    /// Página da bandeja (ou do PDF montado): dela vem o texto selecionável.
    base: Page,
    cur: Page,
    next: Option<(Page, Vec<Mark>)>,
    /// Realces já desenhados pelo motor na página mostrada.
    baked: Vec<Mark>,
    sent: Vec<Mark>,
    /// Texto na orientação em que é lido.
    text: Option<Arc<Reading>>,
}

/// O que fazer depois de levar o preenchimento para a bandeja.
pub enum After {
    Close,
    Tool(crate::Tool),
    Side(usize),
    CloseApp,
    Import(Vec<PathBuf>),
}

enum Goal {
    File,
    Tray,
}

enum Req {
    Set(usize, String),
    Hide(usize, bool),
    Bake(usize, Vec<Mark>),
    Save { out: PathBuf, marks: Vec<(usize, Mark)>, flatten: bool, goal: Goal },
}

enum Resp {
    Ready { info: Box<Info>, pages: Vec<Page>, password: Option<String> },
    Failed(String),
    Page { page: usize, doc: Arc<PdfDoc>, baked: Vec<Mark> },
    Saved { out: PathBuf, goal: Goal, report: annot::Report },
    SaveFailed(String),
    Error(String),
}

pub struct AnnotPanel {
    tx: Sender<Req>,
    rx: Receiver<Resp>,
    /// As fontes do PDF só existem para o egui na passada seguinte.
    fonts_at: u64,
    ready: bool,
    failed: Option<String>,
    uids: Vec<u64>,
    password: Option<String>,
    views: Vec<View>,
    info: Info,
    state: State,
    /// Como o documento estava ao abrir a ferramenta.
    opened: State,
    /// Estado gravado em arquivo pela última vez.
    saved: Option<State>,
    saved_file: Option<PathBuf>,
    undo: Vec<State>,
    redo: Vec<State>,
    /// Ajuste contínuo em andamento (um só passo no desfazer).
    adjusting: Option<(u64, &'static str)>,
    next_id: u64,
    pub pick: Pick,
    styles: Vec<(Pick, Style)>,
    text_font: String,
    sel: Option<Sel>,
    drag: Option<DragState>,
    draft: Option<(usize, Mark)>,
    /// Seleção de texto em andamento (página, início, fim).
    text_sel: Option<(usize, usize, usize)>,
    text: Option<TextEditing>,
    field: Option<FieldEditing>,
    focus: Option<usize>,
    choice: Option<(usize, String, bool)>,
    scroll_to: Option<(usize, f32)>,
    current: usize,
    show_fields: i32,
    flatten: i32,
    saving: Option<String>,
    after: Option<After>,
    leave_failed: bool,
    out_saving: Option<State>,
}

impl AnnotPanel {
    fn new(ctx: &egui::Context, pages: Vec<Page>) -> AnnotPanel {
        ensure_fonts(ctx);
        let (tx, req) = channel();
        let (resp, rx) = channel();
        let uids = pages.iter().map(|p| p.uid).collect();
        let c = ctx.clone();
        std::thread::Builder::new()
            .name("filume-annot".into())
            .spawn(move || {
                let tx = resp.clone();
                let c2 = c.clone();
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| worker(pages, req, resp, c))).is_err() {
                    let _ = tx.send(Resp::SaveFailed("Erro interno na ferramenta. Feche-a e abra de novo.".into()));
                    c2.request_repaint();
                }
            })
            .expect("thread de anotações");
        let all = FILL.iter().chain(&MARKUP).chain(&DRAW);
        AnnotPanel {
            tx,
            rx,
            fonts_at: ctx.cumulative_pass_nr(),
            ready: false,
            failed: None,
            uids,
            password: None,
            views: Vec::new(),
            info: Info::default(),
            state: State::default(),
            opened: State::default(),
            saved: None,
            saved_file: None,
            undo: Vec::new(),
            redo: Vec::new(),
            adjusting: None,
            next_id: 1,
            pick: Pick::Select,
            styles: all.map(|i| (i.0, Style::load(i.0))).collect(),
            text_font: core::settings::get("pdf.annot.font").filter(|f| ["sans", "serif", "mono"].contains(&f.split(':').next().unwrap_or(""))).unwrap_or_else(|| "sans".into()),
            sel: None,
            drag: None,
            draft: None,
            text_sel: None,
            text: None,
            field: None,
            focus: None,
            choice: None,
            scroll_to: None,
            current: 0,
            show_fields: core::settings::get_bool("pdf.annot.show_fields", true) as i32,
            flatten: 0,
            saving: None,
            after: None,
            leave_failed: false,
            out_saving: None,
        }
    }

    /// Há algo feito que a bandeja ainda não tem?
    pub fn changed(&self) -> bool {
        self.ready && (self.state != self.opened || self.text.as_ref().is_some_and(|t| !t.text.trim().is_empty()) || self.field_dirty())
    }

    pub fn busy(&self) -> bool {
        self.saving.is_some()
    }

    fn field_dirty(&self) -> bool {
        self.field.as_ref().is_some_and(|e| e.text != self.value(&self.info.fields[e.idx]))
    }

    fn style(&mut self, k: Pick) -> &mut Style {
        let i = self.styles.iter().position(|s| s.0 == k).unwrap_or(0);
        &mut self.styles[i].1
    }

    fn value<'a>(&'a self, f: &'a Field) -> &'a str {
        self.state.values.get(&field_key(f)).map_or_else(|| self.original(f), |v| v.as_str())
    }

    /// Valor do campo como veio no arquivo (num grupo, a opção marcada).
    fn original<'a>(&'a self, f: &'a Field) -> &'a str {
        if matches!(f.kind, FieldKind::Check | FieldKind::Radio) {
            return self.info.fields.iter().find(|g| g.name == f.name && g.kind == f.kind && g.is_on()).map_or("", |g| g.value.as_str());
        }
        &f.value
    }

    // ---- desfazer

    fn snapshot(&mut self) {
        self.undo.push(self.state.clone());
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.adjusting = None;
        self.leave_failed = false;
    }

    /// Como `snapshot`, mas um ajuste contínuo da mesma marca conta uma vez.
    fn snapshot_for(&mut self, id: u64, what: &'static str) {
        if self.adjusting != Some((id, what)) {
            self.snapshot();
            self.adjusting = Some((id, what));
        }
    }

    /// Passa ao estado `to`, mandando ao motor só o que mudou nos campos.
    fn go(&mut self, to: State) {
        let keys: BTreeSet<String> = self.state.values.keys().chain(to.values.keys()).cloned().collect();
        for k in keys {
            if self.state.values.get(&k) != to.values.get(&k) {
                if let Some(f) = self.info.fields.iter().find(|f| field_key(f) == k) {
                    let v = to.values.get(&k).cloned().unwrap_or_else(|| self.original(f).to_string());
                    self.send_value(f, &v);
                }
            }
        }
        for &h in self.state.hidden.symmetric_difference(&to.hidden) {
            let _ = self.tx.send(Req::Hide(h, to.hidden.contains(&h)));
        }
        self.state = to;
        self.adjusting = None;
        self.sel = None;
        self.drag = None;
    }

    fn send_value(&self, f: &Field, v: &str) {
        let id = if matches!(f.kind, FieldKind::Check | FieldKind::Radio) && !v.is_empty() {
            self.info.fields.iter().find(|g| g.name == f.name && g.kind == f.kind && g.on == v).map_or(f.id, |g| g.id)
        } else {
            f.id
        };
        let _ = self.tx.send(Req::Set(id, v.to_string()));
    }

    fn undo(&mut self) -> bool {
        self.finish_edits();
        let Some(s) = self.undo.pop() else { return false };
        self.redo.push(self.state.clone());
        self.go(s);
        true
    }

    fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        self.undo.push(self.state.clone());
        self.go(s);
        true
    }

    // ---- campos

    fn set_value(&mut self, idx: usize, v: String) {
        let f = self.info.fields[idx].clone();
        if self.value(&f) == v {
            return;
        }
        self.snapshot();
        self.send_value(&f, &v);
        if self.original(&f) == v {
            self.state.values.remove(&field_key(&f));
        } else {
            self.state.values.insert(field_key(&f), v);
        }
    }

    fn toggle_field(&mut self, idx: usize) {
        let f = self.info.fields[idx].clone();
        let on = self.value(&f) == f.on;
        match f.kind {
            FieldKind::Check => self.set_value(idx, if on { String::new() } else { f.on }),
            FieldKind::Radio if !on => self.set_value(idx, f.on),
            _ => {}
        }
    }

    fn open_field(&mut self, idx: usize) {
        self.finish_edits();
        self.sel = None;
        self.focus = Some(idx);
        let f = &self.info.fields[idx];
        let v = self.value(f).to_string();
        match f.kind {
            FieldKind::Text => self.field = Some(FieldEditing { idx, text: v, focus: true }),
            FieldKind::Choice => self.choice = Some((idx, v, true)),
            _ => {}
        }
    }

    /// Campo seguinte (ou anterior) que dá para preencher.
    fn step_field(&mut self, dir: i32) {
        let list: Vec<usize> = (0..self.info.fields.len()).filter(|&i| self.info.fields[i].fillable()).collect();
        if list.is_empty() {
            return;
        }
        let k = match self.focus.and_then(|f| list.iter().position(|&i| i == f)) {
            Some(k) => (k as i32 + dir).rem_euclid(list.len() as i32) as usize,
            None => list.iter().position(|&i| self.info.fields[i].page >= self.current).unwrap_or(0),
        };
        let idx = list[k];
        self.finish_edits();
        self.focus = Some(idx);
        let f = &self.info.fields[idx];
        self.scroll_to = Some((f.page, (f.rect[1] + f.rect[3]) / 2.0));
        if f.kind == FieldKind::Text {
            self.open_field(idx);
        }
    }

    fn finish_edits(&mut self) {
        if let Some(e) = self.field.take() {
            self.set_value(e.idx, e.text);
        }
        self.choice = None;
        self.finish_text();
        self.draft = None;
    }

    // ---- textos

    fn finish_text(&mut self) {
        let Some(t) = self.text.take() else { return };
        let empty = t.text.trim().is_empty();
        let m = Mark {
            kind: Kind::Text,
            color: t.style.color,
            width: t.style.width,
            alpha: 1.0,
            fill: None,
            font: t.font,
            text: if t.rows.is_empty() { t.text } else { t.rows },
            points: vec![t.at, [t.w, 0.0]],
        };
        match t.id {
            Some(id) => {
                let same = self.state.marks.iter().any(|i| i.id == id && i.m == m);
                if !same {
                    self.snapshot();
                    if empty {
                        self.state.marks.retain(|i| i.id != id);
                    } else if let Some(i) = self.state.marks.iter_mut().find(|i| i.id == id) {
                        i.m = m;
                    }
                }
            }
            None if !empty => self.add(t.page, m),
            None => {}
        }
    }

    fn start_text(&mut self, page: usize, at: [f32; 2], id: Option<u64>) {
        self.finish_edits();
        self.sel = None;
        let old = id.and_then(|id| self.state.marks.iter().find(|i| i.id == id)).cloned();
        self.text = Some(match old {
            Some(i) => TextEditing {
                id,
                page,
                at: i.m.points[0],
                w: i.m.points.get(1).map_or(1.0 - i.m.points[0][0], |p| p[0]).max(0.02),
                text: i.m.text.replace('\u{b}', ""),
                style: Style { color: i.m.color, width: i.m.width, alpha: 1.0, fill: 0 },
                font: i.m.font.clone(),
                rows: String::new(),
                focus: true,
            },
            None => {
                let style = *self.style(Pick::Text);
                let h = self.views[page].base.source.size_pt().1 as f32;
                // o clique fica no meio da primeira linha
                let at = [at[0].min(0.97), (at[1] - style.width * LEAD / 2.0 / h).clamp(0.0, 0.99)];
                TextEditing { id: None, page, at, w: (0.985 - at[0]).max(0.03), text: String::new(), style, font: self.text_font.clone(), rows: String::new(), focus: true }
            }
        });
    }

    // ---- marcas

    fn add(&mut self, page: usize, m: Mark) {
        self.snapshot();
        self.state.marks.push(Item { id: self.next_id, page, m });
        self.next_id += 1;
    }

    fn delete(&mut self, s: Sel) {
        self.snapshot();
        self.remove(s);
    }

    fn remove(&mut self, s: Sel) {
        match s {
            Sel::Mark(id) => self.state.marks.retain(|i| i.id != id),
            Sel::Foreign(k) => {
                self.state.hidden.insert(k);
                let _ = self.tx.send(Req::Hide(k, true));
            }
        }
        if self.sel == Some(s) {
            self.sel = None;
        }
    }

    fn selected(&self) -> Option<&Item> {
        match self.sel {
            Some(Sel::Mark(id)) => self.state.marks.iter().find(|i| i.id == id),
            _ => None,
        }
    }

    fn poll(&mut self, ctx: &egui::Context) -> Vec<Resp> {
        let mut out = Vec::new();
        if ctx.cumulative_pass_nr() <= self.fonts_at {
            ctx.request_repaint();
            return out;
        }
        while let Ok(r) = self.rx.try_recv() {
            match r {
                Resp::Ready { info, pages, password } => {
                    self.info = *info;
                    self.password = password;
                    self.views = pages.into_iter().map(|p| View { base: p.clone(), cur: p, next: None, baked: Vec::new(), sent: Vec::new(), text: None }).collect();
                    for (page, m) in std::mem::take(&mut self.info.marks) {
                        self.state.marks.push(Item { id: self.next_id, page, m });
                        self.next_id += 1;
                    }
                    self.opened = self.state.clone();
                    self.ready = true;
                }
                Resp::Failed(e) => self.failed = Some(e),
                Resp::Page { page, doc, baked } => {
                    if let Some(v) = self.views.get_mut(page) {
                        v.next = Some((v.base.with_source(Source::Pdf { doc, index: 0 }), baked));
                    }
                }
                r => out.push(r),
            }
        }
        out
    }
}

// ------------------------------------------------------------------ motor em segundo plano

fn worker(pages: Vec<Page>, rx: Receiver<Req>, tx: Sender<Resp>, ctx: egui::Context) {
    let send = |r: Resp| {
        let _ = tx.send(r);
        ctx.request_repaint();
    };
    let prep = || -> Result<(Session, Info, Vec<Page>, Option<String>, Option<PathBuf>), String> {
        if let Some((path, pw)) = original_of(&pages) {
            // sem o arquivo (movido ou apagado) ainda dá para montar a partir da memória
            if path.is_file() {
                let s = Session::open(&path, pw.as_deref())?;
                let i = s.info()?;
                return Ok((s, i, pages.clone(), pw, None));
            }
        }
        // páginas giradas, reordenadas, de imagens ou de vários arquivos
        let tmp = jobs::temp_pdf("preencher-base");
        jobs::write_pdf_progress(&pages, &tmp, 95, &|_, _| {})?;
        let s = Session::open(&tmp, None)?;
        let i = s.info()?;
        let doc = Arc::new(PdfDoc::open(&tmp, None).map_err(|e| e.message)?);
        let list = pages.iter().enumerate().map(|(k, p)| Page { rotation: 0, ..p.with_source(Source::Pdf { doc: doc.clone(), index: k }) }).collect();
        Ok((s, i, list, None, Some(tmp)))
    };
    let (mut s, info, pages, password, temp) = match prep() {
        Ok(r) => r,
        Err(e) => return send(Resp::Failed(e)),
    };
    let mut dirty: BTreeSet<usize> = info.changed.iter().copied().collect();
    let mut bake: BTreeMap<usize, Vec<Mark>> = BTreeMap::new();
    send(Resp::Ready { info: Box::new(info), pages, password });
    let handle = |r: Req, s: &mut Session, dirty: &mut BTreeSet<usize>, bake: &mut BTreeMap<usize, Vec<Mark>>| match r {
        Req::Set(id, v) => match s.set_field(id, &v) {
            Ok(p) => dirty.extend(p),
            Err(e) => send(Resp::Error(e)),
        },
        Req::Hide(id, h) => match s.hide(id, h) {
            Ok(p) => {
                dirty.insert(p);
            }
            Err(e) => send(Resp::Error(e)),
        },
        Req::Bake(p, m) => {
            bake.insert(p, m);
            dirty.insert(p);
        }
        Req::Save { out, marks, flatten, goal } => match s.save(&out, &marks, flatten) {
            Ok(report) => send(Resp::Saved { out, goal, report }),
            Err(e) => send(Resp::SaveFailed(e)),
        },
    };
    loop {
        // primeiro tudo o que foi pedido; só então redesenha as páginas mudadas
        while let Ok(r) = rx.try_recv() {
            handle(r, &mut s, &mut dirty, &mut bake);
        }
        if let Some(p) = dirty.pop_first() {
            let marks = bake.get(&p).cloned().unwrap_or_default();
            match s.page_pdf(p, &marks).and_then(|b| PdfDoc::open_memory(&b, None).map_err(|e| e.message)) {
                Ok(doc) => send(Resp::Page { page: p, doc: Arc::new(doc), baked: marks }),
                Err(e) => send(Resp::Error(e)),
            }
            continue;
        }
        match rx.recv() {
            Ok(r) => handle(r, &mut s, &mut dirty, &mut bake),
            Err(_) => break,
        }
    }
    drop(s);
    if let Some(t) = temp {
        let _ = std::fs::remove_file(t);
    }
}

// ------------------------------------------------------------------ fontes e textos

const FONTS: [&str; 12] = ["sans", "sans:b", "sans:i", "sans:bi", "serif", "serif:b", "serif:i", "serif:bi", "mono", "mono:b", "mono:i", "mono:bi"];

/// Põe no egui as mesmas fontes que o motor embute no PDF.
fn ensure_fonts(ctx: &egui::Context) {
    let mut defs = ctx.fonts(|f| f.definitions().clone());
    if defs.families.contains_key(&FontFamily::Name("pdf-sans".into())) {
        return;
    }
    let fallback = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    for f in FONTS {
        let name = format!("pdf-{f}");
        let mut fam = Vec::new();
        if let Some(data) = annot::font_path(f).and_then(|p| std::fs::read(p).ok()) {
            defs.font_data.insert(name.clone(), Arc::new(egui::FontData::from_owned(data)));
            fam.push(name.clone());
        }
        // sem os ícones: eles trocariam letras da área de uso privado
        fam.extend(fallback.iter().filter(|n| *n != "icons").cloned());
        defs.families.insert(FontFamily::Name(name.into()), fam);
    }
    ctx.set_fonts(defs);
}

fn text_font_id(f: &str, size: f32) -> FontId {
    let f = if FONTS.contains(&f) { f } else { "sans" };
    FontId::new(size.max(1.0), FontFamily::Name(format!("pdf-{f}").into()))
}

fn rows_of(text: &str) -> Vec<&str> {
    text.split(['\n', '\u{b}']).collect()
}

/// Tamanho do texto em pontos.
fn text_size(ctx: &egui::Context, m: &Mark) -> Vec2 {
    let rows = rows_of(&m.text);
    let k = 40.0;
    let w = ctx.fonts_mut(|f| rows.iter().map(|r| f.layout_no_wrap(r.to_string(), text_font_id(&m.font, k), Color32::BLACK).size().x).fold(0.0, f32::max));
    Vec2::new(w / k * m.width, rows.len() as f32 * LEAD * m.width)
}

fn layout_job(text: &str, f: &str, size: f32, color: Color32, wrap: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), text_font_id(f, size), color, wrap);
    for s in &mut job.sections {
        s.format.line_height = Some(size * LEAD);
    }
    job
}

/// Linhas como apareceram na tela: `\n` digitado, `\v` automático.
fn galley_rows(g: &egui::Galley) -> String {
    let mut o = String::new();
    for (i, r) in g.rows.iter().enumerate() {
        o.extend(r.row.glyphs.iter().map(|g| g.chr));
        if i + 1 < g.rows.len() {
            o.push(if r.row.ends_with_newline { '\n' } else { '\u{b}' });
        }
    }
    o
}

/// Refaz as quebras automáticas de um texto para a largura dada (pontos).
fn rewrap(ctx: &egui::Context, m: &mut Mark, width_pt: f32) {
    let k = 40.0;
    let plain = m.text.replace('\u{b}', "");
    let job = layout_job(&plain, &m.font, k, Color32::BLACK, (width_pt / m.width * k).max(k));
    m.text = galley_rows(&ctx.fonts_mut(|f| f.layout_job(job)));
}

// ------------------------------------------------------------------ texto da página

/// Sentido em que o texto da página é lido, na tela.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Dir {
    Normal,
    Down,
    Up,
    Inverted,
}

impl Dir {
    fn code(self) -> &'static str {
        match self {
            Dir::Normal => "",
            Dir::Down => "v",
            Dir::Up => "^",
            Dir::Inverted => "a",
        }
    }
    /// Da tela para a orientação de leitura.
    fn read(self, [x, y]: [f32; 2]) -> [f32; 2] {
        match self {
            Dir::Normal => [x, y],
            Dir::Down => [y, 1.0 - x],
            Dir::Up => [1.0 - y, x],
            Dir::Inverted => [1.0 - x, 1.0 - y],
        }
    }
    fn show(self, [x, y]: [f32; 2]) -> [f32; 2] {
        match self {
            Dir::Normal => [x, y],
            Dir::Down => [1.0 - y, x],
            Dir::Up => [y, 1.0 - x],
            Dir::Inverted => [1.0 - x, 1.0 - y],
        }
    }
}

struct Reading {
    dir: Dir,
    t: PageText,
}

fn map_rect(r: [f32; 4], f: impl Fn([f32; 2]) -> [f32; 2]) -> [f32; 4] {
    let (a, b) = (f([r[0], r[1]]), f([r[2], r[3]]));
    [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])]
}

/// O extrator pode devolver as linhas de uma página girada de baixo para cima;
/// aí a seleção entre duas linhas pegaria o avesso. Se a maioria sobe, inverte
/// a ordem das linhas (sem mexer na ordem das letras).
fn in_reading_order(chars: Vec<core::TextChar>) -> Vec<core::TextChar> {
    let mut lines: Vec<(Vec<core::TextChar>, Option<(f32, f32)>)> = vec![(vec![], None)];
    for c in chars {
        let cur = lines.last_mut().unwrap();
        let at = c.rect.filter(|_| !c.ch.is_whitespace()).map(|r| ((r[1] + r[3]) / 2.0, r[3] - r[1]));
        let ended = cur.0.last().is_some_and(|l| l.ch == '\n') && c.ch != '\n';
        let jumped = matches!((cur.1, at), (Some((y, h)), Some((y2, h2))) if (y2 - y).abs() > h.max(h2) * 0.7);
        if ended || jumped {
            lines.push((vec![c], at));
        } else {
            cur.0.push(c);
            cur.1 = cur.1.or(at);
        }
    }
    let ys: Vec<f32> = lines.iter().filter_map(|l| l.1.map(|v| v.0)).collect();
    let up = ys.windows(2).filter(|w| w[1] < w[0]).count();
    if up * 2 > ys.len().saturating_sub(1) {
        lines.reverse();
    }
    lines.into_iter().flat_map(|l| l.0).collect()
}

impl Reading {
    fn new(t: &PageText, w: f32, h: f32) -> Reading {
        // vota pelo passo entre letras vizinhas da mesma palavra
        let mut votes = [0usize; 4];
        for p in t.chars.windows(2) {
            let (Some(a), Some(b)) = (p[0].rect, p[1].rect) else { continue };
            if p[0].ch.is_whitespace() || p[1].ch.is_whitespace() {
                continue;
            }
            let dx = (b[0] + b[2] - a[0] - a[2]) / 2.0 * w;
            let dy = (b[1] + b[3] - a[1] - a[3]) / 2.0 * h;
            if dx.abs().max(dy.abs()) > 0.05 * w.min(h) {
                continue;
            }
            votes[if dx.abs() >= dy.abs() { if dx >= 0.0 { 0 } else { 3 } } else if dy > 0.0 { 1 } else { 2 }] += 1;
        }
        let best = (0..4).rev().max_by_key(|&i| votes[i]).unwrap_or(0);
        let dir = [Dir::Normal, Dir::Down, Dir::Up, Dir::Inverted][best];
        let chars = t.chars.iter().map(|c| core::TextChar { ch: c.ch, rect: c.rect.map(|r| map_rect(r, |p| dir.read(p))) }).collect();
        Reading { dir, t: PageText { chars: in_reading_order(chars) } }
    }
    fn nearest(&self, p: [f32; 2]) -> Option<usize> {
        let q = self.dir.read(p);
        crate::nearest_char(&self.t, (q[0], q[1]))
    }
    /// O ponto está em cima (ou bem perto) de uma letra?
    fn over(&self, p: [f32; 2]) -> bool {
        let q = self.dir.read(p);
        self.t.chars.iter().any(|c| {
            c.rect.is_some_and(|r| {
                let h = (r[3] - r[1]).max(0.004);
                !c.ch.is_whitespace() && q[0] >= r[0] - h * 0.6 && q[0] <= r[2] + h * 0.6 && q[1] >= r[1] - h * 0.5 && q[1] <= r[3] + h * 0.5
            })
        })
    }
    /// Um retângulo por linha, na tela.
    fn lines(&self, a: usize, b: usize) -> Vec<[f32; 4]> {
        crate::redact_ui::text_rects(&self.t, a.min(b), a.max(b)).into_iter().map(|r| map_rect(r, |p| self.dir.show(p))).collect()
    }
}

// ------------------------------------------------------------------ geometria e desenho

/// Página na tela: conversões entre frações, pontos e pixels.
#[derive(Clone, Copy)]
struct Place {
    rect: Rect,
    /// Tamanho da página em pontos.
    size: Vec2,
}

impl Place {
    fn px(&self, p: [f32; 2]) -> Pos2 {
        self.rect.min + Vec2::new(p[0] * self.rect.width(), p[1] * self.rect.height())
    }
    fn uv(&self, p: Pos2) -> [f32; 2] {
        [((p.x - self.rect.left()) / self.rect.width()).clamp(0.0, 1.0), ((p.y - self.rect.top()) / self.rect.height()).clamp(0.0, 1.0)]
    }
    /// Pixels por ponto.
    fn k(&self) -> f32 {
        self.rect.width() / self.size.x
    }
    fn area(&self, r: [f32; 4]) -> Rect {
        Rect::from_min_max(self.px([r[0], r[1]]), self.px([r[2], r[3]]))
    }
}

/// Caixa da marca na tela.
fn bounds(ctx: &egui::Context, pl: &Place, m: &Mark) -> Rect {
    if m.kind == Kind::Text {
        return Rect::from_min_size(pl.px(m.points[0]), text_size(ctx, m) * pl.k());
    }
    Rect::from_points(&m.points.iter().map(|p| pl.px(*p)).collect::<Vec<_>>())
}

fn seg_dist(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let d = b - a;
    let t = if d.length_sq() > 0.0 { ((p - a).dot(d) / d.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
    p.distance(a + d * t)
}

fn hit(ctx: &egui::Context, pl: &Place, m: &Mark, p: Pos2) -> bool {
    let near = m.width * pl.k() / 2.0 + 5.0;
    match m.kind {
        Kind::Highlight | Kind::Underline | Kind::Strike => m.points.chunks_exact(2).any(|c| Rect::from_two_pos(pl.px(c[0]), pl.px(c[1])).expand(2.0).contains(p)),
        Kind::Ink | Kind::Line | Kind::Arrow => {
            let v: Vec<Pos2> = m.points.iter().map(|q| pl.px(*q)).collect();
            v.len() == 1 && v[0].distance(p) <= near || v.windows(2).any(|w| seg_dist(p, w[0], w[1]) <= near)
        }
        Kind::Rect | Kind::Ellipse => {
            let b = bounds(ctx, pl, m);
            // vazia: só o contorno, para o que está dentro continuar clicável
            b.expand(near).contains(p) && (m.fill.is_some() || !b.shrink(near.min(b.width().min(b.height()) / 3.0)).contains(p))
        }
        _ => bounds(ctx, pl, m).expand(4.0).contains(p),
    }
}

/// Ponta da seta: (fim da haste, triângulo). A mesma conta da gravação.
fn arrow_head(a: Pos2, b: Pos2, w: f32, k: f32) -> (Pos2, [Pos2; 3]) {
    let len = a.distance(b);
    if len < 0.01 {
        return (b, [b; 3]);
    }
    let d = (b - a) / len;
    let hl = ((w * 4.0 + 5.0) * k).min(len);
    let hw = hl * 0.42;
    let base = b - d * hl;
    let n = Vec2::new(-d.y, d.x) * hw;
    (b - d * hl * 0.8, [b, base + n, base - n])
}

/// Traço do sublinhado ou tachado (a mesma conta da gravação).
fn text_rule(r: Rect, under: bool, dir: &str) -> ([Pos2; 2], f32) {
    let vert = dir == "v" || dir == "^";
    let inv = dir == "v" || dir == "a";
    let g = if vert { r.width() } else { r.height() };
    let t = g * match (under, inv) {
        (true, true) => 0.06,
        (true, false) => 0.94,
        (false, true) => 0.44,
        (false, false) => 0.56,
    };
    if vert {
        ([Pos2::new(r.left() + t, r.top()), Pos2::new(r.left() + t, r.bottom())], g * 0.065)
    } else {
        ([Pos2::new(r.left(), r.top() + t), Pos2::new(r.right(), r.top() + t)], g * 0.065)
    }
}

fn round_line(painter: &egui::Painter, v: &[Pos2], w: f32, c: Color32) {
    if v.len() > 1 {
        painter.add(Shape::line(v.to_vec(), Stroke::new(w, c)));
    }
    // pontas redondas (só opacas: com transparência a sobreposição apareceria)
    if c.a() == 255 && w > 2.0 {
        for p in [v.first(), v.last()].into_iter().flatten() {
            painter.circle_filled(*p, w / 2.0, c);
        }
    } else if v.len() == 1 {
        painter.circle_filled(v[0], w / 2.0, c);
    }
}

fn draw_mark(painter: &egui::Painter, pl: &Place, m: &Mark) {
    let k = pl.k();
    let c = rgba(m.color, m.alpha);
    let w = m.width * k;
    let pts: Vec<Pos2> = m.points.iter().map(|p| pl.px(*p)).collect();
    match m.kind {
        // provisório: em seguida o motor desenha o realce por baixo das letras
        Kind::Highlight => {
            for q in pts.chunks_exact(2) {
                painter.rect_filled(Rect::from_two_pos(q[0], q[1]), CornerRadius::ZERO, rgba(m.color, 0.5));
            }
        }
        Kind::Underline | Kind::Strike => {
            for q in pts.chunks_exact(2) {
                let (l, t) = text_rule(Rect::from_two_pos(q[0], q[1]), m.kind == Kind::Underline, &m.font);
                painter.line_segment(l, Stroke::new(t.max(0.6 * k), c));
            }
        }
        Kind::Ink => round_line(painter, &pts, w, if m.font == "m" { rgba(m.color, 0.5 * m.alpha) } else { c }),
        Kind::Line => round_line(painter, &pts[..2], w, c),
        Kind::Arrow => {
            let (end, tri) = arrow_head(pts[0], pts[1], m.width, k);
            round_line(painter, &[pts[0], end], w, c);
            painter.add(Shape::convex_polygon(tri.to_vec(), c, Stroke::NONE));
        }
        Kind::Rect => {
            let r = Rect::from_two_pos(pts[0], pts[1]);
            painter.rect(r, CornerRadius::ZERO, m.fill.map_or(Color32::TRANSPARENT, |f| rgba(f, m.alpha)), Stroke::new(w, c), StrokeKind::Middle);
        }
        Kind::Ellipse | Kind::Dot => {
            let r = Rect::from_two_pos(pts[0], pts[1]);
            let v: Vec<Pos2> = (0..72)
                .map(|i| {
                    let a = i as f32 / 72.0 * std::f32::consts::TAU;
                    r.center() + Vec2::new(a.cos() * r.width() / 2.0, a.sin() * r.height() / 2.0)
                })
                .collect();
            if m.kind == Kind::Dot {
                painter.add(Shape::convex_polygon(v, c, Stroke::NONE));
            } else {
                if let Some(f) = m.fill {
                    painter.add(Shape::convex_polygon(v.clone(), rgba(f, m.alpha), Stroke::NONE));
                }
                painter.add(Shape::closed_line(v, Stroke::new(w, c)));
            }
        }
        Kind::Check | Kind::Cross => {
            let r = Rect::from_two_pos(pts[0], pts[1]);
            let q = |x: f32, y: f32| r.min + Vec2::new(x * r.width(), y * r.height());
            if m.kind == Kind::Check {
                let v = [q(0.04, 0.56), q(0.36, 0.9), q(0.96, 0.1)];
                round_line(painter, &v, w, c);
                painter.circle_filled(v[1], w / 2.0, c);
            } else {
                round_line(painter, &[q(0.06, 0.06), q(0.94, 0.94)], w, c);
                round_line(painter, &[q(0.94, 0.06), q(0.06, 0.94)], w, c);
            }
        }
        Kind::Text => {
            for (i, row) in rows_of(&m.text).iter().enumerate() {
                let g = painter.layout_job(layout_job(row, &m.font, w, c, f32::INFINITY));
                painter.galley(pts[0] + Vec2::new(0.0, i as f32 * LEAD * w), g, c);
            }
        }
    }
}

/// Alças da marca selecionada (índice, posição).
fn handles(ctx: &egui::Context, pl: &Place, m: &Mark) -> Vec<(usize, Pos2)> {
    match m.kind {
        Kind::Line | Kind::Arrow => vec![(0, pl.px(m.points[0])), (1, pl.px(m.points[1]))],
        Kind::Rect | Kind::Ellipse | Kind::Check | Kind::Cross | Kind::Dot => {
            let r = Rect::from_two_pos(pl.px(m.points[0]), pl.px(m.points[1]));
            vec![(0, r.left_top()), (1, r.right_top()), (2, r.right_bottom()), (3, r.left_bottom())]
        }
        // largura da caixa de texto
        Kind::Text => {
            let b = text_frame(ctx, pl, m);
            vec![(0, b.right_center())]
        }
        _ => Vec::new(),
    }
}

/// Moldura do texto selecionado: a largura da caixa quando há quebra automática.
fn text_frame(ctx: &egui::Context, pl: &Place, m: &Mark) -> Rect {
    let b = bounds(ctx, pl, m).expand(4.0);
    if m.text.contains('\u{b}') {
        if let Some(p) = m.points.get(1) {
            return b.with_max_x((b.left() + 4.0 + p[0] * pl.rect.width() + 4.0).max(b.right()));
        }
    }
    b
}

/// Shift: linhas em múltiplos de 45°, formas quadradas.
fn constrain(pl: &Place, kind: Kind, a: [f32; 2], b: Pos2) -> [f32; 2] {
    let o = pl.px(a);
    let d = b - o;
    let q = if matches!(kind, Kind::Line | Kind::Arrow | Kind::Ink) {
        let ang = (d.angle() / std::f32::consts::FRAC_PI_4).round() * std::f32::consts::FRAC_PI_4;
        o + Vec2::angled(ang) * d.length()
    } else {
        let s = d.x.abs().max(d.y.abs());
        o + Vec2::new(s.copysign(d.x), s.copysign(d.y))
    };
    pl.uv(q)
}

/// Tira pontos que não mudam o desenho (Ramer–Douglas–Peucker, em pontos).
fn simplify(p: &[[f32; 2]], size: Vec2, eps: f32) -> Vec<[f32; 2]> {
    if p.len() < 3 {
        return p.to_vec();
    }
    let at = |i: usize| Pos2::new(p[i][0] * size.x, p[i][1] * size.y);
    let mut keep = vec![false; p.len()];
    keep[0] = true;
    keep[p.len() - 1] = true;
    let mut todo = vec![(0, p.len() - 1)];
    while let Some((a, b)) = todo.pop() {
        let Some((i, d)) = (a + 1..b).map(|i| (i, seg_dist(at(i), at(a), at(b)))).max_by(|x, y| x.1.total_cmp(&y.1)) else { continue };
        if d > eps {
            keep[i] = true;
            todo.push((a, i));
            todo.push((i, b));
        }
    }
    p.iter().zip(keep).filter(|(_, k)| *k).map(|(q, _)| *q).collect()
}

fn move_points(m: &mut Mark, from: &[[f32; 2]], d: [f32; 2]) {
    let n = if m.kind == Kind::Text { 1 } else { from.len() };
    let lim = |k: usize| {
        let lo = from[..n].iter().map(|p| p[k]).fold(f32::MAX, f32::min);
        let hi = from[..n].iter().map(|p| p[k]).fold(f32::MIN, f32::max);
        d[k].clamp(-lo, (1.0 - hi).max(-lo))
    };
    let d = [lim(0), lim(1)];
    for (q, p) in m.points.iter_mut().zip(from).take(n) {
        *q = [p[0] + d[0], p[1] + d[1]];
    }
}

fn resize_points(m: &mut Mark, from: &[[f32; 2]], handle: usize, to: [f32; 2]) {
    match m.kind {
        Kind::Line | Kind::Arrow => m.points[handle] = to,
        Kind::Text => {}
        _ => {
            let (x0, x1) = (from[0][0].min(from[1][0]), from[0][0].max(from[1][0]));
            let (y0, y1) = (from[0][1].min(from[1][1]), from[0][1].max(from[1][1]));
            let fixed = [[x1, y1], [x0, y1], [x0, y0], [x1, y0]][handle];
            m.points = vec![[fixed[0].min(to[0]), fixed[1].min(to[1])], [fixed[0].max(to[0]), fixed[1].max(to[1])]];
        }
    }
}

// ------------------------------------------------------------------ integração com o app

impl PdfApp {
    pub(crate) fn toggle_annot(&mut self, ctx: &egui::Context) {
        if self.annot.is_some() {
            self.annot_leave(ctx, After::Close);
            return;
        }
        if self.ws.is_empty() {
            self.toasts.info("Abra um PDF para preencher ou destacar.");
            return;
        }
        if self.compress.as_ref().is_some_and(|c| c.busy())
            || self.merge.as_ref().is_some_and(|m| m.busy())
            || self.split.as_ref().is_some_and(|m| m.busy())
            || self.protect.as_ref().is_some_and(|m| m.busy())
            || self.redact.as_ref().is_some_and(|m| m.busy())
            || self.busy()
        {
            self.toasts.info("Aguarde a operação atual terminar.");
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
        self.extract = None;
        self.sel = None;
        let pages = self.pages_for(crate::Scope::All);
        let mut a = AnnotPanel::new(ctx, pages);
        // continua na página que estava aberta
        let at = if self.view == crate::ViewMode::Reader { self.reader_current } else { self.ws.selected_indices().first().copied().unwrap_or(0) };
        if at > 0 {
            a.scroll_to = Some((at, 0.0));
        }
        self.annot = Some(a);
    }

    /// Fecha a ferramenta levando o que foi feito para a bandeja; `after` roda no fim.
    pub(crate) fn annot_leave(&mut self, ctx: &egui::Context, after: After) {
        let Some(a) = &mut self.annot else { return self.annot_after(ctx, after) };
        if a.busy() {
            self.toasts.info("Aguarde o salvamento terminar.");
            return;
        }
        if a.ready {
            a.finish_edits();
        }
        if !a.changed() || a.leave_failed {
            self.annot = None;
            self.annot_after(ctx, after);
            return;
        }
        a.saving = Some("Aplicando às páginas…".into());
        a.after = Some(after);
        a.out_saving = Some(a.state.clone());
        let marks = a.state.marks.iter().map(|i| (i.page, i.m.clone())).collect();
        let _ = a.tx.send(Req::Save { out: jobs::temp_pdf("preenchido"), marks, flatten: false, goal: Goal::Tray });
    }

    fn annot_after(&mut self, ctx: &egui::Context, after: After) {
        match after {
            After::Close => {}
            After::Tool(crate::Tool::Print) => {
                let def = self.profiles.default_print().map(|p| p.id.clone());
                self.open_print(ctx, def);
            }
            After::Tool(crate::Tool::SaveImages) => self.dialog = crate::Dialog::SaveImages { fmt: core::ImageFormat::Png, dpi: 200, scope: crate::Scope::All },
            After::Tool(t) => {
                if t.look(&theme::palette(ctx)).3 {
                    // itens com submenu: a ferramenta fechou, falta escolher a opção
                    self.toasts.info(format!("Preenchimento aplicado às páginas. Clique em {} de novo para escolher.", t.look(&theme::palette(ctx)).1));
                } else {
                    self.tool_action(ctx, t);
                }
            }
            After::Side(w) => self.open_side(ctx, w),
            After::CloseApp => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            After::Import(paths) => self.import(ctx, paths, None),
        }
    }

    /// Clique na barra de ferramentas com o Preencher aberto.
    pub(crate) fn annot_tool(&mut self, ctx: &egui::Context, t: crate::Tool) {
        if t == crate::Tool::SavePdf {
            self.annot_save();
        } else {
            self.annot_leave(ctx, After::Tool(t));
        }
    }

    pub(crate) fn annot_undo(&mut self, redo: bool) {
        if let Some(a) = &mut self.annot {
            if a.ready && !a.busy() {
                let _ = if redo { a.redo() } else { a.undo() };
            }
        }
    }

    pub(crate) fn annot_can_undo(&self) -> (bool, bool) {
        self.annot.as_ref().map_or((false, false), |a| (!a.undo.is_empty(), !a.redo.is_empty()))
    }

    pub(crate) fn annot_save(&mut self) {
        let Some(a) = &mut self.annot else { return };
        if !a.ready || a.busy() {
            return;
        }
        a.finish_edits();
        let base = self.doc_name.clone().unwrap_or_else(|| "documento".into());
        let name = if base.ends_with("(preenchido)") { format!("{base}.pdf") } else { format!("{base} (preenchido).pdf") };
        let d = self.dialog_dir(rfd::FileDialog::new()).set_title("Salvar PDF preenchido").set_file_name(&name).add_filter("PDF", &["pdf"]);
        let Some(mut out) = d.save_file() else { return };
        if out.extension().is_none() {
            out.set_extension("pdf");
        }
        self.remember_dir(&out);
        let a = self.annot.as_mut().unwrap();
        a.saving = Some("Salvando e conferindo…".into());
        a.out_saving = Some(a.state.clone());
        a.saved_file = None;
        let marks = a.state.marks.iter().map(|i| (i.page, i.m.clone())).collect();
        let _ = a.tx.send(Req::Save { out, marks, flatten: a.flatten != 0, goal: Goal::File });
    }

    fn annot_poll(&mut self, ctx: &egui::Context) {
        let Some(a) = &mut self.annot else { return };
        for r in a.poll(ctx) {
            let Some(a) = &mut self.annot else { return };
            match r {
                Resp::Error(e) => self.toasts.error(e),
                Resp::SaveFailed(e) => {
                    a.saving = None;
                    if a.after.take().is_some() {
                        a.leave_failed = true;
                        self.toasts.error(format!("{e} Feche de novo para descartar o que foi feito."));
                    } else {
                        self.toasts.error(e);
                    }
                }
                Resp::Saved { out, goal: Goal::File, report } => {
                    a.saving = None;
                    a.saved = a.out_saving.take();
                    a.saved_file = Some(out.clone());
                    core::recents::add(&out, "filume.pdf", core::Kind::Pdf);
                    let name = out.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    self.toasts.success(format!("PDF salvo e conferido: {name}"));
                    if !report.missing.is_empty() {
                        self.toasts.warning(format!("Nenhuma fonte instalada tem: {} (saiu como “?”).", report.missing));
                    }
                }
                Resp::Saved { out, goal: Goal::Tray, .. } => {
                    a.saving = None;
                    let on_disk = a.saved.is_some() && a.saved == a.out_saving.take();
                    let after = a.after.take().unwrap_or(After::Close);
                    match PdfDoc::open(&out, a.password.as_deref()) {
                        Ok(doc) if doc.page_count() == a.uids.len() => {
                            let was_dirty = self.ws.dirty;
                            let uids = std::mem::take(&mut a.uids);
                            self.ws.apply_document(&uids, Arc::new(doc));
                            // já salvo em arquivo: nada a perguntar ao fechar
                            self.ws.dirty = was_dirty || !on_disk;
                            self.annot = None;
                            self.annot_after(ctx, after);
                        }
                        Ok(_) => self.toasts.error("O número de páginas mudou. Salve em arquivo e abra-o de novo."),
                        Err(e) => self.toasts.error(e.message),
                    }
                    return;
                }
                _ => {}
            }
        }
    }

    // ---------------------------------------------------------------- painel direito

    pub(crate) fn annot_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.annot_poll(&ctx);
        let p = theme::palette(&ctx);
        let Some(a) = &mut self.annot else { return };
        let mut action = "";
        panel_frame(&p).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if panel_header(ui, &p, icons::HIGHLIGHT, "Preencher e destacar", "Formulários, textos, marca-texto e setas") {
                action = "close";
            }
            ui.add_space(8.0);
            if let Some(e) = &a.failed {
                note(ui, &p, icons::WARNING_CIRCLE, p.danger, e);
                return;
            }
            if !a.ready {
                ui.label(widgets::muted(ui, "Preparando as páginas…"));
                return;
            }
            // rodapé fixo com as ações
            let foot = if a.busy() { 76.0 } else { 114.0 };
            let body_h = (ui.available_height() - foot).max(120.0);
            // sem rolar arrastando: um clique com a mão tremida deslocaria os botões
            let source = egui::scroll_area::ScrollSource { drag: false, ..Default::default() };
            egui::ScrollArea::vertical().scroll_source(source).max_height(body_h).min_scrolled_height(body_h).auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.add_enabled_ui(!a.busy(), |ui| {
                    tool_grid(ui, &p, "Preencher", &FILL, a);
                    tool_grid(ui, &p, "Destacar texto", &MARKUP, a);
                    tool_grid(ui, &p, "Desenhar", &DRAW, a);
                    ui.add_space(4.0);
                    properties(ui, &p, a);
                    ui.add_space(4.0);
                    form_card(ui, &p, a);
                    warnings(ui, &p, a);
                    ui.add_space(8.0);
                });
            });
            ui.add_space(6.0);
            let w = ui.available_width() - 12.0;
            ui.set_width(w);
            if let Some(s) = &a.saving {
                ui.label(RichText::new(s).font(font(13.5)).color(p.text));
                ui.add_space(4.0);
                widgets::linear_progress(ui, None);
                ctx.request_repaint_after(std::time::Duration::from_millis(60));
                return;
            }
            ui.scope(|ui| {
                ui.set_max_width(w);
                toggle_row(ui, &p, &mut a.flatten, "Achatar ao salvar", "Depois ninguém edita nem apaga");
            });
            ui.horizontal(|ui| {
                if widgets::button_sized(ui, BtnKind::Filled, Some(icons::FLOPPY_DISK), "Salvar PDF…", 40.0, true).on_hover_text("Ctrl+S").clicked() {
                    action = "save";
                }
                if a.saved_file.is_some() && a.saved.as_ref() == Some(&a.state) {
                    if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::EYE), "Conferir", 40.0, true).on_hover_text("Abre o arquivo salvo numa nova janela").clicked() {
                        action = "check";
                    }
                } else if a.state != a.opened && widgets::button_sized(ui, BtnKind::Text, None, "Descartar", 40.0, true).on_hover_text("Volta ao que estava no arquivo (dá para desfazer)").clicked() {
                    action = "discard";
                }
            });
        });
        match action {
            "close" => self.annot_leave(&ctx, After::Close),
            "save" => self.annot_save(),
            "check" => {
                if let Some(f) = self.annot.as_ref().and_then(|a| a.saved_file.clone()) {
                    self.preview_temp(&f);
                }
            }
            "discard" => {
                let a = self.annot.as_mut().unwrap();
                a.text = None;
                a.field = None;
                a.snapshot();
                let to = a.opened.clone();
                a.go(to);
            }
            _ => {}
        }
    }

    // ---------------------------------------------------------------- páginas

    pub(crate) fn annot_view(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // o painel sai de `self` durante o desenho (as miniaturas usam `self`)
        let Some(mut a) = self.annot.take() else { return };
        if !a.ready {
            if a.failed.is_none() {
                ui.centered_and_justified(|ui| widgets::loading_indicator(ui, 40.0));
            } else {
                ui.centered_and_justified(|ui| ui.label(widgets::muted(ui, "Não foi possível abrir este documento na ferramenta.")));
            }
            self.annot = Some(a);
            return;
        }
        let blocked = a.busy() || !matches!(self.dialog, crate::Dialog::None) || self.options_open;
        let mut key = "";
        if !blocked {
            key = annot_keys(&ctx, &mut a);
        }
        self.annot_bar(ui, &mut a);
        ui.add_space(4.0);
        ui.add_enabled_ui(!a.busy(), |ui| self.annot_pages(ui, &mut a));
        self.annot = Some(a);
        match key {
            "save" => self.annot_save(),
            "print" => self.annot_leave(&ctx, After::Tool(crate::Tool::Print)),
            _ => {}
        }
    }

    fn annot_bar(&mut self, ui: &mut egui::Ui, a: &mut AnnotPanel) {
        let p = theme::palette(ui.ctx());
        let n = a.views.len();
        ui.horizontal(|ui| {
            ui.set_height(40.0);
            let mut go = None;
            if widgets::icon_button_sized(ui, icons::CARET_UP, "Página anterior (PgUp)", 36.0, Some(p.text)).clicked() {
                go = Some(a.current.saturating_sub(1));
            }
            ui.label(RichText::new(format!("{} / {n}", (a.current + 1).min(n))).font(font_semibold(14.0)));
            if widgets::icon_button_sized(ui, icons::CARET_DOWN, "Próxima página (PgDn)", 36.0, Some(p.text)).clicked() {
                go = Some((a.current + 1).min(n.saturating_sub(1)));
            }
            if let Some(g) = go {
                a.scroll_to = Some((g, 0.0));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let zoom = &mut self.reader_zoom;
                if widgets::icon_button_sized(ui, icons::MAGNIFYING_GLASS_PLUS, "Aumentar", 36.0, Some(p.text)).clicked() {
                    *zoom = (*zoom * 1.15).min(3.0);
                }
                ui.label(RichText::new(format!("{:.0}%", *zoom * 100.0)).color(p.text_muted));
                if widgets::icon_button_sized(ui, icons::MAGNIFYING_GLASS_MINUS, "Diminuir", 36.0, Some(p.text)).clicked() {
                    *zoom = (*zoom / 1.15).max(0.4);
                }
                ui.add_space(6.0);
                let hint = if a.text.is_some() {
                    "Clique fora ou Esc para terminar o texto"
                } else if a.field.is_some() {
                    "Tab: próximo campo · Enter: confirma · Esc: cancela"
                } else {
                    match a.sel {
                        Some(Sel::Mark(_)) => "Arraste para mover · alças mudam o tamanho · Del exclui",
                        Some(Sel::Foreign(_)) => "Anotação de outro programa · Del exclui",
                        None => FILL.iter().chain(&MARKUP).chain(&DRAW).find(|t| t.0 == a.pick).map_or("", |t| t.3),
                    }
                };
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add_space(10.0);
                    ui.add(egui::Label::new(RichText::new(hint).font(font(12.5)).color(p.text_muted)).truncate()).on_hover_text(hint);
                });
            });
        });
    }

    fn annot_pages(&mut self, ui: &mut egui::Ui, a: &mut AnnotPanel) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let zoom_delta = ctx.input(|i| if i.modifiers.command { i.raw_scroll_delta.y } else { 0.0 });
        if zoom_delta != 0.0 && ui.rect_contains_pointer(ui.max_rect()) {
            self.reader_zoom = (self.reader_zoom * (1.0 + zoom_delta * 0.0015)).clamp(0.4, 3.0);
        }
        // realces: o motor desenha (menos o que está sendo arrastado)
        if a.drag.is_none() {
            for (i, v) in a.views.iter_mut().enumerate() {
                let want: Vec<Mark> = a.state.marks.iter().filter(|m| m.page == i && multiplies(&m.m)).map(|m| m.m.clone()).collect();
                if want != v.sent {
                    v.sent = want.clone();
                    let _ = a.tx.send(Req::Bake(i, want));
                }
            }
        }
        let zoom = self.reader_zoom;
        let mut scroll = egui::ScrollArea::both().id_salt("annot-pages").auto_shrink([false, false]);
        if zoom_delta != 0.0 {
            scroll = scroll.scroll_source(egui::scroll_area::ScrollSource { mouse_wheel: false, ..Default::default() });
        } else {
            // arrastar desenha; a rolagem é pela roda e pela barra
            scroll = scroll.scroll_source(egui::scroll_area::ScrollSource { drag: false, ..Default::default() });
        }
        let jump = a.scroll_to.take();
        scroll.show(ui, |ui| {
            let avail = ui.available_width();
            let page_w = (avail - 48.0).clamp(200.0, 880.0) * zoom;
            let content_w = (page_w + 48.0).max(avail);
            let viewport = ui.clip_rect();
            let mut y = ui.cursor().top() + 12.0;
            let x0 = ui.cursor().left();
            let mut best = f32::MAX;
            for i in 0..a.views.len() {
                let base = a.views[i].base.clone();
                let (w, h) = base.source.size_pt();
                let size = Vec2::new((w as f32).max(1.0), (h as f32).max(1.0));
                let ph = page_w * size.y / size.x;
                let rect = Rect::from_min_size(Pos2::new(x0 + (content_w - page_w) / 2.0, y), Vec2::new(page_w, ph));
                y += ph + 18.0;
                if let Some((jp, jv)) = jump {
                    if jp == i {
                        if jv <= 0.0 {
                            ui.scroll_to_rect(rect.with_max_y(rect.top() + 10.0).translate(Vec2::new(0.0, -12.0)), Some(Align::Min));
                        } else {
                            let c = rect.top() + jv * ph;
                            // só rola quando o campo não está à vista
                            if c < viewport.top() + 40.0 || c > viewport.bottom() - 40.0 {
                                ui.scroll_to_rect(Rect::from_x_y_ranges(rect.x_range(), c - 10.0..=c + 10.0), Some(Align::Center));
                            }
                        }
                    }
                }
                let d = (rect.center().y.clamp(viewport.top(), viewport.bottom()) - viewport.center().y).abs() + if rect.intersects(viewport) { 0.0 } else { 1e6 };
                if d < best {
                    best = d;
                    a.current = i;
                }
                if !rect.intersects(viewport.expand(200.0)) {
                    continue;
                }
                ui.painter().rect_filled(rect.translate(Vec2::new(0.0, 4.0)).expand(2.0), CornerRadius::same(6), Color32::from_black_alpha(if p.dark { 110 } else { 40 }));
                let px = ((page_w.max(ph) * ctx.pixels_per_point()) as u32).clamp(256, 2600).div_ceil(256) * 256;
                // a versão nova da página entra quando já estiver desenhada (sem piscar)
                if a.views[i].next.as_ref().is_some_and(|n| self.texture_for(&n.0.clone(), px).is_some()) {
                    let (page, baked) = a.views[i].next.take().unwrap();
                    a.views[i].cur = page;
                    a.views[i].baked = baked;
                }
                let cur = a.views[i].cur.clone();
                match self.texture_for(&cur, px) {
                    Some(t) => {
                        ui.painter().image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    }
                    None => {
                        ui.painter().rect_filled(rect, CornerRadius::same(2), Color32::from_gray(235));
                    }
                }
                if a.views[i].text.is_none() {
                    a.views[i].text = self.page_text(&base).map(|t| Arc::new(Reading::new(&t, size.x, size.y)));
                }
                let pl = Place { rect, size };
                page_ui(ui, &p, a, i, pl);
            }
            ui.allocate_rect(Rect::from_min_size(Pos2::new(x0, ui.cursor().top()), Vec2::new(content_w, (y - ui.cursor().top()).max(10.0))), Sense::hover());
        });
    }
}

// ------------------------------------------------------------------ teclado

fn annot_keys(ctx: &egui::Context, a: &mut AnnotPanel) -> &'static str {
    let consume = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
    let (cmd, none) = (Modifiers::COMMAND, Modifiers::NONE);
    if consume(cmd, Key::S) {
        return "save";
    }
    if consume(cmd, Key::P) {
        return "print";
    }
    let editing = a.text.is_some() || a.field.is_some() || a.choice.is_some();
    // Tab percorre os campos (como nos navegadores)
    if a.text.is_none() && a.pick == Pick::Select && !a.info.fields.is_empty() {
        if consume(Modifiers::SHIFT, Key::Tab) {
            a.step_field(-1);
            return "";
        }
        if consume(none, Key::Tab) {
            a.step_field(1);
            return "";
        }
    }
    if editing {
        if consume(none, Key::Escape) {
            a.field = None;
            a.choice = None;
            a.finish_text();
        }
        return "";
    }
    if ctx.wants_keyboard_input() {
        return "";
    }
    if consume(cmd | Modifiers::SHIFT, Key::Z) || consume(cmd, Key::Y) {
        a.redo();
    } else if consume(cmd, Key::Z) {
        a.undo();
    } else if consume(none, Key::Delete) || consume(none, Key::Backspace) {
        if let Some(s) = a.sel {
            a.delete(s);
        }
    } else if consume(none, Key::Escape) {
        if a.draft.take().is_none() && a.sel.take().is_none() && a.focus.take().is_none() {
            a.pick = Pick::Select;
        }
    } else if consume(none, Key::PageDown) {
        a.scroll_to = Some(((a.current + 1).min(a.views.len().saturating_sub(1)), 0.0));
    } else if consume(none, Key::PageUp) {
        a.scroll_to = Some((a.current.saturating_sub(1), 0.0));
    } else if let Some(f) = a.focus {
        if consume(none, Key::Space) || consume(none, Key::Enter) {
            match a.info.fields[f].kind {
                FieldKind::Check | FieldKind::Radio => a.toggle_field(f),
                _ => a.open_field(f),
            }
        }
    }
    // setas movem a marca selecionada (1 ponto; com Shift, 10)
    if let Some(it) = a.selected().cloned() {
        if !matches!(it.m.kind, Kind::Highlight | Kind::Underline | Kind::Strike) {
            for (k, dx, dy) in [(Key::ArrowLeft, -1.0, 0.0), (Key::ArrowRight, 1.0, 0.0), (Key::ArrowUp, 0.0, -1.0), (Key::ArrowDown, 0.0, 1.0)] {
                let step = if consume(Modifiers::SHIFT, k) { 10.0 } else if consume(none, k) { 1.0 } else { continue };
                let (w, h) = a.views[it.page].base.source.size_pt();
                a.snapshot_for(it.id, "setas");
                if let Some(m) = a.state.marks.iter_mut().find(|i| i.id == it.id) {
                    move_points(&mut m.m, &it.m.points, [dx * step / w as f32, dy * step / h as f32]);
                }
            }
        }
    }
    ""
}

// ------------------------------------------------------------------ uma página

fn page_ui(ui: &mut egui::Ui, p: &theme::Palette, a: &mut AnnotPanel, page: usize, pl: Place) {
    let ctx = ui.ctx().clone();
    let resp = ui.interact(pl.rect, egui::Id::new(("annot-page", page, a.uids[page])), Sense::click_and_drag());
    let painter = ui.painter_at(ui.clip_rect().intersect(pl.rect));
    let pointer = ctx.input(|i| i.pointer.interact_pos()).filter(|_| resp.hovered() || resp.dragged() || resp.drag_stopped() || resp.clicked());
    let select = a.pick == Pick::Select;

    // ---- campos
    for (i, f) in a.info.fields.iter().enumerate() {
        if f.page != page || !f.fillable() {
            continue;
        }
        let r = pl.area(f.rect);
        if a.show_fields != 0 && a.field.as_ref().is_none_or(|e| e.idx != i) {
            painter.rect_filled(r, CornerRadius::same(2), Color32::from_rgba_unmultiplied(66, 133, 244, 34));
            if f.required && a.value(f).is_empty() {
                painter.rect_stroke(r, CornerRadius::same(2), Stroke::new(1.0_f32, Color32::from_rgb(217, 48, 37)), StrokeKind::Outside);
            }
        }
        if a.focus == Some(i) {
            painter.rect_stroke(r.expand(1.0), CornerRadius::same(3), Stroke::new(2.0_f32, p.primary), StrokeKind::Outside);
        }
    }

    // ---- marcas
    let hot = pointer.and_then(|q| a.state.marks.iter().rev().find(|i| i.page == page && hit(&ctx, &pl, &i.m, q)).map(|i| i.id));
    let hot_foreign = pointer.filter(|_| hot.is_none()).and_then(|q| {
        a.info.foreign.iter().rev().find(|f| f.page == page && !a.state.hidden.contains(&f.id) && pl.area(f.rect).expand(2.0).contains(q)).map(|f| f.id)
    });
    let editing = a.text.as_ref().and_then(|t| t.id);
    for it in a.state.marks.iter().filter(|i| i.page == page && Some(i.id) != editing) {
        if !(multiplies(&it.m) && a.views[page].baked.contains(&it.m)) {
            draw_mark(&painter, &pl, &it.m);
        }
    }
    if let Some((dp, m)) = &a.draft {
        if *dp == page {
            draw_mark(&painter, &pl, m);
        }
    }
    let busy_edit = a.text.is_some() || a.field.is_some() || a.choice.is_some();
    match (select || a.pick == Pick::Eraser, hot, hot_foreign) {
        (true, Some(id), _) if a.sel != Some(Sel::Mark(id)) => {
            if let Some(i) = a.state.marks.iter().find(|i| i.id == id) {
                let b = if i.m.kind == Kind::Text { text_frame(&ctx, &pl, &i.m) } else { bounds(&ctx, &pl, &i.m).expand(4.0) };
                dashed_rect(&painter, b, Stroke::new(1.0_f32, if select { p.primary } else { p.danger }));
            }
        }
        (true, None, Some(id)) if a.sel != Some(Sel::Foreign(id)) => {
            if let Some(f) = a.info.foreign.iter().find(|f| f.id == id) {
                dashed_rect(&painter, pl.area(f.rect).expand(3.0), Stroke::new(1.0_f32, if select { p.tertiary } else { p.danger }));
            }
        }
        _ => {}
    }

    // ---- seleção
    let mut grips = Vec::new();
    if let Some(it) = a.selected().filter(|i| i.page == page) {
        let b = if it.m.kind == Kind::Text { text_frame(&ctx, &pl, &it.m) } else { bounds(&ctx, &pl, &it.m).expand(4.0) };
        if !matches!(it.m.kind, Kind::Line | Kind::Arrow) {
            dashed_rect(&painter, b, Stroke::new(1.2_f32, p.primary));
        }
        grips = handles(&ctx, &pl, &it.m);
        for (_, q) in &grips {
            ui.painter().circle(*q, 5.0, Color32::WHITE, Stroke::new(2.0_f32, p.primary));
        }
    }
    if let Some(Sel::Foreign(k)) = a.sel {
        if let Some(f) = a.info.foreign.iter().find(|f| f.id == k && f.page == page) {
            painter.rect_stroke(pl.area(f.rect).expand(3.0), CornerRadius::same(3), Stroke::new(1.5_f32, p.tertiary), StrokeKind::Outside);
        }
    }

    // ---- editores sobre a página
    text_editor(ui, a, page, pl);
    field_editor(ui, p, a, page, pl);
    choice_popup(ui, p, a, page, pl);

    // ---- mouse
    let press = ctx.input(|i| i.pointer.press_origin()).or(pointer);
    let shift = ctx.input(|i| i.modifiers.shift);
    if a.busy() {
        return;
    }
    if select {
        let areas: Vec<(usize, Rect)> = a.info.fields.iter().enumerate().filter(|(_, f)| f.page == page && f.fillable()).map(|(i, f)| (i, pl.area(f.rect).expand(1.0))).collect();
        let field_at = |q: Pos2| areas.iter().rev().find(|(_, r)| r.contains(q)).map(|(i, _)| *i);
        let grip = pointer.and_then(|q| grips.iter().find(|g| g.1.distance(q) < 9.0).map(|g| g.0));
        if let Some(q) = pointer {
            let over = field_at(q);
            if grip.is_some() {
                ctx.set_cursor_icon(CursorIcon::Crosshair);
            } else if hot.is_some() {
                ctx.set_cursor_icon(if a.drag.is_some() { CursorIcon::Grabbing } else { CursorIcon::Grab });
            } else if let Some(i) = over {
                let f = &a.info.fields[i];
                ctx.set_cursor_icon(if f.kind == FieldKind::Text { CursorIcon::Text } else { CursorIcon::PointingHand });
                if !f.label.is_empty() && !busy_edit {
                    hover_tip(&ctx, p, q, &f.label);
                }
            } else if let Some(f) = hot_foreign.and_then(|k| a.info.foreign.iter().find(|f| f.id == k)) {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
                if !f.text.is_empty() {
                    hover_tip(&ctx, p, q, &f.text.chars().take(160).collect::<String>());
                }
            }
        }
        if resp.drag_started() {
            if let Some(o) = press {
                let g = grips.iter().find(|g| g.1.distance(o) < 9.0).map(|g| g.0);
                let id = if g.is_some() { a.selected().map(|i| i.id) } else { a.state.marks.iter().rev().find(|i| i.page == page && hit(&ctx, &pl, &i.m, o)).map(|i| i.id) };
                if let Some(it) = id.and_then(|id| a.state.marks.iter().find(|i| i.id == id)).cloned() {
                    a.finish_edits();
                    a.sel = Some(Sel::Mark(it.id));
                    if !matches!(it.m.kind, Kind::Highlight | Kind::Underline | Kind::Strike) {
                        a.drag = Some(DragState { page, id: it.id, handle: g, points: it.m.points, from: pl.uv(o), moved: false });
                    }
                }
            }
        }
        if resp.dragged() || resp.drag_stopped() {
            if let (Some(d), Some(q)) = (a.drag.take(), pointer) {
                if d.page == page {
                    if !d.moved {
                        a.snapshot();
                    }
                    let to = pl.uv(q);
                    if let Some(it) = a.state.marks.iter_mut().find(|i| i.id == d.id) {
                        match d.handle {
                            None => move_points(&mut it.m, &d.points, [to[0] - d.from[0], to[1] - d.from[1]]),
                            Some(_) if it.m.kind == Kind::Text => {
                                let w = (to[0] - it.m.points[0][0]).clamp(0.03, 1.0);
                                it.m.points = vec![it.m.points[0], [w, 0.0]];
                                rewrap(&ctx, &mut it.m, w * pl.size.x);
                            }
                            Some(h) => {
                                let square = shift || is_stamp(it.m.kind);
                                let line = matches!(it.m.kind, Kind::Line | Kind::Arrow);
                                let to = if square {
                                    let anchor = if line { d.points[1 - h] } else { opposite(&d.points, h) };
                                    constrain(&pl, it.m.kind, anchor, q)
                                } else {
                                    to
                                };
                                resize_points(&mut it.m, &d.points, h, to);
                            }
                        }
                    }
                    if !resp.drag_stopped() {
                        a.drag = Some(DragState { moved: true, ..d });
                    }
                } else {
                    a.drag = Some(d);
                }
            }
        }
        if resp.clicked() {
            if let Some(q) = pointer {
                let over = field_at(q);
                if let Some(id) = hot {
                    a.finish_edits();
                    a.sel = Some(Sel::Mark(id));
                } else if let Some(i) = over {
                    match a.info.fields[i].kind {
                        FieldKind::Check | FieldKind::Radio => {
                            a.finish_edits();
                            a.sel = None;
                            a.focus = Some(i);
                            a.toggle_field(i);
                        }
                        // clicar de novo na lista aberta fecha
                        _ if a.choice.as_ref().is_some_and(|c| c.0 == i) => a.choice = None,
                        _ => a.open_field(i),
                    }
                } else {
                    a.finish_edits();
                    a.focus = None;
                    a.sel = hot_foreign.map(Sel::Foreign);
                }
            }
        }
        if resp.double_clicked() {
            if let Some(it) = hot.and_then(|id| a.state.marks.iter().find(|i| i.id == id && i.m.kind == Kind::Text)).cloned() {
                a.start_text(page, it.m.points[0], Some(it.id));
            }
        }
        return;
    }

    match a.pick {
        Pick::Text => {
            if resp.hovered() {
                ctx.set_cursor_icon(CursorIcon::Text);
            }
            if resp.clicked() {
                if let Some(q) = pointer {
                    let old = a.state.marks.iter().rev().find(|i| i.page == page && i.m.kind == Kind::Text && hit(&ctx, &pl, &i.m, q)).map(|i| i.id);
                    if a.text.is_some() && old.is_none() {
                        // o clique fora termina o texto; o próximo começa outro
                        a.finish_text();
                    } else {
                        a.start_text(page, pl.uv(q), old);
                    }
                }
            }
        }
        Pick::Eraser => {
            if resp.hovered() {
                ctx.set_cursor_icon(CursorIcon::Crosshair);
            }
            if resp.drag_started() {
                a.adjusting = None;
            }
            if resp.clicked() || resp.dragged() {
                if let Some(id) = hot {
                    if resp.dragged() {
                        // uma passada da borracha = um desfazer
                        a.snapshot_for(page as u64, "borracha");
                        a.remove(Sel::Mark(id));
                    } else {
                        a.delete(Sel::Mark(id));
                    }
                } else if let (Some(k), true) = (hot_foreign, resp.clicked()) {
                    // de outro programa: só com um clique, para não apagar sem querer
                    a.delete(Sel::Foreign(k));
                }
            }
        }
        Pick::Highlight | Pick::Underline | Pick::Strike => markup_input(&ctx, a, page, &pl, &resp, press, pointer, &painter),
        k => shape_input(&ctx, a, k, page, &pl, &resp, press, pointer, shift),
    }
}

fn opposite(pts: &[[f32; 2]], h: usize) -> [f32; 2] {
    let (x0, x1) = (pts[0][0].min(pts[1][0]), pts[0][0].max(pts[1][0]));
    let (y0, y1) = (pts[0][1].min(pts[1][1]), pts[0][1].max(pts[1][1]));
    [[x1, y1], [x0, y1], [x0, y0], [x1, y0]][h]
}

/// Marca-texto, sublinhado e tachado: seguem as linhas do texto.
#[allow(clippy::too_many_arguments)]
fn markup_input(ctx: &egui::Context, a: &mut AnnotPanel, page: usize, pl: &Place, resp: &egui::Response, press: Option<Pos2>, pointer: Option<Pos2>, painter: &egui::Painter) {
    let k = a.pick;
    let st = *a.style(k);
    let kind = match k {
        Pick::Highlight => Kind::Highlight,
        Pick::Underline => Kind::Underline,
        _ => Kind::Strike,
    };
    let text = a.views[page].text.clone();
    let over = pointer.is_some_and(|q| text.as_ref().is_some_and(|t| t.over(pl.uv(q))));
    if resp.hovered() || resp.dragged() {
        ctx.set_cursor_icon(if over || a.text_sel.is_some() { CursorIcon::Text } else if k == Pick::Highlight { CursorIcon::Crosshair } else { CursorIcon::NotAllowed });
    }
    let make = |a0: usize, b0: usize| -> Option<Mark> {
        let t = text.as_ref()?;
        let points: Vec<[f32; 2]> = t.lines(a0, b0).into_iter().flat_map(|r| [[r[0], r[1]], [r[2], r[3]]]).collect();
        (!points.is_empty()).then(|| Mark { kind, color: st.color, width: 1.0, alpha: 1.0, fill: None, font: if kind == Kind::Highlight { "" } else { t.dir.code() }.into(), text: String::new(), points })
    };
    if resp.drag_started() {
        if let Some(o) = press {
            let uv = pl.uv(o);
            match text.as_ref().filter(|t| t.over(uv)).and_then(|t| t.nearest(uv)) {
                Some(c) => a.text_sel = Some((page, c, c)),
                None if k == Pick::Highlight => {
                    a.draft = Some((page, Mark { kind: Kind::Ink, color: st.color, width: st.width, alpha: 1.0, fill: None, font: "m".into(), text: String::new(), points: vec![uv] }));
                }
                None => {}
            }
        }
    }
    if let (Some((sp, s0, s1)), Some(q)) = (a.text_sel, pointer) {
        if sp == page {
            let end = text.as_ref().and_then(|t| t.nearest(pl.uv(q))).unwrap_or(s1);
            if resp.drag_stopped() {
                a.text_sel = None;
                if let Some(m) = make(s0, end) {
                    a.add(page, m);
                }
            } else {
                a.text_sel = Some((page, s0, end));
                if let Some(m) = make(s0, end) {
                    draw_mark(painter, pl, &m);
                }
            }
        }
    }
    if resp.dragged() || resp.drag_stopped() {
        freehand(ctx, a, page, pl, pointer, resp.drag_stopped());
    }
    // duplo clique marca a palavra
    if resp.double_clicked() {
        if let (Some(t), Some(q)) = (&text, pointer) {
            if let Some(c) = t.nearest(pl.uv(q)).filter(|_| over) {
                let (w0, w1) = crate::word_bounds(&t.t, c);
                if let Some(m) = make(w0, w1) {
                    a.add(page, m);
                }
            }
        }
    }
}

/// Continua (ou termina) um traço à mão livre.
fn freehand(ctx: &egui::Context, a: &mut AnnotPanel, page: usize, pl: &Place, pointer: Option<Pos2>, done: bool) {
    let shift = ctx.input(|i| i.modifiers.shift);
    let Some((dp, m)) = &mut a.draft else { return };
    if *dp != page || m.kind != Kind::Ink {
        return;
    }
    if let Some(q) = pointer {
        if shift {
            let first = m.points[0];
            m.points = vec![first, constrain(pl, Kind::Ink, first, q)];
        } else {
            // todos os pontos do movimento, não só o do quadro
            let mut pts: Vec<Pos2> = ctx.input(|i| i.events.iter().filter_map(|e| if let egui::Event::PointerMoved(p) = e { Some(*p) } else { None }).collect());
            pts.push(q);
            for q in pts {
                let last = pl.px(*m.points.last().unwrap());
                if last.distance(q) >= 1.2 {
                    m.points.push(pl.uv(q));
                }
            }
        }
    }
    if done {
        let (_, mut m) = a.draft.take().unwrap();
        m.points = simplify(&m.points, pl.size, 0.2);
        a.add(page, m);
    }
}

#[allow(clippy::too_many_arguments)]
fn shape_input(ctx: &egui::Context, a: &mut AnnotPanel, k: Pick, page: usize, pl: &Place, resp: &egui::Response, press: Option<Pos2>, pointer: Option<Pos2>, shift: bool) {
    if resp.hovered() || resp.dragged() {
        ctx.set_cursor_icon(CursorIcon::Crosshair);
    }
    let st = *a.style(k);
    let kind = match k {
        Pick::Pen => Kind::Ink,
        Pick::Arrow => Kind::Arrow,
        Pick::Line => Kind::Line,
        Pick::Rect => Kind::Rect,
        Pick::Ellipse => Kind::Ellipse,
        Pick::Check => Kind::Check,
        Pick::Cross => Kind::Cross,
        _ => Kind::Dot,
    };
    let stamp = is_stamp(kind);
    let new = |points: Vec<[f32; 2]>, width: f32| Mark {
        kind,
        color: st.color,
        width,
        alpha: if stamp || matches!(kind, Kind::Line | Kind::Arrow) { 1.0 } else { st.alpha },
        fill: if matches!(kind, Kind::Rect | Kind::Ellipse) { st.fill_color() } else { None },
        font: String::new(),
        text: String::new(),
        points,
    };
    // ✓ ✗ ●: o traço acompanha o tamanho
    let stamp_w = |side: f32| (side * 0.13).max(0.8);
    if resp.drag_started() {
        if let Some(o) = press {
            let uv = pl.uv(o);
            a.draft = Some((page, new(if kind == Kind::Ink { vec![uv] } else { vec![uv, uv] }, if stamp { 1.0 } else { st.width })));
        }
    }
    if kind == Kind::Ink {
        if resp.dragged() || resp.drag_stopped() {
            freehand(ctx, a, page, pl, pointer, resp.drag_stopped());
        }
        if resp.clicked() {
            if let Some(q) = pointer {
                a.add(page, new(vec![pl.uv(q)], st.width));
            }
        }
        return;
    }
    if resp.dragged() || resp.drag_stopped() {
        let mut done = None;
        if let Some((dp, m)) = &mut a.draft {
            if *dp == page {
                if let Some(q) = pointer {
                    m.points[1] = if shift || stamp { constrain(pl, kind, m.points[0], q) } else { pl.uv(q) };
                    if stamp {
                        m.width = stamp_w((m.points[1][0] - m.points[0][0]).abs() * pl.size.x);
                    }
                }
                if resp.drag_stopped() {
                    done = Some(m.clone());
                }
            }
        }
        if let Some(mut m) = done {
            a.draft = None;
            let size = (pl.px(m.points[1]) - pl.px(m.points[0])).length() / pl.k();
            if size >= 3.0 {
                if !matches!(kind, Kind::Line | Kind::Arrow) {
                    let (x, y) = (m.points[0], m.points[1]);
                    m.points = vec![[x[0].min(y[0]), x[1].min(y[1])], [x[0].max(y[0]), x[1].max(y[1])]];
                }
                a.add(page, m);
            }
        }
    }
    if resp.clicked() && stamp {
        if let Some(q) = pointer {
            let c = pl.uv(q);
            let s = st.width;
            let (hw, hh) = (s / pl.size.x / 2.0, s / pl.size.y / 2.0);
            let c = [c[0].clamp(hw, 1.0 - hw), c[1].clamp(hh, 1.0 - hh)];
            a.add(page, new(vec![[c[0] - hw, c[1] - hh], [c[0] + hw, c[1] + hh]], stamp_w(s)));
        }
    }
}

// ------------------------------------------------------------------ editores sobre a página

fn text_editor(ui: &mut egui::Ui, a: &mut AnnotPanel, page: usize, pl: Place) {
    let Some(t) = a.text.as_mut().filter(|t| t.page == page) else { return };
    let p = theme::palette(ui.ctx());
    let size = t.style.width * pl.k();
    let color = rgb(t.style.color);
    let at = pl.px(t.at);
    let w = t.w * pl.rect.width();
    let f = t.font.clone();
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| ui.fonts_mut(|x| x.layout_job(layout_job(buf.as_str(), &f, size, color, wrap)));
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt("annot-text").max_rect(Rect::from_min_size(at, Vec2::new(w, size * LEAD))).layout(Layout::top_down(Align::Min)));
    child.set_clip_rect(ui.clip_rect());
    // letra clara em papel claro não apareceria enquanto se escreve
    let bg = child.painter().add(Shape::Noop);
    let out = egui::TextEdit::multiline(&mut t.text)
        .id(egui::Id::new("annot-text-edit"))
        .frame(false)
        .margin(egui::Margin::ZERO)
        .desired_width(w)
        .desired_rows(1)
        .text_color(color)
        .layouter(&mut layouter)
        .show(&mut child);
    t.rows = galley_rows(&out.galley);
    if std::mem::take(&mut t.focus) {
        out.response.request_focus();
        // cursor no fim do que já existe
        let mut st = out.state;
        st.cursor.set_char_range(Some(egui::text::CCursorRange::one(out.galley.end())));
        st.store(ui.ctx(), out.response.id);
    }
    let r = Rect::from_min_max(at, Pos2::new((at.x + out.galley.size().x.max(size * 2.0) + 4.0).min(at.x + w), at.y + out.galley.size().y)).expand(4.0);
    if t.style.color == 0xFFFFFF {
        child.painter().set(bg, Shape::rect_filled(r, CornerRadius::same(3), Color32::from_black_alpha(110)));
    }
    ui.painter().rect_stroke(r, CornerRadius::same(4), Stroke::new(1.5_f32, p.primary), StrokeKind::Outside);
}

fn field_editor(ui: &mut egui::Ui, p: &theme::Palette, a: &mut AnnotPanel, page: usize, pl: Place) {
    let Some(e) = a.field.as_mut() else { return };
    let f = &a.info.fields[e.idx];
    if f.page != page {
        return;
    }
    let r = pl.area(f.rect);
    let k = pl.k();
    let (w_pt, h_pt) = (r.width() / k, r.height() / k);
    // campo em pé numa página girada: escreve na horizontal, com espaço
    let box_r = if h_pt > w_pt * 1.5 && !f.multiline { Rect::from_min_size(r.min, Vec2::new((160.0 * k).min(pl.rect.right() - r.left()).max(60.0), 20.0 * k)) } else { r };
    let auto = if f.multiline { 12.0 } else { (box_r.height() / k * 0.72).clamp(4.0, 14.0) };
    let size = (if f.font_size > 0.0 { f.font_size } else { auto }).min(box_r.height() / k).max(4.0) * k;
    let color = Color32::from_gray(20);
    ui.painter().rect_filled(box_r, CornerRadius::same(2), Color32::from_rgb(232, 240, 254));
    ui.painter().rect_stroke(box_r, CornerRadius::same(2), Stroke::new(2.0_f32, p.primary), StrokeKind::Outside);
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt("annot-field").max_rect(box_r.shrink2(Vec2::new(3.0, 1.0))).layout(Layout::left_to_right(if f.multiline { Align::Min } else { Align::Center })));
    child.set_clip_rect(ui.clip_rect().intersect(box_r));
    let id = egui::Id::new("annot-field-edit");
    let fid = text_font_id("sans", size);
    let mut te = if f.multiline { egui::TextEdit::multiline(&mut e.text) } else { egui::TextEdit::singleline(&mut e.text) };
    te = te.id(id).frame(false).margin(egui::Margin::ZERO).font(fid).text_color(color).password(f.password).desired_width(box_r.width() - 6.0).lock_focus(true);
    if f.max_len > 0 {
        te = te.char_limit(f.max_len);
    }
    let resp = if f.multiline {
        egui::ScrollArea::vertical().id_salt("annot-field-scroll").show(&mut child, |ui| ui.add_sized(box_r.size() - Vec2::new(6.0, 2.0), te)).inner
    } else {
        child.add(te)
    };
    if std::mem::take(&mut e.focus) {
        resp.request_focus();
        let mut st = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
        let n = e.text.chars().count();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
        st.store(ui.ctx(), id);
    } else if resp.lost_focus() {
        let e = a.field.take().unwrap();
        a.set_value(e.idx, e.text);
    }
    if a.field.is_some() && f_limit(a) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }
}

/// Mostra quantos caracteres restam nos campos com limite.
fn f_limit(a: &AnnotPanel) -> bool {
    a.field.as_ref().is_some_and(|e| a.info.fields[e.idx].max_len > 0)
}

fn choice_popup(ui: &mut egui::Ui, p: &theme::Palette, a: &mut AnnotPanel, page: usize, pl: Place) {
    let Some((idx, text, fresh)) = a.choice.as_mut() else { return };
    let idx = *idx;
    let f = a.info.fields[idx].clone();
    if f.page != page {
        return;
    }
    let r = pl.area(f.rect);
    let ctx = ui.ctx().clone();
    let screen = ctx.content_rect();
    let w = r.width().clamp(180.0, 420.0);
    let h = (f.options.len() as f32 * 34.0 + if f.editable { 50.0 } else { 0.0 } + 18.0).min(300.0);
    let below = r.bottom() + 4.0 + h < screen.bottom();
    let pos = Pos2::new(r.left().min(screen.right() - w - 24.0), if below { r.bottom() + 4.0 } else { (r.top() - 4.0 - h).max(8.0) });
    let value = a.state.values.get(&field_key(&f)).cloned().unwrap_or_else(|| f.value.clone());
    let mut chosen: Option<String> = None;
    let first = std::mem::take(fresh);
    let area = egui::Area::new(egui::Id::new("annot-choice")).order(egui::Order::Foreground).fixed_pos(pos).show(&ctx, |ui| {
        egui::Frame::new()
            .fill(p.surface_high)
            .corner_radius(CornerRadius::same(12))
            .shadow(ctx.style().visuals.popup_shadow)
            .inner_margin(egui::Margin::symmetric(6, 8))
            .show(ui, |ui| {
                ui.set_width(w);
                if f.editable {
                    let r = crate::split_ui::field(ui, p, text, "annot-choice-text", "Digite ou escolha", w, false);
                    if first {
                        r.request_focus();
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        chosen = Some(f.options.iter().find(|o| o.1 == *text).map_or(text.clone(), |o| o.0.clone()));
                    }
                    ui.add_space(4.0);
                }
                egui::ScrollArea::vertical().max_height(h - 18.0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (v, shown) in &f.options {
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::click());
                        let on = *v == value;
                        if on || resp.hovered() {
                            ui.painter().rect_filled(r, CornerRadius::same(8), if on { p.secondary_container } else { theme::state_layer(p.text, 0.08) });
                        }
                        let g = ui.painter().layout(if shown.trim().is_empty() { "(vazio)".into() } else { shown.clone() }, font(14.0), if on { p.on_secondary_container } else { p.text }, f32::INFINITY);
                        ui.painter().with_clip_rect(r.shrink2(Vec2::new(10.0, 0.0)).intersect(ui.clip_rect())).galley(Pos2::new(r.left() + 10.0, r.center().y - g.size().y / 2.0), g, p.text);
                        if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            chosen = Some(v.clone());
                        }
                    }
                });
            });
    });
    if let Some(v) = chosen {
        a.choice = None;
        a.set_value(idx, v);
    } else if !first && ctx.input(|i| i.pointer.any_pressed()) {
        // clique fora da lista fecha (o próprio campo é tratado pelo clique na página)
        if ctx.input(|i| i.pointer.interact_pos()).is_some_and(|q| !area.response.rect.contains(q) && !r.contains(q)) {
            a.choice = None;
        }
    }
}

// ------------------------------------------------------------------ painel

fn tool_grid(ui: &mut egui::Ui, p: &theme::Palette, title: &str, items: &[PickItem], a: &mut AnnotPanel) {
    section(ui, p, title);
    let gap = 6.0;
    let w = (ui.available_width() - 2.0 * gap) / 3.0;
    for row in items.chunks(3) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (k, icon, label, tip) in row {
                let on = a.pick == *k;
                let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 38.0), Sense::click());
                let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered() && ui.is_enabled(), 0.1);
                let sel = ui.ctx().animate_bool_with_time(resp.id.with("s"), on, 0.12);
                ui.painter().rect_filled(r, CornerRadius::same(12), theme::mix(p.surface_low, p.secondary_container, sel));
                ui.painter().rect_filled(r, CornerRadius::same(12), theme::state_layer(p.text, hover * 0.07));
                let c = theme::mix(p.text, p.on_secondary_container, sel);
                let gi = ui.painter().layout_no_wrap(icon.to_string(), font(17.0), c);
                let gt = ui.painter().layout_no_wrap(label.to_string(), if on { font_semibold(12.5) } else { font(12.5) }, c);
                let tw = gi.size().x + 6.0 + gt.size().x;
                let x = r.center().x - tw / 2.0;
                let (iw, ih) = (gi.size().x, gi.size().y);
                ui.painter().galley(Pos2::new(x, r.center().y - ih / 2.0), gi, c);
                ui.painter().galley(Pos2::new(x + iw + 6.0, r.center().y - gt.size().y / 2.0), gt, c);
                if resp.on_hover_text(*tip).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    a.finish_edits();
                    a.sel = None;
                    a.focus = None;
                    a.pick = *k;
                }
            }
        });
    }
}

/// Cor, tamanho e opacidade: da marca selecionada ou da ferramenta em uso.
fn properties(ui: &mut egui::Ui, p: &theme::Palette, a: &mut AnnotPanel) {
    if let Some(Sel::Foreign(k)) = a.sel {
        if let Some(f) = a.info.foreign.iter().find(|f| f.id == k) {
            let (name, text) = (foreign_name(&f.subtype), f.text.clone());
            crate::split_ui::field_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(format!("{name} (de outro programa)")).font(font_semibold(13.5)).color(p.text));
                if !text.is_empty() {
                    ui.label(RichText::new(text.chars().take(400).collect::<String>()).font(font(12.0)).color(p.text_muted));
                }
                if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::TRASH), "Excluir", 34.0, true).clicked() {
                    a.delete(Sel::Foreign(k));
                }
            });
        }
        return;
    }
    let sel = a.selected().cloned();
    let editing = a.text.is_some();
    let pick = if editing {
        Pick::Text
    } else if let Some(i) = &sel {
        if multiplies(&i.m) { Pick::Highlight } else { pick_of(i.m.kind) }
    } else {
        a.pick
    };
    if matches!(pick, Pick::Select | Pick::Eraser) {
        return;
    }
    let stamp = matches!(pick, Pick::Check | Pick::Cross | Pick::Dot);
    let mut st = match (&a.text, &sel) {
        (Some(t), _) => t.style,
        (None, Some(i)) => Style {
            color: i.m.color,
            width: if stamp { (i.m.points[1][0] - i.m.points[0][0]).abs() * a.views[i.page].base.source.size_pt().0 as f32 } else { i.m.width },
            alpha: i.m.alpha,
            fill: match i.m.fill {
                None => 0,
                Some(0xFFFFFF) => 2,
                Some(_) => 1,
            },
        },
        _ => *a.style(pick),
    };
    let mut fnt = match (&a.text, &sel) {
        (Some(t), _) => t.font.clone(),
        (None, Some(i)) if i.m.kind == Kind::Text => i.m.font.clone(),
        _ => a.text_font.clone(),
    };
    let (st0, fnt0) = (st, fnt.clone());
    let mut delete = false;
    crate::split_ui::field_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let title = match &sel {
                Some(i) if !editing => format!("{} selecionado", kind_name(&i.m)).replace("Seta selecionado", "Seta selecionada").replace("Linha selecionado", "Linha selecionada").replace("Elipse selecionado", "Elipse selecionada"),
                _ => "Aparência".to_string(),
            };
            ui.label(RichText::new(title).font(font_semibold(13.5)).color(p.text));
            if sel.is_some() && !editing {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    delete = widgets::icon_button_sized(ui, icons::TRASH, "Excluir (Del)", 32.0, Some(p.danger)).clicked();
                });
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            ui.spacing_mut().interact_size = Vec2::new(28.0, 24.0);
            let list: &[u32] = if pick == Pick::Highlight { &MARKER_COLORS } else { &INK_COLORS };
            for &c in list {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                let on = st.color == c;
                ui.painter().circle(r.center(), if on { 9.0 } else { 11.0 }, rgb(c), Stroke::new(1.0_f32, p.outline_soft));
                if on {
                    ui.painter().circle_stroke(r.center(), 12.0, Stroke::new(2.0_f32, p.primary));
                }
                if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    st.color = c;
                }
            }
            let mut c = [(st.color >> 16) as u8, (st.color >> 8) as u8, st.color as u8];
            if ui.color_edit_button_srgb(&mut c).on_hover_text("Outra cor").changed() {
                st.color = (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32;
            }
        });
        let row = |ui: &mut egui::Ui, label: &str, v: &mut f32, range: std::ops::RangeInclusive<f32>, step: f32, shown: &dyn Fn(f32) -> String| {
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(Vec2::new(74.0, 32.0), Layout::left_to_right(Align::Center), |ui| {
                    ui.set_width(74.0);
                    ui.label(RichText::new(label).font(font(12.5)).color(p.text_muted));
                });
                let w = ui.available_width() - 54.0;
                if widgets::slider(ui, v, range, w).changed() {
                    *v = (*v / step).round() * step;
                }
                ui.label(RichText::new(shown(*v)).font(font(12.5)).color(p.text));
            });
        };
        let pt = |v: f32| format!("{v:.1} pt").replace(".0 pt", " pt").replace('.', ",");
        match pick {
            Pick::Text => {
                let (mut fam, mut b, mut i) = {
                    let (f, s) = fnt.split_once(':').unwrap_or((&fnt, ""));
                    (f.to_string(), s.contains('b'), s.contains('i'))
                };
                ui.horizontal(|ui| {
                    widgets::segmented_ex(
                        ui,
                        &mut fam,
                        vec![("sans".to_string(), None, "Simples", "Sem serifa (como Arial)"), ("serif".to_string(), None, "Serifa", "Como Times New Roman"), ("mono".to_string(), None, "Mono", "Largura fixa (como Courier)")],
                        34.0,
                        true,
                    );
                });
                ui.horizontal(|ui| {
                    for (on, icon, tip) in [(&mut b, icons::BOLD, "Negrito"), (&mut i, icons::ITALIC, "Itálico")] {
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                        ui.painter().rect_filled(r, CornerRadius::same(10), if *on { p.secondary_container } else if resp.hovered() { theme::state_layer(p.text, 0.08) } else { Color32::TRANSPARENT });
                        ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, font(18.0), if *on { p.on_secondary_container } else { p.text });
                        if resp.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            *on = !*on;
                        }
                    }
                });
                let suffix = format!("{}{}", if b { "b" } else { "" }, if i { "i" } else { "" });
                fnt = if suffix.is_empty() { fam } else { format!("{fam}:{suffix}") };
                row(ui, "Tamanho", &mut st.width, 6.0..=48.0, 0.5, &pt);
            }
            Pick::Highlight => {
                if sel.as_ref().is_none_or(|i| i.m.kind == Kind::Ink) {
                    row(ui, "Largura", &mut st.width, 4.0..=40.0, 1.0, &pt);
                    if sel.is_none() {
                        ui.label(RichText::new("A largura vale fora do texto, à mão livre.").font(font(11.5)).color(p.text_muted));
                    }
                }
            }
            Pick::Underline | Pick::Strike => {}
            _ if stamp => row(ui, "Tamanho", &mut st.width, 6.0..=48.0, 1.0, &pt),
            _ => {
                row(ui, "Espessura", &mut st.width, 0.5..=16.0, 0.5, &pt);
                if !matches!(pick, Pick::Line | Pick::Arrow) {
                    row(ui, "Opacidade", &mut st.alpha, 0.1..=1.0, 0.05, &|v| format!("{:.0}%", v * 100.0));
                }
                if matches!(pick, Pick::Rect | Pick::Ellipse) {
                    ui.label(RichText::new("Por dentro").font(font(12.5)).color(p.text_muted));
                    widgets::segmented_ex(ui, &mut st.fill, vec![(0, None, "Vazio", ""), (1, None, "Tom claro", ""), (2, None, "Branco", "Cobre o que está embaixo (não apaga: para apagar use Tarjar)")], 34.0, true);
                }
            }
        }
    });
    if delete {
        if let Some(i) = &sel {
            a.delete(Sel::Mark(i.id));
        }
        return;
    }
    if st == st0 && fnt == fnt0 {
        return;
    }
    if let Some(t) = &mut a.text {
        t.style = st;
        t.font = fnt.clone();
    } else if let Some(it) = &sel {
        a.snapshot_for(it.id, if st.color != st0.color { "cor" } else { "tamanho" });
        let ctx = ui.ctx().clone();
        let (w, h) = a.views[it.page].base.source.size_pt();
        if let Some(i) = a.state.marks.iter_mut().find(|i| i.id == it.id) {
            i.m.color = st.color;
            i.m.alpha = st.alpha;
            if stamp {
                // cresce a partir do centro
                let c = [(it.m.points[0][0] + it.m.points[1][0]) / 2.0, (it.m.points[0][1] + it.m.points[1][1]) / 2.0];
                let (hw, hh) = (st.width / w as f32 / 2.0, st.width / h as f32 / 2.0);
                i.m.points = vec![[c[0] - hw, c[1] - hh], [c[0] + hw, c[1] + hh]];
                i.m.width = (st.width * 0.13).max(0.8);
            } else {
                i.m.width = st.width;
            }
            if matches!(i.m.kind, Kind::Rect | Kind::Ellipse) {
                i.m.fill = st.fill_color();
            }
            if i.m.kind == Kind::Text {
                i.m.font = fnt.clone();
                let bw = i.m.points.get(1).map_or(1.0, |p| p[0]);
                rewrap(&ctx, &mut i.m, bw * w as f32);
            }
        }
    }
    // vale também para as próximas marcas
    *a.style(pick) = st;
    st.store(pick);
    if pick == Pick::Text {
        a.text_font = fnt;
        let _ = core::settings::set("pdf.annot.font", &a.text_font);
    }
}

fn form_card(ui: &mut egui::Ui, p: &theme::Palette, a: &mut AnnotPanel) {
    // cada campo conta uma vez (grupos de opções e campos repetidos)
    let mut names: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    for f in a.info.fields.iter().filter(|f| f.fillable()) {
        names.insert(field_key(f), (!a.value(f).is_empty(), f.required));
    }
    if names.is_empty() {
        if !a.info.xfa_only {
            note(ui, p, icons::FORMS, p.text_muted, "Este PDF não tem campos de formulário. Use Texto, Certo, Xis e Ponto para preencher por cima da página.");
        }
        return;
    }
    let done = names.values().filter(|v| v.0).count();
    let must = names.values().filter(|v| v.1 && !v.0).count();
    crate::split_ui::field_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(format!("{done} de {} campos preenchidos", names.len())).font(font_semibold(13.5)).color(p.text));
        if must > 0 {
            ui.label(RichText::new(format!("{must} obrigatório(s) em branco (contorno vermelho)")).font(font(12.0)).color(p.danger));
        }
        ui.horizontal(|ui| {
            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::CARET_UP), "Anterior", 34.0, true).on_hover_text("Shift+Tab").clicked() {
                a.pick = Pick::Select;
                a.step_field(-1);
            }
            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::CARET_DOWN), "Próximo", 34.0, true).on_hover_text("Tab").clicked() {
                a.pick = Pick::Select;
                a.step_field(1);
            }
        });
        if toggle_row(ui, p, &mut a.show_fields, "Realçar os campos", "Só na tela; não sai no arquivo") {
            let _ = core::settings::set_bool("pdf.annot.show_fields", a.show_fields != 0);
        }
    });
}

fn warnings(ui: &mut egui::Ui, p: &theme::Palette, a: &AnnotPanel) {
    if a.info.signed {
        note(ui, p, icons::WARNING, p.warning, "Este PDF tem assinatura digital. Salvar com alterações invalida a assinatura.");
    }
    if a.info.xfa_only {
        note(ui, p, icons::WARNING, p.warning, "Formulário dinâmico (XFA) da Adobe: só o Adobe Reader consegue preenchê-lo. Você ainda pode escrever por cima com Texto.");
    }
    if a.info.calculations {
        note(ui, p, icons::INFO, p.primary, "Este formulário tem campos calculados. O FiPDF não executa os cálculos: confira os totais e digite-os se for preciso.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(rects: &[(char, [f32; 4])]) -> PageText {
        PageText { chars: rects.iter().map(|&(ch, r)| core::TextChar { ch, rect: Some(r) }).collect() }
    }

    #[test]
    fn reading_direction() {
        // "abc" descendo (página deitada): a linha é um retângulo em pé
        let t = text(&[('a', [0.5, 0.10, 0.52, 0.12]), ('b', [0.5, 0.12, 0.52, 0.14]), ('c', [0.5, 0.14, 0.52, 0.16])]);
        let r = Reading::new(&t, 842.0, 595.0);
        assert_eq!(r.dir, Dir::Down);
        let l = r.lines(0, 2);
        assert_eq!(l.len(), 1);
        assert!(l[0][3] - l[0][1] > 0.055 && l[0][2] - l[0][0] < 0.04, "{l:?}");
        assert_eq!(r.nearest([0.51, 0.15]), Some(2));
        assert!(r.over([0.51, 0.13]) && !r.over([0.8, 0.13]));
        for d in [Dir::Normal, Dir::Down, Dir::Up, Dir::Inverted] {
            let q = d.show(d.read([0.2, 0.7]));
            assert!((q[0] - 0.2).abs() < 1e-6 && (q[1] - 0.7).abs() < 1e-6);
        }
    }

    #[test]
    fn sideways_lines_in_reading_order() {
        // duas linhas descendo, devolvidas na ordem errada (a da esquerda é a segunda)
        let t = text(&[('c', [0.40, 0.10, 0.42, 0.12]), ('d', [0.40, 0.12, 0.42, 0.14]), ('\n', [0.0; 4]), ('a', [0.50, 0.10, 0.52, 0.12]), ('b', [0.50, 0.12, 0.52, 0.14])]);
        let r = Reading::new(&t, 842.0, 595.0);
        let s: String = r.t.chars.iter().filter(|c| c.ch.is_alphabetic()).map(|c| c.ch).collect();
        assert_eq!(s, "abcd");
    }

    #[test]
    fn simplify_keeps_shape() {
        let line: Vec<[f32; 2]> = (0..50).map(|i| [i as f32 / 100.0, 0.5]).collect();
        assert_eq!(simplify(&line, Vec2::new(600.0, 800.0), 0.2).len(), 2);
        let corner = [[0.0, 0.0], [0.25, 0.0], [0.5, 0.0], [0.5, 0.25], [0.5, 0.5]];
        assert_eq!(simplify(&corner, Vec2::new(600.0, 800.0), 0.2), vec![[0.0, 0.0], [0.5, 0.0], [0.5, 0.5]]);
    }

    #[test]
    fn moves_stay_on_page() {
        let mut m = Mark { kind: Kind::Rect, color: 0, width: 1.0, alpha: 1.0, fill: None, font: String::new(), text: String::new(), points: vec![[0.8, 0.1], [0.9, 0.2]] };
        let from = m.points.clone();
        move_points(&mut m, &from, [0.5, -0.5]);
        assert!((m.points[1][0] - 1.0).abs() < 1e-6 && m.points[0][1].abs() < 1e-6);
        resize_points(&mut m, &from, 0, [0.7, 0.05]);
        assert_eq!(m.points, vec![[0.7, 0.05], [0.9, 0.2]]);
    }
}
