//! "Medir abertura": abre o próprio programa várias vezes, em cada modo de
//! desenho, e resume os tempos.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const ROUNDS: usize = 6;
const BIG: usize = 200 << 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    pub mode: String,
    /// Milissegundos desde o pedido de abertura.
    pub main: f64,
    pub ready: f64,
    pub shown: f64,
    pub full: f64,
    /// Trabalho por quadro ao pular pelo arquivo (mediana e pior).
    pub frame: f64,
    pub frame_max: f64,
    pub gpu: String,
}

impl Sample {
    fn encode(&self) -> String {
        format!("fitxt|{}|{}|{}|{}|{}|{}|{}|{}", self.mode, self.main, self.ready, self.shown, self.full, self.frame, self.frame_max, self.gpu.replace(['|', '\n', '\r'], " "))
    }
    fn decode(s: &str) -> Option<Sample> {
        let v: Vec<&str> = s.trim().split('|').collect();
        if v.len() != 9 || v[0] != "fitxt" {
            return None;
        }
        let n = |i: usize| v[i].parse().ok();
        Some(Sample { mode: v[1].into(), main: n(2)?, ready: n(3)?, shown: n(4)?, full: n(5)?, frame: n(6)?, frame_max: n(7)?, gpu: v[8].into() })
    }
}

/// O processo medido entrega o resultado pela saída padrão.
pub fn report(s: &Sample) {
    let mut o = std::io::stdout();
    let _ = writeln!(o, "{}", s.encode());
    let _ = o.flush();
}

pub fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    let m = v.len() / 2;
    if v.len() % 2 == 1 { v[m] } else { (v[m - 1] + v[m]) / 2.0 }
}

#[derive(Default)]
pub struct State {
    pub done: usize,
    pub total: usize,
    pub finished: bool,
    pub small: Vec<Sample>,
    pub big: Vec<Sample>,
    pub notes: Vec<String>,
}

pub struct Bench {
    pub state: Arc<Mutex<State>>,
    cancel: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub fn modes() -> &'static [&'static str] {
    if cfg!(windows) { &["opengl", "cpu", "gdi"] } else { &["opengl", "cpu"] }
}

pub fn mode_name(m: &str) -> &'static str {
    match m {
        "opengl" => "OpenGL",
        "cpu" => "Processador",
        _ => "Janela pura do Windows",
    }
}

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Sobras de uma medição interrompida à força (processo encerrado).
fn sweep() {
    let Ok(dir) = std::fs::read_dir(std::env::temp_dir()) else { return };
    for e in dir.flatten() {
        let n = e.file_name();
        let n = n.to_string_lossy();
        if n.starts_with("fitxt-") && (n.ends_with("-pequeno.txt") || n.ends_with("-grande.log")) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn make(name: &str, size: usize) -> std::io::Result<Temp> {
    let t = Temp(std::env::temp_dir().join(format!("fitxt-{}-{name}", std::process::id())));
    let mut f = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&t.0)?);
    let (mut n, mut i) = (0, 0u64);
    while n < size {
        i += 1;
        let l = format!("2026-12-22 10:{:02}:{:02} INFO linha {i}: o serviço respondeu em {} ms, sem alteração\n", i / 60 % 60, i % 60, i * 7 % 97);
        f.write_all(l.as_bytes())?;
        n += l.len();
    }
    f.flush()?;
    Ok(t)
}

fn once(exe: &Path, mode: &str, file: &Path, big: bool, cancel: &AtomicBool) -> Result<Sample, String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_nanos();
    let mut child = Command::new(exe)
        .arg(file)
        .env("FITXT_BENCH", if big { "big" } else { "small" })
        .env("FITXT_MODE", mode)
        .env("FITXT_LAUNCH", now.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let end = Instant::now() + Duration::from_secs(if big { 45 } else { 20 });
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let o = child.wait_with_output().map_err(|e| e.to_string())?;
                let s = String::from_utf8_lossy(&o.stdout);
                return s.lines().find_map(Sample::decode).ok_or_else(|| format!("não abriu ({st})"));
            }
            Ok(None) if Instant::now() > end || cancel.load(Ordering::Relaxed) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("demorou demais".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

impl Bench {
    pub fn start(ctx: egui::Context) -> Bench {
        let state = Arc::new(Mutex::new(State::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (s, c) = (state.clone(), cancel.clone());
        let worker = std::thread::spawn(move || {
            run(&s, &c, &|| ctx.request_repaint());
            s.lock().unwrap().finished = true;
            ctx.request_repaint();
        });
        Bench { state, cancel, worker: Some(worker) }
    }

    /// Ao fechar o programa: para e espera os arquivos temporários sumirem.
    pub fn stop(mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

pub fn run(state: &Mutex<State>, cancel: &AtomicBool, tick: &dyn Fn()) {
    let note = |t: String| {
        let mut s = state.lock().unwrap();
        if !s.notes.contains(&t) {
            s.notes.push(t);
        }
    };
    let gui: Vec<&str> = modes().iter().copied().filter(|m| *m != "gdi").collect();
    state.lock().unwrap().total = ROUNDS * modes().len() + 2 * gui.len();
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return note(e.to_string()),
    };
    let step = |mode: &str, file: &Path, big: bool| {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let r = once(&exe, mode, file, big, cancel);
        let mut s = state.lock().unwrap();
        s.done += 1;
        match r {
            Ok(v) if big => s.big.push(v),
            Ok(v) => s.small.push(v),
            Err(e) => {
                drop(s);
                note(format!("{}: {e}", mode_name(mode)));
            }
        }
        tick();
    };
    sweep();
    match make("pequeno.txt", 100 << 10) {
        Ok(t) => {
            // modos intercalados: uma lentidão passageira do PC não pesa num só
            for i in 0..ROUNDS {
                for k in 0..modes().len() {
                    step(modes()[(i + k) % modes().len()], &t.0, false);
                }
            }
        }
        Err(e) => note(format!("arquivo de teste: {e}")),
    }
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    match make("grande.log", BIG) {
        Ok(t) => {
            for _ in 0..2 {
                for m in &gui {
                    step(m, &t.0, true);
                }
            }
        }
        Err(e) => note(format!("arquivo de 200 MB: {e}")),
    }
}

pub struct Row {
    pub mode: String,
    pub n: usize,
    pub v: [f64; 4],
}

fn rows(all: &[Sample], f: impl Fn(&Sample) -> [f64; 4]) -> Vec<Row> {
    modes()
        .iter()
        .filter_map(|m| {
            let s: Vec<[f64; 4]> = all.iter().filter(|s| s.mode == *m).map(&f).collect();
            (!s.is_empty()).then(|| Row { mode: mode_name(m).into(), n: s.len(), v: std::array::from_fn(|i| median(&mut s.iter().map(|x| x[i]).collect::<Vec<_>>())) })
        })
        .collect()
}

pub const SMALL_COLS: [&str; 4] = ["Programa começou", "Janela pronta", "Texto na tela", "Pior caso"];
pub const BIG_COLS: [&str; 4] = ["Texto na tela", "Arquivo todo", "Por quadro", "Pior quadro"];

impl State {
    pub fn small_rows(&self) -> Vec<Row> {
        let mut r = rows(&self.small, |s| [s.main, s.ready, s.shown, s.shown]);
        for row in &mut r {
            row.v[3] = self.small.iter().filter(|s| mode_name(&s.mode) == row.mode).map(|s| s.shown).fold(0.0, f64::max);
        }
        r
    }
    pub fn big_rows(&self) -> Vec<Row> {
        rows(&self.big, |s| [s.shown, s.full, s.frame, s.frame_max])
    }
    pub fn report(&self) -> String {
        let mut o = format!("FiTXT {} · medida de abertura (T0b)\nSistema: {}\n", env!("CARGO_PKG_VERSION"), crate::system());
        let mut gpus: Vec<String> = self.small.iter().filter(|s| !s.gpu.is_empty()).map(|s| format!("{}: {}", mode_name(&s.mode), s.gpu)).collect();
        gpus.extend(self.big.iter().map(|s| format!("{}: {}", mode_name(&s.mode), s.gpu)));
        gpus.sort();
        gpus.dedup();
        for g in gpus {
            o += &format!("{g}\n");
        }
        for (t, cols, rows) in [("Arquivo de 100 KB, programa fechado (ms, mediana)", SMALL_COLS, self.small_rows()), ("Arquivo de 200 MB (ms, mediana)", BIG_COLS, self.big_rows())] {
            o += &format!("\n{t}\n");
            for r in rows {
                o += &format!("  {} ({}x):", r.mode, r.n);
                for (c, v) in cols.iter().zip(r.v) {
                    o += &format!(" {} {};", c.to_lowercase(), crate::num(v));
                }
                o.pop();
                o.push('\n');
            }
        }
        for n in &self.notes {
            o += &format!("\nAviso: {n}\n");
        }
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_round_trip_and_median() {
        let s = Sample { mode: "cpu".into(), main: 1.5, ready: 20.0, shown: 33.25, full: 0.0, frame: 1.0, frame_max: 2.0, gpu: "GPU X".into() };
        assert_eq!(Sample::decode(&s.encode()), Some(s));
        assert_eq!(Sample::decode("qualquer coisa"), None);
        assert_eq!(median(&mut [3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&mut [4.0, 1.0, 2.0, 3.0]), 2.5);
    }
}
