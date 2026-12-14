//! "Melhorar resolução": ampliação com IA (filume_core::upscale) no FiIMG.
//!
//! Painel à direita com o tipo de imagem, a escala e o grau de ruído; prévia
//! rápida de uma região (a parte visível da imagem ou a escolhida no mapa) e
//! comparação antes/depois com divisória arrastável; depois, a imagem inteira
//! com progresso, tempo restante e cancelamento, e "Salvar como".
//!
//! O motor (módulo engine-upscale) é baixado na primeira vez.

use egui::{Align, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use filume_core::{self as core, faces, photo, upscale};
use filume_ui::modules_ui::{Finished, Installer};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold, Toasts};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::Instant;

pub const PANEL_W: f32 = 340.0;
/// Maior imagem final aceita (memória: 4 bytes por pixel).
const MAX_OUT_PIXELS: f64 = 100e6;
/// Maior lado lido do original.
const MAX_SIDE: u32 = 16384;

/// O que o app deve fazer depois do quadro.
pub enum EnhAct {
    /// Abrir no visualizador (a imagem salva).
    Open(PathBuf),
}

struct Source {
    path: PathBuf,
    rgba: Vec<u8>,
    w: u32,
    h: u32,
    /// Sugestão pelo conteúdo (poucas cores = ilustração).
    suggested: upscale::Model,
    /// Miniatura para o mapa (RGBA).
    thumb: egui::ColorImage,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Preview,
    Full,
}

/// Parâmetros que definem um resultado (muda algum: o resultado fica velho).
#[derive(Clone, PartialEq)]
struct Key {
    model: upscale::Model,
    scale: u8,
    noise: i32,
    /// Restaurar rostos: intensidade em % (0 = desligado).
    faces: i32,
}

/// Resultado de um trabalho: imagem ampliada e, se pedido, os rostos.
struct Output {
    rgba: Vec<u8>,
    info: upscale::Info,
    /// Rostos restaurados (None = opção desligada).
    faces: Option<u32>,
    faces_err: Option<String>,
}

struct Job {
    kind: Kind,
    key: Key,
    /// Região de entrada (px do original) e a parte útil dentro dela.
    crop: [u32; 4],
    inner: [u32; 4],
    out_w: u32,
    out_h: u32,
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicU32>,
    rx: Receiver<Result<Option<Output>, String>>,
    started: Instant,
}

/// Prévia ou imagem inteira pronta.
struct Done {
    kind: Kind,
    key: Key,
    /// Região mostrada (px do original): [x, y, w, h].
    region: [u32; 4],
    before: egui::TextureHandle,
    after: egui::TextureHandle,
    /// Imagem inteira (só Full).
    full: Option<Arc<Vec<u8>>>,
    out_w: u32,
    out_h: u32,
    info: upscale::Info,
    faces: Option<u32>,
    secs: f64,
}

pub struct Enhance {
    pub open: bool,
    model: upscale::Model,
    model_touched: bool,
    scale: u8,
    noise: f32,
    use_gpu: bool,
    faces_on: bool,
    faces_strength: f32,
    /// Modelos de rostos instalados (None = ainda não verificado).
    faces_ready: Option<bool>,
    src: Option<Arc<Source>>,
    src_rx: Option<(PathBuf, Receiver<Result<Source, String>>)>,
    src_err: Option<String>,
    thumb_tex: Option<egui::TextureHandle>,
    engine: Option<bool>,
    device: Option<String>,
    device_rx: Option<Receiver<String>>,
    job: Option<Job>,
    done: Option<Done>,
    /// Centro da região (frações da imagem).
    center: Option<(f32, f32)>,
    /// Pixels de entrada por segundo, medidos (modelo, placa) → taxa.
    speed: Vec<(upscale::Model, bool, f64)>,
    split: f32,
    area_px: Vec2,
    installer: Installer,
    install_msg: Option<String>,
    save_rx: Option<Receiver<Result<PathBuf, String>>>,
    saved: Option<PathBuf>,
}

fn model_id(m: upscale::Model) -> &'static str {
    m.file()
}

fn model_from(s: &str) -> upscale::Model {
    upscale::Model::ALL.into_iter().find(|m| m.file() == s).unwrap_or(upscale::Model::Photo)
}

/// Tempo aproximado ("cerca de 2 min").
fn about(s: f64) -> String {
    if s < 1.0 {
        "menos de 1 s".into()
    } else {
        format!("cerca de {}", fmt_secs(s))
    }
}

fn fmt_secs(s: f64) -> String {
    if s < 1.0 {
        "menos de 1 s".into()
    } else if s < 60.0 {
        format!("{} s", s.round() as u64)
    } else if s < 3600.0 {
        let m = (s / 60.0).round() as u64;
        format!("{m} min")
    } else {
        format!("{:.1} h", s / 3600.0).replace('.', ",")
    }
}

/// Recorta RGBA [x, y, w, h].
fn crop_rgba(src: &[u8], sw: u32, r: [u32; 4]) -> Vec<u8> {
    let [x, y, w, h] = r;
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for row in y..y + h {
        let a = ((row * sw + x) * 4) as usize;
        out.extend_from_slice(&src[a..a + (w * 4) as usize]);
    }
    out
}

fn color_image(rgba: &[u8], w: u32, h: u32) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba)
}

/// Miniatura por média de blocos (para o mapa).
fn thumbnail(rgba: &[u8], w: u32, h: u32, max: u32) -> egui::ColorImage {
    let f = (w.max(h) as f32 / max as f32).max(1.0);
    let (tw, th) = (((w as f32 / f).round() as u32).max(1), ((h as f32 / f).round() as u32).max(1));
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for ty in 0..th {
        let (y0, y1) = ((ty * h / th), ((ty + 1) * h / th).max(ty * h / th + 1));
        for tx in 0..tw {
            let (x0, x1) = ((tx * w / tw), ((tx + 1) * w / tw).max(tx * w / tw + 1));
            let mut acc = [0u64; 4];
            let mut n = 0u64;
            // amostra no máximo ~16×16 por bloco
            let sy = ((y1 - y0) / 16).max(1);
            let sx = ((x1 - x0) / 16).max(1);
            for y in (y0..y1).step_by(sy as usize) {
                for x in (x0..x1).step_by(sx as usize) {
                    let i = ((y * w + x) * 4) as usize;
                    for c in 0..4 {
                        acc[c] += rgba[i + c] as u64;
                    }
                    n += 1;
                }
            }
            let o = ((ty * tw + tx) * 4) as usize;
            for c in 0..4 {
                out[o + c] = (acc[c] / n.max(1)) as u8;
            }
        }
    }
    color_image(&out, tw, th)
}

/// Poucas cores distintas (desenho, logotipo, captura de tela) → Ilustração.
fn suggest(rgba: &[u8]) -> upscale::Model {
    let n = rgba.len() / 4;
    let step = (n / 65536).max(1);
    let mut seen = std::collections::HashSet::new();
    for i in (0..n).step_by(step) {
        let p = &rgba[i * 4..i * 4 + 4];
        seen.insert(u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
        if seen.len() > 6000 {
            return upscale::Model::Photo;
        }
    }
    upscale::Model::Illustration
}

impl Default for Enhance {
    fn default() -> Self {
        let scale = core::settings::get("img.ai_scale").and_then(|s| s.parse().ok()).filter(|s| (1..=4).contains(s)).unwrap_or(2);
        let noise = core::settings::get("img.ai_noise").and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.5).clamp(0.0, 1.0);
        Enhance {
            open: false,
            model: model_from(&core::settings::get("img.ai_model").unwrap_or_default()),
            model_touched: false,
            scale,
            noise,
            use_gpu: core::settings::get_bool("img.ai_gpu", true),
            faces_on: core::settings::get_bool("img.ai_faces", false),
            faces_strength: core::settings::get("img.ai_faces_strength").and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.8).clamp(0.1, 1.0),
            faces_ready: None,
            src: None,
            src_rx: None,
            src_err: None,
            thumb_tex: None,
            engine: None,
            device: None,
            device_rx: None,
            job: None,
            done: None,
            center: None,
            speed: Vec::new(),
            split: 0.5,
            area_px: Vec2::new(900.0, 700.0),
            installer: Installer::default(),
            install_msg: None,
            save_rx: None,
            saved: None,
        }
    }
}

impl Enhance {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        if !self.open {
            self.close();
        }
    }

    /// Fecha o painel: cancela o trabalho e libera a memória (placa de vídeo).
    pub fn close(&mut self) {
        self.open = false;
        if let Some(j) = &self.job {
            j.cancel.store(true, Ordering::Relaxed);
        }
        self.done = None;
        self.src = None;
        self.thumb_tex = None;
        self.center = None;
        if self.engine == Some(true) {
            std::thread::spawn(|| {
                upscale::release();
                faces::release();
            });
        }
    }

    pub fn show_installer(&mut self, ctx: &egui::Context) {
        self.installer.show(ctx);
    }

    /// Há algo para comparar na área central?
    pub fn has_compare(&self) -> bool {
        self.open && self.done.is_some()
    }

    fn key(&self) -> Key {
        let faces = if self.faces_on && self.faces_ready == Some(true) { (self.faces_strength * 100.0).round() as i32 } else { 0 };
        Key { model: self.model, scale: self.scale, noise: if self.model.has_denoise() { (self.noise * 100.0).round() as i32 } else { 0 }, faces }
    }

    fn device(&self) -> upscale::Device {
        if self.use_gpu {
            upscale::Device::Auto
        } else {
            upscale::Device::Cpu
        }
    }

    /// Chamar a cada quadro: acompanha a imagem atual e os trabalhos.
    pub fn poll(&mut self, ctx: &egui::Context, current: Option<&Path>, toasts: &mut Toasts) {
        if let Some(f) = self.installer.poll() {
            self.install_msg = match f {
                Finished::Done(_) => None,
                Finished::Cancelled => Some("Download cancelado. Ele continua de onde parou na próxima vez.".into()),
                Finished::Failed(e) => Some(e),
            };
            self.engine = None;
            self.faces_ready = None;
        }
        if !self.open {
            return;
        }
        if self.engine.is_none() {
            self.engine = Some(upscale::available());
        }
        if self.faces_ready.is_none() {
            self.faces_ready = Some(faces::available());
        }
        // a imagem mudou: recomeça
        let cur = current.map(Path::to_path_buf);
        let have = self.src.as_ref().map(|s| s.path.clone()).or_else(|| self.src_rx.as_ref().map(|(p, _)| p.clone()));
        if cur != have {
            if let Some(j) = self.job.take() {
                j.cancel.store(true, Ordering::Relaxed);
            }
            self.src = None;
            self.src_rx = None;
            self.src_err = None;
            self.done = None;
            self.thumb_tex = None;
            self.center = None;
            self.saved = None;
            self.model_touched = false;
            if let Some(p) = cur {
                let (tx, rx) = mpsc::channel();
                let c = ctx.clone();
                let path = p.clone();
                std::thread::spawn(move || {
                    let r = (|| -> Result<Source, String> {
                        let ph = photo::load(&path, MAX_SIDE)?;
                        let f = ph.frames.into_iter().next().ok_or("imagem vazia")?;
                        let thumb = thumbnail(&f.rgba, f.width, f.height, 300);
                        let suggested = suggest(&f.rgba);
                        Ok(Source { path, rgba: f.rgba, w: f.width, h: f.height, suggested, thumb })
                    })();
                    let _ = tx.send(r);
                    c.request_repaint();
                });
                self.src_rx = Some((p, rx));
            }
        }
        if let Some((_, rx)) = &self.src_rx {
            if let Ok(r) = rx.try_recv() {
                self.src_rx = None;
                match r {
                    Ok(s) => {
                        if !self.model_touched {
                            self.model = s.suggested;
                        }
                        self.thumb_tex = Some(ctx.load_texture("enh-thumb", s.thumb.clone(), egui::TextureOptions::LINEAR));
                        self.src = Some(Arc::new(s));
                    }
                    Err(e) => self.src_err = Some(e),
                }
            }
        }
        // placa de vídeo (iniciar o Vulkan leva um instante: numa thread)
        if self.engine == Some(true) && self.device.is_none() && self.device_rx.is_none() {
            if self.use_gpu {
                let (tx, rx) = mpsc::channel();
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let label = match upscale::gpus() {
                        Ok(g) => g
                            .iter()
                            .filter(|g| g.kind != upscale::GpuKind::Software)
                            .min_by_key(|g| match g.kind {
                                upscale::GpuKind::Discrete => 0,
                                upscale::GpuKind::Integrated => 1,
                                _ => 2,
                            })
                            .map(|g| format!("Placa de vídeo: {}", g.name))
                            .unwrap_or_else(|| "Processador (sem placa de vídeo compatível)".into()),
                        Err(_) => "Processador".into(),
                    };
                    let _ = tx.send(label);
                    c.request_repaint();
                });
                self.device_rx = Some(rx);
            } else {
                self.device = Some("Processador".into());
            }
        }
        if let Some(rx) = &self.device_rx {
            if let Ok(l) = rx.try_recv() {
                self.device = Some(l);
                self.device_rx = None;
            }
        }
        self.poll_job(ctx, toasts);
        if let Some(rx) = &self.save_rx {
            if let Ok(r) = rx.try_recv() {
                self.save_rx = None;
                match r {
                    Ok(p) => {
                        toasts.success(format!("Imagem salva: {}", p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()));
                        self.saved = Some(p);
                    }
                    Err(e) => toasts.error(format!("Não foi possível salvar: {e}")),
                }
            }
        }
    }

    fn poll_job(&mut self, ctx: &egui::Context, toasts: &mut Toasts) {
        let Some(j) = &self.job else { return };
        let r = match j.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("o processamento foi interrompido".into()),
        };
        let j = self.job.take().unwrap();
        let secs = j.started.elapsed().as_secs_f64();
        let Some(src) = self.src.clone() else { return };
        match r {
            Ok(None) => toasts.info("Cancelado."),
            Err(e) => toasts.error(format!("Não foi possível melhorar a imagem: {e}")),
            Ok(Some(Output { rgba: out, info, faces: nfaces, faces_err })) => {
                if let Some(e) = faces_err {
                    toasts.error(format!("Rostos não restaurados: {e}"));
                }
                // velocidade medida (para estimar a imagem inteira)
                let px = (j.crop[2] as f64) * (j.crop[3] as f64);
                let gpu = info.gpu.is_some();
                self.speed.retain(|(m, g, _)| !(*m == j.key.model && *g == gpu));
                self.speed.push((j.key.model, gpu, px / secs.max(0.05)));
                if self.device.is_none() || gpu != self.device.as_deref().is_some_and(|d| d.starts_with("Placa")) {
                    self.device = Some(if gpu { format!("Placa de vídeo: {}", info.device) } else { "Processador".into() });
                }
                let s = j.out_w as f64 / j.crop[2] as f64;
                match j.kind {
                    Kind::Preview => {
                        // só a parte útil (sem a margem de contexto)
                        let [ix, iy, iw, ih] = j.inner;
                        let ox = ((ix - j.crop[0]) as f64 * s).round() as u32;
                        let oy = ((iy - j.crop[1]) as f64 * s).round() as u32;
                        let ow = ((iw as f64 * s).round() as u32).min(j.out_w - ox);
                        let oh = ((ih as f64 * s).round() as u32).min(j.out_h - oy);
                        let after = crop_rgba(&out, j.out_w, [ox, oy, ow, oh]);
                        let before = crop_rgba(&src.rgba, src.w, j.inner);
                        self.done = Some(Done {
                            kind: Kind::Preview,
                            key: j.key,
                            region: j.inner,
                            before: ctx.load_texture("enh-before", color_image(&before, iw, ih), egui::TextureOptions::LINEAR),
                            after: ctx.load_texture("enh-after", color_image(&after, ow, oh), egui::TextureOptions::LINEAR),
                            full: None,
                            out_w: ow,
                            out_h: oh,
                            info,
                            faces: nfaces,
                            secs,
                        });
                    }
                    Kind::Full => {
                        let full = Arc::new(out);
                        let region = self.region_for(&src, j.key.scale);
                        let (before, after, aw, ah) = Self::region_textures(ctx, &src, &full, j.out_w, j.out_h, region);
                        let _ = (aw, ah);
                        self.done = Some(Done { kind: Kind::Full, key: j.key, region, before, after, full: Some(full), out_w: j.out_w, out_h: j.out_h, info, faces: nfaces, secs });
                        self.saved = None;
                        toasts.success(format!("Pronto em {}. Compare e salve.", fmt_secs(secs)));
                    }
                }
            }
        }
    }

    /// Texturas antes/depois de uma região a partir da imagem inteira pronta.
    fn region_textures(
        ctx: &egui::Context,
        src: &Source,
        full: &[u8],
        ow: u32,
        oh: u32,
        r: [u32; 4],
    ) -> (egui::TextureHandle, egui::TextureHandle, u32, u32) {
        let sx = ow as f64 / src.w as f64;
        let sy = oh as f64 / src.h as f64;
        let ox = ((r[0] as f64 * sx).round() as u32).min(ow.saturating_sub(1));
        let oy = ((r[1] as f64 * sy).round() as u32).min(oh.saturating_sub(1));
        let aw = ((r[2] as f64 * sx).round() as u32).clamp(1, ow - ox);
        let ah = ((r[3] as f64 * sy).round() as u32).clamp(1, oh - oy);
        let before = crop_rgba(&src.rgba, src.w, r);
        let after = crop_rgba(full, ow, [ox, oy, aw, ah]);
        (
            ctx.load_texture("enh-before", color_image(&before, r[2], r[3]), egui::TextureOptions::LINEAR),
            ctx.load_texture("enh-after", color_image(&after, aw, ah), egui::TextureOptions::LINEAR),
            aw,
            ah,
        )
    }

    /// Região do original mostrada na comparação: do tamanho da área central
    /// (≈ 1 pixel final por pixel da tela), em volta do centro escolhido.
    fn region_for(&self, src: &Source, scale: u8) -> [u32; 4] {
        let s = scale.max(1) as f32;
        let w = ((self.area_px.x / s).round() as u32).clamp(16, src.w);
        let h = ((self.area_px.y / s).round() as u32).clamp(16, src.h);
        self.place(src, w, h)
    }

    fn place(&self, src: &Source, w: u32, h: u32) -> [u32; 4] {
        let (w, h) = (w.min(src.w), h.min(src.h));
        let (cx, cy) = self.center.unwrap_or((0.5, 0.5));
        let x = ((cx * src.w as f32) as i64 - w as i64 / 2).clamp(0, (src.w - w) as i64) as u32;
        let y = ((cy * src.h as f32) as i64 - h as i64 / 2).clamp(0, (src.h - h) as i64) as u32;
        [x, y, w, h]
    }

    /// Pixels de entrada por segundo medidos (ou estimados).
    fn rate(&self) -> Option<f64> {
        let gpu = self.device.as_deref().is_some_and(|d| d.starts_with("Placa"));
        self.speed.iter().find(|(m, g, _)| *m == self.model && *g == gpu).map(|x| x.2)
    }

    /// Lado máximo (px de entrada) da prévia: rápida o bastante para ser prévia.
    fn preview_budget(&self) -> u32 {
        let gpu = self.device.as_deref().is_some_and(|d| d.starts_with("Placa"));
        match (self.model, gpu) {
            (_, true) => 512,
            (upscale::Model::Photo, false) => 160,
            (upscale::Model::Illustration, false) => 256,
            (upscale::Model::Fast, false) => 512,
        }
    }

    fn start(&mut self, ctx: &egui::Context, kind: Kind) {
        let Some(src) = self.src.clone() else { return };
        if self.job.is_some() {
            return;
        }
        if self.center.is_none() {
            self.center = Some((0.5, 0.5));
        }
        let key = self.key();
        let s = key.scale.max(1) as f64;
        let (crop, inner) = match kind {
            Kind::Full => ([0, 0, src.w, src.h], [0, 0, src.w, src.h]),
            Kind::Preview => {
                let budget = self.preview_budget();
                let r = self.region_for(&src, key.scale);
                let w = r[2].min(budget);
                let h = r[3].min(budget);
                let inner = self.place(&src, w, h);
                // margem de contexto real em volta (as bordas não são da imagem)
                let m = 12;
                let x0 = inner[0].saturating_sub(m);
                let y0 = inner[1].saturating_sub(m);
                let x1 = (inner[0] + inner[2] + m).min(src.w);
                let y1 = (inner[1] + inner[3] + m).min(src.h);
                ([x0, y0, x1 - x0, y1 - y0], inner)
            }
        };
        let out_w = ((crop[2] as f64 * s).round() as u32).clamp(crop[2], crop[2] * 4);
        let out_h = ((crop[3] as f64 * s).round() as u32).clamp(crop[3], crop[3] * 4);
        let mut o = upscale::Options::new(key.model, out_w, out_h);
        o.denoise = key.noise as f32 / 100.0;
        o.device = self.device();
        let (key_faces, device) = (key.faces, self.device());
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU32::new(0));
        let (tx, rx) = mpsc::channel();
        let (c2, p2, ctx2) = (cancel.clone(), progress.clone(), ctx.clone());
        std::thread::spawn(move || {
            let rgba = if crop == [0, 0, src.w, src.h] { None } else { Some(crop_rgba(&src.rgba, src.w, crop)) };
            let data: &[u8] = rgba.as_deref().unwrap_or(&src.rgba);
            // com rostos: ampliação até 80%, rostos no resto
            let span = if key_faces > 0 { 0.8 } else { 1.0 };
            let report = |f: f64| {
                p2.store((f * 10000.0) as u32, Ordering::Relaxed);
                ctx2.request_repaint();
                !c2.load(Ordering::Relaxed)
            };
            let r = upscale::upscale_rgba(data, crop[2], crop[3], &o, |f| report(f * span));
            let r = r.map(|x| {
                x.and_then(|(mut rgba, info)| {
                    let (mut nf, mut fe) = (None, None);
                    if key_faces > 0 {
                        // o detector e o restaurador trabalham na imagem já ampliada
                        match faces::restore(&mut rgba, out_w, out_h, key_faces as f32 / 100.0, device, 0, |f| report(span + f * (1.0 - span))) {
                            Ok(Some(i)) => nf = Some(i.restored),
                            Ok(None) => return None,
                            Err(e) => fe = Some(e),
                        }
                    }
                    Some(Output { rgba, info, faces: nf, faces_err: fe })
                })
            });
            let _ = tx.send(r);
            ctx2.request_repaint();
        });
        self.job = Some(Job { kind, key, crop, inner, out_w, out_h, cancel, progress, rx, started: Instant::now() });
    }

    fn save(&mut self) {
        let Some(d) = &self.done else { return };
        let (Some(full), Some(src)) = (d.full.clone(), self.src.clone()) else { return };
        let stem = src.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "imagem".into());
        let label = if d.key.scale == 1 { "melhorada".to_string() } else { format!("{}x", d.key.scale) };
        let mut dlg = rfd::FileDialog::new()
            .set_title("Salvar imagem melhorada")
            .set_file_name(format!("{stem} ({label}).png"))
            .add_filter("PNG (sem perda)", &["png"])
            .add_filter("JPEG (menor)", &["jpg", "jpeg"]);
        if let Some(dir) = src.path.parent() {
            dlg = dlg.set_directory(dir);
        }
        let Some(path) = dlg.save_file() else { return };
        let (w, h) = (d.out_w, d.out_h);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            let (fmt, path) = match ext.as_str() {
                "jpg" | "jpeg" => (core::ImageFormat::Jpeg, path),
                "png" => (core::ImageFormat::Png, path),
                _ => (core::ImageFormat::Png, path.with_extension("png")),
            };
            let r = core::Image::from_rgba(w, h, &full).and_then(|img| img.save(&path, fmt, 95)).map(|_| path);
            let _ = tx.send(r);
        });
        self.save_rx = Some(rx);
    }

    // ------------------------------------------------------------ interface

    /// Painel à direita.
    pub fn panel(&mut self, ui: &mut egui::Ui, view: (f32, f32, f32, f32)) -> Option<EnhAct> {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let mut act = None;
        let mut close = false;
        egui::Frame::new().fill(p.layer).stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(24)).inner_margin(egui::Margin::same(18)).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::SPARKLE).font(font(20.0)).color(p.primary));
                ui.label(widgets::title("Melhorar resolução", 17.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::icon_button_sized(ui, icons::X, "Fechar", 30.0, None).clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(2.0);
            ui.add(egui::Label::new(widgets::muted(ui, "Inteligência artificial reconstrói contornos e texturas e remove ruído e compressão. Tudo neste computador.")).wrap());
            ui.add_space(10.0);
            if self.engine == Some(false) {
                self.engine_card(ui, &ctx);
                return;
            }
            let Some(src) = self.src.clone() else {
                if let Some(e) = &self.src_err {
                    ui.label(RichText::new(e).font(font(12.5)).color(p.warning));
                } else {
                    widgets::loading_indicator(ui, 28.0);
                }
                return;
            };
            // ações fixas embaixo; opções roláveis em cima
            egui::TopBottomPanel::bottom("enh-actions")
                .show_separator_line(true)
                .frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 0, top: 12, bottom: 0 }))
                .show_inside(ui, |ui| act = self.actions_ui(ui, &ctx, &src, view));
            egui::CentralPanel::default().frame(egui::Frame::new()).show_inside(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    let locked = self.job.is_some();
                    ui.add_enabled_ui(!locked, |ui| self.settings_ui(ui, &src));
                    ui.add_space(10.0);
                    self.map_ui(ui, &ctx, &src, view);
                    ui.add_space(8.0);
                });
            });
        });
        if close {
            self.close();
        }
        act
    }

    fn engine_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        widgets::tonal_frame(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(icons::DOWNLOAD_SIMPLE).font(font(22.0)).color(p.primary));
            ui.add(egui::Label::new(RichText::new("Para melhorar imagens, o FiIMG precisa do motor de IA e dos modelos de ampliação (cerca de 55 MB). Ele é baixado uma vez e fica instalado.").font(font(13.0))).wrap());
            if let Some(m) = &self.install_msg {
                ui.add_space(4.0);
                ui.label(RichText::new(m).font(font(12.5)).color(p.warning));
            }
            ui.add_space(8.0);
            let label = if self.installer.fetching() { "Buscando…" } else { "Baixar o componente" };
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::DOWNLOAD_SIMPLE), label, 38.0, !self.installer.busy()).clicked() {
                self.install_msg = None;
                self.installer.request_module(ctx, upscale::ENGINE_MODULE, "Ampliação com IA");
            }
        });
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui, src: &Source) {
        let p = theme::palette(ui.ctx());
        ui.label(RichText::new("Tipo de imagem").font(font(13.0)).strong().color(p.primary));
        ui.add_space(4.0);
        for m in upscale::Model::ALL {
            let sel = self.model == m;
            let fill = if sel { theme::mix(p.surface_high, p.primary_container, 0.55) } else { p.surface_high };
            let r = egui::Frame::new()
                .fill(fill)
                .stroke(Stroke::new(if sel { 1.5_f32 } else { 1.0 }, if sel { p.primary } else { p.outline_soft }))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(if sel { icons::RADIO_BUTTON_CHECKED } else { icons::RADIO_BUTTON }).font(font(16.0)).color(if sel { p.primary } else { p.text_muted }));
                        ui.label(RichText::new(m.name()).font(font_semibold(13.5)));
                        if m == src.suggested {
                            widgets::chip(ui, "Sugerido", p.primary_container, p.on_primary_container);
                        }
                    });
                    ui.add(egui::Label::new(RichText::new(m.description()).font(font(12.0)).color(p.text_muted)).wrap());
                })
                .response
                .interact(Sense::click());
            if r.clicked() && !sel {
                self.model = m;
                self.model_touched = true;
                let _ = core::settings::set("img.ai_model", model_id(m));
            }
            ui.add_space(4.0);
        }
        if self.model.has_denoise() {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Remoção de ruído").font(font(13.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{}%", (self.noise * 100.0).round() as i32)).font(font(12.5)).color(p.text_muted));
                });
            });
            let w = ui.available_width();
            if widgets::slider(ui, &mut self.noise, 0.0..=1.0, w).drag_stopped() {
                let _ = core::settings::set("img.ai_noise", &format!("{:.2}", self.noise));
            }
            ui.label(RichText::new("Menos: preserva o grão e detalhes finos. Mais: imagem mais limpa.").font(font(11.5)).color(p.text_muted));
        }
        ui.add_space(10.0);
        self.faces_ui(ui);
        ui.add_space(10.0);
        ui.label(RichText::new("Tamanho").font(font(13.0)).strong().color(p.primary));
        ui.add_space(4.0);
        let mp = |s: u8| src.w as f64 * src.h as f64 * (s as f64).powi(2);
        let mut scale = self.scale;
        let opts: Vec<(u8, Option<&str>, &str, &str)> = [(1u8, "1×"), (2, "2×"), (3, "3×"), (4, "4×")]
            .into_iter()
            .filter(|(s, _)| *s == 1 || mp(*s) <= MAX_OUT_PIXELS)
            .map(|(s, l)| (s, None, l, ""))
            .collect();
        if !opts.iter().any(|o| o.0 == scale) {
            scale = opts.last().map(|o| o.0).unwrap_or(1);
            self.scale = scale;
        }
        if widgets::segmented_ex(ui, &mut scale, opts, 36.0, true) {
            self.scale = scale;
            let _ = core::settings::set("img.ai_scale", &scale.to_string());
        }
        let (ow, oh) = (src.w * self.scale as u32, src.h * self.scale as u32);
        let mpx = ow as f64 * oh as f64 / 1e6;
        let what = if self.scale == 1 { "Mesmo tamanho, só mais nítida e limpa".to_string() } else { format!("{} × {} px  ·  {} MP", ow, oh, format!("{mpx:.1}").replace('.', ",")) };
        ui.label(RichText::new(format!("{} × {} px  →  {what}", src.w, src.h)).font(font(12.0)).color(p.text_muted));
        if mp(2) > MAX_OUT_PIXELS {
            ui.label(RichText::new("Imagem já grande: só dá para melhorar no mesmo tamanho.").font(font(11.5)).color(p.text_muted));
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::CPU).font(font(15.0)).color(p.text_muted));
            let d = self.device.clone().unwrap_or_else(|| "Verificando a placa de vídeo…".into());
            ui.add(egui::Label::new(RichText::new(d).font(font(12.0)).color(p.text_muted)).truncate());
        });
        let mut gpu = self.use_gpu;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Usar a placa de vídeo").font(font(13.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::switch(ui, &mut gpu).changed() {
                    self.use_gpu = gpu;
                    let _ = core::settings::set_bool("img.ai_gpu", gpu);
                    self.device = None;
                }
            });
        });
        if !self.use_gpu {
            ui.label(RichText::new("Só o processador: mais lento. Para voltar a usar a placa, reabra o FiIMG.").font(font(11.5)).color(p.text_muted));
        }
    }

    /// Opção "Restaurar rostos" (módulo opcional engine-faces).
    fn faces_ui(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let ctx = ui.ctx().clone();
        let mut on = self.faces_on;
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::FACE_ID).font(font(15.0)).color(p.text_muted));
            ui.label(RichText::new("Restaurar rostos").font(font(13.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::switch(ui, &mut on).changed() {
                    self.faces_on = on;
                    let _ = core::settings::set_bool("img.ai_faces", on);
                }
            });
        });
        if !self.faces_on {
            ui.label(RichText::new("Recupera olhos, pele e expressão de rostos borrados ou pequenos (fotos antigas, prints, fotos de grupo).").font(font(11.5)).color(p.text_muted));
            return;
        }
        if self.faces_ready == Some(false) {
            ui.add_space(4.0);
            widgets::tonal_frame(&p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(egui::Label::new(RichText::new("Componente opcional: modelos de rostos (cerca de 220 MB). Baixado uma vez e fica instalado.").font(font(12.5))).wrap());
                ui.add_space(6.0);
                let label = if self.installer.fetching() { "Buscando…" } else { "Baixar os modelos de rostos" };
                if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::DOWNLOAD_SIMPLE), label, 34.0, !self.installer.busy()).clicked() {
                    self.install_msg = None;
                    self.installer.request_module(&ctx, faces::ENGINE_MODULE, "Restauração de rostos com IA");
                }
            });
            return;
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Intensidade").font(font(12.5)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format!("{}%", (self.faces_strength * 100.0).round() as i32)).font(font(12.5)).color(p.text_muted));
            });
        });
        let w = ui.available_width();
        if widgets::slider(ui, &mut self.faces_strength, 0.1..=1.0, w).drag_stopped() {
            let _ = core::settings::set("img.ai_faces_strength", &format!("{:.2}", self.faces_strength));
        }
        ui.label(RichText::new("Menos: mais fiel ao original. Mais: rosto mais nítido, mas a IA pode inventar detalhes em rostos muito pequenos.").font(font(11.5)).color(p.text_muted));
    }

    /// Mapa: miniatura com a região da comparação; clique escolhe outra.
    fn map_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, src: &Arc<Source>, view: (f32, f32, f32, f32)) {
        let p = theme::palette(ctx);
        let Some(t) = &self.thumb_tex else { return };
        ui.label(RichText::new("Região da comparação").font(font(13.0)).strong().color(p.primary));
        ui.add_space(4.0);
        let maxw = ui.available_width();
        let ts = t.size_vec2();
        let k = (maxw / ts.x).min(170.0 / ts.y);
        let size = ts * k;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(maxw, size.y), Sense::click());
        let img = Rect::from_min_size(Pos2::new(rect.left() + (maxw - size.x) / 2.0, rect.top()), size);
        ui.painter().image(t.id(), img, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        // região: a da comparação pronta, ou a que a prévia usaria
        let r = match &self.done {
            Some(d) => d.region,
            None => {
                let c = self.center.unwrap_or((view.0, view.1));
                let mut me = Enhance { center: Some(c), area_px: self.area_px, ..Default::default() };
                me.model = self.model;
                me.device = self.device.clone();
                let rr = me.region_for(src, self.scale);
                let b = me.preview_budget();
                me.place(src, rr[2].min(b), rr[3].min(b))
            }
        };
        let fr = Rect::from_min_size(
            Pos2::new(img.left() + r[0] as f32 / src.w as f32 * size.x, img.top() + r[1] as f32 / src.h as f32 * size.y),
            Vec2::new(r[2] as f32 / src.w as f32 * size.x, r[3] as f32 / src.h as f32 * size.y),
        );
        ui.painter().rect_stroke(fr, CornerRadius::same(2), Stroke::new(2.0_f32, Color32::WHITE), egui::StrokeKind::Outside);
        ui.painter().rect_stroke(fr.expand(2.0), CornerRadius::same(3), Stroke::new(1.0_f32, Color32::from_black_alpha(160)), egui::StrokeKind::Outside);
        if resp.hovered() {
            ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if resp.clicked() && self.job.is_none() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let c = (((pos.x - img.left()) / size.x).clamp(0.0, 1.0), ((pos.y - img.top()) / size.y).clamp(0.0, 1.0));
                self.center = Some(c);
                self.move_region(ctx);
            }
        }
        ui.label(RichText::new("Clique no mapa para comparar outra parte.").font(font(11.5)).color(p.text_muted));
    }

    /// Nova região: com a imagem inteira pronta, só recorta; senão, nova prévia.
    fn move_region(&mut self, ctx: &egui::Context) {
        let Some(src) = self.src.clone() else { return };
        if let Some(d) = &mut self.done {
            if let Some(full) = d.full.clone() {
                let region = {
                    let me = Enhance { center: self.center, area_px: self.area_px, ..Default::default() };
                    me.region_for(&src, d.key.scale)
                };
                let (b, a, _, _) = Self::region_textures(ctx, &src, &full, d.out_w, d.out_h, region);
                d.region = region;
                d.before = b;
                d.after = a;
                return;
            }
        }
        self.start(ctx, Kind::Preview);
    }

    fn actions_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, src: &Arc<Source>, view: (f32, f32, f32, f32)) -> Option<EnhAct> {
        let p = theme::palette(ctx);
        let mut act = None;
        if let Some(j) = &self.job {
            let f = j.progress.load(Ordering::Relaxed) as f32 / 10000.0;
            let el = j.started.elapsed().as_secs_f64();
            let what = if j.kind == Kind::Preview { "Gerando a prévia" } else { "Melhorando a imagem inteira" };
            let pct = if f > 0.0 { format!("  {}%", (f * 100.0) as i32) } else { String::new() };
            ui.label(RichText::new(format!("{what}…{pct}")).font(font_semibold(13.0)));
            ui.add_space(4.0);
            widgets::linear_progress(ui, if f > 0.0 { Some(f) } else { None });
            ui.add_space(4.0);
            let rest = if f > 0.04 && el > 1.0 { format!("Falta {}", about(el * (1.0 - f as f64) / f as f64)) } else { "Calculando o tempo…".into() };
            ui.label(RichText::new(rest).font(font(12.0)).color(p.text_muted));
            ui.add_space(8.0);
            let stopping = j.cancel.load(Ordering::Relaxed);
            let label = if stopping { "Cancelando…" } else { "Cancelar" };
            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::X), label, 40.0, !stopping).clicked() {
                j.cancel.store(true, Ordering::Relaxed);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
            return None;
        }
        let key = self.key();
        let stale = self.done.as_ref().is_some_and(|d| d.key != key);
        // prévia
        let has_preview = self.done.as_ref().is_some_and(|d| d.kind == Kind::Preview);
        let label = if has_preview && stale { "Atualizar a prévia" } else { "Prévia" };
        ui.horizontal(|ui| {
            if widgets::button(ui, BtnKind::Tonal, Some(icons::EYE), label).on_hover_text("Melhora só uma parte, para comparar antes de processar tudo").clicked() {
                if self.center.is_none() || self.done.is_none() {
                    self.center = Some((view.0, view.1));
                }
                if self.done.as_ref().is_some_and(|d| d.kind == Kind::Full) {
                    self.done = None;
                }
                self.start(ctx, Kind::Preview);
            }
        });
        ui.add_space(8.0);
        // imagem inteira
        let full_ready = self.done.as_ref().is_some_and(|d| d.kind == Kind::Full && d.key == key);
        if !full_ready {
            let px = src.w as f64 * src.h as f64;
            let est = match self.rate() {
                Some(r) => format!("Estimativa: {}", about(px / r * 1.15)),
                None => "Faça uma prévia para ver quanto tempo leva.".into(),
            };
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::SPARKLE), "Melhorar a imagem inteira", 40.0, true).clicked() {
                if self.center.is_none() {
                    self.center = Some((view.0, view.1));
                }
                self.start(ctx, Kind::Full);
            }
            ui.add_space(4.0);
            ui.label(RichText::new(est).font(font(12.0)).color(p.text_muted));
        } else if let Some(d) = &self.done {
            ui.label(RichText::new(format!("{}  Pronta: {} × {} px em {}", icons::CHECK, d.out_w, d.out_h, fmt_secs(d.secs))).font(font(12.5)).color(p.success));
            if let Some(n) = d.faces {
                let t = match n {
                    0 => "Nenhum rosto encontrado".to_string(),
                    1 => "1 rosto restaurado".to_string(),
                    n => format!("{n} rostos restaurados"),
                };
                ui.label(RichText::new(t).font(font(11.5)).color(p.text_muted));
            }
            ui.add_space(6.0);
            let saving = self.save_rx.is_some();
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::FLOPPY_DISK), if saving { "Salvando…" } else { "Salvar como…" }, 40.0, !saving).clicked() {
                self.save();
            }
            if let Some(path) = &self.saved {
                ui.add_space(6.0);
                if widgets::button(ui, BtnKind::Text, Some(icons::IMAGE), "Abrir a imagem salva").clicked() {
                    act = Some(EnhAct::Open(path.clone()));
                }
            }
        }
        if let Some(d) = &self.done {
            ui.add_space(10.0);
            let what = if d.kind == Kind::Preview { "Prévia" } else { "Imagem inteira" };
            ui.label(RichText::new(format!("{what}: {} · {}", d.key.model.name(), d.info.device)).font(font(11.5)).color(p.text_muted));
            if stale {
                ui.label(RichText::new("As opções mudaram desde este resultado.").font(font(11.5)).color(p.warning));
            }
        }
        act
    }

    /// Comparação antes/depois na área central (divisória arrastável).
    pub fn compare(&mut self, ui: &mut egui::Ui, area: Rect) {
        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point();
        self.area_px = area.size() * ppp;
        let Some(d) = &self.done else { return };
        let painter = ui.painter_at(area);
        painter.rect_filled(area, CornerRadius::same(24), Color32::from_rgb(18, 18, 20));
        let inner = area.shrink(10.0);
        let ts = d.after.size_vec2();
        let k = (inner.width() / ts.x).min(inner.height() / ts.y);
        let rect = Rect::from_center_size(inner.center(), ts * k);
        let resp = ui.interact(area, ui.id().with("enh-compare"), Sense::click_and_drag());
        if let Some(pos) = resp.interact_pointer_pos() {
            if resp.dragged() || resp.clicked() {
                self.split = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            }
        }
        if resp.hovered() {
            ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        let x = rect.left() + rect.width() * self.split;
        let uv = |a: f32, b: f32| Rect::from_min_max(Pos2::new(a, 0.0), Pos2::new(b, 1.0));
        let left = Rect::from_min_max(rect.min, Pos2::new(x, rect.bottom()));
        let right = Rect::from_min_max(Pos2::new(x, rect.top()), rect.max);
        painter.image(d.before.id(), left, uv(0.0, self.split), Color32::WHITE);
        painter.image(d.after.id(), right, uv(self.split, 1.0), Color32::WHITE);
        // divisória
        painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(2.0_f32, Color32::WHITE));
        let knob = Pos2::new(x, rect.center().y);
        painter.circle_filled(knob, 16.0, Color32::WHITE);
        painter.text(knob, egui::Align2::CENTER_CENTER, icons::ARROWS_HORIZONTAL, font(18.0), Color32::from_rgb(30, 30, 30));
        let chip = |pos: Pos2, align: egui::Align2, text: &str| {
            let g = painter.layout_no_wrap(text.to_string(), font_semibold(12.5), Color32::WHITE);
            let r = align.anchor_size(pos, g.size() + Vec2::new(20.0, 10.0));
            painter.rect_filled(r, CornerRadius::same(12), Color32::from_black_alpha(170));
            painter.galley(r.min + Vec2::new(10.0, 5.0), g, Color32::WHITE);
        };
        if self.split > 0.12 {
            chip(rect.left_top() + Vec2::new(10.0, 10.0), egui::Align2::LEFT_TOP, "Antes");
        }
        if self.split < 0.88 {
            let after = if d.key.scale == 1 { "Depois (IA)".to_string() } else { format!("Depois · {}× com IA", d.key.scale) };
            chip(rect.right_top() + Vec2::new(-10.0, 10.0), egui::Align2::RIGHT_TOP, &after);
        }
        let zoom = k * ppp * d.out_w as f32 / ts.x;
        let _ = zoom;
    }
}
