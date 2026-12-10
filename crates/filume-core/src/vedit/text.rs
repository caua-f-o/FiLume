//! Texto do editor: fontes do sistema (com a Inter embutida como reserva) e
//! rasterização em RGBA.

use super::media::Frame;
use super::project::{TextAlign, TextStyle};
use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

static INTER_REGULAR: &[u8] = include_bytes!("../../../../assets/fonts/Inter-Regular.otf");
static INTER_SEMIBOLD: &[u8] = include_bytes!("../../../../assets/fonts/Inter-SemiBold.otf");

/// (nome, arquivo normal, arquivo negrito) — procurados na pasta de fontes do Windows.
const SYSTEM: [(&str, &str, &str); 11] = [
    ("Segoe UI", "segoeui.ttf", "segoeuib.ttf"),
    ("Arial", "arial.ttf", "arialbd.ttf"),
    ("Calibri", "calibri.ttf", "calibrib.ttf"),
    ("Verdana", "verdana.ttf", "verdanab.ttf"),
    ("Trebuchet MS", "trebuc.ttf", "trebucbd.ttf"),
    ("Georgia", "georgia.ttf", "georgiab.ttf"),
    ("Times New Roman", "times.ttf", "timesbd.ttf"),
    ("Impact", "impact.ttf", "impact.ttf"),
    ("Comic Sans MS", "comic.ttf", "comicbd.ttf"),
    ("Consolas", "consola.ttf", "consolab.ttf"),
    ("DejaVu Sans", "DejaVuSans.ttf", "DejaVuSans-Bold.ttf"),
];

fn font_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(w) = std::env::var("WINDIR") {
        v.push(PathBuf::from(w).join("Fonts"));
    }
    if let Ok(l) = std::env::var("LOCALAPPDATA") {
        v.push(PathBuf::from(l).join("Microsoft").join("Windows").join("Fonts"));
    }
    v.push(PathBuf::from("/usr/share/fonts/truetype/dejavu"));
    v
}

fn find(file: &str) -> Option<PathBuf> {
    font_dirs().into_iter().map(|d| d.join(file)).find(|p| p.exists())
}

/// Fontes disponíveis (a Inter sempre).
pub fn fonts() -> Vec<String> {
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut v = vec!["Inter".to_string()];
        for (n, f, _) in SYSTEM {
            if find(f).is_some() {
                v.push(n.to_string());
            }
        }
        v
    })
    .clone()
}

/// Fonte e se o negrito precisa ser simulado.
fn load(name: &str, bold: bool) -> (FontArc, bool) {
    static CACHE: OnceLock<Mutex<HashMap<(String, bool), (FontArc, bool)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let key = (name.to_string(), bold);
    if let Some(f) = cache.lock().unwrap().get(&key) {
        return f.clone();
    }
    let mut out = None;
    if let Some((_, reg, bd)) = SYSTEM.iter().find(|(n, _, _)| *n == name) {
        let file = if bold { find(bd).or_else(|| find(reg)) } else { find(reg) };
        let faux = bold && find(bd).is_none();
        if let Some(data) = file.and_then(|p| std::fs::read(p).ok()) {
            if let Ok(f) = FontArc::try_from_vec(data) {
                out = Some((f, faux));
            }
        }
    }
    let out = out.unwrap_or_else(|| {
        let data = if bold { INTER_SEMIBOLD } else { INTER_REGULAR };
        (FontArc::try_from_slice(data).expect("fonte embutida"), false)
    });
    cache.lock().unwrap().insert(key, out.clone());
    out
}

/// Desenha o texto com a letra de `px` pixels de altura.
pub fn render(text: &str, style: &TextStyle, px: f32) -> Frame {
    let px = px.clamp(4.0, 1200.0);
    let (font, faux) = load(&style.font, style.bold);
    let sf = font.as_scaled(PxScale::from(px));
    let lines: Vec<&str> = if text.is_empty() { vec![" "] } else { text.split('\n').collect() };
    let lh = (sf.ascent() - sf.descent() + sf.line_gap()).ceil();
    let widths: Vec<f32> = lines
        .iter()
        .map(|l| {
            let mut w = 0.0;
            let mut prev = None;
            for ch in l.chars() {
                let g = sf.glyph_id(ch);
                if let Some(p) = prev {
                    w += sf.kern(p, g);
                }
                w += sf.h_advance(g);
                prev = Some(g);
            }
            w
        })
        .collect();
    let max_w = widths.iter().cloned().fold(0.0f32, f32::max).max(px * 0.3);
    let pad = if style.background.is_some() { (px * 0.35).ceil() } else { (px * 0.08).ceil() + 1.0 };
    let extra = if faux { (px * 0.04).ceil() } else { 0.0 };
    let w = (max_w + extra + 2.0 * pad).ceil() as u32;
    let h = (lh * lines.len() as f32 + 2.0 * pad).ceil() as u32;
    let mut cov = vec![0f32; w as usize * h as usize];
    for (li, line) in lines.iter().enumerate() {
        let lw = widths[li];
        let x0 = pad
            + match style.align {
                TextAlign::Left => 0.0,
                TextAlign::Center => (max_w - lw) / 2.0,
                TextAlign::Right => max_w - lw,
            };
        let base = pad + li as f32 * lh + sf.ascent();
        let mut x = x0;
        let mut prev = None;
        for ch in line.chars() {
            let gid = sf.glyph_id(ch);
            if let Some(p) = prev {
                x += sf.kern(p, gid);
            }
            let offsets: &[f32] = if faux { &[0.0, px * 0.02, px * 0.04] } else { &[0.0] };
            for &ox in offsets {
                let g = gid.with_scale_and_position(PxScale::from(px), ab_glyph::point(x + ox, base));
                if let Some(o) = font.outline_glyph(g) {
                    let b = o.px_bounds();
                    o.draw(|gx, gy, c| {
                        let xx = b.min.x as i32 + gx as i32;
                        let yy = b.min.y as i32 + gy as i32;
                        if xx >= 0 && yy >= 0 && (xx as u32) < w && (yy as u32) < h {
                            let i = yy as usize * w as usize + xx as usize;
                            cov[i] = (cov[i] + c).min(1.0);
                        }
                    });
                }
            }
            x += sf.h_advance(gid);
            prev = Some(gid);
        }
    }
    let mut f = Frame::new(w, h);
    let [r, g, b, a] = style.color;
    let bg = style.background;
    for (i, c) in cov.iter().enumerate() {
        let ta = c * a as f32 / 255.0;
        let o = &mut f.px[i * 4..i * 4 + 4];
        match bg {
            Some([br, bgc, bb, ba]) => {
                // texto sobre a caixa
                let baf = ba as f32 / 255.0;
                let oa = ta + baf * (1.0 - ta);
                if oa > 0.0 {
                    let mix = |t: u8, k: u8| ((t as f32 * ta + k as f32 * baf * (1.0 - ta)) / oa).round() as u8;
                    o.copy_from_slice(&[mix(r, br), mix(g, bgc), mix(b, bb), (oa * 255.0).round() as u8]);
                }
            }
            None => o.copy_from_slice(&[r, g, b, (ta * 255.0).round() as u8]),
        }
    }
    f
}

/// Chave de cache de um texto desenhado.
pub fn key(text: &str, style: &TextStyle, px: f32) -> String {
    format!("{}\u{1}{:?}\u{1}{}", text, style, (px * 4.0).round() as i64)
}

pub type Shared = Arc<Frame>;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn renders_text_with_alpha() {
        let st = TextStyle::default();
        let f = render("Olá\nmundo", &st, 40.0);
        assert!(f.w > 40 && f.h > 80);
        let opaque = f.px.chunks(4).filter(|p| p[3] > 200).count();
        assert!(opaque > 100, "{opaque}");
        let st2 = TextStyle { background: Some([0, 0, 0, 255]), ..TextStyle::default() };
        let g = render("A", &st2, 40.0);
        assert!(g.px.chunks(4).all(|p| p[3] == 255));
    }
}
