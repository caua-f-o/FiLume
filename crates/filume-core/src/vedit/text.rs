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

/// Pasta das fontes acrescentadas pelo usuário (dados do FiLume).
pub fn user_font_dir() -> PathBuf {
    crate::data_dir().join("Fontes")
}

/// Fontes do usuário: (nome, arquivo).
pub fn user_fonts() -> Vec<(String, PathBuf)> {
    let mut v: Vec<(String, PathBuf)> = std::fs::read_dir(user_font_dir())
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                    ext == "ttf" || ext == "otf"
                })
                .filter_map(|p| Some((p.file_stem()?.to_string_lossy().into_owned(), p)))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Copia um arquivo .ttf/.otf para a pasta de fontes. Devolve o nome.
pub fn add_user_font(path: &std::path::Path) -> crate::Result<String> {
    let data = std::fs::read(path).map_err(|e| format!("não foi possível ler a fonte: {e}"))?;
    FontArc::try_from_vec(data).map_err(|_| "o arquivo não é uma fonte TTF/OTF válida".to_string())?;
    let dir = user_font_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = path.file_name().ok_or("nome inválido")?;
    std::fs::copy(path, dir.join(name)).map_err(|e| e.to_string())?;
    Ok(path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
}

/// Fontes disponíveis (a Inter sempre; depois as do usuário e as do sistema).
pub fn fonts() -> Vec<String> {
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    let sys = LIST.get_or_init(|| {
        let mut v = vec!["Inter".to_string()];
        for (n, f, _) in SYSTEM {
            if find(f).is_some() {
                v.push(n.to_string());
            }
        }
        v
    });
    let mut v = sys.clone();
    for (n, _) in user_fonts() {
        if !v.contains(&n) {
            v.insert(1, n);
        }
    }
    v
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
    if let Some((_, path)) = user_fonts().into_iter().find(|(n, _)| n == name) {
        if let Some(f) = std::fs::read(path).ok().and_then(|d| FontArc::try_from_vec(d).ok()) {
            out = Some((f, bold));
        }
    }
    if let (None, Some((_, reg, bd))) = (&out, SYSTEM.iter().find(|(n, _, _)| *n == name)) {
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
    render_partial(text, style, px, usize::MAX)
}

/// Como `render`, mas só as primeiras `visible` letras aparecem (máquina de
/// escrever); o tamanho da imagem é o do texto inteiro.
pub fn render_partial(text: &str, style: &TextStyle, px: f32, visible: usize) -> Frame {
    render_marked(text, style, px, visible, None)
}

/// Como `render_partial`, com as letras `[a, b)` (contadas como em
/// [`letters`]) na cor `style.highlight` (palavra falada da legenda).
pub fn render_marked(text: &str, style: &TextStyle, px: f32, visible: usize, mark: Option<(usize, usize)>) -> Frame {
    let mark = match (mark, style.highlight) {
        (Some(m), Some(_)) if m.0 < m.1 => Some(m),
        _ => None,
    };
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
    let ow = if style.outline.is_some() { (style.outline_width.clamp(0.0, 0.3) * px).round().max(1.0) } else { 0.0 };
    let sh_off = if style.shadow.is_some() { (px * 0.05).round().max(1.0) } else { 0.0 };
    let sh_blur = if style.shadow.is_some() { (px * 0.04).round().max(1.0) } else { 0.0 };
    let pad = if style.background.is_some() { (px * 0.35).ceil() } else { (px * 0.08).ceil() + 1.0 } + ow + if style.shadow.is_some() { sh_off + 2.0 * sh_blur } else { 0.0 };
    let extra = if faux { (px * 0.04).ceil() } else { 0.0 };
    let w = (max_w + extra + 2.0 * pad).ceil() as u32;
    let h = (lh * lines.len() as f32 + 2.0 * pad).ceil() as u32;
    let mut cov = vec![0f32; w as usize * h as usize];
    let mut cov_hl = if mark.is_some() { vec![0f32; w as usize * h as usize] } else { Vec::new() };
    let mut shown = 0usize;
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
            shown += 1;
            if shown > visible {
                break;
            }
            let marked = mark.is_some_and(|(a, b)| shown > a && shown <= b);
            let target: &mut Vec<f32> = if marked { &mut cov_hl } else { &mut cov };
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
                            target[i] = (target[i] + c).min(1.0);
                        }
                    });
                }
            }
            x += sf.h_advance(gid);
            prev = Some(gid);
        }
    }
    let (wu, hu) = (w as usize, h as usize);
    // camadas de baixo para cima: caixa, sombra, contorno, letra
    let mut layers: Vec<([u8; 4], Vec<f32>)> = Vec::new();
    if let Some(c) = style.background {
        layers.push((c, vec![1.0; wu * hu]));
    }
    // contorno e sombra valem para todas as letras (marcadas ou não)
    let all: Vec<f32> = if cov_hl.is_empty() { cov.clone() } else { cov.iter().zip(&cov_hl).map(|(a, b)| (a + b).min(1.0)).collect() };
    let outer = if ow > 0.0 { dilate(&all, wu, hu, ow) } else { all };
    if let Some(c) = style.shadow {
        let mut s = vec![0f32; wu * hu];
        let o = sh_off as usize;
        for y in o..hu {
            for x in o..wu {
                s[y * wu + x] = outer[(y - o) * wu + x - o];
            }
        }
        box_blur(&mut s, wu, hu, sh_blur as usize);
        layers.push((c, s));
    }
    if let Some(c) = style.outline {
        layers.push((c, outer));
    }
    layers.push((style.color, cov));
    if let (Some(c), false) = (style.highlight, cov_hl.is_empty()) {
        layers.push((c, cov_hl));
    }
    let mut f = Frame::new(w, h);
    for i in 0..wu * hu {
        let (mut r, mut g, mut b, mut a) = (0f32, 0f32, 0f32, 0f32);
        for (c, l) in &layers {
            let la = l[i] * c[3] as f32 / 255.0;
            if la <= 0.0 {
                continue;
            }
            // "por cima" com alfa pré-multiplicado
            r = c[0] as f32 * la + r * (1.0 - la);
            g = c[1] as f32 * la + g * (1.0 - la);
            b = c[2] as f32 * la + b * (1.0 - la);
            a = la + a * (1.0 - la);
        }
        if a > 0.0 {
            f.px[i * 4..i * 4 + 4].copy_from_slice(&[
                (r / a).round().min(255.0) as u8,
                (g / a).round().min(255.0) as u8,
                (b / a).round().min(255.0) as u8,
                (a * 255.0).round() as u8,
            ]);
        }
    }
    f
}

/// Engrossa a cobertura por `r` pixels (disco).
fn dilate(cov: &[f32], w: usize, h: usize, r: f32) -> Vec<f32> {
    let ri = r.ceil() as i64;
    let mut offs = Vec::new();
    for dy in -ri..=ri {
        for dx in -ri..=ri {
            let d = ((dx * dx + dy * dy) as f32).sqrt();
            // borda suave do disco
            let k = (r + 0.5 - d).clamp(0.0, 1.0);
            if k > 0.0 {
                offs.push((dx, dy, k));
            }
        }
    }
    // primeiro na horizontal só onde há tinta perto (pula as linhas vazias)
    let mut out = vec![0f32; w * h];
    let rows_with_ink: Vec<bool> = (0..h).map(|y| cov[y * w..(y + 1) * w].iter().any(|&c| c > 0.0)).collect();
    for y in 0..h as i64 {
        let near = (-ri..=ri).any(|dy| {
            let yy = y + dy;
            yy >= 0 && yy < h as i64 && rows_with_ink[yy as usize]
        });
        if !near {
            continue;
        }
        for x in 0..w as i64 {
            let mut m = 0f32;
            for &(dx, dy, k) in &offs {
                let (xx, yy) = (x + dx, y + dy);
                if xx >= 0 && yy >= 0 && xx < w as i64 && yy < h as i64 {
                    let c = cov[yy as usize * w + xx as usize] * k;
                    if c > m {
                        m = c;
                        if m >= 1.0 {
                            break;
                        }
                    }
                }
            }
            out[y as usize * w + x as usize] = m;
        }
    }
    out
}

/// Desfoque de caixa (2 passadas) num mapa de cobertura.
fn box_blur(v: &mut [f32], w: usize, h: usize, r: usize) {
    if r == 0 || w == 0 || h == 0 {
        return;
    }
    let n = (2 * r + 1) as f32;
    let mut tmp = vec![0f32; w * h];
    for _ in 0..2 {
        for y in 0..h {
            let row = &v[y * w..(y + 1) * w];
            let get = |x: i64| row[x.clamp(0, w as i64 - 1) as usize];
            let mut acc: f32 = (-(r as i64)..=r as i64).map(get).sum();
            for x in 0..w {
                tmp[y * w + x] = acc / n;
                acc += get(x as i64 + r as i64 + 1) - get(x as i64 - r as i64);
            }
        }
        for x in 0..w {
            let get = |y: i64| tmp[y.clamp(0, h as i64 - 1) as usize * w + x];
            let mut acc: f32 = (-(r as i64)..=r as i64).map(get).sum();
            for y in 0..h {
                v[y * w + x] = acc / n;
                acc += get(y as i64 + r as i64 + 1) - get(y as i64 - r as i64);
            }
        }
    }
}

/// Chave de cache de um texto desenhado.
pub fn key(text: &str, style: &TextStyle, px: f32) -> String {
    format!("{}\u{1}{:?}\u{1}{}", text, style, (px * 4.0).round() as i64)
}

/// Quantas letras (sem contar quebras de linha) o texto tem.
pub fn letters(text: &str) -> usize {
    text.chars().filter(|c| *c != '\n').count()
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
        // contorno preto: aparecem pixels escuros opacos em volta da letra branca
        let st3 = TextStyle { outline: Some([0, 0, 0, 255]), shadow: Some([0, 0, 0, 160]), ..TextStyle::default() };
        let o = render("A", &st3, 40.0);
        assert!(o.w > f.w / 4);
        let dark = o.px.chunks(4).filter(|p| p[3] > 200 && p[0] < 40).count();
        let light = o.px.chunks(4).filter(|p| p[3] > 200 && p[0] > 220).count();
        assert!(dark > 50 && light > 50, "{dark} {light}");
        // máquina de escrever: mesmo tamanho, menos tinta
        let full = render("Olá", &st, 40.0);
        let half = render_partial("Olá", &st, 40.0, 1);
        assert_eq!((full.w, full.h), (half.w, half.h));
        let ink = |f: &Frame| f.px.chunks(4).filter(|p| p[3] > 100).count();
        assert!(ink(&half) * 2 < ink(&full));
        assert_eq!(render_partial("Olá", &st, 40.0, 0).px.chunks(4).filter(|p| p[3] > 0).count(), 0);
    }
}
