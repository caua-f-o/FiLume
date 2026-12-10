//! Testes do motor de ampliação com IA. Precisam do motor e dos modelos
//! (tools/build_upscale.sh): FILUME_UPSCALE=dist-extra/upscale/<alvo> e
//! FILUME_UPSCALE_MODELS=dist-extra/upscale/models. Sem eles, são pulados.
use filume_core::upscale::{self, Device, Model, Options};

fn ready() -> bool {
    if std::env::var_os("FILUME_UPSCALE").is_none() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dist-extra/upscale");
        let eng = root.join(if cfg!(windows) { "windows" } else { "linux" });
        if eng.is_dir() && root.join("models/foto.param").is_file() {
            std::env::set_var("FILUME_UPSCALE", eng);
            std::env::set_var("FILUME_UPSCALE_MODELS", root.join("models"));
        }
    }
    let ok = upscale::available();
    if !ok {
        eprintln!("motor de ampliação ausente: teste pulado");
    }
    ok
}

/// Imagem de teste com bordas, texturas e gradientes (determinística).
fn synthetic(w: u32, h: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    let mut seed = 12345u32;
    for y in 0..h {
        for x in 0..w {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            let n = ((seed >> 16) & 15) as i32 - 8;
            let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
            let ring = (((fx - 0.5).hypot(fy - 0.5) * 40.0).sin() > 0.0) as i32 * 90;
            let stripe = if (x / 3) % 2 == 0 && y > h / 2 { 70 } else { 0 };
            let r = (40.0 + 150.0 * fx) as i32 + ring / 2 + n;
            let g = (60.0 + 120.0 * fy) as i32 + stripe + n;
            let b = 90 + ring - stripe / 2 + n;
            v.extend_from_slice(&[r.clamp(0, 255) as u8, g.clamp(0, 255) as u8, b.clamp(0, 255) as u8, 255]);
        }
    }
    v
}

fn run(rgba: &[u8], w: u32, h: u32, o: &Options) -> Vec<u8> {
    upscale::upscale_rgba(rgba, w, h, o, |_| true).expect("ampliar").expect("não cancelado").0
}

fn diff(a: &[u8], b: &[u8]) -> (u8, f64) {
    let mut max = 0u8;
    let mut sum = 0u64;
    for (x, y) in a.iter().zip(b) {
        let d = x.abs_diff(*y);
        max = max.max(d);
        sum += d as u64;
    }
    (max, sum as f64 / a.len() as f64)
}

fn opts(m: Model, w: u32, h: u32, tile: u32) -> Options {
    let mut o = Options::new(m, w, h);
    o.device = Device::Cpu;
    o.tile = tile;
    o
}

#[test]
fn tiles_match_whole_image() {
    if !ready() {
        return;
    }
    let (w, h) = (100, 70);
    let img = synthetic(w, h);
    for m in [Model::Fast, Model::Illustration] {
        let whole = run(&img, w, h, &opts(m, w * 4, h * 4, 512));
        let tiled = run(&img, w, h, &opts(m, w * 4, h * 4, 32));
        let (max, mean) = diff(&whole, &tiled);
        eprintln!("{m:?}: blocos de 32 vs inteiro: máx {max}, média {mean:.3}");
        assert!(mean < 1.5, "emendas: média {mean}");
    }
}

#[test]
fn fractional_scale_is_lanczos_of_4x() {
    if !ready() {
        return;
    }
    let (w, h) = (90, 60);
    let img = synthetic(w, h);
    let full = run(&img, w, h, &opts(Model::Fast, w * 4, h * 4, 0));
    for (tw, th) in [(180, 120), (250, 167), (90, 60)] {
        let out = run(&img, w, h, &opts(Model::Fast, tw, th, 0));
        assert_eq!(out.len(), (tw * th * 4) as usize);
        let full_img = image::RgbaImage::from_raw(w * 4, h * 4, full.clone()).unwrap();
        let reference = image::imageops::resize(&full_img, tw, th, image::imageops::FilterType::Lanczos3);
        let (max, mean) = diff(&out, reference.as_raw());
        eprintln!("{tw}x{th}: vs 4× + Lanczos: máx {max}, média {mean:.3}");
        assert!(mean < 2.0, "média {mean}");
    }
}

#[test]
fn transparency_has_no_halo() {
    if !ready() {
        return;
    }
    // círculo laranja opaco com borda suave sobre fundo transparente PRETO
    let (w, h) = (64, 64);
    let mut img = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let d = ((x as f32 - 32.0).hypot(y as f32 - 32.0) - 20.0).clamp(-1.0, 1.0);
            let a = ((1.0 - d) * 127.5) as u8;
            let i = ((y * w + x) * 4) as usize;
            if a > 0 {
                img[i..i + 4].copy_from_slice(&[240, 140, 20, a]);
            }
        }
    }
    let out = run(&img, w, h, &opts(Model::Illustration, w * 4, h * 4, 0));
    let (mut dark, mut edge) = (0, 0);
    for p in out.chunks_exact(4) {
        if p[3] > 20 && p[3] < 235 {
            edge += 1;
            // halo escuro: a cor da borda puxaria para o preto do fundo
            if (p[0] as i32) < 180 {
                dark += 1;
            }
        }
    }
    eprintln!("borda: {edge} pixels, {dark} escuros");
    assert!(edge > 100);
    assert!(dark * 20 < edge, "halo escuro em {dark} de {edge} pixels da borda");
    // o miolo continua opaco e o fundo, transparente
    assert_eq!(out[((128 * 256 + 128) * 4 + 3) as usize], 255);
    assert_eq!(out[((4 * 256 + 4) * 4 + 3) as usize], 0);
}

#[test]
fn cancel_and_invalid() {
    if !ready() {
        return;
    }
    let (w, h) = (80, 80);
    let img = synthetic(w, h);
    let o = opts(Model::Fast, w * 4, h * 4, 32);
    let mut calls = 0;
    let r = upscale::upscale_rgba(&img, w, h, &o, |_| {
        calls += 1;
        calls < 2
    })
    .expect("sem erro");
    assert!(r.is_none(), "deveria ter cancelado");
    // além de 4× e abaixo de 1× são recusados
    assert!(upscale::upscale_rgba(&img, w, h, &opts(Model::Fast, w * 5, h * 4, 0), |_| true).is_err());
    assert!(upscale::upscale_rgba(&img, w, h, &opts(Model::Fast, w / 2, h, 0), |_| true).is_err());
}

#[test]
fn denoise_changes_fast_model() {
    if !ready() {
        return;
    }
    let (w, h) = (48, 48);
    let img = synthetic(w, h);
    let mut a = opts(Model::Fast, w * 2, h * 2, 0);
    a.denoise = 0.0;
    let mut b = a.clone();
    b.denoise = 1.0;
    let (max, _) = diff(&run(&img, w, h, &a), &run(&img, w, h, &b));
    assert!(max > 10, "o grau de ruído não mudou nada");
}
