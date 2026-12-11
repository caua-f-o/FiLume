//! "Remover fundo": recorte do assunto com IA (filume_core::matte) no FiIMG.
//!
//! Ao abrir, o modelo acha o assunto sozinho (alguns segundos). Depois, a
//! máscara pode ser corrigida na área central com três pincéis:
//!  * Manter — devolve partes que a IA tirou;
//!  * Apagar — tira partes que sobraram (borracha);
//!  * Refinar borda — pinte por cima de cabelo, pelos ou bordas finas: o
//!    núcleo separa as cores do assunto e do fundo dentro do traço.
//! Desfazer/refazer, fundo transparente ou de cor, e "Salvar como" (PNG com
//! transparência ou JPEG com fundo de cor). O original nunca é alterado.
//!
//! O modelo (módulo engine-matte, com o Motor de IA) é baixado na primeira vez.

use egui::{Align, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use filume_core::matte::{self, Rect as MRect};
use filume_core::upscale::Device;
use filume_core::{self as core, photo};
use filume_ui::modules_ui::{Finished, Installer};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold, Toasts};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::Instant;

pub const PANEL_W: f32 = 340.0;
/// Maior lado lido do original.
const MAX_SIDE: u32 = 12000;
/// Maior lado da imagem mostrada (textura).
const DISP_MAX: u32 = 4096;
/// Memória máxima do histórico de desfazer.
const UNDO_BYTES: usize = 256 << 20;

pub enum CutAct {
    /// Abrir no visualizador (a imagem salva).
    Open(PathBuf),
}

struct Source {
    path: PathBuf,
    rgba: Vec<u8>,
    w: u32,
    h: u32,
    /// Versão reduzida para a tela.
    dw: u32,
    dh: u32,
    disp: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tool {
    Keep,
    Erase,
    Refine,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
    Result,
    Overlay,
    Mask,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Bg {
    Clear,
    White,
    Black,
    Custom,
}

/// Retângulo da máscara antes de uma edição (para desfazer/refazer).
struct Patch {
    r: [u32; 4],
    data: Vec<u8>,
}

struct BrushStroke {
    tool: Tool,
    /// Máscara antes do traço (Manter/Apagar).
    before: Vec<u8>,
    /// Cobertura do traço (Refinar), na foto inteira.
    cov: Vec<u8>,
    /// Caixa do traço: x0, y0, x1, y1 (px da foto).
    bbox: [i32; 4],
    last: Option<Pos2>,
    /// Pontos (px da foto) para desenhar o traço do Refinar.
    pts: Vec<Pos2>,
    radius: f32,
}

type AutoResult = Result<(Vec<u8>, String, Vec<u8>), String>;

pub struct Cutout {
    pub open: bool,
    src: Option<Arc<Source>>,
    src_rx: Option<(PathBuf, Receiver<Result<Source, String>>)>,
    src_err: Option<String>,
    engine: Option<bool>,
    installer: Installer,
    install_msg: Option<String>,
    auto_rx: Option<(Receiver<AutoResult>, Instant)>,
    auto_err: Option<String>,
    /// Máscara (px da foto) e a da IA (para recomeçar).
    alpha: Option<Vec<u8>>,
    auto_alpha: Option<Arc<Vec<u8>>>,
    device: String,
    secs: f64,
    /// Cores do assunto sem o fundo nas bordas (foto inteira) e a máscara de
    /// que vieram.
    fg: Option<Arc<Vec<u8>>>,
    fg_gen: u64,
    fg_rx: Option<Receiver<(u64, Vec<u8>)>>,
    gen: Arc<AtomicU64>,
    undo: Vec<Patch>,
    redo: Vec<Patch>,
    tool: Tool,
    size: f32,
    hardness: f32,
    view: View,
    ghost: bool,
    bg: Bg,
    custom: Color32,
    crop: bool,
    stroke: Option<BrushStroke>,
    refine_rx: Option<Receiver<Result<([u32; 4], Vec<u8>), String>>>,
    // tela
    tex: Option<egui::TextureHandle>,
    checker: Option<egui::TextureHandle>,
    disp_alpha: Vec<u8>,
    disp_fg: Option<Vec<u8>>,
    dirty: Option<[u32; 4]>,
    built: Option<(View, bool)>,
    zoom: f32,
    pan: Vec2,
    save_rx: Option<Receiver<Result<PathBuf, String>>>,
    saved: Option<PathBuf>,
}

impl Default for Cutout {
    fn default() -> Self {
        let s = |k: &str, d: f32| core::settings::get(k).and_then(|v| v.parse::<f32>().ok()).unwrap_or(d);
        Cutout {
            open: false,
            src: None,
            src_rx: None,
            src_err: None,
            engine: None,
            installer: Installer::default(),
            install_msg: None,
            auto_rx: None,
            auto_err: None,
            alpha: None,
            auto_alpha: None,
            device: String::new(),
            secs: 0.0,
            fg: None,
            fg_gen: 0,
            fg_rx: None,
            gen: Arc::new(AtomicU64::new(0)),
            undo: Vec::new(),
            redo: Vec::new(),
            tool: Tool::Keep,
            size: s("img.cut_size", 40.0).clamp(4.0, 400.0),
            hardness: s("img.cut_hard", 0.5).clamp(0.0, 1.0),
            view: View::Result,
            ghost: false,
            bg: Bg::Clear,
            custom: Color32::from_rgb(0, 120, 215),
            crop: core::settings::get_bool("img.cut_crop", false),
            stroke: None,
            refine_rx: None,
            tex: None,
            checker: None,
            disp_alpha: Vec::new(),
            disp_fg: None,
            dirty: None,
            built: None,
            zoom: 1.0,
            pan: Vec2::ZERO,
            save_rx: None,
            saved: None,
        }
    }
}

/// Redução por média de blocos (RGBA).
fn shrink_rgba(rgba: &[u8], w: u32, h: u32, dw: u32, dh: u32) -> Vec<u8> {
    if dw == w && dh == h {
        return rgba.to_vec();
    }
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    for ty in 0..dh {
        let (y0, y1) = (ty * h / dh, ((ty + 1) * h / dh).max(ty * h / dh + 1));
        for tx in 0..dw {
            let (x0, x1) = (tx * w / dw, ((tx + 1) * w / dw).max(tx * w / dw + 1));
            let mut acc = [0u32; 4];
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = ((y * w + x) * 4) as usize;
                    for c in 0..4 {
                        acc[c] += rgba[i + c] as u32;
                    }
                }
            }
            let n = (y1 - y0) * (x1 - x0);
            let o = ((ty * dw + tx) * 4) as usize;
            for c in 0..4 {
                out[o + c] = (acc[c] / n) as u8;
            }
        }
    }
    out
}

/// Caixa do assunto (alfa visível) com uma pequena margem.
fn subject_box(alpha: &[u8], w: u32, h: u32) -> Option<[u32; 4]> {
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0u32, 0u32);
    for y in 0..h {
        let row = &alpha[(y * w) as usize..((y + 1) * w) as usize];
        if let Some(a) = row.iter().position(|&v| v > 8) {
            let b = row.iter().rposition(|&v| v > 8).unwrap();
            x0 = x0.min(a as u32);
            x1 = x1.max(b as u32 + 1);
            y0 = y0.min(y);
            y1 = y + 1;
        }
    }
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let m = ((x1 - x0).max(y1 - y0) / 50).max(4);
    let (x0, y0) = (x0.saturating_sub(m), y0.saturating_sub(m));
    let (x1, y1) = ((x1 + m).min(w), (y1 + m).min(h));
    Some([x0, y0, x1 - x0, y1 - y0])
}

/// Imagem final (foto inteira, ou só a caixa do assunto).
fn compose(src: &Source, alpha: &[u8], fg: &[u8], bg: Option<Color32>, crop: bool) -> (Vec<u8>, u32, u32) {
    let r = if crop { subject_box(alpha, src.w, src.h).unwrap_or([0, 0, src.w, src.h]) } else { [0, 0, src.w, src.h] };
    let mut out = Vec::with_capacity((r[2] * r[3] * 4) as usize);
    for y in r[1]..r[1] + r[3] {
        for x in r[0]..r[0] + r[2] {
            let i = (y * src.w + x) as usize;
            let a = alpha[i] as u32;
            let c = &fg[i * 4..i * 4 + 3];
            match bg {
                None => out.extend_from_slice(&[c[0], c[1], c[2], a as u8]),
                Some(b) => {
                    let mix = |f: u8, g: u8| ((f as u32 * a + g as u32 * (255 - a) + 127) / 255) as u8;
                    out.extend_from_slice(&[mix(c[0], b.r()), mix(c[1], b.g()), mix(c[2], b.b()), 255]);
                }
            }
        }
    }
    (out, r[2], r[3])
}

fn fmt_secs(s: f64) -> String {
    if s < 1.0 {
        "menos de 1 s".into()
    } else if s < 60.0 {
        format!("{} s", s.round() as u64)
    } else {
        format!("{} min", (s / 60.0).round() as u64)
    }
}

impl Cutout {
    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open = true;
        }
    }

    /// Fecha o painel: descarta a edição e libera a memória.
    pub fn close(&mut self) {
        let keep = (self.engine, std::mem::take(&mut self.installer), self.size, self.hardness, self.crop);
        let busy = self.auto_rx.is_some();
        *self = Cutout::default();
        (self.engine, self.installer, self.size, self.hardness, self.crop) = keep;
        if self.engine == Some(true) && !busy {
            std::thread::spawn(matte::release);
        }
    }

    pub fn show_installer(&mut self, ctx: &egui::Context) {
        self.installer.show(ctx);
    }

    /// Há algo para editar na área central?
    pub fn has_canvas(&self) -> bool {
        self.open && self.src.is_some()
    }

    fn device(&self) -> Device {
        if core::settings::get_bool("img.ai_gpu", true) {
            Device::Auto
        } else {
            Device::Cpu
        }
    }

    /// Chamar a cada quadro.
    pub fn poll(&mut self, ctx: &egui::Context, current: Option<&Path>, toasts: &mut Toasts) {
        if let Some(f) = self.installer.poll() {
            self.install_msg = match f {
                Finished::Done(_) => None,
                Finished::Cancelled => Some("Download cancelado. Ele continua de onde parou na próxima vez.".into()),
                Finished::Failed(e) => Some(e),
            };
            self.engine = None;
        }
        if !self.open {
            return;
        }
        if self.engine.is_none() {
            self.engine = Some(matte::available());
        }
        // a imagem mudou: recomeça
        let cur = current.map(Path::to_path_buf);
        let have = self.src.as_ref().map(|s| s.path.clone()).or_else(|| self.src_rx.as_ref().map(|(p, _)| p.clone()));
        if cur != have {
            let keep = (self.engine, std::mem::take(&mut self.installer), self.size, self.hardness, self.crop, self.install_msg.take());
            *self = Cutout::default();
            self.open = true;
            (self.engine, self.installer, self.size, self.hardness, self.crop, self.install_msg) = keep;
            if let Some(p) = cur {
                let (tx, rx) = mpsc::channel();
                let c = ctx.clone();
                let path = p.clone();
                let max_tex = ctx.input(|i| i.max_texture_side) as u32;
                std::thread::spawn(move || {
                    let r = (|| -> Result<Source, String> {
                        let ph = photo::load(&path, MAX_SIDE)?;
                        let f = ph.frames.into_iter().next().ok_or("imagem vazia")?;
                        let lim = DISP_MAX.min(max_tex.max(1024)) as f64;
                        let k = (lim / f.width.max(f.height) as f64).min(1.0);
                        let (dw, dh) = (((f.width as f64 * k).round() as u32).max(1), ((f.height as f64 * k).round() as u32).max(1));
                        let disp = shrink_rgba(&f.rgba, f.width, f.height, dw, dh);
                        Ok(Source { path, rgba: f.rgba, w: f.width, h: f.height, dw, dh, disp })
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
                        self.disp_alpha = vec![255; (s.dw * s.dh) as usize];
                        self.src = Some(Arc::new(s));
                        self.built = None;
                    }
                    Err(e) => self.src_err = Some(e),
                }
            }
        }
        // recorte automático assim que possível
        if self.engine == Some(true) && self.src.is_some() && self.alpha.is_none() && self.auto_rx.is_none() && self.auto_err.is_none() {
            self.start_auto(ctx);
        }
        if let Some((rx, t0)) = &self.auto_rx {
            if let Ok(r) = rx.try_recv() {
                let secs = t0.elapsed().as_secs_f64();
                self.auto_rx = None;
                match r {
                    Ok((alpha, dev, fg)) => {
                        self.device = dev;
                        self.secs = secs;
                        self.auto_alpha = Some(Arc::new(alpha.clone()));
                        self.set_alpha(alpha);
                        let g = self.gen.load(Ordering::Relaxed);
                        self.set_fg(fg, g);
                    }
                    Err(e) => self.auto_err = Some(e),
                }
            }
        }
        if let Some(rx) = &self.fg_rx {
            if let Ok((g, fg)) = rx.try_recv() {
                self.fg_rx = None;
                if g == self.gen.load(Ordering::Relaxed) {
                    self.set_fg(fg, g);
                } else {
                    self.update_fg(ctx); // a máscara mudou de novo
                }
            }
        }
        if let Some(rx) = &self.refine_rx {
            if let Ok(r) = rx.try_recv() {
                self.refine_rx = None;
                match r {
                    Ok((rect, data)) => {
                        self.push_undo(rect);
                        self.write_rect(rect, &data);
                        self.after_edit(ctx, rect);
                    }
                    Err(e) => toasts.error(format!("Não foi possível refinar: {e}")),
                }
            }
        }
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
        if self.auto_rx.is_some() || self.refine_rx.is_some() || self.fg_rx.is_some() || self.save_rx.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    fn start_auto(&mut self, ctx: &egui::Context) {
        let Some(src) = self.src.clone() else { return };
        let (tx, rx) = mpsc::channel();
        let c = ctx.clone();
        let dev = self.device();
        std::thread::spawn(move || {
            let r = matte::predict(&src.rgba, src.w, src.h, dev, 0)
                .and_then(|(a, d)| matte::foreground(&src.rgba, src.w, src.h, &a).map(|fg| (a, d, fg)));
            let _ = tx.send(r);
            c.request_repaint();
        });
        self.auto_rx = Some((rx, Instant::now()));
        self.auto_err = None;
    }

    fn set_alpha(&mut self, alpha: Vec<u8>) {
        let Some(src) = &self.src else { return };
        self.alpha = Some(alpha);
        let r = [0, 0, src.w, src.h];
        self.refresh_disp_alpha(r);
    }

    fn set_fg(&mut self, fg: Vec<u8>, g: u64) {
        let Some(src) = self.src.clone() else { return };
        self.disp_fg = Some(shrink_rgba(&fg, src.w, src.h, src.dw, src.dh));
        self.fg = Some(Arc::new(fg));
        self.fg_gen = g;
        self.dirty = Some([0, 0, src.dw, src.dh]);
    }

    /// Recalcula as cores de borda numa thread (depois de cada edição).
    fn update_fg(&mut self, ctx: &egui::Context) {
        if self.fg_rx.is_some() {
            return; // ao terminar, vê que a máscara mudou e recomeça
        }
        let (Some(src), Some(alpha)) = (self.src.clone(), self.alpha.clone()) else { return };
        let g = self.gen.load(Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        let c = ctx.clone();
        std::thread::spawn(move || {
            if let Ok(fg) = matte::foreground(&src.rgba, src.w, src.h, &alpha) {
                let _ = tx.send((g, fg));
            }
            c.request_repaint();
        });
        self.fg_rx = Some(rx);
    }

    /// Retângulo da foto → retângulo da tela (px da textura), arredondado para fora.
    fn to_disp(src: &Source, r: [u32; 4]) -> [u32; 4] {
        let x0 = (r[0] as u64 * src.dw as u64 / src.w as u64) as u32;
        let y0 = (r[1] as u64 * src.dh as u64 / src.h as u64) as u32;
        let x1 = (((r[0] + r[2]) as u64 * src.dw as u64).div_ceil(src.w as u64) as u32).min(src.dw);
        let y1 = (((r[1] + r[3]) as u64 * src.dh as u64).div_ceil(src.h as u64) as u32).min(src.dh);
        [x0, y0, x1.saturating_sub(x0).max(1).min(src.dw - x0), y1.saturating_sub(y0).max(1).min(src.dh - y0)]
    }

    /// Atualiza a máscara reduzida da tela numa região (px da foto).
    fn refresh_disp_alpha(&mut self, r: [u32; 4]) {
        let (Some(src), Some(alpha)) = (&self.src, &self.alpha) else { return };
        let d = Self::to_disp(src, r);
        let (w, h, dw, dh) = (src.w, src.h, src.dw, src.dh);
        for ty in d[1]..d[1] + d[3] {
            let (y0, y1) = (ty * h / dh, ((ty + 1) * h / dh).max(ty * h / dh + 1));
            for tx in d[0]..d[0] + d[2] {
                let (x0, x1) = (tx * w / dw, ((tx + 1) * w / dw).max(tx * w / dw + 1));
                let mut acc = 0u32;
                for y in y0..y1 {
                    let row = &alpha[(y * w + x0) as usize..(y * w + x1) as usize];
                    acc += row.iter().map(|&v| v as u32).sum::<u32>();
                }
                self.disp_alpha[(ty * dw + tx) as usize] = (acc / ((y1 - y0) * (x1 - x0))) as u8;
            }
        }
        self.dirty = Some(match self.dirty {
            None => d,
            Some(o) => {
                let x0 = o[0].min(d[0]);
                let y0 = o[1].min(d[1]);
                [x0, y0, (o[0] + o[2]).max(d[0] + d[2]) - x0, (o[1] + o[3]).max(d[1] + d[3]) - y0]
            }
        });
    }

    fn push_undo(&mut self, r: [u32; 4]) {
        let (Some(src), Some(alpha)) = (&self.src, &self.alpha) else { return };
        let data = Self::read_rect(alpha, src.w, r);
        self.undo.push(Patch { r, data });
        self.redo.clear();
        let mut total: usize = self.undo.iter().map(|p| p.data.len()).sum();
        while total > UNDO_BYTES && self.undo.len() > 1 {
            total -= self.undo.remove(0).data.len();
        }
    }

    fn read_rect(alpha: &[u8], w: u32, r: [u32; 4]) -> Vec<u8> {
        let mut v = Vec::with_capacity((r[2] * r[3]) as usize);
        for y in r[1]..r[1] + r[3] {
            v.extend_from_slice(&alpha[(y * w + r[0]) as usize..(y * w + r[0] + r[2]) as usize]);
        }
        v
    }

    fn write_rect(&mut self, r: [u32; 4], data: &[u8]) {
        let (Some(src), Some(alpha)) = (&self.src, &mut self.alpha) else { return };
        for (i, y) in (r[1]..r[1] + r[3]).enumerate() {
            let a = (y * src.w + r[0]) as usize;
            alpha[a..a + r[2] as usize].copy_from_slice(&data[i * r[2] as usize..(i + 1) * r[2] as usize]);
        }
    }

    fn after_edit(&mut self, ctx: &egui::Context, r: [u32; 4]) {
        self.gen.fetch_add(1, Ordering::Relaxed);
        self.refresh_disp_alpha(r);
        self.saved = None;
        self.update_fg(ctx);
    }

    fn undo_redo(&mut self, ctx: &egui::Context, undo: bool) {
        if self.stroke.is_some() || self.refine_rx.is_some() {
            return;
        }
        let p = if undo { self.undo.pop() } else { self.redo.pop() };
        let Some(p) = p else { return };
        let (Some(src), Some(alpha)) = (&self.src, &self.alpha) else { return };
        let cur = Patch { r: p.r, data: Self::read_rect(alpha, src.w, p.r) };
        self.write_rect(p.r, &p.data);
        if undo {
            self.redo.push(cur);
        } else {
            self.undo.push(cur);
        }
        self.after_edit(ctx, p.r);
    }

    /// Volta para a máscara da IA.
    fn reset(&mut self, ctx: &egui::Context) {
        let (Some(src), Some(a)) = (self.src.clone(), self.auto_alpha.clone()) else { return };
        let r = [0, 0, src.w, src.h];
        self.push_undo(r);
        self.write_rect(r, &a);
        self.after_edit(ctx, r);
    }

    fn save(&mut self) {
        let (Some(src), Some(alpha)) = (self.src.clone(), self.alpha.clone()) else { return };
        let fg = if self.fg_gen == self.gen.load(Ordering::Relaxed) { self.fg.clone() } else { None };
        let bg = match self.bg {
            Bg::Clear => None,
            Bg::White => Some(Color32::WHITE),
            Bg::Black => Some(Color32::BLACK),
            Bg::Custom => Some(self.custom),
        };
        let stem = src.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "imagem".into());
        let mut dlg = rfd::FileDialog::new().set_title("Salvar imagem sem fundo").set_file_name(format!("{stem} (sem fundo).png"));
        dlg = if bg.is_none() {
            dlg.add_filter("PNG (com transparência)", &["png"])
        } else {
            dlg.add_filter("PNG (sem perda)", &["png"]).add_filter("JPEG (menor)", &["jpg", "jpeg"])
        };
        if let Some(dir) = src.path.parent() {
            dlg = dlg.set_directory(dir);
        }
        let Some(path) = dlg.save_file() else { return };
        if path == src.path {
            self.save_rx = Some({
                let (tx, rx) = mpsc::channel();
                let _ = tx.send(Err("escolha outro nome: o original não é substituído".into()));
                rx
            });
            return;
        }
        let crop = self.crop;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let r = (|| -> Result<PathBuf, String> {
                let fg = match fg {
                    Some(f) => f,
                    None => Arc::new(matte::foreground(&src.rgba, src.w, src.h, &alpha)?),
                };
                let (img, w, h) = compose(&src, &alpha, &fg, bg, crop);
                let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                let (fmt, path) = match ext.as_str() {
                    "jpg" | "jpeg" if bg.is_some() => (core::ImageFormat::Jpeg, path),
                    "png" => (core::ImageFormat::Png, path),
                    _ => (core::ImageFormat::Png, path.with_extension("png")),
                };
                core::Image::from_rgba(w, h, &img)?.save(&path, fmt, 95)?;
                Ok(path)
            })();
            let _ = tx.send(r);
        });
        self.save_rx = Some(rx);
    }

    // ------------------------------------------------------------ pincéis

    fn brush_radius_px(&self, scale: f32) -> f32 {
        (self.size / scale).max(1.0) / 2.0 // tamanho é o diâmetro na tela
    }

    fn begin_stroke(&mut self, at: Pos2, radius: f32) {
        let (Some(src), Some(alpha)) = (&self.src, &self.alpha) else { return };
        let (before, cov) = match self.tool {
            Tool::Refine => (Vec::new(), vec![0u8; (src.w * src.h) as usize]),
            _ => (alpha.clone(), Vec::new()),
        };
        self.stroke = Some(BrushStroke { tool: self.tool, before, cov, bbox: [i32::MAX, i32::MAX, i32::MIN, i32::MIN], last: None, pts: Vec::new(), radius });
        self.stroke_to(at);
    }

    /// Carimba o pincel do último ponto até `at` (px da foto).
    fn stroke_to(&mut self, at: Pos2) {
        let (Some(src), Some(alpha), Some(st)) = (self.src.clone(), self.alpha.as_mut(), self.stroke.as_mut()) else { return };
        let r = st.radius;
        let from = st.last.unwrap_or(at);
        let dist = from.distance(at);
        let step = (r * 0.25).max(0.5);
        let n = (dist / step).ceil().max(1.0) as i32;
        let hard = self.hardness.clamp(0.0, 0.98);
        let mut touched = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        for i in 0..=n {
            if i == 0 && st.last.is_some() {
                continue;
            }
            let c = from + (at - from) * (i as f32 / n as f32);
            let x0 = ((c.x - r).floor() as i32).max(0);
            let y0 = ((c.y - r).floor() as i32).max(0);
            let x1 = ((c.x + r).ceil() as i32).min(src.w as i32 - 1);
            let y1 = ((c.y + r).ceil() as i32).min(src.h as i32 - 1);
            if x1 < x0 || y1 < y0 {
                continue;
            }
            touched = [touched[0].min(x0), touched[1].min(y0), touched[2].max(x1), touched[3].max(y1)];
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let d = ((x as f32 + 0.5 - c.x).powi(2) + (y as f32 + 0.5 - c.y).powi(2)).sqrt() / r;
                    if d >= 1.0 {
                        continue;
                    }
                    let f = if d <= hard { 1.0 } else { let t = (1.0 - d) / (1.0 - hard); t * t * (3.0 - 2.0 * t) };
                    let v = (f * 255.0).round() as u8;
                    let i = (y as u32 * src.w + x as u32) as usize;
                    match st.tool {
                        Tool::Keep => alpha[i] = alpha[i].max(v),
                        Tool::Erase => alpha[i] = alpha[i].min(255 - v),
                        Tool::Refine => st.cov[i] = st.cov[i].max(v),
                    }
                }
            }
        }
        st.last = Some(at);
        if st.tool == Tool::Refine {
            st.pts.push(at);
        }
        if touched[2] >= touched[0] {
            st.bbox = [st.bbox[0].min(touched[0]), st.bbox[1].min(touched[1]), st.bbox[2].max(touched[2]), st.bbox[3].max(touched[3])];
            if st.tool != Tool::Refine {
                let r = [touched[0] as u32, touched[1] as u32, (touched[2] - touched[0] + 1) as u32, (touched[3] - touched[1] + 1) as u32];
                self.refresh_disp_alpha(r);
            }
        }
    }

    fn end_stroke(&mut self, ctx: &egui::Context) {
        let Some(st) = self.stroke.take() else { return };
        let Some(src) = self.src.clone() else { return };
        if st.bbox[2] < st.bbox[0] {
            return;
        }
        let r = [st.bbox[0] as u32, st.bbox[1] as u32, (st.bbox[2] - st.bbox[0] + 1) as u32, (st.bbox[3] - st.bbox[1] + 1) as u32];
        match st.tool {
            Tool::Keep | Tool::Erase => {
                let data = Self::read_rect(&st.before, src.w, r);
                self.undo.push(Patch { r, data });
                self.redo.clear();
                let mut total: usize = self.undo.iter().map(|p| p.data.len()).sum();
                while total > UNDO_BYTES && self.undo.len() > 1 {
                    total -= self.undo.remove(0).data.len();
                }
                self.after_edit(ctx, r);
            }
            Tool::Refine => {
                let Some(alpha) = &self.alpha else { return };
                // região com margem (cores conhecidas em volta do traço)
                let rad = st.radius.round().max(2.0) as u32;
                let m = (rad * 4).max(24);
                let x0 = r[0].saturating_sub(m);
                let y0 = r[1].saturating_sub(m);
                let x1 = (r[0] + r[2] + m).min(src.w);
                let y1 = (r[1] + r[3] + m).min(src.h);
                let reg = [x0, y0, x1 - x0, y1 - y0];
                let crop_a = Self::read_rect(alpha, src.w, reg);
                let sel = Self::read_rect(&st.cov, src.w, r);
                let (tx, rx) = mpsc::channel();
                let c = ctx.clone();
                let radius = (rad / 2).max(3);
                std::thread::spawn(move || {
                    let mut rgba = Vec::with_capacity((reg[2] * reg[3] * 4) as usize);
                    for y in reg[1]..reg[1] + reg[3] {
                        let a = ((y * src.w + reg[0]) * 4) as usize;
                        rgba.extend_from_slice(&src.rgba[a..a + (reg[2] * 4) as usize]);
                    }
                    let mut a = crop_a;
                    let inner = MRect { x: (r[0] - x0) as i32, y: (r[1] - y0) as i32, w: r[2] as i32, h: r[3] as i32 };
                    let res = matte::refine(&rgba, reg[2], reg[3], &mut a, inner, radius, 1.0, Some(&sel)).map(|_| (reg, a));
                    let _ = tx.send(res);
                    c.request_repaint();
                });
                self.refine_rx = Some(rx);
            }
        }
    }

    // ------------------------------------------------------------ interface

    pub fn panel(&mut self, ui: &mut egui::Ui) -> Option<CutAct> {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let mut act = None;
        let mut close = false;
        egui::Frame::new().fill(p.layer).stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(24)).inner_margin(egui::Margin::same(18)).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::SCISSORS).font(font(20.0)).color(p.primary));
                ui.label(widgets::title("Remover fundo", 17.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::icon_button_sized(ui, icons::X, "Fechar", 30.0, None).clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(2.0);
            ui.add(egui::Label::new(widgets::muted(ui, "A IA separa o assunto do fundo, com cabelo e bordas finas. Corrija com os pincéis. Tudo neste computador.")).wrap());
            ui.add_space(10.0);
            if self.engine == Some(false) {
                self.engine_card(ui, &ctx);
                return;
            }
            if self.src.is_none() {
                if let Some(e) = &self.src_err {
                    ui.label(RichText::new(e).font(font(12.5)).color(p.warning));
                } else {
                    widgets::loading_indicator(ui, 28.0);
                }
                return;
            }
            if let Some((_, t0)) = &self.auto_rx {
                ui.label(RichText::new("Encontrando o assunto…").font(font_semibold(13.0)));
                ui.add_space(4.0);
                widgets::linear_progress(ui, None);
                ui.add_space(4.0);
                ui.label(RichText::new(format!("{} · costuma levar de 2 a 15 s", fmt_secs(t0.elapsed().as_secs_f64()))).font(font(12.0)).color(p.text_muted));
                return;
            }
            if let Some(e) = self.auto_err.clone() {
                ui.label(RichText::new(format!("Não foi possível recortar: {e}")).font(font(12.5)).color(p.warning));
                ui.add_space(8.0);
                if widgets::button(ui, BtnKind::Tonal, Some(icons::ARROW_CLOCKWISE), "Tentar de novo").clicked() {
                    self.start_auto(&ctx);
                }
                return;
            }
            if self.alpha.is_none() {
                return;
            }
            egui::TopBottomPanel::bottom("cut-actions")
                .show_separator_line(true)
                .frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 0, top: 12, bottom: 0 }))
                .show_inside(ui, |ui| act = self.actions_ui(ui, &ctx));
            egui::CentralPanel::default().frame(egui::Frame::new()).show_inside(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.tools_ui(ui, &ctx));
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
            ui.add(egui::Label::new(RichText::new("Para remover fundos, o FiIMG precisa do motor de IA e do modelo de recorte (cerca de 90 MB). Ele é baixado uma vez e fica instalado.").font(font(13.0))).wrap());
            if let Some(m) = &self.install_msg {
                ui.add_space(4.0);
                ui.label(RichText::new(m).font(font(12.5)).color(p.warning));
            }
            ui.add_space(8.0);
            let label = if self.installer.fetching() { "Buscando…" } else { "Baixar o componente" };
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::DOWNLOAD_SIMPLE), label, 38.0, !self.installer.busy()).clicked() {
                self.install_msg = None;
                self.installer.request_module(ctx, matte::ENGINE_MODULE, "Remoção de fundo com IA");
            }
        });
    }

    fn tools_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        let busy = self.refine_rx.is_some();
        ui.label(RichText::new("Pincel").font(font(13.0)).strong().color(p.primary));
        ui.add_space(4.0);
        let mut tool = self.tool;
        let opts = vec![
            (Tool::Keep, Some(icons::PAINT_BRUSH), "Manter", "Devolve partes que a IA tirou"),
            (Tool::Erase, Some(icons::ERASER), "Apagar", "Tira partes que sobraram"),
            (Tool::Refine, Some(icons::MAGIC_WAND), "Refinar", "Pinte sobre cabelo ou bordas finas"),
        ];
        if widgets::segmented_ex(ui, &mut tool, opts, 36.0, true) {
            self.tool = tool;
        }
        ui.add_space(2.0);
        let hint = match self.tool {
            Tool::Keep => "Pinte onde o assunto deve aparecer.",
            Tool::Erase => "Pinte onde o fundo deve sumir.",
            Tool::Refine => "Passe sobre cabelo, pelos ou bordas difíceis, cobrindo um pouco do fundo em volta.",
        };
        ui.add(egui::Label::new(RichText::new(hint).font(font(11.5)).color(p.text_muted)).wrap());
        ui.add_space(8.0);
        let w = ui.available_width();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Tamanho").font(font(13.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format!("{} px", self.size.round() as i32)).font(font(12.5)).color(p.text_muted));
            });
        });
        let mut s = (self.size / 4.0).ln() / 100f32.ln(); // escala logarítmica 4..400
        if widgets::slider(ui, &mut s, 0.0..=1.0, w).changed() {
            self.size = 4.0 * 100f32.powf(s);
        }
        if self.tool != Tool::Refine {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Dureza da borda").font(font(13.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{}%", (self.hardness * 100.0).round() as i32)).font(font(12.5)).color(p.text_muted));
                });
            });
            if widgets::slider(ui, &mut self.hardness, 0.0..=1.0, w).drag_stopped() {
                let _ = core::settings::set("img.cut_hard", &format!("{:.2}", self.hardness));
            }
        }
        ui.label(RichText::new("[ e ] mudam o tamanho. Roda do mouse: zoom; botão do meio ou espaço: mover.").font(font(11.5)).color(p.text_muted));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let can_undo = !self.undo.is_empty() && !busy;
            let can_redo = !self.redo.is_empty() && !busy;
            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::ARROW_U_UP_LEFT), "Desfazer", 34.0, can_undo).on_hover_text("Ctrl+Z").clicked() {
                self.undo_redo(ctx, true);
            }
            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::ARROW_U_UP_RIGHT), "Refazer", 34.0, can_redo).on_hover_text("Ctrl+Y").clicked() {
                self.undo_redo(ctx, false);
            }
        });
        ui.add_space(2.0);
        if widgets::button(ui, BtnKind::Text, Some(icons::ARROW_COUNTER_CLOCKWISE), "Voltar ao recorte da IA").clicked() && !busy {
            self.reset(ctx);
        }
        ui.add_space(10.0);
        ui.label(RichText::new("Ver").font(font(13.0)).strong().color(p.primary));
        ui.add_space(4.0);
        let mut view = self.view;
        let opts = vec![
            (View::Result, None, "Resultado", "Como vai ficar"),
            (View::Overlay, None, "Destaque", "Original com o fundo removido em vermelho"),
            (View::Mask, None, "Máscara", "Branco = assunto, preto = fundo"),
        ];
        if widgets::segmented_ex(ui, &mut view, opts, 34.0, true) {
            self.view = view;
        }
        if self.view == View::Result {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Mostrar o fundo removido (fraco)").font(font(12.5)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    widgets::switch(ui, &mut self.ghost);
                });
            });
        }
        ui.add_space(10.0);
        ui.label(RichText::new("Fundo").font(font(13.0)).strong().color(p.primary));
        ui.add_space(4.0);
        let mut bg = self.bg;
        let opts = vec![
            (Bg::Clear, None, "Nenhum", "Transparente: salva em PNG com transparência"),
            (Bg::White, None, "Branco", ""),
            (Bg::Black, None, "Preto", ""),
            (Bg::Custom, None, "Cor", "Escolha uma cor"),
        ];
        if widgets::segmented_ex(ui, &mut bg, opts, 34.0, true) {
            self.bg = bg;
        }
        if self.bg == Bg::Custom {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Cor do fundo").font(font(12.5)));
                egui::color_picker::color_edit_button_srgba(ui, &mut self.custom, egui::color_picker::Alpha::Opaque);
            });
        }
        ui.add_space(8.0);
    }

    fn actions_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) -> Option<CutAct> {
        let p = theme::palette(ctx);
        let mut act = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Recortar nas bordas do assunto").font(font(12.5)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::switch(ui, &mut self.crop).changed() {
                    let _ = core::settings::set_bool("img.cut_crop", self.crop);
                }
            });
        });
        ui.add_space(8.0);
        let saving = self.save_rx.is_some();
        let busy = self.refine_rx.is_some() || self.stroke.is_some();
        if widgets::button_sized(ui, BtnKind::Filled, Some(icons::FLOPPY_DISK), if saving { "Salvando…" } else { "Salvar como…" }, 40.0, !saving && !busy).clicked() {
            self.save();
        }
        if let Some(path) = &self.saved {
            ui.add_space(6.0);
            if widgets::button(ui, BtnKind::Text, Some(icons::IMAGE), "Abrir a imagem salva").clicked() {
                act = Some(CutAct::Open(path.clone()));
            }
        }
        ui.add_space(8.0);
        let status = if self.refine_rx.is_some() {
            "Refinando a borda…".to_string()
        } else {
            format!("Recorte da IA em {} · {}", fmt_secs(self.secs), self.device)
        };
        ui.add(egui::Label::new(RichText::new(status).font(font(11.5)).color(p.text_muted)).truncate());
        act
    }

    /// Teclas do editor (chamar só com o painel aberto).
    pub fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.alpha.is_none() || ctx.wants_keyboard_input() {
            return;
        }
        let (undo, redo, smaller, bigger) = ctx.input(|i| {
            (
                i.modifiers.command && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
                i.modifiers.command && (i.key_pressed(egui::Key::Y) || (i.modifiers.shift && i.key_pressed(egui::Key::Z))),
                i.key_pressed(egui::Key::OpenBracket),
                i.key_pressed(egui::Key::CloseBracket),
            )
        });
        if undo {
            self.undo_redo(ctx, true);
        }
        if redo {
            self.undo_redo(ctx, false);
        }
        if smaller {
            self.size = (self.size / 1.25).max(4.0);
        }
        if bigger {
            self.size = (self.size * 1.25).min(400.0);
        }
        if smaller || bigger {
            let _ = core::settings::set("img.cut_size", &format!("{:.0}", self.size));
        }
    }

    /// Pinta a textura da tela (as partes que mudaram).
    fn sync_texture(&mut self, ctx: &egui::Context) {
        let Some(src) = self.src.clone() else { return };
        let key = (self.view, self.ghost);
        let full = [0, 0, src.dw, src.dh];
        let r = if self.tex.is_none() || self.built != Some(key) { Some(full) } else { self.dirty };
        let Some(r) = r else { return };
        self.dirty = None;
        self.built = Some(key);
        let has_alpha = self.alpha.is_some();
        let mut img = egui::ColorImage::new([r[2] as usize, r[3] as usize], vec![Color32::TRANSPARENT; (r[2] * r[3]) as usize]);
        for y in 0..r[3] {
            for x in 0..r[2] {
                let i = ((r[1] + y) * src.dw + r[0] + x) as usize;
                let o = &src.disp[i * 4..i * 4 + 4];
                let a = if has_alpha { self.disp_alpha[i] } else { 255 };
                let c = match (self.view, has_alpha) {
                    (_, false) => Color32::from_rgba_unmultiplied(o[0], o[1], o[2], o[3]),
                    (View::Mask, _) => Color32::from_gray(a),
                    (View::Overlay, _) => {
                        let k = (255 - a) as f32 / 255.0 * 0.6;
                        let m = |v: u8, t: f32| (v as f32 * (1.0 - k) + t * k).round() as u8;
                        Color32::from_rgb(m(o[0], 235.0), m(o[1], 40.0), m(o[2], 60.0))
                    }
                    (View::Result, _) => {
                        let f = self.disp_fg.as_ref().map(|f| &f[i * 4..i * 4 + 3]).unwrap_or(&o[..3]);
                        let a = if self.ghost { a.max(60) } else { a };
                        Color32::from_rgba_unmultiplied(f[0], f[1], f[2], ((a as u32 * o[3] as u32) / 255) as u8)
                    }
                };
                img.pixels[(y * r[2] + x) as usize] = c;
            }
        }
        let opts = egui::TextureOptions::LINEAR;
        match &mut self.tex {
            Some(t) if r != full || t.size() == [src.dw as usize, src.dh as usize] => t.set_partial([r[0] as usize, r[1] as usize], img, opts),
            _ => self.tex = Some(ctx.load_texture("cut-view", img, opts)),
        }
    }

    fn checker(&mut self, ctx: &egui::Context) -> egui::TextureId {
        self.checker
            .get_or_insert_with(|| {
                let mut img = egui::ColorImage::new([16, 16], vec![Color32::WHITE; 256]);
                for y in 0..16 {
                    for x in 0..16 {
                        if (x / 8 + y / 8) % 2 == 1 {
                            img.pixels[y * 16 + x] = Color32::from_gray(204);
                        }
                    }
                }
                let opts = egui::TextureOptions { magnification: egui::TextureFilter::Nearest, minification: egui::TextureFilter::Nearest, wrap_mode: egui::TextureWrapMode::Repeat, mipmap_mode: None };
                ctx.load_texture("cut-checker", img, opts)
            })
            .id()
    }

    /// Área central: a imagem editável (zoom, mover, pincéis).
    pub fn canvas(&mut self, ui: &mut egui::Ui, area: Rect) {
        let ctx = ui.ctx().clone();
        let Some(src) = self.src.clone() else { return };
        self.sync_texture(&ctx);
        let painter = ui.painter_at(area);
        painter.rect_filled(area, CornerRadius::same(24), Color32::from_rgb(28, 28, 32));
        let inner = area.shrink(16.0);
        let fit = (inner.width() / src.w as f32).min(inner.height() / src.h as f32);
        let scale = fit * self.zoom; // pontos da tela por px da foto
        let size = Vec2::new(src.w as f32, src.h as f32) * scale;
        let rect = Rect::from_center_size(inner.center() + self.pan, size);
        let resp = ui.interact(area, ui.id().with("cut-canvas"), Sense::click_and_drag());
        let hover = resp.hover_pos();
        // zoom com a roda, em volta do ponteiro
        if let Some(hp) = hover {
            let scroll = ctx.input(|i| i.smooth_scroll_delta.y + i.zoom_delta().ln() * 400.0);
            if scroll.abs() > 0.0 {
                let old = self.zoom;
                self.zoom = (self.zoom * (scroll * 0.0025).exp()).clamp(0.25, (64.0 / fit.max(1e-3)).max(1.0));
                let k = self.zoom / old;
                let c = inner.center() + self.pan;
                self.pan += (hp - c) * (1.0 - k);
            }
        }
        let space = ctx.input(|i| i.key_down(egui::Key::Space));
        let panning = ctx.input(|i| i.pointer.middle_down()) || (space && resp.dragged());
        if panning {
            self.pan += ctx.input(|i| i.pointer.delta());
        }
        let to_img = |pos: Pos2| Pos2::new((pos.x - rect.left()) / scale, (pos.y - rect.top()) / scale);
        let editable = self.alpha.is_some() && self.refine_rx.is_none();
        let radius = self.brush_radius_px(scale);
        if editable && !panning && !space {
            if resp.drag_started_by(egui::PointerButton::Primary) || (resp.clicked() && self.stroke.is_none()) {
                if let Some(pos) = resp.interact_pointer_pos() {
                    self.begin_stroke(to_img(pos), radius);
                }
            }
            if self.stroke.is_some() && resp.dragged_by(egui::PointerButton::Primary) {
                if let Some(pos) = resp.interact_pointer_pos() {
                    self.stroke_to(to_img(pos));
                }
            }
        }
        if self.stroke.is_some() && (resp.drag_stopped() || resp.clicked() || !ctx.input(|i| i.pointer.primary_down())) {
            self.end_stroke(&ctx);
        }
        self.sync_texture(&ctx);
        // fundo atrás do recorte
        let show_bg = self.view == View::Result && self.alpha.is_some();
        if show_bg {
            let clip = rect.intersect(area);
            match self.bg {
                Bg::Clear => {
                    let id = self.checker(&ctx);
                    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(clip.width() / 16.0, clip.height() / 16.0));
                    painter.image(id, clip, uv, Color32::WHITE);
                }
                Bg::White => {
                    painter.rect_filled(clip, 0.0, Color32::WHITE);
                }
                Bg::Black => {
                    painter.rect_filled(clip, 0.0, Color32::BLACK);
                }
                Bg::Custom => {
                    painter.rect_filled(clip, 0.0, self.custom);
                }
            }
        }
        if let Some(t) = &self.tex {
            painter.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        // traço do Refinar (área que será analisada)
        if let Some(st) = &self.stroke {
            if st.tool == Tool::Refine {
                let col = Color32::from_rgba_unmultiplied(120, 170, 255, 90);
                let r = st.radius * scale;
                for w in st.pts.windows(2) {
                    let a = rect.min + w[0].to_vec2() * scale;
                    let b = rect.min + w[1].to_vec2() * scale;
                    painter.line_segment([a, b], Stroke::new(r * 2.0, col));
                }
                for pt in &st.pts {
                    painter.circle_filled(rect.min + pt.to_vec2() * scale, r, col);
                }
            }
        }
        // indicador de trabalho
        let chip = |pos: Pos2, align: egui::Align2, text: &str| {
            let g = painter.layout_no_wrap(text.to_string(), font_semibold(12.5), Color32::WHITE);
            let r = align.anchor_size(pos, g.size() + Vec2::new(20.0, 10.0));
            painter.rect_filled(r, CornerRadius::same(12), Color32::from_black_alpha(170));
            painter.galley(r.min + Vec2::new(10.0, 5.0), g, Color32::WHITE);
        };
        if self.auto_rx.is_some() {
            chip(area.center_top() + Vec2::new(0.0, 14.0), egui::Align2::CENTER_TOP, "Encontrando o assunto…");
        } else if self.refine_rx.is_some() {
            chip(area.center_top() + Vec2::new(0.0, 14.0), egui::Align2::CENTER_TOP, "Refinando a borda…");
        }
        let zoom_txt = format!("{}%", (scale * ctx.pixels_per_point() * 100.0).round() as i32);
        chip(area.left_bottom() + Vec2::new(14.0, -14.0), egui::Align2::LEFT_BOTTOM, &zoom_txt);
        // botão "Ajustar à tela"
        if (self.zoom - 1.0).abs() > 1e-3 || self.pan != Vec2::ZERO {
            let br = Rect::from_min_size(area.left_bottom() + Vec2::new(14.0 + 64.0, -14.0 - 30.0), Vec2::new(30.0, 30.0));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(br));
            if widgets::icon_button_sized(&mut child, icons::FOCUS_CENTERED, "Ajustar à tela", 30.0, Some(Color32::WHITE)).clicked() {
                self.zoom = 1.0;
                self.pan = Vec2::ZERO;
            }
        }
        // cursor do pincel
        if let Some(hp) = hover {
            if editable && !space && area.contains(hp) {
                ctx.set_cursor_icon(egui::CursorIcon::None);
                let r = self.size / 2.0;
                painter.circle_stroke(hp, r, Stroke::new(2.5_f32, Color32::from_black_alpha(150)));
                painter.circle_stroke(hp, r, Stroke::new(1.2_f32, Color32::WHITE));
                if self.tool == Tool::Erase {
                    painter.line_segment([hp - Vec2::new(4.0, 0.0), hp + Vec2::new(4.0, 0.0)], Stroke::new(1.5_f32, Color32::WHITE));
                } else if self.tool == Tool::Keep {
                    painter.line_segment([hp - Vec2::new(4.0, 0.0), hp + Vec2::new(4.0, 0.0)], Stroke::new(1.5_f32, Color32::WHITE));
                    painter.line_segment([hp - Vec2::new(0.0, 4.0), hp + Vec2::new(0.0, 4.0)], Stroke::new(1.5_f32, Color32::WHITE));
                }
            } else if space || panning {
                ctx.set_cursor_icon(egui::CursorIcon::Grab);
            }
        }
        if self.stroke.is_some() {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(w: u32, h: u32) -> Source {
        let rgba: Vec<u8> = (0..w * h).flat_map(|i| [(i % 251) as u8, 100, 200, 255]).collect();
        Source { path: PathBuf::from("/tmp/x.png"), disp: rgba.clone(), rgba, w, h, dw: w, dh: h }
    }

    #[test]
    fn compose_transparent_colored_and_cropped() {
        let s = src(40, 30);
        let mut alpha = vec![0u8; 40 * 30];
        for y in 10..20 {
            for x in 5..15 {
                alpha[y * 40 + x] = 255;
            }
        }
        alpha[15 * 40 + 15] = 128;
        let fg = s.rgba.clone();
        let (img, w, h) = compose(&s, &alpha, &fg, None, false);
        assert_eq!((w, h), (40, 30));
        assert_eq!(img[(12 * 40 + 6) * 4 + 3], 255);
        assert_eq!(img[3], 0);
        let (img, _, _) = compose(&s, &alpha, &fg, Some(Color32::WHITE), false);
        assert_eq!(&img[0..4], &[255, 255, 255, 255]);
        let i = (15 * 40 + 15) * 4;
        assert_eq!(img[i + 1], ((100u32 * 128 + 255 * 127 + 127) / 255) as u8);
        // recorte: caixa do assunto + margem de 4 px
        let (_, w, h) = compose(&s, &alpha, &fg, None, true);
        assert_eq!((w, h), (11 + 8, 10 + 8));
        assert_eq!(subject_box(&vec![0u8; 100], 10, 10), None);
    }

    #[test]
    fn erase_then_undo_and_redo() {
        let ctx = egui::Context::default();
        let mut c = Cutout::default();
        let s = Arc::new(src(64, 48));
        c.disp_alpha = vec![255; 64 * 48];
        c.src = Some(s);
        c.alpha = Some(vec![255; 64 * 48]);
        c.tool = Tool::Erase;
        c.hardness = 1.0;
        c.begin_stroke(Pos2::new(10.0, 24.0), 5.0);
        c.stroke_to(Pos2::new(50.0, 24.0));
        c.end_stroke(&ctx);
        let a = c.alpha.clone().unwrap();
        assert_eq!(a[24 * 64 + 30], 0, "a borracha não apagou");
        assert_eq!(a[5 * 64 + 30], 255, "apagou fora do traço");
        assert_eq!(c.disp_alpha[24 * 64 + 30], 0, "a tela não foi atualizada");
        c.undo_redo(&ctx, true);
        assert!(c.alpha.as_ref().unwrap().iter().all(|&v| v == 255), "desfazer não voltou tudo");
        c.undo_redo(&ctx, false);
        assert_eq!(c.alpha.as_ref().unwrap(), &a, "refazer não reaplicou");
        // Manter devolve
        c.tool = Tool::Keep;
        c.begin_stroke(Pos2::new(30.0, 24.0), 4.0);
        c.end_stroke(&ctx);
        assert_eq!(c.alpha.as_ref().unwrap()[24 * 64 + 30], 255);
        assert_eq!(c.undo.len(), 2);
    }
}
