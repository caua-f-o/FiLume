//! Imagens, desenhos e formas no editor do FiPDF: seleção com alças, mover,
//! redimensionar e girar arrastando (com prévia ao vivo), painel de
//! propriedades estilo Word, inserir, copiar/colar e atalhos de teclado.
//!
//! As coordenadas de moldura são as do núcleo: pontos da página como ela é
//! exibida (origem no canto superior esquerdo, y para baixo), giro em graus no
//! sentido horário.

use super::*;
use egui::{Pos2, Shape, TextureId};

const HANDLE: f32 = 5.0;
const ROT_GAP: f32 = 26.0;
/// Espera depois da última mudança no painel antes de gravar (cores, controles deslizantes).
const PANEL_DELAY: Duration = Duration::from_millis(380);
pub(super) const PT_CM: f32 = 2.54 / 72.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Frame {
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
    pub rot: f32,
    pub flip: bool,
}

impl Frame {
    pub fn of(o: &PdfObject) -> Frame {
        Frame { cx: o.cx, cy: o.cy, w: o.w, h: o.h, rot: o.rot, flip: o.flip }
    }
    fn axes(&self) -> (Vec2, Vec2) {
        let r = self.rot.to_radians();
        let (s, c) = r.sin_cos();
        // x local (largura) e y local (altura, para baixo)
        (Vec2::new(c, s), Vec2::new(-s, c))
    }
    /// Ponto local (x para a direita, y para baixo, a partir do centro) em pontos da página.
    fn local(&self, lx: f32, ly: f32) -> Vec2 {
        let (ax, ay) = self.axes();
        Vec2::new(self.cx, self.cy) + ax * lx + ay * ly
    }
    /// Canto do quadrado unitário do objeto (mesma ordem do núcleo: u para a direita, v para cima).
    fn unit(&self, u: f32, v: f32) -> Vec2 {
        let sx = if self.flip { -1.0 } else { 1.0 };
        self.local(sx * (u - 0.5) * self.w, -(v - 0.5) * self.h)
    }
    fn to_local(&self, p: Vec2) -> Vec2 {
        let (ax, ay) = self.axes();
        let d = p - Vec2::new(self.cx, self.cy);
        Vec2::new(d.dot(ax), d.dot(ay))
    }
    fn tuple(&self) -> (f32, f32, f32, f32, f32, bool) {
        (self.cx, self.cy, self.w, self.h, self.rot, self.flip)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum DragKind {
    Move,
    Resize(i8, i8),
    Rotate,
}

pub(super) struct Drag {
    kind: DragKind,
    start: Vec2, // ponto da página onde começou
    f0: Frame,
    pub cur: Frame,
    page: usize,
}

pub(super) struct ObjState {
    /// Objeto selecionado (página, objeto).
    pub sel: Option<(usize, PdfObject)>,
    pub drag: Option<Drag>,
    /// Selecionar este objeto quando a lista da página chegar.
    pending_sel: Option<(usize, Option<usize>)>,
    /// Caixa de texto inserida: abrir este parágrafo no editor.
    pub pending_text: Option<(usize, usize)>,
    /// Pedido de abrir o texto da caixa selecionada no editor (botão ou duplo clique).
    pub open_text: bool,
    /// Aguardando a resposta do núcleo (não aceita outra edição enquanto isso).
    inflight: Option<usize>,
    /// Área de transferência: página e objeto (encontrado de novo pela caixa ao colar).
    clip: Option<(usize, PdfObject)>,
    /// Mudança do painel esperando para ser gravada.
    pending: Option<(Instant, ObjEdit)>,
    /// Moldura editada no painel (mostrada como prévia até gravar).
    pub panel_frame: Option<Frame>,
    /// Prévia que continua na tela até a página nova chegar: (página, moldura, cantos de origem, versão).
    ghost: Option<(usize, Frame, [[f32; 2]; 4], u64)>,
    pub keep_aspect: bool,
    // valores do painel (sem gravar a cada movimento)
    pub levels: (f32, f32),
    pub alpha: f32,
    pub crop: [f32; 4],
    pub border: (f32, [u8; 3]),
    pub fill: [u8; 3],
    pub stroke: [u8; 3],
    pub lw: f32,
    pub msgs: Vec<String>,
}

fn rgb(c: Option<u32>, def: u32) -> [u8; 3] {
    let c = c.unwrap_or(def);
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}
fn hex(c: [u8; 3]) -> u32 {
    (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32
}

fn merge(a: &mut ObjEdit, b: ObjEdit) {
    macro_rules! take {
        ($($f:ident),*) => { $( if b.$f.is_some() { a.$f = b.$f; } )* };
    }
    take!(frame, crop, alpha, mode, levels, border, fill, stroke, line_width, dashed, z, replace_image);
    a.delete |= b.delete;
    a.reset |= b.reset;
}

impl ObjState {
    pub fn new() -> ObjState {
        ObjState {
            sel: None,
            drag: None,
            pending_sel: None,
            pending_text: None,
            open_text: false,
            inflight: None,
            clip: None,
            pending: None,
            panel_frame: None,
            ghost: None,
            keep_aspect: true,
            levels: (0.0, 0.0),
            alpha: 1.0,
            crop: [0.0, 0.0, 1.0, 1.0],
            border: (0.0, [0, 0, 0]),
            fill: [0, 0, 0],
            stroke: [0, 0, 0],
            lw: 1.0,
            msgs: Vec::new(),
        }
    }

    pub fn busy(&self) -> bool {
        self.inflight.is_some()
    }

    fn select(&mut self, page: usize, o: PdfObject) {
        let same = self.sel.as_ref().is_some_and(|(p, s)| *p == page && s.id == o.id);
        self.levels = (o.brightness, o.contrast);
        self.alpha = o.alpha;
        self.crop = o.crop;
        self.border = (o.border, rgb(o.border_color, 0x1F4E79));
        self.fill = rgb(o.fill, 0x4472C4);
        self.stroke = rgb(o.stroke, 0x2F5597);
        self.lw = if o.line_width > 0.0 { o.line_width } else { 1.0 };
        if !same {
            self.keep_aspect = o.is_image();
        }
        self.panel_frame = None;
        self.sel = Some((page, o));
    }

    pub fn deselect(&mut self) {
        self.flush_drop();
        self.sel = None;
        self.drag = None;
        self.panel_frame = None;
    }

    fn flush_drop(&mut self) {
        self.pending = None;
    }

    /// Lista de objetos nova para a página.
    pub fn objects_arrived(&mut self, page: usize, objs: &[PdfObject]) {
        if let Some((pp, id)) = self.pending_sel {
            if pp == page {
                self.pending_sel = None;
                match id.and_then(|id| objs.get(id)) {
                    Some(o) => self.select(page, o.clone()),
                    None => self.sel = None,
                }
            }
        } else if let Some((sp, so)) = &self.sel {
            // a lista mudou por outro motivo: acha o mesmo objeto pela caixa
            if *sp == page {
                let near = |o: &PdfObject| (0..4).all(|k| (o.rect[k] - so.rect[k]).abs() < 0.003) && o.kind == so.kind;
                match objs.iter().find(|o| near(o)).cloned() {
                    Some(o) => self.select(page, o),
                    None => self.sel = None,
                }
            }
        }
        if self.inflight == Some(page) {
            self.inflight = None;
        }
    }

    pub fn done(&mut self, page: usize, id: Option<usize>, text: bool) {
        self.drag = None;
        self.panel_frame = None;
        if text {
            self.pending_text = id.map(|b| (page, b));
            self.sel = None;
            self.pending_sel = None;
        } else {
            self.pending_sel = Some((page, id));
        }
    }

    pub fn failed(&mut self) {
        self.inflight = None;
        self.drag = None;
        self.ghost = None;
        self.panel_frame = None;
    }

    /// Desfazer/refazer ou edição de texto: a seleção pode não valer mais.
    pub fn history_changed(&mut self, page: Option<usize>) {
        if self.pending_sel.is_some() || self.pending_text.is_some() {
            return;
        }
        if let (Some(p), Some((sp, _))) = (page, &self.sel) {
            if p == *sp {
                // continua selecionado se o objeto ainda estiver lá (ver objects_arrived)
                return;
            }
        }
        if page.is_none() {
            self.sel = None;
        }
    }

    /// Agenda uma mudança do painel (grava depois de uma pausa).
    pub fn schedule(&mut self, e: ObjEdit) {
        match &mut self.pending {
            Some((t, cur)) => {
                merge(cur, e);
                *t = Instant::now();
            }
            None => self.pending = Some((Instant::now(), e)),
        }
    }

    /// Grava agora (fim de arraste, botão).
    pub fn send_now(&mut self, tx: &Sender<Req>, e: ObjEdit) {
        let mut e = e;
        if let Some((_, mut p)) = self.pending.take() {
            merge(&mut p, e);
            e = p;
        }
        self.send(tx, e);
    }

    fn send(&mut self, tx: &Sender<Req>, e: ObjEdit) {
        let Some((page, o)) = &self.sel else { return };
        if self.inflight.is_some() {
            // espera a resposta anterior e tenta de novo
            self.pending = Some((Instant::now(), e));
            return;
        }
        self.inflight = Some(*page);
        let _ = tx.send(Req::ObjEdit { page: *page, id: o.id, edit: e });
    }

    /// Chamado a cada quadro: grava o que o painel deixou pendente.
    pub fn tick(&mut self, ctx: &egui::Context, tx: &Sender<Req>) {
        if let Some((t, _)) = &self.pending {
            let pointer_down = ctx.input(|i| i.pointer.any_down());
            if t.elapsed() >= PANEL_DELAY && !pointer_down && self.inflight.is_none() {
                let (_, e) = self.pending.take().unwrap();
                self.send(tx, e);
            } else {
                ctx.request_repaint_after(Duration::from_millis(60));
            }
        }
    }

    pub fn insert(&mut self, tx: &Sender<Req>, page: usize, what: Insert) {
        if self.inflight.is_some() {
            return;
        }
        self.deselect();
        self.inflight = Some(page);
        let _ = tx.send(Req::Insert { page, what });
    }

    pub fn copy(&mut self) -> bool {
        match &self.sel {
            Some((p, o)) => {
                self.clip = Some((*p, o.clone()));
                true
            }
            None => false,
        }
    }

    pub fn has_clip(&self) -> bool {
        self.clip.is_some()
    }

    /// Cola na página `dest` (deslocado se for a mesma página).
    pub fn paste(&mut self, tx: &Sender<Req>, pages: &[PageState], dest: usize) {
        let Some((page, o)) = self.clip.clone() else { return };
        if self.inflight.is_some() {
            return;
        }
        let Some(objs) = pages.get(page).and_then(|ps| ps.objects.as_ref()) else { return };
        let near = |x: &PdfObject| (0..4).all(|k| (x.rect[k] - o.rect[k]).abs() < 0.003) && x.kind == o.kind;
        let Some(src) = objs.iter().find(|x| near(x)) else {
            self.msgs.push("!O objeto copiado foi alterado ou excluído. Copie de novo.".into());
            self.clip = None;
            return;
        };
        let off = if dest == page { 14.0 } else { 0.0 };
        self.deselect();
        self.inflight = Some(dest);
        let _ = tx.send(Req::CopyObj { page, id: src.id, dest, dx: off, dy: off });
    }
}

// ------------------------------------------------------------------ geometria na tela

struct Screen {
    rect: Rect,
    scale: f32, // pixels por ponto
}

impl Screen {
    fn pos(&self, p: Vec2) -> Pos2 {
        self.rect.min + p * self.scale
    }
    fn page(&self, p: Pos2) -> Vec2 {
        (p - self.rect.min) / self.scale
    }
    fn norm(&self, q: [f32; 2]) -> Pos2 {
        egui::pos2(self.rect.left() + q[0] * self.rect.width(), self.rect.top() + q[1] * self.rect.height())
    }
}

fn quad_screen(sc: &Screen, f: &Frame) -> [Pos2; 4] {
    [sc.pos(f.unit(0.0, 1.0)), sc.pos(f.unit(1.0, 1.0)), sc.pos(f.unit(1.0, 0.0)), sc.pos(f.unit(0.0, 0.0))]
}

fn inside_poly(pt: Pos2, q: &[Pos2]) -> bool {
    let mut c = false;
    let n = q.len();
    for i in 0..n {
        let (a, b) = (q[i], q[(i + 1) % n]);
        if (a.y > pt.y) != (b.y > pt.y) && pt.x < (b.x - a.x) * (pt.y - a.y) / (b.y - a.y) + a.x {
            c = !c;
        }
    }
    c
}

/// Quadrilátero do objeto na tela, alargado para linhas finas (fácil de clicar).
fn hit_quad(sc: &Screen, o: &PdfObject) -> [Pos2; 4] {
    let mut f = Frame::of(o);
    let min = 8.0 / sc.scale;
    f.w = f.w.max(min);
    f.h = f.h.max(min);
    quad_screen(sc, &f)
}

fn handles(sc: &Screen, f: &Frame) -> Vec<(DragKind, Pos2)> {
    let mut v = Vec::new();
    for (hx, hy) in [(-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0)] {
        // alças do meio só quando o lado é grande o bastante
        if (hx == 0 && f.w * sc.scale < 30.0) || (hy == 0 && f.h * sc.scale < 30.0) {
            continue;
        }
        let p = f.local(hx as f32 * f.w / 2.0, hy as f32 * f.h / 2.0);
        v.push((DragKind::Resize(hx, hy), sc.pos(p)));
    }
    // alça de giro acima do lado de cima
    let (_, ay) = f.axes();
    let top = sc.pos(f.local(0.0, -f.h / 2.0));
    v.push((DragKind::Rotate, top - ay * ROT_GAP));
    v
}

fn apply_drag(d: &Drag, pt: Vec2, shift: bool, keep_aspect: bool) -> Frame {
    let mut f = d.f0;
    match d.kind {
        DragKind::Move => {
            let mut dv = pt - d.start;
            if shift {
                if dv.x.abs() > dv.y.abs() {
                    dv.y = 0.0;
                } else {
                    dv.x = 0.0;
                }
            }
            f.cx += dv.x;
            f.cy += dv.y;
        }
        DragKind::Rotate => {
            let c = Vec2::new(f.cx, f.cy);
            let a0 = (d.start - c).angle();
            let a1 = (pt - c).angle();
            let mut r = d.f0.rot + (a1 - a0).to_degrees();
            if shift {
                r = (r / 15.0).round() * 15.0;
            }
            r = (r + 540.0).rem_euclid(360.0) - 180.0;
            f.rot = r;
        }
        DragKind::Resize(hx, hy) => {
            let q = d.f0.to_local(pt);
            let (w0, h0) = (d.f0.w, d.f0.h);
            let ax = -(hx as f32) * w0 / 2.0;
            let ay = -(hy as f32) * h0 / 2.0;
            let mut nw = if hx != 0 { ((q.x - ax) * hx as f32).max(2.0) } else { w0 };
            let mut nh = if hy != 0 { ((q.y - ay) * hy as f32).max(2.0) } else { h0 };
            let corner = hx != 0 && hy != 0;
            if corner && (keep_aspect != shift) && w0 > 0.5 && h0 > 0.5 {
                let s = (nw / w0).max(nh / h0);
                nw = w0 * s;
                nh = h0 * s;
            }
            let lx = if hx != 0 { ax + hx as f32 * nw / 2.0 } else { 0.0 };
            let ly = if hy != 0 { ay + hy as f32 * nh / 2.0 } else { 0.0 };
            let c = d.f0.local(lx, ly);
            f.cx = c.x;
            f.cy = c.y;
            f.w = nw;
            f.h = nh;
        }
    }
    f
}

/// Desenha a parte `src` (cantos normalizados) da textura da página em `dst` (tela).
fn paint_mesh(painter: &egui::Painter, tex: TextureId, src: &[[f32; 2]; 4], dst: &[Pos2; 4], alpha: f32) {
    let mut m = egui::Mesh::with_texture(tex);
    let col = Color32::from_white_alpha((alpha * 255.0) as u8);
    for k in 0..4 {
        m.vertices.push(egui::epaint::Vertex { pos: dst[k], uv: egui::pos2(src[k][0], src[k][1]), color: col });
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(m));
}

fn outline(painter: &egui::Painter, q: &[Pos2; 4], stroke: Stroke) {
    painter.add(Shape::closed_line(q.to_vec(), stroke));
}

pub(super) struct PageCtx<'a> {
    pub page: usize,
    pub rect: Rect,
    pub width_pt: f32,
    pub objs: Option<&'a [PdfObject]>,
    pub tex: Option<(TextureId, u64)>,
    pub ver: u64,
}

/// O ponteiro está sobre o objeto selecionado (ou arrastando): os objetos têm a vez.
pub(super) fn claims(st: &ObjState, pc: &PageCtx, pointer: Option<Pos2>) -> bool {
    if st.drag.as_ref().is_some_and(|d| d.page == pc.page) {
        return true;
    }
    let (Some((sp, o)), Some(pt)) = (&st.sel, pointer) else { return false };
    if *sp != pc.page || pc.width_pt <= 0.0 {
        return false;
    }
    let sc = Screen { rect: pc.rect, scale: pc.rect.width() / pc.width_pt };
    let f = st.panel_frame.unwrap_or(Frame::of(o));
    handles(&sc, &f).iter().any(|(_, h)| h.distance(pt) < HANDLE + 4.0) || inside_poly(pt, &hit_quad(&sc, o))
}

/// Objetos da página: desenho da seleção, ponteiro e arraste. Devolve true se o clique foi dos objetos.
#[allow(clippy::too_many_arguments)]
pub(super) fn page_ui(
    ctx: &egui::Context,
    p: &theme::Palette,
    painter: &egui::Painter,
    pc: &PageCtx,
    resp: &egui::Response,
    pointer: Option<Pos2>,
    st: &mut ObjState,
    text_under: bool,
    tx: &Sender<Req>,
) -> bool {
    if pc.width_pt <= 0.0 {
        return false;
    }
    let sc = Screen { rect: pc.rect, scale: pc.rect.width() / pc.width_pt };
    let Some(objs) = pc.objs else { return false };
    // prévia que fica até a página nova chegar
    if let Some((gp, gf, src, ver)) = st.ghost {
        if gp == pc.page {
            match pc.tex {
                Some((tex, tv)) if tv < ver => {
                    let old: Vec<Pos2> = src.iter().map(|q| sc.norm(*q)).collect();
                    painter.add(Shape::convex_polygon(old, theme::mix(Color32::TRANSPARENT, Color32::WHITE, 0.8), Stroke::NONE));
                    paint_mesh(painter, tex, &src, &quad_screen(&sc, &gf), 1.0);
                    ctx.request_repaint_after(Duration::from_millis(50));
                }
                _ => st.ghost = None,
            }
        }
    }
    let shift = ctx.input(|i| i.modifiers.shift);
    let sel_here = st.sel.as_ref().filter(|(sp, _)| *sp == pc.page).map(|(_, o)| o.clone());
    // objeto sob o ponteiro (o de cima primeiro)
    let over: Option<&PdfObject> = pointer.and_then(|pt| objs.iter().rev().find(|o| inside_poly(pt, &hit_quad(&sc, o))));
    let on_sel = sel_here.as_ref().is_some_and(|s| pointer.is_some_and(|pt| inside_poly(pt, &hit_quad(&sc, s))));
    let handle_hit: Option<DragKind> = sel_here.as_ref().and_then(|s| {
        let f = st.panel_frame.unwrap_or(Frame::of(s));
        pointer.and_then(|pt| handles(&sc, &f).into_iter().find(|(_, h)| h.distance(pt) < HANDLE + 4.0).map(|(k, _)| k))
    });
    let mut consumed = false;
    // contorno ao passar o mouse
    if st.drag.is_none() && handle_hit.is_none() {
        if let Some(o) = over {
            let is_sel = sel_here.as_ref().is_some_and(|s| s.id == o.id);
            if !is_sel && (!text_under || on_sel) {
                outline(painter, &quad_screen(&sc, &Frame::of(o)), Stroke::new(1.5_f32, theme::mix(Color32::TRANSPARENT, p.tertiary, 0.9)));
                let tip = match o.kind.as_str() {
                    "imagem" => format!("{} Imagem — clique para selecionar", icons::IMAGE),
                    "grupo" => format!("{} Grupo de desenho — clique para selecionar", icons::SHAPE),
                    "forma" => format!("{} Forma — clique para selecionar", icons::SHAPE),
                    "caixa" => format!("{} Caixa de texto — clique para mover, duplo clique para escrever", icons::TEXT_T),
                    _ => format!("{} Desenho — clique para selecionar", icons::SHAPE),
                };
                if let Some(pt) = pointer {
                    hover_tip(ctx, p, pt, &tip);
                }
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }
    }
    // início do arraste
    if resp.drag_started() && st.inflight.is_none() {
        let origin = ctx.input(|i| i.pointer.press_origin());
        if let Some(org) = origin {
            let start = sc.page(org);
            let origin_handle = sel_here.as_ref().and_then(|s| {
                let f = Frame::of(s);
                handles(&sc, &f).into_iter().find(|(_, h)| h.distance(org) < HANDLE + 4.0).map(|(k, _)| (k, f))
            });
            if let Some((k, f)) = origin_handle {
                st.drag = Some(Drag { kind: k, start, f0: f, cur: f, page: pc.page });
            } else {
                let on_sel_origin = sel_here.as_ref().is_some_and(|s| inside_poly(org, &hit_quad(&sc, s)));
                let target = if on_sel_origin {
                    sel_here.clone()
                } else if !text_under {
                    objs.iter().rev().find(|o| inside_poly(org, &hit_quad(&sc, o))).cloned()
                } else {
                    None
                };
                if let Some(o) = target {
                    if o.reason.is_empty() || o.reason == "máscara" {
                        let f = Frame::of(&o);
                        st.select(pc.page, o);
                        st.drag = Some(Drag { kind: DragKind::Move, start, f0: f, cur: f, page: pc.page });
                    }
                }
            }
        }
    }
    // arrastando
    let mut finished = None;
    if let Some(d) = st.drag.as_mut().filter(|d| d.page == pc.page) {
        consumed = true;
        if let Some(pt) = pointer {
            d.cur = apply_drag(d, sc.page(pt), shift, st.keep_aspect);
        }
        ctx.set_cursor_icon(match d.kind {
            DragKind::Move => egui::CursorIcon::Grabbing,
            DragKind::Rotate => egui::CursorIcon::Alias,
            _ => egui::CursorIcon::Crosshair,
        });
        if !ctx.input(|i| i.pointer.primary_down()) {
            finished = Some(d.cur);
        }
    }
    // seleção e prévia
    if let Some(s) = &sel_here {
        let cur = st.drag.as_ref().filter(|d| d.page == pc.page).map(|d| d.cur).or(st.panel_frame).unwrap_or(Frame::of(s));
        let q = quad_screen(&sc, &cur);
        if cur != Frame::of(s) {
            if let Some((tex, _)) = pc.tex {
                // o lugar antigo fica apagado e o objeto aparece onde vai ficar
                let old = quad_screen(&sc, &Frame::of(s));
                painter.add(Shape::convex_polygon(old.to_vec(), theme::mix(Color32::TRANSPARENT, Color32::WHITE, 0.55), Stroke::NONE));
                outline(painter, &old, Stroke::new(1.0_f32, theme::mix(Color32::TRANSPARENT, p.primary, 0.5)));
                paint_mesh(painter, tex, &s.quad, &q, 0.92);
            }
        }
        outline(painter, &q, Stroke::new(1.6_f32, p.primary));
        let hs = handles(&sc, &cur);
        if let Some((_, rp)) = hs.iter().find(|(k, _)| *k == DragKind::Rotate) {
            let top = sc.pos(cur.local(0.0, -cur.h / 2.0));
            painter.line_segment([top, *rp], Stroke::new(1.2_f32, p.primary));
        }
        for (k, h) in &hs {
            match k {
                DragKind::Rotate => {
                    painter.circle_filled(*h, HANDLE + 1.5, Color32::WHITE);
                    painter.circle_stroke(*h, HANDLE + 1.5, Stroke::new(1.6_f32, p.primary));
                    painter.text(*h, Align2::CENTER_CENTER, icons::ARROW_CLOCKWISE, font(10.0), p.primary);
                }
                _ => {
                    let r = Rect::from_center_size(*h, Vec2::splat(HANDLE * 2.0));
                    painter.rect_filled(r, CornerRadius::same(2), Color32::WHITE);
                    painter.rect_stroke(r, CornerRadius::same(2), Stroke::new(1.6_f32, p.primary), StrokeKind::Middle);
                }
            }
        }
        if st.drag.is_some() {
            // medidas durante o arraste
            let txt = match st.drag.as_ref().map(|d| d.kind) {
                Some(DragKind::Rotate) => format!("{:.0}°", cur.rot),
                _ => format!("{:.2} × {:.2} cm", cur.w * PT_CM, cur.h * PT_CM),
            };
            if let Some(pt) = pointer {
                hover_tip(ctx, p, pt, &txt);
            }
        }
        if st.inflight == Some(pc.page) && st.drag.is_none() {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        if let Some(k) = handle_hit.filter(|_| st.drag.is_none()) {
            ctx.set_cursor_icon(match k {
                DragKind::Rotate => egui::CursorIcon::Alias,
                DragKind::Resize(hx, hy) if hx != 0 && hy != 0 => {
                    if (hx * hy > 0) != cur.flip {
                        egui::CursorIcon::ResizeNwSe
                    } else {
                        egui::CursorIcon::ResizeNeSw
                    }
                }
                DragKind::Resize(0, _) => egui::CursorIcon::ResizeVertical,
                _ => egui::CursorIcon::ResizeHorizontal,
            });
            consumed = true;
        } else if on_sel && st.drag.is_none() {
            ctx.set_cursor_icon(egui::CursorIcon::Grab);
        }
    }
    if let Some(f) = finished {
        let d = st.drag.take().unwrap();
        let moved = (f.cx - d.f0.cx).abs() > 0.3 || (f.cy - d.f0.cy).abs() > 0.3 || (f.w - d.f0.w).abs() > 0.3 || (f.h - d.f0.h).abs() > 0.3 || (f.rot - d.f0.rot).abs() > 0.2;
        if moved {
            if let (Some(s), Some((_, tv))) = (&sel_here, pc.tex) {
                st.ghost = Some((pc.page, f, s.quad, tv.max(pc.ver) + 1));
            }
            st.send_now(tx, ObjEdit { frame: Some(f.tuple()), ..Default::default() });
        }
        consumed = true;
    }
    // cliques
    if resp.clicked() && st.drag.is_none() && finished.is_none() {
        if handle_hit.is_some() || on_sel {
            consumed = true;
        } else if !text_under {
            match over {
                Some(o) => {
                    st.select(pc.page, o.clone());
                    consumed = true;
                }
                None => {
                    if st.sel.is_some() {
                        st.deselect();
                    }
                }
            }
        } else if st.sel.is_some() {
            st.deselect();
        }
    }
    consumed
}

/// Atalhos com um objeto selecionado (ou algo copiado). Devolve true se tratou alguma tecla.
pub(super) fn keys(ctx: &egui::Context, st: &mut ObjState, tx: &Sender<Req>, pages: &[PageState], current: usize) -> bool {
    let mut handled = false;
    let cmd_v = ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::V));
    if cmd_v && st.has_clip() {
        let dest = st.sel.as_ref().map(|(p, _)| *p).unwrap_or(current);
        st.paste(tx, pages, dest);
        return true;
    }
    let Some((page, o)) = st.sel.clone() else { return false };
    let (del, esc, tab, copy, dup, cut) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::Delete) || i.consume_key(Modifiers::NONE, Key::Backspace),
            i.consume_key(Modifiers::NONE, Key::Escape),
            i.consume_key(Modifiers::NONE, Key::Tab),
            i.consume_key(Modifiers::COMMAND, Key::C),
            i.consume_key(Modifiers::COMMAND, Key::D),
            i.consume_key(Modifiers::COMMAND, Key::X),
        )
    });
    if esc {
        st.deselect();
        return true;
    }
    if tab {
        if let Some(objs) = pages.get(page).and_then(|ps| ps.objects.as_ref()) {
            if !objs.is_empty() {
                let next = (o.id + 1) % objs.len();
                st.select(page, objs[next].clone());
            }
        }
        return true;
    }
    if copy || cut {
        st.copy();
        if cut {
            st.send_now(tx, ObjEdit { delete: true, ..Default::default() });
        } else {
            st.msgs.push("Objeto copiado: Ctrl+V cola nesta ou em outra página.".into());
        }
        return true;
    }
    if dup {
        st.copy();
        st.paste(tx, pages, page);
        return true;
    }
    if del {
        st.send_now(tx, ObjEdit { delete: true, ..Default::default() });
        return true;
    }
    // setas: empurra 1 pt (Shift: 10 pt); grava depois de uma pausa
    let step = if ctx.input(|i| i.modifiers.shift) { 10.0 } else { 1.0 };
    let mut d = Vec2::ZERO;
    ctx.input_mut(|i| {
        for (k, v) in [(Key::ArrowLeft, Vec2::new(-1.0, 0.0)), (Key::ArrowRight, Vec2::new(1.0, 0.0)), (Key::ArrowUp, Vec2::new(0.0, -1.0)), (Key::ArrowDown, Vec2::new(0.0, 1.0))] {
            if i.consume_key(Modifiers::NONE, k) || i.consume_key(Modifiers::SHIFT, k) {
                d += v * step;
            }
        }
    });
    if d != Vec2::ZERO {
        let mut f = st.panel_frame.unwrap_or(Frame::of(&o));
        f.cx += d.x;
        f.cy += d.y;
        st.panel_frame = Some(f);
        st.schedule(ObjEdit { frame: Some(f.tuple()), ..Default::default() });
        handled = true;
    }
    handled
}

// ------------------------------------------------------------------ painel de propriedades

fn kind_title(o: &PdfObject) -> (&'static str, String) {
    match o.kind.as_str() {
        "imagem" if o.px.0 > 0 => (icons::IMAGE, format!("Imagem · {} × {} px", o.px.0, o.px.1)),
        "imagem" => (icons::IMAGE, "Imagem".into()),
        "grupo" => (icons::SHAPE, "Grupo de desenho".into()),
        "forma" => (icons::SHAPE, "Forma".into()),
        "caixa" => (icons::TEXT_T, "Caixa de texto".into()),
        _ if o.paints > 2 => (icons::SHAPE, "Desenho (gráfico ou diagrama)".into()),
        _ => (icons::SHAPE, "Desenho".into()),
    }
}

const WRAP_MODES: &[(&str, &str, &str)] = &[
    ("quadrado", "Quadrado", "O texto contorna o retângulo do objeto, dos dois lados"),
    ("justo", "Justo", "O texto acompanha o formato do objeto (elipse, triângulo, giro)"),
    ("acima_abaixo", "Acima e abaixo", "O texto fica só acima e abaixo do objeto"),
    ("atras", "Atrás", "O objeto fica atrás do texto, sem desviar as linhas"),
    ("frente", "Frente", "O objeto fica por cima do texto, sem desviar as linhas"),
];

/// Ladrilho com um desenho do modo (linhas de texto + objeto), como no Word.
fn wrap_tile(ui: &mut egui::Ui, p: &theme::Palette, tw: f32, mode: &str, label: &str, tip: &str, on: bool, enabled: bool) -> egui::Response {
    let size = Vec2::new(tw, 74.0);
    let (r, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let painter = ui.painter_at(r);
    let bg = if on {
        p.secondary_container
    } else if resp.hovered() && enabled {
        theme::state_layer(p.text, 0.08)
    } else {
        Color32::TRANSPARENT
    };
    painter.rect_filled(r, CornerRadius::same(10), bg);
    if on {
        painter.rect_stroke(r, CornerRadius::same(10), Stroke::new(1.5_f32, p.primary), egui::StrokeKind::Inside);
    }
    let fg = if on { p.on_secondary_container } else { p.text_muted };
    let line = Stroke::new(2.0_f32, fg);
    let obj_c = p.primary;
    let pic = Rect::from_center_size(egui::pos2(r.center().x, r.top() + 23.0), Vec2::new((size.x - 14.0).min(40.0), 32.0));
    let ob = Rect::from_center_size(pic.center(), Vec2::new(16.0, 14.0));
    let ys: Vec<f32> = (0..6).map(|i| pic.top() + 2.0 + i as f32 * 5.6).collect();
    let draw_obj = |pa: &egui::Painter| {
        if mode == "justo" {
            pa.circle_filled(ob.center(), 7.5, obj_c);
        } else {
            pa.rect_filled(ob, CornerRadius::same(2), obj_c);
        }
    };
    if mode == "atras" {
        draw_obj(&painter);
    }
    for &y in &ys {
        let (x0, x1) = (pic.left(), pic.right());
        let near = y > ob.top() - 2.0 && y < ob.bottom() + 2.0;
        match mode {
            "quadrado" | "justo" if near => {
                let pad = if mode == "justo" { (7.5f32.powi(2) - (y - ob.center().y).powi(2)).max(0.0).sqrt() + 2.0 } else { 10.0 };
                painter.hline(x0..=ob.center().x - pad, y, line);
                painter.hline(ob.center().x + pad..=x1, y, line);
            }
            "acima_abaixo" if near => {}
            _ => {
                painter.hline(x0..=x1, y, if mode == "atras" { Stroke::new(2.0_f32, theme::mix(fg, p.text, 0.5)) } else { line });
            }
        }
    }
    if mode != "atras" {
        draw_obj(&painter);
    }
    let mut job = egui::text::LayoutJob::simple(label.to_string(), font(10.0), fg, size.x - 4.0);
    job.halign = egui::Align::Center;
    let g = painter.layout_job(job);
    painter.galley(egui::pos2(r.center().x, pic.bottom() + 3.0), g, fg);
    if !enabled {
        painter.rect_filled(r, CornerRadius::same(10), theme::mix(Color32::TRANSPARENT, p.layer, 0.5));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

fn cm_value(ui: &mut egui::Ui, label: &str, v: &mut f32, min: f32) -> egui::Response {
    ui.label(RichText::new(label).font(font(12.0)).color(theme::palette(ui.ctx()).text_muted));
    let mut cm = *v * PT_CM;
    let r = ui.add(egui::DragValue::new(&mut cm).range(min * PT_CM..=200.0).speed(0.02).max_decimals(2).suffix(" cm"));
    if r.changed() {
        *v = cm / PT_CM;
    }
    r
}

fn commit_resp(r: &egui::Response) -> bool {
    r.drag_stopped() || r.lost_focus() || (r.changed() && !r.dragged() && !r.has_focus())
}

/// Painel à direita com o objeto selecionado.
pub(super) fn controls(ui: &mut egui::Ui, p: &theme::Palette, e: &mut EditPanel, action: &mut Option<&'static str>) {
    let tx = e.tx.clone();
    let st = &mut e.obj;
    let Some((_, o)) = st.sel.clone() else { return };
    let (icon, title) = kind_title(&o);
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon).font(font(20.0)).color(p.primary));
        ui.label(RichText::new(title).font(font_semibold(14.0)).color(p.text));
    });
    if st.busy() {
        ui.horizontal(|ui| {
            widgets::loading_indicator(ui, 16.0);
            ui.label(RichText::new("Aplicando…").font(font(12.0)).color(p.text_muted));
        });
    } else {
        ui.label(RichText::new("Arraste para mover · alças para tamanho e giro · Shift mantém o eixo/ângulo").font(font(11.5)).color(p.text_muted));
    }
    if o.is_text_box() {
        ui.add_space(6.0);
        if widgets::button_sized(ui, BtnKind::Filled, Some(icons::TEXT_T), "Editar o texto", 34.0, !st.busy()).on_hover_text("Ou dê um duplo clique na caixa").clicked() {
            st.open_text = true;
        }
        ui.label(RichText::new("A altura acompanha o texto; mudar a largura refaz as linhas.").font(font(11.5)).color(p.text_muted));
    }
    ui.add_space(10.0);

    // ---------------- tamanho e posição
    section(ui, p, "Tamanho e posição");
    let mut f = st.drag.as_ref().map(|d| d.cur).or(st.panel_frame).unwrap_or(Frame::of(&o));
    let f_before = f;
    let mut commit = false;
    egui::Grid::new("obj-size").num_columns(4).spacing([8.0, 6.0]).show(ui, |ui| {
        let (w0, h0) = (f.w, f.h);
        let r = cm_value(ui, "Largura", &mut f.w, 1.0);
        if r.changed() && st.keep_aspect && w0 > 0.1 {
            f.h = h0 * f.w / w0;
        }
        commit |= commit_resp(&r);
        let r = cm_value(ui, "Altura", &mut f.h, if o.h < 2.0 { 0.0 } else { 1.0 });
        if r.changed() && st.keep_aspect && h0 > 0.1 {
            f.w = w0 * f.h / h0;
        }
        commit |= commit_resp(&r);
        ui.end_row();
        // posição: canto superior esquerdo da moldura sem giro
        let mut x = f.cx - f.w / 2.0;
        let mut y = f.cy - f.h / 2.0;
        let r = cm_value(ui, "Esquerda", &mut x, -2000.0);
        if r.changed() {
            f.cx = x + f.w / 2.0;
        }
        commit |= commit_resp(&r);
        let r = cm_value(ui, "Topo", &mut y, -2000.0);
        if r.changed() {
            f.cy = y + f.h / 2.0;
        }
        commit |= commit_resp(&r);
        ui.end_row();
    });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        widgets::checkbox(ui, &mut st.keep_aspect, "Manter proporção", None);
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new(icons::ARROW_CLOCKWISE).font(font(17.0)).color(p.text_muted)).on_hover_text("Giro");
        let r = ui.add(egui::DragValue::new(&mut f.rot).range(-180.0..=180.0).speed(0.5).max_decimals(1).suffix("°"));
        commit |= commit_resp(&r);
        ui.add_space(6.0);
        if toggle_icon(ui, p, icons::ARROW_COUNTER_CLOCKWISE, "Girar 90° para a esquerda", false).clicked() {
            f.rot = ((f.rot - 90.0) + 540.0).rem_euclid(360.0) - 180.0;
            commit = true;
        }
        if toggle_icon(ui, p, icons::ARROW_CLOCKWISE, "Girar 90° para a direita", false).clicked() {
            f.rot = ((f.rot + 90.0) + 540.0).rem_euclid(360.0) - 180.0;
            commit = true;
        }
        if !o.is_text_box() && toggle_icon(ui, p, icons::FLIP_HORIZONTAL, "Espelhar na horizontal", false).clicked() {
            f.flip = !f.flip;
            commit = true;
        }
        if !o.is_text_box() && toggle_icon(ui, p, icons::FLIP_VERTICAL, "Espelhar na vertical", false).clicked() {
            f.flip = !f.flip;
            f.rot = ((f.rot + 180.0) + 540.0).rem_euclid(360.0) - 180.0;
            commit = true;
        }
    });
    if f != f_before {
        st.panel_frame = Some(f);
    }
    if commit && st.panel_frame.is_some_and(|pf| pf != Frame::of(&o)) {
        let pf = st.panel_frame.unwrap();
        st.send_now(&tx, ObjEdit { frame: Some(pf.tuple()), ..Default::default() });
    }
    ui.add_space(10.0);

    // ---------------- ordem
    section(ui, p, "Organizar");
    ui.horizontal_wrapped(|ui| {
        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::STACK), "Trazer para a frente", 32.0, !st.busy()).on_hover_text("Fica por cima do texto e dos outros objetos").clicked() {
            st.send_now(&tx, ObjEdit { z: Some("frente".into()), ..Default::default() });
        }
        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::ARROWS_DOWN_UP), "Enviar para trás", 32.0, !st.busy()).on_hover_text("Fica atrás do texto e dos outros objetos").clicked() {
            st.send_now(&tx, ObjEdit { z: Some("tras".into()), ..Default::default() });
        }
    });
    ui.add_space(10.0);

    // ---------------- disposição do texto (como no Word)
    section(ui, p, "Disposição do texto");
    let cur = if o.wrap.is_empty() { o.wrap_guess.clone() } else { o.wrap.clone() };
    let mut pick: Option<&'static str> = None;
    let tw = ((ui.available_width() - 4.0 * 5.0) / 5.0).floor().clamp(46.0, 60.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 6.0);
        for (m, label, tip) in WRAP_MODES {
            if wrap_tile(ui, p, tw, m, label, tip, cur == *m, !st.busy()).clicked() && cur != *m {
                pick = Some(m);
            }
        }
    });
    if o.wrap.is_empty() && !o.wrap_guess.is_empty() {
        let name = WRAP_MODES.iter().find(|w| w.0 == o.wrap_guess).map(|w| w.1).unwrap_or("");
        ui.label(RichText::new(format!("Deduzido do PDF: {name}. O texto só se reorganiza quando você escolher um modo ou mexer no objeto.")).font(font(11.5)).color(p.text_muted));
    }
    let flows = matches!(cur.as_str(), "quadrado" | "justo" | "acima_abaixo");
    let did = egui::Id::new(("wrap-dist", o.id));
    let mut d = ui.data(|m| m.get_temp::<f32>(did)).unwrap_or(o.wrap_dist);
    let mut send_d = false;
    ui.add_enabled_ui(flows && !st.busy(), |ui| {
        ui.horizontal(|ui| {
            let r = cm_value(ui, "Distância do texto", &mut d, 0.0);
            if r.changed() {
                ui.data_mut(|m| m.insert_temp(did, d));
            }
            send_d = commit_resp(&r) && (d - o.wrap_dist).abs() > 0.05;
        });
    });
    if let Some(m) = pick {
        ui.data_mut(|m| m.remove::<f32>(did));
        st.send_now(&tx, ObjEdit { wrap: Some((m.to_string(), d)), ..Default::default() });
    } else if send_d {
        ui.data_mut(|m| m.remove::<f32>(did));
        st.send_now(&tx, ObjEdit { wrap: Some((cur.clone(), d.max(0.0))), ..Default::default() });
    }
    ui.add_space(10.0);

    let adjustable = o.reason.is_empty();
    // ---------------- imagem
    if o.is_image() {
        section(ui, p, "Imagem");
        if !adjustable {
            note(ui, p, icons::INFO, p.text_muted, "Imagem-máscara (uma cor só): pode ser movida, girada e excluída; ajustes de cor não se aplicam.");
        } else {
            let mut mode = o.mode.clone();
            if widgets::segmented(ui, &mut mode, &[("normal".to_string(), "Normal"), ("cinza".to_string(), "Cinza"), ("sepia".to_string(), "Sépia"), ("pb".to_string(), "P&B")]) {
                st.send_now(&tx, ObjEdit { mode: Some(mode), ..Default::default() });
            }
            ui.add_space(6.0);
            let w = ui.available_width() - 70.0;
            let mut lv = st.levels;
            ui.label(RichText::new(format!("Brilho {:+.0}%", lv.0 * 100.0)).font(font(12.0)).color(p.text_muted));
            let r1 = widgets::slider(ui, &mut lv.0, -1.0..=1.0, w);
            ui.label(RichText::new(format!("Contraste {:+.0}%", lv.1 * 100.0)).font(font(12.0)).color(p.text_muted));
            let r2 = widgets::slider(ui, &mut lv.1, -1.0..=1.0, w);
            if lv != st.levels {
                st.levels = lv;
            }
            if r1.drag_stopped() || r2.drag_stopped() || (r1.clicked() || r2.clicked()) {
                let l = st.levels;
                st.send_now(&tx, ObjEdit { levels: Some(l), ..Default::default() });
            }
            ui.add_space(6.0);
            // recorte (como no Word: em relação à imagem, antes do giro)
            ui.label(RichText::new("Recorte").font(font_semibold(12.5)).color(p.text));
            let mut c = st.crop;
            let mut crop_commit = false;
            egui::Grid::new("obj-crop").num_columns(4).spacing([8.0, 4.0]).show(ui, |ui| {
                let pct = |ui: &mut egui::Ui, label: &str, v: f32| -> (f32, bool) {
                    ui.label(RichText::new(label).font(font(12.0)).color(p.text_muted));
                    let mut x = v * 100.0;
                    let r = ui.add(egui::DragValue::new(&mut x).range(0.0..=95.0).speed(0.3).max_decimals(1).suffix("%"));
                    (x / 100.0, commit_resp(&r))
                };
                let (l, a) = pct(ui, "Esquerda", c[0]);
                let (r, b) = pct(ui, "Direita", 1.0 - c[2]);
                ui.end_row();
                let (t, d) = pct(ui, "Topo", 1.0 - c[3]);
                let (bt, g) = pct(ui, "Base", c[1]);
                ui.end_row();
                c = [l, bt, 1.0 - r, 1.0 - t];
                crop_commit = a || b || d || g;
            });
            if c[2] - c[0] > 0.04 && c[3] - c[1] > 0.04 {
                st.crop = c;
            }
            if crop_commit {
                let c = st.crop;
                st.send_now(&tx, ObjEdit { crop: Some(c), ..Default::default() });
            }
            ui.horizontal_wrapped(|ui| {
                if widgets::button_sized(ui, BtnKind::Text, Some(icons::CROP), "Sem recorte", 30.0, o.crop != [0.0, 0.0, 1.0, 1.0]).clicked() {
                    st.crop = [0.0, 0.0, 1.0, 1.0];
                    st.send_now(&tx, ObjEdit { crop: Some([0.0, 0.0, 1.0, 1.0]), ..Default::default() });
                }
                if widgets::button_sized(ui, BtnKind::Text, Some(icons::REPLACE), "Trocar imagem…", 30.0, !st.busy()).clicked() {
                    *action = Some("obj_replace");
                }
            });
        }
        ui.add_space(10.0);
    }

    // ---------------- cores de desenho
    if o.recolorable() {
        section(ui, p, "Cores");
        ui.horizontal(|ui| {
            ui.label(RichText::new("Preenchimento").font(font(12.0)).color(p.text_muted));
            let mut c = st.fill;
            if ui.color_edit_button_srgb(&mut c).changed() {
                st.fill = c;
                st.schedule(ObjEdit { fill: Some(Some(hex(c))), ..Default::default() });
            }
            if widgets::button_sized(ui, BtnKind::Text, None, "Sem", 28.0, o.fill.is_some()).on_hover_text("Sem preenchimento").clicked() {
                st.send_now(&tx, ObjEdit { fill: Some(None), ..Default::default() });
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Contorno").font(font(12.0)).color(p.text_muted));
            let mut c = st.stroke;
            if ui.color_edit_button_srgb(&mut c).changed() {
                st.stroke = c;
                st.schedule(ObjEdit { stroke: Some(Some(hex(c))), ..Default::default() });
            }
            if widgets::button_sized(ui, BtnKind::Text, None, "Sem", 28.0, o.stroke.is_some()).on_hover_text("Sem contorno").clicked() {
                st.send_now(&tx, ObjEdit { stroke: Some(None), ..Default::default() });
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Espessura").font(font(12.0)).color(p.text_muted));
            let r = ui.add(egui::DragValue::new(&mut st.lw).range(0.1..=40.0).speed(0.05).max_decimals(2).suffix(" pt"));
            if commit_resp(&r) {
                let lw = st.lw;
                st.send_now(&tx, ObjEdit { line_width: Some(lw), ..Default::default() });
            }
            let mut dashed = o.dashed;
            if widgets::checkbox(ui, &mut dashed, "Tracejado", None).changed() {
                st.send_now(&tx, ObjEdit { dashed: Some(dashed), ..Default::default() });
            }
        });
        ui.add_space(10.0);
    } else if o.kind == "desenho" || o.kind == "grupo" {
        note(ui, p, icons::INFO, p.text_muted, "Desenho com várias partes (gráfico, diagrama ou logotipo): mova, redimensione, gire, mude a transparência ou exclua o conjunto.");
        ui.add_space(10.0);
    }

    // ---------------- aparência comum
    section(ui, p, "Aparência");
    ui.label(RichText::new(format!("Transparência {:.0}%", (1.0 - st.alpha) * 100.0)).font(font(12.0)).color(p.text_muted));
    let mut tr = 1.0 - st.alpha;
    let r = widgets::slider(ui, &mut tr, 0.0..=0.95, ui.available_width() - 70.0);
    st.alpha = 1.0 - tr;
    if r.drag_stopped() || r.clicked() {
        let a = st.alpha;
        st.send_now(&tx, ObjEdit { alpha: Some(a), ..Default::default() });
    }
    if !o.is_text_box() {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Borda").font(font(12.0)).color(p.text_muted));
            let r = ui.add(egui::DragValue::new(&mut st.border.0).range(0.0..=30.0).speed(0.1).max_decimals(1).suffix(" pt"));
            let mut c = st.border.1;
            let rc = ui.color_edit_button_srgb(&mut c);
            if rc.changed() {
                st.border.1 = c;
                if st.border.0 <= 0.0 {
                    st.border.0 = 1.5;
                }
                let b = (st.border.0, hex(st.border.1));
                st.schedule(ObjEdit { border: Some(b), ..Default::default() });
            }
            if commit_resp(&r) {
                let b = (st.border.0, hex(st.border.1));
                st.send_now(&tx, ObjEdit { border: Some(b), ..Default::default() });
            }
        });
    }
    ui.add_space(12.0);

    // ---------------- ações
    ui.horizontal_wrapped(|ui| {
        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::COPY_PLUS), "Duplicar", 34.0, !st.busy()).on_hover_text("Ctrl+D").clicked() {
            *action = Some("obj_dup");
        }
        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::COPY), "Copiar", 34.0, true).on_hover_text("Ctrl+C · cole com Ctrl+V em qualquer página").clicked() {
            *action = Some("obj_copy");
        }
        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::TRASH), "Excluir", 34.0, !st.busy()).on_hover_text("Delete").clicked() {
            st.send_now(&tx, ObjEdit { delete: true, ..Default::default() });
        }
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if o.ours && widgets::button_sized(ui, BtnKind::Text, Some(icons::ARROWS_CLOCKWISE), "Redefinir", 32.0, !st.busy()).on_hover_text("Volta à posição, tamanho e cores originais").clicked() {
            st.send_now(&tx, ObjEdit { reset: true, ..Default::default() });
        }
        if widgets::button_sized(ui, BtnKind::Text, None, "Concluir", 32.0, true).on_hover_text("Esc").clicked() {
            st.deselect();
        }
    });
}

/// Seção "Inserir" do painel sem seleção.
pub(super) fn insert_controls(ui: &mut egui::Ui, p: &theme::Palette, e: &mut EditPanel, action: &mut Option<&'static str>) {
    section(ui, p, "Inserir");
    ui.horizontal_wrapped(|ui| {
        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::IMAGE), "Imagem…", 34.0, !e.obj.busy()).on_hover_text("Foto ou figura (JPEG, PNG, WebP, HEIC…)").clicked() {
            *action = Some("ins_image");
        }
        if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::TEXT_T), "Caixa de texto", 34.0, !e.obj.busy()).clicked() {
            *action = Some("ins_text");
        }
    });
    ui.add_space(4.0);
    ui.label(RichText::new("Formas").font(font(12.0)).color(p.text_muted));
    ui.horizontal_wrapped(|ui| {
        for (k, tip) in [
            ("rect", "Retângulo"),
            ("rrect", "Retângulo arredondado"),
            ("ellipse", "Elipse"),
            ("triangle", "Triângulo"),
            ("line", "Linha"),
            ("arrow", "Seta"),
        ] {
            if shape_button(ui, p, k, tip, !e.obj.busy()).clicked() {
                *action = Some(match k {
                    "rect" => "ins_rect",
                    "rrect" => "ins_rrect",
                    "ellipse" => "ins_ellipse",
                    "triangle" => "ins_triangle",
                    "line" => "ins_line",
                    _ => "ins_arrow",
                });
            }
        }
    });
    if e.obj.has_clip() {
        ui.add_space(4.0);
        if widgets::button_sized(ui, BtnKind::Text, Some(icons::CLIPBOARD_TEXT), "Colar objeto aqui", 30.0, !e.obj.busy()).on_hover_text("Ctrl+V").clicked() {
            *action = Some("obj_paste");
        }
    }
    ui.label(RichText::new("Clique numa imagem ou desenho da página para mover, girar, recortar ou mudar as cores.").font(font(11.5)).color(p.text_muted));
}

/// Botão com o desenho da forma (as fontes de ícones não têm todas).
fn shape_button(ui: &mut egui::Ui, p: &theme::Palette, kind: &str, tip: &str, enabled: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(36.0), if enabled { Sense::click() } else { Sense::hover() });
    let resp = resp.on_hover_text(tip);
    let painter = ui.painter();
    if resp.hovered() && enabled {
        painter.rect_filled(rect, CornerRadius::same(18), theme::mix(Color32::TRANSPARENT, p.primary, 0.16));
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let c = if enabled { p.text } else { p.text_muted };
    let st = Stroke::new(1.7_f32, c);
    let r = Rect::from_center_size(rect.center(), Vec2::new(20.0, 14.0));
    match kind {
        "rect" => {
            painter.rect_stroke(r, CornerRadius::ZERO, st, StrokeKind::Middle);
        }
        "rrect" => {
            painter.rect_stroke(r, CornerRadius::same(4), st, StrokeKind::Middle);
        }
        "ellipse" => {
            let pts: Vec<Pos2> = (0..40).map(|k| {
                let a = k as f32 / 40.0 * std::f32::consts::TAU;
                r.center() + Vec2::new(a.cos() * 10.0, a.sin() * 7.5)
            }).collect();
            painter.add(Shape::closed_line(pts, st));
        }
        "triangle" => {
            painter.add(Shape::closed_line(vec![egui::pos2(r.center().x, r.top() - 1.0), r.right_bottom(), r.left_bottom()], st));
        }
        "line" => {
            painter.line_segment([r.left_bottom(), r.right_top()], st);
        }
        _ => {
            let (a, b) = (r.left_center(), r.right_center());
            painter.line_segment([a, b], st);
            painter.line_segment([b, b + Vec2::new(-6.0, -5.0)], st);
            painter.line_segment([b, b + Vec2::new(-6.0, 5.0)], st);
        }
    }
    resp
}
