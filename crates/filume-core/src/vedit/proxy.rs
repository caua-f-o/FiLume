//! Proxies e caches em disco do editor.
//!
//! Proxy: cópia leve (H.264 de até 1280 px, GOP de 2 s) de vídeos pesados de
//! decodificar — 4K, H.265/AV1/VP9/ProRes acima de 720p, 50/60 quadros por
//! segundo acima de 720p. É gerada em segundo plano; a prévia passa a usá-la
//! assim que fica pronta, e a exportação sempre lê o original.
//!
//! Caches: miniaturas da tira da linha do tempo e picos da forma de onda,
//! por arquivo, para abrir de novo um projeto sem decodificar tudo outra vez.
//!
//! Tudo fica em `<dados>/cache/fimotion`, identificado pelo caminho, tamanho
//! e data de modificação do arquivo (editar o arquivo invalida o cache).

use super::media::{Frame, Reader, Writer, WriterOptions};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

/// Lado maior do proxy.
const PROXY_LONG: u32 = 1280;
/// Limite do cache de miniaturas (bytes); o de proxies é `PROXY_LIMIT`.
const THUMB_LIMIT: u64 = 400 << 20;
const PROXY_LIMIT: u64 = 20 << 30;
/// Marca no nome do arquivo de um proxy ainda sendo gravado.
const MAKING: &str = "-gerando";

static PROXIES_ON: AtomicBool = AtomicBool::new(true);

/// Liga ou desliga o uso (e a geração) de proxies.
pub fn set_enabled(on: bool) {
    PROXIES_ON.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    PROXIES_ON.load(Ordering::Relaxed)
}

/// Pasta do cache do editor.
pub fn cache_dir() -> PathBuf {
    if let Ok(d) = std::env::var("FILUME_CACHE") {
        return PathBuf::from(d);
    }
    crate::data_dir().join("cache").join("fimotion")
}

/// FNV-1a de 64 bits (estável entre versões, ao contrário do `Hasher` padrão).
fn fnv(bytes: &[u8], mut h: u64) -> u64 {
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// Identidade do arquivo: caminho + tamanho + data de modificação.
pub fn file_key(path: &Path) -> Option<String> {
    let m = std::fs::metadata(path).ok()?;
    let mtime = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut h = fnv(abs.to_string_lossy().as_bytes(), 0xcbf2_9ce4_8422_2325);
    h = fnv(&m.len().to_le_bytes(), h);
    h = fnv(&mtime.to_le_bytes(), h);
    Some(format!("{h:016x}"))
}

/// Tamanho de uma pasta (bytes) e seus arquivos do mais antigo ao mais novo.
fn dir_files(dir: &Path) -> (u64, Vec<(std::time::SystemTime, u64, PathBuf)>) {
    let mut v = Vec::new();
    let mut total = 0;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if let Ok(m) = e.metadata() {
                if m.is_file() {
                    total += m.len();
                    v.push((m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len(), e.path()));
                }
            }
        }
    }
    v.sort();
    (total, v)
}

/// Apaga os arquivos mais antigos até a pasta caber em `limit`.
fn prune(dir: &Path, limit: u64) {
    let (mut total, files) = dir_files(dir);
    for (_, len, p) in files {
        if total <= limit {
            break;
        }
        if p.to_string_lossy().contains(MAKING) {
            continue;
        }
        if std::fs::remove_file(&p).is_ok() {
            total -= len;
        }
    }
}

/// Espaço usado pelo cache (bytes).
pub fn cache_size() -> u64 {
    ["proxies", "thumbs", "waves"].iter().map(|d| dir_files(&cache_dir().join(d)).0).sum()
}

/// Apaga o cache inteiro (proxies sendo gerados continuam).
pub fn clear_cache() {
    for d in ["thumbs", "waves"] {
        let _ = std::fs::remove_dir_all(cache_dir().join(d));
    }
    if let Ok(rd) = std::fs::read_dir(cache_dir().join("proxies")) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|e| e == "mp4") && !p.to_string_lossy().contains(MAKING) {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    if let Some(r) = REG.get() {
        let mut g = r.0.lock().unwrap();
        g.states.retain(|_, s| matches!(s, State::Queued | State::Making(_)));
    }
}

// ------------------------------------------------------------ proxies

/// Situação do proxy de um arquivo.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Leve o bastante: usa o original.
    NotNeeded,
    Queued,
    /// Gerando (0..1).
    Making(f32),
    Ready(PathBuf),
    Failed(String),
}

#[derive(Default)]
struct Reg {
    states: HashMap<PathBuf, State>,
    queue: VecDeque<PathBuf>,
    cancel: Option<PathBuf>,
    worker: bool,
}

static REG: OnceLock<Arc<(Mutex<Reg>, Condvar)>> = OnceLock::new();

fn reg() -> &'static Arc<(Mutex<Reg>, Condvar)> {
    REG.get_or_init(|| Arc::new((Mutex::new(Reg::default()), Condvar::new())))
}

/// Precisa de proxy? (pela informação do arquivo)
pub fn heavy(w: u32, h: u32, fps: f64, codec: i32) -> bool {
    let long = w.max(h);
    long > 2200 || (long > 1300 && (matches!(codec, 2..=5) || fps > 50.0))
}

fn proxy_path(key: &str) -> PathBuf {
    cache_dir().join("proxies").join(format!("{key}.mp4"))
}

/// Situação atual (sem pedir nada).
pub fn state(path: &Path) -> Option<State> {
    reg().0.lock().unwrap().states.get(path).cloned()
}

/// Proxy pronto para a prévia, se houver (e se os proxies estiverem ligados).
pub fn ready(path: &Path) -> Option<PathBuf> {
    if !enabled() {
        return None;
    }
    match reg().0.lock().unwrap().states.get(path) {
        Some(State::Ready(p)) => Some(p.clone()),
        _ => None,
    }
}

/// Pede o proxy de um vídeo (gera em segundo plano se for pesado).
/// `wake` é chamado quando a situação muda (para redesenhar a interface).
pub fn request(path: &Path, wake: impl Fn() + Send + Sync + 'static) {
    if !enabled() {
        return;
    }
    let r = reg();
    let mut g = r.0.lock().unwrap();
    if g.states.contains_key(path) {
        return;
    }
    g.states.insert(path.to_path_buf(), State::Queued);
    g.queue.push_back(path.to_path_buf());
    if !g.worker {
        g.worker = true;
        let r2 = r.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        std::thread::Builder::new()
            .name("fimotion-proxy".into())
            .spawn(move || worker(r2, wake))
            .ok();
    }
    r.1.notify_one();
}

/// Para de gerar (e esquece) o proxy deste arquivo.
pub fn cancel(path: &Path) {
    let r = reg();
    let mut g = r.0.lock().unwrap();
    g.queue.retain(|p| p != path);
    if matches!(g.states.get(path), Some(State::Making(_))) {
        g.cancel = Some(path.to_path_buf());
    }
    g.states.remove(path);
}

/// Quantos estão na fila ou sendo gerados, e o progresso do atual.
pub fn busy() -> (usize, Option<f32>) {
    let g = reg().0.lock().unwrap();
    let mut n = 0;
    let mut cur = None;
    for s in g.states.values() {
        match s {
            State::Queued => n += 1,
            State::Making(p) => {
                n += 1;
                cur = Some(*p);
            }
            _ => {}
        }
    }
    (n, cur)
}

/// Quantos proxies prontos.
pub fn ready_count() -> usize {
    reg().0.lock().unwrap().states.values().filter(|s| matches!(s, State::Ready(_))).count()
}

fn set(r: &(Mutex<Reg>, Condvar), path: &Path, s: State) {
    let mut g = r.0.lock().unwrap();
    // cancelado enquanto isso: não volta
    if g.states.contains_key(path) {
        g.states.insert(path.to_path_buf(), s);
    }
}

fn worker(r: Arc<(Mutex<Reg>, Condvar)>, wake: Arc<dyn Fn() + Send + Sync>) {
    loop {
        let path = {
            let mut g = r.0.lock().unwrap();
            loop {
                if let Some(p) = g.queue.pop_front() {
                    break p;
                }
                g = r.1.wait(g).unwrap();
            }
        };
        let st = make(&r, &path, &*wake);
        set(&r, &path, st);
        wake();
    }
}

/// Gera o proxy (ou descobre que não precisa / já existe).
fn make(r: &(Mutex<Reg>, Condvar), path: &Path, wake: &dyn Fn()) -> State {
    let Some(key) = file_key(path) else { return State::Failed("arquivo não encontrado".into()) };
    let out = proxy_path(&key);
    let mut rd = match Reader::open(path) {
        Ok(rd) => rd,
        Err(e) => return State::Failed(e),
    };
    let i = rd.info;
    if !i.has_video || !heavy(i.width, i.height, i.fps, i.codec) {
        return State::NotNeeded;
    }
    if out.exists() {
        // já feito numa sessão anterior: marca como usado (o mais antigo sai primeiro)
        if let Ok(f) = std::fs::File::options().append(true).open(&out) {
            let _ = f.set_modified(std::time::SystemTime::now());
        }
        return State::Ready(out);
    }
    let _ = std::fs::create_dir_all(out.parent().unwrap());
    prune(out.parent().unwrap(), PROXY_LIMIT);
    let k = PROXY_LONG as f32 / i.width.max(i.height).max(1) as f32;
    let even = |v: f32| ((v.round() as u32).max(2) / 2 * 2).max(2);
    let (w, h) = (even(i.width as f32 * k), even(i.height as f32 * k));
    // quadros por segundo: o do arquivo, até 60 (racional com base 1001 para NTSC)
    let fps = if i.fps > 1.0 && i.fps <= 240.0 { i.fps.min(60.0) } else { 30.0 };
    let (num, den) = if (fps * 1.001 - (fps * 1.001).round()).abs() < 0.01 {
        ((fps * 1001.0 / 1000.0).round() as u32 * 1000, 1001)
    } else {
        (fps.round().max(1.0) as u32, 1)
    };
    let tmp = out.with_file_name(format!("{key}{MAKING}.mp4"));
    let mut wr = match Writer::create(
        &tmp,
        &WriterOptions { width: w, height: h, fps_num: num, fps_den: den, hevc: false, crf: 24, speed: 0, audio_kbps: 0, chapters: Vec::new(), max_kbps: 0, denoise: 0 },
    ) {
        Ok(w) => w,
        Err(e) => return State::Failed(e),
    };
    let dur = i.duration_us.max(1);
    let frames = ((dur as f64) * num as f64 / (1e6 * den as f64)).ceil().max(1.0) as i64;
    let mut last = Frame::filled(w, h, [0, 0, 0, 255]);
    let mut shown = -1i64;
    for n in 0..frames {
        {
            let g = r.0.lock().unwrap();
            if g.cancel.as_deref() == Some(path) || !g.states.contains_key(path) || !enabled() {
                drop(g);
                drop(wr);
                let _ = std::fs::remove_file(&tmp);
                r.0.lock().unwrap().cancel = None;
                return State::Failed("cancelado".into());
            }
        }
        let t = ((n as f64) * 1e6 * den as f64 / num as f64).round() as i64;
        if let Ok((f, _)) = rd.frame(t.min(dur - 1) + 500, w, h, false) {
            if f.w == w && f.h == h {
                last = f;
            } else if f.w > 0 && f.h > 0 {
                // proporção arredondada: centraliza num quadro preto
                let mut c = Frame::filled(w, h, [0, 0, 0, 255]);
                let (ox, oy) = ((w.saturating_sub(f.w)) / 2, (h.saturating_sub(f.h)) / 2);
                for y in 0..f.h.min(h) {
                    let s = (y * f.w * 4) as usize;
                    let d = (((y + oy) * w + ox) * 4) as usize;
                    let n = (f.w.min(w) * 4) as usize;
                    c.px[d..d + n].copy_from_slice(&f.px[s..s + n]);
                }
                last = c;
            }
        }
        if let Err(e) = wr.video(&last.px) {
            drop(wr);
            let _ = std::fs::remove_file(&tmp);
            return State::Failed(e);
        }
        let pct = (n * 100 / frames) as i64;
        if pct != shown {
            shown = pct;
            set(r, path, State::Making(n as f32 / frames as f32));
            wake();
        }
    }
    if let Err(e) = wr.finish() {
        let _ = std::fs::remove_file(&tmp);
        return State::Failed(e);
    }
    match std::fs::rename(&tmp, &out) {
        Ok(()) => State::Ready(out),
        Err(e) => State::Failed(e.to_string()),
    }
}

// ------------------------------------------------------------ miniaturas

/// Miniaturas guardadas de um arquivo: `t → quadro`, num arquivo só
/// (registros `t:i64 w:u16 h:u16 rgba`), lido de uma vez e acrescentado.
pub struct ThumbPack {
    file: Option<PathBuf>,
    frames: HashMap<i64, Arc<Frame>>,
}

impl ThumbPack {
    /// Abre (ou começa) o pacote de miniaturas de altura `h` do arquivo.
    pub fn open(path: &Path, h: u32) -> ThumbPack {
        let file = file_key(path).map(|k| cache_dir().join("thumbs").join(format!("{k}-{h}.bin")));
        let mut frames = HashMap::new();
        if let Some(f) = &file {
            if let Ok(data) = std::fs::read(f) {
                let mut i = 0;
                while i + 12 <= data.len() {
                    let t = i64::from_le_bytes(data[i..i + 8].try_into().unwrap());
                    let w = u16::from_le_bytes([data[i + 8], data[i + 9]]) as u32;
                    let hh = u16::from_le_bytes([data[i + 10], data[i + 11]]) as u32;
                    let n = (w * hh * 4) as usize;
                    if w == 0 || hh == 0 || i + 12 + n > data.len() {
                        break;
                    }
                    frames.insert(t, Arc::new(Frame { w, h: hh, px: data[i + 12..i + 12 + n].to_vec() }));
                    i += 12 + n;
                }
            }
        }
        ThumbPack { file, frames }
    }

    pub fn get(&self, t: i64) -> Option<Arc<Frame>> {
        self.frames.get(&t).cloned()
    }

    pub fn put(&mut self, t: i64, f: &Frame) {
        if f.w == 0 || f.h == 0 || f.w > 65535 || f.h > 65535 || self.frames.contains_key(&t) {
            return;
        }
        self.frames.insert(t, Arc::new(f.clone()));
        let Some(file) = &self.file else { return };
        let _ = std::fs::create_dir_all(file.parent().unwrap());
        let new = !file.exists();
        if let Ok(mut fh) = std::fs::File::options().create(true).append(true).open(file) {
            use std::io::Write;
            let mut rec = Vec::with_capacity(12 + f.px.len());
            rec.extend_from_slice(&t.to_le_bytes());
            rec.extend_from_slice(&(f.w as u16).to_le_bytes());
            rec.extend_from_slice(&(f.h as u16).to_le_bytes());
            rec.extend_from_slice(&f.px);
            let _ = fh.write_all(&rec);
        }
        if new {
            prune(file.parent().unwrap(), THUMB_LIMIT);
        }
    }
}

/// Picos da forma de onda guardados.
pub fn wave_get(path: &Path) -> Option<Vec<u8>> {
    let k = file_key(path)?;
    std::fs::read(cache_dir().join("waves").join(format!("{k}.bin"))).ok()
}

pub fn wave_put(path: &Path, peaks: &[u8]) {
    let Some(k) = file_key(path) else { return };
    let dir = cache_dir().join("waves");
    let _ = std::fs::create_dir_all(&dir);
    let tmp = dir.join(format!("{k}.part"));
    if std::fs::write(&tmp, peaks).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(format!("{k}.bin")));
    }
    prune(&dir, THUMB_LIMIT / 4);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heavy_rules() {
        assert!(heavy(3840, 2160, 30.0, 1));
        assert!(heavy(1920, 1080, 30.0, 2)); // H.265 1080p
        assert!(heavy(1920, 1080, 59.94, 1)); // 60 qps
        assert!(!heavy(1920, 1080, 30.0, 1)); // H.264 1080p30 decodifica bem
        assert!(!heavy(1280, 720, 60.0, 2));
        assert!(heavy(2160, 3840, 30.0, 1)); // 4K em pé
    }

    #[test]
    fn thumb_pack_round_trip() {
        let dir = std::env::temp_dir().join(format!("filume-cache-{}", std::process::id()));
        std::env::set_var("FILUME_CACHE", &dir);
        let src = dir.join("video.bin");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&src, b"abc").unwrap();
        let mut p = ThumbPack::open(&src, 64);
        assert!(p.get(0).is_none());
        let f = Frame::filled(3, 2, [1, 2, 3, 4]);
        p.put(0, &f);
        p.put(500_000, &Frame::filled(2, 2, [9, 9, 9, 9]));
        let q = ThumbPack::open(&src, 64);
        assert_eq!(q.get(0).unwrap().px, f.px);
        assert_eq!(q.get(500_000).unwrap().w, 2);
        // outra altura é outro pacote
        assert!(ThumbPack::open(&src, 32).get(0).is_none());
        wave_put(&src, &[1, 2, 3]);
        assert_eq!(wave_get(&src).unwrap(), vec![1, 2, 3]);
        // mudar o arquivo invalida
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&src, b"abcd").unwrap();
        assert!(ThumbPack::open(&src, 64).get(0).is_none());
        assert!(wave_get(&src).is_none());
        assert!(cache_size() > 0);
        clear_cache();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
