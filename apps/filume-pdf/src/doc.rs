//! Modelo do documento em edição: lista de páginas, seleção, desfazer/refazer
//! e operações de organização (girar, mover, reordenar, excluir).

use filume_core::{Image, PdfDoc};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// De onde vem o conteúdo da página.
#[derive(Clone)]
pub enum Source {
    /// Página de um PDF (copiada sem perdas ao salvar).
    Pdf { doc: Arc<PdfDoc>, index: usize },
    /// Imagem rasterizada (importada, digitalizada ou editada).
    Image { img: Arc<Image>, dpi: f64 },
}

impl Source {
    /// Tamanho de exibição aproximado (largura, altura) em pontos, sem rotação.
    pub fn size_pt(&self) -> (f64, f64) {
        match self {
            Source::Pdf { doc, index } => doc.page_size(*index).unwrap_or((612.0, 792.0)),
            Source::Image { img, dpi } => (img.width() as f64 / dpi * 72.0, img.height() as f64 / dpi * 72.0),
        }
    }

    /// Rasteriza a fonte (para edição de imagem ou exportação).
    pub fn rasterize(&self, dpi: f64) -> filume_core::Result<(Image, f64)> {
        match self {
            Source::Pdf { doc, index } => Ok((doc.render_dpi(*index, dpi)?, dpi)),
            Source::Image { img, dpi } => Ok(((**img).clone(), *dpi)),
        }
    }
}

#[derive(Clone)]
pub struct Page {
    /// Identidade estável da página (sobrevive a mover/editar).
    pub uid: u64,
    /// Muda a cada edição de conteúdo (chave do cache de miniaturas).
    pub content: u64,
    pub source: Source,
    pub original: Source,
    /// Rotação em quartos de volta no sentido horário (0..=3).
    pub rotation: u8,
    /// Origem legível, ex.: "contrato.pdf · pág. 3".
    pub label: Arc<str>,
}

impl Page {
    pub fn new(source: Source, label: String) -> Page {
        Page { uid: next_id(), content: next_id(), original: source.clone(), source, rotation: 0, label: label.into() }
    }

    pub fn with_source(&self, source: Source) -> Page {
        Page { content: next_id(), source, ..self.clone() }
    }

    pub fn is_edited(&self) -> bool {
        let unchanged = match (&self.source, &self.original) {
            (Source::Pdf { doc: a, index: i }, Source::Pdf { doc: b, index: j }) => Arc::ptr_eq(a, b) && i == j,
            (Source::Image { img: a, .. }, Source::Image { img: b, .. }) => Arc::ptr_eq(a, b),
            _ => false,
        };
        !unchanged
    }

    /// Proporção largura/altura exibida (considera a rotação).
    pub fn aspect(&self) -> f32 {
        let (w, h) = self.source.size_pt();
        let (w, h) = if self.rotation % 2 == 1 { (h, w) } else { (w, h) };
        (w / h.max(1.0)) as f32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reorder {
    Interleave,
    Deinterleave,
    AltInterleave,
    AltDeinterleave,
    Reverse,
}

const UNDO_LIMIT: usize = 60;

#[derive(Default)]
pub struct Workspace {
    pub pages: Vec<Page>,
    pub selected: HashSet<u64>,
    pub anchor: Option<usize>,
    undo: Vec<Vec<Page>>,
    redo: Vec<Vec<Page>>,
    pub dirty: bool,
}

impl Workspace {
    pub fn len(&self) -> usize {
        self.pages.len()
    }
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// Salva o estado atual na pilha de desfazer (antes de qualquer mudança).
    pub fn snapshot(&mut self) {
        self.undo.push(self.pages.clone());
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.dirty = true;
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn undo(&mut self) -> bool {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.pages, prev));
            self.prune_selection();
            self.dirty = true;
            true
        } else {
            false
        }
    }
    pub fn redo(&mut self) -> bool {
        if let Some(next) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.pages, next));
            self.prune_selection();
            self.dirty = true;
            true
        } else {
            false
        }
    }
    fn prune_selection(&mut self) {
        let alive: HashSet<u64> = self.pages.iter().map(|p| p.uid).collect();
        self.selected.retain(|u| alive.contains(u));
    }

    // ----------------------------------------------------------- seleção

    pub fn is_selected(&self, uid: u64) -> bool {
        self.selected.contains(&uid)
    }
    pub fn selected_indices(&self) -> Vec<usize> {
        self.pages.iter().enumerate().filter(|(_, p)| self.selected.contains(&p.uid)).map(|(i, _)| i).collect()
    }
    /// Índices afetados por uma ação: a seleção ou, se vazia, todas as páginas.
    pub fn targets(&self) -> Vec<usize> {
        let s = self.selected_indices();
        if s.is_empty() {
            (0..self.pages.len()).collect()
        } else {
            s
        }
    }
    pub fn select_only(&mut self, i: usize) {
        self.selected.clear();
        if let Some(p) = self.pages.get(i) {
            self.selected.insert(p.uid);
        }
        self.anchor = Some(i);
    }
    pub fn toggle(&mut self, i: usize) {
        if let Some(p) = self.pages.get(i) {
            if !self.selected.remove(&p.uid) {
                self.selected.insert(p.uid);
            }
        }
        self.anchor = Some(i);
    }
    pub fn select_range(&mut self, i: usize, additive: bool) {
        let a = self.anchor.unwrap_or(i).min(self.pages.len().saturating_sub(1));
        if !additive {
            self.selected.clear();
        }
        let (lo, hi) = if a <= i { (a, i) } else { (i, a) };
        for p in &self.pages[lo..=hi.min(self.pages.len() - 1)] {
            self.selected.insert(p.uid);
        }
    }
    pub fn select_all(&mut self) {
        self.selected = self.pages.iter().map(|p| p.uid).collect();
    }
    pub fn select_none(&mut self) {
        self.selected.clear();
    }

    // ----------------------------------------------------------- edição

    pub fn append(&mut self, pages: Vec<Page>) {
        if pages.is_empty() {
            return;
        }
        self.snapshot();
        self.pages.extend(pages);
        self.anchor = None;
    }

    pub fn rotate(&mut self, quarter_turns: i32) {
        if self.pages.is_empty() {
            return;
        }
        self.snapshot();
        for i in self.targets() {
            let p = &mut self.pages[i];
            p.rotation = ((p.rotation as i32 + quarter_turns).rem_euclid(4)) as u8;
        }
    }

    pub fn delete_selected(&mut self) -> usize {
        let n = self.selected.len();
        if n == 0 {
            return 0;
        }
        self.snapshot();
        let sel = std::mem::take(&mut self.selected);
        self.pages.retain(|p| !sel.contains(&p.uid));
        self.anchor = None;
        n
    }

    pub fn clear(&mut self) {
        if self.pages.is_empty() {
            return;
        }
        self.snapshot();
        self.pages.clear();
        self.selected.clear();
        self.anchor = None;
        self.dirty = false;
    }

    /// Move a seleção uma posição para cima (-1) ou para baixo (+1).
    pub fn shift(&mut self, dir: i32) {
        let sel = self.selected_indices();
        if sel.is_empty() {
            return;
        }
        if (dir < 0 && sel[0] == 0) || (dir > 0 && *sel.last().unwrap() + 1 >= self.pages.len()) {
            return;
        }
        self.snapshot();
        if dir < 0 {
            for &i in &sel {
                self.pages.swap(i, i - 1);
            }
        } else {
            for &i in sel.iter().rev() {
                self.pages.swap(i, i + 1);
            }
        }
    }

    /// Move as páginas indicadas para antes da posição `insert_at` (arrastar e soltar).
    pub fn move_to(&mut self, moving: &[usize], insert_at: usize) {
        if moving.is_empty() {
            return;
        }
        let set: HashSet<usize> = moving.iter().copied().collect();
        let before = moving.iter().filter(|&&i| i < insert_at).count();
        let target = insert_at - before;
        let moved: Vec<Page> = moving.iter().map(|&i| self.pages[i].clone()).collect();
        let rest: Vec<Page> =
            self.pages.iter().enumerate().filter(|(i, _)| !set.contains(i)).map(|(_, p)| p.clone()).collect();
        // Sem mudança real?
        let unchanged = moving.windows(2).all(|w| w[1] == w[0] + 1) && (moving[0] == target);
        if unchanged {
            return;
        }
        self.snapshot();
        let mut out = rest;
        let at = target.min(out.len());
        out.splice(at..at, moved);
        self.pages = out;
    }

    pub fn reorder(&mut self, kind: Reorder) {
        let idx = self.targets();
        if idx.len() < 2 {
            return;
        }
        self.snapshot();
        let pages: Vec<Page> = idx.iter().map(|&i| self.pages[i].clone()).collect();
        let n = pages.len();
        let half = n.div_ceil(2);
        let order: Vec<usize> = match kind {
            Reorder::Reverse => (0..n).rev().collect(),
            // [A1..Ak, B1..Bm] -> A1 B1 A2 B2 ...
            Reorder::Interleave => {
                let mut v = Vec::with_capacity(n);
                for i in 0..half {
                    v.push(i);
                    if half + i < n {
                        v.push(half + i);
                    }
                }
                v
            }
            // A1 B1 A2 B2 ... -> A1 A2 ... B1 B2 ...
            Reorder::Deinterleave => (0..n).step_by(2).chain((1..n).step_by(2)).collect(),
            // [A1..Ak, Bm..B1] (verso digitalizado de trás para frente) -> A1 B1 A2 B2 ...
            Reorder::AltInterleave => {
                let mut v = Vec::with_capacity(n);
                for i in 0..half {
                    v.push(i);
                    if half + i < n {
                        v.push(n - 1 - i);
                    }
                }
                v
            }
            Reorder::AltDeinterleave => {
                let firsts: Vec<usize> = (0..n).step_by(2).collect();
                let seconds: Vec<usize> = (1..n).step_by(2).rev().collect();
                firsts.into_iter().chain(seconds).collect()
            }
        };
        for (slot, &src) in idx.iter().zip(order.iter()) {
            self.pages[*slot] = pages[src].clone();
        }
    }

    /// Substitui a fonte de páginas editadas (resultado de uma operação de imagem).
    pub fn replace_sources(&mut self, edits: Vec<(u64, Source)>) {
        if edits.is_empty() {
            return;
        }
        self.snapshot();
        for (uid, src) in edits {
            if let Some(p) = self.pages.iter_mut().find(|p| p.uid == uid) {
                *p = p.with_source(src);
            }
        }
    }

    /// Todas as páginas passam a vir de `doc` (mesma ordem de `uids`), já na
    /// orientação em que eram exibidas.
    pub fn apply_document(&mut self, uids: &[u64], doc: Arc<PdfDoc>) {
        self.snapshot();
        for (i, uid) in uids.iter().enumerate() {
            if let Some(p) = self.pages.iter_mut().find(|p| p.uid == *uid) {
                *p = Page { rotation: 0, ..p.with_source(Source::Pdf { doc: doc.clone(), index: i }) };
            }
        }
    }

    pub fn restore_originals(&mut self) -> usize {
        let t = self.targets();
        let edited: Vec<usize> = t.into_iter().filter(|&i| self.pages[i].is_edited()).collect();
        if edited.is_empty() {
            return 0;
        }
        self.snapshot();
        for &i in &edited {
            let orig = self.pages[i].original.clone();
            self.pages[i] = self.pages[i].with_source(orig);
        }
        edited.len()
    }

    pub fn index_of(&self, uid: u64) -> Option<usize> {
        self.pages.iter().position(|p| p.uid == uid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(n: usize) -> Workspace {
        let img = Arc::new(Image::from_rgba(1, 1, &[0, 0, 0, 255]).unwrap());
        let mut w = Workspace::default();
        w.pages = (0..n).map(|i| Page::new(Source::Image { img: img.clone(), dpi: 72.0 }, format!("{i}"))).collect();
        w
    }
    fn labels(w: &Workspace) -> String {
        w.pages.iter().map(|p| p.label.to_string()).collect::<Vec<_>>().join("")
    }

    #[test]
    fn reorders() {
        let mut w = ws(6);
        w.reorder(Reorder::Interleave);
        assert_eq!(labels(&w), "031425");
        w.reorder(Reorder::Deinterleave);
        assert_eq!(labels(&w), "012345");
        w.reorder(Reorder::AltInterleave);
        assert_eq!(labels(&w), "051423");
        w.reorder(Reorder::AltDeinterleave);
        assert_eq!(labels(&w), "012345");
        w.reorder(Reorder::Reverse);
        assert_eq!(labels(&w), "543210");
        assert!(w.undo());
        assert_eq!(labels(&w), "012345");
    }

    #[test]
    fn moves_and_deletes() {
        let mut w = ws(5);
        w.move_to(&[0, 1], 4);
        assert_eq!(labels(&w), "23014");
        w.select_only(4);
        w.shift(-1);
        assert_eq!(labels(&w), "23041");
        assert_eq!(w.delete_selected(), 1);
        assert_eq!(labels(&w), "2301");
        w.select_only(0);
        w.select_range(2, false);
        assert_eq!(w.selected_indices(), vec![0, 1, 2]);
    }
}
