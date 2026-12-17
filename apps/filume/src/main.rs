//! FiLume — central do ecossistema. Importa arquivos, detecta o tipo pelo núcleo C++
//! e confirma com o usuário qual app do ecossistema vai abri-los.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use egui::{Align, Align2, Color32, CornerRadius, Layout, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::{self as core, modules, AppInfo, Detect, FileInfo, Kind, Route};
use filume_ui::modules_ui::{self, Catalog, Finished, Installer};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{chrome, icons, theme, theme::font, theme::font_semibold, Toasts};
use std::path::PathBuf;

const SYSTEM: &str = "__system__";
const SKIP: &str = "__skip__";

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
        };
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
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        if self.restart {
                            ui.label(RichText::new("A central do FiLume foi atualizada").strong());
                            ui.label(widgets::muted(ui, "Reabra para usar a versão nova."));
                        } else {
                            let v = self.catalog.manifest.as_ref().map(|m| m.version.clone()).unwrap_or_default();
                            let size: u64 = ups.iter().map(|m| m.size).sum();
                            ui.label(RichText::new(format!("FiLume {} disponível", modules::version_label(&v))).strong());
                            let names: Vec<&str> = ups.iter().map(|m| m.name.as_str()).collect();
                            ui.label(widgets::muted(ui, &format!("{} · {}", names.join(", "), modules::human_size(size))));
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
            ui.label(widgets::title("Componentes", 19.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let busy = self.catalog.checking();
                if widgets::button_enabled(ui, BtnKind::Outlined, Some(icons::ARROWS_CLOCKWISE), if busy { "Verificando…" } else { "Procurar atualizações" }, !busy).clicked() {
                    self.catalog.check(ui.ctx());
                }
            });
        });
        ui.label(widgets::muted(
            ui,
            "Apps e motores são baixados do GitHub do FiLume só quando você precisa — o pacote fica leve. Cada arquivo é conferido antes de ser instalado.",
        ));
        ui.add_space(2.0);
        let status = self.catalog.status_text();
        ui.label(RichText::new(status).size(12.5).color(if self.catalog.error.is_some() { p.warning } else { p.text_muted }));
        ui.add_space(10.0);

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
                .fill(theme::mix(p.bg, p.surface_high, 0.5))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(egui::Margin::symmetric(16, 10))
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
            ui.add_space(16.0);
            if let Some(tex) = &self.logo {
                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(46.0), Sense::click());
                widgets::paint_glow(ui.painter(), rect.center() + Vec2::new(-6.0, 9.0), 42.0, p.glow, 0.45);
                ui.painter().image(
                    tex.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                if resp.on_hover_text("FiLume").clicked() {
                    self.page = Page::Home;
                }
            }
            ui.add_space(14.0);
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
                    self.page = pg;
                    self.refresh();
                    if pg == Page::Apps && self.catalog.manifest.is_none() && !self.catalog.checking() {
                        self.catalog.check(ui.ctx());
                        self.catalog.auto = true; // sem aviso de "atualizado"
                    }
                }
                ui.add_space(4.0);
            }
            ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                ui.add_space(14.0);
                if widgets::nav_item(ui, icons::GEAR_SIX, "Opções", self.options_open).clicked() {
                    self.options_open = true;
                }
            });
        });
    }

    // ------------------------------------------------------------------ início

    fn home(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.ctx());
        ui.add_space(8.0);
        self.update_banner(ui);
        ui.label(widgets::title("Olá! O que vamos abrir hoje?", 30.0));
        ui.label(
            RichText::new("Importe qualquer arquivo — o FiLume reconhece o tipo e indica o app certo do ecossistema.")
                .color(p.text_muted)
                .size(15.0),
        );
        ui.add_space(18.0);

        // Zona de importação (anéis + forma orgânica, estilo M3 Expressive)
        let p2 = p.clone();
        let frame = egui::Frame::new()
            .fill(theme::mix(p2.surface, p2.primary_container, 0.08))
            .stroke(Stroke::new(1.0_f32, p2.outline_soft))
            .corner_radius(CornerRadius::same(28));
        let clicked = frame
            .show(ui, |ui| {
                widgets::drop_zone(
                    ui,
                    380.0,
                    "Solte arquivos aqui",
                    "É aqui que a mágica acontece: o FiLume seleciona a ferramenta certa com base no arquivo escolhido.",
                )
                .clicked()
            })
            .inner;
        if clicked {
            self.pick_files();
        }

        ui.add_space(26.0);
        ui.label(widgets::title("Seu ecossistema", 19.0));
        ui.add_space(6.0);
        self.app_cards(ui, false);

        ui.add_space(22.0);
        ui.horizontal(|ui| {
            ui.label(widgets::title("Recentes", 19.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.recents.is_empty() && widgets::button_small(ui, BtnKind::Text, None, "Ver todos").clicked() {
                    self.page = Page::Recents;
                }
            });
        });
        ui.add_space(4.0);
        self.recent_list(ui, 5);
    }

    fn app_cards(&mut self, ui: &mut egui::Ui, detailed: bool) {
        let p = theme::palette(ui.ctx());
        let apps = self.apps.clone();
        let updates: Vec<String> = self.catalog.updates().into_iter().map(|m| m.id).collect();
        let mut want: Option<&'static str> = None;
        let card_w = if detailed { 300.0 } else { 236.0 };
        let card_h = if detailed { 170.0 } else { 128.0 };
        let cols = ((ui.available_width() + 14.0) / (card_w + 14.0)).floor().max(1.0) as usize;
        let card_w = (ui.available_width() - 14.0 * (cols as f32 - 1.0)) / cols as f32;
        for row in apps.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                for app in row {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());
                    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered() && app.available, 0.15);
                    let accent = theme::rgb(app.accent);
                    let painter = ui.painter_at(rect.expand(2.0));
                    painter.rect(
                        rect,
                        CornerRadius::same(20),
                        if app.available { theme::mix(p.surface, accent, 0.06 + hover * 0.06) } else { p.surface_low },
                        Stroke::new(1.0_f32, if app.available { theme::mix(p.outline_soft, accent, 0.3 + hover * 0.4) } else { p.outline_soft }),
                        StrokeKind::Inside,
                    );
                    let icon_rect = egui::Rect::from_min_size(rect.min + Vec2::new(16.0, 16.0), Vec2::splat(44.0));
                    let logo = match app.id.as_str() {
                        "filume.pdf" => self.logo_pdf.as_ref(),
                        "filume.video" => self.logo_video.as_ref(),
                        "filume.motion" => self.logo_motion.as_ref(),
                        "filume.image" => self.logo_image.as_ref(),
                        "filume.convert" => self.logo_convert.as_ref(),
                        _ => None,
                    };
                    if logo.is_some() {
                        if let Some(t) = logo {
                            painter.image(t.id(), icon_rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                        }
                    } else {
                        let a = if app.available { 1.0 } else { 0.55 };
                        painter.rect_filled(icon_rect, CornerRadius::same(14), theme::mix(p.surface_high, accent, 0.22 * a));
                        painter.text(icon_rect.center(), Align2::CENTER_CENTER, app_icon(&app.id), font(24.0), theme::mix(p.text_muted, accent, a));
                    }
                    painter.text(
                        egui::pos2(icon_rect.right() + 12.0, icon_rect.top() + 12.0),
                        Align2::LEFT_CENTER,
                        &app.name,
                        font_semibold(15.5),
                        if app.available { p.text } else { p.text_muted },
                    );
                    let module = modules::module_for_app(&app.id);
                    let installable = !app.available && module.is_some();
                    let (chip_txt, chip_bg, chip_fg) = if app.available && module.map_or(false, |m| updates.iter().any(|u| u == m)) {
                        ("Atualização", theme::mix(p.surface, p.primary, 0.2), p.primary)
                    } else if app.available {
                        ("Disponível", theme::mix(p.surface, p.success, 0.2), p.success)
                    } else if installable {
                        ("Baixar", theme::mix(p.surface, accent, 0.22), theme::mix(p.text, accent, 0.7))
                    } else {
                        ("Em breve", p.surface_high, p.text_muted)
                    };
                    let g = painter.layout_no_wrap(chip_txt.into(), font_semibold(11.0), chip_fg);
                    let chip = egui::Rect::from_min_size(
                        egui::pos2(icon_rect.right() + 12.0, icon_rect.top() + 26.0),
                        g.size() + Vec2::new(14.0, 4.0),
                    );
                    painter.rect_filled(chip, CornerRadius::same(10), chip_bg);
                    painter.galley(chip.min + Vec2::new(7.0, 2.0), g, chip_fg);
                    let text_rect = egui::Rect::from_min_max(
                        egui::pos2(rect.left() + 16.0, icon_rect.bottom() + 10.0),
                        egui::pos2(rect.right() - 16.0, rect.bottom() - 10.0),
                    );
                    let tag = painter.layout(app.tagline.clone(), font(12.5), p.text_muted, text_rect.width());
                    painter.galley(text_rect.min, tag, p.text_muted);
                    if detailed {
                        let kinds: Vec<String> = app.kinds_list().iter().map(|k| k.name()).collect();
                        let opens = if kinds.is_empty() { "Abre: projetos do próprio app".to_string() } else { format!("Abre: {}", kinds.join(", ")) };
                        painter.text(
                            egui::pos2(text_rect.left(), rect.bottom() - 22.0),
                            Align2::LEFT_CENTER,
                            opens,
                            font(12.0),
                            theme::mix(p.text_muted, accent, 0.4),
                        );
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
                        } else if installable {
                            want = module;
                        } else {
                            self.toasts.info(format!("{} ainda não foi lançado — em breve no ecossistema FiLume.", app.name));
                        }
                    }
                }
            });
            ui.add_space(14.0);
        }
        if let Some(m) = want {
            self.install(&ui.ctx().clone(), m);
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
        ui.label(widgets::title("Aplicativos do ecossistema", 26.0));
        ui.label(widgets::muted(
            ui,
            "Cada tipo de arquivo tem seu app dedicado. Os nomes dos próximos apps ainda são provisórios.",
        ));
        ui.add_space(16.0);
        self.update_banner(ui);
        self.app_cards(ui, true);
        ui.add_space(12.0);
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
            egui::Grid::new("ask-grid").num_columns(4).spacing([14.0, 10.0]).show(ui, |ui| {
                for (i, k) in Kind::ALL.iter().enumerate() {
                    let mut ask = core::settings::get_bool(&ask_key(*k), true);
                    ui.label(RichText::new(kind_icon(*k)).font(font(18.0)).color(p.primary));
                    ui.label(k.name());
                    if widgets::switch(ui, &mut ask).changed() {
                        let _ = core::settings::set_bool(&ask_key(*k), ask);
                    }
                    ui.label("");
                    if i % 2 == 1 {
                        ui.end_row();
                    }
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
            ui.horizontal(|ui| {
                let data = core::data_dir();
                ui.add(egui::Label::new(widgets::muted(ui, &format!("Dados: {}", data.display()))).truncate());
                if widgets::button_small(ui, BtnKind::Text, Some(icons::FOLDER_OPEN), "Abrir pasta").clicked() {
                    let _ = core::shell::open(&data);
                }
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
            .exact_height(44.0)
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
                    .stroke(Stroke::new(1.0_f32, p.outline_soft))
                    .corner_radius(CornerRadius::same(28))
                    .inner_margin(egui::Margin::symmetric(32, 22))
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                            ui.set_max_width((ui.available_width() - 14.0).min(1100.0));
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
