//! Análise e tratamento de áudio do editor (F6):
//! - sonoridade (LUFS, ITU-R BS.1770-4 com portas) de cada arquivo, guardada
//!   em cache como potência ponderada K a cada 10 ms;
//! - trechos com som (para o ducking e para achar silêncios);
//! - redução de ruído (RNNoise, via `nnnoiseless`) numa cópia WAV em cache.
//!
//! Tudo roda numa fila em segundo plano; a prévia usa o que já ficou pronto e
//! a exportação espera (versões `*_now`).

use super::media::{AudioReader, RATE};
use super::project::{ItemKind, Project};
use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

/// Amostras por bloco de análise (10 ms).
pub const BIN: usize = (RATE / 100) as usize;

/// Potência ponderada K média (soma dos canais) a cada 10 ms.
#[derive(Clone, Debug, Default)]
pub struct Analysis {
    pub power: Vec<f32>,
}

/// Sonoridade em LUFS a partir de uma potência média.
pub fn lufs_of(power: f64) -> f64 {
    if power <= 0.0 {
        -120.0
    } else {
        -0.691 + 10.0 * power.log10()
    }
}

impl Analysis {
    /// Sonoridade integrada (LUFS) dos blocos [a, b) de 10 ms, com as portas
    /// absoluta (-70) e relativa (-10 LU) da norma. `None` se só há silêncio.
    pub fn integrated(&self, a: usize, b: usize) -> Option<f64> {
        integrated(&self.power[a.min(self.power.len())..b.min(self.power.len())])
    }

    /// Nível (LUFS de curto prazo, janela de 100 ms) no bloco `i`.
    pub fn level(&self, i: usize) -> f64 {
        let a = i.saturating_sub(5);
        let b = (i + 5).min(self.power.len());
        if a >= b {
            return -120.0;
        }
        lufs_of(self.power[a..b].iter().map(|&x| x as f64).sum::<f64>() / (b - a) as f64)
    }
}

/// Sonoridade integrada de potências a cada 10 ms (blocos de 400 ms, passo 100 ms).
pub fn integrated(bins: &[f32]) -> Option<f64> {
    if bins.len() < 40 {
        if bins.is_empty() {
            return None;
        }
        let m = bins.iter().map(|&x| x as f64).sum::<f64>() / bins.len() as f64;
        return (lufs_of(m) > -70.0).then(|| lufs_of(m));
    }
    let mut blocks = Vec::new();
    let mut i = 0;
    while i + 40 <= bins.len() {
        blocks.push(bins[i..i + 40].iter().map(|&x| x as f64).sum::<f64>() / 40.0);
        i += 10;
    }
    let abs: Vec<f64> = blocks.into_iter().filter(|&z| lufs_of(z) > -70.0).collect();
    if abs.is_empty() {
        return None;
    }
    let rel = lufs_of(abs.iter().sum::<f64>() / abs.len() as f64) - 10.0;
    let gated: Vec<f64> = abs.into_iter().filter(|&z| lufs_of(z) > rel).collect();
    if gated.is_empty() {
        return None;
    }
    Some(lufs_of(gated.iter().sum::<f64>() / gated.len() as f64))
}

/// Filtro de ponderação K (pré-filtro + passa-altas RLB) a 48 kHz.
#[derive(Clone, Default)]
pub struct KWeight {
    s1: [f64; 4],
    s2: [f64; 4],
}

impl KWeight {
    #[inline]
    pub fn run(&mut self, x: f64) -> f64 {
        const B1: [f64; 3] = [1.535_124_859_586_97, -2.691_696_189_406_38, 1.198_392_810_852_85];
        const A1: [f64; 2] = [-1.690_659_293_182_41, 0.732_480_774_215_85];
        const B2: [f64; 3] = [1.0, -2.0, 1.0];
        const A2: [f64; 2] = [-1.990_047_454_833_98, 0.990_072_250_366_21];
        let y1 = B1[0] * x + B1[1] * self.s1[0] + B1[2] * self.s1[1] - A1[0] * self.s1[2] - A1[1] * self.s1[3];
        self.s1 = [x, self.s1[0], y1, self.s1[2]];
        let y2 = B2[0] * y1 + B2[1] * self.s2[0] + B2[2] * self.s2[1] - A2[0] * self.s2[2] - A2[1] * self.s2[3];
        self.s2 = [y1, self.s2[0], y2, self.s2[2]];
        y2
    }
}

/// Acumula PCM estéreo e devolve a potência ponderada K por bloco de 10 ms.
#[derive(Clone, Default)]
pub struct Meter {
    k: [KWeight; 2],
    acc: f64,
    n: usize,
    pub bins: Vec<f32>,
}

impl Meter {
    pub fn push(&mut self, pcm: &[f32]) {
        for fr in pcm.chunks_exact(2) {
            let l = self.k[0].run(fr[0] as f64);
            let r = self.k[1].run(fr[1] as f64);
            self.acc += l * l + r * r;
            self.n += 1;
            if self.n == BIN {
                self.bins.push((self.acc / BIN as f64) as f32);
                self.acc = 0.0;
                self.n = 0;
            }
        }
    }
    pub fn lufs(&self) -> Option<f64> {
        integrated(&self.bins)
    }
}

// ------------------------------------------------------------------ fila

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Job {
    Analyze,
    Denoise,
}

#[derive(Default)]
struct Reg {
    analyses: HashMap<PathBuf, Option<Arc<Analysis>>>,
    denoised: HashMap<PathBuf, Option<PathBuf>>,
    queue: Vec<(PathBuf, Job)>,
    busy: HashSet<(PathBuf, Job)>,
    /// (arquivo, fração) do que está sendo feito agora.
    current: Option<(PathBuf, Job, f32)>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

static REG: OnceLock<(Mutex<Reg>, Condvar)> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);

fn reg() -> &'static (Mutex<Reg>, Condvar) {
    REG.get_or_init(|| (Mutex::new(Reg::default()), Condvar::new()))
}

/// Função chamada quando algo fica pronto (redesenhar a interface).
pub fn set_wake(f: impl Fn() + Send + Sync + 'static) {
    reg().0.lock().unwrap().wake = Some(Arc::new(f));
}

fn worker() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::Builder::new()
        .name("audio-analise".into())
        .spawn(|| loop {
            let (path, job) = {
                let (m, cv) = reg();
                let mut g = m.lock().unwrap();
                while g.queue.is_empty() {
                    g = cv.wait(g).unwrap();
                }
                let j = g.queue.remove(0);
                g.current = Some((j.0.clone(), j.1, 0.0));
                j
            };
            let progress = |f: f32| {
                if let Some(c) = reg().0.lock().unwrap().current.as_mut() {
                    c.2 = f;
                }
            };
            match job {
                Job::Analyze => {
                    let a = analyze_file(&path, progress).map(Arc::new);
                    let mut g = reg().0.lock().unwrap();
                    g.analyses.insert(path.clone(), a);
                }
                Job::Denoise => {
                    let d = denoise_file(&path, progress);
                    let mut g = reg().0.lock().unwrap();
                    g.denoised.insert(path.clone(), d);
                }
            }
            let wake = {
                let mut g = reg().0.lock().unwrap();
                g.busy.remove(&(path, job));
                g.current = None;
                g.wake.clone()
            };
            if let Some(w) = wake {
                w();
            }
        })
        .ok();
}

fn enqueue(path: &Path, job: Job) {
    let (m, cv) = reg();
    let mut g = m.lock().unwrap();
    let key = (path.to_path_buf(), job);
    if g.busy.contains(&key) {
        return;
    }
    g.busy.insert(key.clone());
    g.queue.push(key);
    cv.notify_one();
    drop(g);
    worker();
}

/// Há análise ou redução de ruído em andamento? (arquivo, é redução, fração)
pub fn working() -> Option<(PathBuf, bool, f32)> {
    let g = reg().0.lock().unwrap();
    g.current.as_ref().map(|(p, j, f)| (p.clone(), *j == Job::Denoise, *f)).or_else(|| g.queue.first().map(|(p, j)| (p.clone(), *j == Job::Denoise, 0.0)))
}

/// Análise pronta do arquivo; se não houver, pede (em segundo plano).
pub fn analysis(path: &Path) -> Option<Arc<Analysis>> {
    {
        let g = reg().0.lock().unwrap();
        if let Some(a) = g.analyses.get(path) {
            return a.clone();
        }
    }
    if let Some(a) = load_analysis(path) {
        let a = Arc::new(a);
        reg().0.lock().unwrap().analyses.insert(path.to_path_buf(), Some(a.clone()));
        return Some(a);
    }
    enqueue(path, Job::Analyze);
    None
}

/// Análise do arquivo, fazendo agora se preciso (exportação, testes).
pub fn analysis_now(path: &Path) -> Option<Arc<Analysis>> {
    if let Some(a) = reg().0.lock().unwrap().analyses.get(path) {
        return a.clone();
    }
    let a = load_analysis(path).or_else(|| analyze_file(path, |_| {})).map(Arc::new);
    reg().0.lock().unwrap().analyses.insert(path.to_path_buf(), a.clone());
    a
}

/// Cópia sem ruído pronta; se não houver, pede.
pub fn denoised(path: &Path) -> Option<PathBuf> {
    {
        let g = reg().0.lock().unwrap();
        if let Some(d) = g.denoised.get(path) {
            return d.clone();
        }
    }
    if let Some(f) = denoise_cache(path).filter(|f| f.is_file()) {
        reg().0.lock().unwrap().denoised.insert(path.to_path_buf(), Some(f.clone()));
        return Some(f);
    }
    enqueue(path, Job::Denoise);
    None
}

/// Cópia sem ruído, fazendo agora se preciso.
pub fn denoised_now(path: &Path) -> Option<PathBuf> {
    if let Some(d) = reg().0.lock().unwrap().denoised.get(path) {
        return d.clone();
    }
    let d = denoise_cache(path).filter(|f| f.is_file()).or_else(|| denoise_file(path, |_| {}));
    reg().0.lock().unwrap().denoised.insert(path.to_path_buf(), d.clone());
    d
}

// ------------------------------------------------------------------ análise

fn cache_dir() -> PathBuf {
    super::proxy::cache_dir().join("audio")
}

fn analysis_cache(path: &Path) -> Option<PathBuf> {
    Some(cache_dir().join(format!("{}.k10", super::proxy::file_key(path)?)))
}

fn denoise_cache(path: &Path) -> Option<PathBuf> {
    Some(cache_dir().join(format!("{}-semruido.wav", super::proxy::file_key(path)?)))
}

fn load_analysis(path: &Path) -> Option<Analysis> {
    let b = std::fs::read(analysis_cache(path)?).ok()?;
    if b.len() % 4 != 0 {
        return None;
    }
    Some(Analysis { power: b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect() })
}

/// Lê o arquivo inteiro e mede a potência ponderada K a cada 10 ms.
fn analyze_file(path: &Path, mut progress: impl FnMut(f32)) -> Option<Analysis> {
    let mut r = AudioReader::open(path).ok()?;
    let total = super::mix::sample_of(r.duration_us).max(1);
    let mut m = Meter::default();
    let mut buf = vec![0f32; 48_000 * 2];
    let mut pos = 0i64;
    while pos < total {
        let n = r.read_samples(pos, &mut buf);
        if n == 0 {
            break;
        }
        let n = n.min((total - pos) as usize);
        m.push(&buf[..n * 2]);
        pos += n as i64;
        progress(pos as f32 / total as f32);
    }
    let a = Analysis { power: m.bins };
    if let Some(f) = analysis_cache(path) {
        let _ = std::fs::create_dir_all(cache_dir());
        let bytes: Vec<u8> = a.power.iter().flat_map(|x| x.to_le_bytes()).collect();
        let tmp = f.with_extension("tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &f);
        }
    }
    Some(a)
}

/// Passa o RNNoise no arquivo inteiro (cada canal) e grava um WAV float.
fn denoise_file(path: &Path, mut progress: impl FnMut(f32)) -> Option<PathBuf> {
    use nnnoiseless::DenoiseState;
    let out = denoise_cache(path)?;
    let mut r = AudioReader::open(path).ok()?;
    let total = super::mix::sample_of(r.duration_us).max(1);
    let _ = std::fs::create_dir_all(cache_dir());
    let tmp = out.with_extension("tmp");
    let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp).ok()?);
    let data_len = (total as u64 * 8).min(u32::MAX as u64 - 64) as u32;
    let header = wav_header(data_len);
    f.write_all(&header).ok()?;
    let mut st = [DenoiseState::new(), DenoiseState::new()];
    const F: usize = DenoiseState::FRAME_SIZE;
    let mut buf = vec![0f32; F * 2 * 100];
    let (mut inp, mut outp) = ([vec![0f32; F], vec![0f32; F]], [vec![0f32; F], vec![0f32; F]]);
    let mut pos = 0i64;
    let mut first = true;
    let mut written = 0u64;
    while pos < total {
        let want = ((total - pos) as usize).min(buf.len() / 2);
        let n = r.read_samples(pos, &mut buf[..want.div_ceil(F) * F * 2]);
        if n == 0 {
            break;
        }
        let n = n.min(want);
        // completa o último quadro com silêncio
        let frames = n.div_ceil(F);
        for x in &mut buf[n * 2..frames * F * 2] {
            *x = 0.0;
        }
        let mut bytes = Vec::with_capacity(n * 8);
        for k in 0..frames {
            for c in 0..2 {
                for i in 0..F {
                    inp[c][i] = buf[(k * F + i) * 2 + c] * 32768.0;
                }
                st[c].process_frame(&mut outp[c], &inp[c]);
            }
            // o primeiro quadro sai com ruído de partida do modelo: descarta
            let take = (n - k * F).min(F);
            for i in 0..take {
                for c in 0..2 {
                    let v = if first { 0.0 } else { (outp[c][i] / 32768.0).clamp(-1.0, 1.0) };
                    bytes.extend_from_slice(&v.to_le_bytes());
                }
            }
            first = false;
        }
        f.write_all(&bytes).ok()?;
        written += bytes.len() as u64;
        pos += n as i64;
        progress(pos as f32 / total as f32);
    }
    f.flush().ok()?;
    drop(f);
    // corrige o tamanho real no cabeçalho
    if written as u32 != data_len {
        use std::io::{Seek, SeekFrom};
        let mut fh = std::fs::OpenOptions::new().write(true).open(&tmp).ok()?;
        fh.write_all(&wav_header(written.min(u32::MAX as u64 - 64) as u32)).ok()?;
        let _ = fh.seek(SeekFrom::End(0));
    }
    std::fs::rename(&tmp, &out).ok()?;
    Some(out)
}

fn wav_header(data: u32) -> Vec<u8> {
    let mut h = Vec::with_capacity(44);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(36 + data).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    h.extend_from_slice(&2u16.to_le_bytes());
    h.extend_from_slice(&(RATE as u32).to_le_bytes());
    h.extend_from_slice(&(RATE as u32 * 8).to_le_bytes());
    h.extend_from_slice(&8u16.to_le_bytes());
    h.extend_from_slice(&32u16.to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&data.to_le_bytes());
    h
}

// ------------------------------------------------------------------ timeline

/// Sonoridade (LUFS) do trecho que o item usa do arquivo, sem o volume dele.
pub fn item_lufs(p: &Project, id: u64, wait: bool) -> Option<f64> {
    let it = p.item(id)?;
    let ItemKind::Media { asset, src_in, src_out, .. } = it.kind else { return None };
    let a = p.asset(asset)?;
    let an = if wait { analysis_now(&a.path) } else { analysis(&a.path) }?;
    an.integrated((src_in / 10_000) as usize, (src_out / 10_000) as usize)
}

/// Volume (multiplicador) para o item soar em `target` LUFS.
pub fn normalize_gain(lufs: f64, target: f64) -> f32 {
    (10f64.powf((target - lufs) / 20.0)).clamp(0.05, 8.0) as f32
}

/// Trechos da timeline (µs) com som acima de `thr` LUFS nos itens audíveis
/// para os quais `pick` diz sim. Usa as análises prontas (`wait`: faz as que faltam).
pub fn sound_regions(p: &Project, thr: f64, wait: bool, pick: impl Fn(&super::project::Item) -> bool) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    for tr in &p.tracks {
        if tr.muted {
            continue;
        }
        for it in &tr.items {
            let ItemKind::Media { asset, src_in, src_out, audio: true, .. } = it.kind else { continue };
            if it.muted || it.volume <= 0.0 || !pick(it) {
                continue;
            }
            let Some(a) = p.asset(asset) else { continue };
            let an = if wait { analysis_now(&a.path) } else { analysis(&a.path) };
            let Some(an) = an else { continue };
            let gain_db = 20.0 * (it.volume.max(1e-4) as f64).log10();
            let sp = it.speed.max(0.01);
            let (b0, b1) = ((src_in / 10_000) as usize, ((src_out / 10_000) as usize).min(an.power.len()));
            let mut run: Option<usize> = None;
            for i in b0..=b1 {
                let on = i < b1 && an.level(i) + gain_db > thr;
                match (on, run) {
                    (true, None) => run = Some(i),
                    (false, Some(s)) => {
                        let to_t = |bin: usize| it.start + (((bin as i64 * 10_000) - src_in) as f64 / sp).round() as i64;
                        out.push((to_t(s).max(it.start), to_t(i).min(it.end())));
                        run = None;
                    }
                    _ => {}
                }
            }
        }
    }
    super::transcript::merge(out, 0)
}

/// Trechos de silêncio da timeline (abaixo de `thr` LUFS por pelo menos
/// `min_len`), já encolhidos por `keep` de cada lado (respiro). Sem `wait`,
/// usa só as análises prontas (as que faltam são pedidas em segundo plano).
pub fn silences(p: &Project, thr: f64, min_len: i64, keep: i64, wait: bool) -> Vec<(i64, i64)> {
    let sound = super::transcript::merge(sound_regions(p, thr, wait, |_| true), 120_000);
    let end = p.duration();
    let mut gaps = Vec::new();
    let mut t = 0;
    for (a, b) in sound.iter().copied().chain(std::iter::once((end, end))) {
        if a - t >= min_len {
            let (s, e) = (if t == 0 { 0 } else { t + keep }, if a >= end { end } else { a - keep });
            if e - s >= 50_000 {
                gaps.push((s, e));
            }
        }
        t = t.max(b);
    }
    gaps
}

/// Curva do ducking: regiões de fala (de outros itens) já com ataque e
/// soltura, e o ganho num instante.
#[derive(Clone, Debug, Default)]
pub struct Duck {
    pub voice: Vec<(i64, i64)>,
}

pub const DUCK_ATTACK: i64 = 150_000;
pub const DUCK_RELEASE: i64 = 450_000;

impl Duck {
    /// Fala de todos os itens audíveis que não abaixam sozinhos.
    pub fn of(p: &Project, wait: bool) -> Duck {
        // fala: acima de -40 LUFS, juntando pausas curtas (respiração)
        Duck { voice: super::transcript::merge(sound_regions(p, -40.0, wait, |i| i.duck.is_none()), 350_000) }
    }

    /// Quanto da redução vale em `t` (0 = nada, 1 = toda).
    pub fn amount(&self, t: i64) -> f32 {
        let i = self.voice.partition_point(|r| r.1 < t - DUCK_RELEASE);
        let mut k = 0f32;
        for &(a, b) in &self.voice[i..] {
            if a > t + DUCK_ATTACK {
                break;
            }
            let v = if t >= a && t < b {
                1.0
            } else if t < a {
                1.0 - (a - t) as f32 / DUCK_ATTACK as f32
            } else {
                1.0 - (t - b) as f32 / DUCK_RELEASE as f32
            };
            k = k.max(v.clamp(0.0, 1.0));
        }
        // curva suave (sem estalo)
        k * k * (3.0 - 2.0 * k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f64, amp: f32, secs: f64) -> Vec<f32> {
        let n = (secs * RATE as f64) as usize;
        (0..n).flat_map(|i| {
            let v = (amp as f64 * (2.0 * std::f64::consts::PI * freq * i as f64 / RATE as f64).sin()) as f32;
            [v, v]
        })
        .collect()
    }

    #[test]
    fn loudness_matches_bs1770_reference() {
        // referência do BS.1770: seno de 1 kHz a 0 dBFS nos dois canais = 0 LUFS
        // (-3,01 por canal; o ganho K em 1 kHz compensa o -0,691). Então -20 dBFS = -20 LUFS.
        let amp = 10f32.powf(-20.0 / 20.0);
        let mut m = Meter::default();
        m.push(&sine(1000.0, amp, 5.0));
        let l = m.lufs().unwrap();
        assert!((l - (-20.0)).abs() < 0.1, "{l}");
        // metade da amplitude: 6 dB a menos
        let mut m2 = Meter::default();
        m2.push(&sine(1000.0, amp / 2.0, 5.0));
        assert!((m2.lufs().unwrap() - (l - 6.02)).abs() < 0.05);
        // silêncio no meio não abaixa a medida (porta)
        let mut m3 = Meter::default();
        m3.push(&sine(1000.0, amp, 3.0));
        m3.push(&vec![0.0; RATE as usize * 2 * 3]);
        m3.push(&sine(1000.0, amp, 3.0));
        let l3 = m3.lufs().unwrap();
        // só os blocos de 400 ms que pegam a borda som/silêncio puxam um pouco (como no padrão)
        assert!((l3 - l).abs() < 0.3, "{l3} {l}");
        assert!((normalize_gain(-20.0, -14.0) - 10f32.powf(6.0 / 20.0)).abs() < 1e-5);
    }

    #[test]
    fn duck_curve() {
        let d = Duck { voice: vec![(1_000_000, 2_000_000)] };
        assert_eq!(d.amount(0), 0.0);
        assert_eq!(d.amount(1_500_000), 1.0);
        assert!(d.amount(1_000_000 - DUCK_ATTACK / 2) > 0.3 && d.amount(1_000_000 - DUCK_ATTACK / 2) < 0.7);
        assert!(d.amount(2_000_000 + DUCK_RELEASE / 2) > 0.3);
        assert_eq!(d.amount(2_000_000 + DUCK_RELEASE + 1), 0.0);
    }
}
