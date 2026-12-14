//! Restauração de rostos: precisa do Motor de IA e dos modelos
//! (dist-extra/ai, gerados por tools/build_ai.sh). Sem eles, os testes passam
//! sem fazer nada. FILUME_FACES_SAMPLES=<pasta com .png> grava o resultado
//! de cada foto ao lado (…-rostos.png) para conferir a olho.
use filume_core::faces;
use filume_core::upscale::Device;
use filume_core::{Image, ImageFormat};
use std::path::PathBuf;

fn ready() -> bool {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../dist-extra/ai");
    if std::env::var_os("FILUME_AI").is_none() {
        let eng = root.join(if cfg!(windows) { "windows" } else { "linux" });
        if eng.is_dir() {
            std::env::set_var("FILUME_AI", eng);
        }
    }
    if std::env::var_os("FILUME_FACES_MODELS").is_none() {
        std::env::set_var("FILUME_FACES_MODELS", root.join("faces"));
    }
    let ok = faces::available();
    if !ok {
        eprintln!("motor de IA ou modelos de rostos ausentes: teste ignorado");
    }
    ok
}

#[test]
fn no_faces_leaves_image_untouched() {
    if !ready() {
        return;
    }
    // gradiente e listras: nada parecido com rosto
    let (w, h) = (300u32, 200u32);
    let mut px: Vec<u8> = (0..w * h).flat_map(|i| [(i % w) as u8, (i / w) as u8, ((i % 17) * 15) as u8, 255]).collect();
    let before = px.clone();
    let info = faces::restore(&mut px, w, h, 1.0, Device::Cpu, 0, |_| true).unwrap().unwrap();
    assert_eq!(info.faces, 0);
    assert_eq!(px, before);
}

#[test]
fn cancel_is_reported() {
    if !ready() {
        return;
    }
    let mut px = vec![128u8; 64 * 64 * 4];
    assert!(faces::restore(&mut px, 64, 64, 1.0, Device::Cpu, 0, |_| false).unwrap().is_none());
}

#[test]
fn sample_photos() {
    let Some(dir) = std::env::var_os("FILUME_FACES_SAMPLES") else { return };
    if !ready() {
        return;
    }
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect();
    files.retain(|p| p.extension().is_some_and(|e| e == "png") && !p.to_string_lossy().contains("-rostos"));
    files.sort();
    for f in files {
        let img = Image::load(&f).unwrap();
        let (w, h) = (img.width(), img.height());
        let mut px = img.pixels().to_vec();
        let alpha_before: Vec<u8> = px.iter().skip(3).step_by(4).copied().collect();
        let t = std::time::Instant::now();
        let info = faces::restore(&mut px, w, h, 1.0, Device::Cpu, 0, |_| true).unwrap().unwrap();
        eprintln!("{}: {} rosto(s), {} restaurado(s), {:?} em {}", f.display(), info.faces, info.restored, t.elapsed(), info.device);
        assert_eq!(info.faces, info.restored);
        let alpha_after: Vec<u8> = px.iter().skip(3).step_by(4).copied().collect();
        assert_eq!(alpha_before, alpha_after, "o alfa não muda");
        let out = f.with_file_name(format!("{}-rostos.png", f.file_stem().unwrap().to_string_lossy()));
        Image::from_rgba(w, h, &px).unwrap().save(&out, ImageFormat::Png, 0).unwrap();
    }
}
