//! FiLume Core — API Rust segura sobre o núcleo C++.
//!
//! Garantias de memória:
//! * todo recurso do núcleo (imagens, documentos, escritores) vive num tipo RAII
//!   que libera o ponteiro exatamente uma vez no `Drop`;
//! * strings alocadas pelo núcleo são copiadas para `String` e liberadas com
//!   `fl_free` imediatamente (`take_cstr`);
//! * buffers de pixels são expostos como fatias emprestadas com o tempo de vida
//!   do dono, nunca como ponteiros soltos.

mod ffi;
pub mod compare;
pub mod annot;
pub mod edit;
pub mod extract;
pub mod clip;
pub mod video;
pub mod speech;
pub mod vsplit;
pub mod vcompress;
pub mod vedit;
pub mod modules;
pub mod photo;
pub mod upscale;
pub mod matte;
pub mod faces;
pub mod scan;
pub mod lexer;
pub mod convert;

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

pub type Result<T> = std::result::Result<T, String>;

// ------------------------------------------------------------------ utilidades

fn cstr_buf(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Copia e libera uma string alocada pelo núcleo.
fn take_cstr(p: *mut c_char) -> Option<String> {
    if p.is_null() {
        return None;
    }
    // SAFETY: o núcleo garante string terminada em NUL alocada com malloc.
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    unsafe { ffi::fl_free(p.cast()) };
    Some(s)
}

fn to_c(s: &str) -> CString {
    CString::new(s.replace('\0', "")).expect("sem NUL")
}

fn path_c(p: &Path) -> Result<CString> {
    let s = p.to_str().ok_or_else(|| format!("Caminho com caracteres inválidos: {}", p.display()))?;
    Ok(to_c(s))
}

fn copy_into(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    for (d, &b) in dst.iter_mut().zip(bytes[..n].iter()) {
        *d = b as c_char;
    }
    dst[n] = 0;
}

/// Mensagem do último erro do núcleo nesta thread.
pub fn last_error() -> String {
    // SAFETY: ponteiro para string thread-local do núcleo, válida até a próxima chamada.
    let p = unsafe { ffi::fl_last_error() };
    if p.is_null() {
        return String::new();
    }
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    if s.is_empty() {
        "Erro desconhecido".into()
    } else {
        s
    }
}

fn check(code: i32) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

pub fn version() -> String {
    unsafe { CStr::from_ptr(ffi::fl_version()) }.to_string_lossy().into_owned()
}
pub fn exe_dir() -> PathBuf {
    PathBuf::from(take_cstr(unsafe { ffi::fl_exe_dir() }).unwrap_or_else(|| ".".into()))
}
/// SHA-256 (hex) de um arquivo.
pub fn sha256_file(p: &Path) -> Result<String> {
    let c = path_c(p)?;
    take_cstr(unsafe { ffi::fl_sha256_file(c.as_ptr()) }).ok_or_else(last_error)
}

pub fn data_dir() -> PathBuf {
    PathBuf::from(take_cstr(unsafe { ffi::fl_data_dir() }).unwrap_or_else(|| ".".into()))
}
pub fn temp_dir() -> PathBuf {
    PathBuf::from(take_cstr(unsafe { ffi::fl_temp_dir() }).unwrap_or_else(|| std::env::temp_dir().display().to_string()))
}

// ------------------------------------------------------------- tipos de arquivo

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Unknown,
    Pdf,
    Image,
    Video,
    Audio,
    Document,
    Spreadsheet,
    Presentation,
    Text,
    Archive,
    Ebook,
}

impl Kind {
    pub const ALL: [Kind; 10] = [
        Kind::Pdf,
        Kind::Image,
        Kind::Video,
        Kind::Audio,
        Kind::Document,
        Kind::Spreadsheet,
        Kind::Presentation,
        Kind::Text,
        Kind::Archive,
        Kind::Ebook,
    ];
    pub fn from_i32(v: i32) -> Kind {
        match v {
            1 => Kind::Pdf,
            2 => Kind::Image,
            3 => Kind::Video,
            4 => Kind::Audio,
            5 => Kind::Document,
            6 => Kind::Spreadsheet,
            7 => Kind::Presentation,
            8 => Kind::Text,
            9 => Kind::Archive,
            10 => Kind::Ebook,
            _ => Kind::Unknown,
        }
    }
    pub fn as_i32(self) -> i32 {
        match self {
            Kind::Unknown => 0,
            Kind::Pdf => 1,
            Kind::Image => 2,
            Kind::Video => 3,
            Kind::Audio => 4,
            Kind::Document => 5,
            Kind::Spreadsheet => 6,
            Kind::Presentation => 7,
            Kind::Text => 8,
            Kind::Archive => 9,
            Kind::Ebook => 10,
        }
    }
    pub fn bit(self) -> u32 {
        1u32 << self.as_i32()
    }
    pub fn name(self) -> String {
        unsafe { CStr::from_ptr(ffi::fl_kind_name(self.as_i32())) }.to_string_lossy().into_owned()
    }
    pub fn key(self) -> &'static str {
        match self {
            Kind::Unknown => "unknown",
            Kind::Pdf => "pdf",
            Kind::Image => "image",
            Kind::Video => "video",
            Kind::Audio => "audio",
            Kind::Document => "document",
            Kind::Spreadsheet => "spreadsheet",
            Kind::Presentation => "presentation",
            Kind::Text => "text",
            Kind::Archive => "archive",
            Kind::Ebook => "ebook",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detect {
    None,
    Extension,
    Content,
    Mismatch,
}

#[derive(Clone)]
pub struct FileInfo {
    pub path: PathBuf,
    pub kind: Kind,
    pub detect: Detect,
    pub size: u64,
    pub is_dir: bool,
    pub format: String,
    pub label: String,
    pub mime: String,
    pub ext: String,
    raw: ffi::FlFileInfo,
}

impl FileInfo {
    pub fn file_name(&self) -> String {
        self.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

pub fn detect(path: &Path) -> Result<FileInfo> {
    let c = path_c(path)?;
    // SAFETY: FlFileInfo é POD; o núcleo preenche o struct inteiro.
    let mut raw: ffi::FlFileInfo = unsafe { std::mem::zeroed() };
    check(unsafe { ffi::fl_detect_file(c.as_ptr(), &mut raw) })?;
    Ok(FileInfo {
        path: path.to_path_buf(),
        kind: Kind::from_i32(raw.kind),
        detect: match raw.detect {
            1 => Detect::Extension,
            2 => Detect::Content,
            3 => Detect::Mismatch,
            _ => Detect::None,
        },
        size: raw.size,
        is_dir: raw.is_dir != 0,
        format: cstr_buf(&raw.format),
        label: cstr_buf(&raw.label),
        mime: cstr_buf(&raw.mime),
        ext: cstr_buf(&raw.ext),
        raw,
    })
}

// ------------------------------------------------------------------ ecossistema

#[derive(Clone, Debug)]
pub struct AppInfo {
    pub id: String,
    pub name: String,
    pub tagline: String,
    pub exe: String,
    pub kinds: u32,
    pub accent: [u8; 3],
    pub available: bool,
    pub planned: bool,
}

impl AppInfo {
    fn from_raw(r: &ffi::FlAppInfo) -> Self {
        AppInfo {
            id: cstr_buf(&r.id),
            name: cstr_buf(&r.name),
            tagline: cstr_buf(&r.tagline),
            exe: cstr_buf(&r.exe),
            kinds: r.kinds,
            accent: [(r.accent >> 16) as u8, (r.accent >> 8) as u8, r.accent as u8],
            available: r.available != 0,
            planned: r.planned != 0,
        }
    }
    pub fn handles(&self, k: Kind) -> bool {
        self.kinds & k.bit() != 0
    }
    pub fn kinds_list(&self) -> Vec<Kind> {
        Kind::ALL.iter().copied().filter(|k| self.handles(*k)).collect()
    }
}

pub fn apps() -> Vec<AppInfo> {
    let n = unsafe { ffi::fl_app_count() };
    (0..n)
        .filter_map(|i| {
            let mut raw: ffi::FlAppInfo = unsafe { std::mem::zeroed() };
            (unsafe { ffi::fl_app_get(i, &mut raw) } == 0).then(|| AppInfo::from_raw(&raw))
        })
        .collect()
}

pub fn app(id: &str) -> Option<AppInfo> {
    let c = to_c(id);
    let mut raw: ffi::FlAppInfo = unsafe { std::mem::zeroed() };
    (unsafe { ffi::fl_app_find(c.as_ptr(), &mut raw) } == 0).then(|| AppInfo::from_raw(&raw))
}

#[derive(Clone, Debug, Default)]
pub struct Route {
    /// App ideal para o tipo (pode ainda não existir: "em breve").
    pub primary: Option<AppInfo>,
    /// App disponível que também abre o tipo.
    pub fallback: Option<AppInfo>,
    /// Nenhum app FiLume disponível: sugerir o app padrão do sistema.
    pub use_system: bool,
}

impl Route {
    /// O app que efetivamente abrirá o arquivo.
    pub fn target(&self) -> Option<&AppInfo> {
        match &self.primary {
            Some(p) if p.available => Some(p),
            _ => self.fallback.as_ref(),
        }
    }
}

pub fn route(info: &FileInfo) -> Route {
    let mut raw: ffi::FlRoute = unsafe { std::mem::zeroed() };
    if unsafe { ffi::fl_route(&info.raw, &mut raw) } != 0 {
        return Route { use_system: true, ..Default::default() };
    }
    let p = cstr_buf(&raw.primary);
    let f = cstr_buf(&raw.fallback);
    Route {
        primary: (!p.is_empty()).then(|| app(&p)).flatten(),
        fallback: (!f.is_empty()).then(|| app(&f)).flatten(),
        use_system: raw.use_system != 0,
    }
}

/// Atalhos na pasta "FiLume" do menu Iniciar (central + apps instalados).
/// Devolve quantos foram criados; `on` = falso remove.
pub fn start_menu(on: bool) -> Result<usize> {
    let n = unsafe { ffi::fl_start_menu(on as i32) };
    if n < 0 {
        Err(last_error())
    } else {
        Ok(n as usize)
    }
}

/// Os atalhos do menu Iniciar existem?
pub fn start_menu_state() -> bool {
    unsafe { ffi::fl_start_menu_state() == 1 }
}

/// Chave da preferência "fixado no menu Iniciar" (`None` = central).
fn pin_key(app: Option<&str>) -> String {
    format!("startmenu.{}", app.unwrap_or("central"))
}

/// O usuário quer este app no menu Iniciar? Fixado por padrão.
pub fn start_menu_wanted(app: Option<&str>) -> bool {
    settings::get_bool(&pin_key(app), true)
}

/// Fixa ou desafixa um atalho (central ou app) e lembra a escolha.
/// Um app não instalado só guarda a preferência.
pub fn start_menu_pin(app: Option<&str>, on: bool) -> Result<()> {
    settings::set_bool(&pin_key(app), on)?;
    let id = to_c(app.unwrap_or(""));
    if unsafe { ffi::fl_start_menu_link(id.as_ptr(), on as i32) } < 0 {
        return Err(last_error());
    }
    Ok(())
}

/// O atalho existe agora no menu Iniciar?
pub fn start_menu_pinned(app: Option<&str>) -> bool {
    let id = to_c(app.unwrap_or(""));
    unsafe { ffi::fl_start_menu_link_state(id.as_ptr()) == 1 }
}

/// Deixa o menu Iniciar igual às preferências: refaz os atalhos dos apps
/// instalados que estão fixados (o FiLume é portátil e pode ter mudado de
/// pasta) e tira os dos desafixados ou removidos. Só no Windows.
pub fn start_menu_sync() {
    if !cfg!(windows) {
        return;
    }
    let central = to_c("");
    unsafe { ffi::fl_start_menu_link(central.as_ptr(), start_menu_wanted(None) as i32) };
    for a in apps() {
        let id = to_c(&a.id);
        let on = a.available && start_menu_wanted(Some(&a.id));
        unsafe { ffi::fl_start_menu_link(id.as_ptr(), on as i32) };
    }
}

pub fn launch_app(id: &str, paths: &[PathBuf]) -> Result<()> {
    let id_c = to_c(id);
    let owned: Vec<CString> = paths.iter().map(|p| path_c(p)).collect::<Result<_>>()?;
    let ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
    check(unsafe { ffi::fl_launch_app(id_c.as_ptr(), ptrs.as_ptr(), ptrs.len() as i32) })
}

/// Registro de tempos (diagnóstico de desempenho). Cada execução recria
/// `%TEMP%\\FiLume-desempenho.log` com as etapas e quanto levaram, para
/// medir a abertura, a digitalização e a impressão no computador do usuário.
pub mod perf {
    use std::io::Write;
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;

    static START: OnceLock<Instant> = OnceLock::new();
    static FILE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();

    /// Marca o início do processo (chamar logo no `main`).
    pub fn start(app: &str) {
        START.get_or_init(Instant::now);
        mark(&format!("{app} {} iniciado", env!("CARGO_PKG_VERSION")));
    }

    /// Milissegundos desde o início do processo.
    pub fn since_start_ms() -> u128 {
        START.get_or_init(Instant::now).elapsed().as_millis()
    }

    pub fn mark(what: &str) {
        let t = since_start_ms();
        let f = FILE.get_or_init(|| {
            let path = std::env::temp_dir().join("FiLume-desempenho.log");
            std::fs::File::create(path).ok().map(Mutex::new)
        });
        if let Some(f) = f {
            if let Ok(mut f) = f.lock() {
                let _ = writeln!(f, "{t:>8} ms  {what}");
            }
        }
    }

    /// Executa `f` e registra quanto tempo levou.
    pub fn timed<T>(what: &str, f: impl FnOnce() -> T) -> T {
        let t0 = Instant::now();
        let r = f();
        mark(&format!("{what}: {} ms", t0.elapsed().as_millis()));
        r
    }
}

pub mod shell {
    use super::*;
    pub fn open(p: &Path) -> Result<()> {
        let c = path_c(p)?;
        check(unsafe { ffi::fl_shell_open(c.as_ptr()) })
    }
    /// Ok(true) = enviado à impressora; Ok(false) = aberto para impressão manual.
    pub fn print(p: &Path) -> Result<bool> {
        let c = path_c(p)?;
        match unsafe { ffi::fl_shell_print(c.as_ptr()) } {
            0 => Ok(true),
            1 => Ok(false),
            _ => Err(last_error()),
        }
    }
    pub fn reveal(p: &Path) -> Result<()> {
        let c = path_c(p)?;
        check(unsafe { ffi::fl_shell_reveal(c.as_ptr()) })
    }
}

pub mod settings {
    use super::*;
    pub fn get(key: &str) -> Option<String> {
        let k = to_c(key);
        take_cstr(unsafe { ffi::fl_setting_get(k.as_ptr()) })
    }
    pub fn get_bool(key: &str, default: bool) -> bool {
        get(key).map(|v| v == "1" || v == "true").unwrap_or(default)
    }
    pub fn set(key: &str, value: &str) -> Result<()> {
        let k = to_c(key);
        let v = to_c(value);
        check(unsafe { ffi::fl_setting_set(k.as_ptr(), v.as_ptr()) })
    }
    pub fn set_bool(key: &str, v: bool) -> Result<()> {
        set(key, if v { "1" } else { "0" })
    }
    pub fn remove(key: &str) -> Result<()> {
        let k = to_c(key);
        check(unsafe { ffi::fl_setting_set(k.as_ptr(), std::ptr::null()) })
    }
}

#[derive(Clone, Debug)]
pub struct Recent {
    pub path: PathBuf,
    pub app_id: String,
    pub when: i64,
    pub kind: Kind,
}

pub mod recents {
    use super::*;
    pub fn add(path: &Path, app_id: &str, kind: Kind) {
        if let Ok(c) = path_c(path) {
            let a = to_c(app_id);
            unsafe { ffi::fl_recent_add(c.as_ptr(), a.as_ptr(), kind.as_i32()) };
        }
    }
    pub fn list() -> Vec<Recent> {
        let n = unsafe { ffi::fl_recent_count() };
        (0..n)
            .filter_map(|i| {
                let mut raw: ffi::FlRecent = unsafe { std::mem::zeroed() };
                (unsafe { ffi::fl_recent_get(i, &mut raw) } == 0).then(|| Recent {
                    path: PathBuf::from(cstr_buf(&raw.path)),
                    app_id: cstr_buf(&raw.app_id),
                    when: raw.when,
                    kind: Kind::from_i32(raw.kind),
                })
            })
            .collect()
    }
    pub fn clear() {
        unsafe { ffi::fl_recent_clear() };
    }
}

// ----------------------------------------------------------------------- imagens

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Bmp,
}

impl ImageFormat {
    pub fn ext(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Bmp => "bmp",
        }
    }
}

/// Imagem RGBA8 pertencente ao núcleo C++. Imutável: operações geram nova imagem.
pub struct Image {
    ptr: NonNull<ffi::FlImage>,
}

// SAFETY: a imagem é imutável após criada e o núcleo não guarda referências a ela;
// leituras concorrentes do buffer são seguras.
unsafe impl Send for Image {}
unsafe impl Sync for Image {}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe { ffi::fl_image_free(self.ptr.as_ptr()) }
    }
}

impl Clone for Image {
    fn clone(&self) -> Self {
        Image::wrap(unsafe { ffi::fl_image_clone(self.ptr.as_ptr()) }).expect("memória insuficiente ao clonar imagem")
    }
}

impl Image {
    fn wrap(p: *mut ffi::FlImage) -> Result<Image> {
        NonNull::new(p).map(|ptr| Image { ptr }).ok_or_else(last_error)
    }
    pub fn load(path: &Path) -> Result<Image> {
        let c = path_c(path)?;
        Image::wrap(unsafe { ffi::fl_image_load(c.as_ptr()) })
    }
    pub fn load_memory(data: &[u8]) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_image_load_memory(data.as_ptr(), data.len()) })
    }
    pub fn frame_count(path: &Path) -> usize {
        path_c(path).map(|c| unsafe { ffi::fl_image_frame_count(c.as_ptr()) }.max(1) as usize).unwrap_or(1)
    }
    pub fn load_frame(path: &Path, frame: usize) -> Result<Image> {
        let c = path_c(path)?;
        Image::wrap(unsafe { ffi::fl_image_load_frame(c.as_ptr(), frame as i32) })
    }
    pub fn from_rgba(w: u32, h: u32, rgba: &[u8]) -> Result<Image> {
        if rgba.len() != (w as usize) * (h as usize) * 4 {
            return Err("Buffer RGBA com tamanho incorreto".into());
        }
        Image::wrap(unsafe { ffi::fl_image_from_rgba(w as i32, h as i32, rgba.as_ptr()) })
    }
    pub fn width(&self) -> u32 {
        unsafe { ffi::fl_image_width(self.ptr.as_ptr()) as u32 }
    }
    pub fn height(&self) -> u32 {
        unsafe { ffi::fl_image_height(self.ptr.as_ptr()) as u32 }
    }
    pub fn size(&self) -> [usize; 2] {
        [self.width() as usize, self.height() as usize]
    }
    /// Pixels RGBA8 (largura * altura * 4), emprestados de `self`.
    pub fn pixels(&self) -> &[u8] {
        let len = self.width() as usize * self.height() as usize * 4;
        // SAFETY: o buffer pertence a `self`, tem `len` bytes e não muda enquanto `self` existir.
        unsafe { std::slice::from_raw_parts(ffi::fl_image_pixels(self.ptr.as_ptr()), len) }
    }
    pub fn rotate(&self, quarter_turns_cw: i32) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_image_rotate(self.ptr.as_ptr(), quarter_turns_cw) })
    }
    pub fn flip(&self, horizontal: bool) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_image_flip(self.ptr.as_ptr(), horizontal as i32) })
    }
    pub fn resize_fit(&self, max_w: u32, max_h: u32) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_image_resize_fit(self.ptr.as_ptr(), max_w as i32, max_h as i32) })
    }
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_image_crop(self.ptr.as_ptr(), x as i32, y as i32, w as i32, h as i32) })
    }
    pub fn adjust(&self, brightness: f32, contrast: f32) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_image_adjust(self.ptr.as_ptr(), brightness, contrast) })
    }
    pub fn grayscale(&self) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_image_grayscale(self.ptr.as_ptr()) })
    }
    pub fn threshold(&self, t: u8) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_image_threshold(self.ptr.as_ptr(), t as i32) })
    }
    pub fn invert(&self) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_image_invert(self.ptr.as_ptr()) })
    }
    pub fn sharpen(&self, amount: f32) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_image_sharpen(self.ptr.as_ptr(), amount) })
    }
    /// Gira por ângulo livre (graus, sentido horário), preenchendo os cantos com cinza `fill`.
    pub fn rotate_free(&self, degrees_cw: f64, fill: u8) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_image_rotate_free(self.ptr.as_ptr(), degrees_cw, fill) })
    }
    /// Inclinação detectada das linhas de texto, em graus (0 = reta ou indefinida).
    pub fn skew_angle(&self) -> f64 {
        unsafe { ffi::fl_image_skew_angle(self.ptr.as_ptr()) }
    }
    /// Endireita a imagem; devolve a nova imagem e o ângulo corrigido.
    pub fn deskew(&self) -> Result<(Image, f64)> {
        let mut a = 0.0f64;
        let img = Image::wrap(unsafe { ffi::fl_image_deskew(self.ptr.as_ptr(), &mut a) })?;
        Ok((img, a))
    }
    /// Miniatura `side`×`side` em cinza (assinatura visual).
    pub fn signature(&self, side: usize) -> Vec<u8> {
        let mut v = vec![255u8; side * side];
        unsafe { ffi::fl_image_signature(self.ptr.as_ptr(), v.as_mut_ptr(), side as i32) };
        v
    }
    /// Arquivo codificado em memória (JPEG sai sobre fundo branco).
    pub fn encode(&self, format: ImageFormat, jpeg_quality: i32) -> Result<Vec<u8>> {
        let f = match format {
            ImageFormat::Png => 0,
            ImageFormat::Jpeg => 1,
            ImageFormat::Bmp => 2,
        };
        let mut len = 0usize;
        let p = unsafe { ffi::fl_image_encode(self.ptr.as_ptr(), f, jpeg_quality, &mut len) };
        if p.is_null() {
            return Err(last_error());
        }
        let v = unsafe { std::slice::from_raw_parts(p, len) }.to_vec();
        unsafe { ffi::fl_free(p as *mut _) };
        Ok(v)
    }
    pub fn save(&self, path: &Path, format: ImageFormat, jpeg_quality: i32) -> Result<()> {
        let c = path_c(path)?;
        let f = match format {
            ImageFormat::Png => 0,
            ImageFormat::Jpeg => 1,
            ImageFormat::Bmp => 2,
        };
        check(unsafe { ffi::fl_image_save(self.ptr.as_ptr(), c.as_ptr(), f, jpeg_quality) })
    }
}

// --------------------------------------------------------------------------- PDF

/// Inicializa a pdfium. Retorna o caminho da biblioteca carregada.
pub fn pdf_init() -> Result<PathBuf> {
    check(unsafe { ffi::fl_pdf_init() })?;
    Ok(PathBuf::from(take_cstr(unsafe { ffi::fl_pdf_library_path() }).unwrap_or_default()))
}

#[derive(Debug, Clone)]
pub struct PdfOpenError {
    pub needs_password: bool,
    pub message: String,
}

/// Documento PDF aberto (somente leitura).
pub struct PdfDoc {
    ptr: NonNull<ffi::FlPdf>,
    path: PathBuf,
    password: Option<String>,
}

// SAFETY: todas as chamadas à pdfium são serializadas por um mutex global no núcleo,
// e o documento nunca é modificado após aberto.
unsafe impl Send for PdfDoc {}
unsafe impl Sync for PdfDoc {}

impl Drop for PdfDoc {
    fn drop(&mut self) {
        unsafe { ffi::fl_pdf_close(self.ptr.as_ptr()) }
    }
}

impl PdfDoc {
    pub fn open(path: &Path, password: Option<&str>) -> std::result::Result<PdfDoc, PdfOpenError> {
        let c = path_c(path).map_err(|m| PdfOpenError { needs_password: false, message: m })?;
        let pw = password.map(to_c);
        let p = unsafe { ffi::fl_pdf_open(c.as_ptr(), pw.as_ref().map_or(std::ptr::null(), |p| p.as_ptr())) };
        match NonNull::new(p) {
            Some(ptr) => Ok(PdfDoc { ptr, path: path.to_path_buf(), password: password.map(String::from) }),
            None => Err(PdfOpenError {
                needs_password: unsafe { ffi::fl_pdf_last_error_code() } == 4,
                message: last_error(),
            }),
        }
    }
    /// Abre um PDF que está na memória (os bytes são copiados).
    pub fn open_memory(data: &[u8], password: Option<&str>) -> std::result::Result<PdfDoc, PdfOpenError> {
        let pw = password.map(to_c);
        let p = unsafe { ffi::fl_pdf_open_memory(data.as_ptr(), data.len(), pw.as_ref().map_or(std::ptr::null(), |p| p.as_ptr())) };
        match NonNull::new(p) {
            Some(ptr) => Ok(PdfDoc { ptr, path: PathBuf::new(), password: password.map(String::from) }),
            None => Err(PdfOpenError { needs_password: unsafe { ffi::fl_pdf_last_error_code() } == 4, message: last_error() }),
        }
    }
    pub fn page_count(&self) -> usize {
        unsafe { ffi::fl_pdf_page_count(self.ptr.as_ptr()) }.max(0) as usize
    }
    /// O PDF tem um formulário (AcroForm ou XFA)?
    pub fn has_form(&self) -> bool {
        unsafe { ffi::fl_pdf_form_type(self.ptr.as_ptr()) > 0 }
    }
    /// Arquivo de onde o documento foi aberto.
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }
    /// Tamanho em pontos (1/72 pol.).
    pub fn page_size(&self, index: usize) -> Option<(f64, f64)> {
        let (mut w, mut h) = (0.0, 0.0);
        (unsafe { ffi::fl_pdf_page_size(self.ptr.as_ptr(), index as i32, &mut w, &mut h) } == 0).then_some((w, h))
    }
    pub fn render(&self, index: usize, max_w: u32, max_h: u32) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_pdf_render(self.ptr.as_ptr(), index as i32, max_w as i32, max_h as i32) })
    }
    pub fn render_dpi(&self, index: usize, dpi: f64) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_pdf_render_dpi(self.ptr.as_ptr(), index as i32, dpi) })
    }
    /// Texto da página na ordem de leitura, com a caixa de cada caractere em
    /// coordenadas de exibição normalizadas (0..1, y para baixo).
    pub fn page_text(&self, index: usize) -> Result<Vec<TextChar>> {
        let mut n = 0i32;
        let p = unsafe { ffi::fl_pdf_page_text(self.ptr.as_ptr(), index as i32, &mut n) };
        if p.is_null() {
            return Err(last_error());
        }
        // SAFETY: a C++ devolve `n` elementos contíguos alocados com malloc.
        let raw = unsafe { std::slice::from_raw_parts(p, n.max(0) as usize) };
        let out = raw
            .iter()
            .map(|c| TextChar {
                ch: char::from_u32(c.codepoint).unwrap_or('\u{FFFD}'),
                rect: (c.x0 > -0.5).then_some([c.x0, c.y0, c.x1, c.y1]),
            })
            .collect();
        unsafe { ffi::fl_free(p as *mut _) };
        Ok(out)
    }
    /// Texto com atributos (fonte, tamanho, cor, peso) e a lista de fontes.
    pub fn page_rich_text(&self, index: usize) -> Result<(Vec<RichChar>, Vec<String>)> {
        let mut n = 0i32;
        let mut fonts: *mut c_char = std::ptr::null_mut();
        let p = unsafe { ffi::fl_pdf_page_rich_text(self.ptr.as_ptr(), index as i32, &mut n, &mut fonts) };
        let names = take_cstr(fonts).unwrap_or_default();
        if p.is_null() {
            return Err(last_error());
        }
        // SAFETY: `n` elementos contíguos alocados com malloc pela C++.
        let raw = unsafe { std::slice::from_raw_parts(p, n.max(0) as usize) };
        let out = raw
            .iter()
            .map(|c| RichChar {
                ch: char::from_u32(c.codepoint).unwrap_or('\u{FFFD}'),
                rect: (c.x0 > -0.5).then_some([c.x0, c.y0, c.x1, c.y1]),
                size: c.size,
                color: c.color,
                weight: c.weight,
                font: c.font,
            })
            .collect();
        unsafe { ffi::fl_free(p as *mut _) };
        let fonts = if names.is_empty() { Vec::new() } else { names.split('\n').map(String::from).collect() };
        Ok((out, fonts))
    }
    /// Objetos não textuais: (tipo, caixa normalizada, assinatura). Tipos: 1 imagem,
    /// 2 degradê, 3 vetor, 5 anotação, -1 lista incompleta.
    pub fn page_objects(&self, index: usize) -> Vec<(i32, [f32; 4], u64)> {
        let mut n = 0i32;
        let p = unsafe { ffi::fl_pdf_page_objects(self.ptr.as_ptr(), index as i32, &mut n) };
        if p.is_null() {
            return Vec::new();
        }
        let raw = unsafe { std::slice::from_raw_parts(p, n.max(0) as usize) };
        let out = raw.iter().map(|o| (o.kind, [o.x0, o.y0, o.x1, o.y1], o.hash)).collect();
        unsafe { ffi::fl_free(p as *mut _) };
        out
    }
    /// A página tem anotações ou campos de formulário (links não contam)?
    pub fn has_annotations(&self, index: usize) -> bool {
        self.page_objects(index).iter().any(|o| o.0 == 5)
    }
    /// Desenho de um trecho da página (ferramenta Extrair). `rect` em exibição
    /// normalizada; `flags` combina as constantes de [`extract::scene`].
    pub fn scene(&self, index: usize, rect: [f32; 4], flags: i32) -> Result<extract::Scene> {
        let p = unsafe { ffi::fl_pdf_scene(self.ptr.as_ptr(), index as i32, rect[0], rect[1], rect[2], rect[3], flags) };
        NonNull::new(p).map(extract::Scene::from_raw).ok_or_else(last_error)
    }
    /// PDF vetorial só com o trecho (mesmos critérios de [`PdfDoc::scene`]).
    pub fn extract_pdf(&self, index: usize, rect: [f32; 4], flags: i32) -> Result<Vec<u8>> {
        let mut len = 0usize;
        let p = unsafe { ffi::fl_pdf_extract_pdf(self.ptr.as_ptr(), index as i32, rect[0], rect[1], rect[2], rect[3], flags, &mut len) };
        if p.is_null() {
            return Err(last_error());
        }
        let v = unsafe { std::slice::from_raw_parts(p, len) }.to_vec();
        unsafe { ffi::fl_free(p as *mut _) };
        Ok(v)
    }
    /// Imagens da página em ordem de desenho.
    pub fn page_images(&self, index: usize) -> Result<Vec<extract::PageImage>> {
        let mut n = 0i32;
        let p = unsafe { ffi::fl_pdf_page_images(self.ptr.as_ptr(), index as i32, &mut n) };
        if p.is_null() {
            return Err(last_error());
        }
        let raw = unsafe { std::slice::from_raw_parts(p, n.max(0) as usize) };
        let out = raw
            .iter()
            .map(|i| extract::PageImage {
                index: i.index.max(0) as usize,
                rect: [i.x0, i.y0, i.x1, i.y1],
                pixel_w: i.pixel_w.max(0) as u32,
                pixel_h: i.pixel_h.max(0) as u32,
                jpeg: i.jpeg != 0,
                hash: i.hash,
            })
            .collect();
        unsafe { ffi::fl_free(p as *mut _) };
        Ok(out)
    }
    /// Arquivo da imagem pronto para salvar: (bytes, é JPEG original). Sem
    /// JPEG original, PNG com transparência na resolução própria.
    pub fn image_file(&self, index: usize, image: usize) -> Result<(Vec<u8>, bool)> {
        let (mut jpeg, mut len) = (0i32, 0usize);
        let p = unsafe { ffi::fl_pdf_image_data(self.ptr.as_ptr(), index as i32, image as i32, &mut jpeg, &mut len) };
        if p.is_null() {
            return Err(last_error());
        }
        let v = unsafe { std::slice::from_raw_parts(p, len) }.to_vec();
        unsafe { ffi::fl_free(p as *mut _) };
        Ok((v, jpeg != 0))
    }
    /// Pixels da imagem (resolução própria, máscara aplicada).
    pub fn image_pixels(&self, index: usize, image: usize) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_pdf_image_pixels(self.ptr.as_ptr(), index as i32, image as i32) })
    }
    /// Trecho renderizado. `annots`: inclui anotações e campos; `transparent`:
    /// fundo transparente em vez de branco.
    pub fn render_region(&self, index: usize, rect: [f32; 4], dpi: f64, annots: bool, transparent: bool) -> Result<Image> {
        let flags = if annots { 0 } else { 1 } | if transparent { 2 } else { 0 };
        Image::wrap(unsafe { ffi::fl_pdf_render_region(self.ptr.as_ptr(), index as i32, rect[0], rect[1], rect[2], rect[3], dpi, flags) })
    }
    /// Renderiza no tamanho exato em pixels, sem texto LCD.
    pub fn render_exact(&self, index: usize, w: u32, h: u32) -> Result<Image> {
        Image::wrap(unsafe { ffi::fl_pdf_render_exact(self.ptr.as_ptr(), index as i32, w as i32, h as i32) })
    }
    /// Ponto normalizado da página exibida (0..1, y para baixo, com /Rotate) ->
    /// coordenadas do PDF em pontos.
    pub fn display_to_page(&self, index: usize, nx: f32, ny: f32) -> Option<(f64, f64)> {
        let (mut x, mut y) = (0.0, 0.0);
        (unsafe { ffi::fl_pdf_display_to_page(self.ptr.as_ptr(), index as i32, nx, ny, &mut x, &mut y) } != 0).then_some((x, y))
    }
    /// Retângulo normalizado exibido -> retângulo do PDF [x0, y0, x1, y1] (ordenado).
    pub fn display_rect_to_page(&self, index: usize, r: [f32; 4]) -> Option<[f32; 4]> {
        let (ax, ay) = self.display_to_page(index, r[0], r[1])?;
        let (bx, by) = self.display_to_page(index, r[2], r[3])?;
        Some([ax.min(bx) as f32, ay.min(by) as f32, ax.max(bx) as f32, ay.max(by) as f32])
    }
}

/// Caractere com atributos de formatação.
#[derive(Clone, Copy, Debug)]
pub struct RichChar {
    pub ch: char,
    pub rect: Option<[f32; 4]>,
    /// Tamanho da fonte em pontos.
    pub size: f32,
    /// 0xRRGGBBAA
    pub color: u32,
    /// Peso (400 normal, 700 negrito; -1 desconhecido).
    pub weight: i32,
    /// Índice na lista de fontes (-1 = desconhecida).
    pub font: i32,
}

/// Caractere de uma página de PDF (caixa normalizada; `None` = sem posição).
#[derive(Clone, Copy, Debug)]
pub struct TextChar {
    pub ch: char,
    pub rect: Option<[f32; 4]>,
}

/// Montador de um novo PDF.
pub struct PdfWriter {
    ptr: NonNull<ffi::FlPdfWriter>,
}

// SAFETY: acesso serializado pelo mutex global da pdfium; não é Sync (uso exclusivo via &mut).
unsafe impl Send for PdfWriter {}

impl Drop for PdfWriter {
    fn drop(&mut self) {
        unsafe { ffi::fl_pdf_writer_free(self.ptr.as_ptr()) }
    }
}

impl PdfWriter {
    pub fn new() -> Result<PdfWriter> {
        NonNull::new(unsafe { ffi::fl_pdf_writer_new() }).map(|ptr| PdfWriter { ptr }).ok_or_else(last_error)
    }
    pub fn add_page(&mut self, src: &PdfDoc, index: usize, quarter_turns_cw: i32) -> Result<()> {
        check(unsafe { ffi::fl_pdf_writer_add_page(self.ptr.as_ptr(), src.ptr.as_ptr(), index as i32, quarter_turns_cw) })
    }
    /// Várias páginas (índice, giro) da mesma origem numa importação só:
    /// recursos compartilhados entre elas entram uma vez no arquivo.
    pub fn add_pages(&mut self, src: &PdfDoc, pages: &[(usize, i32)]) -> Result<()> {
        if pages.is_empty() {
            return Ok(());
        }
        let idx: Vec<i32> = pages.iter().map(|p| p.0 as i32).collect();
        let q: Vec<i32> = pages.iter().map(|p| p.1).collect();
        check(unsafe { ffi::fl_pdf_writer_add_pages(self.ptr.as_ptr(), src.ptr.as_ptr(), idx.as_ptr(), idx.len() as i32, q.as_ptr()) })
    }
    /// Reordena: `order[k]` é o índice atual da página que vai para a posição k.
    pub fn order(&mut self, order: &[usize]) -> Result<()> {
        let o: Vec<i32> = order.iter().map(|&i| i as i32).collect();
        check(unsafe { ffi::fl_pdf_writer_order(self.ptr.as_ptr(), o.as_ptr(), o.len() as i32) })
    }
    pub fn add_image(&mut self, img: &Image, dpi: f64, jpeg_quality: i32, quarter_turns_cw: i32) -> Result<()> {
        check(unsafe {
            ffi::fl_pdf_writer_add_image(self.ptr.as_ptr(), img.ptr.as_ptr(), dpi, jpeg_quality, quarter_turns_cw)
        })
    }
    /// Página com um JPEG embutido como está (sem perda nenhuma).
    pub fn add_jpeg(&mut self, data: &[u8], width: u32, height: u32, dpi: f64) -> Result<()> {
        check(unsafe { ffi::fl_pdf_writer_add_jpeg(self.ptr.as_ptr(), data.as_ptr(), data.len(), width as i32, height as i32, dpi) })
    }
    pub fn page_count(&self) -> usize {
        unsafe { ffi::fl_pdf_writer_page_count(self.ptr.as_ptr()) }.max(0) as usize
    }
    pub fn save(&mut self, path: &Path) -> Result<()> {
        let c = path_c(path)?;
        check(unsafe { ffi::fl_pdf_writer_save(self.ptr.as_ptr(), c.as_ptr()) })
    }
}

// ------------------------------------------------------------------------ NAPS2

/// Scanners de rede (eSCL/AirScan) acessados diretamente pelo IP.
pub mod escl {
    use super::*;

    #[derive(Clone, Debug, Default)]
    pub struct Device {
        pub model: String,
        /// Endereço normalizado (host:porta/caminho).
        pub address: String,
        pub platen: bool,
        pub feeder: bool,
        pub duplex: bool,
    }

    /// Verifica se há um scanner eSCL no endereço (bloqueia alguns segundos).
    pub fn probe(host: &str) -> Result<Device> {
        let h = to_c(host);
        let mut out = std::ptr::null_mut();
        let ok = unsafe { ffi::fl_escl_probe(h.as_ptr(), &mut out) };
        let text = take_cstr(out).unwrap_or_default();
        if ok == 0 {
            return Err(last_error());
        }
        let mut lines = text.lines();
        let model = lines.next().unwrap_or("Scanner").to_string();
        let address = lines.next().unwrap_or(host).to_string();
        let feats = lines.next().unwrap_or("");
        Ok(Device {
            model,
            address,
            platen: feats.contains("platen"),
            feeder: feats.contains("feeder"),
            duplex: feats.contains("duplex"),
        })
    }

    /// Digitaliza e devolve os arquivos de imagem recebidos (bloqueia).
    pub fn scan(host: &str, source: &str, color: &str, dpi: i32, pagesize: &str, out_dir: &Path) -> Result<Vec<PathBuf>> {
        let (h, s, c, p, d) = (to_c(host), to_c(source), to_c(color), to_c(pagesize), path_c(out_dir)?);
        let mut out = std::ptr::null_mut();
        let ok = unsafe { ffi::fl_escl_scan(h.as_ptr(), s.as_ptr(), c.as_ptr(), dpi, p.as_ptr(), d.as_ptr(), &mut out) };
        let text = take_cstr(out).unwrap_or_default();
        if ok == 0 {
            return Err(last_error());
        }
        Ok(text.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect())
    }
}

/// Integração com a janela do Windows (sem barra de título, Mica, Snap Layouts).
/// Em outros sistemas as funções não fazem nada.
pub mod win {
    use super::*;
    use std::ffi::c_void;

    pub fn build() -> u32 {
        unsafe { ffi::fl_win_build() }.max(0) as u32
    }
    /// Windows 11 (fundos Mica/Acrílico disponíveis).
    pub fn supports_backdrop() -> bool {
        build() >= 22000
    }
    /// # Safety
    /// `hwnd` deve ser a janela principal válida do processo.
    pub unsafe fn attach(hwnd: *mut c_void) -> bool {
        unsafe { ffi::fl_win_chrome_attach(hwnd) != 0 }
    }
    /// # Safety
    /// `hwnd` deve ser uma janela válida.
    pub unsafe fn backdrop(hwnd: *mut c_void, kind: i32, dark: bool) -> bool {
        unsafe { ffi::fl_win_chrome_backdrop(hwnd, kind, dark as i32) != 0 }
    }
    /// # Safety
    /// `hwnd` deve ser uma janela válida.
    pub unsafe fn set_maxbutton(hwnd: *mut c_void, rect: Option<[i32; 4]>) {
        let r = rect.unwrap_or([0; 4]);
        unsafe { ffi::fl_win_chrome_set_maxbutton(hwnd, r[0], r[1], r[2], r[3]) }
    }
    /// # Safety
    /// `hwnd` deve ser uma janela válida.
    pub unsafe fn state(hwnd: *mut c_void) -> i32 {
        unsafe { ffi::fl_win_chrome_state(hwnd) }
    }
    /// # Safety
    /// `hwnd` deve ser uma janela válida.
    pub unsafe fn command(hwnd: *mut c_void, cmd: i32) {
        unsafe { ffi::fl_win_chrome_command(hwnd, cmd) }
    }
    /// Cor de destaque do Windows (RGB), se disponível.
    pub fn accent_color() -> Option<[u8; 3]> {
        let v = unsafe { ffi::fl_win_accent_color() };
        if v & 0x0100_0000 == 0 {
            return None;
        }
        Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
    }
}

/// Associação de tipos de arquivo (Windows, só para o usuário atual).
pub mod assoc {
    use super::*;

    /// Definição de um tipo que o app sabe abrir.
    pub struct Spec<'a> {
        pub ext: &'a str,
        pub progid: &'a str,
        pub app_name: &'a str,
        pub type_name: &'a str,
        pub description: &'a str,
        /// Recurso de ícone do executável para os arquivos deste formato
        /// (2 = ícone genérico do tipo).
        pub icon: i32,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct State {
        /// Aparece em "Abrir com" / Aplicativos padrão.
        pub registered: bool,
        /// É o app padrão escolhido pelo usuário.
        pub is_default: bool,
        /// O registro aponta para o executável atual (falso se a pasta mudou).
        pub current_exe: bool,
        /// O ícone dos arquivos gravado é o desta versão do executável.
        pub current_icon: bool,
        /// Padrão escolhido pelo "Abrir com > Procurar": o Explorador mostra o
        /// ícone do app em vez do ícone do formato.
        pub via_open_with: bool,
        /// A miniatura do Explorador está trocada pelo ícone do formato.
        pub no_thumbnail: bool,
    }

    pub fn supported() -> bool {
        cfg!(windows)
    }

    fn exe() -> Result<String> {
        std::env::current_exe().map(|p| p.display().to_string()).map_err(|e| e.to_string())
    }

    pub fn register(s: &Spec) -> Result<()> {
        let exe = to_c(&exe()?);
        let (e, id, app, tn, d) = (to_c(s.ext), to_c(s.progid), to_c(s.app_name), to_c(s.type_name), to_c(s.description));
        let r = unsafe { ffi::fl_assoc_register(e.as_ptr(), id.as_ptr(), app.as_ptr(), exe.as_ptr(), tn.as_ptr(), d.as_ptr(), s.icon) };
        if r == 0 {
            Ok(())
        } else {
            Err(last_error())
        }
    }

    pub fn unregister(s: &Spec) -> Result<()> {
        let exe = to_c(&exe()?);
        let (e, id, app) = (to_c(s.ext), to_c(s.progid), to_c(s.app_name));
        unsafe { ffi::fl_assoc_unregister(e.as_ptr(), id.as_ptr(), app.as_ptr(), exe.as_ptr()) };
        Ok(())
    }

    /// Remove o registro de uma versão antiga, de outro executável (ex.: o
    /// app mudou de nome).
    pub fn unregister_exe(s: &Spec, exe_path: &str) {
        let exe = to_c(exe_path);
        let (e, id, app) = (to_c(s.ext), to_c(s.progid), to_c(s.app_name));
        unsafe { ffi::fl_assoc_unregister(e.as_ptr(), id.as_ptr(), app.as_ptr(), exe.as_ptr()) };
    }

    pub fn state(s: &Spec) -> State {
        let Ok(exe) = exe() else { return State::default() };
        let (e, id, x) = (to_c(s.ext), to_c(s.progid), to_c(&exe));
        let v = unsafe { ffi::fl_assoc_state(e.as_ptr(), id.as_ptr(), x.as_ptr(), s.icon) };
        State {
            registered: v & 1 != 0,
            is_default: v & 2 != 0,
            current_exe: v & 4 != 0,
            current_icon: v & 8 != 0,
            via_open_with: v & 16 != 0,
            no_thumbnail: v & 32 != 0,
        }
    }

    /// Miniaturas no Explorador: `show_frame` = quadro do vídeo (padrão do
    /// Windows); falso = ícone do formato. Devolve true se mudou algo.
    pub fn thumbnails(s: &Spec, show_frame: bool) -> bool {
        let (e, id) = (to_c(s.ext), to_c(s.progid));
        unsafe { ffi::fl_assoc_thumbnails(e.as_ptr(), id.as_ptr(), show_frame as i32) == 1 }
    }

    /// Item no menu de contexto do Explorador para as extensões (".mp4" etc.),
    /// só para o usuário atual. `on` = falso remove.
    pub fn shell_verb(exts: &[&str], verb: &str, label: &str, on: bool) -> Result<()> {
        let exe = to_c(&exe()?);
        let (e, v, l) = (to_c(&exts.join(";")), to_c(verb), to_c(label));
        if unsafe { ffi::fl_shell_verb_set(e.as_ptr(), v.as_ptr(), l.as_ptr(), exe.as_ptr(), on as i32) } == 0 {
            Ok(())
        } else {
            Err(last_error())
        }
    }

    /// 0 ausente · 1 de outro executável (pasta mudou) · 2 deste executável.
    pub fn shell_verb_state(ext: &str, verb: &str) -> i32 {
        let Ok(exe) = exe() else { return 0 };
        let (e, v, x) = (to_c(ext), to_c(verb), to_c(&exe));
        unsafe { ffi::fl_shell_verb_state(e.as_ptr(), v.as_ptr(), x.as_ptr()) }
    }

    /// Abre a página de aplicativos padrão do Windows (onde o usuário escolhe).
    pub fn open_settings(app_name: &str) -> Result<()> {
        let a = to_c(app_name);
        if unsafe { ffi::fl_assoc_open_settings(a.as_ptr()) } == 0 {
            Ok(())
        } else {
            Err("Não foi possível abrir as Configurações do Windows".into())
        }
    }
}

/// Impressão direta: impressoras instaladas no Windows (spooler) e impressoras
/// de rede pelo IP (IPP / IPP Everywhere).
pub mod print {
    use super::*;

    pub use ffi::FlPrintSettings as Settings;

    /// Tamanhos de papel (índice usado pelo núcleo): nome, largura e altura em mm.
    pub const PAPERS: [(&str, f32, f32); 4] = [("A4", 210.0, 297.0), ("Carta", 215.9, 279.4), ("Ofício", 215.9, 355.6), ("A5", 148.0, 210.0)];

    #[derive(Clone, Debug, PartialEq)]
    pub struct Printer {
        pub name: String,
        pub is_default: bool,
    }

    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct Caps {
        pub color: bool,
        pub duplex: bool,
        pub collate: bool,
        pub max_copies: i32,
        /// bit0 A4, bit1 Carta, bit2 Ofício, bit3 A5 (0 = desconhecido).
        pub papers: i32,
        pub offline: bool,
        pub port: String,
        pub driver: String,
    }

    pub fn printers() -> Vec<Printer> {
        let text = take_cstr(unsafe { ffi::fl_printers_list() }).unwrap_or_default();
        text.lines()
            .filter_map(|l| {
                let (n, d) = l.split_once('\t')?;
                Some(Printer { name: n.to_string(), is_default: d == "1" })
            })
            .collect()
    }

    pub fn caps(printer: &str) -> Result<Caps> {
        let p = to_c(printer);
        let mut c: ffi::FlPrinterCaps = unsafe { std::mem::zeroed() };
        if unsafe { ffi::fl_printer_caps(p.as_ptr(), &mut c) } == 0 {
            return Err(last_error());
        }
        let s = |b: &[c_char]| unsafe { CStr::from_ptr(b.as_ptr()) }.to_string_lossy().into_owned();
        Ok(Caps {
            color: c.color != 0,
            duplex: c.duplex != 0,
            collate: c.collate != 0,
            max_copies: c.max_copies,
            papers: c.papers,
            offline: c.offline != 0,
            port: s(&c.port),
            driver: s(&c.driver),
        })
    }

    /// Preferências do driver (janela do fabricante). `Ok(None)` = cancelado.
    pub fn properties(printer: &str, devmode: &[u8]) -> Result<Option<Vec<u8>>> {
        let p = to_c(printer);
        let (mut out, mut len) = (std::ptr::null_mut(), 0usize);
        let r = unsafe { ffi::fl_print_properties(p.as_ptr(), devmode.as_ptr(), devmode.len(), &mut out, &mut len) };
        if r < 0 {
            return Err(last_error());
        }
        if r == 0 || out.is_null() {
            return Ok(None);
        }
        let v = unsafe { std::slice::from_raw_parts(out, len) }.to_vec();
        unsafe { ffi::fl_free(out as *mut _) };
        Ok(Some(v))
    }

    /// Trabalho no spooler do Windows: uma folha (imagem composta) por página.
    pub struct Job {
        ptr: *mut ffi::FlPrintJob,
    }
    unsafe impl Send for Job {}

    impl Job {
        pub fn begin(printer: &str, doc_name: &str, s: &Settings, devmode: &[u8]) -> Result<Job> {
            let (p, d) = (to_c(printer), to_c(doc_name));
            let ptr = unsafe { ffi::fl_print_begin(p.as_ptr(), d.as_ptr(), s, devmode.as_ptr(), devmode.len()) };
            if ptr.is_null() {
                return Err(last_error());
            }
            Ok(Job { ptr })
        }
        pub fn page(&mut self, sheet: &Image) -> Result<()> {
            if unsafe { ffi::fl_print_page(self.ptr, sheet.ptr.as_ptr()) } == 0 {
                return Err(last_error());
            }
            Ok(())
        }
        pub fn finish(mut self) -> Result<()> {
            let p = std::mem::replace(&mut self.ptr, std::ptr::null_mut());
            if unsafe { ffi::fl_print_end(p, 0) } == 0 {
                return Err(last_error());
            }
            Ok(())
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                unsafe { ffi::fl_print_end(self.ptr, 1) };
            }
        }
    }

    /// Impressora de rede (IPP).
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct NetPrinter {
        pub model: String,
        /// host:porta/caminho
        pub address: String,
        pub formats: Vec<String>,
        pub color: bool,
        pub duplex: bool,
        pub media: Vec<String>,
        pub state: String,
        /// Como o verso deve ser enviado em PWG Raster
        /// (normal / rotated / flipped / manual-tumble).
        pub sheet_back: String,
    }

    impl NetPrinter {
        /// Melhor formato que a impressora aceita, na ordem de preferência.
        pub fn best_format(&self) -> Option<&'static str> {
            ["image/pwg-raster", "application/pdf", "image/jpeg", "application/octet-stream"]
                .into_iter()
                .find(|f| self.formats.iter().any(|x| x.eq_ignore_ascii_case(f)))
        }
    }

    pub fn ipp_probe(host: &str) -> Result<NetPrinter> {
        let h = to_c(host);
        let mut out = std::ptr::null_mut();
        let ok = unsafe { ffi::fl_ipp_probe(h.as_ptr(), &mut out) };
        let text = take_cstr(out).unwrap_or_default();
        if ok == 0 {
            return Err(last_error());
        }
        let l: Vec<&str> = text.split('\n').collect();
        let get = |i: usize| l.get(i).copied().unwrap_or("");
        Ok(NetPrinter {
            model: get(0).to_string(),
            address: get(1).to_string(),
            formats: get(2).split_whitespace().map(String::from).collect(),
            color: get(3) == "1",
            duplex: get(4) == "1",
            media: get(5).split_whitespace().map(String::from).collect(),
            state: get(6).to_string(),
            sheet_back: get(7).trim().to_string(),
        })
    }

    /// Envia o documento pronto; devolve o número do trabalho (se informado).
    pub fn ipp_print(address: &str, doc_name: &str, format: &str, s: &Settings, data: &[u8]) -> Result<String> {
        let (a, d, f) = (to_c(address), to_c(doc_name), to_c(format));
        let mut out = std::ptr::null_mut();
        let ok = unsafe { ffi::fl_ipp_print(a.as_ptr(), d.as_ptr(), f.as_ptr(), s, data.as_ptr(), data.len(), &mut out) };
        let text = take_cstr(out).unwrap_or_default();
        if ok == 0 {
            return Err(last_error());
        }
        Ok(text)
    }

    /// Documento PWG Raster em construção.
    pub struct Raster {
        ptr: *mut ffi::FlRaster,
    }
    unsafe impl Send for Raster {}

    impl Raster {
        pub fn new() -> Raster {
            Raster { ptr: unsafe { ffi::fl_raster_new() } }
        }
        pub fn add(&mut self, sheet: &Image, dpi: i32, color: bool, duplex: i32) {
            unsafe { ffi::fl_raster_add(self.ptr, sheet.ptr.as_ptr(), dpi, color as i32, duplex) };
        }
        pub fn bytes(&self) -> Vec<u8> {
            let (mut out, mut len) = (std::ptr::null_mut(), 0usize);
            if unsafe { ffi::fl_raster_take(self.ptr, &mut out, &mut len) } == 0 || out.is_null() {
                return Vec::new();
            }
            let v = unsafe { std::slice::from_raw_parts(out, len) }.to_vec();
            unsafe { ffi::fl_free(out as *mut _) };
            v
        }
    }

    impl Default for Raster {
        fn default() -> Self {
            Raster::new()
        }
    }

    impl Drop for Raster {
        fn drop(&mut self) {
            unsafe { ffi::fl_raster_free(self.ptr) }
        }
    }

    /// Uma imagem posicionada na folha: destino e recorte em px da folha.
    pub struct Placed<'a> {
        pub img: &'a Image,
        pub dest: [i32; 4],
        pub clip: [i32; 4],
    }

    /// Compõe a folha (fundo branco) com as imagens posicionadas.
    pub fn compose(w: u32, h: u32, items: &[Placed], gray: bool) -> Result<Image> {
        let ptrs: Vec<*const ffi::FlImage> = items.iter().map(|i| i.img.ptr.as_ptr() as *const _).collect();
        let rects: Vec<i32> = items.iter().flat_map(|i| i.dest.into_iter().chain(i.clip)).collect();
        Image::wrap(unsafe { ffi::fl_image_compose(w as i32, h as i32, items.len() as i32, ptrs.as_ptr(), rects.as_ptr(), gray as i32) })
    }
}

pub mod naps2 {
    use super::*;

    #[derive(Clone, Debug)]
    pub struct ScanOptions {
        pub driver: String,
        pub device: String,
        pub source: String,
        pub bitdepth: String,
        pub pagesize: String,
        pub dpi: i32,
        pub count: i32,
        /// Endireitar as páginas digitalizadas (opção do NAPS2).
        pub deskew: bool,
    }

    impl Default for ScanOptions {
        fn default() -> Self {
            ScanOptions {
                driver: "wia".into(),
                device: String::new(),
                source: "glass".into(),
                bitdepth: "color".into(),
                pagesize: "a4".into(),
                dpi: 200,
                count: 1,
                deskew: false,
            }
        }
    }

    fn out_result(code: i32, out: *mut c_char) -> Result<String> {
        let text = take_cstr(out).unwrap_or_default();
        if code == 0 {
            Ok(text)
        } else {
            Err(last_error())
        }
    }

    pub fn console_path() -> Option<PathBuf> {
        take_cstr(unsafe { ffi::fl_naps2_console_path() }).map(PathBuf::from)
    }

    /// O idioma de OCR (código Tesseract, ex. "por") já está instalado no NAPS2?
    /// Os modelos ficam em `<NAPS2>/Data/components/tesseract4/{best,fast}/`.
    pub fn ocr_installed(lang: &str) -> bool {
        let Some(console) = console_path() else { return false };
        let Some(root) = console.parent().and_then(|app| app.parent()) else { return false };
        let dir = root.join("Data").join("components").join("tesseract4");
        ["best", "fast"].iter().any(|m| dir.join(m).join(format!("{lang}.traineddata")).is_file())
    }

    /// Uma chamada ao NAPS2.Console por vez (o pré-aquecimento em segundo plano
    /// não pode disputar o scanner com uma digitalização de verdade).
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn locked<T>(what: &str, f: impl FnOnce() -> T) -> T {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        perf::timed(&format!("NAPS2 {what}"), f)
    }

    /// Pré-aquece o NAPS2 em segundo plano: a primeira execução do .NET lê
    /// ~150 MB de bibliotecas do disco (e o antivírus as verifica); depois disso
    /// o Windows as mantém em cache e cada digitalização começa bem mais rápido.
    /// Também prepara o serviço de scanner (WIA/TWAIN). Não faz nada se já
    /// houver outra chamada em andamento.
    pub fn prewarm(driver: &str) {
        if console_path().is_none() || !matches!(driver, "wia" | "twain") {
            return;
        }
        let driver = driver.to_string();
        let _ = std::thread::Builder::new().name("naps2-prewarm".into()).spawn(move || {
            // deixa a janela e o documento abrirem primeiro
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let Ok(_g) = LOCK.try_lock() else { return };
            let d = to_c(&driver);
            let mut out = std::ptr::null_mut();
            perf::timed(&format!("NAPS2 pré-aquecimento ({driver})"), || unsafe { ffi::fl_naps2_list_devices(d.as_ptr(), &mut out) });
            let _ = take_cstr(out);
        });
    }

    pub fn list_devices(driver: &str) -> Result<Vec<String>> {
        let d = to_c(driver);
        let mut out = std::ptr::null_mut();
        let code = locked(&format!("listar dispositivos ({driver})"), || unsafe { ffi::fl_naps2_list_devices(d.as_ptr(), &mut out) });
        let text = out_result(code, out)?;
        Ok(text.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
    }

    pub fn scan(opt: &ScanOptions, out_pdf: &Path) -> Result<String> {
        let mut raw: ffi::FlScanOptions = unsafe { std::mem::zeroed() };
        copy_into(&mut raw.driver, &opt.driver);
        copy_into(&mut raw.device, &opt.device);
        copy_into(&mut raw.source, &opt.source);
        copy_into(&mut raw.bitdepth, &opt.bitdepth);
        copy_into(&mut raw.pagesize, &opt.pagesize);
        raw.dpi = opt.dpi;
        raw.count = opt.count;
        raw.deskew = opt.deskew as i32;
        let p = path_c(out_pdf)?;
        let mut out = std::ptr::null_mut();
        let code = locked(&format!("digitalizar ({}, {} dpi)", opt.driver, opt.dpi), || unsafe { ffi::fl_naps2_scan(&raw, p.as_ptr(), &mut out) });
        out_result(code, out)
    }

    pub fn ocr(in_pdf: &Path, out_pdf: &Path, lang: &str) -> Result<String> {
        let (i, o, l) = (path_c(in_pdf)?, path_c(out_pdf)?, to_c(lang));
        let mut out = std::ptr::null_mut();
        let code = locked(&format!("OCR ({lang})"), || unsafe { ffi::fl_naps2_ocr(i.as_ptr(), o.as_ptr(), l.as_ptr(), &mut out) });
        out_result(code, out)
    }

    pub fn install(component: &str) -> Result<String> {
        let c = to_c(component);
        let mut out = std::ptr::null_mut();
        let code = locked(&format!("instalar {component}"), || unsafe { ffi::fl_naps2_install(c.as_ptr(), &mut out) });
        out_result(code, out)
    }

    pub fn email(in_pdf: &Path, attachment_name: &str) -> Result<String> {
        let (i, n) = (path_c(in_pdf)?, to_c(attachment_name));
        let mut out = std::ptr::null_mut();
        let code = locked("e-mail", || unsafe { ffi::fl_naps2_email(i.as_ptr(), n.as_ptr(), &mut out) });
        out_result(code, out)
    }

    pub fn open_gui() -> Result<()> {
        check(unsafe { ffi::fl_naps2_open_gui() })
    }
}

// --------------------------------------------------------------------------- compressão

/// Compressão de PDF (qpdf + libjpeg-turbo no núcleo C++).
pub mod compress {
    use super::*;
    use std::ffi::c_void;

    pub type Options = ffi::FlCompressOptions;
    pub type Stats = ffi::FlCompressStats;

    /// Níveis prontos: 0 leve · 1 equilibrada · 2 alta · 3 extrema.
    pub fn preset(level: i32) -> Options {
        let mut o = Options::default();
        unsafe { ffi::fl_compress_defaults(level, &mut o) };
        o
    }

    /// Etapa informada durante a compressão.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Stage {
        Opening,
        Analyzing { page: i32, pages: i32 },
        Images { image: i32, images: i32 },
        Writing { percent: i32 },
        Done,
    }

    struct Ctx<'a> {
        f: &'a mut dyn FnMut(f32, Stage),
    }

    extern "C" fn trampoline(user: *mut c_void, fraction: f32, stage: i32, a: i32, b: i32) {
        // SAFETY: `user` aponta para o Ctx vivo durante a chamada de `pdf`.
        let ctx = unsafe { &mut *(user as *mut Ctx) };
        let st = match stage {
            0 => Stage::Opening,
            1 => Stage::Analyzing { page: a, pages: b },
            2 => Stage::Images { image: a, images: b },
            3 => Stage::Writing { percent: a },
            _ => Stage::Done,
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (ctx.f)(fraction, st)));
    }

    /// Comprime `input` em `output`. Nunca gera arquivo maior que o original.
    pub fn pdf(input: &Path, output: &Path, password: Option<&str>, o: &Options, mut progress: impl FnMut(f32, Stage)) -> Result<Stats> {
        let (i, out) = (path_c(input)?, path_c(output)?);
        let pw = password.map(to_c);
        let mut stats = Stats::default();
        let mut ctx = Ctx { f: &mut progress };
        let ok = unsafe {
            ffi::fl_pdf_compress(
                i.as_ptr(),
                out.as_ptr(),
                pw.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
                o,
                &mut stats,
                Some(trampoline),
                &mut ctx as *mut Ctx as *mut c_void,
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(stats)
    }
}

pub mod merge {
    use super::*;
    use std::ffi::c_void;

    pub type Options = ffi::FlMergeOptions;
    pub type Stats = ffi::FlMergeStats;

    /// Um arquivo a mesclar.
    #[derive(Clone, Debug, Default)]
    pub struct Input {
        pub path: PathBuf,
        pub password: Option<String>,
        /// Índices (base 0) na ordem desejada; `None` = todas as páginas.
        pub pages: Option<Vec<i32>>,
        /// Título do marcador do arquivo (`None` = nome do arquivo).
        pub title: Option<String>,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Stage {
        Opening { file: i32, files: i32 },
        Pages { page: i32, pages: i32 },
        Writing { percent: i32 },
        Done,
    }

    struct Ctx<'a> {
        f: &'a mut dyn FnMut(f32, Stage),
    }

    extern "C" fn trampoline(user: *mut c_void, fraction: f32, stage: i32, a: i32, b: i32) {
        // SAFETY: `user` aponta para o Ctx vivo durante a chamada de `pdf`.
        let ctx = unsafe { &mut *(user as *mut Ctx) };
        let st = match stage {
            0 => Stage::Opening { file: a, files: b },
            2 => Stage::Pages { page: a, pages: b },
            3 => Stage::Writing { percent: a },
            _ => Stage::Done,
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (ctx.f)(fraction, st)));
    }

    /// Mescla `inputs` em `output` (pode ser um dos arquivos de entrada).
    pub fn pdf(inputs: &[Input], output: &Path, o: &Options, mut progress: impl FnMut(f32, Stage)) -> Result<Stats> {
        let mut keep: Vec<(CString, Option<CString>, Option<CString>)> = Vec::with_capacity(inputs.len());
        for i in inputs {
            keep.push((path_c(&i.path)?, i.password.as_deref().map(to_c), i.title.as_deref().map(to_c)));
        }
        let raw: Vec<ffi::FlMergeInput> = inputs
            .iter()
            .zip(&keep)
            .map(|(i, (p, pw, t))| ffi::FlMergeInput {
                path: p.as_ptr(),
                password: pw.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
                pages: i.pages.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                page_count: i.pages.as_ref().map_or(0, |v| v.len() as i32),
                title: t.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            })
            .collect();
        let out = path_c(output)?;
        let mut stats = Stats::default();
        let mut ctx = Ctx { f: &mut progress };
        let ok = unsafe {
            ffi::fl_pdf_merge(raw.as_ptr(), raw.len() as i32, out.as_ptr(), o, &mut stats, Some(trampoline), &mut ctx as *mut Ctx as *mut c_void)
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(stats)
    }

    /// Interpreta intervalos como "1-3, 5, 8-" (base 1) para `count` páginas.
    /// Vazio = todas. Aceita ordem decrescente ("5-1").
    pub fn parse_ranges(text: &str, count: usize) -> std::result::Result<Option<Vec<i32>>, String> {
        let t = text.trim();
        if t.is_empty() {
            return Ok(None);
        }
        let n = count as i64;
        let mut out = Vec::new();
        for part in t.split([',', ';']) {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let num = |s: &str, default: i64| -> std::result::Result<i64, String> {
                let s = s.trim();
                if s.is_empty() {
                    return Ok(default);
                }
                if s.eq_ignore_ascii_case("fim") || s.eq_ignore_ascii_case("z") {
                    return Ok(n);
                }
                s.parse::<i64>().map_err(|_| format!("\"{part}\" não é um intervalo válido"))
            };
            let (a, b) = match part.split_once('-') {
                Some((a, b)) => (num(a, 1)?, num(b, n)?),
                None => {
                    let v = num(part, 1)?;
                    (v, v)
                }
            };
            if a < 1 || b < 1 || a > n || b > n {
                return Err(format!("\"{part}\": o arquivo tem {n} página(s)"));
            }
            if a <= b {
                out.extend((a..=b).map(|p| (p - 1) as i32));
            } else {
                out.extend((b..=a).rev().map(|p| (p - 1) as i32));
            }
        }
        if out.is_empty() {
            return Ok(None);
        }
        Ok(Some(out))
    }
}

pub mod split {
    use super::*;
    use std::ffi::{c_char, c_void, CStr};

    pub type Stats = ffi::FlSplitStats;

    /// Onde cortar (as mesmas opções do PDFsam).
    #[derive(Clone, Debug, PartialEq)]
    pub enum Mode {
        /// Após cada página.
        EveryPage,
        /// Após as páginas pares.
        Even,
        /// Após as páginas ímpares.
        Odd,
        /// Após as páginas listadas (base 1).
        After(Vec<i32>),
        /// A cada N páginas.
        EveryN(i32),
        /// Antes de cada marcador do nível (1 = superior) cujo título casa com a expressão.
        Bookmarks { level: i32, regex: String },
        /// Partes de até N bytes.
        Size(i64),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub enum Compression {
        #[default]
        Compress,
        Neutral,
        Uncompress,
    }

    #[derive(Clone, Debug)]
    pub struct Options {
        pub mode: Mode,
        /// Prefixo/modelo do nome; aceita [CURRENTPAGE], [FILENUMBER], [BASENAME],
        /// [BOOKMARK_NAME], [BOOKMARK_NAME_STRICT], [TIMESTAMP], [TOTAL_FILESNUMBER].
        pub name_pattern: String,
        pub compression: Compression,
        /// 0 = igual ao original; 14 = 1.4 … 17 = 1.7, 20 = 2.0.
        pub pdf_version: i32,
        pub discard_bookmarks: bool,
        pub keep_forms: bool,
        pub overwrite: bool,
    }

    impl Default for Options {
        fn default() -> Self {
            Self {
                mode: Mode::EveryPage,
                name_pattern: "PDFsam_".into(),
                compression: Compression::Compress,
                pdf_version: 0,
                discard_bookmarks: false,
                keep_forms: true,
                overwrite: false,
            }
        }
    }

    /// Uma parte gerada (páginas base 1, inclusivas).
    #[derive(Clone, Debug, PartialEq)]
    pub struct Part {
        pub name: String,
        pub first: i32,
        pub last: i32,
        pub bytes: i64,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Stage {
        Opening,
        Planning,
        Part { part: i32, parts: i32 },
        Moving,
        Done,
    }

    struct Ctx<'a> {
        f: &'a mut dyn FnMut(f32, Stage),
        parts: Vec<Part>,
    }

    extern "C" fn trampoline(user: *mut c_void, fraction: f32, stage: i32, a: i32, b: i32) {
        // SAFETY: `user` aponta para o Ctx vivo durante a chamada.
        let ctx = unsafe { &mut *(user as *mut Ctx) };
        let st = match stage {
            0 => Stage::Opening,
            1 => Stage::Planning,
            2 => Stage::Part { part: a, parts: b },
            3 => Stage::Moving,
            _ => Stage::Done,
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (ctx.f)(fraction, st)));
    }

    extern "C" fn on_part(user: *mut c_void, name: *const c_char, first: i32, last: i32, bytes: i64) {
        // SAFETY: idem; `name` é uma string C válida durante a chamada.
        let ctx = unsafe { &mut *(user as *mut Ctx) };
        let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
        ctx.parts.push(Part { name, first, last, bytes });
    }

    fn run(
        input: &Path,
        password: Option<&str>,
        out_dir: Option<&Path>,
        o: &Options,
        dry_run: bool,
        progress: &mut dyn FnMut(f32, Stage),
    ) -> Result<(Stats, Vec<Part>)> {
        let inp = path_c(input)?;
        let pw = password.map(to_c);
        let dir = match out_dir {
            Some(d) => Some(path_c(d)?),
            None => None,
        };
        let pattern = to_c(&o.name_pattern);
        let (mode, after, every, level, regex, max_bytes) = match &o.mode {
            Mode::EveryPage => (0, Vec::new(), 0, 0, None, 0),
            Mode::Even => (1, Vec::new(), 0, 0, None, 0),
            Mode::Odd => (2, Vec::new(), 0, 0, None, 0),
            Mode::After(v) => (3, v.clone(), 0, 0, None, 0),
            Mode::EveryN(n) => (4, Vec::new(), *n, 0, None, 0),
            Mode::Bookmarks { level, regex } => (5, Vec::new(), 0, *level, Some(to_c(regex)), 0),
            Mode::Size(b) => (6, Vec::new(), 0, 0, None, *b),
        };
        let raw = ffi::FlSplitOptions {
            mode,
            after: if after.is_empty() { std::ptr::null() } else { after.as_ptr() },
            after_count: after.len() as i32,
            every,
            level,
            regex: regex.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            max_bytes,
            name_pattern: pattern.as_ptr(),
            compression: match o.compression {
                Compression::Compress => 0,
                Compression::Neutral => 1,
                Compression::Uncompress => 2,
            },
            pdf_version: o.pdf_version,
            discard_bookmarks: o.discard_bookmarks as i32,
            keep_forms: o.keep_forms as i32,
            overwrite: o.overwrite as i32,
            dry_run: dry_run as i32,
        };
        let mut stats = Stats::default();
        let mut ctx = Ctx { f: progress, parts: Vec::new() };
        let ok = unsafe {
            ffi::fl_pdf_split(
                inp.as_ptr(),
                pw.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
                dir.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
                &raw,
                &mut stats,
                Some(trampoline),
                Some(on_part),
                &mut ctx as *mut Ctx as *mut c_void,
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok((stats, ctx.parts))
    }

    /// Divide `input` em arquivos dentro de `out_dir`.
    pub fn pdf(
        input: &Path,
        password: Option<&str>,
        out_dir: &Path,
        o: &Options,
        mut progress: impl FnMut(f32, Stage),
    ) -> Result<(Stats, Vec<Part>)> {
        run(input, password, Some(out_dir), o, false, &mut progress)
    }

    /// Só calcula as partes e os nomes (nada é gravado). No modo por tamanho é uma estimativa.
    pub fn plan(input: &Path, password: Option<&str>, o: &Options) -> Result<Vec<Part>> {
        run(input, password, None, o, true, &mut |_, _| {}).map(|r| r.1)
    }

    /// Quantos marcadores (com destino e título) há em cada nível; índice 0 = nível 1.
    pub fn bookmark_levels(input: &Path, password: Option<&str>) -> Result<Vec<i32>> {
        let inp = path_c(input)?;
        let pw = password.map(to_c);
        let mut counts = [0i32; 32];
        let n = unsafe {
            ffi::fl_pdf_bookmark_levels(inp.as_ptr(), pw.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()), counts.as_mut_ptr(), 32)
        };
        if n < 0 {
            return Err(last_error());
        }
        Ok(counts[..(n.min(32) as usize)].to_vec())
    }

    /// Nome que uma parte recebe (regras do PDFsam), para pré-visualização.
    pub fn name(pattern: &str, original: &str, page: i32, file_number: i32, bookmark: Option<&str>, total: i32) -> String {
        let p = to_c(pattern);
        let o = to_c(original);
        let b = bookmark.map(to_c);
        let mut buf = vec![0u8; 1024];
        let n = unsafe {
            ffi::fl_split_name(
                p.as_ptr(),
                o.as_ptr(),
                page,
                file_number,
                b.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
                total,
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as i32,
            )
        };
        buf.truncate((n.max(0) as usize).min(1023));
        String::from_utf8_lossy(&buf).into_owned()
    }

    /// Interpreta "2, 5, 9" (páginas após as quais cortar).
    pub fn parse_pages(text: &str) -> std::result::Result<Vec<i32>, String> {
        let mut out = Vec::new();
        for part in text.split([',', ';', ' ']) {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            match part.parse::<i32>() {
                Ok(v) if v > 0 => out.push(v),
                _ => return Err(format!("\"{part}\" não é um número de página válido")),
            }
        }
        if out.is_empty() {
            return Err("Informe ao menos um número de página".into());
        }
        Ok(out)
    }
}

/// Formata tamanho de arquivo em pt-BR.
pub mod protect {
    use super::*;
    use std::ffi::c_void;

    pub type Permissions = ffi::FlPermissions;
    pub type Info = ffi::FlSecurityInfo;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Algorithm {
        Aes256,
        Aes128,
        Rc4,
    }

    impl Algorithm {
        pub fn code(self) -> i32 {
            match self {
                Algorithm::Aes256 => 0,
                Algorithm::Aes128 => 1,
                Algorithm::Rc4 => 2,
            }
        }
        pub fn from_code(c: i32) -> Self {
            match c {
                1 => Algorithm::Aes128,
                2 => Algorithm::Rc4,
                _ => Algorithm::Aes256,
            }
        }
    }

    pub const PRINT_NONE: i32 = 0;
    pub const PRINT_LOW: i32 = 1;
    pub const PRINT_HIGH: i32 = 2;

    pub fn all_allowed() -> Permissions {
        Permissions { print: PRINT_HIGH, copy: 1, modify: 1, annotate: 1, fill_forms: 1, assemble: 1, accessibility: 1 }
    }

    pub fn is_restricted(p: &Permissions) -> bool {
        *p != all_allowed()
    }

    #[derive(Clone, Debug)]
    pub struct Options {
        /// Senha para abrir (vazia = abre sem senha).
        pub user_password: String,
        /// Senha de permissões (vazia = igual à senha para abrir).
        pub owner_password: String,
        pub algorithm: Algorithm,
        pub perms: Permissions,
        pub encrypt_metadata: bool,
    }

    impl Default for Options {
        fn default() -> Self {
            Self {
                user_password: String::new(),
                owner_password: String::new(),
                algorithm: Algorithm::Aes256,
                perms: all_allowed(),
                encrypt_metadata: true,
            }
        }
    }

    /// Erro devolvido pelo núcleo quando falta a senha ou ela está errada.
    pub fn is_password_error(e: &str) -> bool {
        e == "senha"
    }

    struct Ctx<'a> {
        f: &'a mut dyn FnMut(f32),
    }

    extern "C" fn trampoline(user: *mut c_void, fraction: f32, _stage: i32, _a: i32, _b: i32) {
        // SAFETY: `user` aponta para o Ctx vivo durante a chamada.
        let ctx = unsafe { &mut *(user as *mut Ctx) };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (ctx.f)(fraction)));
    }

    fn pw_ptr(p: &Option<CString>) -> *const std::ffi::c_char {
        p.as_ref().map_or(std::ptr::null(), |p| p.as_ptr())
    }

    /// Estado de segurança do PDF. `Err("senha")` quando é preciso (outra) senha.
    pub fn info(input: &Path, password: Option<&str>) -> Result<Info> {
        let i = path_c(input)?;
        let pw = password.map(to_c);
        let mut out = Info::default();
        if unsafe { ffi::fl_pdf_security_info(i.as_ptr(), pw_ptr(&pw), &mut out) } == 0 {
            return Err(last_error());
        }
        Ok(out)
    }

    /// Grava `output` criptografado. `password` abre a origem (se protegida).
    pub fn pdf(input: &Path, password: Option<&str>, output: &Path, o: &Options, mut progress: impl FnMut(f32)) -> Result<()> {
        let (i, out) = (path_c(input)?, path_c(output)?);
        let pw = password.map(to_c);
        let (up, op) = (to_c(&o.user_password), to_c(&o.owner_password));
        let opts = ffi::FlProtectOptions {
            user_password: up.as_ptr(),
            owner_password: op.as_ptr(),
            algorithm: o.algorithm.code(),
            perms: o.perms,
            encrypt_metadata: o.encrypt_metadata as i32,
        };
        let mut ctx = Ctx { f: &mut progress };
        let ok = unsafe {
            ffi::fl_pdf_protect(i.as_ptr(), pw_ptr(&pw), out.as_ptr(), &opts, Some(trampoline), &mut ctx as *mut Ctx as *mut c_void)
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(())
    }

    /// Grava `output` sem criptografia (precisa da senha de permissões se houver restrições).
    pub fn remove(input: &Path, password: Option<&str>, output: &Path, mut progress: impl FnMut(f32)) -> Result<()> {
        let (i, out) = (path_c(input)?, path_c(output)?);
        let pw = password.map(to_c);
        let mut ctx = Ctx { f: &mut progress };
        let ok = unsafe {
            ffi::fl_pdf_unprotect(i.as_ptr(), pw_ptr(&pw), out.as_ptr(), Some(trampoline), &mut ctx as *mut Ctx as *mut c_void)
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(())
    }

    /// Senha aleatória forte (gerador criptográfico), sem caracteres ambíguos.
    pub fn generate_password(len: usize) -> String {
        const SETS: [&[u8]; 4] = [b"ABCDEFGHJKLMNPQRSTUVWXYZ", b"abcdefghijkmnopqrstuvwxyz", b"23456789", b"!@#$%&*-_+=?"];
        let all: Vec<u8> = SETS.concat();
        let len = len.max(8);
        loop {
            let mut buf = vec![0u8; len * 2];
            unsafe { ffi::fl_random_bytes(buf.as_mut_ptr(), buf.len() as i32) };
            // rejeição para não enviesar a escolha
            let limit = 256 - 256 % all.len();
            let pw: Vec<u8> = buf.iter().filter(|&&b| (b as usize) < limit).map(|&b| all[b as usize % all.len()]).take(len).collect();
            if pw.len() == len && SETS.iter().all(|set| pw.iter().any(|c| set.contains(c))) {
                return String::from_utf8(pw).unwrap();
            }
        }
    }

    /// Força estimada: 0 fraca · 1 razoável · 2 boa · 3 forte (e os bits estimados).
    pub fn strength(pw: &str) -> (u8, f64) {
        if pw.is_empty() {
            return (0, 0.0);
        }
        let (mut lo, mut up, mut dg, mut sy, mut other) = (false, false, false, false, false);
        for c in pw.chars() {
            if c.is_ascii_lowercase() {
                lo = true
            } else if c.is_ascii_uppercase() {
                up = true
            } else if c.is_ascii_digit() {
                dg = true
            } else if c.is_ascii() {
                sy = true
            } else {
                other = true
            }
        }
        let pool = lo as u32 * 26 + up as u32 * 26 + dg as u32 * 10 + sy as u32 * 32 + other as u32 * 64;
        // caracteres repetidos/sequências valem menos
        let chars: Vec<char> = pw.chars().collect();
        let mut eff = 0.0;
        for (k, c) in chars.iter().enumerate() {
            let rep = k > 0 && (chars[k - 1] == *c || (chars[k - 1] as i64 - *c as i64).abs() == 1);
            eff += if rep { 0.3 } else { 1.0 };
        }
        let bits = eff * (pool.max(1) as f64).log2();
        let lvl = if bits < 36.0 { 0 } else if bits < 56.0 { 1 } else if bits < 76.0 { 2 } else { 3 };
        (lvl, bits)
    }
}

pub mod redact {
    use super::*;
    use std::ffi::c_void;

    pub type Stats = ffi::FlRedactStats;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Pattern {
        Solid,
        Hatch,
        Cross,
    }

    /// Área a tarjar, em pontos do PDF (página 0..).
    #[derive(Clone, Copy, Debug)]
    pub struct Area {
        pub page: usize,
        pub rect: [f32; 4],
    }

    #[derive(Clone, Debug)]
    pub struct Options {
        pub areas: Vec<Area>,
        pub fill: [u8; 3],
        pub ink: [u8; 3],
        pub pattern: Pattern,
        pub border: bool,
        pub label: String,
        /// Termos trocados por ███ em marcadores, metadados e comentários.
        pub terms: Vec<String>,
        pub remove_vectors: bool,
        pub remove_metadata: bool,
        pub remove_attachments: bool,
        pub remove_javascript: bool,
        pub remove_annotations: bool,
        pub remove_forms: bool,
        pub remove_bookmarks: bool,
        pub remove_structure: bool,
    }

    impl Default for Options {
        fn default() -> Self {
            Self {
                areas: Vec::new(),
                fill: [0, 0, 0],
                ink: [255, 255, 255],
                pattern: Pattern::Solid,
                border: false,
                label: String::new(),
                terms: Vec::new(),
                remove_vectors: false,
                remove_metadata: true,
                remove_attachments: false,
                remove_javascript: true,
                remove_annotations: false,
                remove_forms: false,
                remove_bookmarks: false,
                remove_structure: true,
            }
        }
    }

    fn rgb(c: [u8; 3]) -> u32 {
        (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32
    }

    struct Ctx<'a> {
        f: &'a mut dyn FnMut(f32),
    }

    extern "C" fn trampoline(user: *mut c_void, fraction: f32, _stage: i32, _a: i32, _b: i32) {
        // SAFETY: `user` aponta para o Ctx vivo durante a chamada.
        let ctx = unsafe { &mut *(user as *mut Ctx) };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (ctx.f)(fraction)));
    }

    /// Remove o conteúdo sob as áreas e grava `output` com as tarjas.
    pub fn pdf(input: &Path, password: Option<&str>, output: &Path, o: &Options, mut progress: impl FnMut(f32)) -> Result<Stats> {
        let (i, out) = (path_c(input)?, path_c(output)?);
        let pw = password.map(to_c);
        let rects: Vec<ffi::FlRedactRect> = o
            .areas
            .iter()
            .map(|a| ffi::FlRedactRect { page: a.page as i32, x0: a.rect[0], y0: a.rect[1], x1: a.rect[2], y1: a.rect[3] })
            .collect();
        let label = to_c(&o.label);
        let terms: Vec<CString> = o.terms.iter().filter(|t| !t.is_empty()).map(|t| to_c(t)).collect();
        let term_ptrs: Vec<*const std::ffi::c_char> = terms.iter().map(|t| t.as_ptr()).collect();
        let opts = ffi::FlRedactOptions {
            rects: rects.as_ptr(),
            rect_count: rects.len() as i32,
            fill_rgb: rgb(o.fill),
            ink_rgb: rgb(o.ink),
            pattern: match o.pattern {
                Pattern::Solid => 0,
                Pattern::Hatch => 1,
                Pattern::Cross => 2,
            },
            border: o.border as i32,
            label: label.as_ptr(),
            terms: term_ptrs.as_ptr(),
            term_count: term_ptrs.len() as i32,
            remove_vectors: o.remove_vectors as i32,
            remove_metadata: o.remove_metadata as i32,
            remove_attachments: o.remove_attachments as i32,
            remove_javascript: o.remove_javascript as i32,
            remove_annotations: o.remove_annotations as i32,
            remove_forms: o.remove_forms as i32,
            remove_bookmarks: o.remove_bookmarks as i32,
            remove_structure: o.remove_structure as i32,
        };
        let mut stats = Stats::default();
        let mut ctx = Ctx { f: &mut progress };
        let ok = unsafe {
            ffi::fl_pdf_redact(
                i.as_ptr(),
                pw.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
                out.as_ptr(),
                &opts,
                &mut stats,
                Some(trampoline),
                &mut ctx as *mut Ctx as *mut c_void,
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(stats)
    }
}

pub fn human_size(bytes: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{:.1} {}", v, U[i]).replace('.', ",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_names() {
        use split::name as n;
        // mesmos resultados do NameGenerator do Sejda/PDFsam
        assert_eq!(n("PDFsam_", "doc.pdf", 3, 2, None, 5), "3_PDFsam_doc.pdf");
        assert_eq!(n("", "doc.pdf", 1, 1, None, 1), "1_doc.pdf");
        assert_eq!(n("parte_[FILENUMBER]", "doc.pdf", 7, 2, None, 5), "parte_2.pdf");
        assert_eq!(n("[BASENAME]_[CURRENTPAGE###]", "a.b.pdf", 7, 2, None, 5), "a.b_007.pdf");
        assert_eq!(n("p[CURRENTPAGE-1]", "x.pdf", 5, 1, None, 1), "p4.pdf");
        assert_eq!(n("[FILENUMBER]de[TOTAL_FILESNUMBER]", "x.pdf", 5, 2, None, 9), "2de9.pdf");
        assert_eq!(n("[BOOKMARK_NAME]", "x.pdf", 5, 2, Some("Cap. 1: A/B?"), 9), "Cap. 1 AB.pdf");
        assert_eq!(n("[BOOKMARK_NAME_STRICT]", "x.pdf", 5, 2, Some("Cap. 1: Ação"), 9), "Cap 1 Ao.pdf");
        // sem marcador na parte: usa o nome do arquivo (o Sejda deixaria o texto literal)
        assert_eq!(n("[BOOKMARK_NAME]", "x.pdf", 1, 1, None, 9), "1_x.pdf");
        assert_eq!(split::parse_pages("2, 5;9"), Ok(vec![2, 5, 9]));
        assert!(split::parse_pages("0").is_err());
        assert!(split::parse_pages("").is_err());
    }

    #[test]
    fn protect_roundtrip() {
        use protect::*;
        let dir = std::env::temp_dir().join(format!("fl-protect-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.pdf");
        std::fs::write(&src, b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n").unwrap();
        let i = info(&src, None).unwrap();
        assert_eq!((i.encrypted, i.pages), (0, 1));
        // nada a fazer sem senha
        let out = dir.join("b.pdf");
        assert!(pdf(&src, None, &out, &Options::default(), |_| {}).is_err());
        // restrição sem senha de permissões é recusada
        let mut o = Options { user_password: "abrir ção".into(), ..Default::default() };
        o.perms.copy = 0;
        assert!(pdf(&src, None, &out, &o, |_| {}).is_err());
        o.owner_password = "dono".into();
        for alg in [Algorithm::Aes256, Algorithm::Aes128, Algorithm::Rc4] {
            o.algorithm = alg;
            pdf(&src, None, &out, &o, |_| {}).unwrap();
            assert!(is_password_error(&info(&out, None).unwrap_err()));
            let u = info(&out, Some("abrir ção")).unwrap();
            assert_eq!((u.encrypted, u.needs_password, u.owner, u.restricted, u.perms.copy, u.algorithm), (1, 1, 0, 1, 0, alg.code()));
            // sem a senha de permissões não remove nem troca
            assert!(remove(&out, Some("abrir ção"), &dir.join("c.pdf"), |_| {}).is_err());
            assert!(info(&out, Some("dono")).unwrap().owner == 1);
            remove(&out, Some("dono"), &dir.join("c.pdf"), |_| {}).unwrap();
            assert_eq!(info(&dir.join("c.pdf"), None).unwrap().encrypted, 0);
        }
        // proteger por cima do próprio arquivo
        pdf(&out, Some("dono"), &out, &Options { user_password: "x1".into(), ..Default::default() }, |_| {}).unwrap();
        assert_eq!(info(&out, Some("x1")).unwrap().restricted, 0);
        let g = generate_password(16);
        assert_eq!(g.chars().count(), 16);
        assert_eq!(strength(&g).0, 3);
        assert_eq!(strength("123456").0, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn redact_removes_only_covered_glyphs() {
        use redact::*;
        let dir = std::env::temp_dir().join(format!("fl-redact-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.pdf");
        // Helvetica sem /Widths: posições pelas métricas AFM embutidas no núcleo
        let content = "BT /F1 12 Tf 100 100 Td (Hello Secret World) Tj ET";
        let raw = format!(
            "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
             3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 200]/Resources<</Font<</F1 4 0 R>>>>/Contents 5 0 R>>endobj\n\
             4 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj\n5 0 obj<</Length {}>>stream\n{content}\nendstream endobj\n\
             trailer<</Root 1 0 R/Info<</Title(Contrato Secret)>>>>\n%%EOF\n",
            content.len() + 1
        );
        std::fs::write(&src, raw).unwrap();
        let out = dir.join("b.pdf");
        // "Secret" vai de x≈130,7 a 165,4 ("Hello " = 2556/1000 em × 12 pt)
        let o = Options {
            areas: vec![Area { page: 0, rect: [131.0, 97.0, 165.0, 110.0] }],
            label: "X".into(),
            terms: vec!["secret".into()],
            remove_metadata: false,
            ..Default::default()
        };
        let st = pdf(&src, None, &out, &o, |_| {}).unwrap();
        assert_eq!((st.pages, st.rects, st.glyphs, st.text_ops), (1, 1, 6, 0));
        assert_eq!(st.items_scrubbed, 1); // título nos metadados
        if crate::pdf_init().is_ok() {
            let d = PdfDoc::open(&out, None).unwrap();
            let t: String = d.page_text(0).unwrap().iter().map(|c| c.ch).collect();
            assert!(t.contains("Hello") && t.contains("World") && !t.contains("Secret"), "{t}");
            // "World" continua no mesmo lugar (deslocamento no TJ)
            let w = d.page_text(0).unwrap().into_iter().find(|c| c.ch == 'W').and_then(|c| c.rect).unwrap();
            let (x, _) = d.display_to_page(0, w[0], w[1]).unwrap();
            assert!((x - 168.7).abs() < 1.5, "W em {x}");
        }
        // página protegida com restrições exige a senha de permissões
        let po = protect::Options { owner_password: "dono".into(), perms: protect::Permissions { modify: 0, ..protect::all_allowed() }, ..Default::default() };
        protect::pdf(&src, None, &dir.join("p.pdf"), &po, |_| {}).unwrap();
        assert!(pdf(&dir.join("p.pdf"), None, &out, &o, |_| {}).is_err());
        pdf(&dir.join("p.pdf"), Some("dono"), &out, &o, |_| {}).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_ranges() {
        use merge::parse_ranges as p;
        assert_eq!(p("", 5), Ok(None));
        assert_eq!(p("1-3, 5", 5), Ok(Some(vec![0, 1, 2, 4])));
        assert_eq!(p("4-", 5), Ok(Some(vec![3, 4])));
        assert_eq!(p("-2", 5), Ok(Some(vec![0, 1])));
        assert_eq!(p("3-1", 5), Ok(Some(vec![2, 1, 0])));
        assert_eq!(p("2-fim", 3), Ok(Some(vec![1, 2])));
        assert!(p("7", 5).is_err());
        assert!(p("a", 5).is_err());
    }

    /// Requer FILUME_TEST_PDF (um PDF com texto) e a pdfium (FILUME_PDFIUM).
    #[test]
    fn pdf_text_extraction() {
        let Some(path) = std::env::var_os("FILUME_TEST_PDF") else { return };
        if pdf_init().is_err() {
            return;
        }
        let doc = PdfDoc::open(Path::new(&path), None).map_err(|e| e.message).unwrap();
        let chars = doc.page_text(0).unwrap();
        let text: String = chars.iter().map(|c| c.ch).collect();
        println!("{} chars: {:?}", chars.len(), &text.chars().take(80).collect::<String>());
        let first = chars.iter().find_map(|c| c.rect).unwrap();
        println!("first box {first:?}");
        assert!(!text.trim().is_empty());
        assert!(first.iter().all(|v| (0.0..=1.0).contains(v)));
    }

    #[test]
    fn image_roundtrip() {
        let px = vec![255u8; 4 * 4 * 4];
        let img = Image::from_rgba(4, 4, &px).unwrap();
        let r = img.rotate(1).unwrap();
        assert_eq!(r.size(), [4, 4]);
        let c = img.crop(1, 1, 2, 3).unwrap();
        assert_eq!(c.size(), [2, 3]);
        assert_eq!(c.pixels().len(), 2 * 3 * 4);
        assert!(Image::from_rgba(5, 5, &px).is_err());
    }

    #[test]
    fn detects_self() {
        let me = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs");
        let info = detect(&me).unwrap();
        assert_eq!(info.kind, Kind::Text);
        assert_eq!(human_size(1536), "1,5 KB");
    }

    #[test]
    fn deskew_detects_tilt() {
        // "página" com linhas de texto simuladas (traços escuros horizontais)
        let (w, h) = (900u32, 1200u32);
        let mut px = vec![255u8; (w * h * 4) as usize];
        for line in 0..28 {
            let y0 = 80 + line * 38;
            for y in y0..y0 + 9 {
                for x in 90..810 {
                    if (x / 23) % 5 == 4 {
                        continue; // espaços entre "palavras"
                    }
                    let i = ((y * w + x) * 4) as usize;
                    px[i] = 20;
                    px[i + 1] = 20;
                    px[i + 2] = 20;
                }
            }
        }
        let img = Image::from_rgba(w, h, &px).unwrap();
        assert_eq!(img.skew_angle(), 0.0);
        let tilted = img.rotate_free(3.0, 255).unwrap();
        let a = tilted.skew_angle();
        assert!((a - 3.0).abs() < 0.3, "ângulo detectado {a}");
        let (fixed, corr) = tilted.deskew().unwrap();
        assert!((corr - 3.0).abs() < 0.3);
        assert!(fixed.skew_angle().abs() < 0.3);
        let neg = img.rotate_free(-5.5, 255).unwrap();
        assert!((neg.skew_angle() + 5.5).abs() < 0.3, "{}", neg.skew_angle());
    }
}
