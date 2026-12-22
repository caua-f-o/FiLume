//! FiLume — central do ecossistema. Importa arquivos, detecta o tipo pelo núcleo C++
//! e confirma com o usuário qual app do ecossistema vai abri-los.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use egui::{Align, Align2, Color32, CornerRadius, Layout, RichText, Sense, Stroke, Vec2};
use filume_core::{self as core, modules, AppInfo, Detect, FileInfo, Kind, Route};
use filume_ui::modules_ui::{self, Catalog, Finished, Installer};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{chrome, icons, theme, theme::font, theme::font_semibold, Toasts};
use std::path::PathBuf;

mod banner;

const SYSTEM: &str = "__system__";
const SKIP: &str = "__skip__";
/// Altura da faixa dos botões da janela (o painel de conteúdo começa abaixo).
const CAPTION_H: f32 = 44.0;

/// Frase de boas-vindas, sorteada a cada abertura.
fn greeting() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let list = [
        "O que vamos abrir hoje?".to_string(),
        "Por onde começamos?".to_string(),
        "Que bom ter você de volta.".to_string(),
        "Solte um arquivo e deixe o resto com o FiLume.".to_string(),
        "Vamos dar um jeito nesses arquivos?".to_string(),
        "Pronto quando você estiver.".to_string(),
        "Tem algum arquivo esperando por você?".to_string(),
        "Um lugar para todos os seus arquivos.".to_string(),
    ];
    let i = (now.subsec_nanos() as usize ^ now.as_secs() as usize) % list.len();
    list[i].clone()
}

/// Botão redondo só com ícone, preenchido (tonal), do tamanho dos botões ao lado.
fn circle_button(ui: &mut egui::Ui, icon: &str, tip: &str) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.12);
    let enabled = ui.is_enabled();
    ui.painter().circle_filled(rect.center(), 20.0, theme::mix(p.secondary_container, p.on_secondary_container, hover * 0.12));
    let fg = if enabled { p.on_secondary_container } else { theme::state_layer(p.text, 0.38) };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, font(19.0), fg);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

/// Botão de ícone tonal do M3 (36 px); `selected` = estado "ligado" (preenchido).
fn tonal_icon(ui: &mut egui::Ui, icon: &str, tip: &str, selected: bool) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.12);
    let enabled = ui.is_enabled();
    let (bg, fg) = if selected { (p.primary, p.on_primary) } else { (p.secondary_container, p.on_secondary_container) };
    let (bg, fg) = if enabled { (bg, fg) } else { (theme::state_layer(p.text, 0.10), theme::state_layer(p.text, 0.38)) };
    ui.painter().circle_filled(rect.center(), 18.0, bg);
    ui.painter().circle_filled(rect.center(), 18.0, theme::state_layer(fg, hover * 0.10));
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, font(18.0), fg);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

/// Ícone temático (como os ícones temáticos do Material You): o ladrilho
/// ganha os tons de `primary_container` e o vaga-lume os de `primary`,
/// mantendo o degradê do fundo, o sombreado do inseto e o brilho do abdômen.
/// `px` vem de `LOGO_THEMED_PNG` (canais separados, extraídos do logo).
fn themed_logo(px: &[u8], p: &theme::Palette) -> Vec<u8> {
    fn smooth(a: f32, b: f32, x: f32) -> f32 {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
    let white = Color32::WHITE;
    let black = Color32::BLACK;
    // fundo com contraste suave; inseto bem destacado do fundo
    let (bg_lo, bg_hi, fg_lo, fg_hi) = if p.dark {
        (
            theme::mix(p.primary_container, black, 0.30),
            theme::mix(p.primary_container, p.primary, 0.12),
            theme::mix(p.primary, black, 0.10),
            theme::mix(p.primary, white, 0.45),
        )
    } else {
        (
            theme::mix(p.primary_container, p.primary, 0.10),
            theme::mix(p.primary_container, white, 0.40),
            theme::mix(p.primary, black, 0.30),
            theme::mix(p.primary, white, 0.15),
        )
    };
    let glow_col = if p.dark { theme::mix(p.primary, white, 0.85) } else { theme::mix(p.primary, white, 0.70) };
    let mut out = px.to_vec();
    for c in out.chunks_exact_mut(4) {
        let lb = c[0] as f32 / 255.0;
        let lg = c[1] as f32 / 255.0;
        let m = c[2] as f32 / 255.0;
        let bg = theme::mix(bg_lo, bg_hi, lb);
        let fg = theme::mix(fg_lo, fg_hi, smooth(0.40, 0.85, lg));
        let fg = theme::mix(fg, glow_col, smooth(0.84, 0.96, lg));
        let o = theme::mix(bg, fg, m);
        c[0] = o.r();
        c[1] = o.g();
        c[2] = o.b();
    }
    out
}

fn kind_icon(k: Kind) -> &'static str {
    match k {
        Kind::Pdf => icons::FILE_PDF,
        Kind::Image => icons::IMAGE,
        Kind::Video => icons::FILM_STRIP,
        Kind::Audio => icons::MUSIC_NOTES,
        Kind::Document => icons::FILE_DOC,
        Kind::Spreadsheet => icons::FILE_XLS,
        Kind::Presentation => icons::FILE_PPT,
        Kind::Text => icons::FILE_CODE,
        Kind::Archive => icons::FILE_ZIP,
        Kind::Ebook => icons::BOOK_OPEN,
        Kind::Unknown => icons::FILE,
    }
}

fn app_icon(id: &str) -> &'static str {
    match id {
        "filume.pdf" => icons::FILE_PDF,
        "filume.image" => icons::IMAGE,
        "filume.convert" => icons::ARROWS_EXCHANGE,
        "filume.video" => icons::FILM_STRIP,
        "filume.motion" => icons::MOVIE,
        "filume.audio" => icons::MUSIC_NOTES,
        "filume.docs" => icons::FILE_DOC,
        "filume.text" => icons::FILE_CODE,
        "filume.archive" => icons::FILE_ZIP,
        "filume.ebook" => icons::BOOK_OPEN,
        _ => icons::APP_WINDOW,
    }
}

fn ask_key(k: Kind) -> String {
    format!("route.ask.{}", k.key())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Apps,
    Recents,
}

/// Arquivo aguardando confirmação.
struct Pending {
    info: FileInfo,
    route: Route,
    /// id do app escolhido, SYSTEM ou SKIP.
    choice: String,
}

impl Pending {
    fn new(info: FileInfo) -> Pending {
        let route = core::route(&info);
        let choice = match route.target() {
            Some(a) => a.id.clone(),
            None if info.is_dir => SKIP.into(),
            None => SYSTEM.into(),
        };
        Pending { info, route, choice }
    }
}

struct Hub {
    page: Page,
    logo: Option<egui::TextureHandle>,
    logo_pdf: Option<egui::TextureHandle>,
    logo_video: Option<egui::TextureHandle>,
    logo_motion: Option<egui::TextureHandle>,
    logo_image: Option<egui::TextureHandle>,
    logo_convert: Option<egui::TextureHandle>,
    logo_text: Option<egui::TextureHandle>,
    apps: Vec<AppInfo>,
    recents: Vec<core::Recent>,
    pending: Vec<Pending>,
    dont_ask: bool,
    toasts: Toasts,
    options_open: bool,
    engines: Engines,
    catalog: Catalog,
    installer: Installer,
    /// A central foi atualizada: falta reabrir.
    restart: bool,
    /// Instalação pedida antes de a lista de versões chegar.
    want_install: Option<String>,
    /// Frase de boas-vindas (sorteada a cada abertura).
    greeting: String,
    /// Logo recolorido para a cor do tema (semente, textura).
    logo_tinted: Option<(([u8; 3], bool), egui::TextureHandle)>,
    /// Fixado no menu Iniciar, por app ("central" = a própria central).
    pins: std::collections::HashMap<String, bool>,
    /// Desinstalação aguardando confirmação: (módulo, nome do app).
    confirm_remove: Option<(String, String)>,
}

struct Engines {
    pdfium: Result<PathBuf, String>,
    naps2: Option<PathBuf>,
}

impl Hub {
    fn new(cc: &eframe::CreationContext<'_>, args: Vec<PathBuf>) -> Hub {
        let ctx = &cc.egui_ctx;
        let mut hub = Hub {
            page: Page::Home,
            logo: filume_ui::texture_from_png(ctx, "logo", filume_ui::LOGO_PNG),
            logo_pdf: filume_ui::texture_from_png(ctx, "logo-pdf", filume_ui::LOGO_PDF_PNG),
            logo_video: filume_ui::texture_from_png(ctx, "logo-video", filume_ui::LOGO_VIDEO_PNG),
            logo_motion: filume_ui::texture_from_png(ctx, "logo-motion", filume_ui::LOGO_MOTION_PNG),
            logo_image: filume_ui::texture_from_png(ctx, "logo-image", filume_ui::LOGO_IMAGE_PNG),
            logo_convert: filume_ui::texture_from_png(ctx, "logo-convert", filume_ui::LOGO_CONVERT_PNG),
            logo_text: filume_ui::texture_from_png(ctx, "logo-text", filume_ui::LOGO_TEXT_PNG),
            apps: core::apps(),
            recents: core::recents::list(),
            pending: Vec::new(),
            dont_ask: false,
            toasts: Toasts::default(),
            options_open: false,
            engines: Engines { pdfium: core::pdf_init(), naps2: core::naps2::console_path() },
            catalog: Catalog::default(),
            installer: Installer::default(),
            restart: false,
            want_install: None,
            greeting: greeting(),
            logo_tinted: None,
            pins: Default::default(),
            confirm_remove: None,
        };
        // a pasta do FiLume portátil pode ter mudado: refaz os atalhos
        core::start_menu_sync();
        hub.catalog.auto_check(ctx);
        if !args.is_empty() {
            hub.import(args);
        }
        hub
    }

    fn refresh(&mut self) {
        self.apps = core::apps();
        self.recents = core::recents::list();
    }

    // ------------------------------------------------------- apps e módulos

    /// Pede a instalação de um módulo (com as dependências que faltam).
    fn install(&mut self, ctx: &egui::Context, id: &str) {
        if self.catalog.manifest.is_none() {
            self.want_install = Some(id.to_string());
            self.catalog.check(ctx);
            self.toasts.info("Buscando a lista de versões…");
            return;
        }
        match self.catalog.plan(id) {
            Ok(mods) if mods.is_empty() => self.toasts.info("Já está instalado e atualizado."),
            Ok(mods) => {
                let name = self.catalog.module(id).map(|m| m.name.clone()).unwrap_or_else(|| id.to_string());
                let desc = self.catalog.module(id).map(|m| m.description.clone()).unwrap_or_default();
                self.installer.request(format!("Instalar {name}"), desc, mods);
            }
            Err(e) => self.toasts.error(e),
        }
    }

    fn update_all(&mut self) {
        let mods = self.catalog.updates();
        let v = self.catalog.manifest.as_ref().map(|m| m.version.clone()).unwrap_or_default();
        let notes = self.catalog.manifest.as_ref().map(|m| m.notes.clone()).unwrap_or_default();
        self.installer.request(format!("Atualizar para o FiLume {}", modules::version_label(&v)), notes, mods);
    }

    fn uninstall(&mut self, id: &str) {
        let name = self.catalog.module(id).map(|m| m.name.clone()).unwrap_or_else(|| id.to_string());
        let deps = modules::dependents(self.catalog.manifest.as_ref(), &self.catalog.installed, id);
        if !deps.is_empty() {
            let names: Vec<String> = deps.iter().map(|d| self.catalog.module(d).map(|m| m.name.clone()).unwrap_or_else(|| d.clone())).collect();
            self.toasts.warning(format!("{name} é usado por {}. Remova esses primeiro.", names.join(", ")));
            return;
        }
        match modules::uninstall(id) {
            Ok(()) => self.toasts.success(format!("{name} removido")),
            Err(e) => self.toasts.warning(e),
        }
        self.catalog.reload_installed();
        self.refresh();
        core::start_menu_sync();
    }

    /// Acompanha a verificação e as instalações em segundo plano.
    fn poll_modules(&mut self, ctx: &egui::Context) {
        let auto = self.catalog.auto;
        if self.catalog.poll() {
            if let Some(id) = self.want_install.take() {
                if self.catalog.manifest.is_some() {
                    self.install(ctx, &id);
                } else if let Some(e) = &self.catalog.error {
                    self.toasts.error(e.clone());
                }
            } else if !auto {
                match &self.catalog.error {
                    Some(e) => self.toasts.error(e.clone()),
                    None if self.catalog.updates().is_empty() => self.toasts.success("O FiLume está atualizado."),
                    None => {}
                }
            }
        }
        if let Some(f) = self.installer.poll() {
            match f {
                Finished::Done(o) => {
                    let names: Vec<String> = o.installed.iter().map(|i| self.catalog.module(i).map(|m| m.name.clone()).unwrap_or_else(|| i.clone())).collect();
                    self.toasts.success(format!("Pronto: {}", names.join(", ")));
                    if o.restart {
                        self.restart = true;
                    }
                }
                Finished::Cancelled => self.toasts.info("Instalação cancelada. O que já foi baixado continua de onde parou na próxima vez."),
                Finished::Failed(e) => self.toasts.error(e),
            }
            self.catalog.reload_installed();
            self.refresh();
            // apps recém-instalados entram fixados no menu Iniciar
            core::start_menu_sync();
            // os arquivos aguardando podem ter ganhado um app
            for q in &mut self.pending {
                if q.choice == SYSTEM || q.choice == SKIP {
                    *q = Pending::new(q.info.clone());
                }
            }
        }
    }

    fn restart_now(&mut self, ctx: &egui::Context) {
        match modules::restart_hub() {
            Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(e) => self.toasts.error(e),
        }
    }

    /// Faixa de aviso: reiniciar depois de atualizar, ou atualização disponível.
    fn update_banner(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let ups = self.catalog.updates();
        if !self.restart && ups.is_empty() {
            return;
        }
        let mut act = false;
        egui::Frame::new()
            .fill(theme::mix(p.surface, p.primary_container, 0.55))
            .corner_radius(CornerRadius::same(20))
            .inner_margin(egui::Margin::symmetric(18, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(if self.restart { icons::ARROWS_CLOCKWISE } else { icons::SPARKLE }).font(font(22.0)).color(p.primary));
                    // o texto não pode passar por baixo do botão
                    let text_w = (ui.available_width() - 190.0).max(120.0);
                    ui.vertical(|ui| {
                        ui.set_max_width(text_w);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        if self.restart {
                            ui.label(RichText::new("A central do FiLume foi atualizada").strong());
                            ui.label(widgets::muted(ui, "Reabra para usar a versão nova."));
                        } else {
                            let v = self.catalog.manifest.as_ref().map(|m| m.version.clone()).unwrap_or_default();
                            let size: u64 = ups.iter().map(|m| m.size).sum();
                            ui.label(RichText::new(format!("FiLume {} disponível", modules::version_label(&v))).strong());
                            let names: Vec<&str> = ups.iter().map(|m| m.name.as_str()).collect();
                            ui.add(egui::Label::new(widgets::muted(ui, &format!("{} · {}", names.join(", "), modules::human_size(size)))).truncate());
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = if self.restart { "Reiniciar o FiLume" } else { "Atualizar" };
                        let icon = if self.restart { icons::ARROWS_CLOCKWISE } else { icons::DOWNLOAD_SIMPLE };
                        if widgets::button_enabled(ui, BtnKind::Filled, Some(icon), label, !self.installer.busy()).clicked() {
                            act = true;
                        }
                    });
                });
            });
        ui.add_space(16.0);
        if act {
            if self.restart {
                self.restart_now(ui.ctx());
            } else {
                self.update_all();
            }
        }
    }

    /// Seção "Atualizações e componentes" da página Apps.
    fn modules_section(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(widgets::title("Complementos e componentes", 20.0));
                let status = self.catalog.status_text();
                ui.label(RichText::new(status).size(13.0).color(if self.catalog.error.is_some() { p.warning } else { p.text_muted }));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.check_button(ui);
            });
        });
        ui.add_space(4.0);
        ui.label(RichText::new(
            "Motores usados pelos apps (vídeo, documentos, inteligência artificial…). São baixados do GitHub do FiLume só quando você precisa, e cada arquivo é conferido antes de ser instalado.",
        ).size(13.0).color(p.text_muted));
        ui.add_space(12.0);

        // linhas: tudo o que está publicado; sem lista, o que está instalado
        let mut rows: Vec<(String, String, String, modules::Kind)> = match &self.catalog.manifest {
            Some(m) => m.modules.iter().map(|x| (x.id.clone(), x.name.clone(), x.description.clone(), x.kind.clone())).collect(),
            None => self
                .catalog
                .installed
                .modules
                .keys()
                .map(|k| {
                    let (n, kind) = modules::known(k);
                    (k.clone(), n, String::new(), kind)
                })
                .collect(),
        };
        // os apps se instalam pelos próprios cards
        rows.retain(|r| r.3 != modules::Kind::App);
        rows.sort_by_key(|r| match r.3 {
            modules::Kind::Base => 0,
            modules::Kind::App => 1,
            modules::Kind::Engine => 2,
        });
        let mut action: Option<(bool, String)> = None; // (instalar?, id)
        for (id, name, desc, kind) in rows {
            let inst = self.catalog.installed.get(&id).cloned();
            let publ = self.catalog.module(&id).cloned();
            egui::Frame::new()
                .fill(theme::mix(p.bg, p.surface_high, 0.55))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(egui::Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let icon = match kind {
                            modules::Kind::Base => icons::HOUSE,
                            modules::Kind::App => icons::APP_WINDOW,
                            modules::Kind::Engine => icons::STACK,
                        };
                        ui.label(RichText::new(icon).font(font(20.0)).color(if inst.is_some() { p.primary } else { p.text_muted }));
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&name).strong());
                                let (t, bg, fg) = match (&inst, &publ) {
                                    (Some(i), Some(m)) if m.build > i.build => ("Atualização", theme::mix(p.surface, p.primary, 0.2), p.primary),
                                    (Some(_), _) => ("Instalado", theme::mix(p.surface, p.success, 0.2), p.success),
                                    (None, _) => ("Não instalado", p.surface_high, p.text_muted),
                                };
                                widgets::chip(ui, t, bg, fg);
                            });
                            let mut meta = Vec::new();
                            if let Some(i) = &inst {
                                meta.push(modules::version_label(&i.version));
                            }
                            if let Some(m) = &publ {
                                if inst.as_ref().map_or(true, |i| m.build > i.build) {
                                    meta.push(format!("baixar {}", modules::human_size(m.size)));
                                }
                            }
                            if !desc.is_empty() {
                                meta.insert(0, desc.clone());
                            }
                            ui.add(egui::Label::new(widgets::muted(ui, &meta.join(" · "))).truncate());
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let busy = self.installer.busy();
                            match (&inst, &publ) {
                                (None, Some(_)) => {
                                    if widgets::button_enabled(ui, BtnKind::Tonal, Some(icons::DOWNLOAD_SIMPLE), "Instalar", !busy).clicked() {
                                        action = Some((true, id.clone()));
                                    }
                                }
                                (Some(i), m) => {
                                    if kind != modules::Kind::Base
                                        && widgets::button_enabled(ui, BtnKind::Text, Some(icons::TRASH), "Remover", !busy).clicked()
                                    {
                                        action = Some((false, id.clone()));
                                    }
                                    if m.as_ref().map_or(false, |m| m.build > i.build)
                                        && widgets::button_enabled(ui, BtnKind::Tonal, Some(icons::DOWNLOAD_SIMPLE), "Atualizar", !busy).clicked()
                                    {
                                        action = Some((true, id.clone()));
                                    }
                                }
                                _ => {}
                            }
                        });
                    });
                });
            ui.add_space(6.0);
        }
        match action {
            Some((true, id)) => self.install(ui.ctx(), &id),
            Some((false, id)) => self.uninstall(&id),
            None => {}
        }
    }

    /// Ponto de entrada de todo arquivo importado.
    fn import(&mut self, paths: Vec<PathBuf>) {
        let mut direct: Vec<Pending> = Vec::new();
        for p in paths {
            match core::detect(&p) {
                Ok(info) => {
                    let pend = Pending::new(info);
                    let ask = core::settings::get_bool(&ask_key(pend.info.kind), true);
                    if !ask && pend.choice != SKIP {
                        direct.push(pend);
                    } else if !self.pending.iter().any(|q| q.info.path == pend.info.path) {
                        self.pending.push(pend);
                    }
                }
                Err(e) => self.toasts.error(e),
            }
        }
        if !direct.is_empty() {
            self.open_all(direct);
        }
        self.dont_ask = false;
    }

    fn pick_files(&mut self) {
        if let Some(files) = rfd::FileDialog::new().set_title("Importar arquivos no FiLume").pick_files() {
            self.import(files);
        }
    }

    fn open_all(&mut self, list: Vec<Pending>) {
        use std::collections::BTreeMap;
        let mut by_app: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        for p in &list {
            if p.choice == SKIP {
                continue;
            }
            by_app.entry(p.choice.clone()).or_default().push(p.info.path.clone());
            core::recents::add(&p.info.path, &p.choice, p.info.kind);
        }
        for (app, paths) in by_app {
            if app == SYSTEM {
                for path in &paths {
                    match core::shell::open(path) {
                        Ok(()) => self.toasts.info(format!(
                            "Abrindo {} com o aplicativo padrão do sistema",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        )),
                        Err(e) => self.toasts.error(e),
                    }
                }
                continue;
            }
            let name = core::app(&app).map(|a| a.name).unwrap_or_else(|| app.clone());
            match core::launch_app(&app, &paths) {
                Ok(()) => self.toasts.success(if paths.len() == 1 {
                    format!("Abrindo no {name}")
                } else {
                    format!("{} arquivos enviados ao {name}", paths.len())
                }),
                Err(e) => self.toasts.error(e),
            }
        }
        self.refresh();
    }

    // -------------------------------------------------------------- navegação

    fn rail(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        ui.vertical_centered(|ui| {
            // o logo começa na mesma altura do painel de conteúdo (abaixo da faixa da janela)
            ui.add_space(CAPTION_H);
            let logo = self.tinted_logo(ui.ctx());
            if let Some(tex) = logo {
                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::click());
                widgets::paint_glow(ui.painter(), rect.center() + Vec2::new(-6.0, 9.0), 42.0, p.glow, 0.45);
                ui.painter().image(tex.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                if resp.on_hover_text("FiLume").clicked() {
                    self.page = Page::Home;
                }
            }
            ui.add_space(16.0);
            // FAB (M3): importar
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::click());
            let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.12);
            let press = ui.ctx().animate_bool_with_time(resp.id.with("p"), resp.is_pointer_button_down_on(), 0.1);
            let cr = (16.0 + press * 12.0) as u8;
            ui.painter().rect_filled(rect, CornerRadius::same(cr), theme::mix(p.primary_container, p.primary, hover * 0.25));
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, icons::PLUS, font(24.0), p.on_primary_container);
            if resp.on_hover_text("Importar arquivos").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                self.pick_files();
            }
            ui.add_space(18.0);
            for (pg, icon, label) in [
                (Page::Home, icons::HOUSE, "Início"),
                (Page::Apps, icons::SQUARES_FOUR, "Apps"),
                (Page::Recents, icons::CLOCK_COUNTER_CLOCKWISE, "Recentes"),
            ] {
                let r = widgets::nav_item(ui, icon, label, self.page == pg);
                if pg == Page::Apps && (self.restart || !self.catalog.updates().is_empty()) {
                    // selo de atualização
                    let c = r.rect.center_top() + Vec2::new(14.0, 8.0);
                    ui.painter().circle_filled(c, 5.0, p.danger);
                }
                if r.clicked() {
                    self.go(ui.ctx(), pg);
                }
                ui.add_space(4.0);
            }
            ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                ui.add_space(14.0);
                if widgets::nav_item(ui, icons::GEAR_SIX, "Opções", self.options_open).clicked() {
                    self.options_open = true;
                }
                // divisor discreto acima das opções (nos outros apps, acima de "Abrir o FiLume")
                ui.add_space(8.0);
                let (r, _) = ui.allocate_exact_size(Vec2::new(36.0, 1.0), Sense::hover());
                ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0_f32, p.outline_soft));
                ui.add_space(8.0);
            });
        });
    }

    fn go(&mut self, ctx: &egui::Context, pg: Page) {
        self.page = pg;
        self.refresh();
        if pg == Page::Apps && self.catalog.manifest.is_none() && !self.catalog.checking() {
            self.catalog.check(ctx);
            self.catalog.auto = true; // sem aviso de "atualizado"
        }
    }

    /// Logo do FiLume na cor do tema (o original quando a cor é a do vaga-lume).
    fn tinted_logo(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        let prefs = theme::prefs();
        if prefs.accent == "firefly" {
            return self.logo.clone();
        }
        let p = theme::palette(ctx);
        let key = (prefs.seed(), p.dark);
        if let Some((s, t)) = &self.logo_tinted {
            if *s == key {
                return Some(t.clone());
            }
        }
        let img = core::Image::load_memory(filume_ui::LOGO_THEMED_PNG).ok()?;
        let px = themed_logo(img.pixels(), &p);
        let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &px);
        let tex = ctx.load_texture("logo-tinted", ci, egui::TextureOptions::LINEAR);
        self.logo_tinted = Some((key, tex.clone()));
        Some(tex)
    }

    // ------------------------------------------------------------------ início

    fn home(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        ui.add_space(4.0);
        ui.label(widgets::title(&self.greeting, 26.0));
        ui.add_space(16.0);
        self.update_banner(ui);

        // importar (2/3) + recentes (1/3); em janelas estreitas, um abaixo do outro
        let gap = 16.0;
        let h = 300.0;
        let w = ui.available_width();
        let wide = w >= 760.0;
        let drop_w = if wide { ((w - gap) * 0.64).floor() } else { w };
        let mut clicked = false;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.vertical(|ui| {
                ui.set_width(drop_w);
                let frame = egui::Frame::new()
                    .fill(theme::mix(p.surface_high, p.primary_container, 0.22))
                    .corner_radius(CornerRadius::same(24));
                clicked = frame.show(ui, |ui| widgets::drop_zone(ui, h - 2.0, "Clique ou arraste arquivos aqui.", "").clicked()).inner;
                ui.add_space(8.0);
                ui.label(RichText::new("O FiLume direciona cada arquivo selecionado para o app certo.").size(13.0).color(p.text_muted));
            });
            if wide {
                ui.vertical(|ui| {
                    ui.set_width(w - drop_w - gap);
                    self.recents_card(ui, h);
                });
            }
        });
        if clicked {
            self.pick_files();
        }
        if !wide {
            ui.add_space(16.0);
            // empilhado: só a altura do conteúdo (cabeçalho + até 4 linhas)
            let rows = self.recents.len().clamp(2, 4) as f32;
            self.recents_card(ui, 30.0 + 44.0 + rows * 50.0);
        }

        ui.add_space(28.0);
        self.ecosystem_header(ui, 20.0, None);
        ui.add_space(12.0);
        self.app_cards(ui);
    }

    /// Cartão "Recentes" do início (altura fixa, cabe o que der).
    fn recents_card(&mut self, ui: &mut egui::Ui, h: f32) {
        let p = theme::palette(ui.ctx());
        let mut reopen = None;
        let mut all = false;
        egui::Frame::new()
            .fill(p.surface_high)
            .corner_radius(CornerRadius::same(24))
            .inner_margin(egui::Margin::symmetric(16, 14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_height(h - 30.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Recentes").font(font_semibold(16.0)));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !self.recents.is_empty() && widgets::button_small(ui, BtnKind::Text, None, "Ver todos").clicked() {
                            all = true;
                        }
                    });
                });
                ui.add_space(6.0);
                if self.recents.is_empty() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(icons::CLOCK_COUNTER_CLOCKWISE).font(font(30.0)).color(p.text_muted));
                        ui.add_space(6.0);
                        ui.label(widgets::muted(ui, "Os arquivos que você abrir pelo FiLume aparecem aqui."));
                    });
                    return;
                }
                // só as linhas que cabem: o cartão tem a altura da área de upload
                ui.spacing_mut().item_spacing.y = 0.0;
                let fit = (((ui.available_height() + 4.0) / 50.0).floor() as usize).max(1);
                for r in self.recents.iter().take(fit) {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::click());
                    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(rect, CornerRadius::same(12), theme::state_layer(p.text, hover * 0.08));
                    let exists = r.path.exists();
                    let accent = core::app(&r.app_id).map(|a| theme::rgb(a.accent)).unwrap_or(p.text_muted);
                    let icon_r = egui::Rect::from_center_size(rect.left_center() + Vec2::new(22.0, 0.0), Vec2::splat(32.0));
                    painter.rect_filled(icon_r, CornerRadius::same(10), theme::mix(p.surface, accent, 0.2));
                    painter.text(icon_r.center(), Align2::CENTER_CENTER, kind_icon(r.kind), font(17.0), accent);
                    let name = r.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    let tw = rect.width() - 56.0;
                    let g = painter.layout_no_wrap(name, font_semibold(13.5), if exists { p.text } else { p.text_muted });
                    painter.with_clip_rect(egui::Rect::from_min_size(rect.min + Vec2::new(46.0, 0.0), Vec2::new(tw, rect.height())))
                        .galley(rect.left_center() + Vec2::new(46.0, -9.0 - g.size().y / 2.0), g, p.text);
                    let app_name = if r.app_id == SYSTEM { "App do sistema".to_string() } else { core::app(&r.app_id).map(|a| a.name).unwrap_or_default() };
                    let sub = if exists { app_name } else { "Arquivo não encontrado".into() };
                    painter.text(rect.left_center() + Vec2::new(46.0, 10.0), Align2::LEFT_CENTER, sub, font(12.0), p.text_muted);
                    let resp = resp.on_hover_text(r.path.display().to_string());
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && exists {
                        reopen = Some(r.path.clone());
                    }
                    ui.add_space(4.0);
                }
            });
        if all {
            self.page = Page::Recents;
        }
        if let Some(path) = reopen {
            self.import(vec![path]);
        }
    }

    /// "Seu ecossistema" + atalhos no menu Iniciar + procurar atualizações.
    fn ecosystem_header(&mut self, ui: &mut egui::Ui, size: f32, subtitle: Option<&str>) {
        let p = theme::palette(ui.ctx());
        let mut toggle_menu = false;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(widgets::title("Seu ecossistema", size));
                if let Some(s) = subtitle {
                    ui.label(RichText::new(s).size(14.0).color(p.text_muted));
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                self.check_button(ui);
                let all = self.all_pinned();
                let (icon, tip) = if all {
                    (icons::PINNED_OFF, "Desafixar a central e os apps do menu Iniciar")
                } else {
                    (icons::PINNED, "Fixar a central e os apps instalados no menu Iniciar (pasta FiLume)")
                };
                let r = ui.add_enabled_ui(cfg!(windows), |ui| circle_button(ui, icon, tip)).inner;
                if r.clicked() {
                    toggle_menu = true;
                }
            });
        });
        if toggle_menu {
            let on = !self.all_pinned();
            let ids: Vec<Option<String>> = std::iter::once(None).chain(self.apps.iter().filter(|a| a.available).map(|a| Some(a.id.clone()))).collect();
            let mut err = None;
            for id in &ids {
                if let Err(e) = self.set_pin(id.as_deref(), on) {
                    err = Some(e);
                }
            }
            match err {
                Some(e) => self.toasts.error(e),
                None if on => self.toasts.success("Central e apps fixados na pasta FiLume do menu Iniciar"),
                None => self.toasts.info("Atalhos removidos do menu Iniciar"),
            }
        }
    }

    /// Fixado no menu Iniciar? (preferência; fixado por padrão)
    fn pinned(&mut self, id: Option<&str>) -> bool {
        let key = id.unwrap_or("central").to_string();
        *self.pins.entry(key).or_insert_with(|| core::start_menu_wanted(id))
    }

    fn all_pinned(&mut self) -> bool {
        let ids: Vec<String> = self.apps.iter().filter(|a| a.available).map(|a| a.id.clone()).collect();
        self.pinned(None) && ids.iter().all(|i| self.pinned(Some(i)))
    }

    fn set_pin(&mut self, id: Option<&str>, on: bool) -> core::Result<()> {
        let r = core::start_menu_pin(id, on);
        self.pins.insert(id.unwrap_or("central").to_string(), core::start_menu_wanted(id));
        r
    }

    fn check_button(&mut self, ui: &mut egui::Ui) {
        let busy = self.catalog.checking();
        if widgets::button_enabled(ui, BtnKind::Outlined, Some(icons::ARROWS_CLOCKWISE), if busy { "Verificando…" } else { "Procurar atualizações" }, !busy).clicked() {
            self.catalog.auto = false;
            self.catalog.check(ui.ctx());
        }
    }

    fn app_logo(&self, id: &str) -> Option<&egui::TextureHandle> {
        match id {
            "filume.pdf" => self.logo_pdf.as_ref(),
            "filume.video" => self.logo_video.as_ref(),
            "filume.motion" => self.logo_motion.as_ref(),
            "filume.image" => self.logo_image.as_ref(),
            "filume.convert" => self.logo_convert.as_ref(),
            "filume.text" => self.logo_text.as_ref(),
            _ => None,
        }
    }

    fn app_cards(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        let apps = self.apps.clone();
        let updates: Vec<String> = self.catalog.updates().into_iter().map(|m| m.id).collect();
        let busy = self.installer.busy();
        let mut want: Option<&'static str> = None;
        let mut remove: Option<(String, String)> = None;
        let mut pin: Option<(String, bool)> = None;
        let gap = 16.0;
        let min_w = 272.0;
        let banner_h = 124.0;
        // banner + ícone/nome + duas linhas de descrição + botões, sem sobra embaixo
        let card_h = banner_h + 14.0 + 42.0 + 10.0 + 34.0 + 12.0 + 36.0 + 16.0;
        let cols = ((ui.available_width() + gap) / (min_w + gap)).floor().clamp(1.0, 5.0) as usize;
        let card_w = ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).floor();
        for row in apps.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for app in row {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    // foco pelo cartão todo (os botões de dentro não "apagam" a animação)
                    let over = ui.rect_contains_pointer(rect);
                    let hover = ui.ctx().animate_bool_with_time(resp.id, over, 0.15);
                    let accent = theme::rgb(app.accent);
                    let module = modules::module_for_app(&app.id);
                    let installable = !app.available && module.is_some();
                    let dim = !app.available && !installable;
                    let painter = ui.painter_at(rect);
                    // cartão preenchido do M3: sem contorno, a camada de estado marca o foco
                    painter.rect_filled(rect, CornerRadius::same(20), p.surface_high);
                    painter.rect_filled(rect, CornerRadius::same(20), theme::state_layer(p.text, hover * 0.06));
                    let banner = egui::Rect::from_min_size(rect.min, Vec2::new(rect.width(), banner_h));
                    let anim = banner::Anim::read(ui.ctx(), resp.id, over);
                    banner::paint(&painter, banner, &app.id, app_icon(&app.id), accent, &p, dim, anim);

                    let icon_rect = egui::Rect::from_min_size(egui::pos2(rect.left() + 16.0, rect.top() + banner_h + 14.0), Vec2::splat(42.0));
                    match self.app_logo(&app.id) {
                        Some(t) => {
                            painter.image(
                                t.id(),
                                icon_rect,
                                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                if dim { Color32::from_white_alpha(140) } else { Color32::WHITE },
                            );
                        }
                        None => {
                            let a = if dim { 0.5 } else { 1.0 };
                            painter.rect_filled(icon_rect, CornerRadius::same(13), theme::mix(p.surface_highest, accent, 0.22 * a));
                            painter.text(icon_rect.center(), Align2::CENTER_CENTER, app_icon(&app.id), font(22.0), theme::mix(p.text_muted, accent, a));
                        }
                    }
                    let tx = icon_rect.right() + 12.0;
                    painter.text(egui::pos2(tx, icon_rect.top() + 11.0), Align2::LEFT_CENTER, &app.name, font_semibold(16.0), if dim { p.text_muted } else { p.text });
                    let has_update = app.available && module.is_some_and(|m| updates.iter().any(|u| u == m));
                    let size = module.and_then(|m| self.catalog.module(m)).map(|m| modules::human_size(m.size));
                    let (status, col) = if has_update {
                        ("Atualização disponível".to_string(), p.primary)
                    } else if app.available {
                        ("Instalado".to_string(), p.success)
                    } else if installable {
                        (size.as_ref().map(|s| format!("Disponível · {s}")).unwrap_or_else(|| "Disponível para baixar".into()), p.text_muted)
                    } else {
                        ("Em breve".to_string(), p.text_muted)
                    };
                    painter.text(egui::pos2(tx, icon_rect.top() + 31.0), Align2::LEFT_CENTER, status, font(12.5), col);
                    let desc_rect = egui::Rect::from_min_max(
                        egui::pos2(rect.left() + 16.0, icon_rect.bottom() + 10.0),
                        egui::pos2(rect.right() - 16.0, icon_rect.bottom() + 44.0),
                    );
                    let job = egui::text::LayoutJob {
                        wrap: egui::text::TextWrapping { max_width: desc_rect.width(), max_rows: 2, break_anywhere: false, overflow_character: Some('…') },
                        ..egui::text::LayoutJob::simple(app.tagline.clone(), font(13.0), p.text_muted, desc_rect.width())
                    };
                    painter.galley(desc_rect.min, painter.layout_job(job), p.text_muted);

                    // botões: Instalar / Desinstalar (+ Atualizar) e Fixar no menu Iniciar
                    let row_rect = egui::Rect::from_min_max(egui::pos2(rect.left() + 16.0, rect.bottom() - 16.0 - 36.0), egui::pos2(rect.right() - 16.0, rect.bottom() - 16.0));
                    let mut bar = ui.new_child(egui::UiBuilder::new().max_rect(row_rect).layout(Layout::left_to_right(Align::Center)));
                    bar.spacing_mut().item_spacing.x = 8.0;
                    if app.available {
                        if has_update {
                            if widgets::button_sized(&mut bar, BtnKind::Filled, Some(icons::DOWNLOAD_SIMPLE), "Atualizar", 36.0, !busy).clicked() {
                                want = module;
                            }
                            let r = bar.add_enabled_ui(!busy && module.is_some(), |ui| tonal_icon(ui, icons::TRASH, "Desinstalar", false)).inner;
                            if r.clicked() {
                                remove = module.map(|m| (m.to_string(), app.name.clone()));
                            }
                        } else if widgets::button_sized(&mut bar, BtnKind::Tonal, Some(icons::TRASH), "Desinstalar", 36.0, !busy && module.is_some()).clicked() {
                            remove = module.map(|m| (m.to_string(), app.name.clone()));
                        }
                        bar.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let on = self.pinned(Some(&app.id));
                            let tip = if !cfg!(windows) {
                                "Fixar no menu Iniciar (só no Windows)"
                            } else if on {
                                "Fixado no menu Iniciar — clique para desafixar"
                            } else {
                                "Fixar no menu Iniciar"
                            };
                            let r = ui.add_enabled_ui(cfg!(windows), |ui| tonal_icon(ui, if on { icons::PINNED } else { icons::PINNED_OFF }, tip, on)).inner;
                            if r.clicked() {
                                pin = Some((app.id.clone(), !on));
                            }
                        });
                    } else if installable {
                        let label = if busy { "Aguarde…" } else { "Instalar" };
                        if widgets::button_sized(&mut bar, BtnKind::Filled, Some(icons::DOWNLOAD_SIMPLE), label, 36.0, !busy).clicked() {
                            want = module;
                        }
                    } else {
                        widgets::button_sized(&mut bar, BtnKind::Tonal, Some(icons::CLOCK_COUNTER_CLOCKWISE), "Em breve", 36.0, false);
                    }

                    let resp = if app.available {
                        resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("Abrir o {}", app.name))
                    } else if installable {
                        resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("Baixar e instalar o {}", app.name))
                    } else {
                        resp.on_hover_text("Este app do ecossistema ainda está a caminho")
                    };
                    if resp.clicked() {
                        if app.available {
                            match core::launch_app(&app.id, &[]) {
                                Ok(()) => self.toasts.success(format!("Abrindo o {}", app.name)),
                                Err(e) => self.toasts.error(e),
                            }
                        } else if installable && !busy {
                            want = module;
                        } else if dim {
                            self.toasts.info(format!("{} ainda não foi lançado — em breve no ecossistema FiLume.", app.name));
                        }
                    }
                }
            });
            // mesmo respiro entre linhas e entre colunas
            ui.add_space((gap - ui.spacing().item_spacing.y).max(0.0));
        }
        if let Some(m) = want {
            self.install(&ui.ctx().clone(), m);
        }
        if let Some(r) = remove {
            self.confirm_remove = Some(r);
        }
        if let Some((id, on)) = pin {
            let name = self.apps.iter().find(|a| a.id == id).map(|a| a.name.clone()).unwrap_or_default();
            match self.set_pin(Some(&id), on) {
                Ok(()) if on => self.toasts.success(format!("{name} fixado no menu Iniciar")),
                Ok(()) => self.toasts.info(format!("{name} desafixado do menu Iniciar")),
                Err(e) => self.toasts.error(e),
            }
        }
    }

    /// Confirmação antes de desinstalar um app pelo cartão.
    fn confirm_remove_dialog(&mut self, ctx: &egui::Context) {
        let Some((module, name)) = self.confirm_remove.clone() else { return };
        let p = theme::palette(ctx);
        let mut close = false;
        let mut go = false;
        let modal = egui::Modal::new(egui::Id::new("confirm-remove"))
            .frame(widgets::dialog_frame(&p))
            .backdrop_color(Color32::from_black_alpha(120))
            .show(ctx, |ui| {
                ui.set_width(widgets::modal_width(ctx, 420.0));
                ui.label(RichText::new(icons::TRASH).font(font(26.0)).color(p.primary));
                ui.add_space(8.0);
                ui.label(widgets::title(&format!("Desinstalar o {name}?"), 22.0));
                ui.add_space(6.0);
                ui.label(widgets::muted(ui, "Os seus arquivos não são apagados. O atalho no menu Iniciar sai junto, e você pode instalar de novo quando quiser."));
                widgets::dialog_actions(ui, |ui| {
                    if widgets::button(ui, BtnKind::Filled, None, "Desinstalar").clicked() {
                        go = true;
                    }
                    if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                        close = true;
                    }
                });
            });
        if go {
            self.confirm_remove = None;
            self.uninstall(&module);
        } else if close || modal.should_close() {
            self.confirm_remove = None;
        }
    }

    fn recent_list(&mut self, ui: &mut egui::Ui, limit: usize) {
        let p = theme::palette(ui.ctx());
        if self.recents.is_empty() {
            widgets::tonal_frame(&p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icons::CLOCK_COUNTER_CLOCKWISE).font(font(20.0)).color(p.text_muted));
                    ui.label(widgets::muted(ui, "Nenhum arquivo aberto ainda. Os arquivos que você importar aparecem aqui."));
                });
            });
            return;
        }
        let mut reopen = None;
        for r in self.recents.iter().take(limit) {
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 54.0), Sense::click());
            let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, CornerRadius::same(14), theme::mix(p.bg, p.surface_high, 0.4 + hover * 0.6));
            let exists = r.path.exists();
            let accent = core::app(&r.app_id).map(|a| theme::rgb(a.accent)).unwrap_or(p.text_muted);
            painter.text(rect.left_center() + Vec2::new(26.0, 0.0), Align2::CENTER_CENTER, kind_icon(r.kind), font(22.0), accent);
            let name = r.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            painter.text(
                rect.left_center() + Vec2::new(52.0, -9.0),
                Align2::LEFT_CENTER,
                &name,
                font_semibold(14.0),
                if exists { p.text } else { p.text_muted },
            );
            let dir = r.path.parent().map(|d| d.display().to_string()).unwrap_or_default();
            painter.text(
                rect.left_center() + Vec2::new(52.0, 10.0),
                Align2::LEFT_CENTER,
                if exists { dir } else { "Arquivo não encontrado".into() },
                font(12.0),
                p.text_muted,
            );
            let app_name = if r.app_id == SYSTEM {
                "Sistema".to_string()
            } else {
                core::app(&r.app_id).map(|a| a.name).unwrap_or_default()
            };
            painter.text(rect.right_center() - Vec2::new(16.0, 0.0), Align2::RIGHT_CENTER, app_name, font(12.5), accent);
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && exists {
                reopen = Some(r.path.clone());
            }
            ui.add_space(2.0);
        }
        if let Some(path) = reopen {
            self.import(vec![path]);
        }
    }

    fn apps_page(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        self.ecosystem_header(ui, 26.0, Some("Instale, atualize e gerencie seus apps."));
        ui.add_space(18.0);
        self.update_banner(ui);
        self.app_cards(ui);
        ui.add_space(14.0);
        self.modules_section(ui);
    }

    fn recents_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(widgets::title("Recentes", 26.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.recents.is_empty() && widgets::button_small(ui, BtnKind::Outlined, Some(icons::BROOM), "Limpar lista").clicked() {
                    core::recents::clear();
                    self.refresh();
                }
            });
        });
        ui.add_space(12.0);
        self.recent_list(ui, usize::MAX);
    }

    /// Opções exclusivas da central (a aparência é global e fica no diálogo comum).
    fn options(&mut self, ctx: &egui::Context) {
        let mut open = self.options_open;
        let p = theme::palette(ctx);
        let engines = &self.engines;
        let mut check_now = false;
        let status = self.catalog.status_text();
        let installed_version = self.catalog.installed.get("filume").map(|m| m.version.clone()).unwrap_or_else(modules::app_version);
        filume_ui::options::show(ctx, &mut open, "FiLume (central)", |ui| {
            ui.label(RichText::new("Atualizações").font(font(15.0)));
            ui.label(widgets::muted(ui, &format!("FiLume {}. {status}", modules::version_label(&installed_version))));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let mut auto = modules_ui::auto_enabled();
                if widgets::switch(ui, &mut auto).changed() {
                    modules_ui::set_auto(auto);
                }
                ui.label("Procurar atualizações ao abrir (uma vez por dia)");
            });
            ui.add_space(4.0);
            if widgets::button_small(ui, BtnKind::Tonal, Some(icons::ARROWS_CLOCKWISE), "Procurar agora").clicked() {
                check_now = true;
            }
            ui.add_space(14.0);
            ui.label(RichText::new("Confirmação ao abrir").font(font(15.0)));
            ui.label(widgets::muted(ui, "Mostrar o aviso com o app escolhido antes de abrir cada tipo de arquivo."));
            ui.add_space(8.0);
            // duas colunas que dividem a largura do bloco (a grade alargava a seção)
            ui.columns(2, |cols| {
                for (i, k) in Kind::ALL.iter().enumerate() {
                    let ui = &mut cols[i % 2];
                    ui.horizontal(|ui| {
                        ui.set_min_height(36.0);
                        let mut ask = core::settings::get_bool(&ask_key(*k), true);
                        ui.label(RichText::new(kind_icon(*k)).font(font(18.0)).color(p.primary));
                        ui.add(egui::Label::new(k.name()).truncate());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_space(12.0);
                            if widgets::switch(ui, &mut ask).changed() {
                                let _ = core::settings::set_bool(&ask_key(*k), ask);
                            }
                        });
                    });
                }
            });
            ui.add_space(14.0);
            ui.label(RichText::new("Motores e dados").font(font(15.0)));
            ui.add_space(4.0);
            let ok = |ui: &mut egui::Ui, good: bool, label: &str, detail: String| {
                ui.horizontal(|ui| {
                    let (i, c) = if good { (icons::CHECK_CIRCLE, p.success) } else { (icons::WARNING_CIRCLE, p.warning) };
                    ui.label(RichText::new(i).font(font(18.0)).color(c));
                    ui.label(RichText::new(label).strong());
                    ui.add(egui::Label::new(widgets::muted(ui, &detail)).truncate());
                });
            };
            match &engines.pdfium {
                Ok(path) => ok(ui, true, "PDFium", path.display().to_string()),
                Err(e) => ok(ui, false, "PDFium", e.clone()),
            }
            match &engines.naps2 {
                Some(path) => ok(ui, true, "NAPS2", path.display().to_string()),
                None => ok(ui, false, "NAPS2", "não encontrado — digitalização USB e OCR indisponíveis".into()),
            }
            ok(ui, true, "Núcleo C++", modules::version_label(&core::version()));
            ui.add_space(6.0);
            // botão primeiro (da direita para a esquerda): o caminho é cortado antes
            // dele e não alarga o bloco além da seção de Aparência
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let data = core::data_dir();
                if widgets::button_small(ui, BtnKind::Text, Some(icons::FOLDER_OPEN), "Abrir pasta").clicked() {
                    let _ = core::shell::open(&data);
                }
                ui.add(egui::Label::new(widgets::muted(ui, &format!("Dados: {}", data.display()))).truncate());
            });
        });
        self.options_open = open;
        if check_now {
            self.catalog.check(ctx);
        }
    }

    // ------------------------------------------------------- aviso de abertura

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        if self.pending.is_empty() {
            return;
        }
        let p = theme::palette(ctx);
        let mut action: Option<bool> = None;
        let modal = egui::Modal::new(egui::Id::new("route-confirm"))
            .frame(widgets::dialog_frame(&p))
            .backdrop_color(Color32::from_black_alpha(150))
            .show(ctx, |ui| {
                ui.set_width(widgets::modal_width(ctx, 560.0));
                let n = self.pending.len();
                ui.horizontal(|ui| {
                    if let Some(t) = &self.logo {
                        ui.add(egui::Image::new((t.id(), Vec2::splat(40.0))));
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(widgets::title(if n == 1 { "Abrir arquivo" } else { "Abrir arquivos" }, 22.0));
                        ui.label(widgets::muted(
                            ui,
                            &if n == 1 {
                                "Confira qual aplicativo do ecossistema vai abrir este arquivo.".to_string()
                            } else {
                                format!("{n} arquivos importados. Confira qual app vai abrir cada um.")
                            },
                        ));
                    });
                });
                ui.add_space(14.0);
                let mut want = None;
                widgets::dialog_body(ui, 230.0, |ui| {
                    for (i, pend) in self.pending.iter_mut().enumerate() {
                        if let Some(m) = pending_row(ui, i, pend) {
                            want = Some(m);
                        }
                        ui.add_space(8.0);
                    }
                });
                if let Some(m) = want {
                    self.install(ctx, m);
                }
                ui.add_space(6.0);
                let kinds: std::collections::BTreeSet<&'static str> =
                    self.pending.iter().filter(|q| !q.info.is_dir).map(|q| q.info.kind.key()).collect();
                if !kinds.is_empty() {
                    ui.horizontal(|ui| {
                        widgets::switch(ui, &mut self.dont_ask);
                        let label = if self.pending.len() == 1 || kinds.len() == 1 {
                            {
                                let n = self.pending[0].info.kind.name();
                                let n = if n.chars().all(|c| c.is_uppercase()) { n } else { n.to_lowercase() };
                                format!("Não perguntar de novo para {n}")
                            }
                        } else {
                            "Não perguntar de novo para estes tipos".into()
                        };
                        if ui.add(egui::Label::new(label).sense(Sense::click())).clicked() {
                            self.dont_ask = !self.dont_ask;
                        }
                    });
                }
                widgets::dialog_actions(ui, |ui| {
                    let any = self.pending.iter().any(|q| q.choice != SKIP);
                    if widgets::button_enabled(ui, BtnKind::Filled, Some(icons::ARROW_SQUARE_OUT), "Abrir", any).clicked()
                        || (any && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        action = Some(true);
                    }
                    if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                        action = Some(false);
                    }
                });
            });
        if modal.should_close() && action.is_none() {
            action = Some(false);
        }
        match action {
            Some(true) => {
                let list = std::mem::take(&mut self.pending);
                if self.dont_ask {
                    for q in &list {
                        let _ = core::settings::set_bool(&ask_key(q.info.kind), false);
                    }
                    self.toasts.info("Preferência salva. Você pode reativar o aviso em Opções.");
                }
                self.open_all(list);
            }
            Some(false) => self.pending.clear(),
            None => {}
        }
    }
}

/// Devolve o módulo a instalar, se o usuário pediu.
fn pending_row(ui: &mut egui::Ui, i: usize, pend: &mut Pending) -> Option<&'static str> {
    let mut want = None;
    let p = theme::palette(ui.ctx());
    let info = &pend.info;
    let target = core::app(&pend.choice);
    let accent = target.as_ref().map(|a| theme::rgb(a.accent)).unwrap_or(p.secondary);
    widgets::tonal_frame(&p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(14), theme::mix(p.surface, accent, 0.25));
            ui.painter().text(
                r.center(),
                Align2::CENTER_CENTER,
                if info.is_dir { icons::FOLDER_OPEN } else { kind_icon(info.kind) },
                font(24.0),
                accent,
            );
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.add(egui::Label::new(RichText::new(info.file_name()).font(font_semibold(15.0))).truncate());
                let how = match info.detect {
                    Detect::Content => "reconhecido pelo conteúdo",
                    Detect::Extension => "reconhecido pela extensão",
                    Detect::Mismatch => "conteúdo diferente da extensão",
                    Detect::None => "tipo não reconhecido",
                };
                let meta = if info.is_dir {
                    "Pasta".to_string()
                } else {
                    format!("{} · {} · {}", info.label, core::human_size(info.size), how)
                };
                ui.label(RichText::new(meta).size(12.5).color(if info.detect == Detect::Mismatch { p.warning } else { p.text_muted }));
            });
        });
        ui.add_space(8.0);
        // Para onde vai
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::ARROW_RIGHT).color(p.text_muted));
            ui.label(widgets::muted(ui, "Abrir com"));
            let mut options: Vec<(String, String)> = core::apps()
                .into_iter()
                .filter(|a| a.available && a.handles(info.kind))
                .map(|a| (a.id.clone(), a.name.clone()))
                .collect();
            if !info.is_dir {
                options.push((SYSTEM.into(), "Aplicativo padrão do sistema".into()));
            }
            options.push((SKIP.into(), "Não abrir".into()));
            let current = options.iter().find(|o| o.0 == pend.choice).map(|o| o.1.clone()).unwrap_or_default();
            egui::ComboBox::from_id_salt(("route-choice", i))
                .selected_text(RichText::new(current).strong().color(if pend.choice == SKIP { p.text_muted } else { accent }))
                .width(250.0)
                .show_ui(ui, |ui| {
                    for (id, name) in &options {
                        ui.selectable_value(&mut pend.choice, id.clone(), name);
                    }
                });
        });
        // Notas
        if let Some(primary) = &pend.route.primary {
            if !primary.available && !info.is_dir && modules::module_for_app(&primary.id).is_some() {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{}  O {} não está instalado.", icons::INFO, primary.name)).size(12.5).color(p.text_muted));
                    if widgets::button_small(ui, BtnKind::Tonal, Some(icons::DOWNLOAD_SIMPLE), &format!("Instalar o {}", primary.name)).clicked() {
                        want = modules::module_for_app(&primary.id);
                    }
                });
            } else if !primary.available && !info.is_dir {
                ui.add_space(4.0);
                let fallback = pend.route.fallback.as_ref().map(|f| f.name.clone());
                let msg = match fallback {
                    Some(f) => format!(
                        "O app dedicado ({}) ainda está a caminho. Por enquanto, o {f} pode abrir este arquivo.",
                        primary.name
                    ),
                    None => format!(
                        "O app dedicado ({}) ainda está a caminho. Por enquanto, use o aplicativo padrão do sistema.",
                        primary.name
                    ),
                };
                ui.label(RichText::new(format!("{}  {msg}", icons::INFO)).size(12.5).color(p.text_muted));
            }
        } else if info.kind == Kind::Unknown && !info.is_dir {
            ui.label(
                RichText::new(format!("{}  Nenhum app FiLume abre este tipo de arquivo.", icons::INFO))
                    .size(12.5)
                    .color(p.text_muted),
            );
        }
    });
    want
}

impl eframe::App for Hub {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        chrome::clear_color()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        chrome::frame(ctx);
        chrome::paint_background(ctx);
        let p = theme::palette(ctx);
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            self.import(dropped);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O)) {
            self.pick_files();
        }
        self.poll_modules(ctx);

        let clear = egui::Frame::new().fill(Color32::TRANSPARENT);
        egui::SidePanel::left("rail")
            .exact_width(96.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(clear)
            .show(ctx, |ui| {
                let r = ui.max_rect();
                chrome::drag_region(ui, r, "rail");
                self.rail(ui)
            });

        egui::TopBottomPanel::top("caption")
            .exact_height(CAPTION_H)
            .show_separator_line(false)
            .frame(clear)
            .show(ctx, |ui| {
                let r = ui.max_rect();
                chrome::drag_region(ui, r, "caption");
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    ui.add_space(4.0);
                    chrome::caption_buttons(ui);
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 12 }))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.layer)
                    .corner_radius(CornerRadius::same(28))
                    .inner_margin(egui::Margin::symmetric(32, 22))
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        egui::ScrollArea::vertical().id_salt(("page", self.page as u8)).auto_shrink([false, false]).show(ui, |ui| {
                            // ocupa toda a largura (sem sobra à direita em tela cheia)
                            ui.set_max_width(ui.available_width() - 14.0);
                            match self.page {
                                Page::Home => self.home(ui),
                                Page::Apps => self.apps_page(ui),
                                Page::Recents => self.recents_page(ui),
                            }
                            ui.add_space(24.0);
                        });
                    });
            });

        self.confirm_dialog(ctx);
        self.options(ctx);
        self.installer.show(ctx);
        self.confirm_remove_dialog(ctx);
        filume_ui::drop_overlay(ctx, "Solte para importar no FiLume");
        self.toasts.show(ctx);
    }
}

fn main() -> eframe::Result<()> {
    filume_ui::install_crash_handler("FiLume");
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    filume_ui::run(
        filume_ui::WindowSpec {
            app_id: "filume",
            title: "FiLume",
            icon_png: filume_ui::LOGO_PNG,
            size: [1180.0, 780.0],
            min_size: [760.0, 520.0],
        },
        move |cc| Hub::new(cc, args),
    )
}
