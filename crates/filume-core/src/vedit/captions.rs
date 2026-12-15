//! Legendas no editor: trilha de legendas (itens de texto com as palavras e
//! seus tempos), estilos prontos, palavra falada marcada e SRT/VTT/ASS.

use super::project::{CapWord, Item, ItemKind, Project, TextAlign, TextStyle, Track, MIN_LEN};
use crate::Result;
use std::fmt::Write as _;
use std::path::Path;

// ------------------------------------------------------------------ palavra marcada

/// Letras [a, b) (contadas como `text::letters`: sem as quebras de linha) da
/// palavra falada em `tl` (tempo relativo ao item). `None` fora das palavras.
pub fn marked_letters(text: &str, words: &[CapWord], tl: i64) -> Option<(usize, usize)> {
    let wi = words.iter().position(|w| tl >= w.t0 && tl < w.t1.max(w.t0 + 1)).or_else(|| {
        // entre duas palavras: continua marcando a anterior (sem piscar)
        let k = words.iter().rposition(|w| w.t0 <= tl)?;
        (words.get(k + 1).is_some_and(|n| tl < n.t0)).then_some(k)
    })?;
    let letters: Vec<char> = text.chars().filter(|c| *c != '\n').collect();
    let lower: Vec<char> = letters.iter().flat_map(|c| c.to_lowercase()).collect();
    if lower.len() != letters.len() {
        return None;
    }
    let mut pos = 0usize;
    for (i, w) in words.iter().enumerate() {
        let wl: Vec<char> = w.text.chars().flat_map(|c| c.to_lowercase()).collect();
        if wl.is_empty() {
            continue;
        }
        let found = (pos..=lower.len().saturating_sub(wl.len())).find(|&s| lower[s..s + wl.len()] == wl[..]);
        let Some(s) = found else { continue };
        if i == wi {
            return Some((s, s + wl.len()));
        }
        pos = s + wl.len();
    }
    None
}

/// Caracteres por linha para o estilo (pelo tamanho da letra).
pub fn line_chars(style: &TextStyle) -> usize {
    // letra de 8% da altura ≈ 42 caracteres numa tela 16:9
    ((42.0 * 0.08 / style.size.max(0.02)) as usize).clamp(10, 60)
}

/// Texto de uma legenda a partir das palavras (uma ou duas linhas).
pub fn layout(words: &[CapWord], max_line: usize) -> String {
    let ws: Vec<crate::speech::Word> =
        words.iter().map(|w| crate::speech::Word { text: w.text.clone(), start: 0.0, end: 0.0, prob: 1.0, space_before: true }).collect();
    let refs: Vec<&crate::speech::Word> = ws.iter().collect();
    let st = crate::speech::subtitles::Style { max_line, ..Default::default() };
    crate::speech::subtitles::wrap(&refs, &st).join("\n")
}

// ------------------------------------------------------------------ estilos prontos

#[derive(Clone, Debug)]
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub style: TextStyle,
    /// Posição vertical (fração da altura a partir do centro).
    pub y: f32,
}

fn base(size: f32) -> TextStyle {
    TextStyle { font: "Inter".into(), size, color: [255, 255, 255, 255], bold: true, background: None, align: TextAlign::Center, outline: None, outline_width: 0.08, shadow: None, highlight: None }
}

/// Estilos prontos. Os de "destaque" marcam a palavra falada.
pub fn presets() -> Vec<Preset> {
    vec![
        Preset { id: "classica", name: "Clássica", style: TextStyle { outline: Some([0, 0, 0, 255]), outline_width: 0.1, ..base(0.055) }, y: 0.38 },
        Preset { id: "caixa", name: "Caixa", style: TextStyle { background: Some([0, 0, 0, 170]), bold: false, ..base(0.05) }, y: 0.38 },
        Preset { id: "amarela", name: "Amarela", style: TextStyle { color: [255, 221, 0, 255], outline: Some([0, 0, 0, 255]), outline_width: 0.1, ..base(0.055) }, y: 0.38 },
        Preset { id: "destaque", name: "Destaque", style: TextStyle { outline: Some([0, 0, 0, 255]), outline_width: 0.14, highlight: Some([255, 221, 0, 255]), ..base(0.075) }, y: 0.2 },
        Preset { id: "verde", name: "Destaque verde", style: TextStyle { outline: Some([0, 0, 0, 255]), outline_width: 0.14, highlight: Some([60, 230, 90, 255]), ..base(0.075) }, y: 0.2 },
        Preset { id: "neon", name: "Neon", style: TextStyle { color: [120, 240, 255, 255], shadow: Some([0, 120, 255, 220]), highlight: Some([255, 80, 220, 255]), ..base(0.065) }, y: 0.25 },
        Preset { id: "suave", name: "Suave", style: TextStyle { bold: false, shadow: Some([0, 0, 0, 200]), ..base(0.05) }, y: 0.4 },
    ]
}

pub fn preset(id: &str) -> Option<Preset> {
    presets().into_iter().find(|p| p.id == id)
}

/// Ajuste do estilo à tela: em vídeo em pé a letra é maior e a linha mais curta.
pub fn fit_to_canvas(p: &Project, mut st: TextStyle) -> TextStyle {
    if p.canvas.height > p.canvas.width {
        // a altura em pé é maior: mesma largura de letra em proporção à largura
        st.size *= 0.62;
    }
    st
}

// ------------------------------------------------------------------ trilha

/// Põe as legendas numa trilha de legendas nova, no topo. Devolve o índice.
pub fn add_track(p: &mut Project, items: Vec<Item>) -> usize {
    let id = p.id();
    p.tracks.insert(0, Track { id, captions: true, ..Default::default() });
    let mut items = items;
    items.sort_by_key(|i| i.start);
    // sem sobreposição (a trilha não aceita)
    let mut end = i64::MIN;
    for it in &mut items {
        if it.start < end {
            let d = end - it.start;
            if it.duration() - d < MIN_LEN {
                continue;
            }
            it.resize_start(d);
        }
        end = it.end();
    }
    items.retain(|i| i.duration() >= MIN_LEN);
    p.tracks[0].items = items;
    p.settle();
    p.tracks.iter().position(|t| t.id == id).unwrap_or(0)
}

/// Itens das trilhas de legendas, em ordem de tempo.
pub fn caption_items(p: &Project) -> Vec<&Item> {
    let mut v: Vec<&Item> = p.tracks.iter().filter(|t| t.captions && !t.hidden).flat_map(|t| t.items.iter()).filter(|i| matches!(i.kind, ItemKind::Text { .. })).collect();
    v.sort_by_key(|i| i.start);
    v
}

/// Aplica o estilo (e a posição) a todas as legendas.
pub fn restyle_all(p: &mut Project, style: &TextStyle, y: Option<f32>) {
    for tr in p.tracks.iter_mut().filter(|t| t.captions && !t.locked) {
        for it in &mut tr.items {
            if let ItemKind::Text { style: s, .. } = &mut it.kind {
                *s = style.clone();
                if let Some(y) = y {
                    it.tf.y = y;
                }
            }
        }
    }
}

// ------------------------------------------------------------------ leitura

#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: i64,
    pub end: i64,
    pub text: String,
}

fn parse_time(s: &str) -> Option<i64> {
    // 00:01:02,345 | 00:01:02.345 | 01:02.345 | 0:01:02.34 (ASS)
    let s = s.trim().replace(',', ".");
    let (hms, frac) = match s.split_once('.') {
        Some((a, b)) => (a.to_string(), b.to_string()),
        None => (s.clone(), String::new()),
    };
    let parts: Vec<&str> = hms.split(':').collect();
    let nums: Option<Vec<i64>> = parts.iter().map(|x| x.trim().parse::<i64>().ok()).collect();
    let nums = nums?;
    let secs = match nums.len() {
        3 => nums[0] * 3600 + nums[1] * 60 + nums[2],
        2 => nums[0] * 60 + nums[1],
        1 => nums[0],
        _ => return None,
    };
    let frac = frac.trim();
    let us = if frac.is_empty() {
        0
    } else {
        let digits: String = frac.chars().take_while(|c| c.is_ascii_digit()).take(6).collect();
        let n: i64 = digits.parse().ok()?;
        n * 10i64.pow(6 - digits.len() as u32)
    };
    Some(secs * 1_000_000 + us)
}

/// Tira marcações HTML simples (<i>, <b>, <font>) e entidades comuns.
fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' if tag => tag = false,
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", " ")
}

/// SRT e WebVTT.
pub fn parse_srt(text: &str) -> Vec<Cue> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
    let mut out = Vec::new();
    for block in text.split("\n\n") {
        let lines: Vec<&str> = block.lines().filter(|l| !l.trim().is_empty()).collect();
        let Some(ti) = lines.iter().position(|l| l.contains("-->")) else { continue };
        let (a, b) = lines[ti].split_once("-->").unwrap();
        // VTT: "00:01.000 --> 00:02.000 align:center"
        let b = b.split_whitespace().next().unwrap_or("");
        let (Some(s), Some(e)) = (parse_time(a), parse_time(b)) else { continue };
        let body: Vec<String> = lines[ti + 1..].iter().map(|l| strip_tags(l.trim())).collect();
        let body = body.join("\n");
        if e > s && !body.trim().is_empty() {
            out.push(Cue { start: s, end: e, text: body });
        }
    }
    out.sort_by_key(|c| c.start);
    out
}

/// Estilo lido de um ASS (o "Default" ou o primeiro).
#[derive(Clone, Debug, Default)]
pub struct AssLook {
    pub font: Option<String>,
    pub size: Option<f32>,
    pub color: Option<[u8; 4]>,
    pub outline: Option<[u8; 4]>,
    pub bold: Option<bool>,
    pub boxed: bool,
}

fn ass_color(s: &str) -> Option<[u8; 4]> {
    // &HAABBGGRR (alfa invertido)
    let h = s.trim().trim_start_matches("&H").trim_start_matches("&h").trim_end_matches('&');
    let v = u32::from_str_radix(h, 16).ok()?;
    let (a, b, g, r) = ((v >> 24) & 255, (v >> 16) & 255, (v >> 8) & 255, v & 255);
    Some([r as u8, g as u8, b as u8, 255 - a as u8])
}

/// ASS/SSA: diálogos (sem as marcações {\...}) e o estilo principal.
pub fn parse_ass(text: &str) -> (Vec<Cue>, AssLook, u32) {
    let mut out = Vec::new();
    let mut look = AssLook::default();
    let mut play_y = 288u32;
    let mut section = String::new();
    let mut style_fmt: Vec<String> = Vec::new();
    let mut ev_fmt: Vec<String> = vec!["layer", "start", "end", "style", "name", "marginl", "marginr", "marginv", "effect", "text"].into_iter().map(String::from).collect();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let l = line.trim();
        if l.starts_with('[') {
            section = l.to_lowercase();
            continue;
        }
        let Some((key, val)) = l.split_once(':') else { continue };
        let key = key.trim().to_lowercase();
        if section.contains("script info") && key == "playresy" {
            play_y = val.trim().parse().unwrap_or(288);
        } else if section.contains("styles") {
            if key == "format" {
                style_fmt = val.split(',').map(|x| x.trim().to_lowercase()).collect();
            } else if key == "style" && (look.font.is_none() || val.trim().to_lowercase().starts_with("default")) {
                let f: Vec<&str> = val.splitn(style_fmt.len().max(1), ',').map(|x| x.trim()).collect();
                let get = |n: &str| style_fmt.iter().position(|x| x == n).and_then(|i| f.get(i).copied());
                look.font = get("fontname").map(String::from);
                look.size = get("fontsize").and_then(|x| x.parse().ok());
                look.color = get("primarycolour").and_then(ass_color);
                look.outline = get("outlinecolour").and_then(ass_color);
                look.bold = get("bold").map(|b| b != "0");
                look.boxed = get("borderstyle") == Some("3");
            }
        } else if section.contains("events") {
            if key == "format" {
                ev_fmt = val.split(',').map(|x| x.trim().to_lowercase()).collect();
            } else if key == "dialogue" {
                let f: Vec<&str> = val.splitn(ev_fmt.len().max(1), ',').collect();
                let get = |n: &str| ev_fmt.iter().position(|x| x == n).and_then(|i| f.get(i).copied());
                let (Some(s), Some(e), Some(t)) = (get("start").and_then(parse_time), get("end").and_then(parse_time), get("text")) else { continue };
                // tira {\...}, troca \N e \n por quebra de linha
                let mut body = String::new();
                let mut tag = false;
                for c in t.chars() {
                    match c {
                        '{' => tag = true,
                        '}' if tag => tag = false,
                        _ if !tag => body.push(c),
                        _ => {}
                    }
                }
                let body = body.replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ");
                if e > s && !body.trim().is_empty() {
                    out.push(Cue { start: s, end: e, text: body.trim().to_string() });
                }
            }
        }
    }
    out.sort_by_key(|c| c.start);
    (out, look, play_y)
}

/// Lê um arquivo de legenda e põe numa trilha de legendas nova, no tempo
/// `at` da timeline. Devolve quantas legendas entraram.
pub fn import(p: &mut Project, path: &Path, at: i64, style: &TextStyle, y: f32) -> Result<usize> {
    let bytes = std::fs::read(path).map_err(|e| format!("não foi possível abrir a legenda: {e}"))?;
    let text = match String::from_utf8(bytes.clone()) {
        Ok(s) => s,
        // legendas antigas em Windows-1252/Latin-1
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    };
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut st = style.clone();
    let cues = if ext == "ass" || ext == "ssa" || text.contains("[Events]") {
        let (c, look, play_y) = parse_ass(&text);
        if let Some(f) = look.font {
            if super::text::fonts().iter().any(|x| x.eq_ignore_ascii_case(&f)) {
                st.font = f;
            }
        }
        if let Some(sz) = look.size {
            st.size = (sz / play_y.max(1) as f32).clamp(0.02, 0.2);
        }
        if let Some(c) = look.color {
            st.color = c;
        }
        if let Some(b) = look.bold {
            st.bold = b;
        }
        if look.boxed {
            st.background = Some(look.outline.map(|o| [o[0], o[1], o[2], o[3].max(150)]).unwrap_or([0, 0, 0, 170]));
            st.outline = None;
        } else if let Some(o) = look.outline {
            st.outline = Some(o);
        }
        c
    } else {
        parse_srt(&text)
    };
    if cues.is_empty() {
        return Err("o arquivo não tem legendas reconhecíveis (SRT, VTT ou ASS)".into());
    }
    let mut items = Vec::new();
    for c in &cues {
        let id = p.id();
        let mut it = Item::new(id, at + c.start, ItemKind::Text { text: c.text.clone(), style: st.clone(), duration: (c.end - c.start).max(MIN_LEN) });
        it.tf.y = y;
        items.push(it);
    }
    let n = items.len();
    add_track(p, items);
    Ok(n)
}

// ------------------------------------------------------------------ escrita

fn stamp(t: i64, sep: char) -> String {
    let ms = (t.max(0) + 500) / 1000;
    format!("{:02}:{:02}:{:02}{}{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, sep, ms % 1000)
}

fn ass_stamp(t: i64) -> String {
    let cs = (t.max(0) + 5000) / 10_000;
    format!("{}:{:02}:{:02}.{:02}", cs / 360_000, cs / 6000 % 60, cs / 100 % 60, cs % 100)
}

/// Legendas do projeto no intervalo [a, b), com tempo a partir de `a`.
pub fn cues(p: &Project, range: Option<(i64, i64)>) -> Vec<Cue> {
    let (a, b) = range.unwrap_or((0, i64::MAX));
    caption_items(p)
        .into_iter()
        .filter(|i| i.end() > a && i.start < b)
        .filter_map(|i| match &i.kind {
            ItemKind::Text { text, .. } => Some(Cue { start: i.start.max(a) - a, end: i.end().min(b) - a, text: text.clone() }),
            _ => None,
        })
        .collect()
}

pub fn to_srt(cues: &[Cue]) -> String {
    let mut s = String::new();
    for (i, c) in cues.iter().enumerate() {
        let _ = write!(s, "{}\r\n{} --> {}\r\n{}\r\n\r\n", i + 1, stamp(c.start, ','), stamp(c.end, ','), c.text.replace('\n', "\r\n"));
    }
    s
}

pub fn to_vtt(cues: &[Cue]) -> String {
    let mut s = String::from("WEBVTT\n\n");
    for c in cues {
        let t = c.text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let _ = write!(s, "{} --> {}\n{}\n\n", stamp(c.start, '.'), stamp(c.end, '.'), t);
    }
    s
}

fn ass_col(c: [u8; 4]) -> String {
    format!("&H{:02X}{:02X}{:02X}{:02X}", 255 - c[3], c[2], c[1], c[0])
}

/// ASS com o estilo da primeira legenda (fonte, cores, contorno ou caixa,
/// posição) na resolução do projeto.
pub fn to_ass(p: &Project, cues: &[Cue]) -> String {
    let st = caption_items(p)
        .first()
        .and_then(|i| match &i.kind {
            ItemKind::Text { style, .. } => Some((style.clone(), i.tf.y)),
            _ => None,
        })
        .unwrap_or_else(|| (presets()[0].style.clone(), 0.38));
    let (style, y) = st;
    let (w, h) = (p.canvas.width.max(2), p.canvas.height.max(2));
    let size = (style.size * h as f32).round().max(8.0);
    let boxed = style.background.is_some();
    let outline_c = style.background.or(style.outline).unwrap_or([0, 0, 0, 255]);
    let outline_w = if boxed { (size * 0.2).round() } else if style.outline.is_some() { (style.outline_width * size).round().max(1.0) } else { 0.0 };
    let shadow = if style.shadow.is_some() { (size * 0.05).round().max(1.0) } else { 0.0 };
    // ancorada embaixo: distância da borda de baixo até o pé do texto
    let margin_v = ((0.5 - y.clamp(-0.5, 0.5)) * h as f32 - size).round().max(0.0) as i32;
    let mut s = String::new();
    let _ = write!(
        s,
        "[Script Info]\r\nScriptType: v4.00+\r\nPlayResX: {w}\r\nPlayResY: {h}\r\nWrapStyle: 2\r\nScaledBorderAndShadow: yes\r\n\r\n\
         [V4+ Styles]\r\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\r\n\
         Style: Default,{},{},{},{},{},{},{},0,0,0,100,100,0,0,{},{},{},2,40,40,{},1\r\n\r\n\
         [Events]\r\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\r\n",
        style.font,
        size,
        ass_col(style.color),
        ass_col(style.highlight.unwrap_or(style.color)),
        ass_col(outline_c),
        ass_col(style.shadow.unwrap_or([0, 0, 0, 160])),
        if style.bold { -1 } else { 0 },
        if boxed { 3 } else { 1 },
        outline_w,
        shadow,
        margin_v,
    );
    for c in cues {
        let t = c.text.replace('{', "(").replace('}', ")").replace('\n', "\\N");
        let _ = write!(s, "Dialogue: 0,{},{},Default,,0,0,0,,{}\r\n", ass_stamp(c.start), ass_stamp(c.end), t);
    }
    s
}

/// Grava as legendas do projeto (SRT, VTT ou ASS, pela extensão). Devolve quantas.
pub fn export(p: &Project, path: &Path, range: Option<(i64, i64)>) -> Result<usize> {
    let c = cues(p, range);
    if c.is_empty() {
        return Err("o projeto não tem legendas".into());
    }
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let body = match ext.as_str() {
        "vtt" => to_vtt(&c),
        "ass" | "ssa" => to_ass(p, &c),
        _ => to_srt(&c),
    };
    let mut bytes = Vec::new();
    if ext != "vtt" {
        bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    bytes.extend_from_slice(body.as_bytes());
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, &bytes).map_err(|e| format!("não foi possível gravar a legenda: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("não foi possível gravar a legenda: {e}"))?;
    Ok(c.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vedit::project::SEC;

    #[test]
    fn marks_the_spoken_word() {
        let words = vec![
            CapWord { text: "Olá".into(), t0: 0, t1: 400_000 },
            CapWord { text: "mundo,".into(), t0: 500_000, t1: 900_000 },
            CapWord { text: "tudo".into(), t0: 1_000_000, t1: 1_300_000 },
        ];
        let text = "Olá mundo,\ntudo";
        assert_eq!(marked_letters(text, &words, 100_000), Some((0, 3)));
        // as letras contam os espaços (como o desenho), não as quebras de linha
        assert_eq!(marked_letters(text, &words, 600_000), Some((4, 10)));
        // na pausa entre palavras continua na anterior
        assert_eq!(marked_letters(text, &words, 950_000), Some((4, 10)));
        assert_eq!(marked_letters(text, &words, 1_100_000), Some((10, 14)));
        assert_eq!(marked_letters(text, &words, 2_000_000), None);
        // o desenho com a palavra marcada difere do sem marca
        let st = TextStyle { highlight: Some([255, 0, 0, 255]), ..TextStyle::default() };
        let a = crate::vedit::text::render_marked(text, &st, 40.0, usize::MAX, Some((4, 10)));
        let b = crate::vedit::text::render_marked(text, &st, 40.0, usize::MAX, None);
        assert_eq!((a.w, a.h), (b.w, b.h));
        let reds = a.px.chunks(4).filter(|p| p[0] > 200 && p[1] < 60 && p[3] > 200).count();
        assert!(reds > 50, "{reds}");
        assert_eq!(b.px.chunks(4).filter(|p| p[0] > 200 && p[1] < 60 && p[3] > 200).count(), 0);
    }

    #[test]
    fn srt_vtt_ass_round_trip() {
        let srt = "\u{feff}1\r\n00:00:01,000 --> 00:00:02,500\r\n<i>Olá</i> mundo\r\nsegunda linha\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\nTchau &amp; até\r\n\r\n";
        let c = parse_srt(srt);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0], Cue { start: SEC, end: 2_500_000, text: "Olá mundo\nsegunda linha".into() });
        assert_eq!(c[1].text, "Tchau & até");
        assert_eq!(parse_srt(&to_srt(&c)), c);
        assert_eq!(parse_srt(&to_vtt(&c)), c);
        let vtt = "WEBVTT\n\n00:01.000 --> 00:02.000 align:center\nCurto\n";
        assert_eq!(parse_srt(vtt), vec![Cue { start: SEC, end: 2 * SEC, text: "Curto".into() }]);

        let mut p = Project::new("x");
        let mut items = Vec::new();
        for cu in &c {
            let id = p.id();
            let mut it = Item::new(id, cu.start, ItemKind::Text { text: cu.text.clone(), style: presets()[1].style.clone(), duration: cu.end - cu.start });
            it.tf.y = 0.38;
            items.push(it);
        }
        add_track(&mut p, items);
        let ass = to_ass(&p, &cues(&p, None));
        assert!(ass.contains("PlayResY: 1080") && ass.contains(",3,"), "{ass}");
        let (back, look, py) = parse_ass(&ass);
        assert_eq!(py, 1080);
        assert!(look.boxed);
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].text, "Olá mundo\nsegunda linha");
        assert_eq!(back[0].start, SEC);
        assert_eq!(back[1].end, 4 * SEC);
        // intervalo: tempos a partir do começo dele
        let part = cues(&p, Some((2 * SEC, 10 * SEC)));
        assert_eq!(part[0].start, 0);
        assert_eq!(part[0].end, 500_000);
    }

    #[test]
    fn import_into_caption_track() {
        let dir = std::env::temp_dir().join(format!("filume-cap-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("a.ass");
        std::fs::write(
            &f,
            "[Script Info]\nPlayResY: 720\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Arial,36,&H0000FFFF,&H000000FF,&H00000000,&H00000000,-1,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\i1}Oi{\\i0}\\Nvocê\nDialogue: 0,0:00:01.50,0:00:03.00,Default,,0,0,0,,Sobreposta\n",
        )
        .unwrap();
        let mut p = Project::new("x");
        let n = import(&mut p, &f, 0, &presets()[0].style, 0.38).unwrap();
        assert_eq!(n, 2);
        let tr = p.tracks.iter().find(|t| t.captions).unwrap();
        assert_eq!(tr.items.len(), 2);
        let ItemKind::Text { text, style, .. } = &tr.items[0].kind else { panic!() };
        assert_eq!(text, "Oi\nvocê");
        assert_eq!(style.color, [255, 255, 0, 255]);
        assert!((style.size - 0.05).abs() < 1e-4);
        // a sobreposta começa quando a anterior acaba
        assert_eq!(tr.items[1].start, 2 * SEC);
        let out = dir.join("b.srt");
        assert_eq!(export(&p, &out, None).unwrap(), 2);
        let back = parse_srt(&std::fs::read_to_string(&out).unwrap());
        assert_eq!(back[0].text, "Oi\nvocê");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
