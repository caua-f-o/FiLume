//! FiMotion — editor de vídeo do ecossistema FiLume.
//!
//! O app é só o editor: projetos `.fimotion`, linha do tempo, textos, música,
//! efeitos e exportação. Assistir, dividir, comprimir e gerar legendas é do
//! FiVID, o player.
//!
//! Linha de comando:
//! - sem argumentos: projeto novo, vazio;
//! - `projeto.fimotion`: abre o projeto;
//! - `--editar arquivos…`: projeto novo com os arquivos na linha do tempo
//!   (é o que o "Editar" do FiVID manda);
//! - só vídeos (sem `--editar`): repassa ao FiVID. Acontece quando o Windows
//!   ainda abre vídeos pelo registro de quando o player se chamava FiMotion.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod editor;

use filume_core as core;
use filume_ui::modules_ui::{Finished as InstallFinished, Installer};
use filume_ui::{chrome, Toasts};
use std::path::PathBuf;

const APP_TITLE: &str = "FiMotion";
/// O player (FiVID), para onde vão os vídeos abertos só para assistir.
const PLAYER_ID: &str = "filume.video";
const PLAYER_MODULE: &str = "fivid";

/// O que fazer com os argumentos da linha de comando.
#[derive(Debug, PartialEq)]
enum Start {
    /// Projeto novo com estes arquivos (vazio se não houver nenhum).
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
    if edit || args.is_empty() {
        Start::New(args)
    } else {
        Start::Watch(args)
    }
}

struct MotionApp {
    editor: editor::Editor,
    toasts: Toasts,
    title_shown: String,
    /// Vídeos para assistir com o FiVID, que está sendo baixado.
    watch: Option<Vec<PathBuf>>,
    installer: Installer,
}

impl MotionApp {
    fn new(cc: &eframe::CreationContext<'_>, start: Start) -> MotionApp {
        let ctx = &cc.egui_ctx;
        let mut toasts = Toasts::default();
        let mut installer = Installer::default();
        let mut watch = None;
        let editor = match start {
            Start::Project(p) => match editor::Editor::open(ctx, &p) {
                Ok(e) => e,
                Err(e) => {
                    toasts.error(e);
                    editor::Editor::new(ctx, &[])
                }
            },
            Start::New(media) => editor::Editor::new(ctx, &media),
            // o FiVID não está instalado: oferece baixá-lo
            Start::Watch(media) => {
                installer.request_module(ctx, PLAYER_MODULE, "FiVID — player de vídeo");
                watch = Some(media);
                editor::Editor::new(ctx, &[])
            }
        };
        MotionApp { editor, toasts, title_shown: String::new(), watch, installer }
    }

    fn poll_installer(&mut self, ctx: &egui::Context) {
        if let Some(f) = self.installer.poll() {
            let Some(files) = self.watch.take() else { return };
            match f {
                InstallFinished::Done(_) => match core::launch_app(PLAYER_ID, &files) {
                    // o vídeo abriu no FiVID: o editor vazio não tem o que fazer
                    Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(e) => self.toasts.error(format!("Não foi possível abrir o FiVID: {e}")),
                },
                InstallFinished::Cancelled => self.editor = editor::Editor::new(ctx, &files),
                InstallFinished::Failed(e) => {
                    self.toasts.error(e);
                    self.editor = editor::Editor::new(ctx, &files);
                }
            }
        }
        self.installer.show(ctx);
    }
}

impl Drop for MotionApp {
    fn drop(&mut self) {
        // grava o projeto ao fechar a janela
        self.editor.close();
    }
}

impl eframe::App for MotionApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        chrome::clear_color()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        chrome::frame(ctx);
        chrome::paint_background(ctx);
        self.editor.show(ctx, &mut self.toasts);
        let t = format!("{} — {APP_TITLE}", self.editor.name());
        if t != self.title_shown {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(t.clone()));
            self.title_shown = t;
        }
        self.poll_installer(ctx);
        filume_ui::drop_overlay_ex(ctx, "Solte para importar", "Vídeos, músicas e fotos entram na biblioteca do projeto. Soltos sobre a linha do tempo, entram também no vídeo.");
        self.toasts.show(ctx);
    }
}

fn main() -> eframe::Result<()> {
    filume_ui::install_crash_handler(APP_TITLE);
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let start = parse_args(args);
    if let Start::Watch(files) = &start {
        // assistir é com o FiVID; sem ele, a janela oferece baixá-lo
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
        assert_eq!(parse_args(vec![]), Start::New(vec![]));
        assert_eq!(parse_args(v(&["--editar", "a.mp4", "b.mp3"])), Start::New(v(&["a.mp4", "b.mp3"])));
        assert_eq!(parse_args(v(&["a.mp4"])), Start::Watch(v(&["a.mp4"])));
        assert_eq!(parse_args(v(&["x/Projeto 1.FiMotion"])), Start::Project(PathBuf::from("x/Projeto 1.FiMotion")));
        assert_eq!(parse_args(v(&["--editar", "p.fimotion", "a.mp4"])), Start::Project(PathBuf::from("p.fimotion")));
        assert_eq!(parse_args(v(&["--completo"])), Start::New(vec![]));
    }
}
