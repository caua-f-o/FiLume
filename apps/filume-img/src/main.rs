//! FiIMG — visualizador (e, nas próximas etapas, editor) de imagens do
//! ecossistema FiLume.
//!
//! Aberto com uma foto (duplo clique, "Abrir com", central), mostra só a
//! visualização simples: a imagem, anterior/próxima da pasta, zoom e girar.
//! "Abrir no FiIMG" troca para o aplicativo completo na mesma janela, na mesma
//! imagem, com a faixa de miniaturas da pasta, o painel de informações (EXIF)
//! e as opções.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod canvas;
mod cutout;
mod enhance;
mod thumbs;

use canvas::{Act, Gallery};
use egui::{Align, Align2, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use filume_core::{self as core, photo, Kind};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{chrome, icons, theme, theme::font, theme::font_semibold, Toasts};
use std::path::{Path, PathBuf};

const APP_TITLE: &str = "FiIMG";
const APP_ID: &str = "filume.image";
const CAPTION_H: f32 = 48.0;
const INFO_W: f32 = 300.0;
const STRIP_H: f32 = 92.0;

/// Recurso do ícone do primeiro formato de IMAGE_TYPES (ver app.rc).
const IMAGE_ICON_BASE: i32 = 10;

/// Formatos que o FiIMG oferece abrir pelo Explorador (a ordem é a dos ícones
/// 10.. do app.rc e de tools/gen_filetype_icon.js).
const IMAGE_TYPES: [(&str, &str); 32] = [
    (".jpg", "Imagem JPEG"),
    (".jpeg", "Imagem JPEG"),
    (".jpe", "Imagem JPEG"),
    (".jfif", "Imagem JPEG"),
    (".png", "Imagem PNG"),
    (".apng", "Imagem PNG animada"),
    (".gif", "Imagem GIF"),
    (".webp", "Imagem WebP"),
    (".bmp", "Imagem bitmap"),
    (".dib", "Imagem bitmap"),
    (".tif", "Imagem TIFF"),
    (".tiff", "Imagem TIFF"),
    (".ico", "Ícone do Windows"),
    (".heic", "Foto HEIC"),
    (".heif", "Foto HEIF"),
    (".avif", "Imagem AVIF"),
    (".jxl", "Imagem JPEG XL"),
    (".svg", "Imagem vetorial SVG"),
    (".psd", "Imagem do Photoshop"),
    (".tga", "Imagem TGA"),
    (".qoi", "Imagem QOI"),
    (".exr", "Imagem OpenEXR"),
    (".hdr", "Imagem Radiance HDR"),
    (".dng", "Foto RAW (DNG)"),
    (".cr2", "Foto RAW Canon"),
    (".cr3", "Foto RAW Canon"),
    (".nef", "Foto RAW Nikon"),
    (".arw", "Foto RAW Sony"),
    (".orf", "Foto RAW Olympus"),
    (".rw2", "Foto RAW Panasonic"),
    (".raf", "Foto RAW Fujifilm"),
    (".pef", "Foto RAW Pentax"),
];

fn assoc_specs() -> Vec<core::assoc::Spec<'static>> {
    IMAGE_TYPES
        .iter()
        .enumerate()
        .map(|(i, (ext, name))| core::assoc::Spec {
            ext,
            progid: Box::leak(format!("FiLume.FiIMG{ext}").into_boxed_str()),
            app_name: APP_TITLE,
            type_name: name,
            description: "Ver fotos e imagens",
            icon: IMAGE_ICON_BASE + i as i32,
        })
        .collect()
}

#[derive(Clone, Default)]
struct AssocSummary {
    registered: bool,
    defaults: usize,
    total: usize,
    open_with: Vec<&'static str>,
}

fn assoc_summary() -> AssocSummary {
    let specs = assoc_specs();
    let mut a = AssocSummary { total: specs.len(), ..Default::default() };
    for (i, s) in specs.iter().enumerate() {
        let st = core::assoc::state(s);
        if i == 0 {
            a.registered = st.registered;
        }
        if st.is_default {
            a.defaults += 1;
        }
        if st.via_open_with {
            a.open_with.push(s.ext);
        }
    }
    a
}

/// Miniaturas no Explorador: true = prévia da foto (padrão do Windows); false = ícone do formato.
fn thumbs_preview() -> bool {
    core::settings::get("img.thumbs").as_deref() != Some("icon")
}

fn apply_thumbnails() {
    let preview = thumbs_preview();
    for s in assoc_specs() {
        core::assoc::thumbnails(&s, preview);
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// O FiIMG abre na visualização simples quando recebe exatamente uma imagem.
fn wants_simple(args: &[PathBuf]) -> bool {
    args.len() == 1 && is_image(&args[0])
}

fn is_image(p: &Path) -> bool {
    p.is_file() && (photo::is_image_path(p) || core::detect(p).map(|i| i.kind == Kind::Image).unwrap_or(false))
}

/// Primeira imagem de uma pasta solta ou passada na linha de comando.
fn first_image_in(dir: &Path) -> Option<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file() && photo::is_image_path(p)).collect();
    v.sort_by(|a, b| photo::natural_cmp(&file_name(a), &file_name(b)));
    v.into_iter().next()
}

struct ImgApp {
    logo: Option<egui::TextureHandle>,
    /// Visualização simples: só a imagem e a barra flutuante.
    simple: bool,
    gallery: Option<Gallery>,
    thumbs: thumbs::Thumbs,
    info_open: bool,
    enhance: enhance::Enhance,
    cutout: cutout::Cutout,
    options_open: bool,
    keys_open: bool,
    fullscreen: bool,
    toasts: Toasts,
    recents: Vec<core::Recent>,
    assoc: Option<(f64, AssocSummary)>,
    title_shown: String,
    /// Último arquivo posto nos recentes.
    recorded: Option<PathBuf>,
    /// Faixa de miniaturas: rolar até a atual quando ela muda.
    strip_follow: Option<usize>,
    copy_rx: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
}

impl ImgApp {
    fn new(ctx: &egui::Context, mut args: Vec<PathBuf>) -> ImgApp {
        let forced_full = args.iter().any(|a| a.as_os_str() == "--completo");
        args.retain(|a| !a.as_os_str().to_string_lossy().starts_with("--"));
        let simple = wants_simple(&args) && !forced_full;
        let mut app = ImgApp {
            logo: filume_ui::texture_from_png(ctx, "logo-image", filume_ui::LOGO_IMAGE_PNG),
            simple,
            gallery: None,
            thumbs: thumbs::Thumbs::new(ctx),
            info_open: core::settings::get_bool("img.info", true),
            enhance: enhance::Enhance::default(),
            cutout: cutout::Cutout::default(),
            options_open: false,
            keys_open: false,
            fullscreen: false,
            toasts: Toasts::default(),
            recents: Vec::new(),
            assoc: None,
            title_shown: String::new(),
            recorded: None,
            strip_follow: None,
            copy_rx: None,
        };
        if !simple {
            app.full_init();
        }
        app.open(ctx, args);
        app
    }

    /// O que só a interface completa usa: manutenção do registro e recentes.
    fn full_init(&mut self) {
        core::perf::timed("FiIMG: preparar a interface completa", || {
            if core::assoc::supported() && core::settings::get_bool("img.assoc", false) {
                for s in assoc_specs() {
                    let st = core::assoc::state(&s);
                    if st.registered && (!st.current_exe || !st.current_icon) {
                        let _ = core::assoc::register(&s);
                    }
                }
            }
        });
        self.refresh_recents();
    }

    fn leave_simple(&mut self) {
        if self.simple {
            self.simple = false;
            self.full_init();
            if let Some(g) = &self.gallery {
                self.strip_follow = Some(g.cur);
            }
        }
    }

    fn refresh_recents(&mut self) {
        self.recents = core::recents::list().into_iter().filter(|r| r.app_id == APP_ID || r.kind == Kind::Image).take(8).collect();
    }

    fn open(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let target = paths.iter().find_map(|p| if p.is_dir() { first_image_in(p) } else if p.is_file() { Some(p.clone()) } else { None });
        let Some(path) = target else {
            if !paths.is_empty() {
                self.toasts.error("Nenhuma imagem encontrada no que foi aberto.");
            }
            return;
        };
        match &mut self.gallery {
            Some(g) => g.open(ctx, path),
            None => self.gallery = Some(Gallery::new(ctx, path)),
        }
        if let Some(g) = &self.gallery {
            self.strip_follow = Some(g.cur);
        }
    }

    fn pick_files(&mut self, ctx: &egui::Context) {
        let exts: Vec<&str> = photo::EXTENSIONS.to_vec();
        let mut d = rfd::FileDialog::new().set_title("Abrir imagem").add_filter("Imagens", &exts).add_filter("Todos os arquivos", &["*"]);
        if let Some(dir) = self.gallery.as_ref().and_then(|g| g.path().parent().map(Path::to_path_buf)) {
            d = d.set_directory(dir);
        }
        if let Some(p) = d.pick_file() {
            self.open(ctx, vec![p]);
        }
    }

    fn close_image(&mut self) {
        self.gallery = None;
        self.thumbs.clear();
        self.refresh_recents();
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        if self.fullscreen != on {
            self.fullscreen = on;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
        }
    }

    fn act(&mut self, ctx: &egui::Context, a: Act) {
        match a {
            Act::ToggleFullscreen => self.set_fullscreen(ctx, !self.fullscreen),
            Act::ExitFullscreen => self.set_fullscreen(ctx, false),
            Act::Copy => self.copy_image(ctx),
            Act::ShowInFolder => {
                if let Some(g) = &self.gallery {
                    show_in_folder(g.path());
                }
            }
        }
    }

    /// Copia a imagem (em tamanho real, como PNG) e o arquivo.
    fn copy_image(&mut self, ctx: &egui::Context) {
        let Some(g) = &self.gallery else { return };
        if self.copy_rx.is_some() {
            return;
        }
        let path = g.path().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = (|| -> Result<(), String> {
                let ph = photo::load(&path, 16384)?;
                let f = ph.frames.into_iter().next().ok_or("imagem vazia")?;
                let img = core::Image::from_rgba(f.width, f.height, &f.rgba)?;
                let png = img.encode(core::ImageFormat::Png, 90)?;
                core::clip::Clip::new().png(png).files(&[path.clone()]).copy().map(|_| ())
            })();
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.copy_rx = Some(rx);
    }

    fn poll_copy(&mut self) {
        let Some(rx) = &self.copy_rx else { return };
        if let Ok(r) = rx.try_recv() {
            match r {
                Ok(()) => self.toasts.success("Imagem copiada. Cole em outro app com Ctrl + V."),
                Err(e) => self.toasts.error(format!("Não foi possível copiar: {e}")),
            }
            self.copy_rx = None;
        }
    }

    // ---------------------------------------------------------------- barra

    fn caption(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        let full = ui.max_rect();
        chrome::drag_region(ui, full, "caption");
        let mut right = ui.new_child(egui::UiBuilder::new().max_rect(full).layout(Layout::right_to_left(Align::Min)));
        right.add_space(4.0);
        chrome::caption_buttons(&mut right);
        right.add_space(8.0);
        let has = self.gallery.is_some();
        if self.simple {
            right.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::button_small(ui, BtnKind::Filled, Some(icons::APP_WINDOW), "Abrir no FiIMG")
                    .on_hover_text("Miniaturas da pasta, informações da foto (câmera, data, exposição) e opções")
                    .clicked()
                {
                    self.leave_simple();
                }
            });
        } else {
            right.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if widgets::icon_button_sized(ui, icons::GEAR_SIX, "Opções", 36.0, None).clicked() {
                    self.options_open = true;
                }
                if widgets::icon_button_sized(ui, icons::KEYBOARD, "Atalhos do teclado (F1)", 36.0, None).clicked() {
                    self.keys_open = true;
                }
                if has {
                    let col = if self.enhance.open { Some(p.primary) } else { None };
                    if widgets::icon_button_sized(ui, icons::SPARKLE, "Melhorar resolução com IA (E)", 36.0, col).clicked() {
                        self.toggle_enhance();
                    }
                    let col = if self.cutout.open { Some(p.primary) } else { None };
                    if widgets::icon_button_sized(ui, icons::SCISSORS, "Remover fundo com IA (B)", 36.0, col).clicked() {
                        self.toggle_cutout();
                    }
                    let col = if self.info_open { Some(p.primary) } else { None };
                    if widgets::icon_button_sized(ui, icons::INFO, "Informações (I)", 36.0, col).clicked() {
                        self.toggle_info();
                    }
                }
                ui.add_space(4.0);
                if widgets::button_small(ui, BtnKind::Tonal, Some(icons::FOLDER_OPEN), "Abrir").clicked() {
                    self.pick_files(ctx);
                }
            });
        }
        let left = Rect::from_min_max(full.min + Vec2::new(16.0, 0.0), Pos2::new(full.center().x + 120.0, full.bottom()));
        let mut l = ui.new_child(egui::UiBuilder::new().max_rect(left).layout(Layout::left_to_right(Align::Center)));
        if let Some(t) = &self.logo {
            l.add(egui::Image::new((t.id(), Vec2::splat(26.0))));
        }
        l.add_space(6.0);
        l.label(RichText::new(APP_TITLE).font(font_semibold(15.0)));
        if let Some(g) = &self.gallery {
            let (name, path) = (g.name(), g.path().display().to_string());
            l.add_space(10.0);
            l.label(RichText::new(icons::CARET_RIGHT).font(font(14.0)).color(p.text_muted));
            l.add(egui::Label::new(RichText::new(name).font(font(14.0)).color(p.text_muted)).truncate()).on_hover_text(path);
            if !self.simple {
                l.add_space(2.0);
                if widgets::icon_button_sized(&mut l, icons::X, "Fechar imagem (Ctrl + W)", 26.0, None).clicked() {
                    self.close_image();
                }
            }
        }
    }

    fn toggle_info(&mut self) {
        self.info_open = !self.info_open;
        let _ = core::settings::set_bool("img.info", self.info_open);
    }

    // --------------------------------------------------------------- telas

    fn empty_state(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        let avail = ui.available_size();
        let content_w = avail.x.min(760.0);
        ui.add_space(((avail.y - 600.0) / 2.0).clamp(8.0, 80.0));
        ui.vertical_centered(|ui| {
            ui.set_max_width(content_w);
            ui.label(widgets::title("Que imagem vamos ver?", 28.0));
            ui.label(RichText::new("Abra uma foto ou solte imagens (ou uma pasta) na janela. As outras fotos da pasta ficam a uma seta de distância.").color(p.text_muted).size(14.5));
            ui.add_space(14.0);
            let zone_h = (avail.y - 330.0).clamp(220.0, 360.0);
            let r = widgets::drop_zone(ui, zone_h, "Solte imagens aqui", "JPEG, PNG, HEIC, WebP, AVIF, GIF, TIFF, SVG, RAW de câmera e outros.");
            if r.clicked() {
                self.pick_files(ctx);
            }
            ui.add_space(10.0);
            if widgets::button(ui, BtnKind::Filled, Some(icons::FOLDER_OPEN), "Abrir imagem").clicked() {
                self.pick_files(ctx);
            }
        });
        if !self.recents.is_empty() {
            ui.add_space(18.0);
            let w = content_w;
            let x0 = ((ui.available_width() - w) / 2.0).max(0.0);
            ui.horizontal(|ui| {
                ui.add_space(x0);
                ui.label(widgets::title("Vistas recentemente", 17.0));
            });
            ui.add_space(4.0);
            let mut open = None;
            for r in self.recents.clone() {
                ui.horizontal(|ui| {
                    ui.add_space(x0);
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 48.0), Sense::click());
                    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(rect, CornerRadius::same(14), theme::mix(p.layer, p.surface_high, 0.3 + hover * 0.7));
                    let exists = r.path.exists();
                    painter.text(rect.left_center() + Vec2::new(24.0, 0.0), Align2::CENTER_CENTER, icons::IMAGE, font(20.0), p.primary);
                    painter.text(rect.left_center() + Vec2::new(48.0, -8.0), Align2::LEFT_CENTER, file_name(&r.path), font_semibold(13.5), if exists { p.text } else { p.text_muted });
                    let sub = if exists { r.path.parent().map(|d| d.display().to_string()).unwrap_or_default() } else { "Arquivo não encontrado".into() };
                    painter.text(rect.left_center() + Vec2::new(48.0, 9.0), Align2::LEFT_CENTER, sub, font(11.5), p.text_muted);
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && exists {
                        open = Some(r.path.clone());
                    }
                });
                ui.add_space(2.0);
            }
            if let Some(path) = open {
                self.open(ctx, vec![path]);
            }
        }
    }

    /// Faixa de miniaturas da pasta (FiIMG completo).
    fn strip(&mut self, ui: &mut egui::Ui) {
        let Some(g) = &mut self.gallery else { return };
        let p = theme::palette(ui.ctx());
        let files = g.files.clone();
        let cur = g.cur;
        let follow = self.strip_follow.take();
        let mut go = None;
        let size = 68.0;
        egui::ScrollArea::horizontal().auto_shrink([false, false]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded).show_viewport(ui, |ui, vp| {
            let n = files.len();
            let step = size + 8.0;
            ui.set_min_size(Vec2::new(n as f32 * step + 8.0, size + 12.0));
            let origin = ui.min_rect().min;
            let first = ((vp.min.x / step).floor().max(0.0)) as usize;
            let last = (((vp.max.x / step).ceil()) as usize + 1).min(n);
            let mut wanted = Vec::new();
            for (i, f) in files.iter().enumerate().take(last).skip(first) {
                let r = Rect::from_min_size(origin + Vec2::new(4.0 + i as f32 * step, 6.0), Vec2::splat(size));
                let resp = ui.interact(r, ui.id().with(("thumb", i)), Sense::click()).on_hover_text(file_name(f));
                let painter = ui.painter();
                let sel = i == cur;
                let hover = resp.hovered();
                painter.rect_filled(r, CornerRadius::same(12), if hover { p.surface_highest } else { p.surface_high });
                match self.thumbs.get(f) {
                    Some(Some(t)) => {
                        let ts = t.size_vec2();
                        let s = (size - 4.0) / ts.x.max(ts.y);
                        let ir = Rect::from_center_size(r.center(), ts * s);
                        painter.image(t.id(), ir, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    }
                    Some(None) => {
                        painter.text(r.center(), Align2::CENTER_CENTER, icons::WARNING_CIRCLE, font(20.0), p.text_muted);
                    }
                    None => {
                        wanted.push(f.clone());
                        painter.text(r.center(), Align2::CENTER_CENTER, icons::IMAGE, font(20.0), p.text_muted);
                    }
                }
                if sel {
                    painter.rect_stroke(r.expand(2.0), CornerRadius::same(14), Stroke::new(3.0_f32, p.primary), egui::StrokeKind::Outside);
                }
                if resp.clicked() {
                    go = Some(i);
                }
            }
            if let Some(i) = follow {
                let r = Rect::from_min_size(origin + Vec2::new(4.0 + i as f32 * step, 6.0), Vec2::splat(size));
                ui.scroll_to_rect(r, Some(Align::Center));
            }
            self.thumbs.want(wanted);
        });
        if let Some(i) = go {
            g.go(i);
        }
    }

    /// Painel de informações da imagem atual.
    fn info_panel(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let Some(g) = &self.gallery else { return };
        let path = g.path().to_path_buf();
        let shown = g.shown();
        let mut reveal = false;
        egui::Frame::new().fill(p.layer).stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(24)).inner_margin(egui::Margin::same(18)).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.label(widgets::title("Informações", 17.0));
                ui.add_space(8.0);
                ui.add(egui::Label::new(RichText::new(file_name(&path)).font(font_semibold(14.0))).wrap());
                ui.add_space(8.0);
                let row = |ui: &mut egui::Ui, icon: &str, label: &str, value: &str| {
                    if value.is_empty() {
                        return;
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(icon).font(font(17.0)).color(p.primary));
                        ui.vertical(|ui| {
                            ui.label(RichText::new(label).font(font(11.5)).color(p.text_muted));
                            ui.add(egui::Label::new(RichText::new(value).font(font(13.5))).wrap());
                        });
                    });
                    ui.add_space(6.0);
                };
                match shown {
                    Some(s) => {
                        let mp = s.width as f64 * s.height as f64 / 1e6;
                        let dims = if s.vector {
                            format!("{} × {} (vetorial)", s.width, s.height)
                        } else if mp >= 0.1 {
                            format!("{} × {} px  ·  {} MP", s.width, s.height, format!("{mp:.1}").replace('.', ","))
                        } else {
                            format!("{} × {} px", s.width, s.height)
                        };
                        row(ui, icons::ASPECT_RATIO, "Dimensões", &dims);
                        let fmt = if s.label.is_empty() { s.format.clone() } else { format!("{} ({})", s.label, s.format) };
                        let fmt = if s.animated() { format!("{fmt} · animação com {} quadros", s.frame_count()) } else { fmt };
                        row(ui, icons::IMAGE, "Formato", &fmt);
                        row(ui, icons::FILE, "Tamanho do arquivo", &core::human_size(s.file_size));
                        if let Some(x) = s.exif.as_ref().filter(|x| !x.is_empty()) {
                            ui.add_space(4.0);
                            ui.label(RichText::new("Foto").font(font(13.0)).strong().color(p.primary));
                            ui.add_space(4.0);
                            row(ui, icons::CLOCK, "Tirada em", &x.taken_label());
                            row(ui, icons::CAMERA, "Câmera", &x.camera());
                            row(ui, icons::TARGET, "Lente", &x.lens);
                            row(ui, icons::SLIDERS_HORIZONTAL, "Exposição", &x.exposure_label());
                            if x.gps {
                                row(ui, icons::INFO, "Localização", "A foto guarda onde foi tirada (GPS)");
                            }
                        }
                        if let Some(n) = &s.note {
                            ui.add_space(4.0);
                            ui.label(RichText::new(format!("{}  {n}", icons::INFO)).font(font(12.0)).color(p.text_muted));
                        }
                    }
                    None => {
                        if let Some(e) = g.error() {
                            ui.label(RichText::new(e).font(font(12.5)).color(p.warning));
                        } else {
                            widgets::loading_indicator(ui, 32.0);
                        }
                    }
                }
                ui.add_space(6.0);
                row(ui, icons::FOLDER, "Pasta", &path.parent().map(|d| d.display().to_string()).unwrap_or_default());
                if widgets::button_small(ui, BtnKind::Tonal, Some(icons::FOLDER_OPEN), "Mostrar na pasta").clicked() {
                    reveal = true;
                }
            });
        });
        if reveal {
            show_in_folder(&path);
        }
    }

    fn keys_dialog(&mut self, ctx: &egui::Context) {
        if !self.keys_open {
            return;
        }
        let p = theme::palette(ctx);
        let mut open = true;
        let rows: [(&str, &str); 14] = [
            ("← / →", "Imagem anterior / próxima da pasta"),
            ("Home / End", "Primeira / última imagem"),
            ("Roda do mouse", "Aproximar e afastar no ponteiro"),
            ("+ / -", "Aproximar / afastar"),
            ("0", "Ajustar à janela"),
            ("1", "Tamanho real (100%)"),
            ("Duplo clique", "Alternar entre ajustar e 100%"),
            ("R / L", "Girar à direita / à esquerda"),
            ("F11 ou F", "Tela cheia"),
            ("Ctrl + C", "Copiar a imagem"),
            ("I", "Mostrar/ocultar informações"),
            ("E", "Melhorar resolução com IA"),
            ("B", "Remover fundo com IA (Ctrl+Z desfaz, [ ] pincel)"),
            ("Ctrl + O", "Abrir imagem"),
        ];
        egui::Modal::new(egui::Id::new("keys")).frame(widgets::dialog_frame(&p)).show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, 460.0));
            widgets::dialog_title(ui, "Atalhos do teclado", None);
            for (k, d) in rows {
                ui.horizontal(|ui| {
                    ui.add_sized([130.0, 24.0], egui::Label::new(RichText::new(k).font(font_semibold(13.0))));
                    ui.label(RichText::new(d).font(font(13.0)).color(p.text_muted));
                });
            }
            widgets::dialog_actions(ui, |ui| {
                if widgets::button(ui, BtnKind::Filled, None, "Fechar").clicked() {
                    open = false;
                }
            });
        });
        if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.keys_open = false;
        }
    }

    fn options(&mut self, ctx: &egui::Context) {
        if !self.options_open {
            return;
        }
        let mut open = true;
        let p = theme::palette(ctx);
        let mut upscale = core::settings::get_bool("img.upscale", false);
        let mut upscale_changed = false;
        let mut assoc_action: Option<bool> = None;
        let mut open_settings = false;
        let mut thumbs_changed = false;
        let st = if core::assoc::supported() {
            let now = ctx.input(|i| i.time);
            match &self.assoc {
                Some((t, st)) if now - *t < 2.0 => Some(st.clone()),
                _ => {
                    let st = assoc_summary();
                    self.assoc = Some((now, st.clone()));
                    Some(st)
                }
            }
        } else {
            None
        };
        filume_ui::options::show(ctx, &mut open, APP_TITLE, |ui| {
            ui.label(RichText::new("Visualização").font(font(13.0)).strong().color(p.primary));
            ui.add_space(4.0);
            filume_ui::options::option_row(ui, "Ampliar imagens pequenas", "Imagens menores que a janela crescem até caber (podem ficar borradas)", |ui| {
                if widgets::switch(ui, &mut upscale).changed() {
                    let _ = core::settings::set_bool("img.upscale", upscale);
                    upscale_changed = true;
                }
            });
            ui.add_space(10.0);
            ui.label(RichText::new("Arquivos de imagem").font(font(13.0)).strong().color(p.primary));
            ui.add_space(4.0);
            match st {
                None => filume_ui::options::option_row(ui, "Abrir imagens com o FiIMG", "Disponível no Windows", |_| {}),
                Some(st) => {
                    let mut on = st.registered;
                    filume_ui::options::option_row(ui, "Mostrar em \"Abrir com\"", "O FiIMG aparece no \"Abrir com\" do Explorador para JPEG, PNG, HEIC, WebP e outros", |ui| {
                        if widgets::switch(ui, &mut on).changed() {
                            assoc_action = Some(on);
                        }
                    });
                    let all = st.defaults == st.total;
                    let sub = if all {
                        "O FiIMG abre todos os formatos de imagem".to_string()
                    } else if st.defaults == 0 {
                        "O Windows pede que você confirme nas Configurações".to_string()
                    } else {
                        format!("Padrão para {} de {} formatos. Escolha o FiIMG para os outros nas Configurações", st.defaults, st.total)
                    };
                    filume_ui::options::option_row(ui, "App padrão para imagens", &sub, |ui| {
                        if all && st.open_with.is_empty() {
                            ui.label(RichText::new(format!("{}  Padrão", icons::CHECK)).font(font(13.0)).color(p.success));
                        } else if widgets::button(ui, BtnKind::Tonal, Some(icons::EXTERNAL_LINK), "Definir como padrão…").clicked() {
                            open_settings = true;
                        }
                    });
                    if !st.open_with.is_empty() {
                        let list = st.open_with.iter().map(|e| e.trim_start_matches('.').to_uppercase()).collect::<Vec<_>>().join(", ");
                        ui.label(
                            RichText::new(format!(
                                "{} {list} foi escolhido pelo \"Abrir com > Procurar\", e por isso esses arquivos mostram o ícone do FiIMG em vez do ícone do formato. Clique em \"Definir como padrão…\" e escolha o FiIMG de novo nas Configurações.",
                                icons::INFO
                            ))
                            .font(font(12.0))
                            .color(p.warning),
                        );
                    }
                    if st.registered {
                        let mut preview = thumbs_preview();
                        filume_ui::options::option_row(ui, "No Explorador, as imagens mostram", "Uma prévia da foto ou o ícone do formato (JPG, PNG...)", |ui| {
                            if widgets::segmented(ui, &mut preview, &[(true, "Prévia"), (false, "Ícone")]) {
                                let _ = core::settings::set("img.thumbs", if preview { "preview" } else { "icon" });
                                apply_thumbnails();
                                thumbs_changed = true;
                            }
                        });
                    }
                }
            }
        });
        if upscale_changed {
            if let Some(g) = &mut self.gallery {
                g.upscale = upscale;
            }
        }
        if thumbs_changed {
            self.toasts.info("Pronto. O Explorador pode levar alguns instantes para trocar o que já estava na tela.");
        }
        if let Some(on) = assoc_action {
            let mut err = None;
            for s in assoc_specs() {
                let r = if on { core::assoc::register(&s) } else { core::assoc::unregister(&s) };
                if let Err(e) = r {
                    err = Some(e);
                }
            }
            let _ = core::settings::set_bool("img.assoc", on);
            if on {
                apply_thumbnails();
            }
            if let Some(e) = err {
                self.toasts.error(format!("Não foi possível alterar o registro: {e}"));
            }
            self.assoc = None;
        }
        if open_settings {
            for s in assoc_specs() {
                let _ = core::assoc::register(&s);
            }
            let _ = core::settings::set_bool("img.assoc", true);
            apply_thumbnails();
            match core::assoc::open_settings(APP_TITLE) {
                Ok(()) => self.toasts.info("Escolha FiIMG para os tipos de imagem e volte aqui."),
                Err(e) => self.toasts.error(format!("Não foi possível abrir as Configurações: {e}")),
            }
            self.assoc = None;
        }
        self.options_open = open;
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if let Some(a) = self.gallery.as_mut().and_then(|g| g.keys(ctx)) {
            match a {
                Act::ExitFullscreen if !self.fullscreen => {}
                a => self.act(ctx, a),
            }
        }
        if ctx.wants_keyboard_input() {
            return;
        }
        let (open, close, info, keys, enh, cut) = ctx.input(|i| {
            (
                i.modifiers.command && i.key_pressed(egui::Key::O),
                i.modifiers.command && i.key_pressed(egui::Key::W),
                !i.modifiers.command && i.key_pressed(egui::Key::I),
                i.key_pressed(egui::Key::F1),
                !i.modifiers.command && i.key_pressed(egui::Key::E),
                !i.modifiers.command && i.key_pressed(egui::Key::B),
            )
        });
        if self.simple {
            if (enh || cut) && self.gallery.is_some() {
                self.leave_simple();
                if enh {
                    self.toggle_enhance();
                } else {
                    self.toggle_cutout();
                }
            }
            return;
        }
        if self.cutout.open {
            self.cutout.shortcuts(ctx);
        }
        if open {
            self.pick_files(ctx);
        }
        if close && self.gallery.is_some() {
            self.close_image();
        }
        if enh && self.gallery.is_some() {
            self.toggle_enhance();
        }
        if cut && self.gallery.is_some() {
            self.toggle_cutout();
        }
        if info && self.gallery.is_some() {
            self.enhance.close();
            self.cutout.close();
            self.toggle_info();
        }
        if keys {
            self.keys_open = true;
        }
    }

    /// Um painel de ferramenta por vez.
    fn toggle_enhance(&mut self) {
        if !self.enhance.open {
            self.cutout.close();
        }
        self.enhance.toggle();
    }

    fn toggle_cutout(&mut self) {
        if !self.cutout.open {
            self.enhance.close();
        }
        self.cutout.toggle();
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let t = match &self.gallery {
            Some(g) => format!("{} — {APP_TITLE}", g.name()),
            None => APP_TITLE.to_string(),
        };
        if t != self.title_shown {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(t.clone()));
            self.title_shown = t;
        }
    }
}

/// Abre o Explorador com o arquivo selecionado.
fn show_in_folder(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
    }
    #[cfg(not(windows))]
    {
        if let Some(d) = path.parent() {
            let _ = std::process::Command::new("xdg-open").arg(d).spawn();
        }
    }
}

impl eframe::App for ImgApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.fullscreen {
            [0.0, 0.0, 0.0, 1.0]
        } else {
            chrome::clear_color()
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        static FIRST_FRAME: std::sync::Once = std::sync::Once::new();
        FIRST_FRAME.call_once(|| core::perf::mark("FiIMG: primeiro quadro"));
        chrome::frame(ctx);
        if !self.fullscreen {
            chrome::paint_background(ctx);
        }
        let p = theme::palette(ctx);
        if let Some(g) = &mut self.gallery {
            let before = g.cur;
            g.poll(ctx);
            if g.cur != before {
                self.strip_follow = Some(g.cur);
            }
        }
        self.thumbs.poll(ctx);
        self.poll_copy();
        let cur = if self.simple { None } else { self.gallery.as_ref().map(|g| g.path().to_path_buf()) };
        self.enhance.poll(ctx, cur.as_deref(), &mut self.toasts);
        self.cutout.poll(ctx, cur.as_deref(), &mut self.toasts);
        // sem imagem não há o que visualizar: mostra o FiIMG completo
        if self.simple && self.gallery.is_none() {
            self.leave_simple();
        }
        // recentes: a imagem que ficou na tela
        if let Some(g) = &self.gallery {
            if g.shown().is_some() && self.recorded.as_deref() != Some(g.path()) {
                core::recents::add(g.path(), APP_ID, Kind::Image);
                self.recorded = Some(g.path().to_path_buf());
            }
        }
        // a tela cheia pode ter saído pelo sistema
        let sys_fs = ctx.input(|i| i.viewport().fullscreen).unwrap_or(self.fullscreen);
        if sys_fs != self.fullscreen && ctx.input(|i| i.viewport().focused.is_some()) {
            self.fullscreen = sys_fs;
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            self.open(ctx, dropped);
        }
        self.shortcuts(ctx);

        let mut act = None;
        if self.fullscreen && self.gallery.is_some() {
            egui::CentralPanel::default().frame(egui::Frame::new().fill(Color32::BLACK)).show(ctx, |ui| {
                let area = ui.max_rect();
                if let Some(g) = &mut self.gallery {
                    act = g.show(ui, area, 0, true);
                }
            });
        } else {
            let clear = egui::Frame::new().fill(Color32::TRANSPARENT);
            egui::TopBottomPanel::top("caption").exact_height(CAPTION_H).show_separator_line(false).frame(clear).show(ctx, |ui| self.caption(ui, ctx));
            let full = !self.simple && self.gallery.is_some();
            if full && self.cutout.open {
                let mut cact = None;
                egui::SidePanel::right("cutout")
                    .exact_width(cutout::PANEL_W)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                    .show(ctx, |ui| cact = self.cutout.panel(ui));
                if let Some(cutout::CutAct::Open(path)) = cact {
                    self.cutout.close();
                    self.open(ctx, vec![path]);
                }
            } else if full && self.enhance.open {
                let view = self.gallery.as_ref().map(|g| g.view_region()).unwrap_or((0.5, 0.5, 1.0, 1.0));
                let mut eact = None;
                egui::SidePanel::right("enhance")
                    .exact_width(enhance::PANEL_W)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                    .show(ctx, |ui| eact = self.enhance.panel(ui, view));
                if let Some(enhance::EnhAct::Open(path)) = eact {
                    self.enhance.close();
                    self.open(ctx, vec![path]);
                }
            } else if full && self.info_open {
                egui::SidePanel::right("info")
                    .exact_width(INFO_W)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
                    .show(ctx, |ui| self.info_panel(ui));
            }
            if full && !self.cutout.open && self.gallery.as_ref().is_some_and(|g| g.files.len() > 1) {
                egui::TopBottomPanel::bottom("strip")
                    .exact_height(STRIP_H)
                    .show_separator_line(false)
                    .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 12, right: 12, top: 0, bottom: 8 }))
                    .show(ctx, |ui| self.strip(ui));
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 12, right: 12, top: 0, bottom: if full { 4 } else { 12 } }))
                .show(ctx, |ui| {
                    if self.cutout.has_canvas() && !self.simple {
                        let area = ui.max_rect();
                        self.cutout.canvas(ui, area);
                    } else if self.enhance.has_compare() && !self.simple {
                        let area = ui.max_rect();
                        self.enhance.compare(ui, area);
                    } else if let Some(g) = &mut self.gallery {
                        let area = ui.max_rect();
                        if self.enhance.open {
                            self.enhance.compare(ui, area); // só mede a área
                        }
                        act = g.show(ui, area, 24, false);
                    } else {
                        egui::Frame::new()
                            .fill(p.layer)
                            .stroke(Stroke::new(1.0_f32, p.outline_soft))
                            .corner_radius(CornerRadius::same(28))
                            .inner_margin(egui::Margin::symmetric(28, 18))
                            .show(ui, |ui| {
                                ui.set_min_size(ui.available_size());
                                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.empty_state(ui, ctx));
                            });
                    }
                });
        }
        if let Some(a) = act {
            self.act(ctx, a);
        }
        self.options(ctx);
        self.keys_dialog(ctx);
        filume_ui::drop_overlay_ex(ctx, "Solte para ver", "Uma imagem abre com as outras da mesma pasta; uma pasta abre a primeira imagem dela.");
        self.enhance.show_installer(ctx);
        self.cutout.show_installer(ctx);
        self.toasts.show(ctx);
        self.update_title(ctx);
    }
}

fn main() -> eframe::Result<()> {
    filume_ui::install_crash_handler(APP_TITLE);
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    filume_ui::run(
        filume_ui::WindowSpec { app_id: "filume-img", title: APP_TITLE, icon_png: filume_ui::LOGO_IMAGE_PNG, size: [1280.0, 820.0], min_size: [640.0, 420.0] },
        move |cc| ImgApp::new(&cc.egui_ctx, args),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assoc_list() {
        let s = assoc_specs();
        assert_eq!(s.len(), IMAGE_TYPES.len());
        assert!(s.iter().all(|x| x.progid.starts_with("FiLume.FiIMG.") && x.ext.starts_with('.')));
        // cada formato tem seu ícone no app.rc, com o número certo, e o .ico existe
        let rc = include_str!("../app.rc");
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for x in &s {
            let file = format!("filetype_image_{}.ico", &x.ext[1..]);
            assert!(rc.contains(&format!("{} ICON \"../../assets/{file}\"", x.icon)), "{file}");
            assert!(dir.join("../../assets").join(&file).exists(), "{file}");
            // e o FiIMG sabe abrir
            assert!(photo::EXTENSIONS.contains(&&x.ext[1..]), "{}", x.ext);
        }
    }
}
