//! Fontes: a da interface, a de largura fixa do sistema e, só quando aparece
//! uma letra que elas não têm (japonês, árabe, emoji…), as outras do Windows.
//! Elas são grandes: carregar todas ao abrir custaria tempo e memória.

use egui::{FontData, FontDefinitions, FontFamily};
use filume_ui::theme;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

struct State {
    defs: Option<FontDefinitions>,
    /// Letras sem desenho, ainda não procuradas.
    missing: BTreeSet<char>,
    tried: BTreeSet<&'static str>,
    busy: bool,
}

static STATE: Mutex<State> = Mutex::new(State { defs: None, missing: BTreeSet::new(), tried: BTreeSet::new(), busy: false });
static EPOCH: AtomicU64 = AtomicU64::new(0);

/// Muda quando entram fontes: as larguras medidas antes deixam de valer.
pub fn epoch() -> u64 {
    EPOCH.load(Ordering::Relaxed)
}

fn dir() -> PathBuf {
    if cfg!(windows) { PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts") } else { "/usr/share/fonts/truetype/dejavu".into() }
}

fn base() -> FontDefinitions {
    let mut f = theme::font_definitions();
    let mono = ["consola.ttf", "lucon.ttf", "cour.ttf", "DejaVuSansMono.ttf"].iter().find_map(|n| std::fs::read(dir().join(n)).ok());
    let mut v = Vec::new();
    if let Some(d) = mono {
        f.font_data.insert("mono".into(), Arc::new(FontData::from_owned(d)));
        v.push("mono".to_string());
    }
    // o que faltar nela vem das outras
    v.extend(f.families.get(&FontFamily::Monospace).cloned().unwrap_or_default());
    v.push("filume-regular".into());
    f.families.insert(FontFamily::Monospace, v);
    f
}

/// As fontes em uso até aqui.
pub fn current() -> FontDefinitions {
    if let Some(d) = &STATE.lock().unwrap().defs {
        return d.clone();
    }
    let d = base();
    STATE.lock().unwrap().defs.get_or_insert(d).clone()
}

/// Arquivos do sistema que costumam ter esta letra, do melhor para o pior.
fn candidates(c: char) -> &'static [&'static str] {
    if !cfg!(windows) {
        // só para os testes desta máquina
        return match c as u32 {
            0x2e80..=0xd7ff | 0xf900..=0xfaff | 0xff00..=0xffef => &["../../opentype/noto/NotoSansCJK-Regular.ttc"],
            0x0590..=0x05ff => &["DejaVuSans.ttf"],
            0x0600..=0x08ff => &["../noto/NotoSansArabic-Regular.ttf"],
            _ => &["DejaVuSans.ttf", "../noto/NotoSansSymbols2-Regular.ttf", "../ancient-scripts/Symbola_hint.ttf"],
        };
    }
    match c as u32 {
        0x1100..=0x11ff | 0x3130..=0x318f | 0xac00..=0xd7ff => &["malgun.ttf"],
        0x3040..=0x30ff | 0x31f0..=0x31ff | 0xff61..=0xff9f => &["YuGothM.ttc", "msgothic.ttc"],
        0x2e80..=0xa4cf | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xffef | 0x20000..=0x3ffff => &["msyh.ttc", "YuGothM.ttc", "msgothic.ttc", "simsun.ttc", "simsunb.ttf"],
        0x0900..=0x0dff => &["Nirmala.ttc", "Nirmala.ttf"],
        0x0e00..=0x0eff | 0x1780..=0x17ff => &["LeelawUI.ttf"],
        0x0370..=0x08ff | 0xfb1d..=0xfdff | 0xfe70..=0xfeff => &["segoeui.ttf", "arial.ttf"],
        0x1f000..=0x1faff => &["seguiemj.ttf", "seguisym.ttf"],
        _ => &["seguisym.ttf", "segoeui.ttf", "seguiemj.ttf"],
    }
}

/// Avisa que falta desenho para esta letra.
pub fn miss(c: char) {
    STATE.lock().unwrap().missing.insert(c);
}

/// Carrega o que falta. `true` se entrou alguma fonte.
fn load() -> bool {
    let (list, missing) = {
        let mut s = STATE.lock().unwrap();
        let missing = std::mem::take(&mut s.missing);
        let mut list: Vec<&'static str> = vec![];
        for n in missing.iter().flat_map(|c| candidates(*c)) {
            if s.tried.insert(n) {
                list.push(n);
            }
        }
        (list, missing)
    };
    if missing.is_empty() {
        return false;
    }
    let found: Vec<_> = list.iter().filter_map(|n| Some((*n, std::fs::read(dir().join(n)).ok()?))).collect();
    if found.is_empty() {
        return false;
    }
    let mut d = current();
    for (n, b) in found {
        d.font_data.insert(n.into(), Arc::new(FontData::from_owned(b)));
        for f in d.families.values_mut() {
            f.push(n.into());
        }
    }
    STATE.lock().unwrap().defs = Some(d);
    true
}

/// A cada quadro: se apareceu letra sem desenho, busca em segundo plano.
pub fn poll(ctx: &egui::Context) {
    {
        let mut s = STATE.lock().unwrap();
        if s.busy || s.missing.is_empty() {
            return;
        }
        s.busy = true;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if load() {
            ctx.set_fonts(current());
            EPOCH.fetch_add(1, Ordering::Relaxed);
            ctx.request_repaint();
        }
        STATE.lock().unwrap().busy = false;
    });
}

/// Para imprimir: garante antes as fontes de tudo que há no texto.
pub fn for_text(ctx: &egui::Context, font: &egui::FontId, t: &ropey::Rope) {
    let mut set = BTreeSet::new();
    let mut last = ' ';
    for c in t.chars() {
        if c as u32 > 0x24f && c != last {
            set.insert(c);
            last = c;
        }
    }
    set.retain(|c| ctx.fonts_mut(|f| !f.has_glyph(font, *c)));
    if set.is_empty() {
        return;
    }
    STATE.lock().unwrap().missing.extend(set);
    load();
    // vale mesmo que outra parte do programa tenha carregado
    ctx.set_fonts(current());
}
