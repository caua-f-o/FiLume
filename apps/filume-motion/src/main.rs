//! FiMotion — editor de vídeo do ecossistema FiLume.
//!
//! O app é só o editor: projetos `.fimotion`, linha do tempo, textos, música,
//! efeitos e exportação. Assistir, dividir, comprimir e gerar legendas é do
//! FiPlay, o player.
//!
//! Linha de comando:
//! - sem argumentos: tela inicial (projetos);
//! - `projeto.fimotion`: abre o projeto;
//! - `--editar arquivos…`: projeto novo com os arquivos na linha do tempo
//!   (é o que o "Editar" do FiPlay manda);
//! - só vídeos (sem `--editar`): repassa ao FiPlay. Acontece quando o Windows
//!   ainda abre vídeos pelo registro de quando o player se chamava FiMotion.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod editor;

use filume_core as core;
use filume_ui::modules_ui::{Finished as InstallFinished, Installer};
use filume_ui::{chrome, Toasts};
use std::path::PathBuf;

const APP_TITLE: &str = "FiMotion";
/// O player (FiPlay), para onde vão os vídeos abertos só para assistir.
const PLAYER_ID: &str = "filume.video";
const PLAYER_MODULE: &str = "fivid";

/// O que fazer com os argumentos da linha de comando.
#[derive(Debug, PartialEq)]
enum Start {
    /// Tela inicial, com os projetos.
    Home,
    /// Projeto novo com estes arquivos.
    New(Vec<PathBuf>),
    /// Abre um projeto.
    Project(PathBuf),
    /// Vídeos para assistir: vão para o player.
    Watch(Vec<PathBuf>),
}

fn is_project(p: &std::path::Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case(editor::PROJECT_EXT))
}

fn parse_args(mut args: Vec<PathBuf>) -> Start {
    let edit = args.iter().any(|a| a.as_os_str() == "--editar");
    args.retain(|a| a.as_os_str() != "--editar" && a.as_os_str() != "--completo");
    if let Some(p) = args.iter().find(|p| is_project(p)) {
        return Start::Project(p.clone());
    }
    if args.is_empty() {
        Start::Home
    } else if edit {
        Start::New(args)
    } else {
        Start::Watch(args)
    }
}

/// O que a janela mostra.
enum Screen {
    Home(editor::home::Home),
    Editor(Box<editor::Editor>),
}

struct MotionApp {
    screen: Screen,
    toasts: Toasts,
    title_shown: String,
    /// Vídeos para assistir com o FiPlay, que está sendo baixado.
    watch: Option<Vec<PathBuf>>,
    installer: Installer,
}

impl MotionApp {
    fn new(cc: &eframe::CreationContext<'_>, start: Start) -> MotionApp {
        let ctx = &cc.egui_ctx;
        let mut toasts = Toasts::default();
        let mut installer = Installer::default();
        let mut watch = None;
        let home = |ctx: &egui::Context| Screen::Home(editor::home::Home::new(ctx));
        let screen = match start {
            Start::Home => home(ctx),
            Start::Project(p) => match editor::Editor::open(ctx, &p) {
                Ok(e) => Screen::Editor(Box::new(e)),
                Err(e) => {
                    toasts.error(e);
                    home(ctx)
                }
            },
            Start::New(media) => Screen::Editor(Box::new(editor::Editor::new(ctx, &media))),
            // o FiPlay não está instalado: oferece baixá-lo
            Start::Watch(media) => {
                installer.request_module(ctx, PLAYER_MODULE, "FiPlay — player de vídeo");
                watch = Some(media);
                home(ctx)
            }
        };
        MotionApp { screen, toasts, title_shown: String::new(), watch, installer }
    }

    fn edit(&mut self, e: editor::Editor) {
        self.screen = Screen::Editor(Box::new(e));
    }

    fn update_screen(&mut self, ctx: &egui::Context) {
        match &mut self.screen {
            Screen::Home(h) => {
                let pick = h.show(ctx);
                for (ok, t) in h.take_notes() {
                    if ok {
                        self.toasts.success(t)
                    } else {
                        self.toasts.error(t)
                    }
                }
                match pick {
                    Some(editor::home::Pick::New(aspect, media)) => self.edit(editor::Editor::new_with(ctx, &media, aspect)),
                    Some(editor::home::Pick::Open(p)) => match editor::Editor::open(ctx, &p) {
                        Ok(e) => self.edit(e),
                        Err(e) => self.toasts.error(e),
                    },
                    None => {}
                }
            }
            Screen::Editor(e) => {
                if let Some(editor::Event::Home) = e.show(ctx, &mut self.toasts) {
                    // o editor já gravou o projeto (e a miniatura)
                    self.screen = Screen::Home(editor::home::Home::new(ctx));
                }
            }
        }
    }

    fn poll_installer(&mut self, ctx: &egui::Context) {
        if let Some(f) = self.installer.poll() {
            let Some(files) = self.watch.take() else { return };
            match f {
                InstallFinished::Done(_) => match core::launch_app(PLAYER_ID, &files) {
                    // o vídeo abriu no FiPlay: o editor vazio não tem o que fazer
                    Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(e) => self.toasts.error(format!("Não foi possível abrir o FiPlay: {e}")),
                },
                InstallFinished::Cancelled => self.edit(editor::Editor::new(ctx, &files)),
                InstallFinished::Failed(e) => {
                    self.toasts.error(e);
                    self.edit(editor::Editor::new(ctx, &files));
                }
            }
        }
        self.installer.show(ctx);
    }
}

impl Drop for MotionApp {
    fn drop(&mut self) {
        // grava o projeto ao fechar a janela
        if let Screen::Editor(e) = &mut self.screen {
            e.close();
        }
    }
}

impl eframe::App for MotionApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        chrome::clear_color()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        chrome::frame(ctx);
        chrome::paint_background(ctx);
        self.update_screen(ctx);
        let t = match &self.screen {
            Screen::Editor(e) => format!("{} — {APP_TITLE}", e.name()),
            Screen::Home(_) => APP_TITLE.to_string(),
        };
        if t != self.title_shown {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(t.clone()));
            self.title_shown = t;
        }
        self.poll_installer(ctx);
        match &self.screen {
            Screen::Editor(_) => filume_ui::drop_overlay_ex(ctx, "Solte para importar", "Vídeos, músicas e fotos entram na biblioteca do projeto. Soltos sobre a linha do tempo, entram também no vídeo."),
            Screen::Home(_) => filume_ui::drop_overlay_ex(ctx, "Solte para começar", "Um projeto novo é criado com os arquivos na linha do tempo."),
        }
        self.toasts.show(ctx);
    }
}

fn main() -> eframe::Result<()> {
    filume_ui::install_crash_handler(APP_TITLE);
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let start = parse_args(args);
    if let Start::Watch(files) = &start {
        // assistir é com o FiPlay; sem ele, a janela oferece baixá-lo
        if core::app(PLAYER_ID).is_some_and(|a| a.available) && core::launch_app(PLAYER_ID, files).is_ok() {
            return Ok(());
        }
    }
    filume_ui::run(
        filume_ui::WindowSpec {
            app_id: "filume-motion",
            title: APP_TITLE,
            icon_png: filume_ui::LOGO_MOTION_PNG,
            size: [1280.0, 780.0],
            min_size: [640.0, 420.0],
        },
        move |cc| MotionApp::new(cc, start),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<PathBuf> {
        a.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn args() {
        assert_eq!(parse_args(vec![]), Start::Home);
        assert_eq!(parse_args(v(&["--editar", "a.mp4", "b.mp3"])), Start::New(v(&["a.mp4", "b.mp3"])));
        assert_eq!(parse_args(v(&["a.mp4"])), Start::Watch(v(&["a.mp4"])));
        assert_eq!(parse_args(v(&["x/Projeto 1.FiMotion"])), Start::Project(PathBuf::from("x/Projeto 1.FiMotion")));
        assert_eq!(parse_args(v(&["--editar", "p.fimotion", "a.mp4"])), Start::Project(PathBuf::from("p.fimotion")));
        assert_eq!(parse_args(v(&["--completo"])), Start::Home);
        assert_eq!(parse_args(v(&["--editar"])), Start::Home);
    }
}
