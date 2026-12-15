//! Compositor na placa de vídeo (wgpu: DirectX 12 ou Vulkan no Windows,
//! Vulkan ou OpenGL no Linux). Recebe o mesmo plano do compositor da CPU
//! (`compose::plan`) e desenha cada camada como um passo de tela cheia; os
//! efeitos de cor, LUT, fundo verde, desfoque, brilho e VHS viram passos
//! também. O glitch continua na CPU (só para a camada que o usa).
//!
//! A CPU é a alternativa automática: sem placa compatível, com driver que
//! falha ou se o usuário desligar, `try_render` devolve `None` e o quadro sai
//! pela CPU, que também é a referência dos testes de ouro.

use super::compose::{Bg, Geo, LayerOp, Plan, Sources};
use super::fx::{self, Lut3};
use super::media::Frame;
use super::project::{Blend, EffectKind, Filter};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use wgpu::util::DeviceExt;

const RGBA8: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

// ---------------------------------------------------------------- global

static ENABLED: AtomicBool = AtomicBool::new(true);
static SHARED: OnceLock<Result<Arc<Ctx>, String>> = OnceLock::new();
static FAILED: Mutex<Option<String>> = Mutex::new(None);

/// Liga ou desliga o uso da placa de vídeo (opção do usuário).
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// A opção do usuário (não diz se há placa).
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn env_mode() -> String {
    std::env::var("FILUME_GPU").unwrap_or_default().to_ascii_lowercase()
}

/// Situação do compositor, para mostrar na interface.
pub fn status() -> String {
    if !is_enabled() || matches!(env_mode().as_str(), "0" | "off" | "cpu") {
        return "Processador (placa de vídeo desligada nas opções)".into();
    }
    if let Some(e) = FAILED.lock().ok().and_then(|f| f.clone()) {
        return format!("Processador (a placa de vídeo falhou: {e})");
    }
    match SHARED.get() {
        None => "Placa de vídeo (ainda não usada)".into(),
        Some(Ok(c)) => format!("Placa de vídeo: {}", c.name),
        Some(Err(e)) => format!("Processador ({e})"),
    }
}

/// Usando a placa de vídeo agora?
pub fn active() -> bool {
    is_enabled() && FAILED.lock().map(|f| f.is_none()).unwrap_or(false) && matches!(SHARED.get(), Some(Ok(_)))
}

fn shared() -> Option<Arc<Ctx>> {
    SHARED
        .get_or_init(|| {
            let soft = env_mode() == "force";
            Ctx::create(soft).map(Arc::new)
        })
        .as_ref()
        .ok()
        .cloned()
}

/// Tenta desenhar o plano na placa de vídeo. `None` = use a CPU.
pub(crate) fn try_render(plan: &Plan, src: &mut Sources) -> Option<Frame> {
    // os testes da CPU comparam valores exatos; os de ouro usam `State` direto
    if cfg!(test) || !src.allow_gpu || !is_enabled() || matches!(env_mode().as_str(), "0" | "off" | "cpu") {
        return None;
    }
    if FAILED.lock().map(|f| f.is_some()).unwrap_or(true) || matches!(plan.bg, Bg::Clear) {
        return None;
    }
    let ctx = shared()?;
    if plan.w > ctx.max_dim || plan.h > ctx.max_dim || plan.w == 0 || plan.h == 0 {
        return None;
    }
    let st = src.gpu.get_or_insert_with(|| State::new(ctx));
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| st.render(plan)));
    match r {
        Ok(Ok(f)) => Some(f),
        Ok(Err(e)) => {
            give_up(e, src);
            None
        }
        Err(p) => {
            let msg = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_else(|| "pânico".into());
            give_up(msg, src);
            None
        }
    }
}

fn give_up(e: String, src: &mut Sources) {
    eprintln!("FiMotion: placa de vídeo desligada, voltando ao processador: {e}");
    src.gpu = None;
    if let Ok(mut f) = FAILED.lock() {
        *f = Some(e);
    }
}

// ---------------------------------------------------------------- contexto

struct Pipe {
    pipe: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

/// Dispositivo e passos compilados (um por processo).
pub struct Ctx {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pub name: String,
    max_dim: u32,
    float: wgpu::TextureFormat,
    error: Arc<Mutex<Option<String>>>,
    composite: Pipe,
    color: Pipe,
    down: Pipe,
    boxp: Pipe,
    up: Pipe,
    bright: Pipe,
    glow: Pipe,
    shift: Pipe,
    dummy_grid: wgpu::TextureView,
    dummy_lut: wgpu::TextureView,
}

fn rank(t: wgpu::DeviceType) -> u32 {
    match t {
        wgpu::DeviceType::DiscreteGpu => 0,
        wgpu::DeviceType::IntegratedGpu => 1,
        wgpu::DeviceType::VirtualGpu => 2,
        wgpu::DeviceType::Other => 3,
        wgpu::DeviceType::Cpu => 4,
    }
}

impl Ctx {
    /// Abre a melhor placa. `software` aceita rasterizadores na CPU
    /// (llvmpipe, WARP): servem para testes, mas são mais lentos que o
    /// compositor da CPU.
    pub fn create(software: bool) -> Result<Ctx, String> {
        let backends = if cfg!(windows) { wgpu::Backends::DX12 | wgpu::Backends::VULKAN } else { wgpu::Backends::VULKAN | wgpu::Backends::GL };
        let inst = wgpu::Instance::new(&wgpu::InstanceDescriptor { backends, ..Default::default() });
        let mut adapters: Vec<wgpu::Adapter> = inst
            .enumerate_adapters(backends)
            .into_iter()
            .filter(|a| software || a.get_info().device_type != wgpu::DeviceType::Cpu)
            .collect();
        // a melhor primeiro; no empate, DX12/Vulkan antes do OpenGL
        adapters.sort_by_key(|a| {
            let i = a.get_info();
            (rank(i.device_type), (i.backend == wgpu::Backend::Gl) as u32)
        });
        let mut last = "nenhuma placa de vídeo compatível".to_string();
        for a in adapters {
            match Ctx::open(a) {
                Ok(c) => return Ok(c),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn open(adapter: wgpu::Adapter) -> Result<Ctx, String> {
        let info = adapter.get_info();
        let al = adapter.limits();
        let limits = wgpu::Limits::downlevel_defaults().using_resolution(al.clone());
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("FiMotion compositor"),
            required_features: wgpu::Features::empty(),
            required_limits: limits.clone(),
            memory_hints: wgpu::MemoryHints::Performance,
            ..Default::default()
        }))
        .map_err(|e| format!("{}: {e}", info.name))?;
        let error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let e2 = error.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            if let Ok(mut s) = e2.lock() {
                if s.is_none() {
                    *s = Some(e.to_string());
                }
            }
        }));
        let float = {
            let f = adapter.get_texture_format_features(wgpu::TextureFormat::Rgba32Float);
            if f.allowed_usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT) {
                wgpu::TextureFormat::Rgba32Float
            } else {
                wgpu::TextureFormat::Rgba16Float
            }
        };
        let common = include_str!("gpu.wgsl");
        let module = |name: &str, body: &str| -> Result<wgpu::ShaderModule, String> {
            device.push_error_scope(wgpu::ErrorFilter::Validation);
            let m = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(name),
                source: wgpu::ShaderSource::Wgsl(format!("{common}\n{body}").into()),
            });
            match pollster::block_on(device.pop_error_scope()) {
                Some(e) => Err(format!("{}: shader {name}: {e}", info.name)),
                None => Ok(m),
            }
        };
        let m_comp = module("composite", include_str!("gpu_composite.wgsl"))?;
        let m_color = module("color", include_str!("gpu_color.wgsl"))?;
        let m_misc = module("misc", include_str!("gpu_misc.wgsl"))?;
        use wgpu::TextureViewDimension as D;
        let d2 = D::D2;
        let make = |m: &wgpu::ShaderModule, entry: &str, texs: &[D], target: wgpu::TextureFormat| -> Pipe {
            let mut entries = vec![wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }];
            for (i, d) in texs.iter().enumerate() {
                entries.push(wgpu::BindGroupLayoutEntry {
                    binding: i as u32 + 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: *d,
                        multisampled: false,
                    },
                    count: None,
                });
            }
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(entry), entries: &entries });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(entry), bind_group_layouts: &[&layout], push_constant_ranges: &[] });
            let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pl),
                vertex: wgpu::VertexState { module: m, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: m,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState { format: target, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                multiview: None,
                cache: None,
            });
            Pipe { pipe, layout }
        };
        device.push_error_scope(wgpu::ErrorFilter::Validation);
        let composite = make(&m_comp, "fs", &[d2, d2, d2], RGBA8);
        let color = make(&m_color, "fs", &[d2, D::D3], RGBA8);
        let down = make(&m_misc, "fs_down", &[d2], float);
        let boxp = make(&m_misc, "fs_box", &[d2], float);
        let up = make(&m_misc, "fs_up", &[d2], RGBA8);
        let bright = make(&m_misc, "fs_bright", &[d2], RGBA8);
        let glow = make(&m_misc, "fs_glow", &[d2, d2], RGBA8);
        let shift = make(&m_misc, "fs_shift", &[d2], RGBA8);
        if let Some(e) = pollster::block_on(device.pop_error_scope()) {
            return Err(format!("{}: shaders: {e}", info.name));
        }
        let tex = |dim: wgpu::TextureDimension, fmt: wgpu::TextureFormat, data: &[u8], bpr: u32| {
            let t = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: dim,
                format: fmt,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                t.as_image_copy(),
                data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: Some(1) },
                wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            );
            t.create_view(&Default::default())
        };
        let dummy_grid = tex(wgpu::TextureDimension::D2, wgpu::TextureFormat::R32Float, &[0; 4], 4);
        let dummy_lut = tex(wgpu::TextureDimension::D3, wgpu::TextureFormat::Rgba32Float, &[0; 16], 16);
        let name = format!("{} ({:?})", info.name, info.backend);
        Ok(Ctx {
            device,
            queue,
            name,
            max_dim: limits.max_texture_dimension_2d,
            float,
            error,
            composite,
            color,
            down,
            boxp,
            up,
            bright,
            glow,
            shift,
            dummy_grid,
            dummy_lut,
        })
    }

    fn take_error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|mut e| e.take())
    }
}

// ---------------------------------------------------------------- estado

struct Tex {
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    w: u32,
    h: u32,
    fmt: wgpu::TextureFormat,
}

/// Texturas guardadas de um `Sources` (imagens, textos, LUTs) e as de trabalho.
pub struct State {
    ctx: Arc<Ctx>,
    images: HashMap<usize, (Weak<Frame>, Tex)>,
    luts: HashMap<usize, (Weak<Lut3>, wgpu::TextureView)>,
    pool: Vec<Tex>,
    used: Vec<Tex>,
}

type Uni = [[f32; 4]; 16];

/// Origem de uma textura dentro do quadro (guardada ou de trabalho).
#[derive(Clone, Copy)]
enum Ref {
    Img(usize),
    Used(usize),
}

impl State {
    pub fn new(ctx: Arc<Ctx>) -> State {
        State { ctx, images: HashMap::new(), luts: HashMap::new(), pool: Vec::new(), used: Vec::new() }
    }

    fn view(&self, r: Ref) -> &wgpu::TextureView {
        match r {
            Ref::Img(k) => &self.images[&k].1.view,
            Ref::Used(i) => &self.used[i].view,
        }
    }

    fn dims(&self, r: Ref) -> (u32, u32) {
        let t = match r {
            Ref::Img(k) => &self.images[&k].1,
            Ref::Used(i) => &self.used[i],
        };
        (t.w, t.h)
    }

    /// Textura de trabalho (vale até o fim do quadro).
    fn take(&mut self, w: u32, h: u32, fmt: wgpu::TextureFormat) -> Ref {
        let t = match self.pool.iter().position(|t| t.w == w && t.h == h && t.fmt == fmt) {
            Some(i) => self.pool.swap_remove(i),
            None => {
                let tex = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: fmt,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::COPY_DST
                        | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                let view = tex.create_view(&Default::default());
                Tex { tex, view, w, h, fmt }
            }
        };
        self.used.push(t);
        Ref::Used(self.used.len() - 1)
    }

    fn upload_into(&self, t: &wgpu::Texture, f: &Frame) {
        self.ctx.queue.write_texture(
            t.as_image_copy(),
            &f.px,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(f.w * 4), rows_per_image: Some(f.h) },
            wgpu::Extent3d { width: f.w, height: f.h, depth_or_array_layers: 1 },
        );
    }

    /// Imagem enviada à placa (fica guardada enquanto o `Arc` existir).
    fn image(&mut self, img: &Arc<Frame>) -> Ref {
        let key = Arc::as_ptr(img) as usize;
        if let Some((w, _)) = self.images.get(&key) {
            if w.upgrade().is_some_and(|a| Arc::ptr_eq(&a, img)) {
                return Ref::Img(key);
            }
        }
        if let Some((_, old)) = self.images.remove(&key) {
            self.pool.push(old);
        }
        // grande demais para a placa: reduz antes
        let mut small: Option<Frame> = None;
        loop {
            let f = small.as_ref().unwrap_or(img);
            if f.w <= self.ctx.max_dim && f.h <= self.ctx.max_dim {
                break;
            }
            small = Some(super::compose::halve_pub(f));
        }
        let f = small.as_ref().unwrap_or(img);
        self.take(f.w, f.h, RGBA8);
        let t = self.used.pop().expect("textura");
        self.upload_into(&t.tex, f);
        self.images.insert(key, (Arc::downgrade(img), t));
        Ref::Img(key)
    }

    /// Quadro só desta vez (resultado do efeito na CPU, por exemplo).
    fn temp_image(&mut self, f: &Frame) -> Ref {
        let r = self.take(f.w, f.h, RGBA8);
        if let Ref::Used(i) = r {
            self.upload_into(&self.used[i].tex, f);
        }
        r
    }

    fn lut(&mut self, l: &Arc<Lut3>) -> wgpu::TextureView {
        let key = Arc::as_ptr(l) as usize;
        if let Some((w, v)) = self.luts.get(&key) {
            if w.upgrade().is_some_and(|a| Arc::ptr_eq(&a, l)) {
                return v.clone();
            }
        }
        let (n, data, _, _) = l.raw();
        let mut bytes = Vec::with_capacity(data.len() * 16);
        for c in data {
            for v in [c[0], c[1], c[2], 1.0] {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
        let n = n as u32;
        let tex = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lut"),
            size: wgpu::Extent3d { width: n, height: n, depth_or_array_layers: n },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.ctx.queue.write_texture(
            tex.as_image_copy(),
            &bytes,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(n * 16), rows_per_image: Some(n) },
            wgpu::Extent3d { width: n, height: n, depth_or_array_layers: n },
        );
        let v = tex.create_view(&Default::default());
        self.luts.insert(key, (Arc::downgrade(l), v.clone()));
        v
    }

    fn pass(&self, enc: &mut wgpu::CommandEncoder, pipe: &Pipe, target: Ref, inputs: &[&wgpu::TextureView], u: &Uni) {
        let mut bytes = Vec::with_capacity(256);
        for v in u {
            for x in v {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
        }
        let buf = self.ctx.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: &bytes, usage: wgpu::BufferUsages::UNIFORM });
        let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() }];
        for (i, v) in inputs.iter().enumerate() {
            entries.push(wgpu::BindGroupEntry { binding: i as u32 + 1, resource: wgpu::BindingResource::TextureView(v) });
        }
        let bg = self.ctx.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &pipe.layout, entries: &entries });
        let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: self.view(target),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        rp.set_pipeline(&pipe.pipe);
        rp.set_bind_group(0, &bg, &[]);
        rp.draw(0..3, 0..1);
    }

    fn encoder(&self) -> wgpu::CommandEncoder {
        self.ctx.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None })
    }

    /// Lê a textura de volta (envia o que estiver no codificador).
    fn read(&self, enc: wgpu::CommandEncoder, r: Ref) -> Result<(Frame, wgpu::CommandEncoder), String> {
        let (w, h) = self.dims(r);
        let tex = match r {
            Ref::Img(k) => &self.images[&k].1.tex,
            Ref::Used(i) => &self.used[i].tex,
        };
        let row = w * 4;
        let padded = row.div_ceil(256) * 256;
        let buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("leitura"),
            size: padded as u64 * h as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = enc;
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.ctx.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.ctx.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("placa de vídeo: {e}"))?;
        rx.recv().map_err(|e| e.to_string())?.map_err(|e| format!("leitura: {e}"))?;
        if let Some(e) = self.ctx.take_error() {
            return Err(e);
        }
        let mut f = Frame::new(w, h);
        {
            let data = slice.get_mapped_range();
            for y in 0..h as usize {
                let s = y * padded as usize;
                f.px[y * row as usize..(y + 1) * row as usize].copy_from_slice(&data[s..s + row as usize]);
            }
        }
        buf.unmap();
        Ok((f, self.encoder()))
    }

    /// Desfoque como `fx::soft_blur` (entrada e saída em RGBA 8 bits).
    fn blur(&mut self, enc: &mut wgpu::CommandEncoder, input: Ref, r: f32) -> Ref {
        let (fw, fh) = self.dims(input);
        if r < 0.5 || fw < 2 || fh < 2 {
            return input;
        }
        let ctx = self.ctx.clone();
        let fl = ctx.float;
        // pré-multiplica
        let mut cur = self.take(fw, fh, fl);
        let mut u: Uni = [[0.0; 4]; 16];
        u[0] = [1.0, 1.0, 0.0, 0.0];
        self.pass(enc, &ctx.down, cur, &[self.view(input)], &u);
        let (mut w, mut h, mut r) = (fw, fh, r);
        while r > 4.0 && w > 8 && h > 8 {
            let (nw, nh) = (w / 2, h / 2);
            let next = self.take(nw, nh, fl);
            u[0] = [0.0, 2.0, 0.0, 0.0];
            self.pass(enc, &ctx.down, next, &[self.view(cur)], &u);
            cur = next;
            w = nw;
            h = nh;
            r /= 2.0;
        }
        let ri = r.round().max(1.0);
        for _ in 0..3 {
            for dir in [0.0, 1.0] {
                let next = self.take(w, h, fl);
                u[0] = [dir, ri, 0.0, 0.0];
                self.pass(enc, &ctx.boxp, next, &[self.view(cur)], &u);
                cur = next;
            }
        }
        let out = self.take(fw, fh, RGBA8);
        u[0] = [w as f32 / fw as f32, h as f32 / fh as f32, 0.0, 0.0];
        self.pass(enc, &ctx.up, out, &[self.view(cur)], &u);
        out
    }

    /// Efeitos de pixel da camada (como `fx::apply`), na placa.
    fn effects(&mut self, enc: &mut wgpu::CommandEncoder, input: Ref, l: &LayerOp, k: f32, short: f32) -> Ref {
        let ctx = self.ctx.clone();
        let it = &l.it;
        let (w, h) = self.dims(input);
        let scr = |v: f32| v * short * k;
        let mut cur = input;
        let vhs = fx::amount(it, EffectKind::Vhs);
        if vhs > 0.0 {
            let d = (scr(0.006) * vhs).round();
            if d != 0.0 {
                let next = self.take(w, h, RGBA8);
                let mut u: Uni = [[0.0; 4]; 16];
                u[0][0] = d;
                self.pass(enc, &ctx.shift, next, &[self.view(cur)], &u);
                cur = next;
            }
        }
        let blur_r = scr(0.05) * fx::amount(it, EffectKind::Blur) + l.ex.blur * k;
        if blur_r >= 0.5 {
            cur = self.blur(enc, cur, blur_r);
        }
        // cor
        let mut u: Uni = [[0.0; 4]; 16];
        if let Some(ck) = &it.chroma {
            u[0] = [1.0, ck.color[0] as f32 / 255.0, ck.color[1] as f32 / 255.0, ck.color[2] as f32 / 255.0];
            u[1] = [ck.threshold, ck.smooth, if ck.spill { 1.0 } else { 0.0 }, 0.0];
        }
        let a = it.color;
        u[2] = [a.exposure, a.contrast, a.saturation, a.temperature];
        let (fi, fk) = match it.filter.filter(|(_, a)| *a > 0.0) {
            Some((f, a)) => (filter_index(f) as f32, a),
            None => (-1.0, 0.0),
        };
        u[3] = [a.tint, a.vibrance, fi, fk];
        let lut_k = it.lut.as_ref().map(|l| l.amount.clamp(0.0, 1.0)).unwrap_or(0.0);
        let mut lut_view = ctx.dummy_lut.clone();
        let mut lut_n = 0.0;
        if lut_k > 0.0 {
            if let Some(lut) = &l.lut {
                let (n, _, mn, mx) = lut.raw();
                lut_view = self.lut(lut);
                lut_n = n as f32;
                u[5] = [mn[0], mn[1], mn[2], 0.0];
                u[6] = [mx[0], mx[1], mx[2], 0.0];
            }
        }
        u[4] = [lut_k, lut_n, fx::amount(it, EffectKind::BlackWhite), fx::amount(it, EffectKind::Sepia)];
        u[5][3] = vhs;
        u[6][3] = fx::amount(it, EffectKind::Vignette);
        u[7] = [(l.tl / 41_667).max(0) as f32, scr(0.004).max(1.0), l.ex.dark, l.ex.light];
        let colored = self.take(w, h, RGBA8);
        self.pass(enc, &ctx.color, colored, &[self.view(cur), &lut_view], &u);
        cur = colored;
        let glow = fx::amount(it, EffectKind::Glow);
        if glow > 0.0 {
            let br = self.take(w, h, RGBA8);
            self.pass(enc, &ctx.bright, br, &[self.view(cur)], &[[0.0; 4]; 16]);
            let blurred = self.blur(enc, br, scr(0.03).max(2.0));
            let out = self.take(w, h, RGBA8);
            let mut u: Uni = [[0.0; 4]; 16];
            u[0][0] = glow * 1.3;
            self.pass(enc, &ctx.glow, out, &[self.view(cur), self.view(blurred)], &u);
            cur = out;
        }
        cur
    }

    fn render(&mut self, plan: &Plan) -> Result<Frame, String> {
        let r = self.render_inner(plan);
        // devolve as texturas de trabalho e esquece as imagens que sumiram
        self.pool.append(&mut self.used);
        let dead: Vec<usize> = self.images.iter().filter(|(_, (w, _))| w.strong_count() == 0).map(|(k, _)| *k).collect();
        for k in dead {
            if let Some((_, t)) = self.images.remove(&k) {
                self.pool.push(t);
            }
        }
        self.luts.retain(|_, (w, _)| w.strong_count() > 0);
        if self.pool.len() > 24 {
            let n = self.pool.len() - 24;
            self.pool.drain(..n);
        }
        r
    }

    fn render_inner(&mut self, plan: &Plan) -> Result<Frame, String> {
        let ctx = self.ctx.clone();
        let (w, h) = (plan.w, plan.h);
        let (wf, hf) = (w as f32, h as f32);
        let short = wf.min(hf);
        let mut enc = self.encoder();
        let mut a = self.take(w, h, RGBA8);
        match &plan.bg {
            Bg::Color(c) => {
                let _ = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: self.view(a),
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color { r: c[0] as f64 / 255.0, g: c[1] as f64 / 255.0, b: c[2] as f64 / 255.0, a: 1.0 }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
            }
            Bg::Clear => return Err("fundo transparente só na CPU".into()),
            Bg::Image(f) => {
                if let Ref::Used(i) = a {
                    self.upload_into(&self.used[i].tex, f);
                }
            }
        }
        for l in &plan.layers {
            let needs_cpu = fx::amount(&l.it, EffectKind::Glitch) > 0.0;
            let src = match &l.img {
                None => {
                    if needs_cpu {
                        let (cur, e) = self.read(enc, a)?;
                        enc = e;
                        let f = fx::apply(&cur, &l.it, l.tl, l.lut.as_deref(), l.ex, 1.0, short);
                        self.temp_image(&f)
                    } else {
                        self.effects(&mut enc, a, l, 1.0, short)
                    }
                }
                Some(img) => {
                    if img.w == 0 || img.h == 0 {
                        continue;
                    }
                    if l.fx && needs_cpu {
                        let f = fx::apply(img, &l.it, l.tl, l.lut.as_deref(), l.ex, l.k, short);
                        self.temp_image(&f)
                    } else {
                        let r = self.image(img);
                        if l.fx {
                            // a imagem enviada pode ter sido reduzida: a escala acompanha
                            let (iw, _) = self.dims(r);
                            let k = l.k * iw as f32 / img.w as f32;
                            self.effects(&mut enc, r, l, k, short)
                        } else {
                            r
                        }
                    }
                }
            };
            let Some(region) = region(&l.g, l.op, l.clip, w, h) else { continue };
            let (u, grid) = composite_uniforms(&l.g, l.op, l.it.blend, region, l.mask.as_ref());
            let grid_view = match grid {
                Some((nx, ny, d)) => {
                    let t = ctx.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("grade"),
                        size: wgpu::Extent3d { width: nx, height: ny, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::R32Float,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    });
                    let bytes: Vec<u8> = d.iter().flat_map(|v| v.to_le_bytes()).collect();
                    ctx.queue.write_texture(
                        t.as_image_copy(),
                        &bytes,
                        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(nx * 4), rows_per_image: Some(ny) },
                        wgpu::Extent3d { width: nx, height: ny, depth_or_array_layers: 1 },
                    );
                    t.create_view(&Default::default())
                }
                None => ctx.dummy_grid.clone(),
            };
            let b = self.take(w, h, RGBA8);
            self.pass(&mut enc, &ctx.composite, b, &[self.view(a), self.view(src), &grid_view], &u);
            a = b;
        }
        let (f, _) = self.read(enc, a)?;
        Ok(f)
    }
}

fn filter_index(f: Filter) -> usize {
    match f {
        Filter::Vivid => 0,
        Filter::Warm => 1,
        Filter::Cool => 2,
        Filter::Vintage => 3,
        Filter::Cinema => 4,
        Filter::Faded => 5,
        Filter::Noir => 6,
        Filter::Sunset => 7,
        Filter::Matte => 8,
        Filter::Pastel => 9,
    }
}

/// Retângulo da saída que a camada pode tocar (como em `draw_masked`).
fn region(g: &Geo, op: f32, clip: Option<[f32; 4]>, w: u32, h: u32) -> Option<[f32; 4]> {
    if op <= 0.0 || g.hw <= 0.0 || g.hh <= 0.0 {
        return None;
    }
    let c = g.corners();
    let minx = c.iter().map(|c| c.0).fold(f32::MAX, f32::min).floor().max(0.0) as i64;
    let maxx = c.iter().map(|c| c.0).fold(f32::MIN, f32::max).ceil().min(w as f32) as i64;
    let miny = c.iter().map(|c| c.1).fold(f32::MAX, f32::min).floor().max(0.0) as i64;
    let maxy = c.iter().map(|c| c.1).fold(f32::MIN, f32::max).ceil().min(h as f32) as i64;
    let (minx, maxx, miny, maxy) = match clip {
        Some([x0, y0, x1, y1]) => (minx.max(x0.round() as i64), maxx.min(x1.round() as i64), miny.max(y0.round() as i64), maxy.min(y1.round() as i64)),
        None => (minx, maxx, miny, maxy),
    };
    (minx < maxx && miny < maxy).then_some([minx as f32, miny as f32, maxx as f32, maxy as f32])
}

fn composite_uniforms<'a>(
    g: &Geo,
    op: f32,
    mode: Blend,
    region: [f32; 4],
    mask: Option<&'a super::mask::Prepared>,
) -> (Uni, Option<(u32, u32, &'a [f32])>) {
    let mut u: Uni = [[0.0; 4]; 16];
    let (s, c) = g.rot.to_radians().sin_cos();
    u[0] = [g.cx, g.cy, g.hw, g.hh];
    u[1] = [s, c, g.u0, g.v0];
    u[2] = [g.u1, g.v1, g.flip_h as u32 as f32, g.flip_v as u32 as f32];
    let mi = Blend::ALL.iter().position(|b| *b == mode).unwrap_or(0) as f32;
    u[3] = [op.clamp(0.0, 1.0), mi, mask.is_some() as u32 as f32, 0.0];
    u[4] = region;
    let mut grid = None;
    if let Some(m) = mask {
        let gm = m.gpu();
        let hd = gm.head;
        u[5] = [hd[0], hd[1], hd[2], hd[3]];
        u[6] = [hd[4], hd[5], hd[6], hd[7]];
        u[7] = [hd[8], hd[9], hd[10], hd[11]];
        u[8] = gm.bbox;
        if let Some((x0, y0, step, nx, ny, d)) = gm.grid {
            u[9] = [x0, y0, step, nx as f32];
            u[10] = [ny as f32, 0.0, 0.0, 0.0];
            grid = Some((nx, ny, d));
        }
    }
    (u, grid)
}

#[cfg(test)]
mod tests {
    //! Testes de ouro: a placa de vídeo tem de dar a mesma imagem que a CPU
    //! (diferenças de arredondamento de até alguns níveis). Sem placa (nem
    //! rasterizador de software), os testes avisam e passam.
    use super::*;
    use crate::vedit::compose::{compose_cpu, plan};
    use crate::vedit::mask::{Mask, MaskKind, MaskPt};
    use crate::vedit::project::*;

    fn ctx() -> Option<Arc<Ctx>> {
        static C: OnceLock<Option<Arc<Ctx>>> = OnceLock::new();
        C.get_or_init(|| match Ctx::create(true) {
            Ok(c) => {
                eprintln!("placa de teste: {}", c.name);
                Some(Arc::new(c))
            }
            Err(e) => {
                eprintln!("sem placa de vídeo para o teste: {e}");
                None
            }
        })
        .clone()
    }

    fn shape(id: u64, kind: ShapeKind, color: [u8; 4], w: f32, h: f32) -> Item {
        let mut sh = Shape::new(kind);
        sh.color = color;
        sh.w = w;
        sh.h = h;
        Item::new(id, 0, ItemKind::Shape { shape: sh, duration: 2_000_000 })
    }

    /// Foto de teste: degradê com um quadriculado e borda transparente.
    fn photo(dir: &std::path::Path) -> std::path::PathBuf {
        let (w, h) = (160u32, 120u32);
        let mut img = image::RgbaImage::new(w, h);
        for (x, y, p) in img.enumerate_pixels_mut() {
            let check = ((x / 10 + y / 10) % 2) as u8;
            let a = if x < 4 || y < 4 { 0 } else { 255 };
            *p = image::Rgba([(x * 255 / w) as u8, (y * 255 / h) as u8, 60 + check * 140, a]);
        }
        let path = dir.join("foto.png");
        img.save(&path).unwrap();
        path
    }

    fn cube(dir: &std::path::Path) -> std::path::PathBuf {
        let n = 5;
        let mut s = format!("LUT_3D_SIZE {n}\n");
        for b in 0..n {
            for g in 0..n {
                for r in 0..n {
                    let f = |v: usize| v as f32 / (n - 1) as f32;
                    // curva "quente" não linear
                    s += &format!("{} {} {}\n", f(r).powf(0.8), f(g), f(b).powf(1.3));
                }
            }
        }
        let path = dir.join("quente.cube");
        std::fs::write(&path, s).unwrap();
        path
    }

    fn base(dir: &std::path::Path) -> Project {
        let mut p = Project::new("ouro");
        p.canvas.background = Background::Color([20, 30, 50, 255]);
        p.assets.push(Asset {
            id: 100,
            path: photo(dir),
            rel: None,
            kind: AssetKind::Image,
            duration: 0,
            width: 160,
            height: 120,
            fps: 0.0,
            has_audio: false,
            has_video: true,
            missing: false,
        });
        p
    }

    fn compare(name: &str, p: &Project, t: i64, w: u32, h: u32) {
        let Some(ctx) = ctx() else { return };
        let mut s1 = Sources::new(false);
        let cpu = compose_cpu(p, t, w, h, &mut s1);
        let mut s2 = Sources::new(false);
        let pl = plan(p, t, w, h, &mut s2);
        let mut st = State::new(ctx);
        let gpu = st.render(&pl).unwrap_or_else(|e| panic!("{name}: {e}"));
        // segunda vez com as texturas guardadas: mesmo resultado
        let pl2 = plan(p, t, w, h, &mut s2);
        let again = st.render(&pl2).unwrap();
        assert_eq!(gpu.px, again.px, "{name}: repetir o quadro mudou a imagem");
        let mut max = 0i32;
        let mut sum = 0u64;
        let mut big = 0usize;
        for (a, b) in cpu.px.iter().zip(&gpu.px) {
            let d = (*a as i32 - *b as i32).abs();
            max = max.max(d);
            sum += d as u64;
            if d > 4 {
                big += 1;
            }
        }
        let mean = sum as f64 / cpu.px.len() as f64;
        let frac = big as f64 / cpu.px.len() as f64;
        eprintln!("{name}: dif. máx {max}, média {mean:.4}, >4: {:.3}%", frac * 100.0);
        if mean > 0.35 || frac > 0.004 || max > 12 {
            let dir = std::env::temp_dir();
            let save = |f: &Frame, n: &str| {
                image::RgbaImage::from_raw(f.w, f.h, f.px.clone()).unwrap().save(dir.join(format!("ouro-{name}-{n}.png"))).unwrap();
            };
            save(&cpu, "cpu");
            save(&gpu, "gpu");
            panic!("{name}: placa difere da CPU (média {mean:.3}, {:.3}% acima de 4)", frac * 100.0);
        }
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("filume-gpu-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn golden_transform_and_blend() {
        let d = tmp("tb");
        let mut p = base(&d);
        let mut ph = Item::new(1, 0, ItemKind::Image { asset: 100, duration: 2_000_000 });
        ph.tf.rotation = 17.0;
        ph.tf.scale = 0.8;
        ph.tf.x = 0.05;
        ph.tf.crop = [0.1, 0.0, 0.05, 0.1];
        ph.tf.flip_h = true;
        p.place(ph, 0);
        // as 17 mesclagens, cada uma num quadradinho por cima
        for (i, m) in Blend::ALL.iter().enumerate() {
            let mut s = shape(10 + i as u64, ShapeKind::Rectangle, [230, (i * 14) as u8, 90, 255], 0.09, 0.14);
            s.tf.x = -0.42 + (i % 9) as f32 * 0.1;
            s.tf.y = if i < 9 { -0.25 } else { 0.25 };
            s.blend = *m;
            s.opacity = 0.85;
            p.tracks.insert(0, Track { id: 200 + i as u64, items: vec![s], ..Default::default() });
        }
        let mut txt = Item::new(50, 0, ItemKind::Text { text: "Ouro GPU".into(), style: TextStyle { color: [255, 255, 255, 255], ..Default::default() }, duration: 2_000_000 });
        txt.tf.y = 0.35;
        p.tracks.insert(0, Track { id: 300, items: vec![txt], ..Default::default() });
        compare("transformar-mesclar", &p, 500_000, 320, 180);
        compare("transformar-mesclar-impar", &p, 500_000, 301, 167);
    }

    #[test]
    fn golden_masks() {
        let d = tmp("mk");
        let mut p = base(&d);
        let kinds = [MaskKind::Rect, MaskKind::Ellipse, MaskKind::Diamond, MaskKind::Star, MaskKind::Heart, MaskKind::Cinema, MaskKind::Split, MaskKind::Free];
        for (i, k) in kinds.iter().enumerate() {
            let mut it = Item::new(1 + i as u64, 0, ItemKind::Image { asset: 100, duration: 2_000_000 });
            it.tf.scale = 0.3;
            it.tf.x = -0.36 + (i % 4) as f32 * 0.24;
            it.tf.y = if i < 4 { -0.22 } else { 0.22 };
            it.tf.rotation = 8.0 * i as f32;
            let mut m = Mask::new(*k);
            m.feather = if i % 2 == 0 { 0.3 } else { 0.0 };
            m.expand = if i == 3 { 0.03 } else { 0.0 };
            m.invert = i == 5;
            m.round = 0.4;
            m.rotation = 12.0;
            if *k == MaskKind::Free {
                m.points = vec![
                    MaskPt { x: -0.4, y: -0.3, smooth: true },
                    MaskPt { x: 0.4, y: -0.4, smooth: false },
                    MaskPt { x: 0.3, y: 0.4, smooth: true },
                    MaskPt { x: -0.3, y: 0.3, smooth: true },
                ];
            }
            it.mask = Some(m);
            p.tracks.insert(0, Track { id: 100 + i as u64, items: vec![it], ..Default::default() });
        }
        compare("mascaras", &p, 500_000, 320, 180);
    }

    #[test]
    fn golden_effects() {
        let d = tmp("fx");
        let lut = cube(&d);
        let cases: Vec<(&str, Box<dyn Fn(&mut Item)>)> = vec![
            ("cor", Box::new(|it: &mut Item| {
                it.color = ColorAdjust { exposure: 0.2, contrast: 0.3, saturation: -0.2, temperature: 0.4, tint: -0.2, vibrance: 0.5 };
            })),
            ("filtros", Box::new(|it: &mut Item| it.filter = Some((Filter::Vintage, 0.8)))),
            ("noir", Box::new(|it: &mut Item| it.filter = Some((Filter::Noir, 1.0)))),
            ("lut", Box::new(move |it: &mut Item| it.lut = Some(Lut { path: lut.clone(), amount: 0.9 }))),
            ("chroma", Box::new(|it: &mut Item| it.chroma = Some(ChromaKey { color: [200, 120, 60], threshold: 0.3, smooth: 0.2, spill: true }))),
            ("desfoque", Box::new(|it: &mut Item| it.effects.push(Effect { kind: EffectKind::Blur, amount: 0.7 }))),
            ("desfoque-leve", Box::new(|it: &mut Item| it.effects.push(Effect { kind: EffectKind::Blur, amount: 0.05 }))),
            ("brilho", Box::new(|it: &mut Item| it.effects.push(Effect { kind: EffectKind::Glow, amount: 0.8 }))),
            ("vhs", Box::new(|it: &mut Item| it.effects.push(Effect { kind: EffectKind::Vhs, amount: 0.9 }))),
            ("vinheta-pb-sepia", Box::new(|it: &mut Item| {
                it.effects.push(Effect { kind: EffectKind::Vignette, amount: 0.8 });
                it.effects.push(Effect { kind: EffectKind::BlackWhite, amount: 0.5 });
                it.effects.push(Effect { kind: EffectKind::Sepia, amount: 0.5 });
            })),
            ("glitch-cpu", Box::new(|it: &mut Item| it.effects.push(Effect { kind: EffectKind::Glitch, amount: 1.0 }))),
        ];
        for (name, f) in &cases {
            // na camada
            let mut p = base(&d);
            let mut it = Item::new(1, 0, ItemKind::Image { asset: 100, duration: 2_000_000 });
            it.tf.rotation = 5.0;
            f(&mut it);
            p.place(it, 0);
            compare(&format!("camada-{name}"), &p, 360_000, 320, 180);
            // na camada de ajuste, com máscara
            let mut p = base(&d);
            p.place(Item::new(1, 0, ItemKind::Image { asset: 100, duration: 2_000_000 }), 0);
            let mut adj = Item::new(2, 0, ItemKind::Adjust { duration: 2_000_000 });
            f(&mut adj);
            adj.mask = Some(Mask { feather: 0.4, ..Mask::new(MaskKind::Ellipse) });
            adj.opacity = 0.9;
            p.tracks.insert(0, Track { id: 99, items: vec![adj], ..Default::default() });
            compare(&format!("ajuste-{name}"), &p, 360_000, 320, 180);
        }
    }

    #[test]
    fn golden_blur_background_and_transitions() {
        let d = tmp("tr");
        let mut p = base(&d);
        p.canvas.background = Background::Blur;
        let mut a = Item::new(1, 0, ItemKind::Image { asset: 100, duration: 2_000_000 });
        a.tf.scale = 0.7;
        p.place(a, 0);
        let mut b = shape(2, ShapeKind::Ellipse, [40, 200, 90, 255], 0.5, 0.5);
        b.start = 2_000_000;
        p.tracks[0].items.push(b);
        p.tracks[0].items[1].transition = Some(Transition { kind: TransKind::Blur, duration: 1_000_000 });
        compare("fundo-desfocado-transicao", &p, 1_900_000, 320, 180);
        p.tracks[0].items[1].transition = Some(Transition { kind: TransKind::WipeLeft, duration: 1_000_000 });
        compare("cortina", &p, 2_100_000, 320, 180);
    }

    /// Tempo por quadro 1080p, CPU × placa (`cargo test --release -- --ignored bench`).
    #[test]
    #[ignore]
    fn bench_1080p() {
        let d = tmp("bench");
        let mut p = base(&d);
        for i in 0..4 {
            let mut it = Item::new(1 + i, 0, ItemKind::Image { asset: 100, duration: 2_000_000 });
            it.tf.scale = 0.8 - 0.1 * i as f32;
            it.tf.rotation = 10.0 * i as f32;
            it.filter = Some((Filter::Cinema, 0.7));
            if i == 1 {
                it.effects.push(Effect { kind: EffectKind::Blur, amount: 0.5 });
            }
            if i == 2 {
                it.mask = Some(Mask { feather: 0.5, ..Mask::new(MaskKind::Star) });
                it.blend = Blend::Screen;
            }
            p.tracks.insert(0, Track { id: 50 + i, items: vec![it], ..Default::default() });
        }
        let mut adj = Item::new(9, 0, ItemKind::Adjust { duration: 2_000_000 });
        adj.effects.push(Effect { kind: EffectKind::Vignette, amount: 0.6 });
        adj.color.contrast = 0.2;
        p.tracks.insert(0, Track { id: 99, items: vec![adj], ..Default::default() });
        let (w, h) = (1920, 1080);
        let mut s = Sources::new(false);
        let t = std::time::Instant::now();
        for _ in 0..5 {
            compose_cpu(&p, 500_000, w, h, &mut s);
        }
        let cpu = t.elapsed().as_secs_f64() / 5.0;
        let Some(ctx) = ctx() else { return };
        let mut st = State::new(ctx);
        let pl = plan(&p, 500_000, w, h, &mut s);
        st.render(&pl).unwrap();
        let t = std::time::Instant::now();
        for _ in 0..5 {
            let pl = plan(&p, 500_000, w, h, &mut s);
            st.render(&pl).unwrap();
        }
        let gpu = t.elapsed().as_secs_f64() / 5.0;
        eprintln!("1080p, 4 camadas + ajuste: CPU {:.1} ms, placa {:.1} ms", cpu * 1e3, gpu * 1e3);
    }
}
