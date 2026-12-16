//! Driver eSCL nativo contra um scanner eSCL de teste (tests/escl_server.py):
//! páginas chegam uma a uma, JPEG sem recompressão, alimentador vazio/preso,
//! trabalho sempre fechado (DELETE) — sem isso o alimentador não puxa na
//! próxima vez —, vidro seguido de alimentador e scanner ocupado no POST.
//! Precisa de python3 + Pillow; sem eles o teste é pulado.
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::atomic::AtomicI32;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use filume_core::scan::{self, Event, Request, ScannedPage};

static ONE: Mutex<()> = Mutex::new(());

struct Server {
    child: Child,
    port: u16,
    log: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

fn server(name: &str, env: &[(&str, &str)]) -> Option<Server> {
    let ok = Command::new("python3").args(["-c", "import PIL"]).status().map(|s| s.success()).unwrap_or(false);
    if !ok {
        eprintln!("python3/Pillow ausente: teste eSCL pulado");
        return None;
    }
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/escl_server.py");
    let pf = std::env::temp_dir().join(format!("filume-escl-{name}-{}", std::process::id()));
    let _ = std::fs::remove_file(&pf);
    let _ = std::fs::remove_file(pf.with_extension("log"));
    let mut cmd = Command::new("python3");
    cmd.arg("-I").arg(&script).arg(&pf);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let child = cmd.spawn().expect("python3");
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(10) {
        if let Ok(s) = std::fs::read_to_string(&pf) {
            if let Ok(port) = s.trim().parse() {
                let log = PathBuf::from(format!("{}.log", pf.display()));
                return Some(Server { child, port, log });
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("servidor eSCL de teste não subiu");
}

fn req(s: &Server, name: &str, source: &str) -> Request {
    let d = std::env::temp_dir().join(format!("filume-escl-out-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    Request {
        driver: "escl".into(),
        device: format!("127.0.0.1:{}", s.port),
        source: source.into(),
        bitdepth: "color".into(),
        pagesize: "a4".into(),
        dpi: 100,
        out_dir: d,
        ..Default::default()
    }
}

struct Out {
    pages: Vec<ScannedPage>,
    /// instante (ms) em que cada página chegou
    at: Vec<u128>,
    result: Result<usize, scan::ScanError>,
}

fn run(r: &Request) -> Out {
    let cancel = AtomicI32::new(0);
    let t = Instant::now();
    let mut pages = Vec::new();
    let mut at = Vec::new();
    let result = scan::run(r, &cancel, |e| {
        if let Event::Page(p) = e {
            pages.push(p);
            at.push(t.elapsed().as_millis());
        }
    });
    Out { pages, at, result }
}

fn count(log: &str, prefix: &str) -> usize {
    log.lines().filter(|l| l.starts_with(prefix)).count()
}

#[test]
fn feeder_pages_arrive_one_by_one_and_job_is_closed() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = server("feeder", &[("ESCL_PAGES", "4")]) else { return };
    let o = run(&req(&s, "feeder", "feeder"));
    assert_eq!(o.result.as_ref().unwrap(), &4, "{:?}", o.result);
    assert_eq!(o.pages.iter().map(|p| p.index).collect::<Vec<_>>(), vec![0, 1, 2, 3]);
    assert!(o.pages.iter().all(|p| p.passthrough), "JPEG do scanner copiado");
    assert!(o.at.windows(2).all(|w| w[0] <= w[1]));
    let log = s.log();
    assert!(log.contains("POST /eSCL/ScanJobs Feeder"), "{log}");
    assert_eq!(count(&log, "DELETE"), 1, "trabalho fechado: {log}");
    // tudo deve acabar rápido: 4 folhas com 2×503 cada (~150 ms de espera)
    assert!(*o.at.last().unwrap() < 6000, "{:?}", o.at);
}

#[test]
fn auto_prefers_loaded_feeder_then_glass_then_feeder_again() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = server("seq", &[("ESCL_PAGES", "2")]) else { return };
    // vidro primeiro: o trabalho precisa ser fechado, senão o próximo POST
    // (alimentador) recebe 503 — o "às vezes não puxa".
    let g = run(&req(&s, "seq1", "glass"));
    assert_eq!(g.result.unwrap(), 1);
    let f = run(&req(&s, "seq2", "auto"));
    assert_eq!(f.result.as_ref().unwrap(), &2, "{:?}\n{}", f.result, s.log());
    let log = s.log();
    assert!(log.contains("POST /eSCL/ScanJobs Platen"));
    assert!(log.contains("POST /eSCL/ScanJobs Feeder"), "auto + papel no alimentador = alimentador");
    assert_eq!(count(&log, "DELETE"), 2, "{log}");
}

#[test]
fn empty_feeder_and_jam_are_reported() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = server("empty", &[("ESCL_ADF", "empty")]) else { return };
    let e = run(&req(&s, "empty", "feeder")).result.unwrap_err();
    assert_eq!(e.code, -102, "{e}");
    assert!(!e.should_fallback());
    // auto sem papel no alimentador: vidro
    let a = run(&req(&s, "empty2", "auto"));
    assert_eq!(a.result.unwrap(), 1);
    drop(s);
    let Some(s) = server("jam", &[("ESCL_ADF", "jam")]) else { return };
    let e = run(&req(&s, "jam", "feeder")).result.unwrap_err();
    assert_eq!(e.code, -103, "{e}");
}

#[test]
fn busy_scanner_and_slow_feed_are_retried() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) =
        server("busy", &[("ESCL_PAGES", "2"), ("ESCL_BUSY_POSTS", "1"), ("ESCL_PULL_503", "8"), ("ESCL_GLITCH_404", "1")])
    else {
        return;
    };
    let o = run(&req(&s, "busy", "feeder"));
    assert_eq!(o.result.as_ref().unwrap(), &2, "{:?}\n{}", o.result, s.log());
    assert!(count(&s.log(), "POST") >= 2);
}

#[test]
fn unreachable_host_falls_back() {
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let r = Request {
        driver: "escl".into(),
        device: "127.0.0.1:1".into(),
        source: "glass".into(),
        bitdepth: "color".into(),
        pagesize: "a4".into(),
        dpi: 100,
        out_dir: std::env::temp_dir().join(format!("filume-escl-out-none-{}", std::process::id())),
        ..Default::default()
    };
    let t = Instant::now();
    let e = run(&r).result.unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(15));
    assert!(e.code == -105 || e.code == -101 || e.code == -108 || e.should_fallback(), "{e:?}");
}
