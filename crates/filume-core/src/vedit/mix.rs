//! Mixer de áudio do editor: soma o áudio dos itens ativos (volume, entrada
//! e saída graduais, velocidade) em PCM estéreo a 48 kHz.

use super::props::Prop;
use super::media::{AudioReader, RATE};
use super::project::{ItemKind, Project};
use std::collections::HashMap;

pub struct AudioSources {
    readers: HashMap<u64, AudioReader>,
    failed: HashMap<u64, String>,
    buf: Vec<f32>,
}

impl Default for AudioSources {
    fn default() -> Self {
        AudioSources { readers: HashMap::new(), failed: HashMap::new(), buf: Vec::new() }
    }
}

impl AudioSources {
    /// Esquece leitores de itens que não existem mais.
    pub fn prune(&mut self, p: &Project) {
        self.readers.retain(|id, _| p.item(*id).is_some());
    }
    pub fn forget(&mut self, asset: u64) {
        self.failed.remove(&asset);
        self.readers.clear();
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
    let n = (out.len() / 2) as i64;
    let end = start + n;
    for tr in &p.tracks {
        if tr.muted {
            continue;
        }
        for it in &tr.items {
            let ItemKind::Media { asset, src_in, audio: true, .. } = &it.kind else { continue };
            let vol_anim = it.is_animated(Prop::Volume);
            if it.muted || (it.volume <= 0.0 && !vol_anim) {
                continue;
            }
            let (s0, s1) = (sample_of(it.start), sample_of(it.end()));
            let (a, b) = (start.max(s0), end.min(s1));
            if a >= b {
                continue;
            }
            let Some(ast) = p.asset(*asset) else { continue };
            if !ast.has_audio || ast.missing || src.failed.contains_key(asset) {
                continue;
            }
            if !src.readers.contains_key(&it.id) {
                match AudioReader::open(&ast.path) {
                    Ok(r) => {
                        src.readers.insert(it.id, r);
                    }
                    Err(e) => {
                        src.failed.insert(*asset, e);
                        continue;
                    }
                }
            }
            let speed = it.speed.max(0.01);
            let src0 = sample_of(*src_in) as f64;
            // posição na origem da amostra j da timeline
            let pos = |j: i64| src0 + (j - s0) as f64 * speed;
            let first = pos(a).floor() as i64;
            let last = pos(b - 1).floor() as i64 + 2;
            let count = (last - first).max(1) as usize;
            src.buf.resize(count * 2, 0.0);
            let reader = src.readers.get_mut(&it.id).unwrap();
            let mut buf = std::mem::take(&mut src.buf);
            reader.read_samples(first, &mut buf);
            let exact = (speed - 1.0).abs() < 1e-9;
            for j in a..b {
                let o = ((j - start) * 2) as usize;
                let t_us = us_of(j);
                let vol = if vol_anim { it.value_at(Prop::Volume, t_us - it.start) } else { it.volume };
                let g = vol * it.fade(t_us);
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
    for s in out.iter_mut() {
        *s = s.clamp(-1.0, 1.0);
    }
}
