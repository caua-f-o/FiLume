//! Visualização rápida de PDF: o que aparece quando um PDF é aberto pelo
//! Explorador ("Abrir com", duplo clique) ou pela central. Só lê e desenha as
//! páginas visíveis, sob demanda; não prepara bandeja, miniaturas, texto,
//! impressoras, NAPS2 nem ferramentas. "Abrir no FiPDF" troca para o
//! aplicativo completo na mesma janela, na mesma página.

use egui::{Align, Align2, Color32, CornerRadius, Key, Layout, Pos2, Rect, RichText, Vec2};
use filume_core::{self as core, PdfDoc};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{chrome, icons, theme, theme::font, theme::font_semibold};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

const CAPTION_H: f32 = 56.0;
const GAP: f32 = 14.0;
/// Fundo do documento (escuro, como o do vídeo).
const BACKDROP: Color32 = Color32::from_rgb(38, 38, 42);
const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 5.0;
/// Páginas mantidas na memória além das visíveis.
const KEEP: usize = 4;

enum DocState {
    Loading,
    Ready { sizes: Vec<(f32, f32)>, form: bool },
    Locked,
    Failed(String),
}

enum Msg {
    Opened(Result<(Arc<PdfDoc>, Vec<(f32, f32)>), (bool, String)>),
    Page { index: usize, width: u32, image: Result<egui::ColorImage, String> },
}

pub struct PdfViewer {
    pub path: PathBuf,
    name: String,
    state: DocState,
    logo: Option<egui::TextureHandle>,
    /// 1.0 = página na largura da janela (até um limite confortável).
    zoom: f32,
    pages: HashMap<usize, (u32, egui::TextureHandle)>,
    failed: HashSet<usize>,
    pending: HashSet<(usize, u32)>,
    render_tx: Option<Sender<(usize, u32)>>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    current: usize,
    jump: Option<usize>,
    /// Pedido para trocar para o FiPDF completo.
    pub open_full: bool,
    /// …já na ferramenta Preencher e destacar.
    pub open_annot: bool,
    /// Último movimento do ponteiro (a barra flutuante some depois de um tempo).
    last_activity: f64,
    last_pointer: Option<Pos2>,
}

impl PdfViewer {
    pub fn new(ctx: &egui::Context, path: PathBuf) -> PdfViewer {
        let (tx, rx) = channel();
        let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        // abre em segundo plano: a janela aparece na hora
        {
            let (tx, path, ctx) = (tx.clone(), path.clone(), ctx.clone());
            std::thread::spawn(move || {
                let r = core::perf::timed("carregar PDFium", core::pdf_init)
                    .map_err(|e| (false, format!("Motor PDF indisponível: {e}")))
                    .and_then(|_| {
                        core::perf::timed("abrir o PDF", || PdfDoc::open(&path, None)).map_err(|e| (e.needs_password, e.message))
                    })
                    .map(|doc| {
                        let sizes = (0..doc.page_count()).map(|i| doc.page_size(i).map(|(w, h)| (w as f32, h as f32)).unwrap_or((612.0, 792.0))).collect();
                        (Arc::new(doc), sizes)
                    });
                let _ = tx.send(Msg::Opened(r));
                ctx.request_repaint();
            });
        }
        core::recents::add(&path, "filume.pdf", core::Kind::Pdf);
        PdfViewer {
            path,
            name,
            state: DocState::Loading,
            logo: filume_ui::texture_from_png(ctx, "logo-pdf", filume_ui::LOGO_PDF_PNG),
            zoom: 1.0,
            pages: HashMap::new(),
            failed: HashSet::new(),
            pending: HashSet::new(),
            render_tx: None,
            tx,
            rx,
            current: 0,
            jump: None,
            open_full: false,
            open_annot: false,
            last_activity: 0.0,
            last_pointer: None,
        }
    }

    /// Página exibida (0 = primeira), para o FiPDF completo abrir no mesmo lugar.
    pub fn current_page(&self) -> usize {
        self.current
    }

    fn page_count(&self) -> usize {
        match &self.state {
            DocState::Ready { sizes, .. } => sizes.len(),
            _ => 0,
        }
    }

    fn start_renderer(&mut self, doc: Arc<PdfDoc>, ctx: &egui::Context) {
        let (rtx, rrx) = channel::<(usize, u32)>();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            while let Ok(first) = rrx.recv() {
                // atende primeiro o pedido mais recente (a página que está na tela)
                let mut queue = vec![first];
                queue.extend(rrx.try_iter());
                while let Some((index, width)) = queue.pop() {
                    let image = doc
                        .render(index, width, width.saturating_mul(8))
                        .map(|img| egui::ColorImage::from_rgba_unmultiplied(img.size(), img.pixels()));
                    if tx.send(Msg::Page { index, width, image }).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                    queue.extend(rrx.try_iter());
                }
            }
        });
        self.render_tx = Some(rtx);
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Opened(Ok((doc, sizes))) => {
                    if sizes.is_empty() {
                        self.state = DocState::Failed("O PDF não tem páginas.".into());
                        continue;
                    }
                    self.start_renderer(doc.clone(), ctx);
                    self.state = DocState::Ready { sizes, form: doc.has_form() };
                }
                Msg::Opened(Err((true, _))) => self.state = DocState::Locked,
                Msg::Opened(Err((false, e))) => self.state = DocState::Failed(e),
                Msg::Page { index, width, image } => {
                    self.pending.remove(&(index, width));
                    match image {
                        Ok(ci) => {
                            let tex = ctx.load_texture(format!("vpage-{index}"), ci, egui::TextureOptions::LINEAR);
                            self.pages.insert(index, (width, tex));
                        }
                        Err(_) => {
                            self.failed.insert(index);
                        }
                    }
                }
            }
        }
    }

    fn set_zoom(&mut self, z: f32) {
        let z = z.clamp(MIN_ZOOM, MAX_ZOOM);
        if (z - self.zoom).abs() > 1e-4 {
            self.zoom = z;
            // mantém a página atual no topo depois do novo tamanho
            self.jump = Some(self.current);
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let n = self.page_count();
        if n == 0 || ctx.wants_keyboard_input() {
            return;
        }
        let (zoom_delta, keys) = ctx.input(|i| {
            let mut keys = Vec::new();
            for e in &i.events {
                if let egui::Event::Key { key, pressed: true, modifiers, .. } = e {
                    keys.push((*key, *modifiers));
                }
            }
            (i.zoom_delta(), keys)
        });
        if (zoom_delta - 1.0).abs() > 1e-3 {
            self.set_zoom(self.zoom * zoom_delta);
        }
        for (k, m) in keys {
            let cmd = m.command;
            match k {
                Key::PageDown | Key::ArrowRight if !cmd => self.jump = Some((self.current + 1).min(n - 1)),
                Key::PageUp | Key::ArrowLeft if !cmd => self.jump = Some(self.current.saturating_sub(1)),
                Key::Home => self.jump = Some(0),
                Key::End => self.jump = Some(n - 1),
                Key::Plus | Key::Equals if cmd => self.set_zoom(self.zoom * 1.2),
                Key::Minus if cmd => self.set_zoom(self.zoom / 1.2),
                Key::Num0 if cmd => self.set_zoom(1.0),
                _ => {}
            }
        }
    }

    pub fn update(&mut self, ctx: &egui::Context) {
        static FIRST_FRAME: std::sync::Once = std::sync::Once::new();
        FIRST_FRAME.call_once(|| core::perf::mark("visualização: primeiro quadro"));
        chrome::frame(ctx);
        chrome::paint_background(ctx);
        self.receive(ctx);
        self.shortcuts(ctx);
        let p = theme::palette(ctx);
        let clear = egui::Frame::new().fill(Color32::TRANSPARENT);
        egui::TopBottomPanel::top("vcaption").exact_height(CAPTION_H).show_separator_line(false).frame(clear).show(ctx, |ui| self.caption(ui, &p));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 12, right: 12, top: 0, bottom: 12 }))
            .show(ctx, |ui| {
                // fundo escuro como o do vídeo: só o documento em destaque
                let area = ui.max_rect();
                egui::Frame::new().fill(BACKDROP).corner_radius(CornerRadius::same(24)).inner_margin(egui::Margin::symmetric(4, 0)).show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    match &self.state {
                        DocState::Ready { .. } => self.pages_view(ui),
                        DocState::Loading => {
                            center_note(ui, None, "Abrindo o PDF…", "");
                        }
                        DocState::Locked => {
                            if center_note(ui, Some(icons::LOCK), "Este PDF é protegido por senha", "Abra no FiPDF para digitar a senha.") {
                                self.open_full = true;
                            }
                        }
                        DocState::Failed(e) => {
                            let e = e.clone();
                            center_note(ui, Some(icons::WARNING_CIRCLE), "Não foi possível abrir o PDF", &e);
                        }
                    }
                });
                if self.page_count() > 0 {
                    self.controls(ctx, area);
                }
            });
        let title = format!("{} — FiPDF", self.name);
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
    }

    fn caption(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let full = ui.max_rect();
        chrome::drag_region(ui, full, "vcaption");
        let mut right = ui.new_child(egui::UiBuilder::new().max_rect(full).layout(Layout::right_to_left(Align::Min)));
        right.add_space(4.0);
        chrome::caption_buttons(&mut right);
        right.add_space(8.0);
        right.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if widgets::button_small(ui, BtnKind::Filled, Some(icons::APP_WINDOW), "Abrir no FiPDF")
                .on_hover_text("Organizar páginas, editar, comprimir, dividir, imprimir e as outras ferramentas")
                .clicked()
            {
                self.open_full = true;
            }
            let form = matches!(&self.state, DocState::Ready { form: true, .. });
            let label = if form { "Preencher formulário" } else { "Destacar" };
            if matches!(self.state, DocState::Ready { .. })
                && widgets::button_small(ui, BtnKind::Tonal, Some(icons::HIGHLIGHT), label)
                    .on_hover_text("Preencher campos, escrever, usar marca-texto, setas e desenhos")
                    .clicked()
            {
                self.open_full = true;
                self.open_annot = true;
            }
        });
        let left = Rect::from_min_max(full.min + Vec2::new(16.0, 0.0), Pos2::new(full.center().x, full.bottom()));
        let mut l = ui.new_child(egui::UiBuilder::new().max_rect(left).layout(Layout::left_to_right(Align::Center)));
        if let Some(t) = &self.logo {
            l.add(egui::Image::new((t.id(), Vec2::splat(28.0))));
        }
        l.add_space(6.0);
        l.label(RichText::new("FiPDF").font(font_semibold(15.0)));
        l.add_space(10.0);
        l.label(RichText::new(icons::CARET_RIGHT).font(font(14.0)).color(p.text_muted));
        l.add(egui::Label::new(RichText::new(&self.name).font(font(14.0)).color(p.text_muted)).truncate()).on_hover_text(self.path.display().to_string());
    }

    /// Barra flutuante (página e zoom) sobre o documento, como os controles do
    /// vídeo: aparece quando o ponteiro se move e some sozinha.
    fn controls(&mut self, ctx: &egui::Context, area: Rect) {
        let now = ctx.input(|i| i.time);
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        if pointer != self.last_pointer {
            if pointer.is_some_and(|p| area.contains(p)) {
                self.last_activity = now;
            }
            self.last_pointer = pointer;
        }
        let bar = Rect::from_center_size(Pos2::new(area.center().x, area.bottom() - 40.0), Vec2::new(372.0, 48.0));
        let hovering = pointer.is_some_and(|p| bar.expand(12.0).contains(p));
        let idle = now - self.last_activity;
        let visible = hovering || idle < 2.5 || self.last_activity == 0.0 && now < 3.0;
        let t = ctx.animate_bool_with_time(egui::Id::new("vbar"), visible, 0.18);
        if visible && !hovering {
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
        if t <= 0.01 {
            return;
        }
        let n = self.page_count();
        egui::Area::new(egui::Id::new("vbar-area")).order(egui::Order::Foreground).fixed_pos(bar.min).show(ctx, |ui| {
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
                        if widgets::icon_button_sized(ui, icons::CARET_UP, "Página anterior (Page Up)", 34.0, white).clicked() {
                            self.jump = Some(self.current.saturating_sub(1));
                        }
                        ui.add_sized([64.0, 34.0], egui::Label::new(RichText::new(format!("{} / {n}", self.current + 1)).font(font_semibold(13.5)).color(Color32::WHITE)));
                        if widgets::icon_button_sized(ui, icons::CARET_DOWN, "Próxima página (Page Down)", 34.0, white).clicked() {
                            self.jump = Some((self.current + 1).min(n - 1));
                        }
                        ui.add_space(8.0);
                        ui.add(egui::Separator::default().vertical().spacing(6.0));
                        ui.add_space(8.0);
                        if widgets::icon_button_sized(ui, icons::MAGNIFYING_GLASS_MINUS, "Diminuir (Ctrl + -)", 34.0, white).clicked() {
                            self.set_zoom(self.zoom / 1.2);
                        }
                        ui.add_sized([48.0, 34.0], egui::Label::new(RichText::new(format!("{:.0}%", self.zoom * 100.0)).font(font(13.0)).color(Color32::from_white_alpha(210))));
                        if widgets::icon_button_sized(ui, icons::MAGNIFYING_GLASS_PLUS, "Aumentar (Ctrl + +)", 34.0, white).clicked() {
                            self.set_zoom(self.zoom * 1.2);
                        }
                        if widgets::icon_button_sized(ui, icons::ARROWS_EXCHANGE, "Ajustar à largura (Ctrl + 0)", 34.0, white).clicked() {
                            self.set_zoom(1.0);
                        }
                    });
                });
        });
    }

    fn pages_view(&mut self, ui: &mut egui::Ui) {
        let DocState::Ready { sizes, .. } = &self.state else { return };
        let sizes = sizes.clone();
        let n = sizes.len();
        let avail_w = (ui.available_width() - 2.0 * 24.0).max(100.0);
        // largura "ajustada": a janela, sem passar de 1,25x o tamanho real
        let max_pt = sizes.iter().map(|s| s.0).fold(0.0f32, f32::max).max(1.0);
        let base = avail_w.min(max_pt * 96.0 / 72.0 * 1.25) / max_pt;
        let scale = base * self.zoom; // pontos -> pixels lógicos
        let heights: Vec<f32> = sizes.iter().map(|s| s.1 * scale).collect();
        let tops: Vec<f32> = heights
            .iter()
            .scan(GAP, |y, h| {
                let t = *y;
                *y += h + GAP;
                Some(t)
            })
            .collect();
        let total_h = tops.last().copied().unwrap_or(0.0) + heights.last().copied().unwrap_or(0.0) + GAP;
        let content_w = (sizes.iter().map(|s| s.0).fold(0.0f32, f32::max) * scale + 48.0).max(ui.available_width());
        let mut area = egui::ScrollArea::both().auto_shrink([false, false]);
        if let Some(j) = self.jump.take() {
            area = area.vertical_scroll_offset((tops[j.min(n - 1)] - GAP).max(0.0));
        }
        let ppp = ui.ctx().pixels_per_point();
        let mut wanted: Vec<(usize, u32)> = Vec::new();
        let out = area.show_viewport(ui, |ui, viewport| {
            ui.set_min_size(Vec2::new(content_w, total_h));
            let origin = ui.min_rect().min;
            let painter = ui.painter();
            // página "atual": a que ocupa o terço de cima da tela
            let probe = viewport.min.y + viewport.height() / 3.0;
            let mut cur = 0;
            for i in 0..n {
                if tops[i] <= probe {
                    cur = i;
                }
                let (w, h) = (sizes[i].0 * scale, heights[i]);
                if tops[i] + h < viewport.min.y - 400.0 || tops[i] > viewport.max.y + 400.0 {
                    continue;
                }
                let x = ((content_w - w) / 2.0).max(24.0);
                let r = Rect::from_min_size(origin + Vec2::new(x, tops[i]), Vec2::new(w, h));
                painter.rect_filled(r.expand(2.0), CornerRadius::same(4), Color32::from_black_alpha(90));
                painter.rect_filled(r, CornerRadius::same(2), Color32::WHITE);
                let need = ((w * ppp) as u32).clamp(64, 6000);
                // degraus de 128 px para não redesenhar a cada pixel de zoom
                let need = need.div_ceil(128) * 128;
                match self.pages.get(&i) {
                    Some((have, tex)) => {
                        painter.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                        let ratio = *have as f32 / need as f32;
                        if !(0.85..=1.25).contains(&ratio) {
                            wanted.push((i, need));
                        }
                    }
                    None if self.failed.contains(&i) => {
                        painter.text(r.center(), Align2::CENTER_CENTER, "Não foi possível desenhar esta página", font(13.0), Color32::DARK_GRAY);
                    }
                    None => {
                        wanted.push((i, need));
                        painter.text(r.center(), Align2::CENTER_CENTER, format!("{}", i + 1), font(28.0), Color32::from_gray(200));
                    }
                }
            }
            cur
        });
        self.current = out.inner;
        // pedidos: das mais distantes para a atual (o desenhista atende a última primeiro)
        wanted.sort_by_key(|(i, _)| std::cmp::Reverse((*i as i64 - self.current as i64).abs()));
        if let Some(tx) = &self.render_tx {
            for (i, w) in wanted {
                if self.pending.iter().any(|(pi, _)| *pi == i) {
                    continue;
                }
                if tx.send((i, w)).is_ok() {
                    self.pending.insert((i, w));
                }
            }
        }
        // libera as páginas longe da tela
        let cur = self.current;
        self.pages.retain(|i, _| i.abs_diff(cur) <= KEEP + 4);
    }
}

/// Mensagem centralizada; com ícone de cadeado mostra o botão "Abrir no FiPDF" (true se clicado).
fn center_note(ui: &mut egui::Ui, icon: Option<&str>, title: &str, sub: &str) -> bool {
    let mut clicked = false;
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() / 2.0 - 80.0).max(20.0));
        match icon {
            Some(i) => {
                ui.label(RichText::new(i).font(font(40.0)).color(Color32::from_white_alpha(170)));
            }
            None => widgets::loading_indicator(ui, 48.0),
        }
        ui.add_space(10.0);
        ui.label(RichText::new(title).font(font_semibold(17.0)).color(Color32::WHITE));
        if !sub.is_empty() {
            ui.label(RichText::new(sub).font(font(13.0)).color(Color32::from_white_alpha(170)));
        }
        if icon == Some(icons::LOCK) {
            ui.add_space(10.0);
            clicked = widgets::button(ui, BtnKind::Filled, Some(icons::APP_WINDOW), "Abrir no FiPDF").clicked();
        }
    });
    clicked
}

/// O FiPDF abre na visualização rápida quando recebe exatamente um PDF.
pub fn wants_viewer(args: &[PathBuf]) -> Option<PathBuf> {
    if args.len() != 1 || args[0].as_os_str().to_string_lossy().starts_with("--") {
        return None;
    }
    let is_pdf = core::detect(&args[0]).map(|i| i.kind == core::Kind::Pdf).unwrap_or(false);
    is_pdf.then(|| args[0].clone())
}
