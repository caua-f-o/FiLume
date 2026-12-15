//! Tira de miniaturas ao longo dos clipes de vídeo (um quadro por posição,
//! não a mesma imagem repetida) e forma de onda real dos áudios.
//!
//! Dois trabalhadores em segundo plano: um decodifica quadros pequenos nos
//! instantes pedidos (arredondados para um passo que depende do zoom, para
//! reaproveitar), o outro lê o som inteiro de cada arquivo uma vez e guarda
//! os picos a cada 10 ms.

use filume_core::vedit::media::{AudioReader, Reader};
use filume_core::vedit::proxy::{self, ThumbPack};
use filume_core::vedit::{Frame, SEC};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

/// Altura dos quadros da tira (px da textura).
const FRAME_H: u32 = 64;
/// Picos por segundo da forma de onda.
pub const PEAKS_PER_SEC: i64 = 100;
/// Quadros guardados (texturas pequenas).
const MAX_FRAMES: usize = 900;

type Key = (u64, i64);

#[derive(Default)]
struct Queue {
    items: Vec<(Key, PathBuf)>,
}

pub struct Strips {
    frames: HashMap<Key, Option<egui::TextureHandle>>,
    used: HashMap<Key, u64>,
    inflight: HashSet<Key>,
    queue: Option<Arc<(Mutex<Queue>, Condvar)>>,
    rx: Option<Receiver<(Key, Option<Frame>)>>,
    waves: HashMap<u64, Option<Arc<Vec<u8>>>>,
    wave_tx: Option<Sender<(u64, PathBuf)>>,
    wave_rx: Option<Receiver<(u64, Option<Vec<u8>>)>>,
    tick: u64,
}

impl Default for Strips {
    fn default() -> Self {
        Strips { frames: HashMap::new(), used: HashMap::new(), inflight: HashSet::new(), queue: None, rx: None, waves: HashMap::new(), wave_tx: None, wave_rx: None, tick: 0 }
    }
}

/// Passo (µs do arquivo) entre quadros da tira para o zoom atual: o menor
/// valor "redondo" que não repete quadro em telas próximas.
pub fn step_for(us_per_tile: f64) -> i64 {
    for s in [0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0] {
        if s * SEC as f64 >= us_per_tile * 0.9 {
            return (s * SEC as f64) as i64;
        }
    }
    600 * SEC
}

impl Strips {
    /// Começo de um quadro de interface: recebe o que ficou pronto.
    pub fn begin(&mut self, ctx: &egui::Context) {
        self.tick += 1;
        if let Some(rx) = &self.rx {
            let got: Vec<(Key, Option<Frame>)> = rx.try_iter().collect();
            for (k, f) in got {
                self.inflight.remove(&k);
                let tex = f.filter(|f| f.w > 0 && f.h > 0).map(|f| {
                    let img = egui::ColorImage::from_rgba_unmultiplied([f.w as usize, f.h as usize], &f.px);
                    ctx.load_texture(format!("strip-{}-{}", k.0, k.1), img, egui::TextureOptions::LINEAR)
                });
                self.frames.insert(k, tex);
                self.used.insert(k, self.tick);
            }
        }
        if let Some(rx) = &self.wave_rx {
            let got: Vec<(u64, Option<Vec<u8>>)> = rx.try_iter().collect();
            for (a, w) in got {
                self.waves.insert(a, w.map(Arc::new));
            }
        }
        // limpa os quadros que não aparecem há tempo
        if self.frames.len() > MAX_FRAMES {
            let mut ages: Vec<(u64, Key)> = self.used.iter().map(|(k, t)| (*t, *k)).collect();
            ages.sort();
            for (_, k) in ages.into_iter().take(self.frames.len() - MAX_FRAMES * 3 / 4) {
                self.frames.remove(&k);
                self.used.remove(&k);
            }
        }
        // pedidos velhos (fora da tela) saem da fila
        if let Some(q) = &self.queue {
            let mut g = q.0.lock().unwrap();
            if g.items.len() > 160 {
                let drop = g.items.len() - 160;
                let gone: Vec<Key> = g.items.drain(..drop).map(|(k, _)| k).collect();
                for k in gone {
                    self.inflight.remove(&k);
                }
            }
        }
    }

    /// Quadro do arquivo `asset` no instante `t` (já arredondado ao passo);
    /// pede se ainda não tem.
    pub fn frame(&mut self, ctx: &egui::Context, asset: u64, path: &PathBuf, t: i64) -> Option<&egui::TextureHandle> {
        let k = (asset, t);
        if self.frames.contains_key(&k) {
            self.used.insert(k, self.tick);
            return self.frames.get(&k).and_then(|t| t.as_ref());
        }
        if !self.inflight.contains(&k) {
            self.inflight.insert(k);
            let q = self.queue.get_or_insert_with(|| spawn_frames(ctx, &mut self.rx)).clone();
            let mut g = q.0.lock().unwrap();
            g.items.push((k, path.clone()));
            q.1.notify_one();
        }
        None
    }

    /// Picos (0..255 a cada 10 ms) do som do arquivo; pede se ainda não tem.
    pub fn wave(&mut self, ctx: &egui::Context, asset: u64, path: &PathBuf) -> Option<Arc<Vec<u8>>> {
        match self.waves.get(&asset) {
            Some(w) => w.clone(),
            None => {
                self.waves.insert(asset, None);
                if self.wave_tx.is_none() {
                    let (tx, rq) = channel::<(u64, PathBuf)>();
                    let (done, rx) = channel();
                    let c = ctx.clone();
                    std::thread::spawn(move || {
                        while let Ok((a, p)) = rq.recv() {
                            let w = peaks(&p);
                            if done.send((a, w)).is_err() {
                                return;
                            }
                            c.request_repaint();
                        }
                    });
                    self.wave_tx = Some(tx);
                    self.wave_rx = Some(rx);
                }
                if let Some(tx) = &self.wave_tx {
                    let _ = tx.send((asset, path.clone()));
                }
                None
            }
        }
    }

    /// Esquece o que há de um arquivo (trocado ou religado).
    pub fn forget(&mut self, asset: u64) {
        self.frames.retain(|k, _| k.0 != asset);
        self.used.retain(|k, _| k.0 != asset);
        self.waves.remove(&asset);
    }
}

fn spawn_frames(ctx: &egui::Context, rx_out: &mut Option<Receiver<(Key, Option<Frame>)>>) -> Arc<(Mutex<Queue>, Condvar)> {
    let q: Arc<(Mutex<Queue>, Condvar)> = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
    let (done, rx) = channel();
    *rx_out = Some(rx);
    let q2 = q.clone();
    let c = ctx.clone();
    std::thread::spawn(move || {
        let mut readers: HashMap<u64, Reader> = HashMap::new();
        // miniaturas já guardadas em disco (abrir o projeto de novo é instantâneo)
        let mut packs: HashMap<u64, ThumbPack> = HashMap::new();
        loop {
            let batch: Vec<(Key, PathBuf)> = {
                let mut g = q2.0.lock().unwrap();
                while g.items.is_empty() {
                    g = q2.1.wait(g).unwrap();
                }
                // os mais novos primeiro (o que está na tela agora), mas em
                // ordem crescente por arquivo, que é o jeito rápido de decodificar
                let n = g.items.len().min(24);
                let start = g.items.len() - n;
                let mut b: Vec<(Key, PathBuf)> = g.items.drain(start..).collect();
                b.sort_by_key(|(k, _)| *k);
                b
            };
            for (k, path) in batch {
                if packs.len() > 32 {
                    packs.clear();
                }
                let pack = packs.entry(k.0).or_insert_with(|| ThumbPack::open(&path, FRAME_H));
                if let Some(f) = pack.get(k.1) {
                    if done.send((k, Some((*f).clone()))).is_err() {
                        return;
                    }
                    c.request_repaint();
                    continue;
                }
                if !readers.contains_key(&k.0) {
                    if readers.len() > 6 {
                        readers.clear();
                    }
                    // o proxy, quando existe, decodifica bem mais rápido
                    let src = proxy::ready(&path).unwrap_or_else(|| path.clone());
                    if let Ok(r) = Reader::open(&src).or_else(|_| Reader::open(&path)) {
                        readers.insert(k.0, r);
                    }
                }
                let f = readers.get_mut(&k.0).and_then(|r| {
                    let (w, h) = (r.info.width.max(1) as f32, r.info.height.max(1) as f32);
                    let mw = ((FRAME_H as f32 * w / h).round() as u32).clamp(16, 200);
                    r.frame(k.1.max(0), mw, FRAME_H, false).ok().map(|(f, _)| f)
                });
                if let Some(f) = &f {
                    pack.put(k.1, f);
                }
                if done.send((k, f)).is_err() {
                    return;
                }
                c.request_repaint();
            }
        }
    });
    q
}

/// Lê o som inteiro e guarda o pico de cada 10 ms (0..255).
fn peaks(path: &PathBuf) -> Option<Vec<u8>> {
    if let Some(w) = proxy::wave_get(path) {
        return Some(w);
    }
    let w = read_peaks(path)?;
    proxy::wave_put(path, &w);
    Some(w)
}

fn read_peaks(path: &PathBuf) -> Option<Vec<u8>> {
    let mut a = AudioReader::open(path).ok()?;
    let total = a.duration_us.max(0) * 48 / 1000; // amostras a 48 kHz
    let per = (48_000 / PEAKS_PER_SEC) as usize;
    let mut out = Vec::with_capacity((total as usize) / per + 1);
    let mut buf = vec![0f32; 48_000 * 2];
    let mut s = 0i64;
    while s < total {
        let n = a.read_samples(s, &mut buf);
        if n == 0 {
            break;
        }
        for chunk in buf[..n * 2].chunks(per * 2) {
            let m = chunk.iter().fold(0f32, |m, v| m.max(v.abs()));
            out.push((m.clamp(0.0, 1.0).sqrt() * 255.0) as u8);
        }
        s += n as i64;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_grow_with_zoom() {
        assert_eq!(step_for(80_000.0), 100_000);
        assert_eq!(step_for(SEC as f64), SEC);
        assert_eq!(step_for(3.0 * SEC as f64), 5 * SEC);
        assert_eq!(step_for(1e12), 600 * SEC);
    }
}
