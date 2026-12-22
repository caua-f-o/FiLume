//! Interface compartilhada do ecossistema FiLume.

pub mod chrome;
pub mod instance;
pub mod modules_ui;
pub mod options;
pub mod panel;
pub mod theme;
pub mod widgets;

pub mod icons;

use egui::{Align2, Color32, CornerRadius, Rect, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use theme::{font, font_semibold};

pub const LOGO_PNG: &[u8] = include_bytes!("../../../assets/logo_256.png");
/// Canais do logo para o ícone temático: R = luz do fundo, G = luz do
/// vaga-lume, B = máscara do vaga-lume, A = recorte do ladrilho.
pub const LOGO_THEMED_PNG: &[u8] = include_bytes!("../../../assets/logo_themed.png");
pub const LOGO_PDF_PNG: &[u8] = include_bytes!("../../../assets/logo_pdf_256.png");
pub const LOGO_VIDEO_PNG: &[u8] = include_bytes!("../../../assets/logo_video_256.png");
pub const LOGO_MOTION_PNG: &[u8] = include_bytes!("../../../assets/logo_motion_256.png");
pub const LOGO_IMAGE_PNG: &[u8] = include_bytes!("../../../assets/logo_image_256.png");
pub const LOGO_CONVERT_PNG: &[u8] = include_bytes!("../../../assets/logo_convert_256.png");
pub const LOGO_TEXT_PNG: &[u8] = include_bytes!("../../../assets/logo_text_256.png");

// ----------------------------------------------------------------- texturas

pub fn color_image(img: &filume_core::Image) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied(img.size(), img.pixels())
}

pub fn texture(ctx: &egui::Context, name: &str, img: &filume_core::Image) -> TextureHandle {
    ctx.load_texture(name, color_image(img), TextureOptions::LINEAR)
}

pub fn texture_from_png(ctx: &egui::Context, name: &str, png: &[u8]) -> Option<TextureHandle> {
    filume_core::Image::load_memory(png).ok().map(|img| texture(ctx, name, &img))
}

pub fn icon_data(png: &[u8]) -> Option<egui::IconData> {
    let img = filume_core::Image::load_memory(png).ok()?;
    Some(egui::IconData { rgba: img.pixels().to_vec(), width: img.width(), height: img.height() })
}

// ------------------------------------------------------------------- toasts

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

struct Toast {
    kind: ToastKind,
    text: String,
    born: Instant,
    ttl: Duration,
}

/// Notificações flutuantes (snackbar M3 com acabamento Fluent).
#[derive(Default)]
pub struct Toasts {
    list: Vec<Toast>,
}

impl Toasts {
    pub fn push(&mut self, kind: ToastKind, text: impl Into<String>) {
        let text = text.into();
        let ttl = Duration::from_millis(if kind == ToastKind::Error { 7000 } else { 3800 } + (text.len() as u64 * 20));
        self.list.push(Toast { kind, text, born: Instant::now(), ttl });
        if self.list.len() > 4 {
            self.list.remove(0);
        }
    }
    pub fn info(&mut self, t: impl Into<String>) {
        self.push(ToastKind::Info, t)
    }
    pub fn success(&mut self, t: impl Into<String>) {
        self.push(ToastKind::Success, t)
    }
    pub fn warning(&mut self, t: impl Into<String>) {
        self.push(ToastKind::Warning, t)
    }
    pub fn error(&mut self, t: impl Into<String>) {
        self.push(ToastKind::Error, t)
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        self.list.retain(|t| t.born.elapsed() < t.ttl);
        if self.list.is_empty() {
            return;
        }
        let p = theme::palette(ctx);
        let screen = ctx.content_rect();
        let mut y = screen.bottom() - 52.0;
        let mut dismiss = None;
        for (i, t) in self.list.iter().enumerate().rev() {
            let age = t.born.elapsed().as_secs_f32();
            let left = (t.ttl.as_secs_f32() - age).max(0.0);
            let alpha = (age / 0.18).min(1.0).min(left / 0.3).clamp(0.0, 1.0);
            // Snackbar no tema atual (escura no tema escuro, clara no claro).
            let (icon, accent) = match t.kind {
                ToastKind::Info => (icons::INFO, p.primary),
                ToastKind::Success => (icons::CHECK_CIRCLE, p.success),
                ToastKind::Warning => (icons::WARNING, p.warning),
                ToastKind::Error => (icons::X_CIRCLE, p.danger),
            };
            let id = egui::Id::new("filume-toast").with(i).with(t.born);
            let area = egui::Area::new(id)
                .order(egui::Order::Tooltip)
                .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, y - screen.bottom()))
                .interactable(true);
            let r = area.show(ctx, |ui| {
                ui.set_opacity(alpha);
                let bg = p.surface_highest;
                let fg = p.text;
                egui::Frame::new()
                    .fill(bg)
                    .stroke(Stroke::new(1.0_f32, p.outline_soft))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(egui::Margin::symmetric(18, 13))
                    .shadow(egui::Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::from_black_alpha(70) })
                    .show(ui, |ui| {
                        ui.set_max_width(560.0f32.min(screen.width() - 48.0));
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(icon).font(font(18.0)).color(accent));
                            ui.add(egui::Label::new(egui::RichText::new(&t.text).color(fg)).wrap());
                        });
                    })
                    .response
            });
            if r.inner.clicked() {
                dismiss = Some(i);
            }
            y -= r.response.rect.height() + 10.0;
        }
        if let Some(i) = dismiss {
            self.list.remove(i);
        }
        ctx.request_repaint_after(Duration::from_millis(60));
    }
}

// --------------------------------------------------------------- indicadores

/// Indicador de carregamento (M3 Expressive: forma que gira e muda de formato).
pub fn spinner(ui: &mut egui::Ui, size: f32) {
    widgets::loading_indicator(ui, size);
}

/// Cabeçalho de marca: logotipo + nome com brilho.
pub fn brand(ui: &mut egui::Ui, logo: Option<&TextureHandle>, name: &str, sub: &str) {
    let p = theme::palette(ui.ctx());
    ui.horizontal(|ui| {
        if let Some(tex) = logo {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(34.0), egui::Sense::hover());
            widgets::paint_glow(ui.painter(), rect.center() + Vec2::new(-4.0, 6.0), 30.0, p.glow, 0.35);
            ui.painter().image(
                tex.id(),
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(egui::RichText::new(name).font(font_semibold(17.0)));
            if !sub.is_empty() {
                ui.label(egui::RichText::new(sub).font(font(11.5)).color(p.text_muted));
            }
        });
    });
}

/// Sobreposição mostrada enquanto arquivos são arrastados sobre a janela.
pub fn drop_overlay(ctx: &egui::Context, text: &str) {
    drop_overlay_ex(ctx, "Solte arquivos aqui", text)
}

pub fn drop_overlay_ex(ctx: &egui::Context, title: &str, support: &str) {
    let hovering = !ctx.input(|i| i.raw.hovered_files.is_empty());
    let t = ctx.animate_bool_with_time(egui::Id::new("drop-overlay-t"), hovering, 0.18);
    if t <= 0.0 {
        return;
    }
    let p = theme::palette(ctx);
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("drop-overlay")));
    let rect = ctx.content_rect();
    painter.rect_filled(rect, 0.0, Color32::from_black_alpha((150.0 * t) as u8));
    let card = Rect::from_center_size(rect.center(), Vec2::new((rect.width() - 48.0).min(640.0), (rect.height() - 48.0).min(480.0)));
    painter.rect(card, CornerRadius::same(28), theme::mix(Color32::TRANSPARENT, p.surface_low, t), Stroke::new(1.0_f32, p.outline_soft), StrokeKind::Inside);
    let scale = (card.height() / 480.0).clamp(0.6, 1.0);
    widgets::paint_drop_zone(&painter, card.center(), scale, ctx.input(|i| i.time) as f32, 1.0, title, support);
    ctx.request_repaint();
}

// ---------------------------------------------------------------- execução

fn crash_report(app: &str, msg: &str) {
    let dir = filume_core::data_dir();
    let _ = std::fs::write(dir.join(format!("{app}-crash.log")), msg);
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn MessageBoxW(hwnd: *mut std::ffi::c_void, text: *const u16, caption: *const u16, utype: u32) -> i32;
        }
        let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let text = w(&format!("{app} encontrou um erro e precisa fechar.\n\n{msg}"));
        let cap = w(app);
        // SAFETY: strings UTF-16 terminadas em NUL que vivem durante a chamada.
        unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), cap.as_ptr(), 0x10) };
    }
    #[cfg(not(windows))]
    eprintln!("{app}: {msg}");
}

static STARTING_WITH_FALLBACK: AtomicBool = AtomicBool::new(false);

fn log_startup_failure(app: &str, msg: &str) {
    let dir = filume_core::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(
        std::path::Path::new(&dir).join(format!("{}-renderer.log", app.replace(' ', "_"))),
        msg,
    );
}

/// Registra um gancho de pânico que grava um log em `data/` e avisa o usuário.
pub fn install_crash_handler(app: &'static str) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = format!("{info}\n\n{}", std::backtrace::Backtrace::force_capture());
        if STARTING_WITH_FALLBACK.load(Ordering::SeqCst) {
            // Falha ao iniciar o renderizador: `run` tentará o modo OpenGL sem incomodar o usuário.
            log_startup_failure(app, &msg);
        } else {
            crash_report(app, &msg);
        }
        default(info);
    }));
}

pub struct WindowSpec {
    pub app_id: &'static str,
    pub title: &'static str,
    pub icon_png: &'static [u8],
    pub size: [f32; 2],
    pub min_size: [f32; 2],
}

/// Executa o app escolhendo o renderizador: wgpu (DirectX 12/Vulkan) no Windows e,
/// se falhar (VM sem GPU, driver antigo), reinicia o processo com OpenGL (glow).
pub fn run<A, F>(spec: WindowSpec, make: F) -> eframe::Result<()>
where
    A: eframe::App + 'static,
    F: FnOnce(&eframe::CreationContext<'_>) -> A + 'static,
{
    filume_core::perf::start(spec.title);
    // sobras de atualizações anteriores (arquivos *.filume-old)
    modules_ui::cleanup_in_background();
    // "wgpu-auto" = wgpu com reserva em OpenGL (padrão no Windows; útil para testes).
    let forced = std::env::var("FILUME_RENDERER").ok().filter(|v| v != "wgpu-auto");
    let auto_wgpu = std::env::var("FILUME_RENDERER").as_deref() == Ok("wgpu-auto");
    let renderer = match forced.as_deref() {
        Some("glow") => eframe::Renderer::Glow,
        Some("wgpu") => eframe::Renderer::Wgpu,
        _ if cfg!(windows) || auto_wgpu => eframe::Renderer::Wgpu,
        _ => eframe::Renderer::Glow,
    };
    let transparent = chrome::want_transparent();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(spec.title)
        .with_app_id(spec.app_id)
        .with_inner_size(spec.size)
        .with_min_inner_size(spec.min_size)
        .with_decorations(false)
        .with_transparent(transparent)
        .with_drag_and_drop(true);
    if let Some(icon) = icon_data(spec.icon_png) {
        viewport = viewport.with_icon(Arc::new(icon));
    }
    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions { viewport, renderer, centered: true, ..Default::default() };
    #[cfg(windows)]
    {
        // Só DirectX 12: sem isto o wgpu também inicializa Vulkan (carrega os
        // drivers ICD de cada placa) e OpenGL (cria um contexto oculto) só para
        // descartá-los, o que atrasa a abertura. Se o DX12 falhar, o FiLume já
        // reabre com OpenGL (abaixo).
        use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
        let mut setup = WgpuSetupCreateNew::default();
        setup.instance_descriptor.backends = eframe::wgpu::Backends::DX12;
        // GPU integrada: em notebooks com duas placas, "alto desempenho" (o
        // padrão) liga a placa dedicada a cada abertura, o que custa de
        // centenas de ms a segundos. Interface e vídeo (já decodificado) não
        // precisam dela. WGPU_POWER_PREF=high ainda força a dedicada.
        setup.power_preference = eframe::wgpu::PowerPreference::from_env().unwrap_or(eframe::wgpu::PowerPreference::LowPower);
        if transparent {
            // DirectComposition: permite alfa pré-multiplicado, necessário para o
            // fundo Mica/Acrílico aparecer por trás da interface.
            setup.instance_descriptor.backend_options.dx12.presentation_system = wgpu_types::Dx12SwapchainKind::DxgiFromVisual;
        }
        options.wgpu_options.wgpu_setup = WgpuSetup::CreateNew(setup);
    }
    let can_fallback = forced.is_none() && renderer == eframe::Renderer::Wgpu;
    STARTING_WITH_FALLBACK.store(can_fallback, Ordering::SeqCst);
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        eframe::run_native(
            spec.title,
            options,
            Box::new(move |cc| {
                // Renderizador iniciado: daqui em diante, pânicos são erros reais.
                STARTING_WITH_FALLBACK.store(false, Ordering::SeqCst);
                filume_core::perf::mark(&format!("janela e renderizador prontos ({renderer:?})"));
                filume_core::perf::timed("fontes", || theme::install_fonts(&cc.egui_ctx));
                theme::apply(&cc.egui_ctx);
                chrome::set_transparent(transparent);
                chrome::attach(cc);
                let app = filume_core::perf::timed("estado inicial do aplicativo", || make(cc));
                Ok(Box::new(app))
            }),
        )
    }));
    let failed_at_start = STARTING_WITH_FALLBACK.swap(false, Ordering::SeqCst);
    let result = match run {
        Ok(r) => r,
        Err(p) if !failed_at_start => std::panic::resume_unwind(p),
        Err(_) => Err(eframe::Error::AppCreation("falha ao iniciar o renderizador wgpu".into())),
    };
    if let Err(e) = &result {
        if can_fallback && failed_at_start {
            // Tenta novamente com OpenGL num novo processo (o loop de eventos não pode ser recriado).
            if let Ok(exe) = std::env::current_exe() {
                let status = std::process::Command::new(exe)
                    .args(std::env::args_os().skip(1))
                    .env("FILUME_RENDERER", "glow")
                    .status();
                if let Ok(s) = status {
                    std::process::exit(s.code().unwrap_or(0));
                }
            }
        }
        crash_report(spec.title, &format!("Falha ao iniciar a interface gráfica: {e}"));
    }
    result
}
