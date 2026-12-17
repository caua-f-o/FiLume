//! FiConverter de ponta a ponta, pelo trabalhador isolado (o exemplo
//! convert_cli faz o papel do app). Precisa do ffmpeg na linha de comando,
//! do motor (FILUME_FFMPEG) e de `cargo build --example convert_cli`;
//! sem eles o teste é pulado.
use filume_core::convert::{self, media, Family, Options, Runner};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn setup(tag: &str) -> Option<(Runner, PathBuf)> {
    if media::engine().is_err() {
        eprintln!("motor de vídeo ausente: teste pulado");
        return None;
    }
    let exe = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/examples/convert_cli");
    if !exe.exists() {
        eprintln!("rode `cargo build --example convert_cli`: teste pulado");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("filume-conv-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Some((Runner { exe }, dir))
}

fn ffmpeg(args: &[&str]) -> bool {
    Command::new("ffmpeg").args(["-hide_banner", "-loglevel", "error", "-y"]).args(args).status().map(|s| s.success()).unwrap_or(false)
}

#[test]
fn every_audio_target_and_cancel() {
    let Some((runner, dir)) = setup("a") else { return };
    let src = dir.join("fonte.mp4");
    let ok = ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30", "-f", "lavfi", "-i", "sine=f=440:r=48000", "-t", "4",
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", src.to_str().unwrap(),
    ]);
    if !ok {
        eprintln!("ffmpeg ausente: teste pulado");
        return;
    }
    let p = convert::probe(&runner, &src).unwrap();
    assert!(p.has_video && p.has_audio && p.width == 640);
    let never = AtomicBool::new(false);
    let out = dir.join("saida");
    for t in ["mp3", "m4a", "ogg", "opus", "flac", "alac", "wav", "aiff", "wma", "mkv", "mov", "avi", "gif"] {
        let mut last = 0.0;
        let d = convert::convert(&runner, &[src.clone()], Family::Video, t, &Options::default(), &out, "fonte", &never, &mut |f| last = f)
            .unwrap_or_else(|e| panic!("{t}: {e}"))
            .unwrap();
        assert_eq!(d.files.len(), 1, "{t}");
        assert!(d.check.starts_with("Conferido"), "{t}: {}", d.check);
        assert!(last > 0.9, "{t}: progresso parou em {last}");
        if t != "gif" {
            let q = convert::probe(&runner, &d.files[0]).unwrap();
            assert!((q.duration_us - 4_000_000).abs() < 300_000, "{t}: duração {}", q.duration_us);
        }
    }
    // nada sobrescrito: segunda conversão ganha "(2)"
    let d = convert::convert(&runner, &[src.clone()], Family::Video, "mp3", &Options::default(), &out, "fonte", &never, &mut |_| {}).unwrap().unwrap();
    assert!(d.files[0].ends_with("fonte (2).mp3"));

    // cancelar: um vídeo maior recodificado, cancelado no meio
    let big = dir.join("grande.mp4");
    assert!(ffmpeg(&[
        "-f", "lavfi", "-i", "mandelbrot=s=1280x720:r=30", "-t", "20", "-c:v", "libx264", "-preset", "ultrafast", big.to_str().unwrap()
    ]));
    let cancel = AtomicBool::new(false);
    let t0 = Instant::now();
    let opts = Options { max_side: 480, ..Default::default() };
    let r = convert::convert(&runner, &[big], Family::Video, "mp4", &opts, &out, "grande", &cancel, &mut |f| {
        if f > 0.05 {
            cancel.store(true, Ordering::SeqCst)
        }
    })
    .unwrap();
    assert!(r.is_none(), "deveria ter cancelado");
    assert!(t0.elapsed() < Duration::from_secs(30));
    assert!(!out.join("grande.mp4").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn refuses_and_reports_damage() {
    let Some((runner, dir)) = setup("b") else { return };
    let exe = dir.join("foto.png");
    std::fs::write(&exe, b"MZ\x90\x00\x03\x00\x00\x00\x04\x00").unwrap();
    assert!(convert::inspect(&exe).is_err());
    let junk = dir.join("musica.mp3");
    std::fs::write(&junk, vec![0x5au8; 20_000]).unwrap();
    let never = AtomicBool::new(false);
    let e = convert::convert(&runner, &[junk], Family::Audio, "wav", &Options::default(), &dir.join("o"), "musica", &never, &mut |_| {}).unwrap_err();
    assert!(e.contains("danificado") || e.contains("abrir"), "{e}");
    assert!(!dir.join("o").join("musica.wav").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
