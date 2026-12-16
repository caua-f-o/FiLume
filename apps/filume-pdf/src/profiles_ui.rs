//! Telas de perfis: lista de perfis, configurações do perfil de digitalização
//! e escolha do dispositivo (WIA, TWAIN ou eSCL). A estrutura segue a dos
//! perfis do NAPS2; o visual é o do FiPDF (Material 3 Expressive).

use crate::jobs::{self, Output};
use crate::profiles::{driver_name, ScanProfile};
use crate::{Dialog, PdfApp};
use egui::{Align, Color32, CornerRadius, Key, Layout, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::{self as core, naps2::ScanOptions};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileKind {
    Scan,
    Print,
}

/// Configurações de um perfil de digitalização em edição.
pub struct ScanEdit {
    pub p: ScanProfile,
    pub is_new: bool,
    /// Voltar à lista de perfis ao fechar.
    pub back: bool,
    pub more: bool,
}

/// Janela "Escolher dispositivo" (sobreposta às configurações do perfil).
pub struct Picker {
    pub driver: String,
    pub device: String,
    pub ip: String,
    pub error: Option<String>,
    pub net: Option<core::escl::Device>,
}

/// Exclusão pendente de confirmação.
pub struct ConfirmDelete {
    pub id: String,
    pub name: String,
}

fn driver_options() -> Vec<(String, Option<&'static str>, &'static str, &'static str)> {
    vec![
        ("wia".into(), Some(icons::USB), "WIA", "Padrão do Windows para scanners USB"),
        ("twain".into(), Some(icons::PLUG), "TWAIN", "Driver do fabricante do scanner"),
        ("escl".into(), Some(icons::WIFI), "eSCL", "Scanners de rede (AirScan / Mopria)"),
    ]
}

impl PdfApp {
    // ------------------------------------------------------- digitalizar

    /// Digitaliza com um perfil (o padrão, se nenhum for indicado).
    pub(crate) fn scan_with(&mut self, ctx: &egui::Context, p: Option<ScanProfile>) {
        let Some(p) = p.or_else(|| self.profiles.default_scan().cloned()) else {
            self.new_scan_profile(false);
            return;
        };
        if !p.has_device() {
            self.toasts.info("Escolha o scanner deste perfil.");
            self.dialog = Dialog::ScanProfile(Box::new(ScanEdit { p, is_new: false, back: false, more: false }));
            return;
        }
        let by_ip = p.driver == "escl" && !p.host.trim().is_empty() && p.device.trim().is_empty();
        if !by_ip && self.naps2.is_none() && !core::scan::supported(&p.driver) {
            self.toasts.error("Motor de digitalização (NAPS2) não encontrado. Mantenha a pasta engines\\naps2 ao lado do FiPDF.");
            return;
        }
        let source = if p.duplex && p.source != "glass" { "duplex".to_string() } else { p.source.clone() };
        let title = format!("Digitalizando com \"{}\"…", p.name);
        if by_ip && !core::scan::supported("escl") {
            let (host, color, dpi, size, deskew) = (p.host.trim().to_string(), p.bitdepth.clone(), p.dpi, p.pagesize.clone(), p.deskew);
            self.start(ctx, &title, move || jobs::scan_network(host, source, color, dpi, size, deskew));
            return;
        }
        // pelo IP: motor direto (páginas chegam uma a uma, como no WIA); um
        // scanner eSCL escolhido na lista do NAPS2 continua pelo NAPS2
        let native = if by_ip { true } else { p.driver != "escl" && core::scan::supported(&p.driver) };
        let opts = ScanOptions {
            driver: p.driver.clone(),
            device: if by_ip { p.host.trim().to_string() } else { p.device.clone() },
            source,
            bitdepth: p.bitdepth.clone(),
            pagesize: p.pagesize.clone(),
            dpi: p.dpi,
            count: 1,
            deskew: p.deskew,
        };
        if native {
            let live = crate::ScanLive::default();
            let (pages, cancel, received) = (live.pages.clone(), live.cancel.clone(), live.received.clone());
            let has_naps2 = self.naps2.is_some();
            let req = core::scan::Request {
                driver: opts.driver.clone(),
                device: opts.device.clone(),
                source: opts.source.clone(),
                bitdepth: opts.bitdepth.clone(),
                pagesize: opts.pagesize.clone(),
                dpi: opts.dpi,
                deskew: opts.deskew,
                jpeg_quality: 0,
                out_dir: core::temp_dir().join(format!("scan-{}-{}", std::process::id(), crate::doc::next_id())),
            };
            let repaint = ctx.clone();
            self.scan_live = Some(live);
            self.start(ctx, &title, move || {
                let r = core::scan::run(&req, &cancel, |e| {
                    if let core::scan::Event::Page(sp) = e {
                        match core::PdfDoc::open(&sp.pdf, None) {
                            Ok(doc) => {
                                let n = received.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                                let page = crate::doc::Page::new(
                                    crate::doc::Source::Pdf { doc: std::sync::Arc::new(doc), index: 0 },
                                    format!("Digitalização · pág. {n}"),
                                );
                                if let Ok(mut v) = pages.lock() {
                                    v.push(page);
                                }
                                repaint.request_repaint();
                            }
                            Err(e) => eprintln!("página digitalizada ilegível: {}", e.message),
                        }
                    }
                });
                let got = received.load(std::sync::atomic::Ordering::SeqCst);
                match r {
                    Ok(_) => Ok(Output::Scanned { pages: Vec::new() }),
                    Err(e) if got > 0 => Err(format!("{} ({} página(s) mantida(s))", e.message, got)),
                    Err(e) if e.should_fallback() && has_naps2 && !by_ip => {
                        eprintln!("digitalização direta indisponível ({}); usando o NAPS2", e.message);
                        naps2_scan(&opts)
                    }
                    Err(e) => Err(e.message),
                }
            });
            return;
        }
        self.start(ctx, &title, move || naps2_scan(&opts));
    }
}

/// Digitalização pelo NAPS2.Console (caminho antigo e reserva).
fn naps2_scan(opts: &ScanOptions) -> Result<Output, String> {
    let tmp = jobs::temp_pdf("scan");
    core::naps2::scan(opts, &tmp)?;
    match jobs::import(vec![tmp], None)? {
        Output::Imported { pages, errors, .. } => {
            if pages.is_empty() {
                Err(errors.join("\n"))
            } else {
                Ok(Output::Scanned { pages })
            }
        }
        _ => Err("Resultado inesperado".into()),
    }
}

impl PdfApp {
    pub(crate) fn new_scan_profile(&mut self, back: bool) {
        let name = self.profiles.unique_name(if self.profiles.scan.is_empty() { "Meu scanner" } else { "Scanner" }, true);
        let p = ScanProfile { name, ..Default::default() };
        self.dialog = Dialog::ScanProfile(Box::new(ScanEdit { p, is_new: true, back, more: false }));
    }

    pub(crate) fn save_profiles(&mut self) {
        if let Err(e) = self.profiles.save() {
            self.toasts.error(e);
        }
    }

    /// Itens do menu do botão Digitalizar.
    pub(crate) fn scan_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = theme::palette(ui.ctx());
        if self.profiles.scan.is_empty() {
            if widgets::menu_item(ui, icons::SCAN, "Configurar scanner…").clicked() {
                self.new_scan_profile(false);
            }
        } else {
            ui.label(RichText::new("Digitalizar com").font(font_semibold(12.0)).color(p.text_muted));
            let def = self.profiles.default_scan().map(|x| x.id.clone()).unwrap_or_default();
            for prof in self.profiles.scan.clone() {
                let icon = if prof.id == def { icons::STAR_FILLED } else { icons::SCAN };
                let label = if prof.id == def { format!("{}  (padrão)", prof.name) } else { prof.name.clone() };
                if widgets::menu_item(ui, icon, &label).on_hover_text(prof.summary()).clicked() {
                    self.scan_with(ctx, Some(prof));
                }
            }
        }
        ui.separator();
        if widgets::menu_item(ui, icons::PLUS, "Novo perfil…").clicked() {
            self.new_scan_profile(false);
        }
        if widgets::menu_item(ui, icons::ID_BADGE, "Perfis…").clicked() {
            self.open_profiles(ProfileKind::Scan);
        }
    }

    pub(crate) fn open_profiles(&mut self, kind: ProfileKind) {
        let selected = match kind {
            ProfileKind::Scan => self.profiles.default_scan().map(|p| p.id.clone()),
            ProfileKind::Print => self.profiles.default_print().map(|p| p.id.clone()),
        };
        self.dialog = Dialog::Profiles { kind, selected };
    }

    // ------------------------------------------------------- lista de perfis

    pub(crate) fn profiles_dialog(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, kind: &mut ProfileKind, selected: &mut Option<String>, keep: &mut bool) {
        let p = theme::palette(ctx);
        ui.set_width(widgets::modal_width(ctx, 720.0));
        widgets::dialog_title(ui, "Perfis", Some("Guarde scanners, impressoras e ajustes para usar com um clique."));
        ui.add_space(14.0);
        let mut k = *kind;
        if widgets::segmented_ex(
            ui,
            &mut k,
            vec![(ProfileKind::Scan, Some(icons::SCAN), "Digitalização", ""), (ProfileKind::Print, Some(icons::PRINTER), "Impressão", "")],
            40.0,
            true,
        ) {
            *kind = k;
            *selected = match k {
                ProfileKind::Scan => self.profiles.default_scan().map(|p| p.id.clone()),
                ProfileKind::Print => self.profiles.default_print().map(|p| p.id.clone()),
            };
        }
        ui.add_space(12.0);
        // (id, nome, resumo, padrão)
        let rows: Vec<(String, String, String, bool)> = match kind {
            ProfileKind::Scan => {
                let def = self.profiles.default_scan().map(|x| x.id.clone()).unwrap_or_default();
                self.profiles.scan.iter().map(|x| (x.id.clone(), x.name.clone(), x.summary(), x.id == def)).collect()
            }
            ProfileKind::Print => {
                let def = self.profiles.default_print().map(|x| x.id.clone()).unwrap_or_default();
                self.profiles.print.iter().map(|x| (x.id.clone(), x.name.clone(), x.summary(), x.id == def)).collect()
            }
        };
        if selected.as_ref().is_none_or(|s| !rows.iter().any(|r| &r.0 == s)) {
            *selected = rows.first().map(|r| r.0.clone());
        }
        let has = selected.is_some();
        let run_label = if *kind == ProfileKind::Scan { "Digitalizar" } else { "Imprimir" };
        let run_icon = if *kind == ProfileKind::Scan { icons::SCAN } else { icons::PRINTER };
        let mut run: Option<String> = None;
        let mut edit: Option<String> = None;
        let mut add = false;
        let mut dup = false;
        let mut del = false;
        let mut make_default = false;
        ui.horizontal_top(|ui| {
            let list_w = (ui.available_width() - 200.0).max(260.0);
            ui.allocate_ui_with_layout(Vec2::new(list_w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(list_w);
                let h = widgets::modal_body_height(ctx, 260.0).min(420.0);
                egui::ScrollArea::vertical().max_height(h).min_scrolled_height(h.min(160.0)).auto_shrink([false, true]).show(ui, |ui| {
                    if rows.is_empty() {
                        widgets::tonal_frame(&p).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.vertical_centered(|ui| {
                                ui.add_space(10.0);
                                ui.label(RichText::new(icons::ID_BADGE).font(font(32.0)).color(p.primary));
                                ui.add_space(4.0);
                                ui.label(RichText::new("Nenhum perfil ainda").font(font_semibold(15.0)));
                                ui.label(widgets::muted(ui, "Clique em \"Adicionar\" para criar o primeiro."));
                                ui.add_space(10.0);
                            });
                        });
                    }
                    for (id, name, summary, is_def) in &rows {
                        let sel = selected.as_deref() == Some(id.as_str());
                        let r = profile_row(ui, if *kind == ProfileKind::Scan { icons::SCAN } else { icons::PRINTER }, name, summary, *is_def, sel);
                        if r.clicked() {
                            *selected = Some(id.clone());
                        }
                        if r.double_clicked() {
                            run = Some(id.clone());
                        }
                        ui.add_space(6.0);
                    }
                });
            });
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                let w = 180.0;
                let b = |ui: &mut egui::Ui, kind: BtnKind, icon: &str, label: &str, en: bool| {
                    ui.add_enabled_ui(en, |ui| {
                        ui.allocate_ui_with_layout(Vec2::new(w, 40.0), Layout::left_to_right(Align::Center), |ui| widgets::button_sized(ui, kind, Some(icon), label, 40.0, en))
                            .inner
                    })
                    .inner
                    .clicked()
                };
                if b(ui, BtnKind::Filled, run_icon, run_label, has && !self.busy()) {
                    run = selected.clone();
                }
                if b(ui, BtnKind::Tonal, icons::PLUS, "Adicionar", true) {
                    add = true;
                }
                if b(ui, BtnKind::Outlined, icons::PENCIL, "Editar", has) {
                    edit = selected.clone();
                }
                if b(ui, BtnKind::Outlined, icons::COPY_PLUS, "Duplicar", has) {
                    dup = true;
                }
                if b(ui, BtnKind::Outlined, icons::STAR, "Tornar padrão", has) {
                    make_default = true;
                }
                if b(ui, BtnKind::Outlined, icons::TRASH, "Excluir", has) {
                    del = true;
                }
            });
        });
        // teclado: Enter usa, Del exclui
        if has && self.confirm_delete.is_none() && !ctx.wants_keyboard_input() {
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                run = selected.clone();
            }
            if ui.input(|i| i.key_pressed(Key::Delete)) {
                del = true;
            }
        }
        widgets::dialog_actions(ui, |ui| {
            if widgets::button(ui, BtnKind::Text, None, "Fechar").clicked() {
                *keep = false;
            }
        });

        let sel = selected.clone().unwrap_or_default();
        if make_default {
            match kind {
                ProfileKind::Scan => self.profiles.default_scan = sel.clone(),
                ProfileKind::Print => self.profiles.default_print = sel.clone(),
            }
            self.save_profiles();
        }
        if del {
            if let Some(r) = rows.iter().find(|r| r.0 == sel) {
                self.confirm_delete = Some(ConfirmDelete { id: r.0.clone(), name: r.1.clone() });
            }
        }
        if dup {
            match kind {
                ProfileKind::Scan => {
                    if let Some(src) = self.profiles.scan.iter().find(|x| x.id == sel).cloned() {
                        let name = self.profiles.unique_name(&format!("{} (cópia)", src.name), true);
                        let copy = ScanProfile { id: crate::profiles::new_id(), name, ..src };
                        *selected = Some(copy.id.clone());
                        self.profiles.upsert_scan(copy);
                    }
                }
                ProfileKind::Print => {
                    if let Some(src) = self.profiles.print.iter().find(|x| x.id == sel).cloned() {
                        let name = self.profiles.unique_name(&format!("{} (cópia)", src.name), false);
                        let copy = crate::profiles::PrintProfile { id: crate::profiles::new_id(), name, ..src };
                        *selected = Some(copy.id.clone());
                        self.profiles.upsert_print(copy);
                    }
                }
            }
            self.save_profiles();
        }
        if add {
            *keep = false;
            match kind {
                ProfileKind::Scan => self.new_scan_profile(true),
                ProfileKind::Print => self.edit_print_profile(None, true),
            }
        } else if let Some(id) = edit {
            *keep = false;
            match kind {
                ProfileKind::Scan => {
                    if let Some(p) = self.profiles.scan.iter().find(|x| x.id == id).cloned() {
                        self.dialog = Dialog::ScanProfile(Box::new(ScanEdit { p, is_new: false, back: true, more: false }));
                    }
                }
                ProfileKind::Print => self.edit_print_profile(Some(id), true),
            }
        } else if let Some(id) = run {
            *keep = false;
            match kind {
                ProfileKind::Scan => {
                    let p = self.profiles.scan.iter().find(|x| x.id == id).cloned();
                    self.scan_with(ctx, p);
                }
                ProfileKind::Print => self.open_print(ctx, Some(id)),
            }
        }
    }

    /// Confirmação de exclusão (sobreposta à lista).
    pub(crate) fn confirm_delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.confirm_delete else { return };
        let p = theme::palette(ctx);
        let (id, name) = (c.id.clone(), c.name.clone());
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("confirm-delete-profile")).frame(widgets::dialog_frame(&p)).backdrop_color(Color32::from_black_alpha(90)).show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, 400.0));
            widgets::dialog_hero(ui, icons::TRASH, p.danger, "Excluir perfil?", &format!("O perfil \"{name}\" será removido. Os documentos não são afetados."));
            widgets::dialog_actions(ui, |ui| {
                if widgets::button(ui, BtnKind::Danger, Some(icons::TRASH), "Excluir").clicked() {
                    self.profiles.remove(&id);
                    self.save_profiles();
                    close = true;
                }
                if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                    close = true;
                }
            });
        });
        if close || modal.should_close() {
            self.confirm_delete = None;
        }
    }

    // ------------------------------------------------ configurações do perfil

    pub(crate) fn scan_profile_dialog(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, e: &mut ScanEdit, keep: &mut bool) {
        let p = theme::palette(ctx);
        ui.set_width(widgets::modal_width(ctx, 600.0));
        widgets::dialog_title(ui, if e.is_new { "Novo perfil de digitalização" } else { "Perfil de digitalização" }, None);
        ui.add_space(14.0);
        let needs_naps2 = !(e.p.driver == "escl" && !e.p.host.trim().is_empty() && e.p.device.trim().is_empty());
        if self.naps2.is_none() && needs_naps2 {
            widgets::tonal_frame(&p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(format!("{}  Motor de digitalização (NAPS2) não encontrado: WIA e TWAIN precisam da pasta engines\\naps2. Scanners eSCL pelo IP funcionam sem ele.", icons::WARNING))
                        .color(p.warning),
                );
            });
            ui.add_space(10.0);
        }
        let mut open_picker = false;
        widgets::dialog_body(ui, 150.0, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            widgets::section_label(ui, "Nome do perfil");
            widgets::text_field(ui, &mut e.p.name, "Ex.: Scanner do escritório", ui.available_width().min(420.0));
            ui.add_space(10.0);

            widgets::section_label(ui, "Driver");
            let mut drv = e.p.driver.clone();
            if widgets::segmented_ex(ui, &mut drv, driver_options(), 40.0, true) {
                e.p.driver = drv;
                e.p.device.clear();
                e.p.host.clear();
            }
            ui.label(widgets::muted(ui, driver_options().into_iter().find(|o| o.0 == e.p.driver).map(|o| o.3).unwrap_or("")));
            ui.add_space(10.0);

            widgets::section_label(ui, "Dispositivo");
            device_card(ui, &e.p, &mut open_picker);
            ui.add_space(10.0);

            widgets::section_label(ui, "Origem do papel");
            let mut src = e.p.source.clone();
            if widgets::segmented(ui, &mut src, &[("auto".to_string(), "Automático"), ("glass".to_string(), "Vidro"), ("feeder".to_string(), "Alimentador")]) {
                e.p.source = src;
            }
            ui.add_enabled_ui(e.p.source != "glass", |ui| {
                widgets::checkbox(ui, &mut e.p.duplex, "Frente e verso", Some("Pelo alimentador; cada lado da folha vira uma página."));
            });
            if e.p.source == "glass" {
                e.p.duplex = false;
            }
            ui.add_space(8.0);

            widgets::section_label(ui, "Resolução");
            let mut dpi = e.p.dpi;
            if widgets::segmented(ui, &mut dpi, &[(150, "150 dpi"), (200, "200 dpi"), (300, "300 dpi"), (600, "600 dpi")]) {
                e.p.dpi = dpi;
            }
            ui.add_space(10.0);

            widgets::section_label(ui, "Cores");
            let mut bd = e.p.bitdepth.clone();
            if widgets::segmented(ui, &mut bd, &[("color".to_string(), "Colorido"), ("gray".to_string(), "Tons de cinza"), ("bw".to_string(), "Preto e branco")]) {
                e.p.bitdepth = bd;
            }
            ui.add_space(10.0);

            widgets::section_label(ui, "Tamanho do papel");
            let mut ps = e.p.pagesize.clone();
            if widgets::segmented(ui, &mut ps, &[("a4".to_string(), "A4"), ("letter".to_string(), "Carta"), ("legal".to_string(), "Ofício")]) {
                e.p.pagesize = ps;
            }
            ui.add_space(8.0);

            let (caret, label) = if e.more { (icons::CARET_UP, "Ocultar avançado") } else { (icons::CARET_DOWN, "Avançado") };
            if widgets::button_small(ui, BtnKind::Text, Some(caret), label).clicked() {
                e.more = !e.more;
            }
            if e.more {
                widgets::checkbox(ui, &mut e.p.deskew, "Endireitar páginas automaticamente", Some("Corrige folhas que entraram tortas no scanner."));
            }
        });
        if open_picker {
            self.open_picker(ctx, &e.p);
        }

        let name_ok = !e.p.name.trim().is_empty();
        let mut save = false;
        let mut save_scan = false;
        widgets::dialog_actions(ui, |ui| {
            if widgets::button_enabled(ui, BtnKind::Filled, Some(icons::SCAN), "Salvar e digitalizar", name_ok && e.p.has_device() && !self.busy()).clicked() {
                save_scan = true;
            }
            if widgets::button_enabled(ui, BtnKind::Tonal, Some(icons::CHECK), "Salvar", name_ok).clicked() {
                save = true;
            }
            if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                *keep = false;
                if e.back {
                    self.after_close = Some(Dialog::Profiles { kind: ProfileKind::Scan, selected: Some(e.p.id.clone()) });
                }
            }
        });
        if save || save_scan {
            e.p.name = e.p.name.trim().to_string();
            self.profiles.upsert_scan(e.p.clone());
            self.save_profiles();
            *keep = false;
            if save_scan {
                self.scan_with(ctx, Some(e.p.clone()));
            } else {
                self.toasts.success(format!("Perfil \"{}\" salvo", e.p.name));
                if e.back {
                    self.after_close = Some(Dialog::Profiles { kind: ProfileKind::Scan, selected: Some(e.p.id.clone()) });
                }
            }
        }
    }

    // ------------------------------------------------ escolher dispositivo

    fn open_picker(&mut self, ctx: &egui::Context, prof: &ScanProfile) {
        self.picker = Some(Picker { driver: prof.driver.clone(), device: prof.device.clone(), ip: prof.host.clone(), error: None, net: None });
        if !self.scan.searched.contains(&prof.driver) {
            self.search_devices(ctx, prof.driver.clone());
        }
    }

    pub(crate) fn search_devices(&mut self, ctx: &egui::Context, driver: String) {
        if self.naps2.is_none() {
            self.scan.searched.insert(driver);
            return;
        }
        self.start_search(ctx, "Procurando dispositivos…", move || {
            let devices = core::naps2::list_devices(&driver)?;
            Ok(Output::Devices { driver, devices })
        });
    }

    pub(crate) fn picker_dialog(&mut self, ctx: &egui::Context) {
        let Some(pk) = &mut self.picker else { return };
        let p = theme::palette(ctx);
        let searching = self.search.is_some();
        let devices = self.scan.devices.get(&pk.driver).cloned().unwrap_or_default();
        let searched = self.scan.searched.contains(&pk.driver);
        let mut search_now = false;
        let mut connect: Option<String> = None;
        let mut done: Option<bool> = None;
        let naps2 = self.naps2.is_some();
        let modal = egui::Modal::new(egui::Id::new("device-picker")).frame(widgets::dialog_frame(&p)).backdrop_color(Color32::from_black_alpha(90)).show(ctx, |ui| {
            ui.set_width(widgets::modal_width(ctx, 520.0));
            widgets::dialog_title(ui, "Escolher dispositivo", Some(&format!("Driver {}", driver_name(&pk.driver))));
            ui.add_space(12.0);
            widgets::dialog_body(ui, 160.0, |ui| {
                ui.horizontal(|ui| {
                    widgets::section_label(ui, if pk.driver == "escl" { "Encontrados na rede" } else { "Encontrados neste computador" });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled_ui(!searching && naps2, |ui| {
                            if widgets::icon_button_sized(ui, icons::ARROW_CLOCKWISE, "Procurar de novo", 36.0, Some(p.text)).clicked() {
                                search_now = true;
                            }
                        });
                    });
                });
                ui.add_space(4.0);
                if searching {
                    ui.horizontal(|ui| {
                        widgets::loading_indicator(ui, 34.0);
                        ui.label(widgets::muted(ui, "Procurando…"));
                    });
                } else if !naps2 {
                    ui.label(widgets::muted(ui, "A busca automática precisa do NAPS2 (engines\\naps2)."));
                } else if devices.is_empty() && searched {
                    ui.label(RichText::new(if pk.driver == "escl" {
                        "Nenhum scanner apareceu na rede. Digite o IP abaixo."
                    } else {
                        "Nenhum scanner encontrado. Verifique o cabo USB, se ele está ligado e o driver instalado."
                    })
                    .color(p.danger));
                }
                for d in &devices {
                    let sel = pk.device == *d && pk.ip.trim().is_empty();
                    let r = profile_row(ui, if pk.driver == "escl" { icons::WIFI } else { icons::SCAN }, d, "", false, sel);
                    if r.clicked() {
                        pk.device = d.clone();
                        pk.ip.clear();
                        pk.net = None;
                    }
                    if r.double_clicked() {
                        done = Some(true);
                    }
                    ui.add_space(4.0);
                }
                if pk.driver == "escl" {
                    ui.add_space(10.0);
                    widgets::section_label(ui, "Ou pelo endereço IP");
                    ui.horizontal(|ui| {
                        let r = widgets::text_field(ui, &mut pk.ip, "Ex.: 192.168.0.20", 260.0);
                        if r.changed() {
                            pk.net = None;
                            pk.error = None;
                            if !pk.ip.trim().is_empty() {
                                pk.device.clear();
                            }
                        }
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        if widgets::button_enabled(ui, BtnKind::Tonal, None, "Conectar", !searching && !pk.ip.trim().is_empty()).clicked() || enter {
                            connect = Some(pk.ip.trim().to_string());
                        }
                    });
                    ui.label(widgets::muted(ui, "Funciona com a maioria das multifuncionais Wi-Fi (eSCL / AirScan / Mopria)."));
                    if let Some(dev) = &pk.net {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(icons::CHECK_CIRCLE).color(p.success).font(font(18.0)));
                            ui.label(RichText::new(&dev.model).strong());
                            ui.label(widgets::muted(ui, &dev.address));
                        });
                    }
                    if let Some(e) = &pk.error {
                        ui.label(RichText::new(e).color(p.danger));
                    }
                }
            });
            let chosen = !pk.device.trim().is_empty() || (pk.driver == "escl" && !pk.ip.trim().is_empty());
            widgets::dialog_actions(ui, |ui| {
                if widgets::button_enabled(ui, BtnKind::Filled, Some(icons::CHECK), "Usar este", chosen).clicked() {
                    done = Some(true);
                }
                if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                    done = Some(false);
                }
            });
        });
        let driver = pk.driver.clone();
        if modal.should_close() && done.is_none() {
            done = Some(false);
        }
        if search_now {
            self.scan.searched.remove(&driver);
            self.search_devices(ctx, driver);
        }
        if let Some(host) = connect {
            if let Some(pk) = &mut self.picker {
                pk.error = None;
            }
            self.start_search(ctx, "Conectando…", move || Ok(Output::NetScanner(core::escl::probe(&host)?)));
        }
        if let Some(ok) = done {
            let pk = self.picker.take().unwrap();
            if ok {
                if let Dialog::ScanProfile(e) = &mut self.dialog {
                    if pk.ip.trim().is_empty() {
                        e.p.device = pk.device;
                        e.p.host.clear();
                    } else {
                        e.p.device.clear();
                        e.p.host = pk.net.map(|d| d.address).unwrap_or_else(|| pk.ip.trim().to_string());
                    }
                }
            }
        }
    }
}

/// Linha de lista (perfil ou dispositivo) no estilo de item de lista M3.
pub fn profile_row(ui: &mut egui::Ui, icon: &str, title: &str, sub: &str, star: bool, selected: bool) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let h = if sub.is_empty() { 48.0 } else { 62.0 };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::click());
    let hover = resp.hovered();
    let bg = if selected { p.secondary_container } else if hover { theme::state_layer(p.text, 0.06) } else { p.surface_low };
    ui.painter().rect_filled(rect, CornerRadius::same(16), bg);
    if selected {
        ui.painter().rect_stroke(rect, CornerRadius::same(16), Stroke::new(1.0_f32, p.outline_soft), StrokeKind::Inside);
    }
    let fg = if selected { p.on_secondary_container } else { p.text };
    let c = egui::pos2(rect.left() + 28.0, rect.center().y);
    ui.painter().circle_filled(c, 18.0, if selected { p.surface } else { p.primary_container });
    ui.painter().text(c, egui::Align2::CENTER_CENTER, icon, font(18.0), if selected { p.primary } else { p.on_primary_container });
    let x = rect.left() + 56.0;
    let max_w = rect.right() - x - if star { 40.0 } else { 12.0 };
    let t = ui.painter().layout(title.to_string(), font_semibold(14.5), fg, max_w);
    let ty = if sub.is_empty() { rect.center().y - t.size().y / 2.0 } else { rect.top() + 11.0 };
    ui.painter().galley(egui::pos2(x, ty), t, fg);
    if !sub.is_empty() {
        let mut job = egui::text::LayoutJob::simple_singleline(sub.to_string(), font(12.5), p.text_muted);
        job.wrap = egui::text::TextWrapping::truncate_at_width(max_w);
        let g = ui.painter().layout_job(job);
        ui.painter().galley(egui::pos2(x, rect.top() + 33.0), g, p.text_muted);
    }
    if star {
        ui.painter().text(egui::pos2(rect.right() - 22.0, rect.center().y), egui::Align2::CENTER_CENTER, icons::STAR_FILLED, font(18.0), p.warning);
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if star {
        resp.on_hover_text("Perfil padrão")
    } else {
        resp
    }
}

fn device_card(ui: &mut egui::Ui, prof: &ScanProfile, open: &mut bool) {
    let p = theme::palette(ui.ctx());
    widgets::tonal_frame(&p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let icon = if prof.driver == "escl" { icons::WIFI } else { icons::SCAN };
            ui.label(RichText::new(icon).font(font(22.0)).color(p.primary));
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let has = prof.has_device();
                ui.label(RichText::new(prof.device_label()).font(font_semibold(14.5)).color(if has { p.text } else { p.text_muted }));
                ui.label(widgets::muted(ui, if has { driver_name(&prof.driver) } else { "Clique em Escolher para selecionar o scanner" }));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::button(ui, BtnKind::Tonal, Some(icons::DEVICES), "Escolher…").clicked() {
                    *open = true;
                }
            });
        });
    });
}
