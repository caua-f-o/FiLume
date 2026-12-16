//! Testes de ponta a ponta do motor do editor (precisam do FFmpeg:
//! FILUME_FFMPEG=<pasta das bibliotecas>; sem ele, os testes só avisam).

use filume_core::vedit::media::{AudioReader, Reader, Writer, WriterOptions};
use filume_core::vedit::project::{Background, Item, ItemKind, Project, TextStyle, SEC};
use filume_core::vedit::render::{export, ExportOptions};
use std::f32::consts::PI;
use std::path::{Path, PathBuf};

const W: u32 = 320;
const H: u32 = 180;
const FPS: u32 = 30;
const FRAMES: u32 = 90; // 3 s

fn ready() -> bool {
    match filume_core::vedit::engine() {
        Ok(()) => true,
        Err(e) => {
            eprintln!("motor de vídeo indisponível ({e}); teste ignorado");
            false
        }
    }
}

fn dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("fimotion-vedit-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Cor que identifica o quadro `i` (tolerante à compressão).
fn color(i: u32) -> [u8; 3] {
    [((i * 37) % 200 + 20) as u8, ((i * 11) % 200 + 30) as u8, ((i / 10) * 20 + 20) as u8]
}

fn which(c: &[u8]) -> Option<u32> {
    (0..FRAMES).min_by_key(|&i| {
        let k = color(i);
        (0..3).map(|j| (k[j] as i32 - c[j] as i32).abs()).sum::<i32>()
    })
}

fn tone(s: i64) -> f32 {
    (2.0 * PI * 440.0 * s as f32 / 48000.0).sin() * 0.5
}

/// Vídeo de teste: quadros de cor única numerada + tom de 440 Hz.
fn make_source(path: &Path) {
    let mut w = Writer::create(
        path,
        &WriterOptions { width: W, height: H, fps_num: FPS, fps_den: 1, hevc: false, crf: 4, speed: 0, audio_kbps: 192, chapters: Vec::new(), max_kbps: 0, denoise: 0 },
    )
    .unwrap();
    let spf = 48000 / FPS as i64;
    for i in 0..FRAMES {
        let c = color(i);
        let mut px = Vec::with_capacity((W * H * 4) as usize);
        for _ in 0..W * H {
            px.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
        w.video(&px).unwrap();
        let pcm: Vec<f32> = (0..spf).flat_map(|k| {
            let v = tone(i as i64 * spf + k);
            [v, v]
        }).collect();
        w.audio(&pcm).unwrap();
    }
    w.finish().unwrap();
}

fn center(f: &filume_core::vedit::Frame) -> Vec<u8> {
    let i = ((f.h / 2 * f.w + f.w / 2) * 4) as usize;
    f.px[i..i + 3].to_vec()
}

#[test]
fn engine_end_to_end() {
    if !ready() {
        return;
    }
    let d = dir();
    let src = d.join("fonte.mp4");
    make_source(&src);

    // ---- leitura quadro a quadro, em ordem embaralhada (busca exata)
    let mut r = Reader::open(&src).unwrap();
    assert_eq!((r.info.width, r.info.height), (W, H));
    assert!(r.info.has_audio && r.info.has_video);
    assert!((r.info.duration_us - 3 * SEC).abs() < 100_000, "{}", r.info.duration_us);
    let order = [0u32, 1, 2, 45, 44, 89, 10, 11, 12, 60, 3, 88, 30, 31, 29, 0];
    for &i in &order {
        // meio do quadro
        let t = (i as i64 * SEC + SEC / 60) / FPS as i64;
        let (f, _) = r.frame(t, 160, 160, false).unwrap();
        assert_eq!((f.w, f.h), (160, 90));
        assert_eq!(which(&center(&f)), Some(i), "quadro {i} em {t} µs: {:?}", center(&f));
    }

    // ---- áudio: posição exata em leituras soltas e seguidas
    let mut a = AudioReader::open(&src).unwrap();
    let mut buf = vec![0f32; 2048 * 2];
    for &start in &[48000i64, 1000, 100_000, 100_000 + 2048, 5000, 47_999] {
        a.read_samples(start, &mut buf);
        let err: f32 = (0..2048).map(|k| (buf[k * 2] - tone(start + k as i64)).abs()).sum::<f32>() / 2048.0;
        assert!(err < 0.05, "início {start}: erro médio {err}");
    }

    // ---- projeto: [1 s..2 s] + [0..2 s a 2×] + texto, exportado
    let mut p = Project::new("teste");
    p.canvas.width = W;
    p.canvas.height = H;
    p.canvas.background = Background::Color([0, 0, 0, 255]);
    let asset = p.import(&src).unwrap();
    let mut c1 = p.item_for_asset(asset, 0).unwrap();
    if let ItemKind::Media { src_in, src_out, .. } = &mut c1.kind {
        *src_in = SEC;
        *src_out = 2 * SEC;
    }
    let mut c2 = p.item_for_asset(asset, SEC).unwrap();
    if let ItemKind::Media { src_out, .. } = &mut c2.kind {
        *src_out = 2 * SEC;
    }
    c2.speed = 2.0;
    p.place(c1, 0);
    p.place(c2, 0);
    assert_eq!(p.duration(), 2 * SEC);
    let tid = p.id();
    let st = TextStyle { size: 0.1, ..Default::default() };
    let mut txt = Item::new(tid, 0, ItemKind::Text { text: "Olá".into(), style: st, duration: SEC / 2 });
    txt.tf.y = 0.35;
    p.place(txt, 0);

    let out = d.join("saida.mp4");
    let ok = export(
        &p,
        &ExportOptions { path: out.clone(), short_side: 0, fps: None, hevc: false, crf: 4, speed: 0, audio_kbps: 192, audio_only: false, range: None, chapters: false, loudness: None, cap: Default::default() },
        |_| true,
    )
    .unwrap();
    assert!(ok);
    let mut r = Reader::open(&out).unwrap();
    assert!((r.info.duration_us - 2 * SEC).abs() < 100_000, "{}", r.info.duration_us);
    assert!(r.info.has_audio);
    // quadro k da saída mostra: k < 30 → fonte 30 + k; depois → fonte 2·(k − 30)
    for &k in &[0u32, 5, 29, 30, 31, 45, 59] {
        let t = (k as i64 * SEC + SEC / 60) / FPS as i64;
        let (f, _) = r.frame(t, W, H, false).unwrap();
        let want = if k < 30 { 30 + k } else { 2 * (k - 30) };
        assert_eq!(which(&center(&f)), Some(want), "saída quadro {k}: {:?}", center(&f));
    }
    // o texto aparece só no começo (parte de baixo da tela)
    let (f0, _) = r.frame(SEC / 60, W, H, false).unwrap();
    let (f1, _) = r.frame(SEC, W, H, false).unwrap();
    let bright = |f: &filume_core::vedit::Frame| {
        let y0 = (f.h as f32 * 0.75) as u32;
        (y0..f.h.min(y0 + 30)).flat_map(|y| (0..f.w).map(move |x| (y, x))).filter(|(y, x)| {
            let i = ((y * f.w + x) * 4) as usize;
            f.px[i] > 235 && f.px[i + 1] > 235 && f.px[i + 2] > 235
        }).count()
    };
    assert!(bright(&f0) > 10, "texto ausente: {}", bright(&f0));
    assert_eq!(bright(&f1), 0);

    // áudio da saída: o primeiro trecho é o tom a partir de 1 s da fonte
    let mut a = AudioReader::open(&out).unwrap();
    let mut buf = vec![0f32; 1024 * 2];
    a.read_samples(4800, &mut buf);
    let err: f32 = (0..1024).map(|k| (buf[k * 2] - tone(48000 + 4800 + k as i64)).abs()).sum::<f32>() / 1024.0;
    assert!(err < 0.08, "áudio exportado fora de posição: {err}");

    // ---- só áudio
    let m4a = d.join("audio.m4a");
    assert!(export(
        &p,
        &ExportOptions { path: m4a.clone(), short_side: 0, fps: None, hevc: false, crf: 20, speed: 0, audio_kbps: 128, audio_only: true, range: None, chapters: false, loudness: None, cap: Default::default() },
        |_| true
    )
    .unwrap());
    let a = AudioReader::open(&m4a).unwrap();
    assert!((a.duration_us - 2 * SEC).abs() < 100_000, "{}", a.duration_us);

    // ---- cancelar não deixa arquivo
    let cancel = d.join("cancelado.mp4");
    let r = export(
        &p,
        &ExportOptions { path: cancel.clone(), short_side: 0, fps: None, hevc: false, crf: 20, speed: 0, audio_kbps: 128, audio_only: false, range: None, chapters: false, loudness: None, cap: Default::default() },
        |f| f < 0.3,
    )
    .unwrap();
    assert!(!r);
    assert!(!cancel.exists());
    let leftovers: Vec<_> = std::fs::read_dir(&d).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().contains("tmp")).collect();
    assert!(leftovers.is_empty());

    let _ = std::fs::remove_dir_all(&d);
}

/// A estimativa de tamanho fica perto do tamanho real exportado.
#[test]
fn size_estimate_matches_export() {
    use filume_core::vedit::project::{Effect, EffectKind, Shape, ShapeKind};
    use filume_core::vedit::render::estimate;
    if !ready() {
        return;
    }
    // pasta própria: o outro teste apaga a dele ao terminar
    let d = std::env::temp_dir().join(format!("fimotion-estimativa-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let mut p = Project::new("estimativa");
    p.canvas.width = W;
    p.canvas.height = H;
    // 30 s: forma cheia com chuvisco (VHS) e glitch, que mudam a cada quadro
    let mut sh = Shape::new(ShapeKind::Rectangle);
    sh.w = 1.0;
    sh.h = 1.0;
    let id = p.id();
    let mut it = Item::new(id, 0, ItemKind::Shape { shape: sh, duration: 30 * SEC });
    it.effects = vec![Effect { kind: EffectKind::Vhs, amount: 1.0 }, Effect { kind: EffectKind::Glitch, amount: 0.6 }];
    p.place(it, 0);
    let out = d.join("estimativa.mp4");
    let o = ExportOptions { path: out.clone(), short_side: 0, fps: None, hevc: false, crf: 23, speed: 0, audio_kbps: 128, audio_only: false, range: None, chapters: false, loudness: None, cap: Default::default() };
    let t0 = std::time::Instant::now();
    let est = estimate(&p, &o, |_| true).unwrap().unwrap();
    let t_est = t0.elapsed();
    assert!(export(&p, &o, |_| true).unwrap());
    let real = std::fs::metadata(&out).unwrap().len();
    let ratio = est as f64 / real as f64;
    eprintln!("estimativa {est} real {real} razão {ratio:.3} em {t_est:?}");
    assert!((0.75..1.33).contains(&ratio), "estimativa {est} x real {real}");
    // cancelar devolve None
    assert!(estimate(&p, &o, |_| false).unwrap().is_none());
    // só áudio: pela taxa
    let m = ExportOptions { audio_only: true, ..o };
    assert!(estimate(&p, &m, |_| true).is_err() || estimate(&p, &m, |_| true).unwrap().is_some());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn reverse_freeze_and_chapters() {
    if !ready() {
        return;
    }
    // pasta própria: o outro teste confere que não sobram temporários na dele
    let d = std::env::temp_dir().join(format!("fimotion-reverso-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let src = d.join("fonte-rev.mp4");
    make_source(&src);
    // ---- reverso de [0,5 s, 2,5 s)
    let rev = d.join("reverso.mp4");
    assert!(filume_core::vedit::render::reverse_clip(&src, SEC / 2, 5 * SEC / 2, &rev, |_| true).unwrap());
    let mut r = Reader::open(&rev).unwrap();
    assert!((r.info.duration_us - 2 * SEC).abs() < 100_000, "{}", r.info.duration_us);
    for k in [0u32, 1, 30, 59] {
        let t = (k as i64 * SEC + SEC / 60) / FPS as i64;
        let (f, _) = r.frame(t, 160, 160, false).unwrap();
        assert_eq!(which(&center(&f)), Some(74 - k), "quadro {k} do reverso");
    }
    // som invertido: começa com o tom do fim do trecho
    let mut a = AudioReader::open(&rev).unwrap();
    let mut buf = vec![0f32; 4800 * 2];
    a.read_samples(4800, &mut buf);
    let peak = buf.iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!(peak > 0.3, "pico {peak}");
    // ---- congelar quadro: PNG do quadro 45
    let png = d.join("quadro.png");
    filume_core::vedit::render::save_frame(&src, (45 * SEC + SEC / 60) / FPS as i64, &png).unwrap();
    let img = image::open(&png).unwrap().to_rgba8();
    assert_eq!((img.width(), img.height()), (W, H));
    let c = img.get_pixel(W / 2, H / 2).0;
    assert_eq!(which(&c[..3]), Some(45));
    // ---- volume com keyframes: 0 no começo, 100% em 2 s
    {
        use filume_core::vedit::mix::{mix, sample_of, AudioSources};
        use filume_core::vedit::props::Prop;
        let mut p = Project::new("vol");
        let asset = p.import(&src).unwrap();
        let mut it = p.item_for_asset(asset, 0).unwrap();
        it.toggle_key(Prop::Volume, 0);
        it.set_value(Prop::Volume, 0, 0.0);
        it.set_value(Prop::Volume, 2 * SEC, 1.0);
        p.place(it, 0);
        let mut srcs = AudioSources::default();
        let peak = |p: &Project, srcs: &mut AudioSources, t: i64| {
            let mut out = vec![0f32; 960 * 2];
            mix(p, sample_of(t), &mut out, srcs);
            out.iter().fold(0f32, |m, v| m.max(v.abs()))
        };
        let (a, b, c) = (peak(&p, &mut srcs, SEC / 20), peak(&p, &mut srcs, SEC), peak(&p, &mut srcs, 2 * SEC + SEC / 10));
        assert!(a < 0.05, "começo quase mudo: {a}");
        assert!((b - 0.25).abs() < 0.06, "meio: {b}");
        assert!((c - 0.5).abs() < 0.06, "fim: {c}");
    }
    // ---- exportar só o trecho entre as marcas, com capítulos
    let mut p = Project::new("cap");
    p.canvas.width = W;
    p.canvas.height = H;
    let asset = p.import(&src).unwrap();
    let it = p.item_for_asset(asset, 0).unwrap();
    p.place(it, 0);
    let m = p.add_marker(2 * SEC);
    p.marker_mut(m).unwrap().note = "Meio".into();
    p.mark_in = Some(SEC / 2);
    p.mark_out = Some(5 * SEC / 2);
    for ext in ["mp4", "mkv"] {
        let out = d.join(format!("trecho.{ext}"));
        let ok = export(
            &p,
            &ExportOptions {
                path: out.clone(),
                short_side: 0,
                fps: None,
                hevc: false,
                crf: 4,
                speed: 0,
                audio_kbps: 128,
                audio_only: false,
                range: p.marked_range(),
                chapters: true,
                loudness: None,
                cap: Default::default(),
            },
            |_| true,
        )
        .unwrap();
        assert!(ok);
        let mut r = Reader::open(&out).unwrap();
        assert!((r.info.duration_us - 2 * SEC).abs() < 100_000, "{ext}: {}", r.info.duration_us);
        let (f, _) = r.frame(SEC / 60, 160, 160, false).unwrap();
        assert_eq!(which(&center(&f)), Some(15), "{ext}: começa no quadro da marca de entrada");
        // capítulos (confere com o ffprobe do sistema, se houver)
        if let Ok(o) = std::process::Command::new("ffprobe").args(["-v", "error", "-show_chapters", "-of", "csv=p=0"]).arg(&out).output() {
            let s = String::from_utf8_lossy(&o.stdout);
            let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
            assert_eq!(lines.len(), 2, "{ext}: {s} {}", out.display());
            assert!(lines[1].contains("Meio"), "{ext}: {s}");
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// F5: proxy de um vídeo pesado (2560×1440 H.265): gerado em segundo plano,
/// 1280 px de lado maior, H.264, com os mesmos quadros nos mesmos instantes.
#[test]
fn proxy_for_heavy_video() {
    use filume_core::vedit::proxy;
    if !ready() {
        return;
    }
    let d = std::env::temp_dir().join(format!("fimotion-proxy-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::env::set_var("FILUME_CACHE", d.join("cache"));
    let (bw, bh, n) = (2560u32, 1440u32, 30u32);
    let src = d.join("pesado.mp4");
    let mut w = Writer::create(
        &src,
        &WriterOptions { width: bw, height: bh, fps_num: FPS, fps_den: 1, hevc: true, crf: 18, speed: 0, audio_kbps: 0, chapters: Vec::new(), max_kbps: 0, denoise: 0 },
    )
    .unwrap();
    for i in 0..n {
        let c = color(i);
        let px: Vec<u8> = (0..bw * bh).flat_map(|_| [c[0], c[1], c[2], 255]).collect();
        w.video(&px).unwrap();
    }
    w.finish().unwrap();
    let light = d.join("leve.mp4");
    make_source(&light);

    proxy::request(&src, || {});
    proxy::request(&light, || {});
    let t0 = std::time::Instant::now();
    let pp = loop {
        match proxy::state(&src) {
            Some(proxy::State::Ready(p)) => break p,
            Some(proxy::State::Failed(e)) => panic!("proxy falhou: {e}"),
            _ => {}
        }
        assert!(t0.elapsed().as_secs() < 300, "proxy demorou demais");
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    eprintln!("proxy em {:.1} s", t0.elapsed().as_secs_f64());
    while matches!(proxy::state(&light), Some(proxy::State::Queued | proxy::State::Making(_))) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(proxy::state(&light), Some(proxy::State::NotNeeded));
    assert_eq!(proxy::ready(&src), Some(pp.clone()));
    let mut r = Reader::open(&pp).unwrap();
    assert_eq!((r.info.width, r.info.height, r.info.codec), (1280, 720, 1));
    assert!((r.info.duration_us - SEC).abs() < 60_000, "{}", r.info.duration_us);
    for i in [0u32, 7, 15, 29] {
        let t = i as i64 * SEC / FPS as i64 + 500;
        let (f, _) = r.frame(t, 1280, 720, false).unwrap();
        assert_eq!(which(&center(&f)), Some(i), "quadro {i}");
    }
    // a prévia usa o proxy; a exportação (hq) o original — os dois mostram o mesmo quadro
    let mut p = Project::new("proxy");
    let a = p.import(&src).unwrap();
    let asset = p.asset(a).unwrap().clone();
    p.place(Item::new(1, 0, ItemKind::Media { asset: a, video: true, audio: false, src_in: 0, src_out: asset.duration }), 0);
    for hq in [false, true] {
        let mut s = filume_core::vedit::compose::Sources::new(hq);
        let f = filume_core::vedit::compose::compose(&p, 15 * SEC / FPS as i64, 320, 180, &mut s);
        assert_eq!(which(&center(&f)), Some(15), "hq={hq}");
    }
    // pedir de novo numa "nova sessão" acha o arquivo pronto em disco
    assert!(proxy::cache_size() > 0);
    let _ = std::fs::remove_dir_all(&d);
}

/// Áudio de teste (M4A): `f(amostra) -> valor` por `secs` segundos.
fn make_audio(path: &Path, secs: f64, f: impl Fn(i64) -> f32) {
    let mut w = Writer::create(path, &WriterOptions { width: 0, height: 0, fps_num: 30, fps_den: 1, hevc: false, crf: 20, speed: 0, audio_kbps: 256, chapters: Vec::new(), max_kbps: 0, denoise: 0 }).unwrap();
    let n = (secs * 48000.0) as i64;
    let mut s = 0;
    while s < n {
        let k = (n - s).min(4800);
        let pcm: Vec<f32> = (s..s + k).flat_map(|i| {
            let v = f(i);
            [v, v]
        }).collect();
        w.audio(&pcm).unwrap();
        s += k;
    }
    w.finish().unwrap();
}

/// Amplitude de uma frequência (Goertzel) num trecho estéreo (canal esquerdo).
fn goertzel(pcm: &[f32], freq: f64) -> f64 {
    let n = pcm.len() / 2;
    let w = 2.0 * std::f64::consts::PI * freq / 48000.0;
    let (mut s1, mut s2) = (0f64, 0f64);
    for i in 0..n {
        let s0 = pcm[i * 2] as f64 + 2.0 * w.cos() * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    ((s1 * s1 + s2 * s2 - 2.0 * w.cos() * s1 * s2).sqrt() * 2.0 / n as f64).abs()
}

fn rms(pcm: &[f32]) -> f64 {
    (pcm.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / pcm.len().max(1) as f64).sqrt()
}

#[test]
fn audio_crossfade_loudness_duck_denoise_compound() {
    use filume_core::vedit::audio;
    use filume_core::vedit::mix::{mix, sample_of, AudioSources};
    use filume_core::vedit::project::{TransKind, Transition};
    if !ready() {
        return;
    }
    let d = std::env::temp_dir().join(format!("fimotion-audio-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::env::set_var("FILUME_CACHE", d.join("cache"));
    let sine = |f: f64, a: f32| move |i: i64| (a as f64 * (2.0 * std::f64::consts::PI * f * i as f64 / 48000.0).sin()) as f32;
    // fala: 300 Hz em [1; 2,5) e [4; 5) s
    let voice = d.join("voz.m4a");
    make_audio(&voice, 6.0, |i| {
        let t = i as f64 / 48000.0;
        if (1.0..2.5).contains(&t) || (4.0..5.0).contains(&t) { sine(300.0, 0.3)(i) } else { 0.0 }
    });
    let music = d.join("musica.m4a");
    make_audio(&music, 6.0, sine(880.0, 0.05));
    let at = |p: &Project, t: i64, len: i64, src: &mut AudioSources| {
        let mut buf = vec![0f32; (sample_of(len) * 2) as usize];
        mix(p, sample_of(t), &mut buf, src);
        buf
    };

    // sonoridade: medida da análise = medida direta do PCM
    let mut p = Project::new("a");
    let vm = p.import(&music).unwrap();
    let it = p.item_for_asset(vm, 0).unwrap();
    let mid = it.id;
    p.place(it, 0);
    let l = audio::item_lufs(&p, mid, true).unwrap();
    let mut m = audio::Meter::default();
    m.push(&at(&p, 0, 6 * SEC, &mut AudioSources::default()));
    assert!((l - m.lufs().unwrap()).abs() < 0.3, "{l} × {:?}", m.lufs());
    assert!((-28.0..-24.0).contains(&l), "{l}");

    // exportar com volume padronizado chega em -14 LUFS
    let out = d.join("norm.m4a");
    let o = ExportOptions { path: out.clone(), short_side: 0, fps: None, hevc: false, crf: 20, speed: 0, audio_kbps: 192, audio_only: true, range: None, chapters: false, loudness: Some(-14.0), cap: Default::default() };
    assert!(export(&p, &o, |_| true).unwrap());
    let mut r = AudioReader::open(&out).unwrap();
    let mut pcm = vec![0f32; 48000 * 2 * 5];
    let n = r.read_samples(0, &mut pcm);
    let mut m = audio::Meter::default();
    m.push(&pcm[..n * 2]);
    assert!((m.lufs().unwrap() + 14.0).abs() < 0.8, "{:?}", m.lufs());

    // ducking: a música abaixa ~12 dB enquanto há fala
    let vv = p.import(&voice).unwrap();
    let mut vit = p.item_for_asset(vv, 0).unwrap();
    vit.kind = match vit.kind { ItemKind::Media { asset, src_in, src_out, .. } => ItemKind::Media { asset, src_in, src_out, video: false, audio: true }, k => k };
    p.place(vit, 1);
    p.item_mut(mid).unwrap().duck = Some(12.0);
    let mut src = AudioSources::default();
    src.wait = true;
    let quiet = goertzel(&at(&p, 3_000_000, 500_000, &mut src), 880.0);
    let ducked = goertzel(&at(&p, 1_600_000, 500_000, &mut src), 880.0);
    let db = 20.0 * (ducked / quiet).log10();
    assert!((-13.0..-10.5).contains(&db), "ducking {db} dB");
    let duck = audio::Duck::of(&p, true);
    assert_eq!(duck.voice.len(), 2, "{:?}", duck.voice);

    // silêncios: os trechos sem fala nem música (música desligada)
    p.item_mut(mid).unwrap().muted = true;
    let sil = audio::silences(&p, -45.0, 500_000, 100_000, true);
    assert_eq!(sil.len(), 3, "{sil:?}");
    assert!((sil[0].0 - 0).abs() < 50_000 && (sil[0].1 - 900_000).abs() < 80_000, "{sil:?}");
    assert!((sil[1].0 - 2_600_000).abs() < 80_000 && (sil[1].1 - 3_900_000).abs() < 80_000, "{sil:?}");

    // crossfade: com transição, o segundo clipe já soa antes do corte
    let vid = d.join("video.mp4");
    make_source(&vid);
    let mut q = Project::new("x");
    let va = q.import(&vid).unwrap();
    // o crossfade usa a "sobra" dos arquivos: A vai de 0 a 2 s, B de 1 a 3 s
    let mut a = q.item_for_asset(va, 0).unwrap();
    if let ItemKind::Media { src_out, .. } = &mut a.kind {
        *src_out = 2 * SEC;
    }
    let (aid, alen) = (a.id, a.duration());
    q.append(a);
    let mut b = q.item_for_asset(va, 0).unwrap();
    if let ItemKind::Media { src_in, .. } = &mut b.kind {
        *src_in = SEC;
    }
    let bid = b.id;
    q.append(b);
    q.item_mut(aid).unwrap().muted = true;
    let before_cut = |q: &Project| rms(&at(q, alen - 300_000, 100_000, &mut AudioSources::default()));
    assert!(before_cut(&q) < 1e-3);
    q.item_mut(bid).unwrap().transition = Some(Transition { kind: TransKind::Dissolve, duration: SEC });
    let r1 = before_cut(&q);
    assert!(r1 > 0.05 && r1 < 0.3, "{r1}");
    // potência constante: A + B no meio da transição ≈ um clipe só
    q.item_mut(aid).unwrap().muted = false;
    let full = rms(&at(&q, 500_000, 200_000, &mut AudioSources::default()));
    let cross = rms(&at(&q, alen - 100_000, 200_000, &mut AudioSources::default()));
    assert!(cross > full * 0.6 && cross < full * 1.5, "{cross} × {full}");

    // composto: soa igual ao conteúdo
    let mut c = Project::new("c");
    let cm = c.import(&music).unwrap();
    let it = c.item_for_asset(cm, 0).unwrap();
    let iid = it.id;
    c.place(it, 0);
    let direct = at(&c, SEC, SEC / 2, &mut AudioSources::default());
    let comp = c.make_compound(&[iid], "C").unwrap();
    let nested = at(&c, SEC, SEC / 2, &mut AudioSources::default());
    let diff = direct.iter().zip(&nested).map(|(x, y)| (x - y).abs()).fold(0f32, f32::max);
    assert!(diff < 1e-4, "{diff}");
    c.item_mut(comp).unwrap().volume = 0.5;
    let half = at(&c, SEC, SEC / 2, &mut AudioSources::default());
    assert!((rms(&half) / rms(&direct) - 0.5).abs() < 0.01);

    // redução de ruído: o chiado nos trechos sem tom cai bastante
    let noisy = d.join("ruido.m4a");
    let mut seed = 12345u64;
    let noise: Vec<f32> = (0..48000 * 4).map(|_| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((seed >> 33) as f32 / (1u64 << 31) as f32 - 0.5) * 0.1
    }).collect();
    make_audio(&noisy, 4.0, |i| noise[i as usize] + if (1.0..2.0).contains(&(i as f64 / 48000.0)) { sine(300.0, 0.3)(i) } else { 0.0 });
    let mut n = Project::new("n");
    let na = n.import(&noisy).unwrap();
    let it = n.item_for_asset(na, 0).unwrap();
    let nid = it.id;
    n.place(it, 0);
    let mut s1 = AudioSources::default();
    s1.wait = true;
    let raw = rms(&at(&n, 2_500_000, SEC, &mut s1));
    n.item_mut(nid).unwrap().denoise = 1.0;
    let t0 = std::time::Instant::now();
    let clean = rms(&at(&n, 2_500_000, SEC, &mut s1));
    eprintln!("redução de ruído: {:.1} dB em {:.2} s (4 s de áudio)", 20.0 * (clean / raw).log10(), t0.elapsed().as_secs_f64());
    assert!(clean < raw * 0.3, "{clean} × {raw}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Teto de taxa nas qualidades abaixo da Alta: vídeo de câmera granulado
/// encolhe; conteúdo limpo sai idêntico (fica abaixo do teto).
#[test]
fn rate_cap_shrinks_grainy_video_only() {
    use filume_core::vedit::project::{Shape, ShapeKind};
    use filume_core::vedit::render::RateCap;
    if !ready() {
        return;
    }
    let d = std::env::temp_dir().join(format!("fimotion-teto-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let src = d.join("granulado.mp4");
    let ok = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i"])
        .arg("mandelbrot=s=1280x720:r=30,noise=alls=24:allf=t+u")
        .args(["-t", "4", "-c:v", "libx264", "-preset", "veryfast", "-b:v", "16M", "-pix_fmt", "yuv420p"])
        .arg(&src)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        eprintln!("ffmpeg ausente: teste pulado");
        return;
    }
    let size = |p: &Project, name: &str, crf: i32, cap: RateCap| {
        let out = d.join(name);
        let o = ExportOptions { path: out.clone(), short_side: 0, fps: None, hevc: false, crf, speed: 0, audio_kbps: 128, audio_only: false, range: None, chapters: false, loudness: None, cap };
        assert!(export(p, &o, |_| true).unwrap());
        std::fs::metadata(&out).unwrap().len()
    };
    let balanced = RateCap { kbps_1080p30: 8000, denoise: 0 };
    let small = RateCap { kbps_1080p30: 4500, denoise: 200 };
    // vídeo granulado em 720p
    let mut p = Project::new("granulado");
    p.canvas.width = 1280;
    p.canvas.height = 720;
    let a = p.import(&src).unwrap();
    let it = p.item_for_asset(a, 0).unwrap();
    p.place(it, 0);
    let (free, capped) = (size(&p, "livre.mp4", 22, RateCap::NONE), size(&p, "teto.mp4", 22, balanced));
    let (free_s, capped_s) = (size(&p, "livre_s.mp4", 27, RateCap::NONE), size(&p, "teto_s.mp4", 27, small));
    eprintln!("granulado: equilibrada {free} -> {capped}; menor {free_s} -> {capped_s}");
    assert!((capped as f64) < free as f64 * 0.85, "equilibrada {free} -> {capped}");
    // aqui o Arquivo menor já fica abaixo do teto: só o granulado mais leve age
    assert!(capped_s <= free_s, "menor {free_s} -> {capped_s}");
    // conteúdo limpo: forma parada, nada muda
    let mut q = Project::new("limpo");
    q.canvas.width = 1280;
    q.canvas.height = 720;
    let mut sh = Shape::new(ShapeKind::Rectangle);
    sh.w = 0.5;
    sh.h = 0.5;
    let id = q.id();
    q.place(Item::new(id, 0, ItemKind::Shape { shape: sh, duration: 2 * SEC }), 0);
    let (a, b) = (size(&q, "limpo_livre.mp4", 22, RateCap::NONE), size(&q, "limpo_teto.mp4", 22, balanced));
    assert!((a as f64 - b as f64).abs() < a as f64 * 0.03, "limpo {a} x {b}");
    // a Alta não tem teto
    assert_eq!(RateCap::NONE.kbps(1920, 1080, 30.0, false), 0);
    assert_eq!(balanced.kbps(1920, 1080, 30.0, false), 8000);
    let _ = std::fs::remove_dir_all(&d);
}
