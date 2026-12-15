//! Mixer de áudio do editor: soma o áudio dos itens ativos (volume, entrada
//! e saída graduais, velocidade) em PCM estéreo a 48 kHz. Também faz o
//! *crossfade* nas transições, o áudio dos compostos, o ducking e a troca
//! pela cópia sem ruído (ver `audio`).

use super::audio::{self, Duck};
use super::media::{AudioReader, RATE};
use super::project::{Item, ItemKind, Project, Track, ADJACENT, MIN_LEN};
use super::props::Prop;
use std::collections::HashMap;
use std::path::PathBuf;

pub struct AudioSources {
    /// (item, 0 = original | 1 = sem ruído) → leitor.
    readers: HashMap<(u64, u8), (AudioReader, PathBuf)>,
    failed: HashMap<u64, String>,
    buf: Vec<f32>,
    wet: Vec<f32>,
    /// Exportação: espera análises e cópias sem ruído (a prévia usa o que já existe).
    pub wait: bool,
    /// Curva do ducking do projeto atual (chave: endereço do projeto, prontos).
    duck: Option<((usize, usize), Duck)>,
}

impl Default for AudioSources {
    fn default() -> Self {
        AudioSources { readers: HashMap::new(), failed: HashMap::new(), buf: Vec::new(), wet: Vec::new(), wait: false, duck: None }
    }
}

impl AudioSources {
    /// Esquece leitores de itens que não existem mais.
    pub fn prune(&mut self, p: &Project) {
        let ids: std::collections::HashSet<u64> = p.all_items().map(|i| i.id).collect();
        self.readers.retain(|(id, _), _| ids.contains(id));
        self.duck = None;
    }
    pub fn forget(&mut self, asset: u64) {
        self.failed.remove(&asset);
        self.readers.clear();
        self.duck = None;
    }
}

/// µs → índice de amostra.
pub fn sample_of(us: i64) -> i64 {
    (us as f64 * RATE as f64 / 1e6).round() as i64
}

/// índice de amostra → µs.
pub fn us_of(sample: i64) -> i64 {
    (sample as f64 * 1e6 / RATE as f64).round() as i64
}

/// Mistura `out.len() / 2` quadros a partir da amostra `start` da timeline.
pub fn mix(p: &Project, start: i64, out: &mut [f32], src: &mut AudioSources) {
    out.fill(0.0);
    // ducking: a curva só é calculada quando algum item abaixa sozinho
    if p.tracks.iter().flat_map(|t| t.items.iter()).any(|i| i.duck.is_some()) {
        let key = (p as *const Project as usize, if src.wait { usize::MAX } else { audio_ready_count(p) });
        if src.duck.as_ref().map(|d| d.0) != Some(key) {
            src.duck = Some((key, Duck::of(p, src.wait)));
        }
    }
    mix_tracks(p, &p.tracks, start, out, src, 0, true);
    for s in out.iter_mut() {
        *s = s.clamp(-1.0, 1.0);
    }
}

/// Quantas análises dos arquivos do projeto já estão prontas (muda a chave do ducking).
fn audio_ready_count(p: &Project) -> usize {
    p.assets.iter().filter(|a| a.has_audio && audio::analysis(&a.path).is_some()).count()
}

/// Janela de *crossfade* de um item com o anterior/seguinte colado que tem
/// transição: (começo, fim) estendidos e as rampas (início, duração).
fn xfade(tr: &Track, i: usize) -> (i64, i64, Option<(i64, i64)>, Option<(i64, i64)>) {
    let it = &tr.items[i];
    let (mut a, mut b) = (it.start, it.end());
    let (mut enter, mut out) = (None, None);
    if let (Some(trn), Some(prev)) = (it.transition, i.checked_sub(1).and_then(|j| tr.items.get(j))) {
        if (it.start - prev.end()).abs() <= ADJACENT && prev.is_visual() && prev.has_audio_part() {
            let d = trn.duration.min(it.duration()).min(prev.duration()).max(MIN_LEN);
            let w0 = it.start - d / 2;
            a = w0;
            enter = Some((w0, d));
        }
    }
    if let Some(next) = tr.items.get(i + 1) {
        if let Some(trn) = next.transition {
            if (next.start - it.end()).abs() <= ADJACENT && next.is_visual() && next.has_audio_part() {
                let d = trn.duration.min(it.duration()).min(next.duration()).max(MIN_LEN);
                let w0 = next.start - d / 2;
                b = w0 + d;
                out = Some((w0, d));
            }
        }
    }
    (a, b, enter, out)
}

/// Ganho de potência constante do *crossfade* em `t`.
fn xfade_gain(t: i64, enter: Option<(i64, i64)>, out: Option<(i64, i64)>) -> f32 {
    let mut g = 1.0f32;
    if let Some((w0, d)) = enter {
        if t < w0 + d {
            let k = ((t - w0) as f32 / d as f32).clamp(0.0, 1.0);
            g *= (k * std::f32::consts::FRAC_PI_2).sin();
        }
    }
    if let Some((w0, d)) = out {
        if t >= w0 {
            let k = ((t - w0) as f32 / d as f32).clamp(0.0, 1.0);
            g *= (k * std::f32::consts::FRAC_PI_2).cos();
        }
    }
    g
}

/// Soma em `out` o som das trilhas (`top`: trilhas da timeline de fora, onde vale o ducking).
fn mix_tracks(p: &Project, tracks: &[Track], start: i64, out: &mut [f32], src: &mut AudioSources, depth: u32, top: bool) {
    let n = (out.len() / 2) as i64;
    let end = start + n;
    for tr in tracks {
        if tr.muted {
            continue;
        }
        for (idx, it) in tr.items.iter().enumerate() {
            let src_in = match &it.kind {
                ItemKind::Media { src_in, audio: true, .. } => *src_in,
                ItemKind::Compound { seq, src_in, .. } => {
                    if depth >= 6 || p.open.contains(seq) {
                        continue;
                    }
                    *src_in
                }
                _ => continue,
            };
            let vol_anim = it.is_animated(Prop::Volume);
            if it.muted || (it.volume <= 0.0 && !vol_anim) {
                continue;
            }
            let (ta, tb, enter, xout) = xfade(tr, idx);
            let (s0, s1) = (sample_of(ta), sample_of(tb));
            let (a, b) = (start.max(s0), end.min(s1));
            if a >= b {
                continue;
            }
            let base = sample_of(it.start);
            let speed = it.speed.max(0.01);
            let src0 = sample_of(src_in) as f64;
            // posição na origem da amostra j da timeline
            let pos = |j: i64| src0 + (j - base) as f64 * speed;
            let first = pos(a).floor() as i64;
            let last = pos(b - 1).floor() as i64 + 2;
            let count = (last - first).max(1) as usize;
            let Some(buf) = fetch(p, it, first, count, src, depth) else { continue };
            let exact = (speed - 1.0).abs() < 1e-9;
            let duck = match (it.duck, top, &src.duck) {
                (Some(db), true, Some((_, d))) => Some((d, 10f32.powf(-db.abs() / 20.0))),
                _ => None,
            };
            for j in a..b {
                let o = ((j - start) * 2) as usize;
                let t_us = us_of(j);
                let tc = t_us.clamp(it.start, (it.end() - 1).max(it.start));
                let vol = if vol_anim { it.value_at(Prop::Volume, tc - it.start) } else { it.volume };
                let mut g = vol * it.fade(tc) * xfade_gain(t_us, enter, xout);
                if let Some((d, low)) = duck {
                    let k = d.amount(t_us);
                    g *= 1.0 - k * (1.0 - low);
                }
                let (l, r) = if exact {
                    let k = ((pos(j) as i64 - first).max(0) as usize).min(count - 1);
                    (buf[k * 2], buf[k * 2 + 1])
                } else {
                    let x = pos(j) - first as f64;
                    let k = (x.floor().max(0.0) as usize).min(count - 1);
                    let k1 = (k + 1).min(count - 1);
                    let f = (x - x.floor()) as f32;
                    (buf[k * 2] * (1.0 - f) + buf[k1 * 2] * f, buf[k * 2 + 1] * (1.0 - f) + buf[k1 * 2 + 1] * f)
                };
                out[o] += l * g;
                out[o + 1] += r * g;
            }
            src.buf = buf;
        }
    }
}

/// Amostras da origem do item a partir de `first` (pode ser negativa: silêncio).
fn fetch(p: &Project, it: &Item, first: i64, count: usize, src: &mut AudioSources, depth: u32) -> Option<Vec<f32>> {
    let mut buf = std::mem::take(&mut src.buf);
    buf.clear();
    buf.resize(count * 2, 0.0);
    let skip = (-first).clamp(0, count as i64) as usize;
    let from = first.max(0);
    match &it.kind {
        ItemKind::Compound { seq, .. } => {
            let tracks = p.seq_tracks(*seq)?;
            let mut tmp = vec![0f32; (count - skip) * 2];
            mix_tracks(p, tracks, from, &mut tmp, src, depth + 1, false);
            buf[skip * 2..].copy_from_slice(&tmp);
        }
        ItemKind::Media { asset, .. } => {
            let ast = p.asset(*asset)?;
            if !ast.has_audio || ast.missing || src.failed.contains_key(asset) {
                src.buf = buf;
                return None;
            }
            let path = ast.path.clone();
            let dn = it.denoise.clamp(0.0, 1.0);
            let wet_path = if dn > 0.0 { if src.wait { audio::denoised_now(&path) } else { audio::denoised(&path) } } else { None };
            let dry = wet_path.is_none() || dn < 0.999;
            if dry {
                read(src, it.id, 0, &path, *asset, from, &mut buf[skip * 2..])?;
            }
            if let Some(wp) = wet_path {
                let mut wet = std::mem::take(&mut src.wet);
                wet.clear();
                wet.resize((count - skip) * 2, 0.0);
                if read(src, it.id, 1, &wp, *asset, from, &mut wet).is_some() {
                    for (d, w) in buf[skip * 2..].iter_mut().zip(&wet) {
                        *d = if dry { *d * (1.0 - dn) + w * dn } else { *w };
                    }
                }
                src.wet = wet;
            }
        }
        _ => return None,
    }
    Some(buf)
}

fn read(src: &mut AudioSources, id: u64, variant: u8, path: &std::path::Path, asset: u64, from: i64, out: &mut [f32]) -> Option<()> {
    let key = (id, variant);
    if src.readers.get(&key).is_some_and(|(_, p)| p != path) {
        src.readers.remove(&key);
    }
    if !src.readers.contains_key(&key) {
        match AudioReader::open(path) {
            Ok(r) => {
                src.readers.insert(key, (r, path.to_path_buf()));
            }
            Err(e) => {
                if variant == 0 {
                    src.failed.insert(asset, e);
                }
                return None;
            }
        }
    }
    src.readers.get_mut(&key)?.0.read_samples(from, out);
    Some(())
}

/// Picos e médias (RMS) de um trecho estéreo: [pico E, pico D, rms E, rms D].
pub fn levels(pcm: &[f32]) -> [f32; 4] {
    let mut v = [0f32; 4];
    let mut acc = [0f64; 2];
    for fr in pcm.chunks_exact(2) {
        for c in 0..2 {
            v[c] = v[c].max(fr[c].abs());
            acc[c] += (fr[c] as f64) * (fr[c] as f64);
        }
    }
    let n = (pcm.len() / 2).max(1) as f64;
    v[2] = (acc[0] / n).sqrt() as f32;
    v[3] = (acc[1] / n).sqrt() as f32;
    v
}
