//! Testes da remoção de fundo. O refino e a cor de borda não precisam do
//! modelo; o recorte automático precisa do Motor de IA e do modelo
//! (tools/build_ai.sh) e é pulado sem eles.
use filume_core::matte::{self, Rect};
use filume_core::upscale::Device;

fn ready() -> bool {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dist-extra/ai");
    if std::env::var_os("FILUME_AI").is_none() {
        let eng = root.join(if cfg!(windows) { "windows" } else { "linux" });
        if eng.is_dir() {
            std::env::set_var("FILUME_AI", eng);
        }
    }
    if std::env::var_os("FILUME_MATTE_MODELS").is_none() && root.join("matte/recorte.param").is_file() {
        std::env::set_var("FILUME_MATTE_MODELS", root.join("matte"));
    }
    let ok = matte::available();
    if !ok {
        eprintln!("modelo de recorte ausente: teste pulado");
    }
    ok
}

/// Metade esquerda vermelha, direita azul; borda em x = 100.
fn split(w: u32, h: u32) -> Vec<u8> {
    let mut v = Vec::new();
    for _ in 0..h {
        for x in 0..w {
            v.extend_from_slice(if x < 100 { &[220, 30, 30, 255] } else { &[30, 40, 210, 255] });
        }
    }
    v
}

#[test]
fn refine_snaps_blurry_edge_to_color_edge() {
    let (w, h) = (200u32, 120u32);
    let rgba = split(w, h);
    // máscara borrada e deslocada: rampa de x = 88 a 112
    let mut alpha: Vec<u8> = (0..h)
        .flat_map(|_| (0..w).map(|x| ((112.0 - x as f32) / 24.0).clamp(0.0, 1.0) * 255.0).map(|v| v.round() as u8))
        .collect();
    let before = alpha[(60 * w + 99) as usize] as i32 - alpha[(60 * w + 100) as usize] as i32;
    matte::refine(&rgba, w, h, &mut alpha, Rect { x: 0, y: 0, w: w as i32, h: h as i32 }, 16, 1.0, None).unwrap();
    let row = &alpha[(60 * w) as usize..(61 * w) as usize];
    // degrau forte exatamente na borda das cores (antes: rampa lisa)
    let step = row[99] as i32 - row[100] as i32;
    assert!(before < 15 && step > 100, "sem degrau na borda: {before} -> {step} ({:?})", &row[90..110]);
    // longe da borda, nada muda
    assert_eq!(row[10], 255);
    assert_eq!(row[190], 0);
}

#[test]
fn refine_respects_selection() {
    let (w, h) = (200u32, 120u32);
    let rgba = split(w, h);
    let orig: Vec<u8> =
        (0..h).flat_map(|_| (0..w).map(|x| (((112.0 - x as f32) / 24.0).clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
    let mut alpha = orig.clone();
    // só a metade de cima pode mudar
    let r = Rect { x: 0, y: 0, w: w as i32, h: 60 };
    let sel = vec![255u8; (w * 60) as usize];
    matte::refine(&rgba, w, h, &mut alpha, r, 8, 1.0, Some(&sel)).unwrap();
    assert_ne!(&alpha[(30 * w) as usize..(31 * w) as usize], &orig[(30 * w) as usize..(31 * w) as usize]);
    assert_eq!(&alpha[(90 * w) as usize..], &orig[(90 * w) as usize..]);
}

#[test]
fn foreground_removes_background_tint() {
    // assunto vermelho sobre fundo verde; a borda (alfa 0.5) mistura os dois
    let (w, h) = (160u32, 80u32);
    let mut rgba = Vec::new();
    let mut alpha = Vec::new();
    for _ in 0..h {
        for x in 0..w {
            let a = if x < 78 { 1.0 } else if x < 82 { 0.5 } else { 0.0 };
            let (f, b) = ([220.0, 30.0, 30.0], [20.0, 200.0, 40.0]);
            for c in 0..3 {
                rgba.push((f[c] * a + b[c] * (1.0 - a)) as u8);
            }
            rgba.push(255);
            alpha.push((a * 255.0) as u8);
        }
    }
    let out = matte::foreground(&rgba, w, h, &alpha).unwrap();
    let px = |x: u32| &out[((40 * w + x) * 4) as usize..((40 * w + x) * 4 + 4) as usize];
    let edge = px(80);
    assert_eq!(edge[3], 127);
    assert!(edge[0] > 180 && edge[1] < 80, "borda ainda esverdeada: {edge:?}");
    assert_eq!(px(10), &[220, 30, 30, 255]);
}

#[test]
fn predict_finds_subject() {
    if !ready() {
        return;
    }
    // disco claro e texturizado sobre fundo liso escuro
    let (w, h) = (640u32, 480u32);
    let mut rgba = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let d = ((x as f32 - 320.0).powi(2) + (y as f32 - 240.0).powi(2)).sqrt();
            let v = if d < 150.0 { [230, 180 + ((x * 7 + y * 3) % 40) as u8, 40, 255] } else { [40, 60, 90, 255] };
            rgba.extend_from_slice(&v);
        }
    }
    let (alpha, dev) = matte::predict(&rgba, w, h, Device::Cpu, 0).unwrap();
    eprintln!("recorte: {dev}");
    assert_eq!(alpha.len(), (w * h) as usize);
    assert!(alpha[(240 * w + 320) as usize] > 200, "centro do disco não é assunto");
    assert!(alpha[(10 * w + 10) as usize] < 50, "canto não é fundo");
}

#[test]
fn brush_refine_separates_strands_from_background() {
    // assunto vermelho até x = 80; depois "fios" vermelhos de 2 px a cada 8 px
    // sobre fundo azul até x = 120; máscara cobre tudo até 120 (pintada inteira)
    let (w, h) = (200u32, 100u32);
    let mut rgba = Vec::new();
    for _ in 0..h {
        for x in 0..w {
            let red = x < 80 || (x < 120 && x % 8 < 2);
            rgba.extend_from_slice(if red { &[200, 40, 30, 255] } else { &[40, 70, 200, 255] });
        }
    }
    let mut alpha: Vec<u8> = (0..h).flat_map(|_| (0..w).map(|x| if x < 120 { 255 } else { 0 })).collect();
    let r = Rect { x: 76, y: 20, w: 48, h: 60 };
    let sel = vec![255u8; (r.w * r.h) as usize];
    matte::refine(&rgba, w, h, &mut alpha, r, 12, 1.0, Some(&sel)).unwrap();
    let row = &alpha[(50 * w) as usize..(51 * w) as usize];
    // fios continuam; o fundo entre eles sai
    for x in [88usize, 96, 104, 112] {
        assert!(row[x] > 170, "fio em x={x} sumiu: {:?}", &row[84..120]);
        assert!(row[x + 4] < 80, "fundo em x={} ficou: {:?}", x + 4, &row[84..120]);
    }
    // fora do traço, nada muda
    assert_eq!(alpha[(5 * w + 100) as usize], 255);
}

#[test]
fn foreground_keeps_subject_color_in_erased_hole() {
    // assunto vermelho (x < 300) sobre fundo claro; um "furo" apagado com
    // borda suave no meio do vermelho: a borda continua vermelha
    let (w, h) = (400u32, 200u32);
    let mut rgba = Vec::new();
    let mut alpha = Vec::new();
    for y in 0..h {
        for x in 0..w {
            rgba.extend_from_slice(if x < 300 { &[200, 30, 30, 255] } else { &[235, 240, 245, 255] });
            let d = (y as f32 - 100.0).abs();
            let a = if x >= 300 { 0.0 } else if x > 60 && x < 240 { ((d - 10.0) / 10.0).clamp(0.0, 1.0) } else { 1.0 };
            alpha.push((a * 255.0).round() as u8);
        }
    }
    let out = matte::foreground(&rgba, w, h, &alpha).unwrap();
    for y in [88u32, 92, 108, 112] {
        let i = ((y * w + 150) * 4) as usize;
        let px = &out[i..i + 4];
        assert!(px[0] > 150 && px[1] < 90 && px[2] < 90, "borda do furo em y={y} não é vermelha: {px:?}");
    }
}
