//! Ferramenta "Editar" (texto, imagens, desenhos e formulários) do FiPDF.
//!
//! O documento é aberto numa sessão do editor (núcleo C++ `edit.cpp`) que
//! roda numa thread própria: análise dos parágrafos, prévias, gravação das
//! edições, desfazer/refazer e salvamento conferido. A área central mostra as
//! páginas da sessão; clicar num parágrafo abre o editor com cursor, seleção e
//! a formatação no painel à direita.

use crate::compress_ui::{original_of, panel_frame, panel_header};
use crate::doc::{Page, Source};
use crate::jobs;
use crate::PdfApp;
use egui::{Align, Align2, Color32, CornerRadius, Event, Key, Layout, Modifiers, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::edit::{self, Align as TAlign, Applied, Block, Field, Insert, ObjEdit, PageInfo, PdfObject, Run, SaveReport, Session, Spec};
use filume_core::{Image, PdfDoc};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "edit_obj_ui.rs"]
mod obj;

pub const PANEL_W: f32 = 344.0;
const PREVIEW_DELAY: Duration = Duration::from_millis(70);

// ------------------------------------------------------------------ thread do editor

enum Req {
    Blocks(usize),
    Render { page: usize, ver: u64, px: u32 },
    Preview { seq: u64, page: usize, block: usize, spec: Spec, px: u32 },
    Commit { page: usize, block: usize, spec: Spec },
    Undo,
    Redo,
    Find { text: String, case: bool, from: (usize, usize) },
    ReplaceAll { find: String, with: String, case: bool },
    Save { out: PathBuf },
    SetField { page: usize, annot: usize, value: String },
    Objects(usize),
    ObjEdit { page: usize, id: usize, edit: ObjEdit },
    Insert { page: usize, what: Insert },
    CopyObj { page: usize, id: usize, dest: usize, dx: f32, dy: f32 },
    SetFlow(bool),
}

enum Resp {
    Opened { pages: usize, flow: bool },
    /// O texto passou de página: outras páginas mudaram (e talvez o número de páginas).
    Flow { pages: Vec<usize>, count: usize, count_changed: bool },
    Families(Vec<String>),
    Failed(String),
    Blocks { page: usize, info: PageInfo, blocks: Vec<Block> },
    Image { page: usize, ver: u64, px: u32, img: Image },
    Preview { seq: u64, result: Result<(Applied, Option<Image>), String> },
    Committed { page: usize, result: Result<Applied, String> },
    History { page: Option<usize>, undo: usize, redo: usize },
    Found(Option<(usize, usize, usize, usize)>),
    Replaced { count: usize, pages: Vec<usize>, errors: Vec<String> },
    SaveProgress(f32),
    Saved { out: PathBuf, result: Result<SaveReport, String> },
    FieldSet { page: usize, result: Result<(), String> },
    Objects { page: usize, objs: Vec<PdfObject> },
    /// Edição de objeto feita: novo índice (None = excluído); `text` = caixa de texto (índice do parágrafo).
    ObjDone { page: usize, result: Result<Option<usize>, String>, text: bool },
}

enum LoadFrom {
    File(PathBuf, Option<String>),
    Pages(Vec<Page>),
}

fn render_page(pdf: &[u8], px: u32) -> Result<Image, String> {
    let d = PdfDoc::open_memory(pdf, None).map_err(|e| e.message)?;
    d.render(0, px, px * 4)
}

/// Posições (em `char`) de `find` em `text`.
fn matches(text: &str, find: &str, case: bool) -> Vec<usize> {
    let t: Vec<char> = text.chars().collect();
    let f: Vec<char> = find.chars().collect();
    if f.is_empty() || f.len() > t.len() {
        return Vec::new();
    }
    let eq = |a: char, b: char| if case { a == b } else { a.to_lowercase().eq(b.to_lowercase()) };
    let mut out = Vec::new();
    let mut i = 0;
    while i + f.len() <= t.len() {
        if (0..f.len()).all(|k| eq(t[i + k], f[k])) {
            out.push(i);
            i += f.len();
        } else {
            i += 1;
        }
    }
    out
}

fn worker(from: LoadFrom, rx: Receiver<Req>, tx: Sender<Resp>, ctx: egui::Context) {
    let send = |r: Resp| {
        let _ = tx.send(r);
        ctx.request_repaint();
    };
    // a sessão trabalha numa cópia: o arquivo do usuário pode ser substituído ao salvar
    let tmp = jobs::temp_pdf("editar");
    let prepared = match &from {
        LoadFrom::File(p, pw) => std::fs::copy(p, &tmp).map(|_| pw.clone()).map_err(|e| format!("Não foi possível ler o arquivo: {e}")),
        LoadFrom::Pages(pages) => jobs::write_pdf(pages, &tmp, 95).map(|_| None),
    };
    drop(from);
    let mut s = match prepared.and_then(|pw| Session::open(&tmp, pw.as_deref())) {
        Ok(s) => s,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            send(Resp::Failed(e));
            return;
        }
    };
    let flow = s.flow_available();
    s.set_flow(flow);
    send(Resp::Opened { pages: s.page_count(), flow });
    send(Resp::Families(edit::font_families()));
    let history = |s: &Session, page: Option<usize>| {
        let (undo, redo) = s.history();
        Resp::History { page, undo, redo }
    };
    // páginas que o fluxo mudou (vai antes do resultado, para os índices valerem)
    let flow_resp = |s: &Session| {
        let (pages, changed) = s.flow_changes();
        (!pages.is_empty() || changed).then(|| Resp::Flow { pages: pages.to_vec(), count: s.page_count(), count_changed: changed })
    };
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        while let Ok(r) = rx.try_recv() {
            batch.push(r);
        }
        // só a prévia mais recente importa
        let last_preview = batch.iter().rposition(|r| matches!(r, Req::Preview { .. }));
        for (i, r) in batch.into_iter().enumerate() {
            match r {
                Req::Preview { .. } if Some(i) != last_preview => {}
                Req::Blocks(page) => match s.blocks(page) {
                    Ok((info, blocks)) => send(Resp::Blocks { page, info, blocks }),
                    Err(_) => send(Resp::Blocks { page, info: PageInfo { error: true, ..Default::default() }, blocks: Vec::new() }),
                },
                Req::Render { page, ver, px } => {
                    if let Ok(img) = s.page_pdf(page).and_then(|pdf| render_page(&pdf, px)) {
                        send(Resp::Image { page, ver, px, img });
                    }
                }
                Req::Preview { seq, page, block, spec, px } => {
                    let result = s.apply(page, block, &spec, false).map(|a| {
                        let img = render_page(&a.pdf, px).ok();
                        (a, img)
                    });
                    send(Resp::Preview { seq, result });
                }
                Req::Commit { page, block, spec } => {
                    let result = s.apply(page, block, &spec, true);
                    let ok = result.is_ok();
                    if ok {
                        if let Some(r) = flow_resp(&s) {
                            send(r);
                        }
                    }
                    send(Resp::Committed { page, result });
                    if ok {
                        send(history(&s, Some(page)));
                    }
                }
                Req::Undo => {
                    let p = s.undo();
                    if let Some(r) = flow_resp(&s) {
                        send(r);
                    }
                    send(history(&s, p));
                }
                Req::Redo => {
                    let p = s.redo();
                    if let Some(r) = flow_resp(&s) {
                        send(r);
                    }
                    send(history(&s, p));
                }
                Req::SetFlow(on) => s.set_flow(on),
                Req::Find { text, case, from } => {
                    let n = s.page_count();
                    let mut found = None;
                    // da posição atual até o fim e depois do começo (volta ao início)
                    'pages: for k in 0..=n {
                        let page = (from.0 + k) % n.max(1);
                        let Ok((_, blocks)) = s.blocks(page) else { continue };
                        for b in blocks.iter().filter(|b| b.editable) {
                            for m in matches(&b.text(), &text, case) {
                                let after = (page, b.id * 100_000 + m);
                                let start = (from.0, from.1);
                                if k == 0 && after <= start {
                                    continue;
                                }
                                found = Some((page, b.id, m, m + text.chars().count()));
                                break 'pages;
                            }
                        }
                    }
                    send(Resp::Found(found));
                }
                Req::ReplaceAll { find, with, case } => {
                    let (mut count, mut pages, mut errors) = (0usize, Vec::new(), Vec::new());
                    let mut flow_pages: Vec<usize> = Vec::new();
                    let mut count_changed = false;
                    let mut page = 0;
                    while page < s.page_count() {
                        let this = page;
                        page += 1;
                        let page = this;
                        let Ok((_, blocks)) = s.blocks(page) else { continue };
                        // parágrafos com ocorrências (os números mudam a cada gravação)
                        let targets: Vec<([f32; 4], String)> =
                            blocks.iter().filter(|b| b.editable && !matches(&b.text(), &find, case).is_empty()).map(|b| (b.rect, b.text())).collect();
                        for (rect, text) in targets {
                            let Ok((_, now)) = s.blocks(page) else { break };
                            let Some(b) = now.iter().find(|b| b.text() == text && (b.rect[0] - rect[0]).abs() < 0.01 && (b.rect[1] - rect[1]).abs() < 0.01) else { continue };
                            let ms = matches(&text, &find, case);
                            let mut spec = b.spec();
                            let len = find.chars().count();
                            for &m in ms.iter().rev() {
                                spec.replace_range(m, m + len, &with);
                            }
                            match s.apply(page, b.id, &spec, true) {
                                Ok(_) => {
                                    let (fp, ch) = s.flow_changes();
                                    flow_pages.extend(fp.iter().copied());
                                    count_changed |= ch;
                                    count += ms.len();
                                    if !pages.contains(&page) {
                                        pages.push(page);
                                    }
                                }
                                Err(e) => errors.push(format!("Página {}: {e}", page + 1)),
                            }
                        }
                    }
                    if !flow_pages.is_empty() || count_changed {
                        // com o número de páginas mudando, os índices antigos não valem: redesenha tudo
                        let all: Vec<usize> = if count_changed { (0..s.page_count()).collect() } else { flow_pages };
                        send(Resp::Flow { pages: all, count: s.page_count(), count_changed });
                    }
                    send(Resp::Replaced { count, pages, errors });
                    send(history(&s, None));
                }
                Req::SetField { page, annot, value } => {
                    let result = s.set_field(page, annot, &value).map_err(|e| e.to_string());
                    let ok = result.is_ok();
                    send(Resp::FieldSet { page, result });
                    if ok {
                        send(history(&s, Some(page)));
                    }
                }
                Req::Objects(page) => send(Resp::Objects { page, objs: s.objects(page).unwrap_or_default() }),
                Req::ObjEdit { page, id, edit } => {
                    let result = s.edit_object(page, id, &edit);
                    let ok = result.is_ok();
                    send(Resp::ObjDone { page, result, text: false });
                    if ok {
                        send(history(&s, Some(page)));
                    }
                }
                Req::Insert { page, what } => {
                    let text = matches!(what, Insert::Text { .. });
                    let result = s.insert(page, &what).map(Some);
                    let ok = result.is_ok();
                    send(Resp::ObjDone { page, result, text });
                    if ok {
                        send(history(&s, Some(page)));
                    }
                }
                Req::CopyObj { page, id, dest, dx, dy } => {
                    let result = s.copy_object(page, id, dest, dx, dy).map(Some);
                    let ok = result.is_ok();
                    send(Resp::ObjDone { page: dest, result, text: false });
                    if ok {
                        send(history(&s, Some(dest)));
                    }
                }
                Req::Save { out } => {
                    let tx2 = tx.clone();
                    let ctx2 = ctx.clone();
                    let result = s.save_verified(&out, &mut |f| {
                        let _ = tx2.send(Resp::SaveProgress(f));
                        ctx2.request_repaint();
                    });
                    send(Resp::Saved { out, result });
                }
            }
        }
    }
    drop(s);
    let _ = std::fs::remove_file(&tmp);
}

// ------------------------------------------------------------------ estado da interface

#[derive(Clone, PartialEq)]
struct Style {
    family: String,
    bold: bool,
    italic: bool,
    underline: bool,
    size: f32,
    color: u32,
    src_font: Option<String>,
    link: Option<String>,
}

impl Style {
    fn of(r: &Run) -> Style {
        Style { family: r.family.clone(), bold: r.bold, italic: r.italic, underline: r.underline, size: r.size, color: r.color, src_font: r.src_font.clone(), link: r.link.clone() }
    }
}

#[derive(Clone)]
struct Snapshot {
    chars: Vec<char>,
    styles: Vec<usize>,
    caret: usize,
    anchor: usize,
}

/// Parágrafo aberto no editor.
struct Editor {
    page: usize,
    block: Block,
    chars: Vec<char>,
    /// Estilo de cada caractere (índice em `table`).
    styles: Vec<usize>,
    table: Vec<Style>,
    /// Estilo para o próximo caractere digitado (B/I/U sem seleção).
    typing: Option<usize>,
    caret: usize,
    anchor: usize,
    align: TAlign,
    line_height: f32,
    indent: f32,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// Versão do conteúdo; a prévia mostrada corresponde a `shown`.
    version: u64,
    sent: u64,
    shown: u64,
    changed_at: Instant,
    applied: Option<Applied>,
    preview: Option<egui::TextureHandle>,
    error: Option<String>,
    committing: bool,
    /// Coluna desejada nas setas ↑/↓.
    goal_x: Option<f32>,
    /// Ctrl+K: o painel põe o foco no campo do link.
    want_link: bool,
}

impl Editor {
    fn new(page: usize, block: Block) -> Editor {
        let mut table: Vec<Style> = Vec::new();
        let (mut chars, mut styles) = (Vec::new(), Vec::new());
        for r in &block.runs {
            let st = Style::of(r);
            let k = table.iter().position(|t| *t == st).unwrap_or_else(|| {
                table.push(st);
                table.len() - 1
            });
            for c in r.text.chars() {
                chars.push(c);
                styles.push(k);
            }
        }
        if table.is_empty() {
            table.push(Style { family: "Liberation Sans".into(), bold: false, italic: false, underline: false, size: 12.0, color: 0, src_font: None, link: None });
        }
        Editor {
            page,
            align: block.align,
            line_height: block.line_height,
            indent: block.indent,
            block,
            chars,
            styles,
            table,
            typing: None,
            caret: 0,
            anchor: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            version: 1,
            sent: 0,
            shown: 0,
            changed_at: Instant::now() - PREVIEW_DELAY,
            applied: None,
            preview: None,
            error: None,
            committing: false,
            goal_x: None,
            want_link: false,
        }
    }

    fn spec(&self) -> Spec {
        let mut runs: Vec<Run> = Vec::new();
        for (i, c) in self.chars.iter().enumerate() {
            let st = &self.table[self.styles[i]];
            match runs.last_mut() {
                Some(r) if Style::of(r) == *st => r.text.push(*c),
                _ => runs.push(Run {
                    family: st.family.clone(),
                    bold: st.bold,
                    italic: st.italic,
                    underline: st.underline,
                    size: st.size,
                    color: st.color,
                    src_font: st.src_font.clone(),
                    link: st.link.clone(),
                    text: c.to_string(),
                    base_font: String::new(),
                }),
            }
        }
        if runs.is_empty() {
            let st = &self.table[self.typing.unwrap_or(0)];
            runs.push(Run { family: st.family.clone(), bold: st.bold, italic: st.italic, underline: st.underline, size: st.size, color: st.color, src_font: st.src_font.clone(), link: st.link.clone(), text: String::new(), base_font: String::new() });
        }
        Spec { align: self.align, line_height: self.line_height, indent: self.indent, runs }
    }

    fn changed(&self) -> bool {
        self.spec() != self.block.spec()
    }

    fn sel(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }

    fn selected_text(&self) -> String {
        let (a, b) = self.sel();
        self.chars[a..b].iter().collect()
    }

    fn snapshot(&mut self) {
        self.undo.push(Snapshot { chars: self.chars.clone(), styles: self.styles.clone(), caret: self.caret, anchor: self.anchor });
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn touch(&mut self) {
        self.version += 1;
        self.changed_at = Instant::now();
        self.error = None;
    }

    fn restore(&mut self, s: Snapshot) {
        self.chars = s.chars;
        self.styles = s.styles;
        self.caret = s.caret.min(self.chars.len());
        self.anchor = s.anchor.min(self.chars.len());
        self.touch();
    }

    fn insert(&mut self, text: &str) {
        let (a, b) = self.sel();
        let st = self.typing.unwrap_or_else(|| {
            if a > 0 {
                self.styles[a - 1]
            } else if b < self.styles.len() {
                self.styles[b]
            } else if let Some(&s) = self.styles.first() {
                s
            } else {
                0
            }
        });
        self.chars.drain(a..b);
        self.styles.drain(a..b);
        let new: Vec<char> = text.chars().filter(|c| *c != '\r').collect();
        let n = new.len();
        self.chars.splice(a..a, new);
        self.styles.splice(a..a, std::iter::repeat_n(st, n));
        self.caret = a + n;
        self.anchor = self.caret;
        self.touch();
    }

    fn delete(&mut self, forward: bool, word: bool) {
        let (mut a, mut b) = self.sel();
        if a == b {
            if forward {
                b = if word { self.word_right(a) } else { (a + 1).min(self.chars.len()) };
            } else {
                a = if word { self.word_left(b) } else { b.saturating_sub(1) };
            }
        }
        if a == b {
            return;
        }
        self.chars.drain(a..b);
        self.styles.drain(a..b);
        self.caret = a;
        self.anchor = a;
        self.touch();
    }

    fn word_left(&self, mut i: usize) -> usize {
        while i > 0 && !self.chars[i - 1].is_alphanumeric() {
            i -= 1;
        }
        while i > 0 && self.chars[i - 1].is_alphanumeric() {
            i -= 1;
        }
        i
    }

    fn word_right(&self, mut i: usize) -> usize {
        let n = self.chars.len();
        while i < n && !self.chars[i].is_alphanumeric() {
            i += 1;
        }
        while i < n && self.chars[i].is_alphanumeric() {
            i += 1;
        }
        i
    }

    /// Aplica uma mudança de estilo à seleção (ou ao parágrafo inteiro).
    fn restyle(&mut self, f: impl Fn(&mut Style)) {
        self.snapshot();
        let (a, b) = self.sel();
        let range = if a == b { 0..self.chars.len() } else { a..b };
        if range.is_empty() {
            // parágrafo vazio: muda o estilo de digitação
            let mut st = self.table[self.typing.unwrap_or(0)].clone();
            f(&mut st);
            st.src_font = None;
            self.typing = Some(self.intern(st));
            self.touch();
            return;
        }
        for i in range {
            let mut st = self.table[self.styles[i]].clone();
            let before = st.clone();
            f(&mut st);
            if st != before {
                // a fonte do PDF só serve para o estilo original
                if st.family != before.family || st.bold != before.bold || st.italic != before.italic {
                    st.src_font = None;
                }
                self.styles[i] = self.intern(st);
            }
        }
        self.touch();
    }

    fn intern(&mut self, st: Style) -> usize {
        self.table.iter().position(|t| *t == st).unwrap_or_else(|| {
            self.table.push(st);
            self.table.len() - 1
        })
    }

    /// Estilo de referência para os controles (primeiro da seleção ou do cursor).
    fn current_style(&self) -> Style {
        let (a, b) = self.sel();
        let i = if a < b { a } else if a > 0 { a - 1 } else { 0 };
        let k = self.typing.or_else(|| self.styles.get(i).copied()).unwrap_or(0);
        self.table[k].clone()
    }

    fn all_in_range(&self, f: impl Fn(&Style) -> bool) -> bool {
        let (a, b) = self.sel();
        let r = if a == b { 0..self.chars.len() } else { a..b };
        r.clone().all(|i| f(&self.table[self.styles[i]])) && !r.is_empty()
    }

    // --- posições na tela (caixas da última prévia)

    fn line_of(&self, i: usize) -> Option<usize> {
        let a = self.applied.as_ref()?;
        if a.chars.is_empty() {
            return None;
        }
        Some(a.chars.get(i.min(a.chars.len() - 1))?.line)
    }

    /// Posição do cursor: (x, y0, y1) normalizados.
    fn caret_pos(&self, i: usize) -> Option<(f32, f32, f32)> {
        let a = self.applied.as_ref()?;
        let n = a.chars.len();
        if n == 0 {
            let b = a.bbox;
            return Some((b[0], b[1], b[3]));
        }
        let line_y = |l: usize, fallback: [f32; 4]| a.lines.get(l).map(|lb| (lb.rect[1], lb.rect[3])).unwrap_or((fallback[1], fallback[3]));
        if i >= n || self.chars.get(i) == Some(&'\n') {
            if i == 0 {
                let r = a.chars[0].rect;
                let (y0, y1) = line_y(a.chars[0].line, r);
                return Some((r[0], y0, y1));
            }
            let r = a.chars[(i - 1).min(n - 1)].rect;
            // depois de uma quebra manual: começo da linha seguinte
            if self.chars.get(i - 1) == Some(&'\n') && i >= n {
                let l = a.chars[n - 1].line + 1;
                if let Some(lb) = a.lines.get(l) {
                    return Some((lb.rect[0], lb.rect[1], lb.rect[3]));
                }
                let h = r[3] - r[1];
                return Some((a.bbox[0], r[3] + h * 0.2, r[3] + h * 1.2));
            }
            let (y0, y1) = line_y(a.chars[(i - 1).min(n - 1)].line, r);
            return Some((r[2], y0, y1));
        }
        let r = a.chars[i].rect;
        let (y0, y1) = line_y(a.chars[i].line, r);
        Some((r[0], y0, y1))
    }

    /// Caractere mais próximo de um ponto (normalizado) → índice do cursor.
    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let a = self.applied.as_ref()?;
        if a.chars.is_empty() {
            return Some(0);
        }
        // linha: a que contém y ou a mais próxima
        let line = a
            .lines
            .iter()
            .enumerate()
            .min_by(|(_, p), (_, q)| {
                let d = |r: &[f32; 4]| if y < r[1] { r[1] - y } else if y > r[3] { y - r[3] } else { 0.0 };
                d(&p.rect).total_cmp(&d(&q.rect))
            })
            .map(|(k, _)| k)?;
        let idx: Vec<usize> = (0..a.chars.len()).filter(|&i| a.chars[i].line == line).collect();
        let (Some(&first), Some(&last)) = (idx.first(), idx.last()) else { return Some(0) };
        for &i in &idx {
            let r = a.chars[i].rect;
            if x < (r[0] + r[2]) / 2.0 {
                return Some(i);
            }
        }
        // fim da linha: antes do espaço/quebra que encerra a linha
        let end = if matches!(self.chars.get(last), Some(' ') | Some('\n')) && last > first { last } else { last + 1 };
        Some(end.min(self.chars.len()))
    }

    fn line_bounds(&self, i: usize) -> (usize, usize) {
        let Some(a) = self.applied.as_ref() else { return (0, self.chars.len()) };
        let Some(l) = self.line_of(i) else { return (0, self.chars.len()) };
        if i >= a.chars.len() && self.chars.last() == Some(&'\n') {
            return (i, i);
        }
        let idx: Vec<usize> = (0..a.chars.len()).filter(|&k| a.chars[k].line == l).collect();
        let s = idx.first().copied().unwrap_or(0);
        let mut e = idx.last().map(|k| k + 1).unwrap_or(self.chars.len());
        if e > s && matches!(self.chars.get(e - 1), Some('\n')) {
            e -= 1;
        }
        (s, e.min(self.chars.len()))
    }

    fn vertical(&mut self, down: bool) -> Option<usize> {
        let (x, y0, y1) = self.caret_pos(self.caret)?;
        let gx = *self.goal_x.get_or_insert(x);
        let h = (y1 - y0).max(0.001);
        let y = if down { y1 + h * 0.6 } else { y0 - h * 0.6 };
        let a = self.applied.as_ref()?;
        let top = a.lines.first()?.rect[1];
        let bottom = a.lines.last()?.rect[3];
        if y < top {
            return Some(0);
        }
        if y > bottom {
            return Some(self.chars.len());
        }
        self.hit(gx, y)
    }
}

#[derive(Default)]
struct PageState {
    info: Option<PageInfo>,
    blocks: Option<Vec<Block>>,
    blocks_asked: bool,
    objects: Option<Vec<PdfObject>>,
    ver: u64,
    tex: Option<(u64, u32, egui::TextureHandle)>,
    asked: Option<(u64, u32)>,
}

enum Load {
    Loading,
    Ready,
    Failed(String),
}

pub struct EditPanel {
    tx: Sender<Req>,
    rx: Receiver<Resp>,
    load: Load,
    pages: Vec<PageState>,
    families: Vec<String>,
    editor: Option<Editor>,
    undo: usize,
    redo: usize,
    find: String,
    replace: String,
    case: bool,
    last_found: (usize, usize),
    jump: Option<(usize, f32)>,
    saving: Option<f32>,
    saved: Option<(PathBuf, SaveReport)>,
    /// Há edições gravadas na sessão que ainda não foram salvas.
    unsaved: bool,
    confirm_close: bool,
    /// As páginas da sessão correspondem 1:1 ao PDF original da bandeja.
    uids: Option<Vec<u64>>,
    current: usize,
    /// Centro da parte visível da página atual (pontos da página), para inserir objetos.
    view_center: (f32, f32),
    seq: u64,
    family_filter: String,
    /// Campo de formulário aberto no painel.
    field: Option<FieldEdit>,
    /// Endereço do link no painel do editor (Ctrl+K).
    link_buf: String,
    link_focus: bool,
    /// Imagens, desenhos e formas: seleção, arraste e área de transferência.
    obj: obj::ObjState,
    /// O documento permite passar texto para a página seguinte / opção ligada.
    flow_avail: bool,
    flow_on: bool,
    /// O número de páginas mudou nesta sessão (texto que passou de página).
    pages_changed: bool,
}

/// Campo de formulário sendo preenchido.
struct FieldEdit {
    page: usize,
    field: Field,
    value: String,
    rect: [f32; 4],
}

impl EditPanel {
    fn new(ctx: &egui::Context, pages: Vec<Page>) -> EditPanel {
        let (tx, wrx) = channel();
        let (wtx, rx) = channel();
        let orig = original_of(&pages);
        let uids = orig.as_ref().map(|_| pages.iter().map(|p| p.uid).collect());
        let from = match orig {
            Some((path, pw)) => LoadFrom::File(path, pw),
            None => LoadFrom::Pages(pages),
        };
        let c = ctx.clone();
        std::thread::Builder::new().name("editor".into()).spawn(move || worker(from, wrx, wtx, c)).expect("thread");
        EditPanel {
            tx,
            rx,
            load: Load::Loading,
            pages: Vec::new(),
            families: Vec::new(),
            editor: None,
            undo: 0,
            redo: 0,
            find: String::new(),
            replace: String::new(),
            case: false,
            last_found: (0, 0),
            jump: None,
            saving: None,
            saved: None,
            unsaved: false,
            confirm_close: false,
            uids,
            current: 0,
            view_center: (0.0, 0.0),
            seq: 0,
            family_filter: String::new(),
            field: None,
            link_buf: String::new(),
            link_focus: false,
            obj: obj::ObjState::new(),
            flow_avail: false,
            flow_on: false,
            pages_changed: false,
        }
    }

    pub fn busy(&self) -> bool {
        self.saving.is_some() || matches!(self.load, Load::Loading) || self.editor.as_ref().is_some_and(|e| e.committing)
    }

    fn send(&self, r: Req) {
        let _ = self.tx.send(r);
    }

    fn signed(&self) -> bool {
        self.pages.iter().any(|p| p.info.as_ref().is_some_and(|i| i.signed))
    }

    fn forms(&self) -> bool {
        self.pages.iter().any(|p| p.info.as_ref().is_some_and(|i| i.forms))
    }

    fn refresh_page(&mut self, page: usize) {
        if let Some(ps) = self.pages.get_mut(page) {
            ps.ver += 1;
            ps.blocks_asked = true;
            self.send(Req::Blocks(page));
            self.send(Req::Objects(page));
        }
    }

    fn open_block(&mut self, page: usize, block: Block) {
        self.field = None;
        let ed = Editor::new(page, block);
        self.link_buf = ed.current_style().link.map(|l| self.link_text(page, &l)).unwrap_or_default();
        self.editor = Some(ed);
    }

    /// Endereço do link para mostrar no painel ("https://…" ou "#3" para a página 3).
    fn link_text(&self, page: usize, link: &str) -> String {
        let target = match link.strip_prefix('a').and_then(|n| n.parse::<usize>().ok()) {
            Some(k) => self.pages.get(page).and_then(|ps| ps.info.as_ref()).and_then(|i| i.links.get(k)).map(|a| a.target.clone()).unwrap_or_default(),
            None => link.to_string(),
        };
        if let Some(u) = target.strip_prefix("U:") {
            u.to_string()
        } else if let Some(n) = target.strip_prefix("P:").and_then(|n| n.trim().parse::<usize>().ok()) {
            format!("#{}", n + 1)
        } else {
            target.strip_prefix("N:").unwrap_or("").to_string()
        }
    }

    /// Campos preenchíveis da página com a caixa de cada um.
    fn page_fields(&self, page: usize) -> Vec<(Field, [f32; 4])> {
        let Some(info) = self.pages.get(page).and_then(|ps| ps.info.as_ref()) else { return Vec::new() };
        info.fields
            .iter()
            .filter(|f| !f.read_only && matches!(f.kind.as_str(), "text" | "check" | "radio" | "choice"))
            .filter_map(|f| info.links.get(f.annot).map(|a| (f.clone(), a.rect)))
            .collect()
    }

    fn poll(&mut self, ctx: &egui::Context) -> Vec<String> {
        let mut msgs = Vec::new();
        while let Ok(r) = self.rx.try_recv() {
            match r {
                Resp::Opened { pages, flow } => {
                    self.load = Load::Ready;
                    self.flow_avail = flow;
                    self.flow_on = flow;
                    self.pages = (0..pages).map(|_| PageState::default()).collect();
                    // a primeira página informa assinatura e formulários
                    if pages > 0 {
                        self.pages[0].blocks_asked = true;
                        self.send(Req::Blocks(0));
                        self.send(Req::Objects(0));
                    }
                }
                Resp::Families(f) => self.families = f,
                Resp::Flow { pages, count, count_changed } => {
                    if count_changed {
                        // páginas criadas/removidas: o estado por página recomeça (carrega de novo ao aparecer)
                        self.pages = (0..count).map(|_| PageState::default()).collect();
                        self.pages_changed = true;
                        self.editor = None;
                        self.obj.sel = None;
                        self.current = self.current.min(count.saturating_sub(1));
                    }
                    for p in pages {
                        self.refresh_page(p);
                    }
                }
                Resp::Failed(e) => self.load = Load::Failed(e),
                Resp::Blocks { page, info, blocks } => {
                    if let Some(ps) = self.pages.get_mut(page) {
                        ps.info = Some(info);
                        ps.blocks = Some(blocks);
                    }
                    // caixa de texto recém-inserida: abre no editor com o texto selecionado
                    if let Some((pp, bid)) = self.obj.pending_text {
                        if pp == page {
                            self.obj.pending_text = None;
                            let blk = self.pages[page].blocks.as_ref().and_then(|b| b.iter().find(|x| x.id == bid).cloned());
                            if let Some(blk) = blk {
                                self.obj.sel = None;
                                self.open_block(page, blk);
                                if let Some(ed) = self.editor.as_mut() {
                                    ed.anchor = 0;
                                    ed.caret = ed.chars.len();
                                }
                            }
                        }
                    }
                }
                Resp::Objects { page, objs } => {
                    if let Some(ps) = self.pages.get_mut(page) {
                        ps.objects = Some(objs);
                    }
                    self.obj.objects_arrived(page, self.pages[page].objects.as_deref().unwrap_or(&[]));
                }
                Resp::ObjDone { page, result, text } => match result {
                    Ok(id) => {
                        self.unsaved = true;
                        self.saved = None;
                        self.obj.done(page, id, text);
                    }
                    Err(e) => {
                        self.obj.failed();
                        msgs.push(format!("!{e}"));
                    }
                },
                Resp::Image { page, ver, px, img } => {
                    if let Some(ps) = self.pages.get_mut(page) {
                        if ver == ps.ver && ps.tex.as_ref().is_none_or(|t| t.0 != ver || t.1 <= px) {
                            let ci = egui::ColorImage::from_rgba_unmultiplied(img.size(), img.pixels());
                            ps.tex = Some((ver, px, ctx.load_texture(format!("edit-{page}-{ver}-{px}"), ci, egui::TextureOptions::LINEAR)));
                        }
                    }
                }
                Resp::Preview { seq, result } => {
                    if let Some(e) = self.editor.as_mut() {
                        if seq >= e.shown && seq <= e.version {
                            e.shown = seq;
                            match result {
                                Ok((a, img)) => {
                                    if let Some(img) = img {
                                        let ci = egui::ColorImage::from_rgba_unmultiplied(img.size(), img.pixels());
                                        e.preview = Some(ctx.load_texture("edit-preview", ci, egui::TextureOptions::LINEAR));
                                    }
                                    e.applied = Some(a);
                                    e.error = None;
                                }
                                Err(err) => e.error = Some(err),
                            }
                        }
                    }
                }
                Resp::Committed { page, result } => {
                    let committing = self.editor.as_ref().is_some_and(|e| e.committing);
                    match result {
                        Ok(a) => {
                            if committing {
                                self.editor = None;
                            }
                            self.unsaved = true;
                            self.saved = None;
                            self.refresh_page(page);
                            msgs.extend(a.warnings);
                        }
                        Err(e) => {
                            if let Some(ed) = self.editor.as_mut() {
                                ed.committing = false;
                                ed.error = Some(e.clone());
                            }
                            msgs.push(format!("!{e}"));
                        }
                    }
                }
                Resp::History { page, undo, redo } => {
                    self.undo = undo;
                    self.redo = redo;
                    self.obj.history_changed(page);
                    if let Some(p) = page {
                        self.refresh_page(p);
                        self.unsaved = true;
                        self.saved = None;
                    }
                }
                Resp::Found(f) => match f {
                    Some((page, block, a, b)) => {
                        self.last_found = (page, block * 100_000 + a);
                        let blk = self.pages.get(page).and_then(|ps| ps.blocks.as_ref()).and_then(|bl| bl.iter().find(|x| x.id == block).cloned());
                        if let Some(blk) = blk {
                            let y = blk.rect[1];
                            self.open_block(page, blk);
                            if let Some(e) = self.editor.as_mut() {
                                e.anchor = a;
                                e.caret = b;
                            }
                            self.jump = Some((page, y));
                        } else {
                            // blocos da página ainda não carregados: carrega e procura de novo
                            if let Some(ps) = self.pages.get_mut(page) {
                                ps.blocks_asked = true;
                            }
                            self.send(Req::Blocks(page));
                            self.last_found = (page, (block * 100_000 + a).saturating_sub(1));
                            self.jump = Some((page, 0.0));
                            msgs.push("#refind".into());
                        }
                    }
                    None => msgs.push("Nenhuma ocorrência encontrada.".into()),
                },
                Resp::Replaced { count, pages, errors } => {
                    for &p in &pages {
                        self.refresh_page(p);
                    }
                    if count > 0 {
                        self.unsaved = true;
                        self.saved = None;
                    }
                    msgs.push(format!("+{count} substituição(ões) em {} página(s).", pages.len()));
                    for e in errors.into_iter().take(3) {
                        msgs.push(format!("!{e}"));
                    }
                }
                Resp::FieldSet { page, result } => match result {
                    Ok(()) => {
                        self.field = None;
                        self.unsaved = true;
                        self.saved = None;
                        self.refresh_page(page);
                    }
                    Err(e) => msgs.push(format!("!Não foi possível preencher o campo: {e}")),
                },
                Resp::SaveProgress(f) => self.saving = Some(f),
                Resp::Saved { out, result } => {
                    self.saving = None;
                    match result {
                        Ok(rep) => {
                            self.unsaved = false;
                            self.saved = Some((out, rep));
                            msgs.push("#saved".into());
                        }
                        Err(e) => msgs.push(format!("!Não foi possível salvar: {e}")),
                    }
                }
            }
        }
        msgs
    }
}

// ------------------------------------------------------------------ integração com o app

impl PdfApp {
    pub(crate) fn toggle_edit(&mut self, ctx: &egui::Context) {
        if let Some(e) = &mut self.edit {
            if e.busy() && e.saving.is_some() {
                self.toasts.info("Aguarde o salvamento terminar.");
                return;
            }
            if (e.unsaved || e.editor.as_ref().is_some_and(|ed| ed.changed())) && !e.confirm_close {
                e.confirm_close = true;
                self.toasts.warning("Há edições não salvas. Clique em fechar de novo para descartá-las.");
                return;
            }
            self.edit = None;
            return;
        }
        if self.ws.is_empty() {
            self.toasts.info("Abra um PDF para editar o texto.");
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
        self.extract = None;
        self.sel = None;
        let pages = self.pages_for(crate::Scope::All);
        self.edit = Some(EditPanel::new(ctx, pages));
    }

    fn handle_edit_msgs(&mut self, msgs: Vec<String>) {
        for m in msgs {
            if let Some(e) = m.strip_prefix('!') {
                self.toasts.error(e.to_string());
            } else if let Some(s) = m.strip_prefix('+') {
                self.toasts.success(s.to_string());
            } else if m == "#refind" {
                // os parágrafos da página chegaram depois da busca: repete quando chegarem
                self.edit_refind = true;
            } else if m == "#saved" {
                self.after_edit_saved();
            } else {
                self.toasts.info(m);
            }
        }
    }

    fn after_edit_saved(&mut self) {
        let Some(e) = &self.edit else { return };
        let Some((out, rep)) = &e.saved else { return };
        let name = out.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let detail = if rep.pixels_skipped {
            format!("{} texto(s) conferido(s)", rep.texts_checked)
        } else {
            format!("{} texto(s) e {} página(s) conferidos", rep.texts_checked, rep.pages_checked)
        };
        filume_core::recents::add(out, "filume.pdf", filume_core::Kind::Pdf);
        self.toasts.success(format!("PDF editado salvo: {name} ({detail})"));
        // a bandeja passa a mostrar o arquivo editado (quando as páginas são as mesmas)
        if e.pages_changed {
            self.toasts.info("O arquivo salvo tem outro número de páginas (o texto passou de página). Abra-o para continuar trabalhando nele.");
            return;
        }
        if let (Some(uids), Ok(doc)) = (e.uids.clone(), PdfDoc::open(out, None)) {
            if doc.page_count() == uids.len() {
                let doc = Arc::new(doc);
                let edits: Vec<(u64, Source)> = uids.iter().enumerate().map(|(i, &u)| (u, Source::Pdf { doc: doc.clone(), index: i })).collect();
                self.ws.replace_sources(edits);
            }
        }
    }

    fn save_edited(&mut self) {
        let name = format!("{} (editado).pdf", self.doc_name.clone().unwrap_or_else(|| "documento".into()));
        let dlg = self.dialog_dir(rfd::FileDialog::new()).set_title("Salvar PDF editado").set_file_name(&name).add_filter("PDF", &["pdf"]);
        let Some(mut dest) = dlg.save_file() else { return };
        if dest.extension().is_none() {
            dest.set_extension("pdf");
        }
        self.remember_dir(&dest);
        // o PDF aberto na bandeja pode estar em uso (Windows): grava ao lado e avisa
        let open_now = self.ws.pages.iter().any(|p| matches!(&p.source, Source::Pdf { doc, .. } if doc.path() == dest));
        if open_now && cfg!(windows) {
            self.toasts.error("Esse arquivo está aberto no FiPDF. Escolha outro nome.");
            return;
        }
        if let Some(e) = &mut self.edit {
            e.saving = Some(0.0);
            e.send(Req::Save { out: dest });
        }
    }

    // ------------------------------------------------------------------ painel direito

    pub(crate) fn edit_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let msgs = match self.edit.as_mut() {
            Some(e) => e.poll(&ctx),
            None => return,
        };
        self.handle_edit_msgs(msgs);
        let p = theme::palette(&ctx);
        let mut close = false;
        let mut action: Option<&str> = None;
        panel_frame(&p).show(ui, |ui| {
            ui.set_min_height(ui.available_height());
            close = panel_header(ui, &p, icons::PENCIL, "Editar", "Texto, imagens, desenhos e formulários");
            ui.add_space(10.0);
            let Some(e) = self.edit.as_mut() else { return };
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
                        note(ui, &p, icons::WARNING, p.danger, &format!("Não foi possível abrir para edição: {err}"));
                        return;
                    }
                    Load::Ready => {}
                }
                if e.signed() {
                    note(ui, &p, icons::SIGNATURE, p.warning, "Este PDF tem assinatura digital. Editar o texto invalida a assinatura.");
                    ui.add_space(6.0);
                }
                if e.field.is_some() {
                    field_controls(ui, &p, e, &mut action);
                } else if e.editor.is_some() {
                    editor_controls(ui, &p, e, &mut action);
                } else if e.obj.sel.is_some() {
                    obj::controls(ui, &p, e, &mut action);
                } else {
                    idle_controls(ui, &p, e, &mut action);
                }
            });
        });
        match action {
            Some("save") => self.save_edited(),
            Some("apply") => self.edit_commit(),
            Some("cancel") => {
                if let Some(e) = &mut self.edit {
                    e.editor = None;
                }
            }
            Some("field_apply") => {
                if let Some(e) = &mut self.edit {
                    if let Some(f) = &e.field {
                        e.send(Req::SetField { page: f.page, annot: f.field.annot, value: f.value.clone() });
                    }
                }
            }
            Some("field_cancel") => {
                if let Some(e) = &mut self.edit {
                    e.field = None;
                }
            }
            Some(a) if a.starts_with("ins_") || a.starts_with("obj_") => self.obj_action(a),
            Some("undo") => self.edit_undo(),
            Some("redo") => self.edit_redo(),
            Some("find") => self.edit_find(),
            Some("replace_all") => {
                if let Some(e) = &mut self.edit {
                    if !e.find.is_empty() {
                        e.editor = None;
                        e.send(Req::ReplaceAll { find: e.find.clone(), with: e.replace.clone(), case: e.case });
                    }
                }
            }
            _ => {}
        }
        let msgs: Vec<String> = self.edit.as_mut().map(|e| std::mem::take(&mut e.obj.msgs)).unwrap_or_default();
        for m in msgs {
            match m.strip_prefix('!') {
                Some(err) => self.toasts.error(err.to_string()),
                None => self.toasts.info(m),
            }
        }
        if close {
            self.toggle_edit(&ctx);
        }
    }

    fn obj_action(&mut self, a: &str) {
        let pick_image = |app: &PdfApp, title: &str| {
            app.dialog_dir(rfd::FileDialog::new())
                .set_title(title)
                .add_filter("Imagens", &["jpg", "jpeg", "png", "webp", "bmp", "gif", "tif", "tiff", "heic", "heif", "avif"])
                .pick_file()
        };
        match a {
            "ins_image" | "obj_replace" => {
                let Some(path) = pick_image(self, if a == "ins_image" { "Inserir imagem" } else { "Trocar imagem" }) else { return };
                if let Some(dir) = path.parent() {
                    self.remember_dir(dir);
                }
                let Some(e) = &mut self.edit else { return };
                if a == "ins_image" {
                    let page = e.current;
                    e.obj.insert(&e.tx, page, Insert::Image { path, cx: e.view_center.0, cy: e.view_center.1, w: 0.0, h: 0.0 });
                } else {
                    let tx = e.tx.clone();
                    e.obj.send_now(&tx, ObjEdit { replace_image: Some(path), ..Default::default() });
                }
            }
            "ins_text" => {
                let Some(e) = &mut self.edit else { return };
                let page = e.current;
                e.obj.insert(&e.tx, page, Insert::Text { cx: e.view_center.0, cy: e.view_center.1, w: 220.0 });
            }
            "obj_copy" => {
                if let Some(e) = &mut self.edit {
                    e.obj.copy();
                }
                self.toasts.info("Objeto copiado: Ctrl+V cola nesta ou em outra página.");
            }
            "obj_dup" | "obj_paste" => {
                let Some(e) = &mut self.edit else { return };
                let dest = if a == "obj_dup" {
                    e.obj.copy();
                    e.obj.sel.as_ref().map(|(p, _)| *p).unwrap_or(e.current)
                } else {
                    e.current
                };
                e.obj.paste(&e.tx, &e.pages, dest);
            }
            _ => {
                if let Some(kind) = a.strip_prefix("ins_") {
                    let Some(e) = &mut self.edit else { return };
                    let page = e.current;
                    e.obj.insert(&e.tx, page, Insert::Shape { kind: kind.to_string(), cx: e.view_center.0, cy: e.view_center.1, w: 0.0, h: 0.0 });
                }
            }
        }
    }

    fn edit_commit(&mut self) {
        let Some(e) = &mut self.edit else { return };
        let Some(ed) = &mut e.editor else { return };
        if !ed.changed() {
            e.editor = None;
            return;
        }
        if ed.committing {
            return;
        }
        ed.committing = true;
        let r = Req::Commit { page: ed.page, block: ed.block.id, spec: ed.spec() };
        e.send(r);
    }

    fn edit_undo(&mut self) {
        if let Some(e) = &mut self.edit {
            if e.undo > 0 && e.editor.is_none() {
                e.send(Req::Undo);
            }
        }
    }

    fn edit_redo(&mut self) {
        if let Some(e) = &mut self.edit {
            if e.redo > 0 && e.editor.is_none() {
                e.send(Req::Redo);
            }
        }
    }

    fn edit_find(&mut self) {
        if let Some(e) = &mut self.edit {
            if e.find.is_empty() {
                return;
            }
            // continua depois da ocorrência selecionada
            let from = match &e.editor {
                Some(ed) => (ed.page, ed.block.id * 100_000 + ed.sel().0),
                None => (e.current, 0),
            };
            let from = if e.editor.is_none() && e.last_found.0 == e.current { e.last_found } else { from };
            if let Some(ed) = &e.editor {
                if ed.changed() {
                    self.toasts.info("Aplique ou cancele a edição atual antes de procurar.");
                    return;
                }
            }
            e.editor = None;
            e.send(Req::Find { text: e.find.clone(), case: e.case, from });
        }
    }

    // ------------------------------------------------------------------ área central

    pub(crate) fn edit_view(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let msgs = match self.edit.as_mut() {
            Some(e) => e.poll(&ctx),
            None => return,
        };
        self.handle_edit_msgs(msgs);
        if std::mem::take(&mut self.edit_refind) {
            self.edit_find();
        }
        let p = theme::palette(&ctx);
        let zoom = &mut self.reader_zoom;
        let Some(e) = self.edit.as_mut() else { return };
        if !matches!(e.load, Load::Ready) {
            ui.centered_and_justified(|ui| {
                widgets::loading_indicator(ui, 40.0);
            });
            return;
        }
        // teclado do editor
        let mut commit = false;
        let mut cancel = false;
        if !ctx.wants_keyboard_input() {
            if let Some(ed) = e.editor.as_mut() {
                let (c, x) = editor_keys(&ctx, ed);
                commit = c;
                cancel = x;
            } else {
                if e.field.is_none() {
                    obj::keys(&ctx, &mut e.obj, &e.tx, &e.pages, e.current);
                }
                let (undo, redo) = ctx.input_mut(|i| {
                    (i.consume_key(Modifiers::COMMAND, Key::Z), i.consume_key(Modifiers::COMMAND, Key::Y) || i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z))
                });
                if undo && e.undo > 0 && !e.obj.busy() {
                    e.obj.deselect();
                    e.send(Req::Undo);
                }
                if redo && e.redo > 0 && !e.obj.busy() {
                    e.obj.deselect();
                    e.send(Req::Redo);
                }
            }
        }
        if cancel {
            e.editor = None;
        }
        if e.editor.is_none() && e.field.is_some() && !ctx.wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            e.field = None;
        }
        // prévia (com um pequeno atraso enquanto digita)
        let mut preview_px = 0u32;
        // barra superior
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            let hint = if e.editor.is_some() {
                "Ctrl+Enter aplica · Esc cancela · Ctrl+K link · Enter numa lista cria item"
            } else if e.obj.sel.is_some() {
                "Arraste para mover · alças: tamanho e giro · Del exclui · Ctrl+C/V/D · setas · Esc"
            } else {
                "Clique num parágrafo, numa imagem, num desenho ou num campo para editar"
            };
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
        let jump = e.jump.take();
        let mut clicked_block: Option<(usize, Block)> = None;
        let mut clicked_field: Option<(usize, Field, [f32; 4])> = None;
        let mut clicked_outside = false;
        let mut scroll = egui::ScrollArea::both().id_salt("edit-pages").auto_shrink([false, false]);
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
            preview_px = px;
            let n = e.pages.len();
            for i in 0..n {
                let aspect = {
                    let ps = &e.pages[i];
                    match (&ps.info, &ps.tex) {
                        (Some(inf), _) if inf.width > 0.0 && inf.height > 0.0 => inf.width / inf.height,
                        (_, Some((_, _, t))) => t.aspect_ratio(),
                        _ => 0.7727,
                    }
                };
                let h = page_w / aspect.max(0.05);
                let rect = Rect::from_min_size(egui::pos2(x0 + (content_w - page_w) / 2.0, y), Vec2::new(page_w, h));
                y += h + 18.0;
                if let Some((jp, jy)) = jump {
                    if jp == i {
                        let target = rect.top() + jy * h;
                        ui.scroll_to_rect(Rect::from_min_size(egui::pos2(rect.left(), target - 80.0), Vec2::new(10.0, 160.0)), Some(Align::Center));
                    }
                }
                let d = (rect.center().y.clamp(viewport.top(), viewport.bottom()) - viewport.center().y).abs() + if rect.intersects(viewport) { 0.0 } else { 1e6 };
                if d < best {
                    best = d;
                    e.current = i;
                    let wpt = e.pages[i].info.as_ref().map(|inf| inf.width).unwrap_or(0.0);
                    if wpt > 0.0 {
                        let sc = rect.width() / wpt;
                        let hpt = rect.height() / sc;
                        let vc = viewport.center();
                        let cx = ((vc.x - rect.left()) / sc).clamp(wpt * 0.25, wpt * 0.75);
                        let cy = ((vc.y - rect.top()) / sc).clamp(hpt * 0.2, hpt * 0.8);
                        e.view_center = (cx, cy);
                    } else {
                        e.view_center = (0.0, 0.0);
                    }
                }
                if !rect.intersects(viewport.expand(h)) {
                    continue;
                }
                let fields = if e.editor.is_none() { e.page_fields(i) } else { Vec::new() };
                let open_field = e.field.as_ref().filter(|f| f.page == i).map(|f| f.rect);
                let ps = &mut e.pages[i];
                if !ps.blocks_asked {
                    ps.blocks_asked = true;
                    let _ = e.tx.send(Req::Blocks(i));
                    let _ = e.tx.send(Req::Objects(i));
                }
                let need = ps.tex.as_ref().is_none_or(|t| t.0 != ps.ver || t.1 < px);
                if need && ps.asked != Some((ps.ver, px)) {
                    ps.asked = Some((ps.ver, px));
                    let _ = e.tx.send(Req::Render { page: i, ver: ps.ver, px });
                }
                let painter = ui.painter().clone();
                painter.rect_filled(rect.translate(Vec2::new(0.0, 4.0)).expand(2.0), CornerRadius::same(6), Color32::from_black_alpha(if p.dark { 110 } else { 40 }));
                let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                let editing_here = e.editor.as_ref().is_some_and(|ed| ed.page == i);
                let preview = e.editor.as_ref().filter(|ed| ed.page == i).and_then(|ed| ed.preview.as_ref());
                match (preview, &ps.tex) {
                    (Some(t), _) => {
                        painter.image(t.id(), rect, uv, Color32::WHITE);
                    }
                    (None, Some((_, _, t))) => {
                        painter.image(t.id(), rect, uv, Color32::WHITE);
                    }
                    _ => {
                        painter.rect_filled(rect, CornerRadius::same(2), Color32::from_gray(235));
                    }
                }
                let resp = ui.interact(rect, egui::Id::new(("edit-page", i)), Sense::click_and_drag());
                let to_screen = |r: [f32; 4]| Rect::from_min_max(egui::pos2(rect.left() + r[0] * rect.width(), rect.top() + r[1] * rect.height()), egui::pos2(rect.left() + r[2] * rect.width(), rect.top() + r[3] * rect.height()));
                let norm = |pos: egui::Pos2| ((pos.x - rect.left()) / rect.width(), (pos.y - rect.top()) / rect.height());
                let objs_on = e.editor.is_none() && e.field.is_none();
                let pc = obj::PageCtx {
                    page: i,
                    rect,
                    width_pt: ps.info.as_ref().map(|inf| inf.width).unwrap_or(0.0),
                    objs: ps.objects.as_deref(),
                    tex: ps.tex.as_ref().map(|t| (t.2.id(), t.0)),
                    ver: ps.ver,
                };
                let obj_claims = objs_on && obj::claims(&e.obj, &pc, pointer);
                let pointer = if obj_claims { None } else { pointer };
                // campos de formulário (têm prioridade sobre os parágrafos)
                let mut field_hover: Option<(Field, [f32; 4])> = None;
                for (f, fr) in &fields {
                    let r = to_screen(*fr).expand(2.0);
                    let over = pointer.is_some_and(|pt| r.contains(pt));
                    if over {
                        field_hover = Some((f.clone(), *fr));
                    }
                    let open = open_field == Some(*fr);
                    painter.rect_filled(r, CornerRadius::same(3), theme::mix(Color32::TRANSPARENT, p.primary, if over || open { 0.18 } else { 0.08 }));
                    let st = if over || open { Stroke::new(2.0_f32, p.primary) } else { Stroke::new(1.5_f32, theme::mix(Color32::TRANSPARENT, p.primary, 0.7)) };
                    painter.rect_stroke(r, CornerRadius::same(3), st, StrokeKind::Outside);
                }
                if let Some((f, _)) = &field_hover {
                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                    let tip = if f.name.is_empty() { "Campo do formulário".to_string() } else { format!("Campo \"{}\"", f.name) };
                    if let Some(pt) = pointer {
                        hover_tip(&ctx, &p, pt, &tip);
                    }
                }
                // links: o endereço aparece ao passar o mouse
                if e.editor.is_none() && field_hover.is_none() {
                    if let (Some(info), Some(pt)) = (&ps.info, pointer) {
                        for a in info.links.iter().filter(|a| a.subtype == "Link") {
                            if to_screen(a.rect).contains(pt) {
                                let t = a.target.strip_prefix("U:").map(str::to_string).or_else(|| a.target.strip_prefix("P:").map(|n| format!("Ir para a página {}", n.trim().parse::<usize>().map(|n| n + 1).unwrap_or(0)))).unwrap_or_else(|| "Link".into());
                                hover_tip(&ctx, &p, pt, &format!("{} {t}", icons::LINK));
                                break;
                            }
                        }
                    }
                }
                // contornos dos parágrafos
                let mut hovered: Option<&Block> = None;
                if let Some(blocks) = &ps.blocks {
                    for b in blocks {
                        if editing_here && e.editor.as_ref().is_some_and(|ed| ed.block.id == b.id) {
                            continue;
                        }
                        let r = to_screen(b.rect).expand(3.0);
                        let over = pointer.is_some_and(|pt| r.contains(pt) && rect.contains(pt));
                        if over && field_hover.is_none() && hovered.is_none_or(|h: &Block| (h.rect[2] - h.rect[0]) * (h.rect[3] - h.rect[1]) > (b.rect[2] - b.rect[0]) * (b.rect[3] - b.rect[1])) {
                            hovered = Some(b);
                        }
                    }
                    for b in blocks {
                        let r = to_screen(b.rect).expand(3.0);
                        let is_hover = hovered.is_some_and(|h| h.id == b.id);
                        if b.editable {
                            if is_hover {
                                painter.rect_filled(r, CornerRadius::same(3), theme::mix(Color32::TRANSPARENT, p.primary, 0.08));
                                painter.rect_stroke(r, CornerRadius::same(3), Stroke::new(1.5_f32, p.primary), StrokeKind::Outside);
                            } else if e.editor.is_none() {
                                painter.rect_stroke(r, CornerRadius::same(3), Stroke::new(1.0_f32, theme::mix(Color32::TRANSPARENT, p.primary, 0.25)), StrokeKind::Outside);
                            }
                        } else if is_hover {
                            dashed_rect(&painter, r, Stroke::new(1.2_f32, p.text_muted));
                        }
                    }
                }
                if let Some(h) = hovered {
                    if h.editable {
                        ctx.set_cursor_icon(egui::CursorIcon::Text);
                    } else {
                        let why = reason_text(&h.reason);
                        resp.clone().on_hover_text(why);
                    }
                }
                // imagens e desenhos
                let mut obj_took = false;
                // caixa de texto sob o ponteiro: clique seleciona a caixa, duplo clique abre o texto
                let mut tbox_hit: Option<PdfObject> = None;
                let mut obj_front = false;
                if objs_on {
                    let real_pointer = ctx.input(|i| i.pointer.interact_pos());
                    tbox_hit = real_pointer.filter(|pt| rect.contains(*pt)).and_then(|pt| {
                        let (nx, ny) = norm(pt);
                        ps.objects.as_deref().and_then(|os| os.iter().rev().find(|o| o.is_text_box() && nx >= o.rect[0] && nx <= o.rect[2] && ny >= o.rect[1] && ny <= o.rect[3]).cloned())
                    });
                    // objeto que não está atrás do texto ganha o clique (como no Word)
                    let front_hit = real_pointer.filter(|pt| rect.contains(*pt)).is_some_and(|pt| {
                        let (nx, ny) = norm(pt);
                        ps.objects.as_deref().is_some_and(|os| {
                            os.iter().any(|o| {
                                let w = if o.wrap.is_empty() { o.wrap_guess.as_str() } else { o.wrap.as_str() };
                                w != "atras" && nx >= o.rect[0] && nx <= o.rect[2] && ny >= o.rect[1] && ny <= o.rect[3]
                            })
                        })
                    });
                    obj_front = front_hit;
                    let text_under = (field_hover.is_some() || hovered.is_some_and(|h| h.editable)) && tbox_hit.is_none() && !front_hit;
                    obj_took = obj::page_ui(&ctx, &p, &painter, &pc, &resp, real_pointer, &mut e.obj, text_under, &e.tx);
                    if resp.double_clicked() {
                        if let Some(o) = &tbox_hit {
                            if let Some(b) = block_in_box(ps.blocks.as_deref(), o) {
                                clicked_block = Some((i, b));
                                obj_took = true;
                            }
                        }
                    }
                }
                // editor aberto nesta página
                if let Some(ed) = e.editor.as_mut().filter(|ed| ed.page == i) {
                    let box_rect = ed.applied.as_ref().map(|a| to_screen(a.bbox)).unwrap_or_else(|| to_screen(ed.block.rect));
                    painter.rect_stroke(box_rect.expand(4.0), CornerRadius::same(3), Stroke::new(1.5_f32, p.primary), StrokeKind::Outside);
                    let inside = |pt: egui::Pos2| box_rect.expand(6.0).contains(pt);
                    // seleção
                    let (a, b) = ed.sel();
                    if a < b {
                        if let Some(ap) = &ed.applied {
                            let hl = theme::mix(Color32::TRANSPARENT, p.primary, 0.3);
                            for k in a..b.min(ap.chars.len()) {
                                let r = to_screen(ap.chars[k].rect);
                                let lr = ap.lines.get(ap.chars[k].line).map(|l| to_screen(l.rect)).unwrap_or(r);
                                painter.rect_filled(Rect::from_x_y_ranges(r.x_range(), lr.y_range()), CornerRadius::ZERO, hl);
                            }
                        }
                    }
                    // cursor (pisca)
                    if ed.shown == ed.version || ed.applied.is_some() {
                        if let Some((cx, y0, y1)) = ed.caret_pos(ed.caret) {
                            let t = ctx.input(|i| i.time);
                            if (t * 1.9).fract() < 0.6 || ed.changed_at.elapsed() < Duration::from_millis(600) {
                                let x = rect.left() + cx * rect.width();
                                painter.line_segment([egui::pos2(x, rect.top() + y0 * rect.height()), egui::pos2(x, rect.top() + y1 * rect.height())], Stroke::new(1.6_f32, p.primary));
                            }
                            ctx.request_repaint_after(Duration::from_millis(250));
                        }
                    }
                    if let Some(err) = &ed.error {
                        let r = Rect::from_min_size(box_rect.left_bottom() + Vec2::new(0.0, 8.0), Vec2::new(box_rect.width().max(220.0), 22.0));
                        painter.rect_filled(r, CornerRadius::same(6), p.danger);
                        painter.text(r.left_center() + Vec2::new(8.0, 0.0), Align2::LEFT_CENTER, err, font(12.0), p.on_danger);
                    }
                    // mouse no editor
                    if let Some(pt) = pointer {
                        if inside(pt) {
                            ctx.set_cursor_icon(egui::CursorIcon::Text);
                        }
                        let (nx, ny) = norm(pt);
                        if resp.drag_started() {
                            let origin = ctx.input(|i| i.pointer.press_origin()).unwrap_or(pt);
                            if inside(origin) {
                                let (ox, oy) = norm(origin);
                                if let Some(k) = ed.hit(ox, oy) {
                                    ed.anchor = k;
                                    ed.caret = k;
                                    ed.goal_x = None;
                                    ed.typing = None;
                                }
                            }
                        } else if resp.dragged() && ctx.input(|i| i.pointer.press_origin()).is_some_and(inside) {
                            if let Some(k) = ed.hit(nx, ny) {
                                ed.caret = k;
                            }
                        }
                        if resp.clicked() {
                            if inside(pt) {
                                if let Some(k) = ed.hit(nx, ny) {
                                    if ctx.input(|i| i.modifiers.shift) {
                                        ed.caret = k;
                                    } else {
                                        ed.caret = k;
                                        ed.anchor = k;
                                    }
                                    ed.goal_x = None;
                                    ed.typing = None;
                                }
                            } else {
                                clicked_outside = true;
                            }
                        }
                        if resp.double_clicked() && inside(pt) {
                            if let Some(k) = ed.hit(nx, ny) {
                                ed.anchor = ed.word_left((k + 1).min(ed.chars.len()));
                                ed.caret = ed.word_right(ed.anchor);
                            }
                        }
                        if resp.triple_clicked() && inside(pt) {
                            ed.anchor = 0;
                            ed.caret = ed.chars.len();
                        }
                    }
                } else if e.editor.is_some() && resp.clicked() {
                    clicked_outside = true;
                }
                if e.editor.is_none() && resp.clicked() && !obj_took && tbox_hit.is_none() && !obj_front {
                    if let Some((f, fr)) = field_hover.clone() {
                        clicked_field = Some((i, f, fr));
                    } else if let (Some(h), Some(pt)) = (hovered, pointer) {
                        if h.editable {
                            let blk = h.clone();
                            let (nx, ny) = norm(pt);
                            clicked_block = Some((i, blk));
                            let _ = (nx, ny);
                        }
                    }
                }
            }
            // reserva o espaço rolável
            ui.allocate_rect(Rect::from_min_size(egui::pos2(x0, ui.cursor().top()), Vec2::new(content_w, (y - ui.cursor().top()).max(0.0))), Sense::hover());
        });
        // "Editar o texto" no painel da caixa selecionada
        if std::mem::take(&mut e.obj.open_text) {
            if let Some((pg, o)) = e.obj.sel.clone() {
                if let Some(b) = block_in_box(e.pages.get(pg).and_then(|ps| ps.blocks.as_deref()), &o) {
                    clicked_block = Some((pg, b));
                }
            }
        }
        if clicked_block.is_some() || clicked_field.is_some() {
            e.obj.deselect();
        }
        if let Some((page, f, rect)) = clicked_field {
            match f.kind.as_str() {
                // caixa de seleção: um clique marca ou desmarca
                "check" => {
                    let on = if f.on.is_empty() { "Yes".to_string() } else { f.on.clone() };
                    let v = if f.value == on { "Off".to_string() } else { on };
                    let _ = e.tx.send(Req::SetField { page, annot: f.annot, value: v });
                }
                "radio" => {
                    if !f.on.is_empty() && f.value != f.on {
                        let _ = e.tx.send(Req::SetField { page, annot: f.annot, value: f.on.clone() });
                    }
                }
                _ => {
                    e.field = Some(FieldEdit { page, value: f.value.clone(), field: f, rect });
                }
            }
        } else if let Some((page, blk)) = clicked_block {
            let pt = pointer;
            e.open_block(page, blk);
            if let (Some(ed), Some(_)) = (e.editor.as_mut(), pt) {
                // o cursor vai para o fim; a primeira prévia traz as posições
                ed.caret = ed.chars.len();
                ed.anchor = ed.caret;
            }
        } else if clicked_outside {
            // clicar fora aplica (como nos editores de texto)
            commit = true;
        }
        e.obj.tick(&ctx, &e.tx);
        // envia a prévia
        if let Some(ed) = e.editor.as_mut() {
            if ed.sent < ed.version && ed.changed_at.elapsed() >= PREVIEW_DELAY && !ed.committing {
                ed.sent = ed.version;
                e.seq = ed.version;
                let _ = e.tx.send(Req::Preview { seq: ed.version, page: ed.page, block: ed.block.id, spec: ed.spec(), px: preview_px.max(512) });
            } else if ed.sent < ed.version {
                ctx.request_repaint_after(PREVIEW_DELAY);
            }
        }
        if commit {
            self.edit_commit();
        }
    }
}

/// Teclas do editor; devolve (aplicar, cancelar).
fn editor_keys(ctx: &egui::Context, ed: &mut Editor) -> (bool, bool) {
    let events = ctx.input(|i| i.events.clone());
    let (mut commit, mut cancel) = (false, false);
    let mut consumed = false;
    for ev in events {
        match ev {
            Event::Text(t) => {
                if ed.committing {
                    continue;
                }
                ed.snapshot();
                ed.insert(&t);
                ed.goal_x = None;
                consumed = true;
            }
            Event::Paste(t) => {
                ed.snapshot();
                ed.insert(&t);
                consumed = true;
            }
            Event::Copy => {
                if ed.sel().0 < ed.sel().1 {
                    ctx.copy_text(ed.selected_text());
                }
            }
            Event::Cut => {
                if ed.sel().0 < ed.sel().1 {
                    ctx.copy_text(ed.selected_text());
                    ed.snapshot();
                    ed.delete(false, false);
                }
            }
            Event::Key { key, pressed: true, modifiers, .. } => {
                consumed = true;
                let shift = modifiers.shift;
                let word = modifiers.command || modifiers.alt;
                let n = ed.chars.len();
                let mut moved: Option<usize> = None;
                match key {
                    Key::Escape => cancel = true,
                    Key::Enter if modifiers.command => commit = true,
                    Key::Enter => {
                        ed.snapshot();
                        ed.insert("\n");
                    }
                    Key::Tab => {
                        ed.snapshot();
                        ed.insert("\t");
                    }
                    Key::Backspace => {
                        ed.snapshot();
                        ed.delete(false, word);
                    }
                    Key::Delete => {
                        ed.snapshot();
                        ed.delete(true, word);
                    }
                    Key::ArrowLeft => {
                        let (a, _) = ed.sel();
                        moved = Some(if word { ed.word_left(ed.caret) } else if !shift && ed.caret != ed.anchor { a } else { ed.caret.saturating_sub(1) });
                    }
                    Key::ArrowRight => {
                        let (_, b) = ed.sel();
                        moved = Some(if word { ed.word_right(ed.caret) } else if !shift && ed.caret != ed.anchor { b } else { (ed.caret + 1).min(n) });
                    }
                    Key::ArrowUp | Key::ArrowDown => {
                        if let Some(k) = ed.vertical(key == Key::ArrowDown) {
                            let g = ed.goal_x;
                            moved = Some(k);
                            ed.goal_x = g;
                        }
                    }
                    Key::Home => moved = Some(if modifiers.command { 0 } else { ed.line_bounds(ed.caret).0 }),
                    Key::End => moved = Some(if modifiers.command { n } else { ed.line_bounds(ed.caret).1 }),
                    Key::A if modifiers.command => {
                        ed.anchor = 0;
                        ed.caret = n;
                    }
                    Key::Z if modifiers.command && !shift => {
                        if let Some(s) = ed.undo.pop() {
                            let cur = Snapshot { chars: ed.chars.clone(), styles: ed.styles.clone(), caret: ed.caret, anchor: ed.anchor };
                            ed.redo.push(cur);
                            ed.restore(s);
                        }
                    }
                    Key::Y | Key::Z if modifiers.command => {
                        if let Some(s) = ed.redo.pop() {
                            let cur = Snapshot { chars: ed.chars.clone(), styles: ed.styles.clone(), caret: ed.caret, anchor: ed.anchor };
                            ed.undo.push(cur);
                            ed.restore(s);
                        }
                    }
                    Key::B if modifiers.command => {
                        let on = !ed.all_in_range(|s| s.bold);
                        ed.restyle(|s| s.bold = on);
                    }
                    Key::I if modifiers.command => {
                        let on = !ed.all_in_range(|s| s.italic);
                        ed.restyle(|s| s.italic = on);
                    }
                    Key::K if modifiers.command => ed.want_link = true,
                    Key::U if modifiers.command => {
                        let on = !ed.all_in_range(|s| s.underline);
                        ed.restyle(|s| s.underline = on);
                    }
                    _ => consumed = false,
                }
                if let Some(k) = moved {
                    if !matches!(key, Key::ArrowUp | Key::ArrowDown) {
                        ed.goal_x = None;
                    }
                    ed.caret = k.min(n);
                    if !shift {
                        ed.anchor = ed.caret;
                    }
                    ed.typing = None;
                    ed.changed_at = Instant::now();
                }
            }
            _ => {}
        }
    }
    if consumed {
        // o resto do app não deve ver estas teclas (atalhos da bandeja, rolagem)
        ctx.input_mut(|i| {
            i.events.retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_) | Event::Paste(_)));
        });
    }
    (commit, cancel)
}

// ------------------------------------------------------------------ controles do painel

fn editor_controls(ui: &mut egui::Ui, p: &theme::Palette, e: &mut EditPanel, action: &mut Option<&'static str>) {
    let families = &e.families;
    let filter = &mut e.family_filter;
    let Some(ed) = e.editor.as_mut() else { return };
    let cur = ed.current_style();
    section(ui, p, "Fonte");
    // família
    let mut fam = cur.family.clone();
    egui::ComboBox::from_id_salt("edit-family")
        .width(ui.available_width() - 8.0)
        .height(320.0)
        .selected_text(RichText::new(&fam).font(font(13.5)))
        .show_ui(ui, |ui| {
            ui.add(egui::TextEdit::singleline(filter).hint_text("Procurar fonte…").desired_width(f32::INFINITY));
            let f = filter.to_lowercase();
            if !families.iter().any(|x| *x == cur.family) {
                ui.selectable_value(&mut fam, cur.family.clone(), format!("{} (do PDF)", cur.family));
            }
            for x in families.iter().filter(|x| f.is_empty() || x.to_lowercase().contains(&f)).take(400) {
                ui.selectable_value(&mut fam, x.clone(), x);
            }
        });
    if fam != cur.family {
        ed.restyle(|s| s.family = fam.clone());
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        // tamanho
        let mut size = cur.size;
        ui.label(RichText::new(icons::TEXT_SIZE).font(font(18.0)).color(p.text_muted)).on_hover_text("Tamanho (pt)");
        if ui.add(egui::DragValue::new(&mut size).range(4.0..=160.0).speed(0.2).max_decimals(1).suffix(" pt")).changed() {
            ed.restyle(|s| s.size = size);
        }
        ui.add_space(6.0);
        // cor
        let c = cur.color;
        let mut rgb = [(c >> 16) as u8, (c >> 8) as u8, c as u8];
        if ui.color_edit_button_srgb(&mut rgb).on_hover_text("Cor do texto").changed() {
            let v = ((rgb[0] as u32) << 16) | ((rgb[1] as u32) << 8) | rgb[2] as u32;
            ed.restyle(|s| s.color = v);
        }
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let bold = ed.all_in_range(|s| s.bold);
        let italic = ed.all_in_range(|s| s.italic);
        let under = ed.all_in_range(|s| s.underline);
        if toggle_icon(ui, p, icons::BOLD, "Negrito (Ctrl+B)", bold).clicked() {
            ed.restyle(|s| s.bold = !bold);
        }
        if toggle_icon(ui, p, icons::ITALIC, "Itálico (Ctrl+I)", italic).clicked() {
            ed.restyle(|s| s.italic = !italic);
        }
        if toggle_icon(ui, p, icons::UNDERLINE, "Sublinhado (Ctrl+U)", under).clicked() {
            ed.restyle(|s| s.underline = !under);
        }
    });
    let (a, b) = ed.sel();
    ui.label(
        RichText::new(if a < b { "Aplica ao trecho selecionado." } else { "Sem seleção: aplica ao parágrafo inteiro." })
            .font(font(11.5))
            .color(p.text_muted),
    );
    ui.add_space(10.0);
    link_controls(ui, p, ed, &mut e.link_buf, &mut e.link_focus);
    ui.add_space(10.0);
    section(ui, p, "Parágrafo");
    let mut al = ed.align;
    if widgets::segmented_icons(
        ui,
        &mut al,
        &[
            (TAlign::Left, icons::ALIGN_LEFT, "À esquerda"),
            (TAlign::Center, icons::ALIGN_CENTER, "Centralizado"),
            (TAlign::Right, icons::ALIGN_RIGHT, "À direita"),
            (TAlign::Justify, icons::ALIGN_JUSTIFIED, "Justificado"),
        ],
    ) {
        ed.snapshot();
        ed.align = al;
        ed.touch();
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(icons::LINE_HEIGHT).font(font(18.0)).color(p.text_muted)).on_hover_text("Entrelinha");
        let mut lh = ed.line_height;
        if ui.add(egui::DragValue::new(&mut lh).range(0.8..=3.0).speed(0.01).max_decimals(2).suffix("×")).changed() {
            ed.line_height = lh;
            ed.touch();
        }
        ui.label(RichText::new("entrelinha").font(font(12.0)).color(p.text_muted));
    });
    if let Some(a) = &ed.applied {
        if !a.warnings.is_empty() {
            ui.add_space(8.0);
            for w in a.warnings.iter().take(4) {
                note(ui, p, icons::INFO, p.text_muted, w);
            }
        }
    }
    if let Some(err) = &ed.error {
        ui.add_space(8.0);
        note(ui, p, icons::WARNING, p.danger, err);
    }
    ui.add_space(14.0);
    ui.horizontal_wrapped(|ui| {
        let can = ed.error.is_none() && !ed.committing;
        if widgets::button_sized(ui, BtnKind::Filled, Some(icons::CHECK), if ed.committing { "Aplicando…" } else { "Aplicar" }, 36.0, can).on_hover_text("Ctrl+Enter").clicked() {
            *action = Some("apply");
        }
        if widgets::button_sized(ui, BtnKind::Text, None, "Cancelar", 36.0, !ed.committing).on_hover_text("Esc").clicked() {
            *action = Some("cancel");
        }
    });
}

fn field_controls(ui: &mut egui::Ui, p: &theme::Palette, e: &mut EditPanel, action: &mut Option<&'static str>) {
    let Some(fe) = e.field.as_mut() else { return };
    section(ui, p, "Campo do formulário");
    if !fe.field.name.is_empty() {
        ui.label(RichText::new(&fe.field.name).font(font(12.5)).color(p.text_muted));
        ui.add_space(4.0);
    }
    let w = ui.available_width() - 8.0;
    if fe.field.kind == "choice" && !fe.field.options.is_empty() {
        egui::ComboBox::from_id_salt("edit-field-choice").width(w).selected_text(RichText::new(&fe.value).font(font(13.5))).show_ui(ui, |ui| {
            for o in &fe.field.options {
                ui.selectable_value(&mut fe.value, o.clone(), o);
            }
        });
    } else {
        let r = widgets::text_field(ui, &mut fe.value, "Valor", w);
        if !r.has_focus() && !r.lost_focus() && fe.value == fe.field.value {
            r.request_focus();
        }
        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            *action = Some("field_apply");
        }
    }
    ui.add_space(4.0);
    ui.label(RichText::new("O valor é gravado no campo e a aparência é refeita com a mesma borda e fundo.").font(font(11.5)).color(p.text_muted));
    ui.add_space(12.0);
    ui.horizontal_wrapped(|ui| {
        if widgets::button_sized(ui, BtnKind::Filled, Some(icons::CHECK), "Preencher", 36.0, fe.value != fe.field.value).on_hover_text("Enter").clicked() {
            *action = Some("field_apply");
        }
        if widgets::button_sized(ui, BtnKind::Text, None, "Cancelar", 36.0, true).on_hover_text("Esc").clicked() {
            *action = Some("field_cancel");
        }
    });
}

/// Converte o que foi digitado no campo do link para o formato do motor.
fn link_spec(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(n) = t.strip_prefix('#').and_then(|n| n.trim().parse::<usize>().ok()) {
        return (n >= 1).then(|| format!("P:{}", n - 1));
    }
    let has_scheme = t.contains("://") || t.starts_with("mailto:") || t.starts_with("tel:");
    if has_scheme {
        Some(format!("U:{t}"))
    } else if t.contains('@') && !t.contains(' ') {
        Some(format!("U:mailto:{t}"))
    } else if t.contains('.') && !t.contains(' ') {
        Some(format!("U:https://{t}"))
    } else {
        None
    }
}

fn link_controls(ui: &mut egui::Ui, p: &theme::Palette, ed: &mut Editor, link_buf: &mut String, link_focus: &mut bool) {
    section(ui, p, "Link");
    let cur = ed.current_style().link;
    let w = ui.available_width() - 8.0;
    let r = widgets::text_field(ui, link_buf, "https://… ou #3 (página 3)", w);
    if std::mem::take(&mut ed.want_link) || std::mem::take(link_focus) {
        r.request_focus();
    }
    let spec = link_spec(link_buf);
    // o Enter fica aqui (não chega ao editor do parágrafo)
    let apply = r.lost_focus() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
    ui.add_space(4.0);
    let (a, b) = ed.sel();
    let mut set: Option<Option<String>> = None;
    ui.horizontal_wrapped(|ui| {
        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::LINK), if cur.is_some() { "Trocar link" } else { "Criar link" }, 34.0, spec.is_some()).on_hover_text("Ctrl+K").clicked()
            || (apply && spec.is_some())
        {
            set = Some(spec.clone());
        }
        if widgets::button_sized(ui, BtnKind::Text, Some(icons::UNLINK), "Remover", 34.0, cur.is_some()).clicked() {
            set = Some(None);
        }
    });
    if let Some(v) = set {
        // link novo: mesma aparência dos outros links do parágrafo (ou azul sublinhado)
        let look = if cur.is_none() && v.is_some() {
            Some(ed.table.iter().find(|t| t.link.is_some()).map(|t| (t.color, t.underline)).unwrap_or((0x0563C1, true)))
        } else {
            None
        };
        ed.restyle(|s| {
            s.link = v.clone();
            if let Some((c, u)) = look {
                s.color = c;
                s.underline = u;
            }
        });
    }
    let msg = if !link_buf.trim().is_empty() && spec.is_none() {
        "Endereço inválido: use https://…, um e-mail ou #N para ir à página N."
    } else if a < b {
        "Aplica ao trecho selecionado."
    } else {
        "Sem seleção: aplica ao parágrafo inteiro. Selecione um trecho para criar o link só nele."
    };
    ui.label(RichText::new(msg).font(font(11.5)).color(p.text_muted));
}

fn idle_controls(ui: &mut egui::Ui, p: &theme::Palette, e: &mut EditPanel, action: &mut Option<&'static str>) {
    let none_editable = e.pages.iter().all(|ps| ps.blocks.as_ref().is_some_and(|b| b.iter().all(|x| !x.editable)));
    if none_editable && e.pages.iter().all(|ps| ps.blocks.is_some()) {
        note(ui, p, icons::INFO, p.text_muted, "Nenhum texto editável nas páginas carregadas. Páginas digitalizadas precisam de OCR (salve com OCR e abra o arquivo de novo).");
        ui.add_space(6.0);
    }
    if e.forms() {
        note(ui, p, icons::FORMS, p.text_muted, "Parte do texto está em formulários internos do PDF (XObject). Ele é editável, mas o parágrafo não empurra o texto de fora do formulário.");
        ui.add_space(6.0);
    }
    ui.horizontal(|ui| {
        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::ARROW_U_UP_LEFT), "Desfazer", 34.0, e.undo > 0).on_hover_text("Ctrl+Z").clicked() {
            *action = Some("undo");
        }
        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::ARROW_U_UP_RIGHT), "Refazer", 34.0, e.redo > 0).on_hover_text("Ctrl+Y").clicked() {
            *action = Some("redo");
        }
    });
    ui.label(RichText::new(format!("{} edição(ões) nesta sessão", e.undo)).font(font(11.5)).color(p.text_muted));
    ui.add_space(12.0);
    flow_controls(ui, p, e);
    obj::insert_controls(ui, p, e, action);
    ui.add_space(12.0);
    section(ui, p, "Localizar e substituir");
    let w = ui.available_width() - 8.0;
    let r = widgets::text_field(ui, &mut e.find, "Localizar", w);
    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
        *action = Some("find");
    }
    ui.add_space(4.0);
    widgets::text_field(ui, &mut e.replace, "Substituir por", w);
    ui.add_space(2.0);
    widgets::checkbox(ui, &mut e.case, "Diferenciar maiúsculas", None);
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::SEARCH), "Próxima", 34.0, !e.find.is_empty()).on_hover_text("Abre a próxima ocorrência no editor").clicked() {
            *action = Some("find");
        }
        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::REPLACE), "Substituir tudo", 34.0, !e.find.is_empty()).clicked() {
            *action = Some("replace_all");
        }
    });
    ui.add_space(14.0);
    section(ui, p, "Salvar");
    if let Some(f) = e.saving {
        ui.label(RichText::new("Salvando e conferindo o resultado…").font(font(12.5)).color(p.text_muted));
        widgets::linear_progress(ui, Some(f));
    } else {
        ui.label(
            RichText::new("Ao salvar, o FiPDF reabre o arquivo e confere o texto editado e as páginas, pixel a pixel, fora das áreas alteradas.")
                .font(font(11.5))
                .color(p.text_muted),
        );
        ui.add_space(6.0);
        if widgets::button_sized(ui, BtnKind::Filled, Some(icons::FLOPPY_DISK), "Salvar PDF editado…", 38.0, e.undo > 0 || e.unsaved).clicked() {
            *action = Some("save");
        }
        if let Some((out, rep)) = &e.saved {
            ui.add_space(6.0);
            let name = out.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            note(ui, p, icons::CHECK_CIRCLE, p.success, &format!("Salvo e conferido: {name} · {} texto(s) verificado(s)", rep.texts_checked));
        }
    }
}

/// Fluxo entre páginas (como no Word): o texto que não cabe passa para a página seguinte.
fn flow_controls(ui: &mut egui::Ui, p: &theme::Palette, e: &mut EditPanel) {
    section(ui, p, "Páginas");
    if e.flow_avail {
        let before = e.flow_on;
        widgets::checkbox(
            ui,
            &mut e.flow_on,
            "Passar texto para a página seguinte",
            Some("O que não couber no fim da página desce para o topo da seguinte; se precisar, uma página nova é criada com o mesmo cabeçalho e rodapé."),
        );
        if e.flow_on != before {
            e.send(Req::SetFlow(e.flow_on));
        }
    } else {
        note(ui, p, icons::INFO, p.text_muted, "Este documento não tem corpo de texto corrido de uma coluna: o texto que crescer fica na mesma página.");
    }
    ui.add_space(12.0);
}

/// Dica imediata junto ao ponteiro (links e campos da página).
pub(crate) fn hover_tip(ctx: &egui::Context, p: &theme::Palette, pt: egui::Pos2, text: &str) {
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("edit-hover-tip")));
    let galley = painter.layout_no_wrap(text.to_string(), font(12.5), p.text);
    let mut r = Rect::from_min_size(pt + Vec2::new(14.0, 18.0), galley.size() + Vec2::new(16.0, 10.0));
    let screen = ctx.screen_rect();
    if r.right() > screen.right() - 4.0 {
        r = r.translate(Vec2::new(screen.right() - 4.0 - r.right(), 0.0));
    }
    painter.rect_filled(r.translate(Vec2::new(0.0, 2.0)), CornerRadius::same(8), Color32::from_black_alpha(60));
    painter.rect_filled(r, CornerRadius::same(8), p.surface_high);
    painter.galley(r.min + Vec2::new(8.0, 5.0), galley, p.text);
}

pub(crate) fn section(ui: &mut egui::Ui, p: &theme::Palette, title: &str) {
    ui.label(RichText::new(title).font(font_semibold(13.0)).color(p.text));
    ui.add_space(4.0);
}

pub(crate) fn note(ui: &mut egui::Ui, p: &theme::Palette, icon: &str, color: Color32, text: &str) {
    egui::Frame::new().fill(p.surface_high).corner_radius(CornerRadius::same(12)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            ui.label(RichText::new(icon).font(font(17.0)).color(color));
            ui.add(egui::Label::new(RichText::new(text).font(font(12.0)).color(p.text)).wrap());
        });
    });
}

fn toggle_icon(ui: &mut egui::Ui, p: &theme::Palette, icon: &str, tip: &str, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::click());
    let hover = resp.hovered();
    let bg = if on { p.secondary_container } else if hover { theme::state_layer(p.text, 0.08) } else { Color32::TRANSPARENT };
    ui.painter().rect_filled(r, CornerRadius::same(10), bg);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, font(19.0), if on { p.on_secondary_container } else { p.text });
    resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(crate) fn dashed_rect(painter: &egui::Painter, r: Rect, stroke: Stroke) {
    let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    for w in pts.windows(2) {
        painter.add(egui::Shape::dashed_line(&[w[0], w[1]], stroke, 4.0, 3.0));
    }
}

fn reason_text(r: &str) -> String {
    match r {
        "girado" => "Texto girado: não é editável nesta versão.".into(),
        "vertical" => "Texto vertical: não é editável nesta versão.".into(),
        "sem-unicode" => "A fonte deste texto não informa os caracteres (sem ToUnicode).".into(),
        "invisivel" => "Texto invisível (camada de OCR).".into(),
        "contorno" => "Texto com efeito de contorno: não é editável nesta versão.".into(),
        "fonte" => "Fonte Type 3 ou não suportada.".into(),
        "tamanho" => "Tamanho de fonte incomum (texto distorcido).".into(),
        "objeto" => "Texto dentro de um desenho editado: ele acompanha o desenho (mova, gire ou exclua o desenho inteiro).".into(),
        "" => "Não editável.".into(),
        x => format!("Não editável ({x})."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_matches() {
        assert_eq!(matches("Ação e ação", "ação", false), vec![0, 7]);
        assert_eq!(matches("Ação e ação", "ação", true), vec![7]);
        assert_eq!(matches("aaa", "aa", true), vec![0]);
    }

    #[test]
    fn editor_insert_delete_style() {
        let blk = Block {
            id: 0,
            rect: [0.0; 4],
            editable: true,
            reason: String::new(),
            align: TAlign::Left,
            line_height: 1.2,
            indent: 0.0,
            ours: false,
            runs: vec![Run { family: "Carlito".into(), bold: false, italic: false, underline: false, size: 11.0, color: 0, src_font: Some("F1".into()), link: None, text: "Olá mundo".into(), base_font: String::new() }],
            cell: None,
            layout: Default::default(),
        };
        let mut ed = Editor::new(0, blk);
        assert!(!ed.changed());
        ed.caret = 3;
        ed.anchor = 3;
        ed.insert(",");
        assert_eq!(ed.spec().text(), "Olá, mundo");
        ed.anchor = 5;
        ed.caret = 10;
        ed.restyle(|s| s.bold = true);
        let sp = ed.spec();
        assert_eq!(sp.runs.len(), 2);
        assert!(sp.runs[1].bold && sp.runs[1].src_font.is_none() && sp.runs[1].text == "mundo");
        assert_eq!(sp.runs[0].src_font.as_deref(), Some("F1"));
        ed.caret = 10;
        ed.anchor = 10;
        ed.delete(false, true);
        assert_eq!(ed.spec().text(), "Olá, ");
        assert!(ed.changed());
    }
}

/// Parágrafo editável dentro de uma caixa de texto (o centro dele cai na caixa).
fn block_in_box(blocks: Option<&[Block]>, o: &PdfObject) -> Option<Block> {
    blocks?
        .iter()
        .find(|b| {
            let (cx, cy) = ((b.rect[0] + b.rect[2]) / 2.0, (b.rect[1] + b.rect[3]) / 2.0);
            b.editable && cx >= o.rect[0] && cx <= o.rect[2] && cy >= o.rect[1] && cy <= o.rect[3]
        })
        .cloned()
}
