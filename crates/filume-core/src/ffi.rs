//! Declarações cruas do C ABI (espelho de core/include/filume_core.h).
//! Nada aqui é seguro: use os tipos do módulo raiz.
#![allow(non_camel_case_types, dead_code)]

use std::ffi::c_void;
use std::os::raw::{c_char, c_double, c_float, c_int};

#[repr(C)]
pub struct FlImage {
    _private: [u8; 0],
}
#[repr(C)]
pub struct FlPdf {
    _private: [u8; 0],
}
#[repr(C)]
pub struct FlEdit {
    _p: [u8; 0],
}
#[repr(C)]
pub struct FlAnnot {
    _p: [u8; 0],
}
#[repr(C)]
pub struct FlPdfWriter {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FlFileInfo {
    pub kind: i32,
    pub detect: i32,
    pub size: u64,
    pub exists: i32,
    pub is_dir: i32,
    pub format: [c_char; 48],
    pub label: [c_char; 96],
    pub mime: [c_char; 64],
    pub ext: [c_char; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FlAppInfo {
    pub id: [c_char; 32],
    pub name: [c_char; 48],
    pub tagline: [c_char; 128],
    pub exe: [c_char; 48],
    pub kinds: u32,
    pub accent: u32,
    pub available: i32,
    pub planned: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FlRoute {
    pub primary: [c_char; 32],
    pub fallback: [c_char; 32],
    pub use_system: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FlRecent {
    pub path: [c_char; 1024],
    pub app_id: [c_char; 32],
    pub when: i64,
    pub kind: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FlScanOptions {
    pub driver: [c_char; 16],
    pub device: [c_char; 256],
    pub source: [c_char; 16],
    pub bitdepth: [c_char; 16],
    pub pagesize: [c_char; 16],
    pub dpi: i32,
    pub count: i32,
    pub deskew: i32,
}

#[repr(C)]
pub struct FlScanRequest {
    pub driver: [c_char; 16],
    pub device: [c_char; 512],
    pub source: [c_char; 16],
    pub bitdepth: [c_char; 16],
    pub pagesize: [c_char; 16],
    pub dpi: i32,
    pub deskew: i32,
    pub jpeg_quality: i32,
    pub out_dir: [c_char; 1024],
}

#[repr(C)]
pub struct FlScanPage {
    pub index: i32,
    pub pdf_path: *const c_char,
    pub width: i32,
    pub height: i32,
    pub dpi: f64,
    pub passthrough: i32,
    pub skew: f64,
}

#[repr(C)]
pub struct FlScanCallbacks {
    pub user: *mut std::ffi::c_void,
    pub page_start: Option<unsafe extern "C" fn(*mut std::ffi::c_void, i32)>,
    pub progress: Option<unsafe extern "C" fn(*mut std::ffi::c_void, i32, f32)>,
    pub page: Option<unsafe extern "C" fn(*mut std::ffi::c_void, *const FlScanPage)>,
}

extern "C" {
    pub fn fl_scan_run(req: *const FlScanRequest, cb: *const FlScanCallbacks, cancel: *const i32) -> c_int;
    pub fn fl_scan_devices(driver: *const c_char) -> *mut c_char;
}

extern "C" {
    pub fn fl_compress_defaults(level: i32, out: *mut FlCompressOptions);
    pub fn fl_pdf_compress(
        input: *const c_char,
        output: *const c_char,
        password: *const c_char,
        opts: *const FlCompressOptions,
        stats: *mut FlCompressStats,
        progress: FlCompressProgress,
        user: *mut c_void,
    ) -> c_int;

    pub fn fl_pdf_merge(
        inputs: *const FlMergeInput,
        n: i32,
        output: *const c_char,
        opts: *const FlMergeOptions,
        stats: *mut FlMergeStats,
        progress: FlCompressProgress,
        user: *mut c_void,
    ) -> c_int;

    pub fn fl_pdf_split(
        input: *const c_char,
        password: *const c_char,
        out_dir: *const c_char,
        opts: *const FlSplitOptions,
        stats: *mut FlSplitStats,
        progress: FlCompressProgress,
        part: FlSplitPart,
        user: *mut c_void,
    ) -> c_int;
    pub fn fl_pdf_security_info(input: *const c_char, password: *const c_char, out: *mut FlSecurityInfo) -> c_int;
    pub fn fl_pdf_protect(
        input: *const c_char,
        password: *const c_char,
        out: *const c_char,
        opts: *const FlProtectOptions,
        progress: FlCompressProgress,
        user: *mut c_void,
    ) -> c_int;
    pub fn fl_pdf_unprotect(
        input: *const c_char,
        password: *const c_char,
        out: *const c_char,
        progress: FlCompressProgress,
        user: *mut c_void,
    ) -> c_int;
    pub fn fl_random_bytes(out: *mut u8, n: i32);
    pub fn fl_pdf_redact(
        input: *const c_char,
        password: *const c_char,
        out: *const c_char,
        opts: *const FlRedactOptions,
        stats: *mut FlRedactStats,
        progress: FlCompressProgress,
        user: *mut c_void,
    ) -> c_int;
    pub fn fl_pdf_display_to_page(doc: *const FlPdf, index: i32, nx: f32, ny: f32, x: *mut f64, y: *mut f64) -> c_int;
    pub fn fl_pdf_bookmark_levels(input: *const c_char, password: *const c_char, counts: *mut i32, max: i32) -> i32;
    pub fn fl_split_name(
        pattern: *const c_char,
        original: *const c_char,
        page: i32,
        file_number: i32,
        bookmark: *const c_char,
        total_files: i32,
        out: *mut c_char,
        cap: i32,
    ) -> i32;

    pub fn fl_version() -> *const c_char;
    pub fn fl_last_error() -> *const c_char;
    pub fn fl_free(p: *mut std::ffi::c_void);
    pub fn fl_exe_dir() -> *mut c_char;
    pub fn fl_data_dir() -> *mut c_char;
    pub fn fl_temp_dir() -> *mut c_char;

    pub fn fl_detect_file(path: *const c_char, out: *mut FlFileInfo) -> c_int;
    pub fn fl_kind_name(kind: i32) -> *const c_char;

    pub fn fl_app_count() -> c_int;
    pub fn fl_app_get(index: c_int, out: *mut FlAppInfo) -> c_int;
    pub fn fl_app_find(id: *const c_char, out: *mut FlAppInfo) -> c_int;
    pub fn fl_route(info: *const FlFileInfo, out: *mut FlRoute) -> c_int;
    pub fn fl_launch_app(app_id: *const c_char, paths: *const *const c_char, count: i32) -> c_int;
    pub fn fl_shell_open(path: *const c_char) -> c_int;
    pub fn fl_shell_print(path: *const c_char) -> c_int;
    pub fn fl_shell_reveal(path: *const c_char) -> c_int;

    pub fn fl_setting_get(key: *const c_char) -> *mut c_char;
    pub fn fl_setting_set(key: *const c_char, value: *const c_char) -> c_int;
    pub fn fl_recent_add(path: *const c_char, app_id: *const c_char, kind: i32) -> c_int;
    pub fn fl_recent_count() -> c_int;
    pub fn fl_recent_get(index: c_int, out: *mut FlRecent) -> c_int;
    pub fn fl_recent_clear() -> c_int;

    pub fn fl_image_load(path: *const c_char) -> *mut FlImage;
    pub fn fl_image_load_memory(data: *const u8, len: usize) -> *mut FlImage;
    pub fn fl_image_frame_count(path: *const c_char) -> i32;
    pub fn fl_image_load_frame(path: *const c_char, frame: i32) -> *mut FlImage;
    pub fn fl_image_from_rgba(w: i32, h: i32, rgba: *const u8) -> *mut FlImage;
    pub fn fl_image_clone(img: *const FlImage) -> *mut FlImage;
    pub fn fl_image_free(img: *mut FlImage);
    pub fn fl_image_width(img: *const FlImage) -> i32;
    pub fn fl_image_height(img: *const FlImage) -> i32;
    pub fn fl_image_pixels(img: *const FlImage) -> *const u8;
    pub fn fl_image_rotate(img: *const FlImage, q: i32) -> *mut FlImage;
    pub fn fl_image_flip(img: *const FlImage, horizontal: i32) -> *mut FlImage;
    pub fn fl_image_resize_fit(img: *const FlImage, w: i32, h: i32) -> *mut FlImage;
    pub fn fl_image_crop(img: *const FlImage, x: i32, y: i32, w: i32, h: i32) -> *mut FlImage;
    pub fn fl_image_adjust(img: *const FlImage, brightness: c_float, contrast: c_float) -> *mut FlImage;
    pub fn fl_image_grayscale(img: *const FlImage) -> *mut FlImage;
    pub fn fl_image_threshold(img: *const FlImage, t: i32) -> *mut FlImage;
    pub fn fl_image_invert(img: *const FlImage) -> *mut FlImage;
    pub fn fl_image_sharpen(img: *const FlImage, amount: c_float) -> *mut FlImage;
    pub fn fl_image_save(img: *const FlImage, path: *const c_char, format: i32, quality: i32) -> c_int;
    pub fn fl_image_encode(img: *const FlImage, format: i32, quality: i32, len: *mut usize) -> *mut u8;

    pub fn fl_pdf_init() -> c_int;
    pub fn fl_pdf_available() -> c_int;
    pub fn fl_pdf_library_path() -> *mut c_char;
    pub fn fl_pdf_open(path: *const c_char, password: *const c_char) -> *mut FlPdf;
    pub fn fl_pdf_open_memory(data: *const u8, len: usize, password: *const c_char) -> *mut FlPdf;
    pub fn fl_edit_open(path: *const c_char, password: *const c_char) -> *mut FlEdit;
    pub fn fl_edit_close(e: *mut FlEdit);
    pub fn fl_edit_page_count(e: *mut FlEdit) -> i32;
    pub fn fl_edit_blocks(e: *mut FlEdit, page: i32) -> *mut c_char;
    pub fn fl_edit_apply(e: *mut FlEdit, page: i32, block: i32, spec: *const c_char, commit: i32, pdf: *mut *mut u8, pdf_len: *mut usize) -> *mut c_char;
    pub fn fl_edit_set_field(e: *mut FlEdit, page: i32, annot: i32, value: *const c_char) -> i32;
    pub fn fl_edit_undo(e: *mut FlEdit) -> i32;
    pub fn fl_edit_redo(e: *mut FlEdit) -> i32;
    pub fn fl_edit_history(e: *mut FlEdit, redo: *mut i32) -> i32;
    pub fn fl_edit_page_pdf(e: *mut FlEdit, page: i32, len: *mut usize) -> *mut u8;
    pub fn fl_edit_save(e: *mut FlEdit, path: *const c_char) -> i32;
    pub fn fl_edit_font_families() -> *mut c_char;
    pub fn fl_annot_open(path: *const c_char, password: *const c_char) -> *mut FlAnnot;
    pub fn fl_annot_close(a: *mut FlAnnot);
    pub fn fl_annot_info(a: *mut FlAnnot) -> *mut c_char;
    pub fn fl_annot_set_field(a: *mut FlAnnot, id: i32, value: *const c_char) -> *mut c_char;
    pub fn fl_annot_hide(a: *mut FlAnnot, id: i32, hidden: i32) -> i32;
    pub fn fl_annot_page_pdf(a: *mut FlAnnot, page: i32, marks: *const c_char, len: *mut usize) -> *mut u8;
    pub fn fl_annot_save(a: *mut FlAnnot, path: *const c_char, marks: *const c_char, flatten: i32, warn: *mut *mut c_char) -> i32;
    pub fn fl_annot_font(font: *const c_char) -> *mut c_char;
    pub fn fl_pdf_fix_forms(path: *const c_char) -> i32;
    pub fn fl_pdf_form_type(doc: *const FlPdf) -> i32;
    pub fn fl_edit_objects(e: *mut FlEdit, page: i32) -> *mut c_char;
    pub fn fl_edit_object(e: *mut FlEdit, page: i32, id: i32, spec: *const c_char) -> i32;
    pub fn fl_edit_take_dirty(e: *mut FlEdit, page: i32) -> *mut c_char;
    pub fn fl_edit_set_flow(e: *mut FlEdit, on: i32) -> i32;
    pub fn fl_edit_flow_available(e: *mut FlEdit) -> i32;
    pub fn fl_edit_take_flow(e: *mut FlEdit) -> *mut c_char;
    pub fn fl_edit_insert(e: *mut FlEdit, page: i32, spec: *const c_char) -> i32;
    pub fn fl_edit_object_copy(e: *mut FlEdit, page: i32, id: i32, dest_page: i32, dx: f64, dy: f64) -> i32;
    pub fn fl_pdf_last_error_code() -> i32;
    pub fn fl_pdf_close(doc: *mut FlPdf);
    pub fn fl_pdf_page_count(doc: *const FlPdf) -> i32;
    pub fn fl_pdf_page_size(doc: *const FlPdf, index: i32, w: *mut c_double, h: *mut c_double) -> c_int;
    pub fn fl_pdf_render(doc: *const FlPdf, index: i32, max_w: i32, max_h: i32) -> *mut FlImage;
    pub fn fl_pdf_render_dpi(doc: *const FlPdf, index: i32, dpi: c_double) -> *mut FlImage;
    pub fn fl_pdf_page_text(doc: *const FlPdf, index: i32, count: *mut i32) -> *mut FlTextChar;
    pub fn fl_pdf_page_rich_text(doc: *const FlPdf, index: i32, count: *mut i32, fonts: *mut *mut c_char) -> *mut FlRichChar;
    pub fn fl_pdf_page_objects(doc: *const FlPdf, index: i32, count: *mut i32) -> *mut FlObjBox;
    pub fn fl_pdf_scene(doc: *const FlPdf, index: i32, x0: f32, y0: f32, x1: f32, y1: f32, flags: i32) -> *mut FlScene;
    pub fn fl_scene_free(s: *mut FlScene);
    pub fn fl_scene_count(s: *const FlScene, kind: i32) -> i32;
    pub fn fl_scene_notes(s: *const FlScene, unsupported: *mut i32) -> *mut c_char;
    pub fn fl_scene_svg(s: *const FlScene, len: *mut usize) -> *mut u8;
    pub fn fl_scene_emf(s: *const FlScene, len: *mut usize) -> *mut u8;
    pub fn fl_scene_text(s: *const FlScene) -> *mut c_char;
    pub fn fl_pdf_extract_pdf(doc: *const FlPdf, index: i32, x0: f32, y0: f32, x1: f32, y1: f32, flags: i32, len: *mut usize) -> *mut u8;
    pub fn fl_pdf_page_images(doc: *const FlPdf, index: i32, count: *mut i32) -> *mut FlPdfImageInfo;
    pub fn fl_pdf_image_data(doc: *const FlPdf, index: i32, image: i32, is_jpeg: *mut i32, len: *mut usize) -> *mut u8;
    pub fn fl_pdf_image_pixels(doc: *const FlPdf, index: i32, image: i32) -> *mut FlImage;
    pub fn fl_pdf_render_region(doc: *const FlPdf, index: i32, x0: f32, y0: f32, x1: f32, y1: f32, dpi: c_double, flags: i32) -> *mut FlImage;
    pub fn fl_clipboard_set(items: *const FlClipItem, n: i32) -> c_int;
    pub fn fl_drag_start(items: *const FlClipItem, n: i32) -> c_int;
    pub fn fl_clip_build(kind: *const c_char, data: *const u8, len: usize, out_len: *mut usize) -> *mut u8;
    pub fn fl_pdf_render_exact(doc: *const FlPdf, index: i32, w: i32, h: i32) -> *mut FlImage;
    pub fn fl_pdf_page_fingerprints(path: *const c_char, password: *const c_char, out: *mut u64, max: i32) -> i32;
    pub fn fl_diff_u64(a: *const u64, na: i32, b: *const u64, nb: i32, nblocks: *mut i32) -> *mut i32;
    pub fn fl_image_diff(
        a: *const FlImage,
        b: *const FlImage,
        o: *const FlVisualDiffOptions,
        count: *mut i32,
        shift: *mut i32,
    ) -> *mut FlDiffRegion;
    pub fn fl_image_signature(img: *const FlImage, out: *mut u8, side: i32) -> c_int;
    pub fn fl_pdf_writer_new() -> *mut FlPdfWriter;
    pub fn fl_pdf_writer_free(w: *mut FlPdfWriter);
    pub fn fl_pdf_writer_add_page(w: *mut FlPdfWriter, src: *const FlPdf, index: i32, q: i32) -> c_int;
    pub fn fl_pdf_writer_add_pages(w: *mut FlPdfWriter, src: *const FlPdf, index: *const i32, n: i32, q: *const i32) -> c_int;
    pub fn fl_pdf_writer_order(w: *mut FlPdfWriter, order: *const i32, n: i32) -> c_int;
    pub fn fl_pdf_writer_add_jpeg(w: *mut FlPdfWriter, data: *const u8, len: usize, width: i32, height: i32, dpi: f64) -> c_int;
    pub fn fl_pdf_writer_add_image(
        w: *mut FlPdfWriter,
        img: *const FlImage,
        dpi: c_double,
        quality: i32,
        q: i32,
    ) -> c_int;
    pub fn fl_pdf_writer_save(w: *mut FlPdfWriter, path: *const c_char) -> c_int;
    pub fn fl_pdf_writer_page_count(w: *const FlPdfWriter) -> i32;

    pub fn fl_naps2_console_path() -> *mut c_char;
    pub fn fl_naps2_list_devices(driver: *const c_char, output: *mut *mut c_char) -> c_int;
    pub fn fl_naps2_scan(opt: *const FlScanOptions, out_pdf: *const c_char, output: *mut *mut c_char) -> c_int;
    pub fn fl_naps2_ocr(
        in_pdf: *const c_char,
        out_pdf: *const c_char,
        lang: *const c_char,
        output: *mut *mut c_char,
    ) -> c_int;
    pub fn fl_naps2_install(component: *const c_char, output: *mut *mut c_char) -> c_int;
    pub fn fl_naps2_email(in_pdf: *const c_char, name: *const c_char, output: *mut *mut c_char) -> c_int;
    pub fn fl_naps2_open_gui() -> c_int;

    pub fn fl_image_rotate_free(img: *const FlImage, degrees_cw: c_double, fill: u8) -> *mut FlImage;
    pub fn fl_image_skew_angle(img: *const FlImage) -> c_double;
    pub fn fl_image_deskew(img: *const FlImage, angle_out: *mut c_double) -> *mut FlImage;

    pub fn fl_escl_probe(host: *const c_char, info: *mut *mut c_char) -> c_int;
    pub fn fl_escl_scan(
        host: *const c_char,
        source: *const c_char,
        color: *const c_char,
        dpi: i32,
        pagesize: *const c_char,
        out_dir: *const c_char,
        files: *mut *mut c_char,
    ) -> c_int;

    pub fn fl_win_build() -> i32;
    pub fn fl_win_chrome_attach(hwnd: *mut std::ffi::c_void) -> c_int;
    pub fn fl_win_chrome_backdrop(hwnd: *mut std::ffi::c_void, kind: i32, dark: i32) -> c_int;
    pub fn fl_win_chrome_set_maxbutton(hwnd: *mut std::ffi::c_void, x: i32, y: i32, w: i32, h: i32);
    pub fn fl_win_chrome_state(hwnd: *mut std::ffi::c_void) -> i32;
    pub fn fl_win_chrome_command(hwnd: *mut std::ffi::c_void, cmd: i32);
    pub fn fl_win_accent_color() -> u32;
    pub fn fl_assoc_register(
        ext: *const c_char,
        progid: *const c_char,
        app_name: *const c_char,
        exe_path: *const c_char,
        type_name: *const c_char,
        description: *const c_char,
        icon_id: i32,
    ) -> i32;
    pub fn fl_assoc_unregister(ext: *const c_char, progid: *const c_char, app_name: *const c_char, exe_path: *const c_char) -> i32;
    pub fn fl_assoc_state(ext: *const c_char, progid: *const c_char, exe_path: *const c_char, icon_id: i32) -> i32;
    pub fn fl_assoc_open_settings(app_name: *const c_char) -> i32;
    pub fn fl_assoc_thumbnails(ext: *const c_char, progid: *const c_char, show_frame: i32) -> i32;
    pub fn fl_shell_verb_set(exts: *const c_char, verb: *const c_char, label: *const c_char, exe_path: *const c_char, on: i32) -> i32;
    pub fn fl_start_menu(on: i32) -> i32;
    pub fn fl_start_menu_state() -> i32;
    pub fn fl_start_menu_link(app_id: *const c_char, on: i32) -> i32;
    pub fn fl_start_menu_link_state(app_id: *const c_char) -> i32;
    pub fn fl_shell_verb_state(ext: *const c_char, verb: *const c_char, exe_path: *const c_char) -> i32;

    pub fn fl_image_compose(w: i32, h: i32, n: i32, imgs: *const *const FlImage, rects: *const i32, gray: i32) -> *mut FlImage;
    pub fn fl_printers_list() -> *mut c_char;
    pub fn fl_printer_caps(printer: *const c_char, caps: *mut FlPrinterCaps) -> c_int;
    pub fn fl_print_properties(printer: *const c_char, inp: *const u8, in_len: usize, out: *mut *mut u8, out_len: *mut usize) -> c_int;
    pub fn fl_print_begin(printer: *const c_char, doc: *const c_char, s: *const FlPrintSettings, devmode: *const u8, devmode_len: usize) -> *mut FlPrintJob;
    pub fn fl_print_page(job: *mut FlPrintJob, sheet: *const FlImage) -> c_int;
    pub fn fl_print_end(job: *mut FlPrintJob, abort: i32) -> c_int;
    pub fn fl_ipp_probe(host: *const c_char, info: *mut *mut c_char) -> c_int;
    pub fn fl_ipp_print(
        target: *const c_char,
        doc: *const c_char,
        format: *const c_char,
        s: *const FlPrintSettings,
        data: *const u8,
        len: usize,
        info: *mut *mut c_char,
    ) -> c_int;
    pub fn fl_raster_new() -> *mut FlRaster;
    pub fn fl_raster_add(r: *mut FlRaster, img: *const FlImage, dpi: i32, color: i32, duplex: i32) -> c_int;
    pub fn fl_raster_take(r: *mut FlRaster, data: *mut *mut u8, len: *mut usize) -> c_int;
    pub fn fl_raster_free(r: *mut FlRaster);
}

#[repr(C)]
pub struct FlPrintJob {
    _private: [u8; 0],
}
#[repr(C)]
pub struct FlRaster {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FlCompressOptions {
    pub image_dpi: i32,
    pub jpeg_quality: i32,
    pub grayscale: i32,
    pub bitonal: i32,
    pub bitonal_dpi: i32,
    pub strip_metadata: i32,
    pub strip_tags: i32,
    pub dedupe: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FlCompressStats {
    pub in_bytes: i64,
    pub out_bytes: i64,
    pub images_total: i32,
    pub images_changed: i32,
    pub images_bitonal: i32,
    pub duplicates_removed: i32,
    pub kept_original: i32,
}

#[repr(C)]
pub struct FlMergeInput {
    pub path: *const c_char,
    pub password: *const c_char,
    pub pages: *const i32,
    pub page_count: i32,
    pub title: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FlMergeOptions {
    pub bookmark_per_file: i32,
    pub keep_bookmarks: i32,
    pub keep_forms: i32,
    pub blank_after_odd: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FlMergeStats {
    pub out_bytes: i64,
    pub files: i32,
    pub pages: i32,
    pub blank_pages: i32,
    pub bookmarks: i32,
    pub fields: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FlSplitOptions {
    pub mode: i32,
    pub after: *const i32,
    pub after_count: i32,
    pub every: i32,
    pub level: i32,
    pub regex: *const c_char,
    pub max_bytes: i64,
    pub name_pattern: *const c_char,
    pub compression: i32,
    pub pdf_version: i32,
    pub discard_bookmarks: i32,
    pub keep_forms: i32,
    pub overwrite: i32,
    pub dry_run: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FlSplitStats {
    pub out_bytes: i64,
    pub files: i32,
    pub pages: i32,
    pub bookmarks: i32,
    pub fields: i32,
}

pub type FlSplitPart = Option<extern "C" fn(*mut c_void, *const c_char, i32, i32, i64)>;

pub type FlCompressProgress = Option<extern "C" fn(*mut c_void, f32, i32, i32, i32)>;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FlPrintSettings {
    pub copies: i32,
    pub collate: i32,
    pub duplex: i32,
    pub color: i32,
    pub landscape: i32,
    pub paper: i32,
    pub dpi: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FlPrinterCaps {
    pub color: i32,
    pub duplex: i32,
    pub collate: i32,
    pub max_copies: i32,
    pub papers: i32,
    pub offline: i32,
    pub port: [c_char; 128],
    pub driver: [c_char; 128],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FlTextChar {
    pub codepoint: u32,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlPermissions {
    pub print: i32,
    pub copy: i32,
    pub modify: i32,
    pub annotate: i32,
    pub fill_forms: i32,
    pub assemble: i32,
    pub accessibility: i32,
}

#[repr(C)]
pub struct FlProtectOptions {
    pub user_password: *const c_char,
    pub owner_password: *const c_char,
    pub algorithm: i32,
    pub perms: FlPermissions,
    pub encrypt_metadata: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FlSecurityInfo {
    pub encrypted: i32,
    pub revision: i32,
    pub algorithm: i32,
    pub key_bits: i32,
    pub needs_password: i32,
    pub owner: i32,
    pub restricted: i32,
    pub perms: FlPermissions,
    pub encrypt_metadata: i32,
    pub pages: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FlRedactRect {
    pub page: i32,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

#[repr(C)]
pub struct FlRedactOptions {
    pub rects: *const FlRedactRect,
    pub rect_count: i32,
    pub fill_rgb: u32,
    pub ink_rgb: u32,
    pub pattern: i32,
    pub border: i32,
    pub label: *const c_char,
    pub terms: *const *const c_char,
    pub term_count: i32,
    pub remove_vectors: i32,
    pub remove_metadata: i32,
    pub remove_attachments: i32,
    pub remove_javascript: i32,
    pub remove_annotations: i32,
    pub remove_forms: i32,
    pub remove_bookmarks: i32,
    pub remove_structure: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FlRedactStats {
    pub pages: i32,
    pub rects: i32,
    pub glyphs: i32,
    pub text_ops: i32,
    pub images_edited: i32,
    pub images_removed: i32,
    pub paths_removed: i32,
    pub annots_removed: i32,
    pub fields_removed: i32,
    pub items_scrubbed: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FlRichChar {
    pub codepoint: u32,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub size: f32,
    pub color: u32,
    pub weight: i32,
    pub font: i32,
}

#[repr(C)]
pub struct FlScene {
    _p: [u8; 0],
}

#[repr(C)]
pub struct FlClipItem {
    pub format: *const c_char,
    pub data: *const u8,
    pub len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FlPdfImageInfo {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub pixel_w: i32,
    pub pixel_h: i32,
    pub index: i32,
    pub jpeg: i32,
    pub hash: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FlObjBox {
    pub kind: i32,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub hash: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FlVisualDiffOptions {
    pub tolerance: i32,
    pub radius: i32,
    pub max_shift: i32,
    pub cell: i32,
    pub merge_gap: i32,
    pub min_pixels: i32,
    pub ignore_a: *const f32,
    pub ignore_a_count: i32,
    pub ignore_b: *const f32,
    pub ignore_b_count: i32,
    pub blur: i32,
    pub init_dx: i32,
    pub init_dy: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FlDiffRegion {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub pixels: i32,
    pub ink_a: f32,
    pub ink_b: f32,
    pub ink_both: f32,
    pub delta: f32,
    pub lum: f32,
    pub chroma: f32,
    pub structure: f32,
    pub move_dx: i32,
    pub move_dy: i32,
    pub move_match: f32,
    pub cls: i32,
}

// ------------------------------------------------------------------ vídeo
#[repr(C)]
pub struct FlVideo {
    _p: [u8; 0],
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FlVideoState {
    pub pos: c_double,
    pub duration: c_double,
    pub volume: c_double,
    pub speed: c_double,
    pub cache_end: c_double,
    pub paused: i32,
    pub eof: i32,
    pub idle: i32,
    pub mute: i32,
    pub seeking: i32,
    pub buffering: i32,
    pub width: i32,
    pub height: i32,
    pub has_video: i32,
    pub has_audio: i32,
    pub playlist_pos: i32,
    pub file_serial: u32,
    pub end_serial: u32,
    pub end_reason: i32,
    pub tracks_serial: u32,
    pub error: [c_char; 256],
}
pub type FlVideoWake = Option<unsafe extern "C" fn(ud: *mut c_void)>;
extern "C" {
    pub fn fl_video_engine(path: *mut *mut c_char) -> c_int;
    pub fn fl_video_create(options: *const c_char) -> *mut FlVideo;
    pub fn fl_video_destroy(v: *mut FlVideo);
    pub fn fl_video_set_wakeup(v: *mut FlVideo, cb: FlVideoWake, ud: *mut c_void);
    pub fn fl_video_command(v: *mut FlVideo, args: *const *const c_char) -> c_int;
    pub fn fl_video_set(v: *mut FlVideo, name: *const c_char, value: *const c_char) -> c_int;
    pub fn fl_video_get(v: *mut FlVideo, name: *const c_char) -> *mut c_char;
    pub fn fl_video_get_double(v: *mut FlVideo, name: *const c_char, out: *mut c_double) -> c_int;
    pub fn fl_video_state(v: *mut FlVideo, out: *mut FlVideoState);
    pub fn fl_video_set_target(v: *mut FlVideo, w: i32, h: i32);
    pub fn fl_video_redraw(v: *mut FlVideo);
    pub fn fl_video_frame(v: *mut FlVideo, have: u64, dst: *mut u8, cap: usize, w: *mut i32, h: *mut i32) -> u64;
}

// ------------------------------------------------------------ fala → texto
#[repr(C)]
pub struct FlSpeechOptions {
    pub model_path: *const c_char,
    pub vad_model_path: *const c_char,
    pub language: *const c_char,
    pub initial_prompt: *const c_char,
    pub translate: i32,
    pub threads: i32,
    pub beam_size: i32,
    pub alignment_heads: i32,
    pub audio_track: i32,
    pub use_gpu: i32,
    pub start: f64,
    pub end: f64,
}

#[repr(C)]
pub struct FlSpeechWord {
    pub text: *const c_char,
    pub start: f64,
    pub end: f64,
    pub prob: f32,
}

#[repr(C)]
pub struct FlSpeechSegment {
    pub text: *const c_char,
    pub start: f64,
    pub end: f64,
    pub prob: f32,
    pub no_speech_prob: f32,
    pub n_words: i32,
    pub words: *const FlSpeechWord,
}

#[repr(C)]
pub struct FlSpeechResult {
    pub duration: f64,
    pub language: [c_char; 16],
}

pub type FlSpeechProgress = extern "C" fn(user: *mut std::ffi::c_void, stage: i32, fraction: f64) -> i32;
pub type FlSpeechSegmentCb = extern "C" fn(user: *mut std::ffi::c_void, seg: *const FlSpeechSegment);

extern "C" {
    pub fn fl_speech_available() -> i32;
    pub fn fl_speech_engine() -> *mut c_char;
    pub fn fl_speech_transcribe(
        media: *const c_char,
        opts: *const FlSpeechOptions,
        progress: Option<FlSpeechProgress>,
        on_segment: Option<FlSpeechSegmentCb>,
        user: *mut std::ffi::c_void,
        result: *mut FlSpeechResult,
    ) -> i32;
}

pub type FlDownloadProgress = extern "C" fn(user: *mut std::ffi::c_void, done: u64, total: u64) -> i32;

extern "C" {
    pub fn fl_sha256_file(path: *const c_char) -> *mut c_char;
    pub fn fl_download(
        url: *const c_char,
        dest: *const c_char,
        sha256: *const c_char,
        progress: Option<FlDownloadProgress>,
        user: *mut std::ffi::c_void,
    ) -> i32;
}

// ------------------------------------------------------------ dividir vídeo
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FlVSplitInfo {
    pub duration_us: i64,
    pub bytes: i64,
    pub has_video: i32,
    pub width: i32,
    pub height: i32,
    pub fps: f64,
    pub method: i32,
    pub reorder: i32,
    pub key_interval: f64,
    pub vcodec: [c_char; 32],
    pub container: [c_char; 48],
    pub ext_exact: [c_char; 8],
    pub ext_fast: [c_char; 8],
    pub audio_tracks: i32,
    pub subtitle_tracks: i32,
    pub chapters: i32,
}

#[repr(C)]
pub struct FlVSplitPart {
    pub start_us: i64,
    pub end_us: i64,
    pub name: *const c_char,
}

#[repr(C)]
pub struct FlVSplitOptions {
    pub keyframes: i32,
    pub overwrite: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FlVSplitResult {
    pub bytes: i64,
    pub frames_copied: i32,
    pub frames_encoded: i32,
}

pub type FlVSplitProgress = extern "C" fn(user: *mut std::ffi::c_void, part: i32, fraction: f64) -> i32;
pub type FlVSplitDone = extern "C" fn(user: *mut std::ffi::c_void, part: i32, r: *const FlVSplitResult);

extern "C" {
    pub fn fl_vsplit_engine(where_: *mut *mut c_char) -> i32;
    pub fn fl_vsplit_probe(path: *const c_char, info: *mut FlVSplitInfo) -> i32;
    pub fn fl_vsplit_chapters(path: *const c_char) -> *mut c_char;
    pub fn fl_vsplit_snap(path: *const c_char, times: *const i64, n: i32, out: *mut i64) -> i32;
    pub fn fl_vsplit_frame_at(path: *const c_char, t_us: i64, out_us: *mut i64) -> i32;
    pub fn fl_vsplit_profile(
        path: *const c_char,
        pairs: *mut *mut i64,
        count: *mut i32,
        progress: Option<FlVSplitProgress>,
        user: *mut std::ffi::c_void,
    ) -> i32;
    pub fn fl_vsplit_run(
        input: *const c_char,
        out_dir: *const c_char,
        parts: *const FlVSplitPart,
        n: i32,
        opts: *const FlVSplitOptions,
        progress: Option<FlVSplitProgress>,
        done: Option<FlVSplitDone>,
        user: *mut std::ffi::c_void,
    ) -> i32;
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FlVCompressOptions {
    pub codec: i32,
    pub mode: i32,
    pub crf: i32,
    pub target_bytes: i64,
    pub max_height: i32,
    pub max_fps: i32,
    pub speed: i32,
    pub audio_kbps: i32,
    pub overwrite: i32,
    pub level: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FlVCompressResult {
    pub bytes: i64,
    pub in_bytes: i64,
    pub width: i32,
    pub height: i32,
    pub audio_copied: i32,
    pub audio_encoded: i32,
}

extern "C" {
    pub fn fl_vcompress_engine() -> i32;
    pub fn fl_vcompress_ext(path: *const c_char, out: *mut c_char, cap: i32) -> i32;
    pub fn fl_vcompress_estimate(
        path: *const c_char,
        opts: *const FlVCompressOptions,
        bytes: *mut i64,
        progress: Option<FlVSplitProgress>,
        user: *mut std::ffi::c_void,
    ) -> i32;
    pub fn fl_vcompress_run(
        input: *const c_char,
        out: *const c_char,
        opts: *const FlVCompressOptions,
        progress: Option<FlVSplitProgress>,
        user: *mut std::ffi::c_void,
        res: *mut FlVCompressResult,
    ) -> i32;
}

// ---------------------------------------------------------------- editor de vídeo
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct FlVMediaInfo {
    pub duration_us: i64,
    pub width: i32,
    pub height: i32,
    pub rotation: i32,
    pub fps: c_double,
    pub has_video: i32,
    pub has_audio: i32,
    pub codec: i32,
}
#[repr(C)]
pub struct FlVReader {
    _p: [u8; 0],
}
#[repr(C)]
pub struct FlAReader {
    _p: [u8; 0],
}
#[repr(C)]
pub struct FlVWriter {
    _p: [u8; 0],
}
#[repr(C)]
pub struct FlAOut {
    _p: [u8; 0],
}
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FlVWriterOptions {
    pub width: i32,
    pub height: i32,
    pub fps_num: i32,
    pub fps_den: i32,
    pub codec: i32,
    pub crf: i32,
    pub speed: i32,
    pub audio_kbps: i32,
    pub chapters: *const FlVChapter,
    pub chapter_count: i32,
    pub max_kbps: i32,
    pub denoise: i32,
}
#[repr(C)]
pub struct FlVChapter {
    pub start_us: i64,
    pub end_us: i64,
    pub title: *const c_char,
}
pub type FlAudioPull = unsafe extern "C" fn(user: *mut c_void, out: *mut c_float, frames: i32) -> i32;

extern "C" {
    pub fn fl_vreader_open(path: *const c_char, info: *mut FlVMediaInfo) -> *mut FlVReader;
    pub fn fl_vreader_frame(
        r: *mut FlVReader,
        t_us: i64,
        max_w: i32,
        max_h: i32,
        hq: i32,
        rgba: *mut u8,
        cap: i32,
        w: *mut i32,
        h: *mut i32,
        pts_us: *mut i64,
    ) -> c_int;
    pub fn fl_vreader_close(r: *mut FlVReader);
    pub fn fl_areader_open(path: *const c_char, duration_us: *mut i64) -> *mut FlAReader;
    pub fn fl_areader_read(a: *mut FlAReader, start_us: i64, out: *mut c_float, frames: i32) -> i32;
    pub fn fl_areader_close(a: *mut FlAReader);
    pub fn fl_vwriter_open(path: *const c_char, opts: *const FlVWriterOptions) -> *mut FlVWriter;
    pub fn fl_vwriter_video(w: *mut FlVWriter, rgba: *const u8) -> c_int;
    pub fn fl_vwriter_audio(w: *mut FlVWriter, pcm: *const c_float, frames: i32) -> c_int;
    pub fn fl_vwriter_finish(w: *mut FlVWriter) -> c_int;
    pub fn fl_vwriter_close(w: *mut FlVWriter);
    pub fn fl_aout_open(pull: FlAudioPull, user: *mut c_void) -> *mut FlAOut;
    pub fn fl_aout_played(o: *mut FlAOut) -> i64;
    pub fn fl_aout_pulled(o: *mut FlAOut) -> i64;
    pub fn fl_aout_device(o: *mut FlAOut) -> c_int;
    pub fn fl_aout_close(o: *mut FlAOut);
}

// ------------------------------------------------------------ converter mídia
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FlMConvertOptions {
    pub video: i32,
    pub quality: i32,
    pub max_height: i32,
    pub audio: i32,
    pub audio_kbps: i32,
    pub sample_rate: i32,
    pub channels: i32,
    pub strip_metadata: i32,
    pub all_audio: i32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FlMConvertResult {
    pub video_copied: i32,
    pub video_encoded: i32,
    pub audio_copied: i32,
    pub audio_encoded: i32,
    pub subs_copied: i32,
    pub subs_dropped: i32,
    pub duration_us: i64,
    pub bytes: i64,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FlMProbe {
    pub has_video: i32,
    pub has_audio: i32,
    pub width: i32,
    pub height: i32,
    pub fps: f64,
    pub duration_us: i64,
    pub audio_tracks: i32,
    pub subtitle_tracks: i32,
    pub channels: i32,
    pub sample_rate: i32,
    pub video_bps: i64,
    pub audio_bps: i64,
    pub container: [c_char; 32],
    pub video_codec: [c_char; 32],
    pub audio_codec: [c_char; 32],
}

extern "C" {
    pub fn fl_mconvert_engine() -> c_int;
    pub fn fl_mconvert_has_audio(codec: i32) -> c_int;
    pub fn fl_mconvert_probe(path: *const c_char, out: *mut FlMProbe) -> c_int;
    pub fn fl_mconvert_run(
        input: *const c_char,
        out: *const c_char,
        opts: *const FlMConvertOptions,
        progress: Option<FlVSplitProgress>,
        user: *mut c_void,
        res: *mut FlMConvertResult,
    ) -> c_int;
    pub fn fl_sandbox_job(pid: u32, memory_mb: i64, max_processes: i32) -> *mut c_void;
    pub fn fl_sandbox_job_close(job: *mut c_void);
    pub fn fl_sandbox_prepare_dir(dir: *const c_char) -> c_int;
    pub fn fl_sandbox_enter(memory_mb: i64, cpu_seconds: i32, allow_children: i32) -> i32;
}

// ------------------------------------------------------------ ampliar imagem (IA)
#[repr(C)]
pub struct FlUpscaleOptions {
    pub param: *const c_char,
    pub bin: *const c_char,
    pub bin2: *const c_char,
    pub mix: c_float,
    pub model_scale: i32,
    pub gpu: i32,
    pub tile: i32,
    pub threads: i32,
    pub out_w: i32,
    pub out_h: i32,
}
#[repr(C)]
pub struct FlUpscaleInfo {
    pub device: [c_char; 128],
    pub gpu: i32,
    pub tile: i32,
    pub tiles: i32,
}
pub type FlUpscaleProgress = extern "C" fn(user: *mut c_void, fraction: f64) -> i32;
extern "C" {
    pub fn fl_upscale_available() -> c_int;
    pub fn fl_upscale_engine() -> *mut c_char;
    pub fn fl_upscale_devices() -> *mut c_char;
    pub fn fl_upscale_rgba(
        rgba: *const u8,
        w: i32,
        h: i32,
        opts: *const FlUpscaleOptions,
        out: *mut u8,
        progress: Option<FlUpscaleProgress>,
        user: *mut c_void,
        info: *mut FlUpscaleInfo,
    ) -> c_int;
    pub fn fl_upscale_release();
}

#[repr(C)]
pub struct FlMatteOptions {
    pub param: *const c_char,
    pub bin: *const c_char,
    pub gpu: i32,
    pub threads: i32,
}

extern "C" {
    pub fn fl_matte_available() -> c_int;
    pub fn fl_matte_predict(
        rgba: *const u8,
        w: i32,
        h: i32,
        opts: *const FlMatteOptions,
        alpha: *mut u8,
        device: *mut c_char,
        device_len: i32,
    ) -> c_int;
    pub fn fl_matte_refine(
        rgba: *const u8,
        w: i32,
        h: i32,
        alpha: *mut u8,
        x: i32,
        y: i32,
        rw: i32,
        rh: i32,
        radius: i32,
        strength: f32,
        sel: *const u8,
    ) -> c_int;
    pub fn fl_matte_foreground(rgba: *const u8, w: i32, h: i32, alpha: *const u8, out: *mut u8) -> c_int;
    pub fn fl_matte_release();
}

#[repr(C)]
pub struct FlFacesOptions {
    pub det_param: *const c_char,
    pub det_bin: *const c_char,
    pub res_param: *const c_char,
    pub res_bin: *const c_char,
    pub strength: f32,
    pub gpu: i32,
    pub threads: i32,
}

#[repr(C)]
pub struct FlFacesInfo {
    pub faces: i32,
    pub restored: i32,
    pub device: [c_char; 128],
}

extern "C" {
    pub fn fl_faces_available() -> c_int;
    pub fn fl_faces_restore(
        rgba: *mut u8,
        w: i32,
        h: i32,
        opts: *const FlFacesOptions,
        progress: Option<FlUpscaleProgress>,
        user: *mut c_void,
        info: *mut FlFacesInfo,
    ) -> c_int;
    pub fn fl_faces_release();
}

#[repr(C)]
pub struct FlLex {
    _private: [u8; 0],
}

extern "C" {
    pub fn fl_lex_new(lexer: *const c_char) -> *mut FlLex;
    pub fn fl_lex_free(x: *mut FlLex);
    pub fn fl_lex_set(x: *mut FlLex, key: *const c_char, value: *const c_char);
    pub fn fl_lex_words(x: *mut FlLex, list: i32, words: *const c_char);
    pub fn fl_lex_edit(x: *mut FlLex, at: usize, del: usize, ins: *const c_char, n: usize) -> c_int;
    pub fn fl_lex_run(x: *mut FlLex, until: usize, budget: usize) -> usize;
    pub fn fl_lex_styles(x: *const FlLex, n: *mut usize) -> *const u8;
    pub fn fl_lex_levels(x: *const FlLex, n: *mut usize) -> *const i32;
}
