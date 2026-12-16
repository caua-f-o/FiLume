//! Comprimir vídeo: um vídeo com granulado de câmera (como os de celular)
//! precisa encolher em todos os níveis — só o CRF chegava a deixá-lo maior.
//! Precisa do ffmpeg na linha de comando (para criar o vídeo) e do motor
//! (FILUME_FFMPEG); sem eles o teste é pulado.
use filume_core::vcompress::{self, Codec, Outcome, Settings, Target};
use std::path::PathBuf;
use std::process::Command;

fn noisy_clip() -> Option<PathBuf> {
    if vcompress::engine().is_err() {
        eprintln!("motor de vídeo ausente: teste pulado");
        return None;
    }
    let p = std::env::temp_dir().join(format!("filume-vc-noisy-{}.mp4", std::process::id()));
    let ok = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i"])
        .arg("mandelbrot=s=1280x720:r=30,noise=alls=10:allf=t+u")
        .args(["-f", "lavfi", "-i", "sine=f=440:r=48000", "-t", "6"])
        .args(["-c:v", "libx264", "-preset", "veryfast", "-b:v", "12M", "-pix_fmt", "yuv420p"])
        .args(["-c:a", "aac", "-b:a", "256k"])
        .arg(&p)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        eprintln!("ffmpeg ausente: teste pulado");
        return None;
    }
    Some(p)
}

fn compress(src: &PathBuf, level: usize, codec: Codec) -> (u64, u64) {
    let out = src.with_file_name(format!("filume-vc-out-{level}-{codec:?}-{}.mp4", std::process::id()));
    let s = Settings { codec, target: Target::Quality(vcompress::crf_for(level, codec)), level: Some(level), speed: 0, ..Default::default() };
    match vcompress::run(src, &out, &s, true, |_, _| true).unwrap() {
        Outcome::Done(d) => {
            let _ = std::fs::remove_file(&out);
            (d.bytes as u64, d.in_bytes as u64)
        }
        Outcome::Cancelled => panic!("cancelado"),
    }
}

#[test]
fn noisy_phone_video_shrinks_at_every_level() {
    let Some(src) = noisy_clip() else { return };
    let mut prev = u64::MAX;
    for level in 0..vcompress::QUALITIES.len() {
        let (b, inb) = compress(&src, level, Codec::H264);
        let ratio = b as f64 / inb as f64;
        eprintln!("nível {level}: {inb} -> {b} ({:.0}%)", ratio * 100.0);
        let max = [0.9, 0.65, 0.45, 0.3][level];
        assert!(ratio < max, "nível {level}: {:.2} do original (máx. {max})", ratio);
        assert!(b < prev, "cada nível menor que o anterior");
        prev = b;
    }
    let (b, inb) = compress(&src, 1, Codec::H265);
    assert!((b as f64) < inb as f64 * 0.5, "H.265 equilibrada: {b} de {inb}");
    let _ = std::fs::remove_file(&src);
}
