//! Modelo do projeto do editor (arquivo `.fimotion`, JSON versionado) e as
//! operações de edição da timeline. Tempos em microssegundos.
//!
//! Trilhas: `tracks[0]` é a camada de cima. Itens de uma trilha não se
//! sobrepõem; ao soltar um item onde já há outro, ele vai para uma trilha nova.

use super::media::{MediaInfo, Reader};
use crate::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Versão do formato `.fimotion` (ver `migrate.rs`).
pub const VERSION: u32 = 3;
pub const SEC: i64 = 1_000_000;
/// Duração padrão de imagens e textos novos.
pub const DEFAULT_STILL: i64 = 5 * SEC;
/// Menor duração de um item.
pub const MIN_LEN: i64 = 100_000;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum AssetKind {
    Video,
    Audio,
    Image,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Asset {
    pub id: u64,
    pub path: PathBuf,
    /// Caminho relativo à pasta do projeto (gravado ao salvar; usado se o absoluto sumir).
    #[serde(default)]
    pub rel: Option<String>,
    pub kind: AssetKind,
    #[serde(default)]
    pub duration: i64,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub fps: f64,
    #[serde(default)]
    pub has_audio: bool,
    #[serde(default)]
    pub has_video: bool,
    #[serde(skip)]
    pub missing: bool,
}

impl Asset {
    pub fn name(&self) -> String {
        self.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }
    /// Lê as informações do arquivo.
    pub fn probe(id: u64, path: &Path) -> Result<Asset> {
        let is_image = crate::detect(path).map(|i| i.kind == crate::Kind::Image).unwrap_or(false);
        if is_image {
            let img = crate::Image::load(path)?;
            return Ok(Asset {
                id,
                path: path.to_path_buf(),
                rel: None,
                kind: AssetKind::Image,
                duration: 0,
                width: img.width(),
                height: img.height(),
                fps: 0.0,
                has_audio: false,
                has_video: true,
                missing: false,
            });
        }
        let r = Reader::open(path)?;
        let MediaInfo { duration_us, width, height, fps, has_video, has_audio, .. } = r.info;
        if !has_video && !has_audio {
            return Err("o arquivo não tem vídeo nem áudio".into());
        }
        if duration_us <= 0 {
            return Err("não foi possível saber a duração do arquivo".into());
        }
        Ok(Asset {
            id,
            path: path.to_path_buf(),
            rel: None,
            kind: if has_video { AssetKind::Video } else { AssetKind::Audio },
            duration: duration_us,
            width,
            height,
            fps,
            has_audio,
            has_video,
            missing: false,
        })
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum Background {
    Color([u8; 4]),
    /// O próprio vídeo, ampliado e desfocado, atrás dele.
    Blur,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub background: Background,
}

impl Canvas {
    pub fn fps(&self) -> f64 {
        self.fps_num as f64 / self.fps_den.max(1) as f64
    }
    /// Duração de um quadro.
    pub fn frame_us(&self) -> f64 {
        1e6 / self.fps().max(1.0)
    }
    /// Instante (µs) do quadro `i`.
    pub fn frame_time(&self, i: i64) -> i64 {
        ((i as f64) * 1e6 * self.fps_den.max(1) as f64 / self.fps_num.max(1) as f64).round() as i64
    }
    /// Índice do quadro exibido em `t`.
    pub fn frame_at(&self, t: i64) -> i64 {
        ((t as f64 + 1.0) * self.fps_num as f64 / (1e6 * self.fps_den.max(1) as f64)).floor() as i64
    }
}

/// Proporções de tela prontas (largura, altura, nome).
pub const ASPECTS: [(u32, u32, &str); 7] = [
    (1920, 1080, "16:9"),
    (1080, 1920, "9:16"),
    (1080, 1080, "1:1"),
    (1080, 1350, "4:5"),
    (1440, 1080, "4:3"),
    (1080, 1620, "2:3"),
    (2560, 1080, "21:9"),
];

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum Fit {
    /// Cabe inteiro (com faixas).
    Fit,
    /// Preenche a tela (corta as sobras).
    Fill,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Transform {
    /// Deslocamento do centro, em frações da largura/altura da tela.
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    /// Graus, sentido horário.
    pub rotation: f32,
    pub flip_h: bool,
    pub flip_v: bool,
    /// Recorte (esquerda, cima, direita, baixo) em frações da imagem.
    pub crop: [f32; 4],
    pub fit: Fit,
}

impl Default for Transform {
    fn default() -> Self {
        Transform { x: 0.0, y: 0.0, scale: 1.0, rotation: 0.0, flip_h: false, flip_v: false, crop: [0.0; 4], fit: Fit::Fit }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub font: String,
    /// Altura da letra em frações da altura da tela.
    pub size: f32,
    pub color: [u8; 4],
    pub bold: bool,
    /// Caixa atrás do texto.
    pub background: Option<[u8; 4]>,
    pub align: TextAlign,
    /// Contorno (cor) e espessura em frações da altura da letra.
    #[serde(default)]
    pub outline: Option<[u8; 4]>,
    #[serde(default = "outline_w")]
    pub outline_width: f32,
    /// Sombra projetada.
    #[serde(default)]
    pub shadow: Option<[u8; 4]>,
    /// Cor da palavra falada no momento (legendas com palavras marcadas).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<[u8; 4]>,
}

fn outline_w() -> f32 {
    0.08
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle {
            font: "Inter".into(),
            size: 0.08,
            color: [255, 255, 255, 255],
            bold: true,
            background: None,
            align: TextAlign::Center,
            outline: None,
            outline_width: outline_w(),
            shadow: None,
            highlight: None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShapeKind {
    Rectangle,
    Rounded,
    Ellipse,
    /// Moldura: só a borda de um retângulo.
    Frame,
    /// Moldura arredondada.
    RoundedFrame,
    /// Anel.
    Ring,
}

impl ShapeKind {
    pub const ALL: [ShapeKind; 6] =
        [ShapeKind::Rectangle, ShapeKind::Rounded, ShapeKind::Ellipse, ShapeKind::Frame, ShapeKind::RoundedFrame, ShapeKind::Ring];
    pub fn name(self) -> &'static str {
        match self {
            ShapeKind::Rectangle => "Retângulo",
            ShapeKind::Rounded => "Arredondado",
            ShapeKind::Ellipse => "Círculo",
            ShapeKind::Frame => "Moldura",
            ShapeKind::RoundedFrame => "Moldura arredondada",
            ShapeKind::Ring => "Anel",
        }
    }
    pub fn outlined(self) -> bool {
        matches!(self, ShapeKind::Frame | ShapeKind::RoundedFrame | ShapeKind::Ring)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Shape {
    pub kind: ShapeKind,
    pub color: [u8; 4],
    /// Largura e altura em frações da tela.
    pub w: f32,
    pub h: f32,
    /// Espessura da borda (molduras), em frações do lado menor da tela.
    pub border: f32,
}

impl Shape {
    pub fn new(kind: ShapeKind) -> Shape {
        let (w, h) = match kind {
            ShapeKind::Frame | ShapeKind::RoundedFrame => (0.92, 0.88),
            ShapeKind::Ellipse | ShapeKind::Ring => (0.25, 0.25 * 16.0 / 9.0),
            _ => (0.4, 0.25),
        };
        Shape { kind, color: if kind.outlined() { [255, 255, 255, 255] } else { [33, 150, 243, 255] }, w, h, border: 0.02 }
    }
}

/// Ajustes de cor (−1..1; 0 = sem mudança).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub struct ColorAdjust {
    pub exposure: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub temperature: f32,
    pub tint: f32,
    pub vibrance: f32,
}

impl ColorAdjust {
    pub fn is_identity(&self) -> bool {
        *self == ColorAdjust::default()
    }
}

/// Filtros prontos.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Filter {
    Vivid,
    Warm,
    Cool,
    Vintage,
    Cinema,
    Faded,
    Noir,
    Sunset,
    Matte,
    Pastel,
}

impl Filter {
    pub const ALL: [Filter; 10] = [
        Filter::Vivid,
        Filter::Warm,
        Filter::Cool,
        Filter::Vintage,
        Filter::Cinema,
        Filter::Faded,
        Filter::Noir,
        Filter::Sunset,
        Filter::Matte,
        Filter::Pastel,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Filter::Vivid => "Vívido",
            Filter::Warm => "Quente",
            Filter::Cool => "Frio",
            Filter::Vintage => "Vintage",
            Filter::Cinema => "Cinema",
            Filter::Faded => "Desbotado",
            Filter::Noir => "Noir",
            Filter::Sunset => "Entardecer",
            Filter::Matte => "Fosco",
            Filter::Pastel => "Pastel",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Lut {
    pub path: PathBuf,
    pub amount: f32,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum EffectKind {
    Blur,
    Vignette,
    BlackWhite,
    Sepia,
    Vhs,
    Glitch,
    Glow,
    /// Ken Burns: aproximação lenta com leve deslocamento.
    ZoomIn,
    /// Ken Burns: afastamento lento.
    ZoomOut,
    /// Rolagem de baixo para cima (créditos).
    Roll,
}

impl EffectKind {
    pub const ALL: [EffectKind; 10] = [
        EffectKind::Blur,
        EffectKind::Vignette,
        EffectKind::BlackWhite,
        EffectKind::Sepia,
        EffectKind::Vhs,
        EffectKind::Glitch,
        EffectKind::Glow,
        EffectKind::ZoomIn,
        EffectKind::ZoomOut,
        EffectKind::Roll,
    ];
    pub fn name(self) -> &'static str {
        match self {
            EffectKind::Blur => "Desfoque",
            EffectKind::Vignette => "Vinheta",
            EffectKind::BlackWhite => "Preto e branco",
            EffectKind::Sepia => "Sépia",
            EffectKind::Vhs => "VHS",
            EffectKind::Glitch => "Glitch",
            EffectKind::Glow => "Brilho",
            EffectKind::ZoomIn => "Ken Burns (aproximar)",
            EffectKind::ZoomOut => "Ken Burns (afastar)",
            EffectKind::Roll => "Rolagem (créditos)",
        }
    }
    /// Efeito de movimento (muda a posição, não os pixels).
    pub fn is_motion(self) -> bool {
        matches!(self, EffectKind::ZoomIn | EffectKind::ZoomOut | EffectKind::Roll)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Effect {
    pub kind: EffectKind,
    /// Intensidade 0..1.
    pub amount: f32,
}

/// Fundo verde/azul: a cor escolhida fica transparente.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct ChromaKey {
    pub color: [u8; 3],
    /// Distância de cor até onde fica transparente (0..1).
    pub threshold: f32,
    /// Faixa de transição suave (0..1).
    pub smooth: f32,
    /// Remove o reflexo da cor nas bordas.
    #[serde(default = "yes")]
    pub spill: bool,
}

fn yes() -> bool {
    true
}

impl Default for ChromaKey {
    fn default() -> Self {
        ChromaKey { color: [0, 177, 64], threshold: 0.3, smooth: 0.1, spill: true }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Blend {
    #[default]
    Normal,
    Darken,
    Multiply,
    ColorBurn,
    Lighten,
    Screen,
    ColorDodge,
    Add,
    Overlay,
    SoftLight,
    HardLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl Blend {
    /// Os 17 modos, agrupados como no Premiere/CapCut (escurecer, clarear,
    /// contraste, diferença, cor).
    pub const ALL: [Blend; 17] = [
        Blend::Normal,
        Blend::Darken,
        Blend::Multiply,
        Blend::ColorBurn,
        Blend::Lighten,
        Blend::Screen,
        Blend::ColorDodge,
        Blend::Add,
        Blend::Overlay,
        Blend::SoftLight,
        Blend::HardLight,
        Blend::Difference,
        Blend::Exclusion,
        Blend::Hue,
        Blend::Saturation,
        Blend::Color,
        Blend::Luminosity,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Blend::Normal => "Normal",
            Blend::Darken => "Escurecer",
            Blend::Multiply => "Multiplicar",
            Blend::ColorBurn => "Escurecer cor",
            Blend::Lighten => "Clarear",
            Blend::Screen => "Tela",
            Blend::ColorDodge => "Clarear cor",
            Blend::Add => "Adicionar",
            Blend::Overlay => "Sobrepor",
            Blend::SoftLight => "Luz suave",
            Blend::HardLight => "Luz forte",
            Blend::Difference => "Diferença",
            Blend::Exclusion => "Exclusão",
            Blend::Hue => "Matiz",
            Blend::Saturation => "Saturação",
            Blend::Color => "Cor",
            Blend::Luminosity => "Luminosidade",
        }
    }
    /// Começa um grupo novo no menu (separador antes).
    pub fn group_start(self) -> bool {
        matches!(self, Blend::Darken | Blend::Lighten | Blend::Overlay | Blend::Difference | Blend::Hue)
    }
}

/// Animações de entrada/saída.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum AnimKind {
    Fade,
    Rise,
    SlideLeft,
    SlideRight,
    Zoom,
    Pop,
    /// Máquina de escrever (só texto; nos outros itens vira "Aparecer").
    Typewriter,
}

impl AnimKind {
    pub const ALL: [AnimKind; 7] =
        [AnimKind::Fade, AnimKind::Rise, AnimKind::SlideLeft, AnimKind::SlideRight, AnimKind::Zoom, AnimKind::Pop, AnimKind::Typewriter];
    pub fn name(self) -> &'static str {
        match self {
            AnimKind::Fade => "Aparecer",
            AnimKind::Rise => "Subir",
            AnimKind::SlideLeft => "Deslizar ←",
            AnimKind::SlideRight => "Deslizar →",
            AnimKind::Zoom => "Zoom",
            AnimKind::Pop => "Saltar",
            AnimKind::Typewriter => "Máquina de escrever",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Anim {
    pub kind: AnimKind,
    pub duration: i64,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum TransKind {
    Dissolve,
    Black,
    White,
    WipeLeft,
    WipeRight,
    SlideLeft,
    SlideUp,
    Zoom,
    Blur,
}

impl TransKind {
    pub const ALL: [TransKind; 9] = [
        TransKind::Dissolve,
        TransKind::Black,
        TransKind::White,
        TransKind::WipeLeft,
        TransKind::WipeRight,
        TransKind::SlideLeft,
        TransKind::SlideUp,
        TransKind::Zoom,
        TransKind::Blur,
    ];
    pub fn name(self) -> &'static str {
        match self {
            TransKind::Dissolve => "Dissolver",
            TransKind::Black => "Passar pelo preto",
            TransKind::White => "Passar pelo branco",
            TransKind::WipeLeft => "Cortina ←",
            TransKind::WipeRight => "Cortina →",
            TransKind::SlideLeft => "Empurrar ←",
            TransKind::SlideUp => "Empurrar ↑",
            TransKind::Zoom => "Zoom",
            TransKind::Blur => "Desfocar",
        }
    }
}

/// Transição do item anterior (colado, na mesma trilha) para este.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Transition {
    pub kind: TransKind,
    pub duration: i64,
}

/// Distância máxima para dois itens contarem como colados (transição).
pub const ADJACENT: i64 = 2_000;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum ItemKind {
    /// Trecho [src_in, src_out) de um vídeo ou áudio.
    Media { asset: u64, src_in: i64, src_out: i64, video: bool, audio: bool },
    Image { asset: u64, duration: i64 },
    Text { text: String, style: TextStyle, duration: i64 },
    Shape { shape: Shape, duration: i64 },
    /// Camada de ajuste: aplica cor, filtro, LUT e efeitos a tudo o que está
    /// abaixo dela (respeitando opacidade, máscara e mesclagem).
    Adjust { duration: i64 },
    /// Composto (sequência aninhada): o trecho [src_in, src_out) da
    /// sequência `seq`, desenhado e mixado como um clipe só.
    Compound { seq: u64, src_in: i64, src_out: i64 },
}

/// Palavra de uma legenda, com tempos relativos ao começo do item (µs).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CapWord {
    pub text: String,
    pub t0: i64,
    pub t1: i64,
}

/// Sequência usada por compostos: trilhas próprias, mesma tela do projeto.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Sequence {
    pub id: u64,
    pub name: String,
    pub tracks: Vec<Track>,
}

impl Sequence {
    pub fn duration(&self) -> i64 {
        self.tracks.iter().flat_map(|t| t.items.iter()).map(|i| i.end()).max().unwrap_or(0)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Item {
    pub id: u64,
    pub start: i64,
    pub kind: ItemKind,
    #[serde(default = "one")]
    pub speed: f64,
    #[serde(default = "onef")]
    pub volume: f32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub fade_in: i64,
    #[serde(default)]
    pub fade_out: i64,
    #[serde(default)]
    pub tf: Transform,
    #[serde(default = "onef")]
    pub opacity: f32,
    #[serde(default)]
    pub group: Option<u64>,
    #[serde(default)]
    pub color: ColorAdjust,
    #[serde(default)]
    pub filter: Option<(Filter, f32)>,
    #[serde(default)]
    pub lut: Option<Lut>,
    #[serde(default)]
    pub effects: Vec<Effect>,
    #[serde(default)]
    pub chroma: Option<ChromaKey>,
    #[serde(default)]
    pub blend: Blend,
    #[serde(default)]
    pub anim_in: Option<Anim>,
    #[serde(default)]
    pub anim_out: Option<Anim>,
    #[serde(default)]
    pub transition: Option<Transition>,
    /// Áudio separado: id do vídeo de onde veio (para recuperar o áudio).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked: Option<u64>,
    /// Trecho invertido: (arquivo, entrada, saída) originais, para desfazer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse_of: Option<(u64, i64, i64)>,
    /// Keyframes: caminho da propriedade (`props::Info::path`) → canal.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub channels: std::collections::BTreeMap<String, super::keyframe::Channel>,
    /// Máscara da camada.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<super::mask::Mask>,
    /// Legenda: palavras com tempo (para marcar a palavra falada).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<CapWord>,
    /// Abaixar sozinho quando há fala (ducking): redução em dB (ex.: 12).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duck: Option<f32>,
    /// Redução de ruído (0 = desligada, 1 = total).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub denoise: f32,
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

/// Marcador na régua (com nota, cor e duração opcional). Vira capítulo ao exportar.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Marker {
    pub id: u64,
    pub time: i64,
    #[serde(default)]
    pub duration: i64,
    #[serde(default)]
    pub note: String,
    /// Índice em `MARKER_COLORS`.
    #[serde(default)]
    pub color: u8,
}

/// Cores dos marcadores (RGB).
pub const MARKER_COLORS: [[u8; 3]; 6] = [[0x4c, 0xaf, 0x50], [0xe5, 0x39, 0x35], [0x1e, 0x88, 0xe5], [0xfd, 0xd8, 0x35], [0x8e, 0x24, 0xaa], [0xfb, 0x8c, 0x00]];

fn one() -> f64 {
    1.0
}
fn onef() -> f32 {
    1.0
}

impl Item {
    pub fn new(id: u64, start: i64, kind: ItemKind) -> Item {
        Item {
            id,
            start,
            kind,
            speed: 1.0,
            volume: 1.0,
            muted: false,
            fade_in: 0,
            fade_out: 0,
            tf: Transform::default(),
            opacity: 1.0,
            group: None,
            color: ColorAdjust::default(),
            filter: None,
            lut: None,
            effects: Vec::new(),
            chroma: None,
            blend: Blend::Normal,
            anim_in: None,
            anim_out: None,
            transition: None,
            linked: None,
            reverse_of: None,
            channels: Default::default(),
            mask: None,
            words: Vec::new(),
            duck: None,
            denoise: 0.0,
        }
    }
    pub fn duration(&self) -> i64 {
        match &self.kind {
            ItemKind::Media { src_in, src_out, .. } | ItemKind::Compound { src_in, src_out, .. } => (((src_out - src_in) as f64) / self.speed.max(0.01)).round() as i64,
            ItemKind::Image { duration, .. } | ItemKind::Text { duration, .. } | ItemKind::Shape { duration, .. } | ItemKind::Adjust { duration } => *duration,
        }
    }
    pub fn end(&self) -> i64 {
        self.start + self.duration()
    }
    pub fn asset(&self) -> Option<u64> {
        match &self.kind {
            ItemKind::Media { asset, .. } | ItemKind::Image { asset, .. } => Some(*asset),
            ItemKind::Text { .. } | ItemKind::Shape { .. } | ItemKind::Adjust { .. } | ItemKind::Compound { .. } => None,
        }
    }
    /// Tem imagem (vídeo, foto ou texto).
    pub fn is_visual(&self) -> bool {
        match &self.kind {
            ItemKind::Media { video, .. } => *video,
            _ => true,
        }
    }
    /// Vídeo ou foto (não texto/forma).
    pub fn is_base(&self) -> bool {
        match &self.kind {
            ItemKind::Media { video, .. } => *video,
            ItemKind::Image { .. } | ItemKind::Compound { .. } => true,
            _ => false,
        }
    }
    /// Camada de ajuste (não tem imagem própria; muda o que está abaixo).
    pub fn is_adjust(&self) -> bool {
        matches!(self.kind, ItemKind::Adjust { .. })
    }
    /// Imagem gerada (texto ou forma), com tamanho próprio.
    pub fn is_generated(&self) -> bool {
        matches!(self.kind, ItemKind::Text { .. } | ItemKind::Shape { .. })
    }
    pub fn has_audio_part(&self) -> bool {
        matches!(&self.kind, ItemKind::Media { audio: true, .. } | ItemKind::Compound { .. })
    }
    /// Composto (sequência aninhada).
    pub fn compound(&self) -> Option<u64> {
        match &self.kind {
            ItemKind::Compound { seq, .. } => Some(*seq),
            _ => None,
        }
    }
    /// Tempo no arquivo correspondente ao instante `t` da timeline.
    pub fn source_time(&self, t: i64) -> i64 {
        match &self.kind {
            ItemKind::Media { src_in, .. } | ItemKind::Compound { src_in, .. } => src_in + ((t - self.start) as f64 * self.speed).round() as i64,
            _ => t - self.start,
        }
    }
    /// Quanto (na timeline) dá para estender o começo para trás e o fim para
    /// a frente sem passar das pontas do arquivo (`src_len`).
    pub fn room(&self, src_len: i64) -> (i64, i64) {
        match &self.kind {
            ItemKind::Media { src_in, src_out, .. } | ItemKind::Compound { src_in, src_out, .. } => {
                let sp = self.speed.max(0.01);
                ((*src_in as f64 / sp).floor() as i64, (((src_len - src_out).max(0)) as f64 / sp).floor() as i64)
            }
            _ => (i64::MAX / 4, i64::MAX / 4),
        }
    }
    /// Move o fim em `d` (o começo fica).
    pub fn resize_end(&mut self, d: i64) {
        let sp = self.speed;
        match &mut self.kind {
            ItemKind::Media { src_out, .. } | ItemKind::Compound { src_out, .. } => *src_out += (d as f64 * sp).round() as i64,
            ItemKind::Image { duration, .. } | ItemKind::Text { duration, .. } | ItemKind::Shape { duration, .. } | ItemKind::Adjust { duration } => *duration += d,
        }
    }
    /// Move o começo em `d` (o fim fica).
    pub fn resize_start(&mut self, d: i64) {
        let sp = self.speed;
        self.start += d;
        // as chaves ficam presas ao conteúdo
        self.shift_keys(-d);
        match &mut self.kind {
            ItemKind::Media { src_in, .. } | ItemKind::Compound { src_in, .. } => *src_in += (d as f64 * sp).round() as i64,
            ItemKind::Image { duration, .. } | ItemKind::Text { duration, .. } | ItemKind::Shape { duration, .. } | ItemKind::Adjust { duration } => *duration -= d,
        }
    }
    /// Multiplicador de entrada/saída gradual (0..1) em `t`.
    pub fn fade(&self, t: i64) -> f32 {
        let mut k = 1.0f32;
        if self.fade_in > 0 {
            k = k.min(((t - self.start) as f32 / self.fade_in as f32).clamp(0.0, 1.0));
        }
        if self.fade_out > 0 {
            k = k.min(((self.end() - t) as f32 / self.fade_out as f32).clamp(0.0, 1.0));
        }
        k
    }
    /// Nome para a timeline.
    pub fn label(&self, p: &Project) -> String {
        match &self.kind {
            ItemKind::Text { text, .. } => text.lines().next().unwrap_or("").to_string(),
            ItemKind::Shape { shape, .. } => shape.kind.name().to_string(),
            ItemKind::Adjust { .. } => "Ajuste".to_string(),
            ItemKind::Compound { seq, .. } => p.sequence(*seq).map(|s| s.name.clone()).unwrap_or_else(|| "Composto".into()),
            _ => self.asset().and_then(|a| p.asset(a)).map(|a| a.name()).unwrap_or_default(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub id: u64,
    pub items: Vec<Item>,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub hidden: bool,
    /// Trilha principal (a do vídeo, como no CapCut): só aceita vídeo e foto
    /// e nunca é removida, mesmo vazia.
    #[serde(default, skip_serializing_if = "is_false")]
    pub main: bool,
    /// Travada: os itens não podem ser selecionados nem alterados.
    #[serde(default, skip_serializing_if = "is_false")]
    pub locked: bool,
    /// Trilha de legendas: só aceita texto.
    #[serde(default, skip_serializing_if = "is_false")]
    pub captions: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Track {
    fn sort(&mut self) {
        self.items.sort_by_key(|i| i.start);
    }
    /// O intervalo [a, b) está livre (ignorando os itens de `skip`)?
    pub fn is_free(&self, a: i64, b: i64, skip: &[u64]) -> bool {
        self.items.iter().all(|i| skip.contains(&i.id) || i.end() <= a || i.start >= b)
    }
    /// A trilha aceita este item? A principal só aceita vídeo e foto; a travada, nada.
    pub fn accepts(&self, it: &Item) -> bool {
        !self.locked && (!self.main || it.is_base()) && (!self.captions || matches!(it.kind, ItemKind::Text { .. }))
    }
    /// Cabe o item aqui (aceita e o espaço está livre)?
    pub fn fits(&self, it: &Item) -> bool {
        self.accepts(it) && self.is_free(it.start, it.end(), &[])
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Project {
    pub version: u32,
    pub name: String,
    pub canvas: Canvas,
    pub assets: Vec<Asset>,
    pub tracks: Vec<Track>,
    pub next_id: u64,
    /// Trilha principal magnética: os clipes dela ficam sempre colados, a
    /// partir do zero (como no CapCut). Projetos antigos vêm com ela desligada.
    #[serde(default)]
    pub magnetic: bool,
    /// Proporção escolhida pelo usuário: o primeiro vídeo importado não a muda.
    #[serde(default, skip_serializing_if = "is_false")]
    pub canvas_fixed: bool,
    /// Modo ripple: apagar e aparar empurram/puxam os seguintes da mesma trilha.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ripple: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,
    /// Marcas de entrada e saída (I/O).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark_in: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark_out: Option<i64>,
    /// Sequências dos compostos.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sequences: Vec<Sequence>,
    /// Compostos abertos para edição (do mais externo ao atual). Enquanto um
    /// composto está aberto, `tracks` são as dele e as de fora ficam guardadas
    /// no lugar das dele em `sequences` (ver `enter`/`leave`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open: Vec<u64>,
}

impl Default for Project {
    fn default() -> Self {
        Project::new("Projeto sem título")
    }
}

impl Project {
    pub fn new(name: &str) -> Project {
        Project {
            version: VERSION,
            name: name.into(),
            canvas: Canvas { width: 1920, height: 1080, fps_num: 30, fps_den: 1, background: Background::Color([0, 0, 0, 255]) },
            assets: Vec::new(),
            tracks: Vec::new(),
            next_id: 1,
            magnetic: true,
            canvas_fixed: false,
            ripple: false,
            markers: Vec::new(),
            mark_in: None,
            mark_out: None,
            sequences: Vec::new(),
            open: Vec::new(),
        }
    }

    pub fn id(&mut self) -> u64 {
        let i = self.next_id;
        self.next_id += 1;
        i
    }

    pub fn asset(&self, id: u64) -> Option<&Asset> {
        self.assets.iter().find(|a| a.id == id)
    }

    pub fn duration(&self) -> i64 {
        self.tracks.iter().flat_map(|t| t.items.iter()).map(|i| i.end()).max().unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.iter().all(|t| t.items.is_empty())
    }

    /// (trilha, posição) do item.
    pub fn find(&self, id: u64) -> Option<(usize, usize)> {
        for (ti, t) in self.tracks.iter().enumerate() {
            if let Some(ii) = t.items.iter().position(|i| i.id == id) {
                return Some((ti, ii));
            }
        }
        None
    }

    pub fn item(&self, id: u64) -> Option<&Item> {
        self.find(id).map(|(t, i)| &self.tracks[t].items[i])
    }

    pub fn item_mut(&mut self, id: u64) -> Option<&mut Item> {
        let (t, i) = self.find(id)?;
        Some(&mut self.tracks[t].items[i])
    }

    /// Item colado antes de `id` na mesma trilha (para a transição).
    pub fn prev_adjacent(&self, id: u64) -> Option<&Item> {
        let (ti, ii) = self.find(id)?;
        let it = &self.tracks[ti].items[ii];
        let prev = self.tracks[ti].items.get(ii.checked_sub(1)?)?;
        ((it.start - prev.end()).abs() <= ADJACENT && prev.is_visual()).then_some(prev)
    }

    /// Duração efetiva da transição para `id` (limitada pelos dois itens).
    pub fn transition_len(&self, id: u64) -> Option<(Transition, i64)> {
        let it = self.item(id)?;
        let tr = it.transition?;
        let prev = self.prev_adjacent(id)?;
        let d = tr.duration.min(it.duration()).min(prev.duration()).max(MIN_LEN);
        Some((tr, d))
    }

    /// Acrescenta o arquivo à biblioteca (ou devolve o que já está lá).
    pub fn import(&mut self, path: &Path) -> Result<u64> {
        if let Some(a) = self.assets.iter().find(|a| a.path == path) {
            return Ok(a.id);
        }
        let id = self.next_id;
        let a = Asset::probe(id, path)?;
        self.next_id += 1;
        // o primeiro vídeo define a proporção e os quadros por segundo do projeto
        if self.is_empty() && a.kind == AssetKind::Video && !self.assets.iter().any(|x| x.kind == AssetKind::Video) {
            if a.width > 0 && a.height > 0 && !self.canvas_fixed {
                self.canvas.width = even(a.width.max(16));
                self.canvas.height = even(a.height.max(16));
            }
            if a.fps > 1.0 {
                let (n, d) = fps_fraction(a.fps);
                self.canvas.fps_num = n;
                self.canvas.fps_den = d;
            }
        }
        self.assets.push(a);
        Ok(id)
    }

    /// Item novo a partir de um arquivo da biblioteca.
    pub fn item_for_asset(&mut self, asset: u64, start: i64) -> Option<Item> {
        let a = self.asset(asset)?.clone();
        let id = self.id();
        let kind = match a.kind {
            AssetKind::Image => ItemKind::Image { asset, duration: DEFAULT_STILL },
            AssetKind::Video => ItemKind::Media { asset, src_in: 0, src_out: a.duration, video: true, audio: a.has_audio },
            AssetKind::Audio => ItemKind::Media { asset, src_in: 0, src_out: a.duration, video: false, audio: true },
        };
        Some(Item::new(id, start.max(0), kind))
    }

    /// Põe o item na trilha `track` (criando trilhas se preciso). Se o lugar
    /// estiver ocupado, cria uma trilha nova logo acima. Devolve a trilha usada.
    pub fn place(&mut self, mut item: Item, track: usize) -> usize {
        item.start = item.start.max(0);
        if self.tracks.is_empty() {
            // a primeira trilha é a principal quando recebe vídeo ou foto
            let id = self.id();
            self.tracks.push(Track { id, main: item.is_base(), ..Default::default() });
        }
        let mut ti = track.min(self.tracks.len());
        let blocked = |t: &Track| t.main || t.locked;
        if ti < self.tracks.len() && !self.tracks[ti].fits(&item) {
            if blocked(&self.tracks[ti]) && !item.is_visual() {
                // som recusado pela principal/travada: logo abaixo dela
                ti += 1;
                if ti < self.tracks.len() && self.tracks[ti].fits(&item) {
                    return self.put(item, ti);
                }
            }
            let id = self.id();
            self.tracks.insert(ti, Track { id, ..Default::default() });
        } else if ti == self.tracks.len() {
            let id = self.id();
            self.tracks.push(Track { id, ..Default::default() });
        }
        self.put(item, ti)
    }

    /// Põe o item na trilha `ti` (que já cabe) e arruma.
    fn put(&mut self, item: Item, ti: usize) -> usize {
        let id = item.id;
        self.tracks[ti].items.push(item);
        self.tracks[ti].sort();
        self.settle();
        self.find(id).map(|(t, _)| t).unwrap_or(ti)
    }

    /// Acrescenta ao fim: vídeo e foto na trilha principal; som numa trilha
    /// logo abaixo dela; texto e forma acima.
    pub fn append(&mut self, item: Item) -> usize {
        let mut item = item;
        if item.is_base() {
            let main = self.ensure_main();
            item.start = self.tracks[main].items.iter().map(|i| i.end()).max().unwrap_or(0);
            return self.place(item, main);
        }
        let main = self.ensure_main();
        if !item.is_visual() {
            // fim do som que já está abaixo da principal
            item.start = self.tracks[main + 1..].iter().flat_map(|t| t.items.iter()).filter(|i| !i.is_visual()).map(|i| i.end()).max().unwrap_or(0);
            return self.place(item, main + 1);
        }
        item.start = self.duration();
        self.place(item, main)
    }

    /// Índice da trilha principal. Sem nenhuma marcada (projeto novo), a mais
    /// de baixo com vídeo/foto, ou a última.
    pub fn main_track(&self) -> usize {
        if let Some(i) = self.tracks.iter().position(|t| t.main) {
            return i;
        }
        legacy_main(&self.tracks)
    }

    /// Garante que exista uma trilha principal e devolve o índice dela.
    pub fn ensure_main(&mut self) -> usize {
        if let Some(i) = self.tracks.iter().position(|t| t.main) {
            return i;
        }
        // a mais de baixo com vídeo/foto vira a principal, se só tiver vídeo/foto
        for i in (0..self.tracks.len()).rev() {
            let t = &self.tracks[i];
            if t.items.iter().any(|x| x.is_base()) && t.items.iter().all(|x| x.is_base()) {
                self.tracks[i].main = true;
                return i;
            }
        }
        // senão, uma nova, abaixo dos visuais e acima dos sons
        let at = self.tracks.iter().rposition(|t| t.items.iter().any(|x| x.is_visual())).map(|i| i + 1).unwrap_or(0);
        let id = self.id();
        self.tracks.insert(at, Track { id, main: true, ..Default::default() });
        at
    }

    /// Remove trilhas vazias (menos a principal) e ordena os itens.
    pub fn tidy(&mut self) {
        self.tracks.retain(|t| t.main || !t.items.is_empty());
        for t in &mut self.tracks {
            t.sort();
        }
        // só uma principal
        let mut seen = false;
        for t in &mut self.tracks {
            if t.main {
                if seen {
                    t.main = false;
                }
                seen = true;
            }
        }
    }

    /// Arruma depois de uma edição: tira trilhas vazias e, com a trilha
    /// principal magnética, cola os clipes dela.
    pub fn settle(&mut self) {
        self.tidy();
        if self.magnetic {
            self.compact_main();
        }
    }

    /// Cola os clipes da trilha principal a partir do zero, na ordem em que
    /// estão. Devolve `true` se algo mudou de lugar.
    pub fn compact_main(&mut self) -> bool {
        let Some(t) = self.tracks.iter_mut().find(|t| t.main) else { return false };
        if t.locked {
            return false;
        }
        t.sort();
        let mut pos = 0;
        let mut changed = false;
        for i in &mut t.items {
            if i.start != pos {
                i.start = pos;
                changed = true;
            }
            pos = i.end();
        }
        changed
    }

    /// Move os itens para a trilha principal magnética, inseridos no ponto
    /// `at` (antes do primeiro clipe cuja metade fica depois dele). Devolve o
    /// instante do ponto de inserção.
    pub fn move_to_main(&mut self, ids: &[u64], at: i64) -> i64 {
        let mut moving: Vec<Item> = Vec::new();
        for t in &mut self.tracks {
            let (m, keep): (Vec<Item>, Vec<Item>) = std::mem::take(&mut t.items).into_iter().partition(|i| ids.contains(&i.id));
            t.items = keep;
            moving.extend(m);
        }
        moving.sort_by_key(|i| i.start);
        let main = self.ensure_main();
        let t = &mut self.tracks[main];
        t.sort();
        // posições já coladas, sem os que estão saindo
        let mut pos = 0;
        let mut idx = t.items.len();
        let mut insert_at = None;
        for (k, i) in t.items.iter().enumerate() {
            let len = i.duration();
            if insert_at.is_none() && at < pos + len / 2 {
                idx = k;
                insert_at = Some(pos);
            }
            pos += len;
        }
        let point = insert_at.unwrap_or(pos);
        for (k, it) in moving.into_iter().enumerate() {
            t.items.insert(idx + k, it);
        }
        let mut p = 0;
        for i in &mut t.items {
            i.start = p;
            p = i.end();
        }
        self.tidy();
        point
    }

    pub fn remove(&mut self, ids: &[u64]) {
        for t in &mut self.tracks {
            t.items.retain(|i| !ids.contains(&i.id));
        }
        self.settle();
    }

    /// A trilha do item está travada?
    pub fn is_locked(&self, id: u64) -> bool {
        self.find(id).is_some_and(|(t, _)| self.tracks[t].locked)
    }

    /// O item está na trilha principal magnética (onde aparar empurra os seguintes)?
    pub fn on_magnetic_main(&self, id: u64) -> bool {
        self.magnetic && self.find(id).is_some_and(|(t, _)| self.tracks[t].main)
    }

    /// Divide o item no instante `t`. Devolve o id da segunda parte.
    pub fn split(&mut self, id: u64, t: i64) -> Option<u64> {
        let (ti, ii) = self.find(id)?;
        let it = self.tracks[ti].items[ii].clone();
        if t <= it.start + MIN_LEN / 2 || t >= it.end() - MIN_LEN / 2 {
            return None;
        }
        let new_id = self.id();
        let mut b = it.clone();
        b.id = new_id;
        b.start = t;
        b.fade_in = 0;
        b.anim_in = None;
        b.transition = None;
        let a = &mut self.tracks[ti].items[ii];
        a.fade_out = 0;
        a.anim_out = None;
        match (&mut a.kind, &mut b.kind) {
            (ItemKind::Media { src_out, .. }, ItemKind::Media { src_in, .. }) | (ItemKind::Compound { src_out, .. }, ItemKind::Compound { src_in, .. }) => {
                let cut = it.source_time(t);
                *src_out = cut;
                *src_in = cut;
            }
            (ItemKind::Image { duration: da, .. }, ItemKind::Image { duration: db, .. })
            | (ItemKind::Text { duration: da, .. }, ItemKind::Text { duration: db, .. })
            | (ItemKind::Shape { duration: da, .. }, ItemKind::Shape { duration: db, .. })
            | (ItemKind::Adjust { duration: da }, ItemKind::Adjust { duration: db }) => {
                *da = t - it.start;
                *db = it.end() - t;
            }
            _ => return None,
        }
        // keyframes: cada parte fica com as suas, e a fronteira guarda o valor do corte
        let (ka, kb) = it.split_channels(t - it.start);
        self.tracks[ti].items[ii].channels = ka;
        b.channels = kb;
        // legenda: cada parte fica com as palavras dela
        if !it.words.is_empty() {
            let cut = t - it.start;
            self.tracks[ti].items[ii].words.retain(|w| w.t0 < cut);
            b.words = it.words.iter().filter(|w| w.t0 >= cut).map(|w| CapWord { text: w.text.clone(), t0: w.t0 - cut, t1: w.t1 - cut }).collect();
        }
        self.tracks[ti].items.insert(ii + 1, b);
        Some(new_id)
    }

    /// Apara a borda esquerda: o item passa a começar em `new_start` (o fim fica).
    pub fn trim_start(&mut self, id: u64, new_start: i64) {
        let Some((ti, ii)) = self.find(id) else { return };
        let it = self.tracks[ti].items[ii].clone();
        // limite: itens vizinhos e o começo do arquivo
        if self.ripple && !self.on_magnetic_main(id) {
            return self.ripple_trim(id, new_start, true);
        }
        let free = self.on_magnetic_main(id);
        let prev_end = if free { i64::MIN / 4 } else { self.tracks[ti].items.iter().filter(|o| o.id != id && o.end() <= it.start).map(|o| o.end()).max().unwrap_or(0) };
        let mut ns = new_start.clamp(prev_end, it.end() - MIN_LEN);
        let item = &mut self.tracks[ti].items[ii];
        match &mut item.kind {
            ItemKind::Media { src_in, src_out, .. } | ItemKind::Compound { src_in, src_out, .. } => {
                let mut si = it.source_time(ns);
                if si < 0 {
                    ns -= (si as f64 / it.speed) as i64;
                    si = 0;
                }
                *src_in = si.min(*src_out - MIN_LEN);
                item.start = ns;
            }
            ItemKind::Image { duration, .. } | ItemKind::Text { duration, .. } | ItemKind::Shape { duration, .. } | ItemKind::Adjust { duration } => {
                *duration = it.end() - ns;
                item.start = ns;
            }
        }
        let ds = ns - it.start;
        self.tracks[ti].items[ii].shift_keys(-ds);
        if free {
            // na principal magnética o começo fica e o resto anda
            self.tracks[ti].items[ii].start = it.start;
            self.settle();
        }
    }

    /// Apara a borda direita: o item passa a terminar em `new_end`.
    pub fn trim_end(&mut self, id: u64, new_end: i64) {
        let Some((ti, ii)) = self.find(id) else { return };
        let it = self.tracks[ti].items[ii].clone();
        if self.ripple && !self.on_magnetic_main(id) {
            return self.ripple_trim(id, new_end, false);
        }
        let free = self.on_magnetic_main(id);
        let next_start = if free { i64::MAX } else { self.tracks[ti].items.iter().filter(|o| o.id != id && o.start >= it.end()).map(|o| o.start).min().unwrap_or(i64::MAX) };
        let ne = new_end.clamp(it.start + MIN_LEN, next_start);
        let src_len = |a: u64| self.asset(a).map(|x| x.duration).unwrap_or(i64::MAX);
        let max_src = match &it.kind {
            ItemKind::Media { asset, .. } => src_len(*asset),
            ItemKind::Compound { seq, .. } => self.seq_duration(*seq),
            _ => i64::MAX,
        };
        let item = &mut self.tracks[ti].items[ii];
        match &mut item.kind {
            ItemKind::Media { src_out, .. } | ItemKind::Compound { src_out, .. } => {
                *src_out = it.source_time(ne).min(max_src);
            }
            ItemKind::Image { duration, .. } | ItemKind::Text { duration, .. } | ItemKind::Shape { duration, .. } | ItemKind::Adjust { duration } => *duration = ne - it.start,
        }
        if free {
            // os seguintes são empurrados (ou puxados)
            self.tracks[ti].items.sort_by_key(|i| (i.start, i.id != id));
            self.settle();
        }
    }

    /// Move itens (deslocamento de tempo e de trilha). Se algum não couber no
    /// destino, todos os que não cabem vão para uma trilha nova acima.
    pub fn move_items(&mut self, ids: &[u64], dt: i64, dtrack: i32) {
        let mut moving: Vec<(usize, Item)> = Vec::new();
        for &id in ids {
            if let Some((ti, ii)) = self.find(id) {
                moving.push((ti, self.tracks[ti].items[ii].clone()));
            }
        }
        if moving.is_empty() {
            return;
        }
        // não deixa nada antes do zero
        let min_start = moving.iter().map(|(_, i)| i.start).min().unwrap_or(0);
        let dt = dt.max(-min_start);
        for t in &mut self.tracks {
            t.items.retain(|i| !ids.contains(&i.id));
        }
        let n = self.tracks.len() as i32;
        let mut homeless = Vec::new();
        for (ti, mut it) in moving {
            it.start += dt;
            let target = ti as i32 + dtrack;
            if target < 0 || target >= n {
                homeless.push((target, it));
                continue;
            }
            let tr = &mut self.tracks[target as usize];
            if tr.fits(&it) {
                tr.items.push(it);
                tr.sort();
            } else {
                homeless.push((target, it));
            }
        }
        if !homeless.is_empty() {
            // acima de tudo (alvo < 0) ou logo acima do destino
            let at = homeless.iter().map(|(t, _)| *t).min().unwrap_or(0).clamp(0, self.tracks.len() as i32) as usize;
            let id = self.id();
            let mut tr = Track { id, ..Default::default() };
            let mut extra: Vec<Item> = Vec::new();
            for (_, it) in homeless {
                if tr.is_free(it.start, it.end(), &[]) && (tr.items.is_empty() || tr.items[0].is_visual() == it.is_visual()) {
                    tr.items.push(it);
                } else {
                    extra.push(it);
                }
            }
            tr.sort();
            self.tracks.insert(at, tr);
            for it in extra {
                self.place(it, at);
            }
        }
        self.settle();
    }

    /// Vãos de uma trilha: (início, fim) entre o zero/itens.
    pub fn gaps(&self, track: usize) -> Vec<(i64, i64)> {
        let mut out = Vec::new();
        let Some(t) = self.tracks.get(track) else { return out };
        let mut pos = 0;
        for i in &t.items {
            if i.start > pos {
                out.push((pos, i.start));
            }
            pos = pos.max(i.end());
        }
        out
    }

    /// Fecha o vão que contém `at` na trilha (puxa para a esquerda o que vem depois).
    pub fn close_gap(&mut self, track: usize, at: i64) -> bool {
        let Some(&(a, b)) = self.gaps(track).iter().find(|(a, b)| at >= *a && at < *b) else { return false };
        let len = b - a;
        for i in &mut self.tracks[track].items {
            if i.start >= b {
                i.start -= len;
            }
        }
        true
    }

    /// Fecha todos os vãos de todas as trilhas.
    pub fn close_all_gaps(&mut self) -> usize {
        let mut n = 0;
        for t in &mut self.tracks {
            t.sort();
            let (mut pos, mut orig_prev) = (0, 0);
            for i in &mut t.items {
                if i.start > orig_prev {
                    n += 1;
                }
                orig_prev = i.end();
                i.start = pos;
                pos = i.end();
            }
        }
        n
    }

    /// Cópias dos itens logo depois deles (na mesma trilha se couber).
    pub fn duplicate(&mut self, ids: &[u64]) -> Vec<u64> {
        let items: Vec<(usize, Item)> = ids.iter().filter_map(|id| self.find(*id).map(|(t, i)| (t, self.tracks[t].items[i].clone()))).collect();
        if items.is_empty() {
            return Vec::new();
        }
        let span_end = items.iter().map(|(_, i)| i.end()).max().unwrap_or(0);
        let span_start = items.iter().map(|(_, i)| i.start).min().unwrap_or(0);
        self.paste(&items.into_iter().map(|(t, i)| (t, i)).collect::<Vec<_>>(), span_end, span_start)
    }

    /// Cola cópias de `items` (trilha de origem, item) começando em `at`.
    pub fn paste(&mut self, items: &[(usize, Item)], at: i64, origin: i64) -> Vec<u64> {
        let mut out = Vec::new();
        let mut groups: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
        for (t, it) in items {
            let mut c = it.clone();
            c.id = self.id();
            c.start = at + (it.start - origin);
            if let Some(g) = it.group {
                let ng = *groups.entry(g).or_insert_with(|| {
                    let x = self.next_id;
                    self.next_id += 1;
                    x
                });
                c.group = Some(ng);
            }
            out.push(c.id);
            self.place(c, *t);
        }
        out
    }

    /// Ids com o mesmo grupo dos itens dados (seleção de grupo).
    pub fn with_groups(&self, ids: &[u64]) -> Vec<u64> {
        let groups: Vec<u64> = ids.iter().filter_map(|id| self.item(*id).and_then(|i| i.group)).collect();
        let mut out: Vec<u64> = ids.to_vec();
        for t in &self.tracks {
            for i in &t.items {
                if i.group.is_some_and(|g| groups.contains(&g)) && !out.contains(&i.id) {
                    out.push(i.id);
                }
            }
        }
        out
    }

    pub fn group(&mut self, ids: &[u64]) {
        if ids.len() < 2 {
            return;
        }
        let g = self.id();
        for id in ids {
            if let Some(i) = self.item_mut(*id) {
                i.group = Some(g);
            }
        }
    }

    pub fn ungroup(&mut self, ids: &[u64]) {
        let all = self.with_groups(ids);
        for id in all {
            if let Some(i) = self.item_mut(id) {
                i.group = None;
            }
        }
    }

    /// Separa o áudio do vídeo num item próprio, numa trilha abaixo.
    pub fn detach_audio(&mut self, id: u64) -> Option<u64> {
        let (ti, ii) = self.find(id)?;
        let it = self.tracks[ti].items[ii].clone();
        let ItemKind::Media { asset, src_in, src_out, video: true, audio: true } = it.kind else { return None };
        if let ItemKind::Media { audio, .. } = &mut self.tracks[ti].items[ii].kind {
            *audio = false;
        }
        let nid = self.id();
        let mut a = it.clone();
        a.id = nid;
        a.kind = ItemKind::Media { asset, src_in, src_out, video: false, audio: true };
        a.tf = Transform::default();
        a.group = None;
        a.linked = Some(id);
        // trilha logo abaixo (ou nova)
        let below = ti + 1;
        if below < self.tracks.len() && self.tracks[below].fits(&a) {
            self.tracks[below].items.push(a);
            self.tracks[below].sort();
        } else {
            let tid = self.id();
            self.tracks.insert(below, Track { id: tid, items: vec![a], ..Default::default() });
        }
        Some(nid)
    }

    /// Muda a velocidade mantendo o início; o item não passa por cima do vizinho.
    pub fn set_speed(&mut self, id: u64, speed: f64) {
        let speed = speed.clamp(0.1, 16.0);
        let Some((ti, ii)) = self.find(id) else { return };
        let it = &self.tracks[ti].items[ii];
        let next_start = self.tracks[ti].items.iter().filter(|o| o.id != id && o.start >= it.end()).map(|o| o.start).min().unwrap_or(i64::MAX);
        let mut c = it.clone();
        c.speed = speed;
        // as chaves acompanham o conteúdo (mais rápido = mais perto)
        let f = it.speed / speed;
        c.scale_keys(f);
        if self.on_magnetic_main(id) {
            self.tracks[ti].items[ii].speed = speed;
            self.tracks[ti].items[ii].scale_keys(f);
            self.settle();
        } else if c.end() > next_start {
            // não cabe: vai para uma trilha nova
            self.tracks[ti].items.remove(ii);
            self.place(c, ti);
            self.tidy();
        } else {
            self.tracks[ti].items[ii].speed = speed;
            self.tracks[ti].items[ii].scale_keys(f);
        }
    }


    // ------------------------------------------------------------ ripple e ferramentas

    /// Itens da mesma trilha de `id` que começam em `from` ou depois (menos ele).
    fn followers(&self, ti: usize, from: i64, skip: u64) -> Vec<u64> {
        self.tracks[ti].items.iter().filter(|o| o.id != skip && o.start >= from).map(|o| o.id).collect()
    }

    fn shift(&mut self, ids: &[u64], d: i64) {
        for t in &mut self.tracks {
            for i in &mut t.items {
                if ids.contains(&i.id) {
                    i.start += d;
                }
            }
        }
    }

    /// Aparar em modo ripple fora da principal magnética: o começo do item
    /// fica onde está e os seguintes andam junto com a borda.
    fn ripple_trim(&mut self, id: u64, to: i64, left: bool) {
        let Some((ti, ii)) = self.find(id) else { return };
        let it = self.tracks[ti].items[ii].clone();
        let src_len = it.asset().and_then(|a| self.asset(a)).map(|a| a.duration).unwrap_or(i64::MAX / 4);
        let (before, after) = it.room(src_len);
        let follow = self.followers(ti, it.end(), id);
        let d = if left {
            // arrastar a borda esquerda para a direita encurta (d > 0)
            (to - it.start).clamp(-before, it.duration() - MIN_LEN)
        } else {
            (to - it.end()).clamp(MIN_LEN - it.duration(), after)
        };
        let old_end = it.end();
        let item = &mut self.tracks[ti].items[ii];
        if left {
            item.resize_start(d);
            item.start = it.start;
        } else {
            item.resize_end(d);
        }
        let new_end = self.tracks[ti].items[ii].end();
        self.shift(&follow, new_end - old_end);
        self.tidy();
    }

    /// Apaga em modo ripple: em cada trilha, os seguintes são puxados para
    /// ocupar o lugar dos apagados.
    pub fn ripple_remove(&mut self, ids: &[u64]) {
        for ti in 0..self.tracks.len() {
            let gone: Vec<(i64, i64)> = self.tracks[ti].items.iter().filter(|i| ids.contains(&i.id)).map(|i| (i.start, i.end())).collect();
            if gone.is_empty() {
                continue;
            }
            self.tracks[ti].items.retain(|i| !ids.contains(&i.id));
            for i in &mut self.tracks[ti].items {
                let pull: i64 = gone.iter().filter(|(_, b)| *b <= i.start).map(|(a, b)| b - a).sum();
                i.start -= pull;
            }
        }
        self.settle();
    }

    /// Apaga respeitando o modo ripple.
    pub fn delete(&mut self, ids: &[u64]) {
        if self.ripple {
            self.ripple_remove(ids)
        } else {
            self.remove(ids)
        }
    }

    /// Roll: move o ponto de edição entre `left` e o item colado depois dele
    /// (um encurta e o outro cresce). Devolve o novo ponto.
    pub fn roll(&mut self, left: u64, to: i64) -> Option<i64> {
        let (ti, ii) = self.find(left)?;
        let a = self.tracks[ti].items[ii].clone();
        let b = self.tracks[ti].items.get(ii + 1)?.clone();
        if (b.start - a.end()).abs() > ADJACENT {
            return None;
        }
        let len = |x: &Item| x.asset().and_then(|id| self.asset(id)).map(|s| s.duration).unwrap_or(i64::MAX / 4);
        let (_, a_after) = a.room(len(&a));
        let (b_before, _) = b.room(len(&b));
        let d = (to - a.end()).clamp((MIN_LEN - a.duration()).max(-b_before), a_after.min(b.duration() - MIN_LEN));
        self.tracks[ti].items[ii].resize_end(d);
        let end = self.tracks[ti].items[ii].end();
        let nb = &mut self.tracks[ti].items[ii + 1];
        nb.resize_start(d);
        nb.start = end;
        Some(end)
    }

    /// Slip: troca o trecho do arquivo mostrado, sem mudar lugar nem duração.
    /// `d` é o deslocamento na timeline (positivo = mostra um trecho mais adiante).
    pub fn slip(&mut self, id: u64, d: i64) -> bool {
        let Some((ti, ii)) = self.find(id) else { return false };
        let it = self.tracks[ti].items[ii].clone();
        let Some(asset) = it.asset().and_then(|a| self.asset(a)).filter(|_| matches!(it.kind, ItemKind::Media { .. })) else { return false };
        let (before, after) = it.room(asset.duration);
        let d = d.clamp(-before, after);
        let item = &mut self.tracks[ti].items[ii];
        item.resize_start(d);
        item.resize_end(d);
        item.start = it.start;
        d != 0
    }

    /// Slide: move o item entre os vizinhos colados; o de antes cresce (ou
    /// encurta) e o de depois começa mais tarde (ou mais cedo).
    pub fn slide(&mut self, id: u64, d: i64) -> i64 {
        let Some((ti, ii)) = self.find(id) else { return 0 };
        let it = self.tracks[ti].items[ii].clone();
        let len = |x: &Item| x.asset().and_then(|a| self.asset(a)).map(|s| s.duration).unwrap_or(i64::MAX / 4);
        let prev = ii.checked_sub(1).map(|k| self.tracks[ti].items[k].clone());
        let next = self.tracks[ti].items.get(ii + 1).cloned();
        let (mut lo, mut hi) = (-it.start, i64::MAX / 4);
        let mut glued = (false, false);
        if let Some(p) = &prev {
            if (it.start - p.end()).abs() <= ADJACENT {
                glued.0 = true;
                lo = lo.max(MIN_LEN - p.duration());
                hi = hi.min(p.room(len(p)).1);
            } else {
                lo = lo.max(p.end() - it.start);
            }
        }
        if let Some(n) = &next {
            if (n.start - it.end()).abs() <= ADJACENT {
                glued.1 = true;
                hi = hi.min(n.duration() - MIN_LEN);
                lo = lo.max(-n.room(len(n)).0);
            } else {
                hi = hi.min(n.start - it.end());
            }
        }
        if lo > hi {
            return 0;
        }
        let d = d.clamp(lo, hi);
        if glued.0 {
            self.tracks[ti].items[ii - 1].resize_end(d);
        }
        if glued.1 {
            self.tracks[ti].items[ii + 1].resize_start(d);
        }
        self.tracks[ti].items[ii].start += d;
        d
    }

    /// Limpa o intervalo [a, b) da trilha (corta o que cruza as bordas).
    pub fn clear_range(&mut self, ti: usize, a: i64, b: i64) {
        if ti >= self.tracks.len() || b <= a || self.tracks[ti].locked {
            return;
        }
        let ids: Vec<u64> = self.tracks[ti].items.iter().filter(|i| i.start < b && i.end() > a).map(|i| i.id).collect();
        for id in ids {
            let Some(it) = self.item(id).cloned() else { continue };
            if it.start < a && it.end() > b {
                self.split(id, b);
            }
            let Some(it) = self.item(id).cloned() else { continue };
            if it.start >= a && it.end() <= b {
                self.tracks[ti].items.retain(|i| i.id != id);
            } else if it.start < a {
                let item = self.item_mut(id).unwrap();
                item.resize_end(a - it.end());
            } else {
                let item = self.item_mut(id).unwrap();
                item.resize_start(b - it.start);
            }
        }
        self.tracks[ti].sort();
    }

    /// Abre espaço de `len` em `at` na trilha (divide o que cruza e empurra o resto).
    pub fn open_space(&mut self, ti: usize, at: i64, len: i64) {
        if ti >= self.tracks.len() {
            return;
        }
        let cross: Vec<u64> = self.tracks[ti].items.iter().filter(|i| i.start < at && i.end() > at).map(|i| i.id).collect();
        for id in cross {
            self.split(id, at);
        }
        for i in &mut self.tracks[ti].items {
            if i.start >= at {
                i.start += len;
            }
        }
    }

    /// Insere o item em `at` na trilha `ti`, empurrando o que vem depois.
    pub fn insert_ripple(&mut self, item: Item, ti: usize) -> usize {
        let at = item.start;
        if ti < self.tracks.len() && self.tracks[ti].accepts(&item) {
            if self.tracks[ti].main && self.magnetic {
                let id = item.id;
                self.open_space(ti, at, item.duration());
                self.tracks[ti].items.push(item);
                self.tracks[ti].sort();
                self.settle();
                return self.find(id).map(|(t, _)| t).unwrap_or(ti);
            }
            self.open_space(ti, at, item.duration());
            return self.put(item, ti);
        }
        self.place(item, ti)
    }

    /// Sobrescreve: o item ocupa [at, at+dur) na trilha, cortando o que havia.
    pub fn overwrite(&mut self, item: Item, ti: usize) -> usize {
        if ti < self.tracks.len() && self.tracks[ti].accepts(&item) {
            // na principal colada, o item entra no vão deixado pelo trecho tirado
            self.clear_range(ti, item.start, item.end());
            return self.put(item, ti);
        }
        self.place(item, ti)
    }

    /// Levantar (sem fechar o vão) ou extrair (fechando) o intervalo [a, b)
    /// das trilhas destravadas.
    pub fn lift_range(&mut self, a: i64, b: i64, close: bool) {
        for ti in 0..self.tracks.len() {
            if self.tracks[ti].locked {
                continue;
            }
            self.clear_range(ti, a, b);
            if close {
                for i in &mut self.tracks[ti].items {
                    if i.start >= b {
                        i.start -= b - a;
                    }
                }
            }
        }
        if close {
            for m in &mut self.markers {
                if m.time >= b {
                    m.time -= b - a;
                }
            }
        }
        self.settle();
    }

    /// Congelar quadro: divide o clipe em `t` e põe entre as partes a foto
    /// `image` (o quadro de `t`) por `len`, com os mesmos ajustes do clipe.
    /// O resto da trilha é empurrado. Devolve o id do item congelado.
    pub fn freeze(&mut self, id: u64, t: i64, image: u64, len: i64) -> Option<u64> {
        let (ti, _) = self.find(id)?;
        let it = self.item(id)?.clone();
        if t < it.start || t >= it.end() || !it.is_base() {
            return None;
        }
        self.open_space(ti, t, len);
        let nid = self.id();
        // o quadro parado fica com os valores animados daquele instante
        let mut f = it.at(t).into_owned();
        f.channels.clear();
        f.id = nid;
        f.start = t;
        f.kind = ItemKind::Image { asset: image, duration: len };
        f.speed = 1.0;
        f.fade_in = 0;
        f.fade_out = 0;
        f.anim_in = None;
        f.anim_out = None;
        f.transition = None;
        f.linked = None;
        f.reverse_of = None;
        f.muted = true;
        self.tracks[ti].items.push(f);
        self.tracks[ti].sort();
        // o som da mesma trilha (outras trilhas) não anda: só esta
        self.settle();
        Some(nid)
    }

    /// Troca o trecho do item pelo arquivo invertido `asset` (de duração
    /// `len`); chamado de novo com o original, desfaz.
    pub fn set_reversed(&mut self, id: u64, asset: u64, len: i64) -> bool {
        let Some(it) = self.item_mut(id) else { return false };
        let ItemKind::Media { asset: a0, src_in, src_out, video, audio } = it.kind.clone() else { return false };
        if let Some((oa, oi, oo)) = it.reverse_of.take() {
            it.kind = ItemKind::Media { asset: oa, src_in: oi, src_out: oo, video, audio };
        } else {
            it.reverse_of = Some((a0, src_in, src_out));
            it.kind = ItemKind::Media { asset, src_in: 0, src_out: len.max(MIN_LEN), video, audio };
        }
        self.settle();
        true
    }

    /// Recupera o áudio separado: apaga o item de áudio vinculado e devolve o
    /// som ao vídeo. Aceita o id do vídeo ou do áudio.
    pub fn restore_audio(&mut self, id: u64) -> bool {
        let it = match self.item(id) {
            Some(i) => i.clone(),
            None => return false,
        };
        let video_id = it.linked.unwrap_or(id);
        let has_sound = self.item(video_id).and_then(|v| v.asset()).and_then(|a| self.asset(a)).is_some_and(|a| a.has_audio);
        let Some(v) = self.item_mut(video_id) else { return false };
        let ItemKind::Media { video: true, audio, .. } = &mut v.kind else { return false };
        if *audio || !has_sound {
            return false;
        }
        *audio = true;
        let gone: Vec<u64> = self.tracks.iter().flat_map(|t| t.items.iter()).filter(|i| i.linked == Some(video_id)).map(|i| i.id).collect();
        self.remove(&gone);
        true
    }

    /// O vídeo tem áudio separado (ou desligado) que pode voltar?
    pub fn can_restore_audio(&self, id: u64) -> bool {
        let Some(it) = self.item(id) else { return false };
        let vid = it.linked.unwrap_or(id);
        let Some(v) = self.item(vid) else { return false };
        matches!(v.kind, ItemKind::Media { video: true, audio: false, .. }) && v.asset().and_then(|a| self.asset(a)).is_some_and(|a| a.has_audio)
    }

    // ------------------------------------------------------------ marcadores

    /// Intervalo entre as marcas I/O (sem uma delas, do começo / até o fim).
    pub fn marked_range(&self) -> Option<(i64, i64)> {
        if self.mark_in.is_none() && self.mark_out.is_none() {
            return None;
        }
        let a = self.mark_in.unwrap_or(0).max(0);
        let b = self.mark_out.unwrap_or_else(|| self.duration());
        (b > a).then_some((a, b))
    }

    pub fn add_marker(&mut self, time: i64) -> u64 {
        let id = self.id();
        self.markers.push(Marker { id, time: time.max(0), duration: 0, note: String::new(), color: 0 });
        self.markers.sort_by_key(|m| m.time);
        id
    }

    pub fn marker_mut(&mut self, id: u64) -> Option<&mut Marker> {
        self.markers.iter_mut().find(|m| m.id == id)
    }

    pub fn remove_marker(&mut self, id: u64) {
        self.markers.retain(|m| m.id != id);
    }

    /// Capítulos para a exportação do intervalo [a, b): (início, fim, título)
    /// relativos a `a`. Um marcador sem duração vai até o próximo.
    pub fn chapters(&self, a: i64, b: i64) -> Vec<(i64, i64, String)> {
        let ms: Vec<&Marker> = self.markers.iter().filter(|m| m.time >= a && m.time < b).collect();
        let mut out = Vec::new();
        for (k, m) in ms.iter().enumerate() {
            let next = ms.get(k + 1).map(|n| n.time).unwrap_or(b);
            let end = if m.duration > 0 { (m.time + m.duration).min(next).min(b) } else { next };
            let title = if m.note.trim().is_empty() { format!("Capítulo {}", k + 1) } else { m.note.lines().next().unwrap_or("").trim().to_string() };
            out.push((m.time - a, end.max(m.time + 1) - a, title));
        }
        // começa no zero: os players esperam o primeiro capítulo no início
        if let Some(f) = out.first_mut() {
            if f.0 > 0 && f.0 < 1_000_000 {
                f.0 = 0;
            } else if f.0 > 0 {
                out.insert(0, (0, ms[0].time - a, "Início".into()));
            }
        }
        out
    }

    // ------------------------------------------------------------ arquivo

    // ------------------------------------------------------------ compostos

    pub fn sequence(&self, id: u64) -> Option<&Sequence> {
        self.sequences.iter().find(|s| s.id == id)
    }

    /// Trilhas de verdade de uma sequência (considerando os compostos abertos:
    /// o aberto por último está em `tracks`; os outros, guardados no lugar do
    /// seguinte da pilha).
    pub fn seq_tracks(&self, id: u64) -> Option<&Vec<Track>> {
        if let Some(i) = self.open.iter().position(|&s| s == id) {
            return match self.open.get(i + 1) {
                Some(next) => self.sequence(*next).map(|s| &s.tracks),
                None => Some(&self.tracks),
            };
        }
        self.sequence(id).map(|s| &s.tracks)
    }

    /// Trilhas da timeline principal (a de fora de todos os compostos).
    pub fn root_tracks(&self) -> &Vec<Track> {
        match self.open.first() {
            Some(first) => self.sequence(*first).map(|s| &s.tracks).unwrap_or(&self.tracks),
            None => &self.tracks,
        }
    }

    /// Duração de uma sequência (com os compostos abertos considerados).
    pub fn seq_duration(&self, id: u64) -> i64 {
        self.seq_tracks(id).map(|ts| ts.iter().flat_map(|t| t.items.iter()).map(|i| i.end()).max().unwrap_or(0)).unwrap_or(0)
    }

    /// Junta os itens num composto: eles vão para uma sequência nova (com as
    /// mesmas posições relativas e trilhas) e no lugar deles fica um clipe só,
    /// na trilha mais alta da seleção. Devolve o id do composto.
    pub fn make_compound(&mut self, ids: &[u64], name: &str) -> Option<u64> {
        let ids: Vec<u64> = ids.iter().copied().filter(|id| self.find(*id).is_some() && !self.is_locked(*id)).collect();
        if ids.is_empty() {
            return None;
        }
        let t0 = ids.iter().filter_map(|id| self.item(*id)).map(|i| i.start).min()?;
        let top = ids.iter().filter_map(|id| self.find(*id)).map(|(t, _)| t).min()?;
        let main_sel = ids.iter().filter_map(|id| self.find(*id)).any(|(t, _)| self.tracks[t].main);
        let mut inner: Vec<Track> = Vec::new();
        for ti in 0..self.tracks.len() {
            let (take, keep): (Vec<Item>, Vec<Item>) = std::mem::take(&mut self.tracks[ti].items).into_iter().partition(|i| ids.contains(&i.id));
            self.tracks[ti].items = keep;
            if !take.is_empty() {
                let mut items = take;
                for i in &mut items {
                    i.start -= t0;
                    i.group = None;
                }
                let id = self.id();
                inner.push(Track { id, items, muted: self.tracks[ti].muted, hidden: self.tracks[ti].hidden, main: self.tracks[ti].main, captions: self.tracks[ti].captions, ..Default::default() });
            }
        }
        let seq = self.id();
        let len = inner.iter().flat_map(|t| t.items.iter()).map(|i| i.end()).max().unwrap_or(0);
        self.sequences.push(Sequence { id: seq, name: name.to_string(), tracks: inner });
        let id = self.id();
        let mut it = Item::new(id, t0, ItemKind::Compound { seq, src_in: 0, src_out: len.max(MIN_LEN) });
        it.volume = 1.0;
        // o composto fica onde estava o de cima (na principal, se ela fazia parte)
        let ti = if main_sel { self.main_track() } else { top.min(self.tracks.len().saturating_sub(1)) };
        if self.tracks.is_empty() || !self.tracks[ti].is_free(t0, t0 + len, &[]) || !self.tracks[ti].accepts(&it) {
            let tid = self.id();
            self.tracks.insert(ti.min(self.tracks.len()), Track { id: tid, ..Default::default() });
            self.put(it, ti.min(self.tracks.len() - 1));
        } else {
            self.put(it, ti);
        }
        Some(id)
    }

    /// Desfaz o composto: os itens voltam para a timeline (no trecho visível
    /// do composto), em trilhas novas acima dele.
    pub fn break_compound(&mut self, id: u64) -> Vec<u64> {
        let Some(it) = self.item(id).cloned() else { return Vec::new() };
        let ItemKind::Compound { seq, src_in, src_out } = it.kind else { return Vec::new() };
        if self.open.contains(&seq) {
            return Vec::new();
        }
        let Some(tracks) = self.seq_tracks(seq).cloned() else { return Vec::new() };
        let (ti, _) = self.find(id).unwrap();
        let mut out = Vec::new();
        let mut placed: Vec<(usize, Item)> = Vec::new();
        for (k, tr) in tracks.iter().enumerate() {
            for i in &tr.items {
                if i.end() <= src_in || i.start >= src_out {
                    continue;
                }
                let mut n = i.clone();
                n.id = self.id();
                n.group = None;
                if n.start < src_in {
                    n.resize_start(src_in - n.start);
                }
                if n.end() > src_out {
                    let e = n.end();
                    n.resize_end(src_out - e);
                }
                n.start = n.start - src_in + it.start;
                placed.push((k, n));
            }
        }
        // tira o composto e abre espaço: uma trilha nova por trilha interna
        self.tracks[ti].items.retain(|x| x.id != id);
        let n_inner = tracks.len();
        for k in 0..n_inner {
            let tid = self.id();
            self.tracks.insert(ti + k, Track { id: tid, captions: tracks[k].captions, ..Default::default() });
        }
        for (k, n) in placed {
            out.push(n.id);
            self.tracks[ti + k].items.push(n);
        }
        // sem uso em outro lugar: a sequência sai do projeto
        let used = self.all_items().filter_map(|i| i.compound()).any(|s| s == seq);
        if !used {
            self.sequences.retain(|s| s.id != seq);
        }
        self.settle();
        out
    }

    /// Todos os itens de todas as trilhas (de fora e das sequências).
    pub fn all_items(&self) -> impl Iterator<Item = &Item> {
        self.tracks.iter().chain(self.sequences.iter().flat_map(|s| s.tracks.iter())).flat_map(|t| t.items.iter())
    }

    /// Abre o composto `item` para editar o conteúdo dele.
    pub fn enter(&mut self, item: u64) -> bool {
        let Some(seq) = self.item(item).and_then(|i| i.compound()) else { return false };
        if self.open.contains(&seq) {
            return false;
        }
        let Some(si) = self.sequences.iter().position(|s| s.id == seq) else { return false };
        std::mem::swap(&mut self.tracks, &mut self.sequences[si].tracks);
        self.open.push(seq);
        true
    }

    /// Volta para a timeline de fora. Compostos que mostravam a sequência
    /// inteira acompanham a nova duração dela.
    pub fn leave(&mut self) -> bool {
        let Some(seq) = self.open.pop() else { return false };
        let len = self.tracks.iter().flat_map(|t| t.items.iter()).map(|i| i.end()).max().unwrap_or(0).max(MIN_LEN);
        if let Some(si) = self.sequences.iter().position(|s| s.id == seq) {
            std::mem::swap(&mut self.tracks, &mut self.sequences[si].tracks);
        }
        let fix = |items: &mut Vec<Item>| {
            for i in items.iter_mut() {
                if let ItemKind::Compound { seq: s, src_in, src_out } = &mut i.kind {
                    if *s == seq {
                        if *src_in == 0 || *src_out > len {
                            *src_out = len;
                        }
                        if *src_in >= *src_out {
                            *src_in = (*src_out - MIN_LEN).max(0);
                        }
                    }
                }
            }
        };
        for t in &mut self.tracks {
            fix(&mut t.items);
        }
        for s in &mut self.sequences {
            for t in &mut s.tracks {
                fix(&mut t.items);
            }
        }
        self.settle();
        true
    }

    /// Cópia com todos os compostos fechados (como é gravada).
    pub fn closed(&self) -> Project {
        let mut p = self.clone();
        while p.leave() {}
        p
    }

    /// Grava o projeto (caminhos relativos à pasta do arquivo, para mover junto).
    pub fn save(&mut self, path: &Path) -> Result<()> {
        let dir = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        for a in &mut self.assets {
            a.rel = relative(&dir, &a.path);
        }
        let json = if self.open.is_empty() { serde_json::to_string_pretty(self) } else { serde_json::to_string_pretty(&self.closed()) }.map_err(|e| e.to_string())?;
        let tmp = path.with_extension("fimotion-tmp");
        std::fs::write(&tmp, json).map_err(|e| format!("não foi possível gravar o projeto: {e}"))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("não foi possível gravar o projeto: {e}"))?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Project> {
        let s = std::fs::read_to_string(path).map_err(|e| format!("não foi possível abrir o projeto: {e}"))?;
        let mut p = super::migrate::parse(&s)?;
        let dir = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        for a in &mut p.assets {
            if !a.path.exists() {
                if let Some(r) = &a.rel {
                    let cand = dir.join(r);
                    if cand.exists() {
                        a.path = cand;
                    }
                }
            }
            a.missing = !a.path.exists();
        }
        while p.leave() {}
        p.settle();
        Ok(p)
    }

    /// Aponta um arquivo ausente para um novo caminho.
    pub fn relink(&mut self, asset: u64, path: &Path) -> Result<()> {
        let Some(old) = self.asset(asset).cloned() else { return Err("arquivo desconhecido".into()) };
        let a = Asset::probe(asset, path)?;
        if a.kind != old.kind {
            return Err("o arquivo escolhido é de outro tipo".into());
        }
        if let Some(x) = self.assets.iter_mut().find(|x| x.id == asset) {
            *x = Asset { rel: None, ..a };
        }
        Ok(())
    }

    pub fn missing(&self) -> Vec<u64> {
        self.assets.iter().filter(|a| a.missing).map(|a| a.id).collect()
    }
}

/// A principal pelo critério antigo: a trilha mais de baixo com vídeo/foto (ou a última).
pub(crate) fn legacy_main(tracks: &[Track]) -> usize {
    for (i, t) in tracks.iter().enumerate().rev() {
        if t.items.iter().any(|x| x.is_base()) {
            return i;
        }
    }
    tracks.len().saturating_sub(1)
}

pub fn even(v: u32) -> u32 {
    (v / 2 * 2).max(2)
}

/// Quadros por segundo comuns como fração (29,97 → 30000/1001).
pub fn fps_fraction(fps: f64) -> (u32, u32) {
    for (n, d) in [(24000, 1001), (30000, 1001), (60000, 1001)] {
        if (fps - n as f64 / d as f64).abs() < 0.01 {
            return (n, d);
        }
    }
    let r = fps.round().clamp(1.0, 240.0) as u32;
    (r, 1)
}

fn relative(dir: &Path, p: &Path) -> Option<String> {
    let a: Vec<_> = dir.components().collect();
    let b: Vec<_> = p.components().collect();
    let common = a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count();
    if common == 0 {
        return None; // outra unidade de disco
    }
    let mut out = PathBuf::new();
    for _ in common..a.len() {
        out.push("..");
    }
    for c in &b[common..] {
        out.push(c.as_os_str());
    }
    Some(out.to_string_lossy().replace('\\', "/"))
}

/// Desfazer/refazer por cópias do projeto (projetos são pequenos).
#[derive(Default)]
pub struct History {
    undo: Vec<Project>,
    redo: Vec<Project>,
}

impl History {
    const MAX: usize = 300;
    /// Guarda o estado ANTES de uma alteração.
    pub fn push(&mut self, before: &Project) {
        self.undo.push(before.clone());
        if self.undo.len() > Self::MAX {
            self.undo.remove(0);
        }
        self.redo.clear();
    }
    pub fn undo(&mut self, cur: &mut Project) -> bool {
        let Some(p) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(cur, p));
        true
    }
    pub fn redo(&mut self, cur: &mut Project) -> bool {
        let Some(p) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(cur, p));
        true
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(p: &mut Project, start: i64, len: i64) -> Item {
        let id = p.id();
        let mut it = Item::new(id, start, ItemKind::Media { asset: 1, src_in: 0, src_out: len, video: true, audio: true });
        it.start = start;
        it
    }

    fn proj() -> Project {
        let mut p = Project::new("t");
        p.assets.push(Asset {
            id: 1,
            path: "/x/a.mp4".into(),
            rel: None,
            kind: AssetKind::Video,
            duration: 20 * SEC,
            width: 1280,
            height: 720,
            fps: 30.0,
            has_audio: true,
            has_video: true,
            missing: false,
        });
        p.next_id = 10;
        p.magnetic = false;
        p
    }

    #[test]
    fn place_and_overlap_creates_track() {
        let mut p = proj();
        let a = media(&mut p, 0, 4 * SEC);
        let b = media(&mut p, 2 * SEC, 4 * SEC);
        assert_eq!(p.place(a, 0), 0);
        // sobrepõe: nova trilha acima (índice 0), a antiga desce
        assert_eq!(p.place(b, 0), 0);
        assert_eq!(p.tracks.len(), 2);
        assert_eq!(p.tracks[1].items[0].start, 0);
        assert_eq!(p.duration(), 6 * SEC);
    }

    #[test]
    fn split_keeps_source_continuity() {
        let mut p = proj();
        let mut a = media(&mut p, SEC, 10 * SEC);
        a.speed = 2.0; // 5 s na timeline
        let id = a.id;
        p.place(a, 0);
        let b = p.split(id, 3 * SEC).unwrap();
        let (x, y) = (p.item(id).unwrap().clone(), p.item(b).unwrap().clone());
        assert_eq!(x.end(), 3 * SEC);
        assert_eq!(y.start, 3 * SEC);
        assert_eq!(y.end(), 6 * SEC);
        match (&x.kind, &y.kind) {
            (ItemKind::Media { src_out, .. }, ItemKind::Media { src_in, .. }) => {
                assert_eq!(*src_out, 4 * SEC);
                assert_eq!(*src_in, 4 * SEC);
            }
            _ => panic!(),
        }
        // fora do item: não divide
        assert!(p.split(id, 10 * SEC).is_none());
    }

    #[test]
    fn trims_respect_neighbors_and_source() {
        let mut p = proj();
        let a = media(&mut p, 0, 5 * SEC);
        let mut b = media(&mut p, 6 * SEC, 5 * SEC);
        if let ItemKind::Media { src_in, src_out, .. } = &mut b.kind {
            *src_in = 2 * SEC;
            *src_out = 7 * SEC;
        }
        let (ia, ib) = (a.id, b.id);
        p.place(a, 0);
        p.place(b, 0);
        // a direita de A não passa do início de B
        p.trim_end(ia, 9 * SEC);
        assert_eq!(p.item(ia).unwrap().end(), 6 * SEC);
        // a esquerda de B não passa do fim de A nem do começo do arquivo
        p.trim_start(ib, 0);
        let b = p.item(ib).unwrap();
        assert_eq!(b.start, 6 * SEC);
        p.trim_end(ia, 3 * SEC);
        p.trim_start(ib, 2 * SEC);
        let b = p.item(ib).unwrap();
        assert_eq!(b.start, 4 * SEC); // só havia 2 s antes no arquivo
        assert!(matches!(b.kind, ItemKind::Media { src_in: 0, .. }));
        // fim não passa do arquivo
        p.trim_end(ib, 60 * SEC);
        assert_eq!(p.item(ib).unwrap().end(), 4 * SEC + 20 * SEC);
    }

    #[test]
    fn gaps_and_move() {
        let mut p = proj();
        let a = media(&mut p, SEC, 2 * SEC);
        let b = media(&mut p, 5 * SEC, 2 * SEC);
        let (ia, ib) = (a.id, b.id);
        p.place(a, 0);
        p.place(b, 0);
        assert_eq!(p.gaps(0), vec![(0, SEC), (3 * SEC, 5 * SEC)]);
        assert!(p.close_gap(0, 4 * SEC));
        assert_eq!(p.item(ib).unwrap().start, 3 * SEC);
        assert_eq!(p.close_all_gaps(), 1);
        assert_eq!(p.item(ia).unwrap().start, 0);
        // mover B por cima de A: vai para trilha nova
        p.move_items(&[ib], -2 * SEC, 0);
        assert_eq!(p.tracks.len(), 2);
        // mover para antes do zero: fica no zero
        p.move_items(&[ia], -10 * SEC, 0);
        assert_eq!(p.item(ia).unwrap().start, 0);
    }

    #[test]
    fn duplicate_groups_detach_and_history() {
        let mut p = proj();
        let a = media(&mut p, 0, 2 * SEC);
        let ia = a.id;
        p.place(a, 0);
        let mut h = History::default();
        h.push(&p);
        let d = p.duplicate(&[ia]);
        assert_eq!(p.item(d[0]).unwrap().start, 2 * SEC);
        p.group(&[ia, d[0]]);
        assert_eq!(p.with_groups(&[ia]).len(), 2);
        let au = p.detach_audio(ia).unwrap();
        assert!(!p.item(ia).unwrap().has_audio_part());
        assert!(p.item(au).unwrap().has_audio_part());
        assert!(!p.item(au).unwrap().is_visual());
        assert!(h.undo(&mut p));
        assert!(p.item(d[0]).is_none());
        assert!(h.redo(&mut p));
        assert!(p.item(au).is_some());
    }

    #[test]
    fn speed_change_moves_when_no_room() {
        let mut p = proj();
        let a = media(&mut p, 0, 4 * SEC);
        let b = media(&mut p, 4 * SEC, 4 * SEC);
        let (ia, ib) = (a.id, b.id);
        p.place(a, 0);
        p.place(b, 0);
        p.set_speed(ia, 2.0);
        assert_eq!(p.item(ia).unwrap().end(), 2 * SEC);
        p.set_speed(ia, 0.5);
        // 8 s não cabem antes de B: trilha nova
        assert_eq!(p.tracks.len(), 2);
        assert_eq!(p.item(ia).unwrap().end(), 8 * SEC);
        assert_eq!(p.item(ib).unwrap().start, 4 * SEC);
    }

    #[test]
    fn save_load_relative_paths() {
        let dir = std::env::temp_dir().join(format!("fimotion-proj-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("midia")).unwrap();
        let f = dir.join("midia/a.mp4");
        std::fs::write(&f, b"x").unwrap();
        let mut p = proj();
        p.assets[0].path = f.clone();
        let it = media(&mut p, 0, SEC);
        p.place(it, 0);
        let pf = dir.join("p.fimotion");
        p.save(&pf).unwrap();
        assert_eq!(p.assets[0].rel.as_deref(), Some("midia/a.mp4"));
        // move a pasta inteira: acha pelo caminho relativo
        let dir2 = std::env::temp_dir().join(format!("fimotion-proj2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir2);
        std::fs::rename(&dir, &dir2).unwrap();
        let q = Project::load(&dir2.join("p.fimotion")).unwrap();
        assert!(!q.assets[0].missing);
        assert_eq!(q.assets[0].path, dir2.join("midia/a.mp4"));
        assert_eq!(q.tracks[0].items.len(), 1);
        std::fs::remove_dir_all(&dir2).unwrap();
    }

    fn magnetic() -> Project {
        let mut p = proj();
        p.magnetic = true;
        p
    }

    fn text(p: &mut Project, start: i64, len: i64) -> Item {
        let id = p.id();
        Item::new(id, start, ItemKind::Text { text: "t".into(), style: Default::default(), duration: len })
    }

    #[test]
    fn main_track_is_explicit_and_kept() {
        let mut p = magnetic();
        let a = media(&mut p, 3 * SEC, 2 * SEC);
        let ia = a.id;
        p.place(a, 0);
        assert!(p.tracks[0].main);
        // magnética: colado no zero
        assert_eq!(p.item(ia).unwrap().start, 0);
        // texto na principal vai para uma trilha acima
        let t = text(&mut p, 0, SEC);
        assert_eq!(p.place(t, 0), 0);
        assert_eq!(p.main_track(), 1);
        // som pedido na principal vai para baixo dela
        let id = p.id();
        let au = Item::new(id, 0, ItemKind::Media { asset: 1, src_in: 0, src_out: SEC, video: false, audio: true });
        assert_eq!(p.place(au, 1), 2);
        // esvaziar a principal não a apaga
        p.remove(&[ia]);
        assert!(p.tracks.iter().any(|t| t.main && t.items.is_empty()));
    }

    #[test]
    fn append_routes_by_kind() {
        let mut p = magnetic();
        let a = media(&mut p, 0, 2 * SEC);
        let b = media(&mut p, 0, 3 * SEC);
        let (ia, ib) = (a.id, b.id);
        p.append(a);
        p.append(b);
        assert_eq!(p.item(ib).unwrap().start, 2 * SEC);
        let id = p.id();
        let au = Item::new(id, 0, ItemKind::Media { asset: 1, src_in: 0, src_out: SEC, video: false, audio: true });
        p.append(au);
        let (ta, _) = p.find(ia).unwrap();
        let (tu, _) = p.find(id).unwrap();
        assert!(p.tracks[ta].main && tu == ta + 1);
    }

    #[test]
    fn magnetic_main_moves_trims_and_speed() {
        let mut p = magnetic();
        let ids: Vec<u64> = (0..3)
            .map(|_| {
                let it = media(&mut p, 0, 2 * SEC);
                let id = it.id;
                p.append(it);
                id
            })
            .collect();
        // aparar o fim do primeiro empurra os outros
        p.trim_end(ids[0], 3 * SEC);
        assert_eq!(p.item(ids[1]).unwrap().start, 3 * SEC);
        p.trim_end(ids[0], SEC);
        assert_eq!(p.item(ids[1]).unwrap().start, SEC);
        // aparar o começo do segundo: ele continua colado, o terceiro anda
        p.trim_start(ids[1], SEC + SEC / 2);
        assert_eq!(p.item(ids[1]).unwrap().start, SEC);
        assert_eq!(p.item(ids[2]).unwrap().start, 2 * SEC + SEC / 2);
        // velocidade dobrada encurta e puxa os seguintes
        p.set_speed(ids[2], 2.0);
        assert_eq!(p.item(ids[2]).unwrap().duration(), SEC);
        // mover o último para o começo
        let at = p.move_to_main(&[ids[2]], 0);
        assert_eq!(at, 0);
        assert_eq!(p.item(ids[2]).unwrap().start, 0);
        assert_eq!(p.item(ids[0]).unwrap().start, SEC);
        // e de volta para o fim
        p.move_to_main(&[ids[2]], 100 * SEC);
        assert_eq!(p.item(ids[0]).unwrap().start, 0);
        assert!(p.compact_main() == false);
        // excluir fecha o buraco
        p.remove(&[ids[0]]);
        assert_eq!(p.item(ids[1]).unwrap().start, 0);
    }

    #[test]
    fn locked_track_refuses_items() {
        let mut p = proj();
        let a = media(&mut p, 0, 2 * SEC);
        p.place(a, 0);
        p.tracks[0].locked = true;
        let b = media(&mut p, 5 * SEC, SEC);
        let ib = b.id;
        assert_eq!(p.place(b, 0), 0, "vai para uma trilha nova acima");
        assert!(!p.is_locked(ib));
        p.move_items(&[ib], 0, 1);
        assert!(!p.is_locked(ib), "não entra na travada");
    }

    #[test]
    fn chosen_aspect_is_kept_on_import() {
        let dir = std::env::temp_dir();
        let mut p = Project::new("x");
        p.canvas.width = 1080;
        p.canvas.height = 1920;
        p.canvas_fixed = true;
        // sem arquivo de verdade o probe falha; só confere a regra
        assert!(p.import(&dir.join("nao-existe.mp4")).is_err());
        assert_eq!((p.canvas.width, p.canvas.height), (1080, 1920));
    }

    #[test]
    fn frames_and_fps() {
        assert_eq!(fps_fraction(29.97), (30000, 1001));
        assert_eq!(fps_fraction(25.0), (25, 1));
        let c = Canvas { width: 2, height: 2, fps_num: 30, fps_den: 1, background: Background::Blur };
        assert_eq!(c.frame_time(30), SEC);
        assert_eq!(c.frame_at(SEC), 30);
        assert_eq!(c.frame_at(c.frame_time(7)), 7);
    }

    fn img(p: &mut Project, start: i64, len: i64) -> Item {
        let id = p.id();
        Item::new(id, start, ItemKind::Image { asset: 1, duration: len })
    }

    fn starts(p: &Project, ti: usize) -> Vec<(i64, i64)> {
        p.tracks[ti].items.iter().map(|i| (i.start, i.end())).collect()
    }

    #[test]
    fn ripple_delete_and_trim() {
        let mut p = proj();
        p.ripple = true;
        for k in 0..3 {
            let it = media(&mut p, k * 2 * SEC, 2 * SEC);
            p.place(it, 0);
        }
        // um texto em outra trilha não anda
        let id = p.id();
        p.place(Item::new(id, 3 * SEC, ItemKind::Text { text: "a".into(), style: TextStyle::default(), duration: SEC }), 0);
        let ti = p.tracks.iter().position(|t| t.items.len() == 3).unwrap();
        let ids: Vec<u64> = p.tracks[ti].items.iter().map(|i| i.id).collect();
        p.delete(&[ids[1]]);
        let ti = p.find(ids[0]).unwrap().0;
        assert_eq!(starts(&p, ti), vec![(0, 2 * SEC), (2 * SEC, 4 * SEC)]);
        assert_eq!(p.item(id).unwrap().start, 3 * SEC);
        // encurta a direita do primeiro: o seguinte vem junto
        p.trim_end(ids[0], SEC);
        assert_eq!(starts(&p, ti), vec![(0, SEC), (SEC, 3 * SEC)]);
        // cresce de novo (há arquivo sobrando)
        p.trim_end(ids[0], 3 * SEC);
        assert_eq!(starts(&p, ti), vec![(0, 3 * SEC), (3 * SEC, 5 * SEC)]);
        // borda esquerda: o começo fica, o resto anda para trás
        p.trim_start(ids[2], 3 * SEC + SEC / 2);
        assert_eq!(starts(&p, ti)[1], (3 * SEC, 4 * SEC + SEC / 2));
    }

    #[test]
    fn roll_slip_slide() {
        let mut p = proj();
        let mut a = media(&mut p, 0, 2 * SEC);
        a.kind = ItemKind::Media { asset: 1, src_in: SEC, src_out: 3 * SEC, video: true, audio: true };
        let mut b = media(&mut p, 2 * SEC, 2 * SEC);
        b.kind = ItemKind::Media { asset: 1, src_in: 5 * SEC, src_out: 7 * SEC, video: true, audio: true };
        let mut c = media(&mut p, 4 * SEC, 2 * SEC);
        c.kind = ItemKind::Media { asset: 1, src_in: 10 * SEC, src_out: 12 * SEC, video: true, audio: true };
        let (ia, ib, ic) = (a.id, b.id, c.id);
        p.place(a, 0);
        p.place(b, 0);
        p.place(c, 0);
        // roll: ponto de 2 s para 2,5 s
        assert_eq!(p.roll(ia, 2 * SEC + SEC / 2), Some(2 * SEC + SEC / 2));
        assert_eq!(starts(&p, 0), vec![(0, 2 * SEC + SEC / 2), (2 * SEC + SEC / 2, 4 * SEC), (4 * SEC, 6 * SEC)]);
        assert!(matches!(p.item(ib).unwrap().kind, ItemKind::Media { src_in, .. } if src_in == 5 * SEC + SEC / 2));
        // slip: o trecho anda, o lugar não; limitado ao começo do arquivo
        assert!(p.slip(ic, -20 * SEC));
        assert!(matches!(p.item(ic).unwrap().kind, ItemKind::Media { src_in: 0, src_out, .. } if src_out == 2 * SEC));
        // sem arquivo antes do começo de c, o slide para a esquerda não anda
        assert_eq!(p.slide(ib, -SEC / 2), 0);
        p.slip(ic, SEC);
        assert_eq!(p.item(ic).unwrap().start, 4 * SEC);
        // slide do meio 0,5 s para a esquerda
        let d = p.slide(ib, -SEC / 2);
        assert_eq!(d, -SEC / 2);
        assert_eq!(starts(&p, 0), vec![(0, 2 * SEC), (2 * SEC, 3 * SEC + SEC / 2), (3 * SEC + SEC / 2, 6 * SEC)]);
        assert!(matches!(p.item(ic).unwrap().kind, ItemKind::Media { src_in, .. } if src_in == SEC / 2));
    }

    #[test]
    fn insert_overwrite_lift_extract() {
        let mut p = proj();
        let it = img(&mut p, 0, 6 * SEC);
        let first = it.id;
        p.place(it, 0);
        let mut x = img(&mut p, 2 * SEC, SEC);
        x.kind = ItemKind::Image { asset: 1, duration: SEC };
        p.insert_ripple(x, 0);
        assert_eq!(starts(&p, 0), vec![(0, 2 * SEC), (2 * SEC, 3 * SEC), (3 * SEC, 7 * SEC)]);
        let y = img(&mut p, SEC, SEC);
        p.overwrite(y, 0);
        assert_eq!(starts(&p, 0), vec![(0, SEC), (SEC, 2 * SEC), (2 * SEC, 3 * SEC), (3 * SEC, 7 * SEC)]);
        p.lift_range(4 * SEC, 5 * SEC, false);
        assert_eq!(starts(&p, 0)[3..], [(3 * SEC, 4 * SEC), (5 * SEC, 7 * SEC)]);
        p.markers.push(Marker { id: 999, time: 6 * SEC, duration: 0, note: String::new(), color: 0 });
        p.lift_range(0, SEC, true);
        assert_eq!(p.tracks[0].items[0].id != first, true);
        assert_eq!(p.markers[0].time, 5 * SEC);
    }

    #[test]
    fn freeze_reverse_and_audio_link() {
        let mut p = proj();
        p.magnetic = true;
        let a = media(&mut p, 0, 4 * SEC);
        let ia = a.id;
        p.append(a);
        let f = p.freeze(ia, SEC, 1, 2 * SEC).unwrap();
        let main = p.main_track();
        assert_eq!(starts(&p, main), vec![(0, SEC), (SEC, 3 * SEC), (3 * SEC, 6 * SEC)]);
        assert!(matches!(p.item(f).unwrap().kind, ItemKind::Image { .. }));
        // reverso e volta
        assert!(p.set_reversed(ia, 77, SEC));
        assert!(matches!(p.item(ia).unwrap().kind, ItemKind::Media { asset: 77, .. }));
        assert!(p.set_reversed(ia, 0, 0));
        assert!(matches!(p.item(ia).unwrap().kind, ItemKind::Media { asset: 1, src_out, .. } if src_out == SEC));
        // áudio separado volta
        let aud = p.detach_audio(ia).unwrap();
        assert_eq!(p.item(aud).unwrap().linked, Some(ia));
        assert!(p.can_restore_audio(aud) && p.can_restore_audio(ia));
        assert!(p.restore_audio(aud));
        assert!(p.item(aud).is_none());
        assert!(p.item(ia).unwrap().has_audio_part());
    }

    #[test]
    fn markers_to_chapters() {
        let mut p = proj();
        let m = p.add_marker(10 * SEC);
        p.marker_mut(m).unwrap().note = "Abertura\nlinha 2".into();
        p.add_marker(30 * SEC);
        let ch = p.chapters(0, 60 * SEC);
        assert_eq!(ch.len(), 3);
        assert_eq!(ch[0], (0, 10 * SEC, "Início".into()));
        assert_eq!(ch[1], (10 * SEC, 30 * SEC, "Abertura".into()));
        assert_eq!(ch[2].1, 60 * SEC);
        // intervalo: relativos ao começo
        let ch = p.chapters(10 * SEC, 40 * SEC);
        assert_eq!(ch[0], (0, 20 * SEC, "Abertura".into()));
    }

    #[test]
    fn keyframes_follow_edits() {
        use crate::vedit::props::Prop;
        let mut p = proj();
        let mut a = media(&mut p, 0, 10 * SEC);
        // opacidade 0 → 1 de 0 a 4 s
        a.toggle_key(Prop::Opacity, 0);
        a.set_value(Prop::Opacity, 0, 0.0);
        a.toggle_key(Prop::Opacity, 4 * SEC);
        a.set_value(Prop::Opacity, 4 * SEC, 1.0);
        let id = a.id;
        p.place(a, 0);
        let op = |p: &Project, id: u64, t: i64| p.item(id).unwrap().at(t).opacity;
        let before: Vec<f32> = (0..9).map(|k| op(&p, id, k * SEC / 2)).collect();
        // dividir em 1 s: as duas partes dão o mesmo valor que antes
        let b = p.split(id, SEC).unwrap();
        for k in 0..9 {
            let t = k * SEC / 2;
            let who = if t < SEC { id } else { b };
            assert!((op(&p, who, t) - before[k as usize]).abs() < 1e-4, "t={t}");
        }
        // aparar o começo da segunda parte: o valor no mesmo ponto do conteúdo fica
        p.trim_start(b, 2 * SEC);
        assert!((op(&p, b, 3 * SEC) - 0.75).abs() < 1e-4);
        assert_eq!(p.item(b).unwrap().channel(Prop::Opacity).unwrap().keys[0].t, -SEC);
        // velocidade 2x: as chaves ficam na metade do tempo
        p.set_speed(b, 2.0);
        let it = p.item(b).unwrap();
        assert_eq!(it.channel(Prop::Opacity).unwrap().keys.last().unwrap().t, SEC);
        // congelar grava o valor do instante e sem canais
        let mut q = proj();
        let mut c = media(&mut q, 0, 10 * SEC);
        c.toggle_key(Prop::Scale, 0);
        c.set_value(Prop::Scale, 2 * SEC, 2.0);
        let cid = c.id;
        q.place(c, 0);
        q.assets.push(Asset { id: 2, kind: AssetKind::Image, path: "/x/q.png".into(), ..q.assets[0].clone() });
        let f = q.freeze(cid, SEC, 2, SEC).unwrap();
        let fi = q.item(f).unwrap();
        assert!(fi.channels.is_empty() && (fi.tf.scale - 1.5).abs() < 1e-4);
    }
}
