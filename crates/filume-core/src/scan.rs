//! Digitalização direta, sem abrir o NAPS2.Console (motor em `core/src/scan.cpp`).
//!
//! Cada página sai do scanner, é processada em paralelo (endireitar, comprimir)
//! e chega aqui como um PDF de uma página, na ordem e assim que fica pronta.
//! Drivers: `wia` (Windows), `escl` (scanner de rede pelo IP; `device` = IP) e
//! `fake` (scanner de teste, em qualquer sistema).

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::AtomicI32;
use std::sync::Mutex;

use crate::{copy_into, ffi, last_error, take_cstr, to_c};

pub const UNAVAILABLE: i32 = -100;
pub const NOT_FOUND: i32 = -101;
pub const FEEDER_EMPTY: i32 = -102;
pub const PAPER_JAM: i32 = -103;
pub const BUSY: i32 = -104;
pub const OFFLINE: i32 = -105;
pub const COVER_OPEN: i32 = -106;
pub const WARMING_UP: i32 = -107;
pub const COMMUNICATION: i32 = -108;
pub const NO_FEEDER: i32 = -109;
pub const NO_DUPLEX: i32 = -110;
pub const FAILED: i32 = -111;

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub driver: String,
    pub device: String,
    /// auto | glass | feeder | duplex
    pub source: String,
    /// color | gray | bw
    pub bitdepth: String,
    pub pagesize: String,
    pub dpi: i32,
    pub deskew: bool,
    /// 0 = padrão (85)
    pub jpeg_quality: i32,
    pub out_dir: PathBuf,
}

#[derive(Clone, Debug)]
pub struct ScannedPage {
    pub index: usize,
    pub pdf: PathBuf,
    pub width: i32,
    pub height: i32,
    pub dpi: f64,
    /// JPEG do scanner copiado sem recompressão.
    pub passthrough: bool,
    pub skew: f64,
}

#[derive(Clone, Debug)]
pub enum Event {
    PageStart(usize),
    Progress(usize, f32),
    Page(ScannedPage),
}

#[derive(Clone, Debug)]
pub struct ScanError {
    pub code: i32,
    pub message: String,
}

impl ScanError {
    /// O motor direto não serve para este caso: vale tentar pelo NAPS2.
    /// (Erros do aparelho — sem papel, papel preso, tampa aberta… — não: o
    /// NAPS2 daria o mesmo erro, só que mais devagar.)
    pub fn should_fallback(&self) -> bool {
        matches!(self.code, UNAVAILABLE | FAILED | NOT_FOUND)
    }
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// O motor direto atende este driver neste sistema?
pub fn supported(driver: &str) -> bool {
    if std::env::var_os("FILUME_SCAN_NATIVE").is_some_and(|v| v == "0") {
        return false;
    }
    match driver {
        "wia" => cfg!(windows),
        "fake" | "escl" => true,
        _ => false,
    }
}

/// Dispositivos: (id, nome).
pub fn devices(driver: &str) -> crate::Result<Vec<(String, String)>> {
    let d = to_c(driver);
    let text = take_cstr(unsafe { ffi::fl_scan_devices(d.as_ptr()) }).ok_or_else(last_error)?;
    Ok(text
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(id, name)| (id.to_string(), name.to_string()))
        .collect())
}

struct Ctx<'a> {
    on: Mutex<&'a mut (dyn FnMut(Event) + Send)>,
}

impl Ctx<'_> {
    fn send(&self, e: Event) {
        let mut g = self.on.lock().unwrap_or_else(|e| e.into_inner());
        (*g)(e);
    }
}

unsafe extern "C" fn cb_start(user: *mut c_void, index: i32) {
    let ctx = unsafe { &*(user as *const Ctx) };
    ctx.send(Event::PageStart(index.max(0) as usize));
}

unsafe extern "C" fn cb_progress(user: *mut c_void, index: i32, f: f32) {
    let ctx = unsafe { &*(user as *const Ctx) };
    ctx.send(Event::Progress(index.max(0) as usize, f));
}

unsafe extern "C" fn cb_page(user: *mut c_void, p: *const ffi::FlScanPage) {
    let ctx = unsafe { &*(user as *const Ctx) };
    let p = unsafe { &*p };
    let path = unsafe { std::ffi::CStr::from_ptr(p.pdf_path) }.to_string_lossy().into_owned();
    ctx.send(Event::Page(ScannedPage {
        index: p.index.max(0) as usize,
        pdf: PathBuf::from(path),
        width: p.width,
        height: p.height,
        dpi: p.dpi,
        passthrough: p.passthrough != 0,
        skew: p.skew,
    }));
}

/// Digitaliza (bloqueia). `on` recebe os eventos, de threads de fundo, na ordem.
/// Ponha 1 em `cancel` para parar. Retorna o nº de páginas entregues. Mesmo
/// com erro, as páginas já entregues por `on` valem (ex.: papel preso na 5ª).
pub fn run(req: &Request, cancel: &AtomicI32, mut on: impl FnMut(Event) + Send) -> Result<usize, ScanError> {
    let mut raw: ffi::FlScanRequest = unsafe { std::mem::zeroed() };
    copy_into(&mut raw.driver, &req.driver);
    copy_into(&mut raw.device, &req.device);
    copy_into(&mut raw.source, &req.source);
    copy_into(&mut raw.bitdepth, &req.bitdepth);
    copy_into(&mut raw.pagesize, &req.pagesize);
    raw.dpi = req.dpi;
    raw.deskew = req.deskew as i32;
    raw.jpeg_quality = req.jpeg_quality;
    copy_into(&mut raw.out_dir, &req.out_dir.to_string_lossy());
    let on_dyn: &mut (dyn FnMut(Event) + Send) = &mut on;
    let ctx = Ctx { on: Mutex::new(on_dyn) };
    let cbs = ffi::FlScanCallbacks {
        user: &ctx as *const Ctx as *mut c_void,
        page_start: Some(cb_start),
        progress: Some(cb_progress),
        page: Some(cb_page),
    };
    let rc = crate::perf::timed(&format!("digitalização direta ({}, {} dpi)", req.driver, req.dpi), || unsafe {
        ffi::fl_scan_run(&raw, &cbs, cancel.as_ptr())
    });
    if rc >= 0 {
        Ok(rc as usize)
    } else {
        Err(ScanError { code: rc, message: last_error() })
    }
}
