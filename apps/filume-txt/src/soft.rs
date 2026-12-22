//! Janela sem placa de vídeo: winit + egui-winit, desenho por `raster` e
//! entrega ao sistema por softbuffer (GDI no Windows). Substitui o eframe: no
//! Windows, iniciar a placa custava mais do que todo o resto da abertura.

use crate::raster::Raster;
use egui::{ViewportBuilder, ViewportCommand, ViewportId, ViewportInfo};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

pub trait SoftApp {
    fn ui(&mut self, ctx: &egui::Context);
    fn clear(&self, ctx: &egui::Context) -> egui::Color32;
    /// Pediram para fechar; `false` mantém a janela aberta.
    fn can_close(&mut self) -> bool;
    fn closed(&mut self);
}

enum Wake {
    Repaint(Instant),
    Access(accesskit_winit::Event),
}
impl From<accesskit_winit::Event> for Wake {
    fn from(e: accesskit_winit::Event) -> Self {
        Wake::Access(e)
    }
}

struct Live<A> {
    window: Arc<Window>,
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    state: egui_winit::State,
    info: ViewportInfo,
    raster: Raster,
    app: A,
    shown: bool,
}

struct Runner<A, F> {
    ctx: egui::Context,
    builder: ViewportBuilder,
    proxy: EventLoopProxy<Wake>,
    make: Option<F>,
    live: Option<Live<A>>,
    next: Option<Instant>,
    error: Option<String>,
    done: bool,
}

pub fn run<A: SoftApp, F: FnOnce(&egui::Context, &Window) -> A>(builder: ViewportBuilder, make: F) -> Result<(), String> {
    let el = EventLoop::<Wake>::with_user_event().build().map_err(|e| e.to_string())?;
    let proxy = el.create_proxy();
    let ctx = egui::Context::default();
    let p = std::sync::Mutex::new(proxy.clone());
    ctx.set_request_repaint_callback(move |i| {
        if let (Some(at), Ok(p)) = (Instant::now().checked_add(i.delay), p.lock()) {
            let _ = p.send_event(Wake::Repaint(at));
        }
    });
    let mut r = Runner { ctx, builder, proxy, make: Some(make), live: None, next: None, error: None, done: false };
    el.run_app(&mut r).map_err(|e| e.to_string())?;
    r.error.map_or(Ok(()), Err)
}

impl<A: SoftApp, F: FnOnce(&egui::Context, &Window) -> A> Runner<A, F> {
    fn create(&mut self, el: &ActiveEventLoop) -> Result<Live<A>, String> {
        let mut b = self.builder.clone().with_visible(false);
        if let (Some(m), Some(size)) = (el.primary_monitor().or_else(|| el.available_monitors().next()), b.inner_size) {
            // centralizada, como o eframe faz
            let s = m.scale_factor() as f32;
            let (ms, mp) = (m.size(), m.position());
            // cabe no monitor, com folga para a barra de título e a de tarefas
            let fit = |len: f32, total: u32, gap: f32| if total == 0 { len } else { len.min(total as f32 / s - gap) };
            let size = egui::vec2(fit(size.x, ms.width, 16.0), fit(size.y, ms.height, 88.0)).max(egui::vec2(320.0, 240.0));
            b = b.with_inner_size(size);
            let at = |start: i32, total: u32, len: f32| (start as f32 + ((total as f32 - len * s) / 2.0).max(0.0)) / s;
            b = b.with_position([at(mp.x, ms.width, size.x), at(mp.y, ms.height, size.y)]);
        }
        let window = Arc::new(egui_winit::create_window(&self.ctx, el, &b).map_err(|e| e.to_string())?);
        let sc = softbuffer::Context::new(window.clone()).map_err(|e| e.to_string())?;
        let surface = softbuffer::Surface::new(&sc, window.clone()).map_err(|e| e.to_string())?;
        let mut state = egui_winit::State::new(self.ctx.clone(), ViewportId::ROOT, &*window, Some(window.scale_factor() as f32), window.theme(), Some(2048));
        state.init_accesskit(el, &window, self.proxy.clone());
        let mut info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, &self.ctx, &window, true);
        let make = self.make.take().ok_or("janela recriada")?;
        let app = make(&self.ctx, &window);
        Ok(Live { window, surface, state, info, raster: Raster::default(), app, shown: false })
    }

    fn frame(&mut self, el: &ActiveEventLoop) {
        // o sistema ainda pode mandar pintar depois do encerramento
        if self.done {
            return;
        }
        let Some(l) = &mut self.live else { return };
        egui_winit::update_viewport_info(&mut l.info, &self.ctx, &l.window, false);
        let mut input = l.state.take_egui_input(&l.window);
        input.viewports.insert(ViewportId::ROOT, l.info.clone());
        l.info.events.clear();
        let app = &mut l.app;
        let out = self.ctx.run(input, |ctx| app.ui(ctx));
        l.state.handle_platform_output(&l.window, out.platform_output);
        l.raster.update(&out.textures_delta);
        let prims = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        let size = l.window.inner_size();
        if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) {
            let bg = l.app.clear(&self.ctx);
            let r = l.surface.resize(w, h).and_then(|_| {
                let mut buf = l.surface.buffer_mut()?;
                l.raster.paint(&mut buf, w.get() as usize, h.get() as usize, out.pixels_per_point, bg, &prims);
                if !l.shown {
                    // o desenho já está pronto: a janela aparece e recebe o quadro em seguida
                    l.window.set_visible(true);
                }
                l.window.pre_present_notify();
                buf.present()
            });
            if let Err(e) = r {
                if !l.shown {
                    self.error = Some(e.to_string());
                    el.exit();
                    return;
                }
            }
            if !l.shown {
                l.shown = true;
                l.window.focus_window();
                self.ctx.request_repaint();
            }
        }
        l.raster.free(&out.textures_delta);
        if let Some(v) = out.viewport_output.get(&ViewportId::ROOT) {
            let close = v.commands.iter().any(|c| matches!(c, ViewportCommand::Close));
            let mut asked = Vec::new();
            egui_winit::process_viewport_commands(&self.ctx, &mut l.info, v.commands.iter().cloned(), &l.window, &mut asked);
            for a in asked {
                use egui_winit::ActionRequested::*;
                let e = match a {
                    Cut => Some(egui::Event::Cut),
                    Copy => Some(egui::Event::Copy),
                    Paste => l.state.clipboard_text().map(|t| egui::Event::Paste(t.replace("\r\n", "\n"))),
                    _ => None,
                };
                if let Some(e) = e {
                    l.state.egui_input_mut().events.push(e);
                    self.ctx.request_repaint();
                }
            }
            l.info.events.clear();
            if close && l.app.can_close() {
                l.app.closed();
                self.done = true;
                el.exit();
                return;
            }
            self.schedule(v.repaint_delay);
        }
    }

    fn schedule(&mut self, delay: Duration) {
        if let Some(at) = Instant::now().checked_add(delay) {
            self.wake_at(at);
        }
    }

    fn wake_at(&mut self, at: Instant) {
        self.next = Some(self.next.map_or(at, |n| n.min(at)));
    }
}

impl<A: SoftApp, F: FnOnce(&egui::Context, &Window) -> A> ApplicationHandler<Wake> for Runner<A, F> {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.live.is_some() {
            return;
        }
        match self.create(el) {
            Ok(l) => {
                self.live = Some(l);
                // janela escondida não recebe pedido de pintura: o primeiro quadro é direto
                self.frame(el);
            }
            Err(e) => {
                self.error = Some(e);
                el.exit();
            }
        }
    }

    fn new_events(&mut self, _: &ActiveEventLoop, _: StartCause) {}

    fn user_event(&mut self, _: &ActiveEventLoop, e: Wake) {
        match e {
            Wake::Repaint(at) => self.wake_at(at),
            Wake::Access(e) => {
                let Some(l) = &mut self.live else { return };
                match e.window_event {
                    accesskit_winit::WindowEvent::InitialTreeRequested => self.ctx.enable_accesskit(),
                    accesskit_winit::WindowEvent::ActionRequested(r) => l.state.on_accesskit_action_request(r),
                    accesskit_winit::WindowEvent::AccessibilityDeactivated => self.ctx.disable_accesskit(),
                }
                self.wake_at(Instant::now());
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        if matches!(e, WindowEvent::RedrawRequested) {
            self.next = None;
            return self.frame(el);
        }
        let Some(l) = &mut self.live else { return };
        if matches!(e, WindowEvent::CloseRequested) {
            if l.app.can_close() {
                l.app.closed();
                self.done = true;
                el.exit();
                return;
            }
            l.window.request_redraw();
            return;
        }
        let r = l.state.on_window_event(&l.window, &e);
        if r.repaint {
            l.window.request_redraw();
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        match self.next {
            Some(at) if at <= Instant::now() => {
                self.next = None;
                // minimizada não recebe pedido de pintura, mas pode ter um
                // comando à espera (um arquivo entregue por outra abertura)
                match &self.live {
                    Some(l) if l.window.is_minimized() == Some(true) => self.frame(el),
                    Some(l) => l.window.request_redraw(),
                    None => {}
                }
                el.set_control_flow(ControlFlow::Wait);
            }
            Some(at) => el.set_control_flow(ControlFlow::WaitUntil(at)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
    }
}
