//! Moldura própria da janela (sem a barra de título do sistema): região de
//! arrastar, botões minimizar/maximizar/fechar no estilo M3 e integração com o
//! DWM no Windows 11 (Mica/Acrílico, Snap Layouts, cantos arredondados).

use crate::theme::{self, font};
use egui::{Align2, Color32, CornerRadius, Rect, Response, Sense, Ui, Vec2};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};

static HWND: AtomicUsize = AtomicUsize::new(0);
/// A janela foi criada com fundo transparente (pré-requisito da Mica).
static TRANSPARENT: AtomicBool = AtomicBool::new(false);
static LAST_KIND: AtomicI32 = AtomicI32::new(-1);
static LAST_DARK: AtomicI32 = AtomicI32::new(-1);

/// A janela deve ser criada transparente? (Windows 11, salvo se desativado.)
pub fn want_transparent() -> bool {
    cfg!(windows) && filume_core::win::supports_backdrop() && std::env::var_os("FILUME_NO_MICA").is_none()
}

pub(crate) fn set_transparent(on: bool) {
    TRANSPARENT.store(on, Ordering::SeqCst);
}

fn hwnd() -> *mut std::ffi::c_void {
    HWND.load(Ordering::Relaxed) as *mut std::ffi::c_void
}

/// Chamado na criação do app: registra a janela nativa.
pub(crate) fn attach(cc: &eframe::CreationContext<'_>) {
    use raw_window_handle::HasWindowHandle;
    attach_window(&cc.egui_ctx, cc.window_handle().ok());
}

/// Para janelas criadas sem o eframe.
pub fn attach_window(ctx: &egui::Context, window: Option<raw_window_handle::WindowHandle<'_>>) {
    #[cfg(windows)]
    if let Some(raw_window_handle::RawWindowHandle::Win32(w)) = window.map(|h| h.as_raw()) {
        let ptr = w.hwnd.get() as usize;
        HWND.store(ptr, Ordering::SeqCst);
        // SAFETY: HWND da janela principal, válido enquanto o app roda.
        unsafe { filume_core::win::attach(ptr as *mut _) };
    }
    let _ = window;
    refresh(ctx);
}

/// Fundo do sistema ativo neste momento (superfícies translúcidas).
pub fn backdrop_active() -> bool {
    TRANSPARENT.load(Ordering::Relaxed) && LAST_KIND.load(Ordering::Relaxed) > 0
}

/// Reaplica fundo/tema escuro na janela quando as preferências mudam.
pub fn refresh(ctx: &egui::Context) {
    let prefs = theme::prefs();
    let kind = if TRANSPARENT.load(Ordering::Relaxed) { prefs.backdrop_kind() } else { 0 };
    let dark = ctx.style().visuals.dark_mode as i32;
    if LAST_KIND.load(Ordering::Relaxed) == kind && LAST_DARK.load(Ordering::Relaxed) == dark {
        return;
    }
    let mut applied = false;
    let h = hwnd();
    if !h.is_null() {
        // SAFETY: HWND registrado em `attach`.
        applied = unsafe { filume_core::win::backdrop(h, kind, dark != 0) };
    }
    LAST_KIND.store(if applied { kind } else { 0 }, Ordering::Relaxed);
    LAST_DARK.store(dark, Ordering::Relaxed);
    theme::set_translucent(ctx, applied && kind > 0);
}

/// Deve ser chamado a cada quadro (sincroniza preferências e atalhos da janela).
pub fn frame(ctx: &egui::Context) {
    if theme::sync(ctx) {
        LAST_KIND.store(-1, Ordering::Relaxed);
    }
    refresh(ctx);
    // Sem o menu de sistema, Alt+F4 é tratado aqui.
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::F4)) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

/// Cor de limpeza da janela: transparente (o app pinta o próprio fundo).
pub fn clear_color() -> [f32; 4] {
    [0.0, 0.0, 0.0, 0.0]
}

/// Pinta o fundo base da janela (sólido ou nada, quando há Mica).
pub fn paint_background(ctx: &egui::Context) {
    let p = theme::palette(ctx);
    if p.bg.a() > 0 {
        let painter = ctx.layer_painter(egui::LayerId::background());
        painter.rect_filled(ctx.content_rect(), 0.0, p.bg);
    }
}

fn is_maximized(ctx: &egui::Context) -> bool {
    let h = hwnd();
    if !h.is_null() {
        // SAFETY: HWND registrado em `attach`.
        return unsafe { filume_core::win::state(h) } & 4 != 0;
    }
    ctx.input(|i| i.viewport().maximized.unwrap_or(false))
}

pub fn toggle_maximize(ctx: &egui::Context) {
    let h = hwnd();
    if !h.is_null() {
        // SAFETY: HWND registrado em `attach`.
        unsafe { filume_core::win::command(h, 1) };
    } else {
        let m = is_maximized(ctx);
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!m));
    }
}

/// Torna `rect` uma região de arrastar a janela (duplo clique maximiza).
/// Chame **antes** de desenhar os widgets dessa área, para que eles tenham prioridade.
pub fn drag_region(ui: &mut Ui, rect: Rect, id: &str) -> Response {
    let r = ui.interact(rect, ui.id().with(("filume-drag", id)), Sense::click_and_drag());
    if r.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    if r.double_clicked() {
        toggle_maximize(ui.ctx());
    }
    r
}

fn caption_button(ui: &mut Ui, icon: &str, tip: &str, close: bool, native_hover: bool, native_down: bool) -> Response {
    let p = theme::palette(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(44.0, 36.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered() || native_hover, 0.1);
    let press = resp.is_pointer_button_down_on() || native_down;
    let pill = rect.shrink2(Vec2::new(3.0, 2.0));
    if hover > 0.0 {
        let fill = if close {
            theme::mix(Color32::TRANSPARENT, Color32::from_rgb(0xD9, 0x3A, 0x2F), hover)
        } else {
            theme::state_layer(p.text, hover * if press { 0.16 } else { 0.09 })
        };
        // M3 Expressive: o estado pressionado "aperta" o raio
        let radius = if press { 10 } else { 16 };
        ui.painter().rect_filled(pill, CornerRadius::same(radius), fill);
    }
    let fg = if close && hover > 0.5 { Color32::WHITE } else { p.text };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, font(16.0), fg);
    if tip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tip)
    }
}

/// Botões da janela (minimizar, maximizar/restaurar, fechar), da direita para a
/// esquerda — use dentro de um layout `right_to_left`.
pub fn caption_buttons(ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    ui.spacing_mut().item_spacing.x = 0.0;
    let h = hwnd();
    // SAFETY: HWND registrado em `attach`.
    let native = if h.is_null() { 0 } else { unsafe { filume_core::win::state(h) } };
    if caption_button(ui, crate::icons::X, "Fechar", true, false, false).clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
    let maxed = is_maximized(&ctx);
    let (icon, tip) = if maxed { (crate::icons::COPY_SIMPLE, "Restaurar") } else { (crate::icons::SQUARE, "Maximizar") };
    // No Windows o clique no maximizar é tratado pelo sistema (Snap Layouts).
    let r = caption_button(ui, icon, if h.is_null() { tip } else { "" }, false, native & 1 != 0, native & 2 != 0);
    if r.clicked() {
        toggle_maximize(&ctx);
    }
    if !h.is_null() {
        let ppp = ctx.pixels_per_point();
        let rr = r.rect;
        // SAFETY: HWND registrado em `attach`.
        unsafe {
            filume_core::win::set_maxbutton(
                h,
                Some([
                    (rr.left() * ppp) as i32,
                    (rr.top() * ppp) as i32,
                    (rr.width() * ppp).ceil() as i32,
                    (rr.height() * ppp).ceil() as i32,
                ]),
            )
        };
    }
    if caption_button(ui, crate::icons::MINUS, "Minimizar", false, false, false).clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    }
}
