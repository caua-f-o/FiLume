//! Monta um projeto de demonstração com os recursos da E2 (transição, cor,
//! efeitos, texto animado, formas, imagem na imagem) e grava quadros em PPM:
//! `cargo run -p filume-core --example vedit_demo -- video.mp4 saida.fimotion pasta-quadros`
use filume_core::vedit::compose::{compose, Sources};
use filume_core::vedit::project::*;
use std::io::Write;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 3 {
        eprintln!("uso: vedit_demo video.mp4 saida.fimotion pasta-quadros");
        std::process::exit(2);
    }
    filume_core::vedit::engine().expect("motor de vídeo");
    let mut p = Project::new("Demonstração E2");
    let asset = p.import(std::path::Path::new(&a[0])).expect("vídeo");
    // clipe A (0–4 s) com filtro Cinema e vinheta
    let mut c1 = p.item_for_asset(asset, 0).unwrap();
    if let ItemKind::Media { src_out, .. } = &mut c1.kind {
        *src_out = 4 * SEC;
    }
    c1.filter = Some((Filter::Cinema, 1.0));
    c1.effects.push(Effect { kind: EffectKind::Vignette, amount: 0.7 });
    p.place(c1, 0);
    // clipe B (4–8 s, outro trecho) com dissolver de 1 s e Ken Burns
    let mut c2 = p.item_for_asset(asset, 4 * SEC).unwrap();
    if let ItemKind::Media { src_in, src_out, .. } = &mut c2.kind {
        *src_in = 8 * SEC;
        *src_out = 12 * SEC;
    }
    c2.transition = Some(Transition { kind: TransKind::WipeLeft, duration: SEC });
    c2.effects.push(Effect { kind: EffectKind::ZoomIn, amount: 1.0 });
    c2.color.saturation = -1.0;
    p.place(c2, 0);
    // imagem na imagem com VHS, no canto
    let mut pip = p.item_for_asset(asset, SEC).unwrap();
    if let ItemKind::Media { src_in, src_out, audio, .. } = &mut pip.kind {
        *src_in = 20 * SEC;
        *src_out = 26 * SEC;
        *audio = false;
    }
    pip.tf.scale = 0.33;
    pip.tf.x = 0.31;
    pip.tf.y = -0.31;
    pip.effects.push(Effect { kind: EffectKind::Vhs, amount: 0.8 });
    pip.anim_in = Some(Anim { kind: AnimKind::Pop, duration: 500_000 });
    p.place(pip, 0);
    // moldura arredondada sobre tudo
    let id = p.id();
    let mut fr = Shape::new(ShapeKind::RoundedFrame);
    fr.color = [255, 214, 10, 255];
    p.place(Item::new(id, 0, ItemKind::Shape { shape: fr, duration: 8 * SEC }), 0);
    // terço inferior com contorno e sombra, deslizando
    let id = p.id();
    let st = TextStyle {
        size: 0.06,
        align: TextAlign::Left,
        outline: Some([0, 0, 0, 255]),
        shadow: Some([0, 0, 0, 180]),
        ..Default::default()
    };
    let mut t = Item::new(id, 500_000, ItemKind::Text { text: "Nome Sobrenome\nCargo ou descrição".into(), style: st, duration: 6 * SEC });
    t.tf.x = -0.22;
    t.tf.y = 0.3;
    t.anim_in = Some(Anim { kind: AnimKind::SlideRight, duration: 600_000 });
    t.anim_out = Some(Anim { kind: AnimKind::Fade, duration: 500_000 });
    p.place(t, 0);
    let out = std::path::PathBuf::from(&a[1]);
    p.save(&out).expect("salvar");
    let dir = std::path::PathBuf::from(&a[2]);
    std::fs::create_dir_all(&dir).unwrap();
    let mut src = Sources::new(true);
    let (w, h) = (640, 360);
    for ms in [300, 1200, 3600, 4000, 4400, 7000] {
        let f = compose(&p, ms * 1000, w, h, &mut src);
        let mut file = std::fs::File::create(dir.join(format!("q{ms:05}.ppm"))).unwrap();
        write!(file, "P6\n{w} {h}\n255\n").unwrap();
        let rgb: Vec<u8> = f.px.chunks(4).flat_map(|c| [c[0], c[1], c[2]]).collect();
        file.write_all(&rgb).unwrap();
    }
    // tempo por quadro (sequência contínua, como na exportação)
    let (w, h) = (p.canvas.width, p.canvas.height);
    let mut src = Sources::new(true);
    let t0 = std::time::Instant::now();
    for i in 0..48 {
        compose(&p, 3 * SEC + i * 33_333, w, h, &mut src);
    }
    println!("{w}x{h}: {:.1} ms/quadro", t0.elapsed().as_secs_f64() * 1000.0 / 48.0);
    for (name, mut q) in [("sem efeitos", p.clone())] {
        for t in &mut q.tracks {
            for it in &mut t.items {
                it.effects.clear();
                it.filter = None;
                it.color = Default::default();
                it.transition = None;
            }
        }
        let mut src = Sources::new(true);
        let t0 = std::time::Instant::now();
        for i in 0..48 {
            compose(&q, 3 * SEC + i * 33_333, w, h, &mut src);
        }
        println!("{name}: {:.1} ms/quadro", t0.elapsed().as_secs_f64() * 1000.0 / 48.0);
    }
    println!("ok: {}", out.display());
}
