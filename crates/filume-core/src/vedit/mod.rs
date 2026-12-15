//! Editor de vídeo do FiMotion: modelo do projeto, compositor, mixer de
//! áudio, prévia e exportação, sobre o motor FFmpeg do núcleo C++.

pub mod audio;
pub mod captions;
pub mod compose;
pub mod fx;
pub mod gpu;
pub mod keyframe;
pub mod mask;
pub mod media;
pub mod migrate;
pub mod mix;
pub mod playback;
pub mod project;
pub mod proxy;
pub mod props;
pub mod render;
pub mod text;
pub mod transcript;

pub use media::{Frame, RATE};
pub use project::{Asset, AssetKind, Background, Canvas, Fit, History, Item, ItemKind, Project, TextAlign, TextStyle, Track, Transform, SEC};

/// O motor de vídeo (FFmpeg com H.264/H.265/AAC) está disponível?
pub fn engine() -> crate::Result<()> {
    crate::vcompress::engine()
}
