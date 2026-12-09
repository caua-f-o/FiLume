//! Dividir vídeo (FiMotion): planejamento das partes, nomes e execução no
//! núcleo C++ (FFmpeg com corte exato que só recodifica as bordas).
//!
//! Tempos em microssegundos desde o início do arquivo (o mesmo tempo que o
//! player mostra). Uma parte [início, fim) contém os quadros com tempo
//! >= início e < fim: as partes não se sobrepõem nem perdem quadros.

use crate::{cstr_buf, ffi, last_error, path_c, take_cstr, to_c, Result};
use std::ffi::c_void;
use std::path::{Path, PathBuf};

/// Id do módulo (motor) que o recurso precisa.
pub const ENGINE_MODULE: &str = "engine-ffmpeg";

/// Pasta do motor, ou o motivo de não estar disponível.
pub fn engine() -> Result<PathBuf> {
    let mut p = std::ptr::null_mut();
    if unsafe { ffi::fl_vsplit_engine(&mut p) } != 0 {
        return Err(last_error());
    }
    Ok(PathBuf::from(take_cstr(p).unwrap_or_default()))
}

pub fn available() -> bool {
    engine().is_ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Sem vídeo: corta o áudio (precisão de um pacote de áudio, ~20 ms).
    Audio,
    /// H.264/HEVC: só as bordas de cada corte são recodificadas.
    Smart,
    /// Todos os quadros são chave: cópia exata.
    Intra,
    /// Outros codecs: cada parte é recodificada inteira em H.264.
    Full,
}

#[derive(Clone, Debug)]
pub struct Info {
    pub duration: i64,
    pub bytes: u64,
    pub has_video: bool,
    pub width: i32,
    pub height: i32,
    pub fps: f64,
    pub method: Method,
    pub reorder: bool,
    /// Segundos entre quadros-chave (0 = desconhecido).
    pub key_interval: f64,
    pub vcodec: String,
    pub container: String,
    pub ext_exact: String,
    pub ext_fast: String,
    pub audio_tracks: i32,
    pub subtitle_tracks: i32,
    pub chapters: i32,
}

impl Info {
    pub fn ext(&self, keyframes: bool) -> &str {
        if keyframes {
            &self.ext_fast
        } else {
            &self.ext_exact
        }
    }
}

pub fn probe(path: &Path) -> Result<Info> {
    let c = path_c(path)?;
    let mut r: ffi::FlVSplitInfo = unsafe { std::mem::zeroed() };
    if unsafe { ffi::fl_vsplit_probe(c.as_ptr(), &mut r) } != 0 {
        return Err(last_error());
    }
    Ok(Info {
        duration: r.duration_us,
        bytes: r.bytes.max(0) as u64,
        has_video: r.has_video != 0,
        width: r.width,
        height: r.height,
        fps: r.fps,
        method: match r.method {
            0 => Method::Audio,
            1 => Method::Smart,
            2 => Method::Intra,
            _ => Method::Full,
        },
        reorder: r.reorder != 0,
        key_interval: r.key_interval,
        vcodec: cstr_buf(&r.vcodec),
        container: cstr_buf(&r.container),
        ext_exact: cstr_buf(&r.ext_exact),
        ext_fast: cstr_buf(&r.ext_fast),
        audio_tracks: r.audio_tracks,
        subtitle_tracks: r.subtitle_tracks,
        chapters: r.chapters,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chapter {
    pub start: i64,
    pub end: i64,
    pub title: String,
}

pub fn chapters(path: &Path) -> Result<Vec<Chapter>> {
    let c = path_c(path)?;
    let s = take_cstr(unsafe { ffi::fl_vsplit_chapters(c.as_ptr()) }).ok_or_else(last_error)?;
    Ok(s.lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, '\t');
            Some(Chapter { start: it.next()?.parse().ok()?, end: it.next()?.parse().ok()?, title: it.next().unwrap_or("").trim().to_string() })
        })
        .collect())
}

/// Quadro-chave mais próximo de cada tempo.
pub fn snap(path: &Path, times: &[i64]) -> Result<Vec<i64>> {
    if times.is_empty() {
        return Ok(Vec::new());
    }
    let c = path_c(path)?;
    let mut out = vec![0i64; times.len()];
    if unsafe { ffi::fl_vsplit_snap(c.as_ptr(), times.as_ptr(), times.len() as i32, out.as_mut_ptr()) } != 0 {
        return Err(last_error());
    }
    Ok(out)
}

/// Início do quadro que o player mostra no instante `t` (µs): o de maior
/// tempo <= t. Marcar um corte aí faz esse quadro abrir a parte seguinte.
pub fn frame_at(path: &Path, t: i64) -> Result<i64> {
    let c = path_c(path)?;
    let mut out = t;
    if unsafe { ffi::fl_vsplit_frame_at(c.as_ptr(), t, &mut out) } != 0 {
        return Err(last_error());
    }
    Ok(out)
}

extern "C" fn progress_tramp(user: *mut c_void, part: i32, fraction: f64) -> i32 {
    // SAFETY: `user` aponta para o fechamento vivo durante a chamada.
    let f = unsafe { &mut *(user as *mut &mut dyn FnMut(usize, f64) -> bool) };
    f(part.max(0) as usize, fraction) as i32
}

/// Posição em bytes ao longo do tempo (quadros-chave), para dividir por tamanho.
/// O último par é (duração, tamanho do arquivo). `None` = cancelado.
pub fn profile(path: &Path, mut progress: impl FnMut(f64) -> bool) -> Result<Option<Vec<(i64, i64)>>> {
    let c = path_c(path)?;
    let mut f = |_: usize, x: f64| progress(x);
    let mut dynf: &mut dyn FnMut(usize, f64) -> bool = &mut f;
    let mut ptr = std::ptr::null_mut();
    let mut n = 0;
    let r = unsafe {
        ffi::fl_vsplit_profile(c.as_ptr(), &mut ptr, &mut n, Some(progress_tramp), &mut dynf as *mut _ as *mut c_void)
    };
    if r == 1 {
        return Ok(None);
    }
    if r != 0 {
        return Err(last_error());
    }
    let mut v = Vec::with_capacity(n as usize);
    if !ptr.is_null() {
        // SAFETY: o núcleo devolve 2*n inteiros alocados com malloc.
        let s = unsafe { std::slice::from_raw_parts(ptr, 2 * n as usize) };
        for i in 0..n as usize {
            v.push((s[2 * i], s[2 * i + 1]));
        }
        unsafe { ffi::fl_free(ptr.cast()) };
    }
    v.sort_by_key(|p| p.0);
    Ok(Some(v))
}

// ------------------------------------------------------------------ plano

/// Onde cortar.
#[derive(Clone, Debug, PartialEq)]
pub enum Mode {
    /// Nos tempos marcados.
    At(Vec<i64>),
    /// A cada N microssegundos.
    Every(i64),
    /// Em N partes de mesma duração.
    Parts(u32),
    /// Partes de até N bytes (perfil de [`profile`]).
    Size { bytes: u64, profile: Vec<(i64, i64)> },
    /// No início de cada capítulo.
    Chapters(Vec<Chapter>),
}

/// Uma parte planejada.
#[derive(Clone, Debug, PartialEq)]
pub struct Range {
    pub start: i64,
    /// `None` = até o fim do arquivo.
    pub end: Option<i64>,
    pub chapter: Option<String>,
}

impl Range {
    pub fn end_or(&self, duration: i64) -> i64 {
        self.end.unwrap_or(duration)
    }
}

/// Menor parte aceita (evita cortes colados por engano).
pub const MIN_PART: i64 = 40_000;

fn ranges_from_cuts(duration: i64, mut cuts: Vec<i64>) -> Vec<Range> {
    cuts.retain(|&c| c > 0 && (duration <= 0 || c < duration));
    cuts.sort_unstable();
    cuts.dedup();
    let mut out = Vec::new();
    let mut start = 0;
    for c in cuts {
        if c - start < MIN_PART {
            continue;
        }
        out.push(Range { start, end: Some(c), chapter: None });
        start = c;
    }
    if duration > 0 && duration - start < MIN_PART && !out.is_empty() {
        // sobra minúscula no fim: junta com a parte anterior
        let last = out.pop().unwrap();
        start = last.start;
    }
    out.push(Range { start, end: None, chapter: None });
    out
}

/// Bytes estimados até o tempo t (interpolação linear no perfil).
fn bytes_at(profile: &[(i64, i64)], t: i64) -> f64 {
    if profile.is_empty() {
        return 0.0;
    }
    if t <= profile[0].0 {
        return profile[0].1 as f64;
    }
    for w in profile.windows(2) {
        let ((t0, b0), (t1, b1)) = (w[0], w[1]);
        if t <= t1 {
            let f = if t1 > t0 { (t - t0) as f64 / (t1 - t0) as f64 } else { 1.0 };
            return b0 as f64 + f * (b1 - b0) as f64;
        }
    }
    profile.last().unwrap().1 as f64
}

/// Partes do vídeo (duração em µs).
pub fn plan(duration: i64, mode: &Mode) -> Result<Vec<Range>> {
    if duration <= 0 && !matches!(mode, Mode::At(_)) {
        return Err("Não foi possível saber a duração do vídeo".into());
    }
    Ok(match mode {
        Mode::At(t) => {
            if t.is_empty() {
                return Err("Marque pelo menos um ponto de corte".into());
            }
            ranges_from_cuts(duration, t.clone())
        }
        Mode::Every(step) => {
            if *step < 1_000_000 {
                return Err("Use pelo menos 1 segundo".into());
            }
            let n = (duration + step - 1) / step;
            if n > 10_000 {
                return Err("Seriam partes demais; aumente o intervalo".into());
            }
            ranges_from_cuts(duration, (1..n).map(|k| k * step).collect())
        }
        Mode::Parts(n) => {
            if *n < 2 {
                return Err("Escolha pelo menos 2 partes".into());
            }
            if *n > 1000 {
                return Err("No máximo 1000 partes".into());
            }
            let n = *n as i64;
            if duration / n < MIN_PART {
                return Err("O vídeo é curto demais para tantas partes".into());
            }
            ranges_from_cuts(duration, (1..n).map(|k| (duration as i128 * k as i128 / n as i128) as i64).collect())
        }
        Mode::Size { bytes, profile } => {
            if *bytes < 100_000 {
                return Err("Use pelo menos 0,1 MB".into());
            }
            if profile.len() < 2 {
                return Err("Não foi possível medir o vídeo".into());
            }
            // folga para o cabeçalho de cada arquivo e as bordas recodificadas
            let budget = *bytes as f64 * 0.92;
            let mut cuts = Vec::new();
            let mut start = 0i64;
            loop {
                let target = bytes_at(profile, start) + budget;
                if target >= bytes_at(profile, duration) {
                    break;
                }
                // busca binária do tempo em que o tamanho chega ao alvo
                let (mut a, mut b) = (start, duration);
                for _ in 0..60 {
                    let m = a + (b - a) / 2;
                    if bytes_at(profile, m) < target {
                        a = m;
                    } else {
                        b = m;
                    }
                }
                let cut = a.max(start + 1_000_000);
                if cut >= duration {
                    break;
                }
                cuts.push(cut);
                start = cut;
                if cuts.len() > 10_000 {
                    return Err("Seriam partes demais; aumente o tamanho".into());
                }
            }
            ranges_from_cuts(duration, cuts)
        }
        Mode::Chapters(ch) => {
            if ch.is_empty() {
                return Err("Este vídeo não tem capítulos".into());
            }
            let mut r = ranges_from_cuts(duration, ch.iter().map(|c| c.start).collect());
            for part in &mut r {
                // capítulo em que a parte começa
                part.chapter = ch
                    .iter()
                    .filter(|c| c.start <= part.start + MIN_PART)
                    .last()
                    .map(|c| c.title.clone())
                    .filter(|t| !t.is_empty());
            }
            r
        }
    })
}

/// Leva os cortes para os quadros-chave mais próximos (modo sem recodificar).
pub fn snap_ranges(path: &Path, duration: i64, ranges: &[Range]) -> Result<Vec<Range>> {
    let cuts: Vec<i64> = ranges.iter().skip(1).map(|r| r.start).collect();
    let snapped = snap(path, &cuts)?;
    let mut out = ranges_from_cuts(duration, snapped.clone());
    // mantém os capítulos pelo corte de origem mais próximo
    for part in &mut out {
        let mut best: Option<(i64, &Range)> = None;
        for (i, r) in ranges.iter().enumerate() {
            let s = if i == 0 { 0 } else { snapped[i - 1] };
            let d = (s - part.start).abs();
            if best.map_or(true, |(bd, _)| d < bd) {
                best = Some((d, r));
            }
        }
        part.chapter = best.and_then(|(_, r)| r.chapter.clone());
    }
    Ok(out)
}

// ------------------------------------------------------------------ tempo e nomes

/// 1:02:03.500 · 2:03.250 · 0:05 (sem milissegundos quando são zero).
pub fn format_time(us: i64) -> String {
    let us = us.max(0);
    let ms = (us + 500) / 1000;
    let (h, m, s, f) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    let base = if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") };
    if f == 0 {
        base
    } else {
        format!("{base}.{f:03}")
    }
}

/// Duração curta: "1 h 02 min", "3 min 20 s", "12,5 s".
pub fn format_duration(us: i64) -> String {
    let s = us.max(0) as f64 / 1e6;
    if s < 60.0 {
        let t = format!("{:.1}", s).replace('.', ",");
        return format!("{} s", t.trim_end_matches(",0"));
    }
    let total = s.round() as i64;
    let (h, m, sec) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 {
        format!("{h} h {m:02} min")
    } else if sec == 0 {
        format!("{m} min")
    } else {
        format!("{m} min {sec:02} s")
    }
}

/// Lê tempos separados por ";", espaço ou quebra de linha, no formato
/// h:mm:ss, m:ss ou segundos, com vírgula ou ponto decimal ("1:02:03,5").
/// Entre tempos com ":", a vírgula também separa ("1:30,2:00").
pub fn parse_times(s: &str) -> Result<Vec<i64>> {
    let mut out = Vec::new();
    for tok in s.split(|c: char| c == ';' || c.is_whitespace()).filter(|t| !t.is_empty()) {
        let mut pieces: Vec<String> = Vec::new();
        if tok.contains(':') {
            for p in tok.split(',').filter(|p| !p.is_empty()) {
                match pieces.last_mut() {
                    // "1:30,5": a vírgula é decimal
                    Some(l) if !p.contains(':') && !l.contains('.') => {
                        l.push('.');
                        l.push_str(p);
                    }
                    _ => pieces.push(p.to_string()),
                }
            }
        } else {
            pieces.push(tok.trim_end_matches(',').to_string());
        }
        for t in pieces {
            out.push(parse_time(&t).ok_or_else(|| format!("Tempo inválido: “{t}” (use h:mm:ss, m:ss ou segundos)"))?);
        }
    }
    Ok(out)
}

pub fn parse_time(t: &str) -> Option<i64> {
    let t = t.trim();
    if t.is_empty() {
        return None;
    }
    let parts: Vec<&str> = t.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let mut total = 0f64;
    for (i, p) in parts.iter().enumerate() {
        let last = i == parts.len() - 1;
        let v: f64 = if last {
            p.replace(',', ".").parse().ok()?
        } else {
            if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            p.parse().ok()?
        };
        if v < 0.0 || (i > 0 && v >= 60.0) {
            return None;
        }
        total = total * 60.0 + v;
    }
    Some((total * 1e6).round() as i64)
}

/// Variáveis do nome.
pub const VARS: [(&str, &str, &str); 7] = [
    ("Nº da parte", "[FILENUMBER]", "1, 2, 3… (use [FILENUMBER##] para 01)"),
    ("Total", "[TOTAL_FILESNUMBER]", "Quantidade de partes"),
    ("Nome original", "[BASENAME]", "Nome do vídeo, sem extensão"),
    ("Início", "[START]", "Tempo em que a parte começa (ex.: 01h02m03s)"),
    ("Fim", "[END]", "Tempo em que a parte termina"),
    ("Capítulo", "[CHAPTER]", "Título do capítulo onde a parte começa"),
    ("Data e hora", "[TIMESTAMP]", "Momento da divisão (AAAAMMDD_HHMMSS)"),
];

pub const DEFAULT_PATTERN: &str = "[BASENAME] - parte [FILENUMBER]";

fn time_tag(us: i64) -> String {
    let s = us.max(0) / 1_000_000;
    let ms = us.max(0) / 1000 % 1000;
    let (h, m, sec) = (s / 3600, s / 60 % 60, s % 60);
    let base = if h > 0 { format!("{h:02}h{m:02}m{sec:02}s") } else { format!("{m:02}m{sec:02}s") };
    if ms > 0 {
        format!("{base}{ms:03}")
    } else {
        base
    }
}

fn clean(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 32 { '_' } else { c })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    s.trim().to_string()
}

/// Nome do arquivo de uma parte (com extensão).
#[allow(clippy::too_many_arguments)]
pub fn name(pattern: &str, base: &str, number: usize, total: usize, start: i64, end: i64, chapter: Option<&str>, ext: &str, stamp: &str) -> String {
    let mut p = if pattern.trim().is_empty() { DEFAULT_PATTERN.to_string() } else { pattern.to_string() };
    let has_unique = ["[FILENUMBER", "[START]", "[TIMESTAMP]", "[END]"].iter().any(|v| p.contains(v));
    if !has_unique {
        p.push_str(" [FILENUMBER]");
    }
    // [FILENUMBER###] → zeros à esquerda
    let mut out = String::new();
    let mut rest = p.as_str();
    while let Some(i) = rest.find("[FILENUMBER") {
        out.push_str(&rest[..i]);
        let after = &rest[i + "[FILENUMBER".len()..];
        let hashes = after.chars().take_while(|&c| c == '#').count();
        if after[hashes..].starts_with(']') {
            let width = hashes.max(if hashes == 0 { 0 } else { hashes });
            out.push_str(&format!("{:0width$}", number, width = width));
            rest = &after[hashes + 1..];
        } else {
            out.push_str("[FILENUMBER");
            rest = after;
        }
    }
    out.push_str(rest);
    let out = out
        .replace("[TOTAL_FILESNUMBER]", &total.to_string())
        .replace("[BASENAME]", base)
        .replace("[START]", &time_tag(start))
        .replace("[END]", &time_tag(end))
        .replace("[CHAPTER]", chapter.unwrap_or(""))
        .replace("[TIMESTAMP]", stamp);
    let mut n = clean(&out);
    if n.is_empty() {
        n = format!("parte {number}");
    }
    format!("{n}.{ext}")
}

/// Momento atual para [TIMESTAMP] (hora local, AAAAMMDD_HHMMSS).
pub fn timestamp_now() -> String {
    let n = crate::split::name("[TIMESTAMP]", "x.pdf", 1, 1, None, 1);
    let n = n.trim_end_matches(".pdf");
    n.get(..15).unwrap_or(n).to_string()
}

// ------------------------------------------------------------------ execução

/// Uma parte a gerar.
#[derive(Clone, Debug)]
pub struct Part {
    pub start: i64,
    pub end: Option<i64>,
    pub name: String,
}

/// Uma parte gerada.
#[derive(Clone, Debug, Default)]
pub struct Done {
    pub bytes: u64,
    pub frames_copied: i32,
    pub frames_encoded: i32,
}

pub enum Outcome {
    Done(Vec<Done>),
    Cancelled(Vec<Done>),
}

struct RunCtx<'a> {
    progress: &'a mut dyn FnMut(usize, f64) -> bool,
    done: Vec<Done>,
}

extern "C" fn run_progress(user: *mut c_void, part: i32, fraction: f64) -> i32 {
    // SAFETY: `user` aponta para o RunCtx vivo durante fl_vsplit_run.
    let c = unsafe { &mut *(user as *mut RunCtx) };
    (c.progress)(part.max(0) as usize, fraction) as i32
}

extern "C" fn run_done(user: *mut c_void, _part: i32, r: *const ffi::FlVSplitResult) {
    let c = unsafe { &mut *(user as *mut RunCtx) };
    let r = unsafe { *r };
    c.done.push(Done { bytes: r.bytes.max(0) as u64, frames_copied: r.frames_copied, frames_encoded: r.frames_encoded });
}

/// Divide `input` nas partes dadas (bloqueia; chame numa thread).
/// `keyframes`: só cópia, com os cortes já nos quadros-chave ([`snap_ranges`]).
pub fn run(input: &Path, out_dir: &Path, parts: &[Part], keyframes: bool, overwrite: bool, mut progress: impl FnMut(usize, f64) -> bool) -> Result<Outcome> {
    let i = path_c(input)?;
    let o = path_c(out_dir)?;
    let names: Vec<_> = parts.iter().map(|p| to_c(&p.name)).collect();
    let raw: Vec<ffi::FlVSplitPart> = parts
        .iter()
        .zip(&names)
        .map(|(p, n)| ffi::FlVSplitPart { start_us: p.start, end_us: p.end.unwrap_or(-1), name: n.as_ptr() })
        .collect();
    let opts = ffi::FlVSplitOptions { keyframes: keyframes as i32, overwrite: overwrite as i32 };
    let mut ctx = RunCtx { progress: &mut progress, done: Vec::new() };
    let r = unsafe {
        ffi::fl_vsplit_run(
            i.as_ptr(),
            o.as_ptr(),
            raw.as_ptr(),
            raw.len() as i32,
            &opts,
            Some(run_progress),
            Some(run_done),
            &mut ctx as *mut RunCtx as *mut c_void,
        )
    };
    match r {
        0 => Ok(Outcome::Done(ctx.done)),
        1 => Ok(Outcome::Cancelled(ctx.done)),
        _ => Err(last_error()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(parse_time("1:30"), Some(90_000_000));
        assert_eq!(parse_time("1:02:03.5"), Some(3_723_500_000));
        assert_eq!(parse_time("12,5"), Some(12_500_000));
        assert_eq!(parse_time("0:75"), None);
        assert_eq!(parse_times("1:30, 2:00; 95 3,5 1:30,5 1:00,2:00").unwrap(), vec![90_000_000, 120_000_000, 95_000_000, 3_500_000, 90_500_000, 60_000_000, 120_000_000]);
        assert!(parse_times("abc").is_err());
        assert_eq!(format_time(3_723_500_000), "1:02:03.500");
        assert_eq!(format_time(65_000_000), "1:05");
        assert_eq!(format_duration(12_500_000), "12,5 s");
        assert_eq!(format_duration(200_000_000), "3 min 20 s");
    }

    #[test]
    fn plans() {
        let d = 10 * 60 * 1_000_000; // 10 min
        let r = plan(d, &Mode::Every(3 * 60 * 1_000_000)).unwrap();
        assert_eq!(r.len(), 4);
        assert_eq!(r[3], Range { start: 540_000_000, end: None, chapter: None });
        let r = plan(d, &Mode::Parts(3)).unwrap();
        assert_eq!(r.iter().map(|x| x.start).collect::<Vec<_>>(), vec![0, 200_000_000, 400_000_000]);
        // cortes fora, repetidos e colados são ignorados
        let r = plan(d, &Mode::At(vec![0, 5_000_000, 5_000_000, 5_010_000, d + 1])).unwrap();
        assert_eq!(r.len(), 2);
        // perfil linear de 100 MB: partes de até 30 MB → 4 partes
        let prof = vec![(0, 0), (d, 100_000_000)];
        let r = plan(d, &Mode::Size { bytes: 30_000_000, profile: prof }).unwrap();
        assert_eq!(r.len(), 4);
        let ch = vec![
            Chapter { start: 0, end: 100, title: "Abertura".into() },
            Chapter { start: 120_000_000, end: d, title: "Meio".into() },
        ];
        let r = plan(d, &Mode::Chapters(ch)).unwrap();
        assert_eq!(r[1].chapter.as_deref(), Some("Meio"));
        assert_eq!(r[0].chapter.as_deref(), Some("Abertura"));
    }

    #[test]
    fn names() {
        let n = name(DEFAULT_PATTERN, "Férias", 2, 5, 90_000_000, 180_000_000, None, "mp4", "x");
        assert_eq!(n, "Férias - parte 2.mp4");
        assert_eq!(name("[BASENAME]_[FILENUMBER###]", "a", 7, 9, 0, 0, None, "mkv", ""), "a_007.mkv");
        assert_eq!(name("clip [START]", "a", 1, 2, 3_723_000_000, 0, None, "mp4", ""), "clip 01h02m03s.mp4");
        assert_eq!(name("x:y", "a", 3, 3, 0, 0, None, "mp4", ""), "x_y 3.mp4");
    }
}
