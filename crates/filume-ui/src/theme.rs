//! Tema Material 3 Expressive do FiLume.
//!
//! * **Cor dinâmica**: todo o esquema (primária, secundária, terciária, neutros)
//!   é gerado a partir de uma cor-semente, com paletas tonais em OKLCH. A semente
//!   padrão é o âmbar do vagalume; pode ser a cor de destaque do Windows.
//! * **Formas expressivas**: cantos grandes (28 em diálogos, 24 em contêineres),
//!   botões em pílula que "morfam" ao pressionar, grupos de botões conectados.
//! * **Mica**: no Windows 11 a janela é transparente e o DWM desenha o fundo; as
//!   superfícies-base ficam translúcidas sobre ele.
//!
//! As preferências de aparência ficam em `settings.ini` e valem para todos os apps
//! do ecossistema; cada app relê o arquivo periodicamente ([`sync`]).

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle, Theme, Vec2};
use std::sync::{Arc, RwLock};
use std::time::{Instant, SystemTime};

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    /// Fundo é o material do sistema (Mica/Acrílico).
    pub translucent: bool,
    /// Base da janela (trilho, barra lateral, barra de ferramentas).
    pub bg: Color32,
    /// Camada de conteúdo sobre a base (o grande cartão arredondado).
    pub layer: Color32,
    pub surface_low: Color32,
    pub surface: Color32,
    pub surface_high: Color32,
    pub surface_highest: Color32,
    pub outline: Color32,
    pub outline_soft: Color32,
    pub primary: Color32,
    pub on_primary: Color32,
    pub primary_container: Color32,
    pub on_primary_container: Color32,
    pub secondary: Color32,
    pub secondary_container: Color32,
    pub on_secondary_container: Color32,
    pub tertiary: Color32,
    pub tertiary_container: Color32,
    pub on_tertiary_container: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub danger: Color32,
    pub on_danger: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub glow: Color32,
    /// Superfície invertida (snackbars).
    pub inverse_surface: Color32,
    pub inverse_text: Color32,
}

// ------------------------------------------------------------ cor (OKLCH)

fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}
fn from_linear(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn oklab_to_linear(l: f32, a: f32, b: f32) -> [f32; 3] {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_35 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    [
        4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3,
        -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3,
    ]
}

/// (L, C, h°) em OKLCH.
pub fn oklch_of(c: [u8; 3]) -> (f32, f32, f32) {
    let [r, g, b] = c.map(|v| to_linear(v as f32 / 255.0));
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    let ll = 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s;
    let aa = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
    let bb = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
    (ll, (aa * aa + bb * bb).sqrt(), bb.atan2(aa).to_degrees().rem_euclid(360.0))
}

/// Tom no estilo HCT: `tone` 0–100 (L* do CIELAB), croma em escala HCT (~0–120).
/// O croma é reduzido até caber no sRGB.
pub fn tone(hue: f32, chroma: f32, tone: f32) -> Color32 {
    let t = tone.clamp(0.0, 100.0);
    let y = if t > 8.0 { ((t + 16.0) / 116.0).powi(3) } else { t / 903.3 };
    let l = y.cbrt();
    let h = hue.to_radians();
    let mut c = chroma * 0.0034;
    for _ in 0..24 {
        let rgb = oklab_to_linear(l, c * h.cos(), c * h.sin());
        if rgb.iter().all(|v| (-0.0005..=1.0005).contains(v)) {
            let px = rgb.map(|v| (from_linear(v.clamp(0.0, 1.0)) * 255.0).round() as u8);
            return Color32::from_rgb(px[0], px[1], px[2]);
        }
        c *= 0.85;
    }
    let g = (from_linear(y) * 255.0).round() as u8;
    Color32::from_rgb(g, g, g)
}

fn alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// Gera o esquema M3 (variante vibrante/expressiva) a partir da semente.
pub fn generate(seed: [u8; 3], dark: bool, translucent: bool, firefly: bool) -> Palette {
    let (_, _, h) = oklch_of(seed);
    let p = |t: f32| tone(h, 64.0, t);
    let s = |t: f32| tone(h, 18.0, t);
    let th = (h + 55.0).rem_euclid(360.0);
    let tt = |t: f32| tone(th, 34.0, t);
    let n = |t: f32| tone(h, 5.0, t);
    let nv = |t: f32| tone(h, 11.0, t);
    let err = |t: f32| tone(27.0, 70.0, t);
    let ok = |t: f32| tone(145.0, 44.0, t);
    let warn = |t: f32| tone(78.0, 60.0, t);
    let glow = if firefly { Color32::from_rgb(0xFF, 0xB9, 0x2E) } else { tone(h, 80.0, 72.0) };
    if dark {
        let (bg, layer) = if translucent { (Color32::TRANSPARENT, alpha(n(12.0), 150)) } else { (n(6.0), n(11.0)) };
        Palette {
            dark,
            translucent,
            bg,
            layer,
            surface_low: n(10.0),
            surface: n(14.0),
            surface_high: n(18.0),
            surface_highest: n(23.0),
            outline: nv(60.0),
            outline_soft: if translucent { alpha(nv(40.0), 140) } else { nv(28.0) },
            primary: p(80.0),
            on_primary: p(20.0),
            primary_container: p(30.0),
            on_primary_container: p(90.0),
            secondary: s(80.0),
            secondary_container: s(30.0),
            on_secondary_container: s(90.0),
            tertiary: tt(80.0),
            tertiary_container: tt(30.0),
            on_tertiary_container: tt(90.0),
            text: n(92.0),
            text_muted: nv(78.0),
            danger: err(80.0),
            on_danger: err(20.0),
            success: ok(80.0),
            warning: warn(82.0),
            glow,
            inverse_surface: n(90.0),
            inverse_text: n(20.0),
        }
    } else {
        let (bg, layer) = if translucent { (Color32::TRANSPARENT, alpha(n(99.0), 175)) } else { (n(92.0), n(98.0)) };
        Palette {
            dark,
            translucent,
            bg,
            layer,
            surface_low: n(97.0),
            surface: n(95.0),
            surface_high: n(92.0),
            surface_highest: n(89.0),
            outline: nv(50.0),
            outline_soft: if translucent { alpha(nv(70.0), 150) } else { nv(82.0) },
            primary: p(40.0),
            on_primary: Color32::WHITE,
            primary_container: p(90.0),
            on_primary_container: p(10.0),
            secondary: s(40.0),
            secondary_container: s(90.0),
            on_secondary_container: s(10.0),
            tertiary: tt(40.0),
            tertiary_container: tt(90.0),
            on_tertiary_container: tt(10.0),
            text: n(10.0),
            text_muted: nv(32.0),
            danger: err(40.0),
            on_danger: Color32::WHITE,
            success: ok(40.0),
            warning: warn(45.0),
            glow,
            inverse_surface: n(20.0),
            inverse_text: n(95.0),
        }
    }
}

// ------------------------------------------------------------ preferências

/// Id da opção que segue a cor de destaque do sistema.
pub const SYSTEM_ACCENT: &str = "windows";

/// Cor de destaque atual do sistema (azul padrão do Windows se indisponível).
pub fn system_accent() -> [u8; 3] {
    filume_core::win::accent_color().unwrap_or(ACCENTS[0].2)
}

/// Cores-semente oferecidas nas opções (id, nome, RGB).
pub const ACCENTS: [(&str, &str, [u8; 3]); 7] = [
    ("windows", "Cor do sistema", [0x00, 0x67, 0xC0]),
    ("firefly", "Vagalume", [0xF6, 0xBE, 0x3F]),
    ("lavender", "Lavanda", [0x67, 0x50, 0xA4]),
    ("moss", "Musgo", [0x4C, 0x7A, 0x34]),
    ("ocean", "Oceano", [0x1F, 0x6F, 0xD1]),
    ("coral", "Coral", [0xE0, 0x5A, 0x47]),
    ("rose", "Rosa", [0xC2, 0x41, 0x8B]),
];

/// Fundos da janela no Windows 11 (id, nome, código do DWM).
pub const BACKDROPS: [(&str, &str, i32); 4] =
    [("mica", "Mica", 1), ("mica_alt", "Mica alternativo", 2), ("acrylic", "Acrílico", 3), ("solid", "Sólido", 0)];

/// Preferências de aparência compartilhadas por todos os apps FiLume.
#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    /// "system" | "light" | "dark"
    pub theme: String,
    pub accent: String,
    pub backdrop: String,
    /// Animações expressivas (molas e morph de formas).
    pub motion: bool,
}

impl Prefs {
    pub fn load() -> Prefs {
        let get = |k: &str, d: &str| filume_core::settings::get(k).unwrap_or_else(|| d.to_string());
        Prefs {
            theme: get("ui.theme", "system"),
            accent: get("ui.accent", "firefly"),
            backdrop: get("ui.backdrop", "solid"),
            motion: filume_core::settings::get_bool("ui.motion", true),
        }
    }

    pub fn seed(&self) -> [u8; 3] {
        if self.accent == SYSTEM_ACCENT {
            return system_accent();
        }
        if let Some(hex) = self.accent.strip_prefix('#') {
            if let Ok(v) = u32::from_str_radix(hex, 16) {
                return [(v >> 16) as u8, (v >> 8) as u8, v as u8];
            }
        }
        ACCENTS.iter().find(|a| a.0 == self.accent).map(|a| a.2).unwrap_or(ACCENTS[1].2)
    }

    pub fn backdrop_kind(&self) -> i32 {
        BACKDROPS.iter().find(|b| b.0 == self.backdrop).map(|b| b.2).unwrap_or(0)
    }
}

struct State {
    prefs: Prefs,
    /// Cor-semente usada (para notar quando a cor do sistema muda).
    seed: [u8; 3],
    dark: Palette,
    light: Palette,
    translucent: bool,
    last_check: Option<Instant>,
    stamp: Option<(SystemTime, u64)>,
}

static STATE: RwLock<Option<State>> = RwLock::new(None);

fn build_state(prefs: Prefs, translucent: bool) -> State {
    let seed = prefs.seed();
    let firefly = prefs.accent == "firefly";
    State {
        seed,
        dark: generate(seed, true, translucent, firefly),
        light: generate(seed, false, translucent, firefly),
        prefs,
        translucent,
        last_check: None,
        stamp: settings_stamp(),
    }
}

fn settings_stamp() -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(filume_core::data_dir().join("settings.ini")).ok()?;
    Some((m.modified().ok()?, m.len()))
}

pub fn prefs() -> Prefs {
    if let Some(s) = STATE.read().unwrap().as_ref() {
        return s.prefs.clone();
    }
    Prefs::load()
}

pub fn palette(ctx: &egui::Context) -> Palette {
    let dark = ctx.style().visuals.dark_mode;
    {
        let g = STATE.read().unwrap();
        if let Some(s) = g.as_ref() {
            return if dark { s.dark } else { s.light };
        }
    }
    let s = build_state(Prefs::load(), false);
    let p = if dark { s.dark } else { s.light };
    *STATE.write().unwrap() = Some(s);
    p
}

/// Paleta do modo claro/escuro pedido (ex.: superfícies invertidas).
pub fn palette_for(dark: bool) -> Palette {
    if let Some(s) = STATE.read().unwrap().as_ref() {
        return if dark { s.dark } else { s.light };
    }
    let s = build_state(Prefs::load(), false);
    if dark {
        s.dark
    } else {
        s.light
    }
}

pub const SEMIBOLD: &str = "filume-semibold";

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn font_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Mistura linear de cores (0 = a, 1 = b).
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let ua = a.to_srgba_unmultiplied();
    let ub = b.to_srgba_unmultiplied();
    // cor transparente não "puxa" o tom para o preto
    let (ca, cb) = match (ua[3], ub[3]) {
        (0, _) => ([ub[0], ub[1], ub[2]], [ub[0], ub[1], ub[2]]),
        (_, 0) => ([ua[0], ua[1], ua[2]], [ua[0], ua[1], ua[2]]),
        _ => ([ua[0], ua[1], ua[2]], [ub[0], ub[1], ub[2]]),
    };
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(ca[0], cb[0]), l(ca[1], cb[1]), l(ca[2], cb[2]), l(ua[3], ub[3]))
}

/// Camada de estado M3 (hover/pressionado): cor do conteúdo com opacidade.
pub fn state_layer(base: Color32, opacity: f32) -> Color32 {
    alpha(base, (opacity.clamp(0.0, 1.0) * 255.0) as u8)
}

pub fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn load_system_font(names: &[&str]) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        for n in names {
            if let Ok(b) = std::fs::read(format!("{windir}\\Fonts\\{n}")) {
                return Some(b);
            }
        }
    }
    let _ = names;
    None
}

/// Instala as fontes: Segoe UI Variable/Segoe UI (Windows) ou Inter (embutida),
/// + ícones Tabler.
pub fn install_fonts(ctx: &egui::Context) {
    ctx.set_fonts(font_definitions());
}

/// As mesmas fontes, para quem precisa acrescentar outras antes de instalar.
pub fn font_definitions() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let regular = load_system_font(&["segoeui.ttf"])
        .unwrap_or_else(|| include_bytes!("../../../assets/fonts/Inter-Regular.otf").to_vec());
    let semibold = load_system_font(&["seguisb.ttf", "segoeuib.ttf"])
        .unwrap_or_else(|| include_bytes!("../../../assets/fonts/Inter-SemiBold.otf").to_vec());
    fonts.font_data.insert("filume-regular".into(), Arc::new(egui::FontData::from_owned(regular)));
    fonts.font_data.insert("filume-semibold".into(), Arc::new(egui::FontData::from_owned(semibold)));
    // Ícones Tabler: só a área de uso privado, então podem vir antes das letras.
    fonts.font_data.insert(
        "icons".into(),
        Arc::new(egui::FontData::from_static(include_bytes!("../../../assets/fonts/Tabler-Subset.ttf")).tweak(egui::FontTweak {
            scale: 1.08,
            y_offset_factor: 0.0,
            y_offset: 0.0,
        })),
    );
    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    prop.insert(0, "icons".into());
    prop.insert(1, "filume-regular".into());
    let fallback: Vec<String> = prop.iter().skip(2).cloned().collect();
    let mut semi = vec!["icons".to_string(), "filume-semibold".to_string()];
    semi.extend(fallback);
    fonts.families.insert(FontFamily::Name(SEMIBOLD.into()), semi);
    fonts
}

fn visuals(p: &Palette) -> egui::Visuals {
    let mut v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.override_text_color = Some(p.text);
    v.weak_text_color = Some(p.text_muted);
    v.hyperlink_color = p.primary;
    v.faint_bg_color = p.surface_low;
    v.extreme_bg_color = p.surface_low;
    v.text_edit_bg_color = Some(p.surface_low);
    v.code_bg_color = p.surface_high;
    v.warn_fg_color = p.warning;
    v.error_fg_color = p.danger;
    v.panel_fill = p.bg;
    v.window_fill = p.surface_high;
    v.window_stroke = Stroke::NONE;
    v.window_corner_radius = CornerRadius::same(28);
    v.menu_corner_radius = CornerRadius::same(16);
    v.window_shadow = Shadow { offset: [0, 12], blur: 36, spread: 0, color: Color32::from_black_alpha(if p.dark { 120 } else { 50 }) };
    v.popup_shadow = Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(if p.dark { 100 } else { 40 }) };
    v.selection.bg_fill = mix(p.primary_container, p.primary, 0.15);
    v.selection.stroke = Stroke::new(2.0_f32, p.primary);
    v.text_cursor.stroke = Stroke::new(2.0_f32, p.primary);
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    v.striped = false;
    v.interact_cursor = Some(egui::CursorIcon::PointingHand);

    let r = CornerRadius::same(12);
    let hover_layer = mix(p.surface_highest, p.text, 0.08);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.surface;
    w.noninteractive.weak_bg_fill = p.surface;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.outline_soft);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);
    w.noninteractive.corner_radius = r;

    w.inactive.bg_fill = p.surface_highest;
    w.inactive.weak_bg_fill = p.surface_highest;
    w.inactive.bg_stroke = Stroke::new(1.0_f32, p.outline);
    w.inactive.fg_stroke = Stroke::new(1.0_f32, p.text);
    w.inactive.corner_radius = r;

    w.hovered.bg_fill = hover_layer;
    w.hovered.weak_bg_fill = hover_layer;
    w.hovered.bg_stroke = Stroke::new(1.0_f32, p.text_muted);
    w.hovered.fg_stroke = Stroke::new(1.5_f32, p.text);
    w.hovered.corner_radius = r;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = p.primary;
    w.active.weak_bg_fill = mix(p.surface_highest, p.primary, 0.3);
    w.active.bg_stroke = Stroke::new(2.0_f32, p.primary);
    w.active.fg_stroke = Stroke::new(2.0_f32, p.text);
    w.active.corner_radius = r;
    w.active.expansion = 0.0;

    w.open.bg_fill = p.surface_highest;
    w.open.weak_bg_fill = p.surface_highest;
    w.open.bg_stroke = Stroke::new(2.0_f32, p.primary);
    w.open.fg_stroke = Stroke::new(1.0_f32, p.text);
    w.open.corner_radius = r;
    v
}

fn style_common(s: &mut egui::Style, motion: bool) {
    s.text_styles = [
        (TextStyle::Small, font(12.0)),
        (TextStyle::Body, font(14.0)),
        (TextStyle::Button, font(14.0)),
        (TextStyle::Monospace, FontId::monospace(13.0)),
        (TextStyle::Heading, font(28.0)),
    ]
    .into();
    let sp = &mut s.spacing;
    sp.item_spacing = Vec2::new(8.0, 8.0);
    sp.button_padding = Vec2::new(14.0, 7.0);
    sp.interact_size = Vec2::new(40.0, 32.0);
    sp.menu_margin = Margin::same(8);
    sp.window_margin = Margin::same(24);
    sp.slider_width = 180.0;
    sp.combo_width = 200.0;
    sp.icon_width = 18.0;
    sp.icon_width_inner = 10.0;
    sp.scroll = egui::style::ScrollStyle::floating();
    s.interaction.selectable_labels = false;
    s.animation_time = if motion { 0.2 } else { 0.0 };
}

/// Aplica tema, cores e estilo a partir das preferências atuais.
pub fn apply(ctx: &egui::Context) {
    let translucent = STATE.read().unwrap().as_ref().map(|s| s.translucent).unwrap_or(false);
    apply_with(ctx, Prefs::load(), translucent);
}

fn apply_with(ctx: &egui::Context, prefs: Prefs, translucent: bool) {
    let state = build_state(prefs.clone(), translucent);
    ctx.set_visuals_of(Theme::Dark, visuals(&state.dark));
    ctx.set_visuals_of(Theme::Light, visuals(&state.light));
    let motion = prefs.motion;
    ctx.all_styles_mut(|s| style_common(s, motion));
    let tp = match prefs.theme.as_str() {
        "dark" => egui::ThemePreference::Dark,
        "light" => egui::ThemePreference::Light,
        _ => egui::ThemePreference::System,
    };
    ctx.options_mut(|o| {
        o.theme_preference = tp;
        o.fallback_theme = Theme::Dark;
    });
    *STATE.write().unwrap() = Some(state);
}

/// Liga/desliga as superfícies translúcidas (janela com fundo do sistema).
pub fn set_translucent(ctx: &egui::Context, on: bool) {
    let cur = STATE.read().unwrap().as_ref().map(|s| (s.translucent, s.prefs.clone()));
    match cur {
        Some((t, _)) if t == on => {}
        Some((_, prefs)) => apply_with(ctx, prefs, on),
        None => apply_with(ctx, Prefs::load(), on),
    }
}

/// Grava uma preferência global e aplica imediatamente neste app
/// (os outros apps recebem a mudança via [`sync`]).
pub fn set_pref(ctx: &egui::Context, key: &str, value: &str) {
    let _ = filume_core::settings::set(key, value);
    let translucent = STATE.read().unwrap().as_ref().map(|s| s.translucent).unwrap_or(false);
    apply_with(ctx, Prefs::load(), translucent);
}

/// Relê as preferências se o arquivo de configurações mudou (outro app FiLume
/// pode tê-las alterado). Retorna `true` se algo mudou.
pub fn sync(ctx: &egui::Context) -> bool {
    let due = {
        let g = STATE.read().unwrap();
        match g.as_ref() {
            Some(s) => s.last_check.is_none_or(|t| t.elapsed().as_millis() >= 700),
            None => true,
        }
    };
    ctx.request_repaint_after(std::time::Duration::from_millis(750));
    if !due {
        return false;
    }
    let stamp = settings_stamp();
    let (changed, translucent) = {
        let mut g = STATE.write().unwrap();
        match g.as_mut() {
            Some(s) => {
                s.last_check = Some(Instant::now());
                let changed = s.stamp != stamp;
                s.stamp = stamp;
                (changed, s.translucent)
            }
            None => (true, false),
        }
    };
    if !changed {
        // A cor do sistema pode mudar com o app aberto (Configurações > Personalização).
        let system = STATE.read().unwrap().as_ref().and_then(|s| {
            (s.prefs.accent == SYSTEM_ACCENT && s.seed != system_accent()).then(|| s.prefs.clone())
        });
        if let Some(prefs) = system {
            apply_with(ctx, prefs, translucent);
            return true;
        }
        return false;
    }
    let prefs = Prefs::load();
    let same = STATE.read().unwrap().as_ref().is_some_and(|s| s.prefs == prefs);
    if !same {
        apply_with(ctx, prefs, translucent);
        if let Some(s) = STATE.write().unwrap().as_mut() {
            s.stamp = stamp;
            s.last_check = Some(Instant::now());
        }
        return true;
    }
    false
}

/// Compatibilidade: tema atual ("system" | "dark" | "light").
pub fn theme_preference() -> String {
    prefs().theme
}

pub fn set_theme_preference(ctx: &egui::Context, pref: &str) {
    set_pref(ctx, "ui.theme", pref);
}
