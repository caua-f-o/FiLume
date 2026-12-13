//! Motor de digitalização direta com o scanner de teste ("fake"): pipeline,
//! ordem, JPEG sem recompressão, endireitar, P&B, erros, cancelamento e
//! desempenho (processar em paralelo enquanto o "scanner" puxa a próxima folha).
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use filume_core::scan::{self, Event, Request, ScannedPage};
use filume_core::PdfDoc;

// As opções do scanner de teste vêm de variáveis de ambiente (globais do processo).
static ENV: Mutex<()> = Mutex::new(());

const VARS: [&str; 7] = [
    "FILUME_SCAN_FAKE_PAGES",
    "FILUME_SCAN_FAKE_MS",
    "FILUME_SCAN_FAKE_FORMAT",
    "FILUME_SCAN_FAKE_SKEW",
    "FILUME_SCAN_FAKE_ERROR",
    "FILUME_SCAN_FAKE_DIR",
    "FILUME_SCAN_THREADS",
];

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("filume-scan-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn req(name: &str, source: &str, bitdepth: &str, dpi: i32, deskew: bool) -> Request {
    Request {
        driver: "fake".into(),
        source: source.into(),
        bitdepth: bitdepth.into(),
        pagesize: "a4".into(),
        dpi,
        deskew,
        out_dir: dir(name),
        ..Default::default()
    }
}

struct Out {
    pages: Vec<ScannedPage>,
    starts: usize,
    result: Result<usize, scan::ScanError>,
    ms: u128,
}

fn run(env: &[(&str, &str)], r: &Request, cancel_after: Option<usize>) -> Out {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    for v in VARS {
        std::env::remove_var(v);
    }
    for (k, v) in env {
        std::env::set_var(k, v);
    }
    let cancel = AtomicI32::new(0);
    let mut pages = Vec::new();
    let mut starts = 0;
    let t = Instant::now();
    let result = scan::run(r, &cancel, |e| match e {
        Event::Page(p) => {
            pages.push(p);
            if cancel_after.is_some_and(|n| pages.len() >= n) {
                cancel.store(1, Ordering::SeqCst);
            }
        }
        Event::PageStart(_) => starts += 1,
        Event::Progress(..) => {}
    });
    let ms = t.elapsed().as_millis();
    for v in VARS {
        std::env::remove_var(v);
    }
    Out { pages, starts, result, ms }
}

/// Fração de pixels escuros (texto) da página renderizada.
fn ink(p: &ScannedPage) -> f64 {
    let doc = PdfDoc::open(&p.pdf, None).expect("PDF da página abre");
    assert_eq!(doc.page_count(), 1);
    let img = doc.render(0, 600, 600).unwrap();
    let px = img.pixels();
    let dark = px.chunks(4).filter(|c| (c[0] as u32 + c[1] as u32 + c[2] as u32) < 300).count();
    dark as f64 / (px.len() / 4) as f64
}

#[test]
fn glass_bmp_becomes_one_a4_page() {
    let r = req("glass", "glass", "color", 150, false);
    let o = run(&[], &r, None);
    assert_eq!(o.result.as_ref().unwrap(), &1);
    assert_eq!(o.pages.len(), 1);
    let p = &o.pages[0];
    assert!(!p.passthrough, "BMP precisa ser comprimido");
    let doc = PdfDoc::open(&p.pdf, None).unwrap();
    let (w, h) = doc.page_size(0).unwrap();
    assert!((w - 595.0).abs() < 3.0 && (h - 842.0).abs() < 3.0, "A4 em pontos: {w}x{h}");
    let k = ink(p);
    assert!(k > 0.02 && k < 0.5, "texto visível: {k}");
}

#[test]
fn feeder_pages_arrive_in_order_and_jpeg_is_copied() {
    let r = req("feeder", "feeder", "color", 150, false);
    let o = run(&[("FILUME_SCAN_FAKE_PAGES", "6"), ("FILUME_SCAN_FAKE_FORMAT", "jpeg")], &r, None);
    assert_eq!(o.result.unwrap(), 6);
    assert_eq!(o.pages.iter().map(|p| p.index).collect::<Vec<_>>(), vec![0, 1, 2, 3, 4, 5]);
    assert!(o.pages.iter().all(|p| p.passthrough), "JPEG do scanner sem recompressão");
    assert!(o.starts >= 6);
    // o JPEG dentro do PDF é byte a byte o que o "scanner" mandou: só ~1 KB a mais
    for p in &o.pages {
        let size = std::fs::metadata(&p.pdf).unwrap().len();
        assert!(size > 10_000, "{size}");
        assert!(ink(p) > 0.02);
    }
}

#[test]
fn deskew_straightens_and_reports_angle() {
    let r = req("deskew", "glass", "color", 150, true);
    let o = run(&[("FILUME_SCAN_FAKE_SKEW", "3"), ("FILUME_SCAN_FAKE_FORMAT", "jpeg")], &r, None);
    assert_eq!(o.result.unwrap(), 1);
    let p = &o.pages[0];
    assert!(!p.passthrough);
    assert!((p.skew.abs() - 3.0).abs() < 0.6, "ângulo detectado {}", p.skew);
    // página já reta + endireitar ligado: continua sem recompressão
    let r2 = req("deskew2", "glass", "color", 150, true);
    let o2 = run(&[("FILUME_SCAN_FAKE_FORMAT", "jpeg")], &r2, None);
    assert!(o2.pages[0].passthrough, "reta: JPEG copiado (ângulo {})", o2.pages[0].skew);
}

#[test]
fn black_and_white_uses_g4_and_is_small() {
    let r = req("bw", "glass", "bw", 300, false);
    let o = run(&[("FILUME_SCAN_FAKE_FORMAT", "bmp1")], &r, None);
    assert_eq!(o.result.unwrap(), 1);
    let p = &o.pages[0];
    let size = std::fs::metadata(&p.pdf).unwrap().len();
    let raw = 2480 * 3508 / 8; // 1 bit por pixel sem compressão
    assert!(size < raw as u64 / 8, "G4 deve ser bem menor que o bruto: {size}");
    let text = std::fs::read(&p.pdf).unwrap();
    assert!(text.windows(15).any(|w| w == b"/CCITTFaxDecode"));
    let k = ink(p);
    assert!(k > 0.02 && k < 0.5, "{k}");
}

#[test]
fn gray_scan_from_color_jpeg_is_converted() {
    let r = req("gray", "glass", "gray", 150, false);
    let o = run(&[("FILUME_SCAN_FAKE_FORMAT", "jpeg")], &r, None);
    let p = &o.pages[0];
    assert!(!p.passthrough);
    let text = std::fs::read(&p.pdf).unwrap();
    assert!(text.windows(11).any(|w| w == b"/DeviceGray"));
}

#[test]
fn paper_jam_keeps_pages_already_scanned() {
    let r = req("jam", "feeder", "color", 100, false);
    let o = run(&[("FILUME_SCAN_FAKE_PAGES", "5"), ("FILUME_SCAN_FAKE_ERROR", "jam:2")], &r, None);
    let e = o.result.unwrap_err();
    assert_eq!(e.code, scan::PAPER_JAM);
    assert!(e.message.contains("preso"), "{}", e.message);
    assert!(!e.should_fallback());
    assert_eq!(o.pages.len(), 2, "as 2 folhas lidas antes do erro valem");
}

#[test]
fn empty_feeder_and_busy_are_reported() {
    let r = req("empty", "feeder", "color", 100, false);
    let o = run(&[("FILUME_SCAN_FAKE_ERROR", "empty")], &r, None);
    assert_eq!(o.result.unwrap_err().code, scan::FEEDER_EMPTY);
    let o = run(&[("FILUME_SCAN_FAKE_ERROR", "busy")], &r, None);
    assert_eq!(o.result.unwrap_err().code, scan::BUSY);
}

#[test]
fn unreadable_page_is_skipped_others_kept() {
    let r = req("garbage", "feeder", "color", 100, false);
    let o = run(&[("FILUME_SCAN_FAKE_PAGES", "3"), ("FILUME_SCAN_FAKE_ERROR", "garbage:1")], &r, None);
    assert_eq!(o.result.unwrap(), 2);
    assert_eq!(o.pages.iter().map(|p| p.index).collect::<Vec<_>>(), vec![0, 1]);
}

#[test]
fn cancel_stops_the_batch() {
    let r = req("cancel", "feeder", "color", 100, false);
    let o = run(&[("FILUME_SCAN_FAKE_PAGES", "30"), ("FILUME_SCAN_FAKE_MS", "40")], &r, Some(2));
    assert!(o.result.is_ok());
    assert!(o.pages.len() < 10, "parou cedo: {}", o.pages.len());
}

#[test]
fn unknown_driver_asks_for_fallback() {
    let mut r = req("none", "glass", "color", 100, false);
    r.driver = "twain".into();
    let o = run(&[], &r, None);
    let e = o.result.unwrap_err();
    assert_eq!(e.code, scan::UNAVAILABLE);
    assert!(e.should_fallback());
}

/// O processamento acontece enquanto o "scanner" puxa a próxima folha: com um
/// scanner de 300 ms por folha, 10 folhas A4 300 dpi em cor levam ~10 × 300 ms,
/// não 10 × (300 ms + processamento). Também mede o processamento sozinho.
#[test]
fn pipeline_overlaps_scanner_and_processing() {
    let pages = 10;
    let r = req("perf0", "feeder", "color", 300, true);
    let alone = run(&[("FILUME_SCAN_FAKE_PAGES", "10"), ("FILUME_SCAN_FAKE_SKEW", "1.5")], &r, None);
    assert_eq!(alone.result.unwrap(), pages);
    let per_page = alone.ms as f64 / pages as f64;

    let r = req("perf1", "feeder", "color", 300, true);
    let serial = run(
        &[("FILUME_SCAN_FAKE_PAGES", "10"), ("FILUME_SCAN_FAKE_SKEW", "1.5"), ("FILUME_SCAN_FAKE_MS", "300"), ("FILUME_SCAN_THREADS", "0")],
        &r,
        None,
    );
    let r = req("perf2", "feeder", "color", 300, true);
    let par = run(
        &[("FILUME_SCAN_FAKE_PAGES", "10"), ("FILUME_SCAN_FAKE_SKEW", "1.5"), ("FILUME_SCAN_FAKE_MS", "300")],
        &r,
        None,
    );
    assert_eq!(par.result.unwrap(), pages);
    eprintln!(
        "sem atraso do scanner: {} ms ({per_page:.0} ms/página: gerar + endireitar + JPEG + PDF) · \
         scanner 300 ms/folha: em série como o NAPS2 {} ms, pipeline {} ms (mínimo teórico 3000 ms)",
        alone.ms, serial.ms, par.ms
    );
    assert!(par.ms < 3000 + 2 * per_page as u128 + 800, "o processamento deve ficar escondido atrás do scanner");
}
