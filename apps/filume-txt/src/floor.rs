//! Referência: a janela mais simples que o Windows permite, com o texto
//! desenhado por GDI. Mostra quanto da abertura é inevitável.

use crate::{bench, clock, doc};
use std::path::Path;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: repasse direto dos argumentos recebidos do sistema.
    unsafe { DefWindowProcW(h, m, w, l) }
}

pub fn run(path: &Path, main_at: std::time::Duration) -> ! {
    let mut first = None;
    doc::load(path, &mut |d| {
        first.get_or_insert(d);
    });
    let text = first.map(|d| d.text).unwrap_or_default();
    // SAFETY: chamadas Win32 com cadeias terminadas em NUL e estruturas locais
    // vivas durante cada chamada; tudo na mesma linha de execução.
    unsafe {
        let class = wide("FiTXTReferencia");
        let inst = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: (COLOR_WINDOW + 1) as _,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);
        let title = wide("FiTXT (referência)");
        let h = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 1100, 760, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        if h.is_null() {
            std::process::exit(3);
        }
        ShowWindow(h, SW_SHOWNORMAL);
        UpdateWindow(h);
        let ready = clock::elapsed();
        let dc = GetDC(h);
        let face = wide("Consolas");
        let font = CreateFontW(-18, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        SelectObject(dc, font as _);
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        for n in 0..text.len_lines().min((r.bottom / 22 + 1) as usize) {
            let s: Vec<u16> = text.line(n).to_string().trim_end().encode_utf16().take(400).collect();
            TextOutW(dc, 8, n as i32 * 22, s.as_ptr(), s.len() as i32);
        }
        GdiFlush();
        ReleaseDC(h, dc);
        clock::wait_composed();
        bench::report(&bench::Sample { mode: "gdi".into(), main: ms(main_at), ready: ms(ready), shown: ms(clock::elapsed()), ..Default::default() });
    }
    std::process::exit(0)
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1e3
}
