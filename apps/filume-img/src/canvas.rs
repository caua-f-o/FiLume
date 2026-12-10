//! Área da imagem do FiIMG: carrega em segundo plano (a atual primeiro, as
//! vizinhas logo depois), mostra ajustada à janela, com zoom pela roda ou
//! pinça em volta do ponteiro, arrastar, girar, animações (GIF/WebP/APNG) e a
//! barra flutuante que some sozinha. Usada tanto pela visualização simples
//! quanto pelo FiIMG completo.

use egui::{Align2, Color32, CornerRadius, Key, Pos2, Rect, RichText, Sense, Vec2};
use filume_core::photo::{self, Exif};
use filume_ui::widgets;
use filume_ui::{icons, theme::font, theme::font_semibold};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

/// Fundo atrás da foto (escuro, como o do vídeo e o do PDF).
pub const BACKDROP: Color32 = Color32::from_rgb(30, 30, 33);
/// Zoom máximo, em relação ao tamanho real (32 = 3200%).
const MAX_REAL: f32 = 32.0;

/// Imagem pronta para desenhar.
pub struct Shown {
    /// Um quadro ou vários (animação), com a duração de cada um.
    frames: Vec<(egui::TextureHandle, u32)>,
    /// Dimensões originais (já com a rotação do EXIF).
    pub width: u32,
    pub height: u32,
    pub format: String,
    pub label: String,
    pub note: Option<String>,
    pub exif: Option<Exif>,
    pub has_alpha: bool,
    pub file_size: u64,
    /// SVG: pode ser ampliado além do tamanho "real" sem perder nitidez.
    pub vector: bool,
}

impl Shown {
    pub fn animated(&self) -> bool {
        self.frames.len() > 1
    }
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }
}

enum Slot {
    Loading,
    Ready(Box<Shown>),
    Failed(String),
}

/// O que o carregador devolve (já convertido para textura, fora da thread da tela).
struct Decoded {
    path: PathBuf,
    result: Result<Meta, String>,
}

struct Meta {
    frames: Vec<(egui::ColorImage, u32)>,
    width: u32,
    height: u32,
    format: String,
    label: String,
    note: Option<String>,
    exif: Option<Exif>,
    has_alpha: bool,
    file_size: u64,
}

/// Ação pedida pela área da imagem para quem a contém.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    ToggleFullscreen,
    ExitFullscreen,
    Copy,
    ShowInFolder,
}

pub struct Gallery {
    /// Imagens da pasta (ordem natural de nome) e a posição da atual.
    pub files: Vec<PathBuf>,
    pub cur: usize,
    cache: HashMap<PathBuf, Slot>,
    req_tx: Sender<PathBuf>,
    rx: Receiver<Decoded>,
    dir_rx: Option<Receiver<Vec<PathBuf>>>,
    /// Pontos por pixel da imagem; None = ajustada à área.
    zoom: Option<f32>,
    pan: Vec2,
    /// Giro só da visualização, em quartos de volta no sentido horário.
    pub rot: u8,
    /// Último fator de escala usado (para o rótulo de zoom e o zoom pelo teclado).
    last_scale: f32,
    last_fit: f32,
    last_area: Rect,
    anim_frame: usize,
    anim_next: f64,
    last_activity: f64,
    last_pointer: Option<Pos2>,
    /// Ampliar imagens pequenas até caber na área.
    pub upscale: bool,
}

impl Gallery {
    pub fn new(ctx: &egui::Context, path: PathBuf) -> Gallery {
        let (req_tx, req_rx) = channel::<PathBuf>();
        let (tx, rx) = channel::<Decoded>();
        let max_side = (ctx.input(|i| i.max_texture_side) as u32).clamp(2048, 8192);
        {
            let ctx = ctx.clone();
            std::thread::spawn(move || worker(req_rx, tx, ctx, max_side));
        }
        // as outras imagens da pasta são listadas em segundo plano
        let (dtx, drx) = channel();
        {
            let (p, ctx) = (path.clone(), ctx.clone());
            std::thread::spawn(move || {
                let v = photo::siblings(&p);
                let _ = dtx.send(v);
                ctx.request_repaint();
            });
        }
        let mut g = Gallery {
            files: vec![path.clone()],
            cur: 0,
            cache: HashMap::new(),
            req_tx,
            rx,
            dir_rx: Some(drx),
            zoom: None,
            pan: Vec2::ZERO,
            rot: 0,
            last_scale: 1.0,
            last_fit: 1.0,
            last_area: Rect::NOTHING,
            anim_frame: 0,
            anim_next: 0.0,
            last_activity: 0.0,
            last_pointer: None,
            upscale: filume_core::settings::get_bool("img.upscale", false),
        };
        g.request(&path);
        g
    }

    pub fn path(&self) -> &Path {
        &self.files[self.cur]
    }

    pub fn name(&self) -> String {
        self.path().file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }

    pub fn shown(&self) -> Option<&Shown> {
        match self.cache.get(self.path()) {
            Some(Slot::Ready(s)) => Some(s),
            _ => None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self.cache.get(self.path()) {
            Some(Slot::Failed(e)) => Some(e),
            _ => None,
        }
    }

    fn request(&mut self, p: &Path) {
        if !self.cache.contains_key(p) {
            self.cache.insert(p.to_path_buf(), Slot::Loading);
            let _ = self.req_tx.send(p.to_path_buf());
        }
    }

    /// Recebe imagens prontas e a lista da pasta.
    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.dir_rx {
            if let Ok(v) = rx.try_recv() {
                let here = self.path().to_path_buf();
                if !v.is_empty() {
                    self.cur = v.iter().position(|p| *p == here).unwrap_or(0);
                    self.files = v;
                }
                self.dir_rx = None;
            }
        }
        while let Ok(d) = self.rx.try_recv() {
            let slot = match d.result {
                Ok(m) => {
                    let vector = m.format == "SVG";
                    let opts = egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
                    let frames = m
                        .frames
                        .into_iter()
                        .enumerate()
                        .map(|(i, (ci, ms))| (ctx.load_texture(format!("img-{}-{i}", d.path.display()), ci, opts), ms))
                        .collect();
                    Slot::Ready(Box::new(Shown {
                        frames,
                        width: m.width,
                        height: m.height,
                        format: m.format,
                        label: m.label,
                        note: m.note,
                        exif: m.exif,
                        has_alpha: m.has_alpha,
                        file_size: m.file_size,
                        vector,
                    }))
                }
                Err(e) => Slot::Failed(e),
            };
            if self.cache.contains_key(&d.path) {
                self.cache.insert(d.path, slot);
            }
        }
        // a atual pronta: prepara as vizinhas; libera as distantes
        if !matches!(self.cache.get(self.path()), Some(Slot::Loading)) {
            let n = self.files.len();
            if n > 1 {
                let next = self.files[(self.cur + 1) % n].clone();
                let prev = self.files[(self.cur + n - 1) % n].clone();
                self.request(&next);
                self.request(&prev);
            }
        }
        let keep: Vec<PathBuf> = {
            let n = self.files.len();
            [self.cur, (self.cur + 1) % n, (self.cur + n - 1) % n].iter().map(|&i| self.files[i].clone()).collect()
        };
        self.cache.retain(|p, _| keep.contains(p));
    }

    /// Vai para a imagem `i` da pasta.
    pub fn go(&mut self, i: usize) {
        if i >= self.files.len() || i == self.cur {
            return;
        }
        self.cur = i;
        self.zoom = None;
        self.pan = Vec2::ZERO;
        self.rot = 0;
        self.anim_frame = 0;
        self.anim_next = 0.0;
        let p = self.files[i].clone();
        self.request(&p);
    }

    pub fn next(&mut self) {
        let n = self.files.len();
        if n > 1 {
            self.go((self.cur + 1) % n);
        }
    }

    pub fn prev(&mut self) {
        let n = self.files.len();
        if n > 1 {
            self.go((self.cur + n - 1) % n);
        }
    }

    /// Troca para outro arquivo (aberto pelo usuário): lista a pasta dele.
    pub fn open(&mut self, ctx: &egui::Context, path: PathBuf) {
        if let Some(i) = self.files.iter().position(|p| *p == path) {
            self.go(i);
            return;
        }
        *self = Gallery::new(ctx, path);
    }

    pub fn rotate(&mut self, cw: bool) {
        self.rot = (self.rot + if cw { 1 } else { 3 }) % 4;
        self.pan = Vec2::ZERO;
    }

    pub fn fit(&mut self) {
        self.zoom = None;
        self.pan = Vec2::ZERO;
    }

    pub fn is_fit(&self) -> bool {
        self.zoom.is_none()
    }

    /// Parte visível da imagem, em frações dela (sem o giro da visualização):
    /// (centro x, centro y, largura visível, altura visível).
    pub fn view_region(&self) -> (f32, f32, f32, f32) {
        let Some(Slot::Ready(s)) = self.cache.get(self.path()) else { return (0.5, 0.5, 1.0, 1.0) };
        let (w, h) = (s.width.max(1) as f32, s.height.max(1) as f32);
        let sc = self.last_scale.max(1e-6);
        // deslocamento do centro da vista ao centro da imagem, desfeito o giro
        let d = -self.pan;
        let (dx, dy) = match self.rot % 4 {
            0 => (d.x, d.y),
            1 => (d.y, -d.x),
            2 => (-d.x, -d.y),
            _ => (-d.y, d.x),
        };
        let a = self.last_area.size();
        let (aw, ah) = if self.rot % 2 == 1 { (a.y, a.x) } else { (a.x, a.y) };
        ((0.5 + dx / (w * sc)).clamp(0.0, 1.0), (0.5 + dy / (h * sc)).clamp(0.0, 1.0), (aw / (w * sc)).min(1.0), (ah / (h * sc)).min(1.0))
    }

    /// Zoom em relação ao tamanho real (1 = 100%).
    pub fn zoom_percent(&self, ppp: f32) -> f32 {
        self.last_scale * ppp * 100.0
    }

    /// Zoom pelo teclado/botões: em volta do centro.
    pub fn zoom_by(&mut self, factor: f32, ppp: f32) {
        let c = self.last_area.center();
        self.zoom_at(self.last_scale * factor, c, ppp);
    }

    /// Tamanho real (100%).
    pub fn actual_size(&mut self, ppp: f32) {
        let c = self.last_area.center();
        self.zoom_at(1.0 / ppp, c, ppp);
    }

    fn zoom_at(&mut self, new_scale: f32, at: Pos2, ppp: f32) {
        if !self.last_area.is_positive() {
            return;
        }
        let min = (self.last_fit * 0.5).min(0.05 / ppp);
        let new_scale = new_scale.clamp(min, MAX_REAL / ppp);
        // abaixo do ajuste não há o que arrastar: volta ao ajuste
        if new_scale <= self.last_fit * 1.001 && self.last_scale > new_scale {
            self.fit();
            return;
        }
        let old = self.last_scale.max(1e-6);
        let c = self.last_area.center();
        let rel = at - c;
        self.pan = rel - (rel - self.pan) * (new_scale / old);
        self.zoom = Some(new_scale);
        self.last_scale = new_scale;
    }

    /// Atalhos que valem nos dois modos.
    pub fn keys(&mut self, ctx: &egui::Context) -> Option<Act> {
        if ctx.wants_keyboard_input() {
            return None;
        }
        let ppp = ctx.pixels_per_point();
        let events: Vec<(Key, egui::Modifiers)> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                    _ => None,
                })
                .collect()
        });
        let mut act = None;
        for (k, m) in events {
            let cmd = m.command;
            match k {
                Key::ArrowRight | Key::PageDown | Key::Space if !cmd => self.next(),
                Key::ArrowLeft | Key::PageUp | Key::Backspace if !cmd => self.prev(),
                Key::Home => self.go(0),
                Key::End => self.go(self.files.len().saturating_sub(1)),
                Key::Plus | Key::Equals => self.zoom_by(1.25, ppp),
                Key::Minus => self.zoom_by(1.0 / 1.25, ppp),
                Key::Num0 => self.fit(),
                Key::Num1 if !cmd => self.actual_size(ppp),
                Key::R if !cmd => self.rotate(!m.shift),
                Key::L if !cmd => self.rotate(false),
                Key::F11 | Key::F if !cmd => act = Some(Act::ToggleFullscreen),
                Key::Enter if m.alt => act = Some(Act::ToggleFullscreen),
                Key::Escape => act = Some(Act::ExitFullscreen),
                Key::C if cmd => act = Some(Act::Copy),
                _ => {}
            }
        }
        act
    }

    /// Desenha a imagem em `area`. `radius` = cantos do fundo (0 em tela cheia).
    pub fn show(&mut self, ui: &mut egui::Ui, area: Rect, radius: u8, fullscreen: bool) -> Option<Act> {
        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point();
        let painter = ui.painter_at(area);
        let bg = if fullscreen { Color32::BLACK } else { BACKDROP };
        painter.rect_filled(area, CornerRadius::same(radius), bg);
        let resp = ui.interact(area, ui.id().with("img-canvas"), Sense::click_and_drag());
        let mut act = None;
        let inner = if fullscreen { area } else { area.shrink(10.0) };
        self.last_area = inner;
        let now = ctx.input(|i| i.time);

        match self.cache.get(self.path()) {
            Some(Slot::Ready(_)) => {}
            Some(Slot::Failed(e)) => {
                let e = e.clone();
                note(&painter, area.center(), icons::WARNING_CIRCLE, "Não foi possível abrir a imagem", &e);
                self.nav_arrows(ui, area, now);
                self.controls(&ctx, area, now, fullscreen, &mut act);
                return act;
            }
            _ => {
                widgets::paint_loading(&painter, area.center(), 52.0, Color32::from_white_alpha(18), Color32::WHITE, now as f32);
                ctx.request_repaint();
                return act;
            }
        }
        let (w, h, vector, has_alpha, delays, tex_ids) = {
            let Some(Slot::Ready(s)) = self.cache.get(self.path()) else { return act };
            (
                s.width.max(1) as f32,
                s.height.max(1) as f32,
                s.vector,
                s.has_alpha,
                s.frames.iter().map(|f| f.1).collect::<Vec<u32>>(),
                s.frames.iter().map(|f| f.0.id()).collect::<Vec<egui::TextureId>>(),
            )
        };
        // dimensões na tela (com o giro da visualização)
        let (rw, rh) = if self.rot % 2 == 1 { (h, w) } else { (w, h) };
        let mut fit = (inner.width() / rw).min(inner.height() / rh);
        if !(self.upscale || vector) {
            fit = fit.min(1.0 / ppp);
        }
        self.last_fit = fit;
        let scale = self.zoom.unwrap_or(fit);
        self.last_scale = scale;
        let disp = Vec2::new(rw * scale, rh * scale);
        // limita o arrasto: a imagem não some da área
        let lim = ((disp - inner.size()) / 2.0).max(Vec2::ZERO);
        self.pan = self.pan.clamp(-lim, lim);
        let center = inner.center() + self.pan;
        let shown_rect = Rect::from_center_size(center, disp);

        // xadrez atrás de imagens transparentes
        if has_alpha {
            checker(&painter, shown_rect.intersect(area));
        }
        // quadro atual (animações avançam pelo relógio)
        let n = tex_ids.len();
        if n > 1 {
            if self.anim_next == 0.0 {
                self.anim_next = now + delays[0] as f64 / 1000.0;
            }
            while now >= self.anim_next {
                self.anim_frame = (self.anim_frame + 1) % n;
                self.anim_next += delays[self.anim_frame].max(20) as f64 / 1000.0;
                if self.anim_next < now - 1.0 {
                    self.anim_next = now; // a janela ficou parada: não corre atrás
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((self.anim_next - now).max(0.005)));
        }
        let tex = tex_ids[self.anim_frame.min(n - 1)];
        let mut mesh = egui::Mesh::with_texture(tex);
        mesh.add_rect_with_uv(Rect::from_center_size(center, Vec2::new(w * scale, h * scale)), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        if self.rot != 0 {
            mesh.rotate(egui::emath::Rot2::from_angle(self.rot as f32 * std::f32::consts::FRAC_PI_2), center);
        }
        painter.add(egui::Shape::mesh(mesh));

        // interação: roda/pinça = zoom no ponteiro; arrastar = mover; duplo clique = 100%/ajustar
        let draggable = disp.x > inner.width() + 0.5 || disp.y > inner.height() + 0.5;
        if resp.hovered() {
            let (scroll, pinch, pointer) = ctx.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta(), i.pointer.hover_pos()));
            let factor = (scroll * 0.0022).exp() * pinch;
            if (factor - 1.0).abs() > 1e-4 {
                let at = pointer.unwrap_or(inner.center());
                self.zoom_at(scale * factor, at, ppp);
            }
            if draggable {
                ctx.set_cursor_icon(if resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
            }
        }
        if resp.dragged_by(egui::PointerButton::Primary) && draggable {
            self.pan += resp.drag_delta();
        }
        if resp.double_clicked() {
            if self.zoom.is_none() {
                let at = resp.interact_pointer_pos().unwrap_or(inner.center());
                let target = if (fit - 1.0 / ppp).abs() < 1e-3 { 2.0 / ppp } else { 1.0 / ppp };
                self.zoom_at(target, at, ppp);
            } else {
                self.fit();
            }
        }
        resp.context_menu(|ui| {
            ui.set_min_width(220.0);
            if widgets::menu_item(ui, icons::COPY, "Copiar imagem").clicked() {
                act = Some(Act::Copy);
                ui.close();
            }
            if widgets::menu_item(ui, icons::FOLDER_OPEN, "Mostrar na pasta").clicked() {
                act = Some(Act::ShowInFolder);
                ui.close();
            }
            ui.separator();
            if widgets::menu_item(ui, icons::ARROW_CLOCKWISE, "Girar à direita (R)").clicked() {
                self.rotate(true);
                ui.close();
            }
            if widgets::menu_item(ui, icons::ARROW_COUNTER_CLOCKWISE, "Girar à esquerda (L)").clicked() {
                self.rotate(false);
                ui.close();
            }
            let fs = if fullscreen { "Sair da tela cheia (F11)" } else { "Tela cheia (F11)" };
            if widgets::menu_item(ui, if fullscreen { icons::FULLSCREEN_EXIT } else { icons::FULLSCREEN }, fs).clicked() {
                act = Some(Act::ToggleFullscreen);
                ui.close();
            }
        });
        self.nav_arrows(ui, area, now);
        self.controls(&ctx, area, now, fullscreen, &mut act);
        act
    }

    /// Setas grandes nas laterais (anterior/próxima), quando o ponteiro chega perto.
    fn nav_arrows(&mut self, ui: &mut egui::Ui, area: Rect, _now: f64) {
        if self.files.len() < 2 {
            return;
        }
        let pointer = ui.ctx().input(|i| i.pointer.hover_pos());
        for (left, icon, tip) in [(true, icons::CARET_LEFT, "Anterior (←)"), (false, icons::CARET_RIGHT, "Próxima (→)")] {
            let c = if left { Pos2::new(area.left() + 40.0, area.center().y) } else { Pos2::new(area.right() - 40.0, area.center().y) };
            let zone = Rect::from_center_size(c, Vec2::new(120.0, area.height() * 0.6));
            let near = pointer.is_some_and(|p| zone.contains(p));
            let id = ui.id().with(("nav", left));
            let t = ui.ctx().animate_bool_with_time(id, near, 0.15);
            if t <= 0.01 {
                continue;
            }
            let r = Rect::from_center_size(c, Vec2::splat(48.0));
            let resp = ui.interact(r, id.with("btn"), Sense::click()).on_hover_text(tip);
            let hover = resp.hovered();
            let p = ui.painter();
            p.circle_filled(c, 24.0, Color32::from_black_alpha(((if hover { 200.0 } else { 140.0 }) * t) as u8));
            p.text(c, Align2::CENTER_CENTER, icon, font(24.0), Color32::from_white_alpha((255.0 * t) as u8));
            if resp.clicked() {
                if left {
                    self.prev();
                } else {
                    self.next();
                }
            }
        }
    }

    /// Barra flutuante: anterior/próxima, zoom, girar e tela cheia. Aparece
    /// quando o ponteiro se move e some sozinha.
    fn controls(&mut self, ctx: &egui::Context, area: Rect, now: f64, fullscreen: bool, act: &mut Option<Act>) {
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        if pointer != self.last_pointer {
            if pointer.is_some_and(|p| area.contains(p)) {
                self.last_activity = now;
            }
            self.last_pointer = pointer;
        }
        let multi = self.files.len() > 1;
        let bar_w: f32 = if multi { 520.0 } else { 380.0 };
        let bar = Rect::from_center_size(Pos2::new(area.center().x, area.bottom() - 40.0), Vec2::new(bar_w.min(area.width() - 16.0), 48.0));
        let hovering = pointer.is_some_and(|p| bar.expand(12.0).contains(p));
        let idle = now - self.last_activity;
        let visible = hovering || idle < 2.5 || (self.last_activity == 0.0 && now < 3.0);
        let t = ctx.animate_bool_with_time(egui::Id::new("img-bar"), visible, 0.18);
        if visible && !hovering {
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
        if t <= 0.01 {
            return;
        }
        let ppp = ctx.pixels_per_point();
        egui::Area::new(egui::Id::new("img-bar-area")).order(egui::Order::Foreground).fixed_pos(bar.min).show(ctx, |ui| {
            ui.set_opacity(t);
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(20, 20, 22, 225))
                .corner_radius(CornerRadius::same(24))
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_min_size(bar.size() - Vec2::new(20.0, 12.0));
                    ui.visuals_mut().override_text_color = Some(Color32::WHITE);
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let white = Some(Color32::WHITE);
                        if multi {
                            if widgets::icon_button_sized(ui, icons::CARET_LEFT, "Anterior (←)", 34.0, white).clicked() {
                                self.prev();
                            }
                            let n = self.files.len();
                            ui.add_sized(
                                [70.0, 34.0],
                                egui::Label::new(RichText::new(format!("{} / {n}", self.cur + 1)).font(font_semibold(13.5)).color(Color32::WHITE)),
                            );
                            if widgets::icon_button_sized(ui, icons::CARET_RIGHT, "Próxima (→)", 34.0, white).clicked() {
                                self.next();
                            }
                            sep(ui);
                        }
                        if widgets::icon_button_sized(ui, icons::MAGNIFYING_GLASS_MINUS, "Diminuir (-)", 34.0, white).clicked() {
                            self.zoom_by(1.0 / 1.25, ppp);
                        }
                        let pct = self.zoom_percent(ppp);
                        let r = ui.add_sized(
                            [54.0, 34.0],
                            egui::Label::new(RichText::new(format!("{pct:.0}%")).font(font(13.0)).color(Color32::from_white_alpha(210))).sense(Sense::click()),
                        );
                        if r.on_hover_text("Tamanho real (1)").clicked() {
                            self.actual_size(ppp);
                        }
                        if widgets::icon_button_sized(ui, icons::MAGNIFYING_GLASS_PLUS, "Aumentar (+)", 34.0, white).clicked() {
                            self.zoom_by(1.25, ppp);
                        }
                        let fit_col = if self.is_fit() { Some(Color32::from_rgb(140, 200, 255)) } else { white };
                        if widgets::icon_button_sized(ui, icons::ASPECT_RATIO, "Ajustar à janela (0)", 34.0, fit_col).clicked() {
                            self.fit();
                        }
                        sep(ui);
                        if widgets::icon_button_sized(ui, icons::ARROW_COUNTER_CLOCKWISE, "Girar à esquerda (L)", 34.0, white).clicked() {
                            self.rotate(false);
                        }
                        if widgets::icon_button_sized(ui, icons::ARROW_CLOCKWISE, "Girar à direita (R)", 34.0, white).clicked() {
                            self.rotate(true);
                        }
                        sep(ui);
                        let (ic, tip) = if fullscreen { (icons::FULLSCREEN_EXIT, "Sair da tela cheia (F11 ou Esc)") } else { (icons::FULLSCREEN, "Tela cheia (F11)") };
                        if widgets::icon_button_sized(ui, ic, tip, 34.0, white).clicked() {
                            *act = Some(Act::ToggleFullscreen);
                        }
                    });
                });
        });
    }
}

fn sep(ui: &mut egui::Ui) {
    ui.add_space(6.0);
    ui.add(egui::Separator::default().vertical().spacing(6.0));
    ui.add_space(6.0);
}

fn note(painter: &egui::Painter, c: Pos2, icon: &str, title: &str, sub: &str) {
    painter.text(c - Vec2::new(0.0, 42.0), Align2::CENTER_CENTER, icon, font(40.0), Color32::from_white_alpha(170));
    painter.text(c, Align2::CENTER_CENTER, title, font_semibold(17.0), Color32::WHITE);
    // quebra a explicação em linhas de até ~70 caracteres
    let galley = painter.layout(sub.to_string(), font(13.0), Color32::from_white_alpha(170), 520.0);
    let pos = c + Vec2::new(-galley.size().x / 2.0, 18.0);
    painter.galley(pos, galley, Color32::WHITE);
}

/// Xadrez cinza (transparência), em casas de 10 pontos.
fn checker(painter: &egui::Painter, r: Rect) {
    if !r.is_positive() {
        return;
    }
    painter.rect_filled(r, 0.0, Color32::from_gray(204));
    let cell = 10.0;
    let (x0, y0) = ((r.left() / cell).floor() as i64, (r.top() / cell).floor() as i64);
    let (x1, y1) = ((r.right() / cell).ceil() as i64, (r.bottom() / cell).ceil() as i64);
    if (x1 - x0) * (y1 - y0) > 40_000 {
        return;
    }
    let mut mesh = egui::Mesh::default();
    for y in y0..y1 {
        for x in x0..x1 {
            if (x + y) % 2 == 0 {
                let c = Rect::from_min_size(Pos2::new(x as f32 * cell, y as f32 * cell), Vec2::splat(cell)).intersect(r);
                if c.is_positive() {
                    mesh.add_colored_rect(c, Color32::from_gray(160));
                }
            }
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Carregador: atende primeiro o pedido mais recente (a imagem que está na tela).
fn worker(rx: Receiver<PathBuf>, tx: Sender<Decoded>, ctx: egui::Context, max_side: u32) {
    while let Ok(first) = rx.recv() {
        let mut queue = vec![first];
        queue.extend(rx.try_iter());
        while let Some(path) = queue.pop() {
            let t = std::time::Instant::now();
            let result = photo::load(&path, max_side).map(|ph| {
                let label = filume_core::detect(&path).map(|i| i.label).unwrap_or_default();
                let file_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                Meta {
                    frames: ph
                        .frames
                        .into_iter()
                        .map(|f| (egui::ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.rgba), f.delay_ms))
                        .collect(),
                    width: ph.width,
                    height: ph.height,
                    format: ph.format,
                    label,
                    note: ph.note,
                    exif: ph.exif,
                    has_alpha: ph.has_alpha,
                    file_size,
                }
            });
            filume_core::perf::mark(&format!("FiIMG: imagem pronta em {} ms", t.elapsed().as_millis()));
            if tx.send(Decoded { path, result }).is_err() {
                return;
            }
            ctx.request_repaint();
            queue.extend(rx.try_iter());
        }
    }
}
