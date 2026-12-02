//! FiLume — imports files, identifies them and asks before handing each one to
//! the right app of the ecosystem.
//!
//! Rust owns the UI and every piece of state; the C++ core (via `core_ffi`)
//! does detection and routing.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod core_ffi;
mod launcher;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;

use slint::{Color, Model, ModelRc, SharedString, VecModel};

use core_ffi::{AppInfo, Core, Resolution};

slint::include_modules!();

const NEUTRAL: u32 = 0x8A8A8A;
const DANGER: u32 = 0xD13438;

struct State {
    core: Core,
    apps: Vec<AppInfo>,
    queue: VecDeque<Resolution>,
    current: Option<Resolution>,
    batch_total: usize,
    batch_seen: usize,
    history: Rc<VecModel<ImportEntry>>,
}

impl State {
    fn app(&self, id: &str) -> Option<&AppInfo> {
        self.apps.iter().find(|a| a.id == id)
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let window = AppWindow::new()?;
    let core = Core::new();
    let apps = core.apps();

    window.set_version(env!("CARGO_PKG_VERSION").into());
    window.set_apps(ModelRc::new(VecModel::from(
        apps.iter()
            .map(|a| AppCard {
                id: a.id.as_str().into(),
                name: a.name.as_str().into(),
                tagline: a.tagline.as_str().into(),
                accent: color(a.accent),
                initial: initial(&a.name),
            })
            .collect::<Vec<_>>(),
    )));

    let history = Rc::new(VecModel::<ImportEntry>::default());
    window.set_history(ModelRc::from(history.clone()));

    let state = Rc::new(RefCell::new(State {
        core,
        apps,
        queue: VecDeque::new(),
        current: None,
        batch_total: 0,
        batch_seen: 0,
        history,
    }));

    window.on_import_files({
        let (weak, state) = (window.as_weak(), state.clone());
        move || {
            let Some(files) = rfd::FileDialog::new().set_title("Importar arquivos").pick_files() else {
                return;
            };
            if let Some(window) = weak.upgrade() {
                enqueue(&window, &state, files);
            }
        }
    });

    window.on_confirm({
        let (weak, state) = (window.as_weak(), state.clone());
        move || {
            let Some(window) = weak.upgrade() else { return };
            {
                let mut st = state.borrow_mut();
                if let Some(r) = st.current.take() {
                    if window.get_always_open() && window.get_pending().can_remember {
                        st.core.remember(&r.extension, &r.app_id);
                    }
                    open(&st, &r, false);
                }
            }
            advance(&window, &state);
        }
    });

    window.on_cancel({
        let (weak, state) = (window.as_weak(), state.clone());
        move || {
            let Some(window) = weak.upgrade() else { return };
            {
                let mut st = state.borrow_mut();
                if let Some(r) = st.current.take() {
                    let (status, tone) = if r.app_id.is_empty() {
                        (if r.kind == "executable" { "Bloqueado" } else { "Não aberto" }, 3)
                    } else {
                        ("Cancelado", 1)
                    };
                    record(&st, &r, status.to_owned(), tone);
                }
            }
            advance(&window, &state);
        }
    });

    window.on_clear_history({
        let state = state.clone();
        move || state.borrow().history.set_vec(Vec::new())
    });

    // Files passed on the command line ("Abrir com FiLume") go through the same flow.
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if !args.is_empty() {
        enqueue(&window, &state, args);
    }

    window.run()
}

fn enqueue(window: &AppWindow, state: &Rc<RefCell<State>>, files: Vec<PathBuf>) {
    {
        let mut st = state.borrow_mut();
        for file in &files {
            let resolution = st.core.resolve(file);
            st.queue.push_back(resolution);
        }
        st.batch_total += files.len();
    }
    if state.borrow().current.is_none() {
        advance(window, state);
    }
}

/// Shows the next file that needs a decision, opening remembered ones directly.
fn advance(window: &AppWindow, state: &Rc<RefCell<State>>) {
    let mut st = state.borrow_mut();
    while let Some(r) = st.queue.pop_front() {
        st.batch_seen += 1;
        if r.remembered && r.error.is_empty() && !r.app_id.is_empty() {
            open(&st, &r, true);
            continue;
        }
        let pending = pending_for(&st, &r);
        st.current = Some(r);
        drop(st);
        window.set_always_open(false);
        window.set_pending(pending);
        window.set_show_dialog(true);
        window.invoke_focus_dialog();
        return;
    }
    st.batch_total = 0;
    st.batch_seen = 0;
    window.set_show_dialog(false);
}

fn open(st: &State, r: &Resolution, automatic: bool) {
    let app_name = st.app(&r.app_id).map(|a| a.name.clone()).unwrap_or_default();
    let plan = st.core.launch_plan(&r.app_id, &r.path);
    let (status, tone) = match launcher::launch(&plan) {
        Ok(launcher::Outcome::Launched) if automatic => (format!("Aberto em {app_name} (automático)"), 0),
        Ok(launcher::Outcome::Launched) => (format!("Aberto em {app_name}"), 0),
        Ok(launcher::Outcome::NotInstalled) => (format!("Enviado a {app_name} · app ainda não instalado"), 2),
        Err(e) => (format!("Falha ao abrir {app_name}: {e}"), 3),
    };
    record(st, r, status, tone);
}

fn record(st: &State, r: &Resolution, status: String, tone: i32) {
    let app = st.app(&r.app_id);
    let entry = ImportEntry {
        file_name: r.file_name.as_str().into(),
        type_label: type_line(r).into(),
        status: status.into(),
        tone,
        accent: color(app.map_or(if tone == 3 { DANGER } else { NEUTRAL }, |a| a.accent)),
        initial: app.map_or_else(|| SharedString::from("?"), |a| initial(&a.name)),
    };
    st.history.insert(0, entry);
    // Keep the list bounded.
    while st.history.row_count() > 200 {
        st.history.remove(st.history.row_count() - 1);
    }
}

fn pending_for(st: &State, r: &Resolution) -> Pending {
    let app = st.app(&r.app_id);
    let has_app = app.is_some() && r.error.is_empty();
    let app_name = app.map(|a| a.name.clone()).unwrap_or_default();

    let (severity, title, text) = if !r.error.is_empty() {
        (2, "Não foi possível ler o arquivo".to_owned(), capitalize(&r.error))
    } else if r.kind == "executable" {
        let disguise = if r.extension_mismatch {
            format!(" Atenção: ele está disfarçado com a extensão .{}.", r.extension)
        } else {
            String::new()
        };
        (
            2,
            "Programas não são abertos pelo FiLume".to_owned(),
            format!("Por segurança, o FiLume não executa programas nem scripts.{disguise}"),
        )
    } else if !has_app {
        (
            1,
            "Tipo não reconhecido".to_owned(),
            "Nenhum aplicativo do ecossistema abre este tipo de arquivo ainda.".to_owned(),
        )
    } else if r.extension_mismatch {
        let name_part = if r.extension.is_empty() {
            "O nome do arquivo não indica o tipo".to_owned()
        } else {
            format!("O nome termina em .{}", r.extension)
        };
        (
            1,
            "O nome não corresponde ao conteúdo".to_owned(),
            format!(
                "{name_part}, mas o conteúdo é {}. Ele será tratado como {}.",
                lower_first(&r.type_label_or_kind()),
                lower_first(&r.kind_label)
            ),
        )
    } else {
        (0, String::new(), String::new())
    };

    let position = if st.batch_total > 1 {
        format!("Arquivo {} de {}", st.batch_seen, st.batch_total)
    } else {
        String::new()
    };

    Pending {
        file_name: r.file_name.as_str().into(),
        type_label: type_line(r).into(),
        size_label: if r.error.is_empty() { human_size(r.size_bytes) } else { "—".into() }.into(),
        method_label: if r.method_label.is_empty() { "—".into() } else { capitalize(&r.method_label) }.into(),
        app_name: app_name.as_str().into(),
        accent: color(match app {
            Some(a) if has_app => a.accent,
            _ if severity == 2 => DANGER,
            _ => NEUTRAL,
        }),
        initial: if has_app { initial(&app_name) } else { "!".into() },
        has_app,
        severity,
        warning_title: title.into(),
        warning_text: text.into(),
        extension: r.extension.as_str().into(),
        can_remember: has_app && !r.extension_mismatch && !r.extension.is_empty(),
        position_label: position.into(),
    }
}

impl Resolution {
    fn type_label_or_kind(&self) -> String {
        if self.type_label.is_empty() { self.kind_label.clone() } else { self.type_label.clone() }
    }
}

fn type_line(r: &Resolution) -> String {
    let label = r.type_label_or_kind();
    if r.mime.is_empty() || r.mime == "application/octet-stream" {
        label
    } else {
        format!("{label} · {}", r.mime)
    }
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    // pt-BR decimal comma.
    format!("{value:.1} {}", UNITS[unit]).replace('.', ",")
}

fn color(rgb: u32) -> Color {
    Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

fn initial(name: &str) -> SharedString {
    name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into()
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn lower_first(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map(|c| c.to_lowercase().chain(chars).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::human_size;

    #[test]
    fn sizes_use_brazilian_format() {
        assert_eq!(human_size(512), "512 bytes");
        assert_eq!(human_size(1536), "1,5 KB");
        assert_eq!(human_size(5 * 1024 * 1024), "5,0 MB");
    }
}
