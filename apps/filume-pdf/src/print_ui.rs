//! Diálogo de impressão do FiPDF: prévia das folhas à esquerda e todas as
//! opções à direita. O mesmo painel edita perfis de impressão.

use crate::jobs::Output;
use crate::printing::{self, Fit, Margins, Orientation, PrintOptions, PER_SHEET};
use crate::profiles::PrintProfile;
use crate::profiles_ui::ProfileKind;
use crate::{doc, Dialog, PdfApp, SaveView, ViewMode};
use egui::{Align, Color32, CornerRadius, Key, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::{self as core, print as pr};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageSet {
    All,
    Selected,
    Current,
    Custom,
}

/// Estado do diálogo de impressão (ou do editor de perfil de impressão).
pub struct PrintUi {
    pub opts: PrintOptions,
    /// Perfil carregado (para mostrar no seletor).
    pub profile: Option<String>,
    pub pages: PageSet,
    pub custom: String,
    pub sheet: usize,
    pub more: bool,
    /// Editando um perfil: (id, nome, novo?) — sem imprimir.
    pub edit: Option<(String, String, bool)>,
    pub back: bool,
    /// "Salvar como perfil": nome em digitação.
    pub save_as: Option<String>,
}

/// Dados de impressoras (compartilhados entre aberturas do diálogo).
#[derive(Default)]
pub struct PrinterInfo {
    pub printers: Vec<pr::Printer>,
    pub listed: bool,
    pub caps: Option<(String, pr::Caps)>,
    pub caps_for: String,
    pub net: Option<pr::NetPrinter>,
    pub net_error: Option<String>,
    /// Miniaturas em tons de cinza para a prévia (conteúdo, rotação).
    pub gray: std::collections::HashMap<(u64, u8), egui::TextureHandle>,
    /// Consulta antecipada (ao abrir o FiPDF): lista e recursos da última impressora.
    pub prefetch: Option<std::sync::mpsc::Receiver<Prefetch>>,
}

pub enum Prefetch {
    List(Vec<pr::Printer>),
    Caps(String, pr::Caps),
}

impl PdfApp {
    fn last_print_options() -> PrintOptions {
        let mut o = PrintOptions::default();
        if let Some(d) = core::settings::get("print.driver") {
            if d == "windows" || d == "ipp" {
                o.driver = d;
            }
        }
        o.printer = core::settings::get("print.printer").unwrap_or_default();
        o.host = core::settings::get("print.host").unwrap_or_default();
        o
    }

    fn ensure_printers(&mut self) {
        if self.printing.listed {
            return;
        }
        // a consulta antecipada ainda está em andamento: espera por ela (a lista
        // sai primeiro, em milissegundos) em vez de repetir o trabalho
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !self.printing.listed && self.printing.prefetch.is_some() {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            match self.printing.prefetch.as_ref().map(|rx| rx.recv_timeout(left)) {
                Some(Ok(msg)) => self.apply_prefetch(msg),
                Some(Err(std::sync::mpsc::RecvTimeoutError::Timeout)) => break,
                _ => self.printing.prefetch = None,
            }
        }
        if !self.printing.listed {
            self.printing.printers = core::perf::timed("listar impressoras", pr::printers);
            self.printing.listed = true;
        }
    }

    /// Ao abrir o FiPDF, consulta em segundo plano as impressoras do Windows e
    /// os recursos (cor, frente e verso…) da última impressora usada. Drivers de
    /// impressoras de rede podem levar segundos para responder; assim o diálogo
    /// Imprimir já abre pronto.
    pub(crate) fn prefetch_printers(&mut self) {
        if !cfg!(windows) {
            return;
        }
        let last = self.profiles.default_print().map(|p| p.opts.clone()).unwrap_or_else(Self::last_print_options);
        if last.driver != "windows" {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.egui_ctx.clone();
        let spawned = std::thread::Builder::new().name("printers-prefetch".into()).spawn(move || {
            let list = core::perf::timed("listar impressoras (antecipado)", pr::printers);
            let name = if last.printer.is_empty() { list.iter().find(|p| p.is_default).map(|p| p.name.clone()) } else { Some(last.printer.clone()) };
            if tx.send(Prefetch::List(list)).is_err() {
                return;
            }
            ctx.request_repaint();
            if let Some(name) = name.filter(|n| !n.is_empty()) {
                if let Ok(caps) = core::perf::timed("recursos da impressora (antecipado)", || pr::caps(&name)) {
                    let _ = tx.send(Prefetch::Caps(name, caps));
                    ctx.request_repaint();
                }
            }
        });
        if spawned.is_ok() {
            self.printing.prefetch = Some(rx);
        }
    }

    fn apply_prefetch(&mut self, msg: Prefetch) {
        match msg {
            Prefetch::List(list) => {
                if !self.printing.listed {
                    self.printing.printers = list;
                    self.printing.listed = true;
                }
            }
            Prefetch::Caps(name, caps) => {
                // não sobrescreve uma consulta feita depois para outra impressora
                if self.printing.caps.is_none() && (self.printing.caps_for.is_empty() || self.printing.caps_for == name) {
                    self.printing.caps_for = name.clone();
                    self.printing.caps = Some((name, caps));
                }
            }
        }
    }

    /// Recebe o que a consulta antecipada já tiver (chamado a cada quadro).
    pub(crate) fn poll_printer_prefetch(&mut self) {
        while let Some(rx) = &self.printing.prefetch {
            match rx.try_recv() {
                Ok(msg) => self.apply_prefetch(msg),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.printing.prefetch = None,
            }
        }
    }

    /// Abre o diálogo de impressão (com um perfil, se indicado).
    pub(crate) fn open_print(&mut self, _ctx: &egui::Context, profile: Option<String>) {
        if self.ws.is_empty() {
            self.toasts.info("Não há páginas para imprimir.");
            return;
        }
        self.ensure_printers();
        let prof = profile.as_ref().and_then(|id| self.profiles.print.iter().find(|p| &p.id == id).cloned());
        let opts = prof.as_ref().map(|p| p.opts.clone()).unwrap_or_else(Self::last_print_options);
        let pages = if self.ws.selected.len() > 1 { PageSet::Selected } else { PageSet::All };
        self.dialog = Dialog::Print(Box::new(PrintUi {
            opts,
            profile: prof.map(|p| p.id),
            pages,
            custom: String::new(),
            sheet: 0,
            more: false,
            edit: None,
            back: false,
            save_as: None,
        }));
    }

    pub(crate) fn edit_print_profile(&mut self, id: Option<String>, back: bool) {
        self.ensure_printers();
        let (pid, name, opts, is_new) = match id.and_then(|id| self.profiles.print.iter().find(|p| p.id == id).cloned()) {
            Some(p) => (p.id, p.name, p.opts, false),
            None => (
                crate::profiles::new_id(),
                self.profiles.unique_name(if self.profiles.print.is_empty() { "Minha impressora" } else { "Impressão" }, false),
                Self::last_print_options(),
                true,
            ),
        };
        self.dialog = Dialog::Print(Box::new(PrintUi {
            opts,
            profile: None,
            pages: PageSet::All,
            custom: String::new(),
            sheet: 0,
            more: true,
            edit: Some((pid, name, is_new)),
            back,
            save_as: None,
        }));
    }

    /// Imprime direto com um perfil (menu do botão Imprimir).
    fn print_with_profile(&mut self, ctx: &egui::Context, id: &str) {
        let Some(prof) = self.profiles.print.iter().find(|p| p.id == id).cloned() else { return };
        let pages: Vec<doc::Page> = self.ws.pages.clone();
        self.start_print(ctx, pages, prof.opts);
    }

    fn start_print(&mut self, ctx: &egui::Context, pages: Vec<doc::Page>, opts: PrintOptions) {
        if pages.is_empty() {
            self.toasts.info("Não há páginas para imprimir.");
            return;
        }
        let name = self.doc_name.clone().unwrap_or_else(|| "Documento".into());
        self.start_save(ctx, "Imprimindo", move |prog| printing::run(pages, opts, name, prog));
        if let Some(v) = &mut self.save_view {
            v.icon = icons::PRINTER;
            v.fail = "Não foi possível imprimir";
        }
    }

    /// Itens do menu do botão Imprimir.
    pub(crate) fn print_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = theme::palette(ui.ctx());
        let has = !self.ws.is_empty();
        if widgets::menu_item_enabled(ui, icons::PRINTER, "Imprimir… (Ctrl+P)", has).clicked() {
            self.open_print(ctx, self.profiles.default_print().map(|x| x.id.clone()));
        }
        if !self.profiles.print.is_empty() {
            ui.separator();
            ui.label(RichText::new("Imprimir direto com").font(font_semibold(12.0)).color(p.text_muted));
            let def = self.profiles.default_print().map(|x| x.id.clone()).unwrap_or_default();
            for prof in self.profiles.print.clone() {
                let icon = if prof.id == def { icons::STAR_FILLED } else { icons::SEND };
                let label = if prof.id == def { format!("{}  (padrão)", prof.name) } else { prof.name.clone() };
                if widgets::menu_item_enabled(ui, icon, &label, has && !self.busy()).on_hover_text(prof.summary()).clicked() {
                    self.print_with_profile(ctx, &prof.id);
                }
            }
        }
        ui.separator();
        if widgets::menu_item(ui, icons::PLUS, "Novo perfil…").clicked() {
            self.edit_print_profile(None, false);
        }
        if widgets::menu_item(ui, icons::ID_BADGE, "Perfis…").clicked() {
            self.open_profiles(ProfileKind::Print);
        }
    }

    /// Páginas escolhidas (índices) ou erro do intervalo personalizado.
    fn print_indices(&self, u: &PrintUi) -> Result<Vec<usize>, String> {
        let n = self.ws.len();
        match u.pages {
            PageSet::All => Ok((0..n).collect()),
            PageSet::Selected => {
                let s = self.ws.selected_indices();
                Ok(if s.is_empty() { (0..n).collect() } else { s })
            }
            PageSet::Current => {
                let i = if self.view == ViewMode::Reader { self.reader_current } else { self.ws.selected_indices().last().copied().unwrap_or(0) };
                Ok(if n == 0 { vec![] } else { vec![i.min(n - 1)] })
            }
            PageSet::Custom => printing::parse_range(&u.custom, n),
        }
    }

    pub(crate) fn print_dialog(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, u: &mut PrintUi, keep: &mut bool) {
        let p = theme::palette(ctx);
        let editing = u.edit.is_some();
        ui.set_width(widgets::modal_width(ctx, 1000.0));
        let title = match &u.edit {
            Some((_, _, true)) => "Novo perfil de impressão",
            Some(_) => "Perfil de impressão",
            None => "Imprimir",
        };
        widgets::dialog_title(ui, title, None);
        ui.add_space(12.0);

        // caps da impressora do Windows (em segundo plano)
        if u.opts.driver == "windows" && cfg!(windows) {
            let name = if u.opts.printer.is_empty() {
                self.printing.printers.iter().find(|x| x.is_default).map(|x| x.name.clone()).unwrap_or_default()
            } else {
                u.opts.printer.clone()
            };
            if !name.is_empty() && self.printing.caps_for != name && self.search.is_none() {
                self.printing.caps_for = name.clone();
                self.start_search(ctx, "Consultando impressora…", move || Ok(Output::PrinterCaps { caps: pr::caps(&name)?, name }));
            }
        }

        let indices = self.print_indices(u);
        let body_h = widgets::modal_body_height(ctx, 150.0).min(620.0);
        let total_w = ui.available_width();
        let narrow = total_w < 760.0;
        let preview_w = if narrow { total_w } else { (total_w * 0.44).min(440.0) };
        let mut do_print = false;
        let mut save_profile = false;
        let mut probe: Option<String> = None;
        let mut props = false;
        let mut refresh = false;
        let mut load_profile: Option<Option<String>> = None;

        let draw_preview = |this: &mut PdfApp, ui: &mut egui::Ui, u: &mut PrintUi, h: f32| {
            ui.allocate_ui_with_layout(Vec2::new(preview_w, h), Layout::top_down(Align::Center), |ui| {
                ui.set_min_size(Vec2::new(preview_w, h));
                this.print_preview(ui, u, indices.as_ref().ok(), h - 48.0);
            });
        };
        let mut settings = |this: &mut PdfApp, ui: &mut egui::Ui, u: &mut PrintUi| {
            ui.spacing_mut().item_spacing.y = 6.0;
            // perfil
            if let Some((_, name, _)) = &mut u.edit {
                widgets::section_label(ui, "Nome do perfil");
                widgets::text_field(ui, name, "Ex.: Impressora da sala", ui.available_width().min(380.0));
                ui.add_space(10.0);
            } else {
                widgets::section_label(ui, "Perfil");
                ui.horizontal(|ui| {
                    let cur = u.profile.as_ref().and_then(|id| this.profiles.print.iter().find(|p| &p.id == id)).map(|p| p.name.clone());
                    egui::ComboBox::from_id_salt("print-profile").width(250.0).selected_text(cur.unwrap_or_else(|| "Ajustes atuais".into())).show_ui(ui, |ui| {
                        if ui.selectable_label(u.profile.is_none(), "Ajustes atuais").clicked() {
                            load_profile = Some(None);
                        }
                        for pp in &this.profiles.print {
                            if ui.selectable_label(u.profile.as_ref() == Some(&pp.id), &pp.name).clicked() {
                                load_profile = Some(Some(pp.id.clone()));
                            }
                        }
                    });
                    if u.save_as.is_none() && widgets::button_small(ui, BtnKind::Text, Some(icons::FLOPPY_DISK), "Salvar como perfil").clicked() {
                        u.save_as = Some(this.profiles.unique_name("Impressão", false));
                    }
                });
                if u.save_as.is_some() {
                    let mut cancel = false;
                    ui.horizontal(|ui| {
                        let name = u.save_as.as_mut().unwrap();
                        let r = widgets::text_field(ui, name, "Nome do perfil", 230.0);
                        let ok = !name.trim().is_empty();
                        if widgets::button_enabled(ui, BtnKind::Tonal, Some(icons::CHECK), "Salvar", ok).clicked()
                            || (ok && r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
                        {
                            save_profile = true;
                        }
                        if widgets::icon_button_sized(ui, icons::X, "Cancelar", 36.0, None).clicked() {
                            cancel = true;
                        }
                    });
                    if cancel {
                        u.save_as = None;
                    }
                }
                ui.add_space(10.0);
            }

            // impressora
            widgets::section_label(ui, "Impressora");
            let mut drv = u.opts.driver.clone();
            if widgets::segmented_ex(
                ui,
                &mut drv,
                vec![
                    ("windows".to_string(), Some(icons::PRINTER), "Instaladas", "Impressoras instaladas no Windows (USB, rede, compartilhadas)"),
                    ("ipp".to_string(), Some(icons::NETWORK), "Na rede (IP)", "Direto pelo IP, sem driver (IPP / AirPrint / Mopria)"),
                ],
                40.0,
                true,
            ) {
                u.opts.driver = drv;
            }
            ui.add_space(4.0);
            if u.opts.driver == "windows" {
                if !cfg!(windows) {
                    ui.label(widgets::muted(ui, "Impressoras instaladas: disponível no Windows. Neste sistema, use \"Na rede (IP)\"."));
                } else {
                    ui.horizontal(|ui| {
                        let def = this.printing.printers.iter().find(|x| x.is_default).map(|x| x.name.clone());
                        let shown = if u.opts.printer.is_empty() {
                            def.map(|d| format!("Padrão do Windows ({d})")).unwrap_or_else(|| "Nenhuma impressora instalada".into())
                        } else {
                            u.opts.printer.clone()
                        };
                        egui::ComboBox::from_id_salt("print-printer").width((ui.available_width() - 100.0).clamp(200.0, 340.0)).selected_text(shown).show_ui(ui, |ui| {
                            if ui.selectable_label(u.opts.printer.is_empty(), "Padrão do Windows").clicked() {
                                u.opts.printer.clear();
                                u.opts.devmode.clear();
                            }
                            for pr in &this.printing.printers {
                                let label = if pr.is_default { format!("{}  {}", icons::STAR_FILLED, pr.name) } else { pr.name.clone() };
                                if ui.selectable_label(u.opts.printer == pr.name, label).clicked() && u.opts.printer != pr.name {
                                    u.opts.printer = pr.name.clone();
                                    u.opts.devmode.clear();
                                }
                            }
                        });
                        if widgets::icon_button_sized(ui, icons::ARROW_CLOCKWISE, "Atualizar lista", 36.0, Some(p.text)).clicked() {
                            refresh = true;
                        }
                        if widgets::icon_button_sized(ui, icons::ADJUSTMENTS, "Preferências da impressora (driver)", 36.0, Some(p.text)).clicked() {
                            props = true;
                        }
                    });
                    let name = if u.opts.printer.is_empty() {
                        this.printing.printers.iter().find(|x| x.is_default).map(|x| x.name.clone()).unwrap_or_default()
                    } else {
                        u.opts.printer.clone()
                    };
                    match &this.printing.caps {
                        Some((n, c)) if *n == name => {
                            ui.horizontal_wrapped(|ui| {
                                let chip = |ui: &mut egui::Ui, t: &str, ok: bool| {
                                    widgets::chip(ui, t, if ok { p.secondary_container } else { p.surface_high }, if ok { p.on_secondary_container } else { p.text_muted });
                                };
                                if c.offline {
                                    widgets::chip(ui, "Offline", p.danger, p.on_danger);
                                }
                                chip(ui, if c.color { "Colorida" } else { "Somente P&B" }, c.color);
                                chip(ui, if c.duplex { "Frente e verso" } else { "Sem frente e verso" }, c.duplex);
                                if !u.opts.devmode.is_empty() {
                                    chip(ui, "Preferências do driver salvas", true);
                                }
                                if !c.port.is_empty() {
                                    ui.label(widgets::muted(ui, &c.port));
                                }
                            });
                        }
                        _ if this.search.is_some() => {
                            ui.horizontal(|ui| {
                                widgets::loading_indicator(ui, 24.0);
                                ui.label(widgets::muted(ui, "Consultando a impressora…"));
                            });
                        }
                        _ => {}
                    }
                }
            } else {
                ui.horizontal(|ui| {
                    let r = widgets::text_field(ui, &mut u.opts.host, "IP da impressora, ex.: 192.168.0.30", 270.0);
                    if r.changed() {
                        this.printing.net = None;
                        this.printing.net_error = None;
                    }
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if widgets::button_enabled(ui, BtnKind::Tonal, None, "Conectar", this.search.is_none() && !u.opts.host.trim().is_empty()).clicked() || enter {
                        probe = Some(u.opts.host.trim().to_string());
                    }
                });
                if this.search.is_some() {
                    ui.horizontal(|ui| {
                        widgets::loading_indicator(ui, 24.0);
                        ui.label(widgets::muted(ui, "Conectando à impressora…"));
                    });
                } else if let Some(n) = &this.printing.net {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(icons::CHECK_CIRCLE).color(p.success).font(font(18.0)));
                        ui.label(RichText::new(&n.model).strong());
                        if !n.state.is_empty() {
                            ui.label(widgets::muted(ui, &n.state));
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        let fmt = match n.best_format() {
                            Some("image/pwg-raster") => "PWG Raster",
                            Some("application/pdf") | Some("application/octet-stream") => "PDF",
                            Some("image/jpeg") => "JPEG",
                            _ => "formato não suportado",
                        };
                        widgets::chip(ui, &format!("Envia {fmt}"), p.secondary_container, p.on_secondary_container);
                        widgets::chip(ui, if n.color { "Colorida" } else { "Somente P&B" }, p.surface_high, p.text_muted);
                        widgets::chip(ui, if n.duplex { "Frente e verso" } else { "Sem frente e verso" }, p.surface_high, p.text_muted);
                    });
                } else if let Some(e) = &this.printing.net_error {
                    ui.label(RichText::new(e).color(p.danger));
                } else {
                    ui.label(widgets::muted(ui, "Funciona com impressoras compatíveis com IPP (AirPrint, Mopria, IPP Everywhere)."));
                }
            }
            ui.add_space(10.0);

            // limites conhecidos da impressora
            let (can_color, can_duplex) = this.printer_limits(&u.opts);
            if !can_color {
                u.opts.color = false;
            }
            if !can_duplex {
                u.opts.duplex = false;
            }

            // cópias
            widgets::section_label(ui, "Cópias");
            ui.horizontal(|ui| {
                if widgets::icon_button_sized(ui, icons::MINUS, "Menos", 36.0, Some(p.text)).clicked() && u.opts.copies > 1 {
                    u.opts.copies -= 1;
                }
                let mut txt = u.opts.copies.to_string();
                let r = ui.add(egui::TextEdit::singleline(&mut txt).desired_width(46.0).horizontal_align(Align::Center).font(font_semibold(15.0)));
                if r.changed() {
                    if let Ok(v) = txt.trim().parse::<u32>() {
                        u.opts.copies = v.clamp(1, 999);
                    }
                }
                if widgets::icon_button_sized(ui, icons::PLUS, "Mais", 36.0, Some(p.text)).clicked() && u.opts.copies < 999 {
                    u.opts.copies += 1;
                }
                ui.add_space(12.0);
                ui.add_enabled_ui(u.opts.copies > 1, |ui| {
                    widgets::checkbox(ui, &mut u.opts.collate, "Agrupar", None).on_hover_text("1,2,3 · 1,2,3 em vez de 1,1 · 2,2 · 3,3");
                });
            });
            ui.add_space(8.0);

            // páginas
            if !editing {
                widgets::section_label(ui, "Páginas");
                let nsel = this.ws.selected.len();
                let mut ps = u.pages;
                if widgets::segmented(ui, &mut ps, &[(PageSet::All, "Todas"), (PageSet::Selected, "Seleção"), (PageSet::Current, "Atual"), (PageSet::Custom, "Intervalo")]) {
                    u.pages = ps;
                    u.sheet = 0;
                }
                if u.pages == PageSet::Selected && nsel == 0 {
                    ui.label(widgets::muted(ui, "Nenhuma página selecionada: todas serão impressas."));
                }
                if u.pages == PageSet::Custom {
                    let r = widgets::text_field(ui, &mut u.custom, "Ex.: 1-3, 5, 8-", 260.0);
                    if r.changed() {
                        u.sheet = 0;
                    }
                    if let Err(e) = &indices {
                        if !u.custom.trim().is_empty() {
                            ui.label(RichText::new(e).color(p.danger));
                        }
                    }
                }
                ui.add_space(8.0);
            }

            widgets::section_label(ui, "Orientação");
            let mut o = u.opts.orientation;
            if widgets::segmented(ui, &mut o, &[(Orientation::Auto, "Automática"), (Orientation::Portrait, "Retrato"), (Orientation::Landscape, "Paisagem")]) {
                u.opts.orientation = o;
            }
            ui.add_space(8.0);

            widgets::section_label(ui, "Cor");
            let mut c = u.opts.color;
            if widgets::segmented_ex(ui, &mut c, vec![(true, None, "Colorido", ""), (false, None, "Tons de cinza", "")], 40.0, can_color) {
                u.opts.color = c;
            }
            ui.add_space(8.0);

            widgets::section_label(ui, "Frente e verso");
            let mut d = u.opts.duplex;
            if widgets::segmented_ex(
                ui,
                &mut d,
                vec![(false, None, "Não", ""), (true, None, "Sim", "")],
                40.0,
                can_duplex,
            ) {
                u.opts.duplex = d;
            }
            if !can_duplex {
                ui.label(widgets::muted(ui, "Esta impressora não informa suporte a frente e verso."));
            } else if u.opts.duplex {
                ui.label(widgets::muted(ui, "O verso sai na posição certa ao virar a folha de lado."));
            }
            ui.add_space(8.0);

            let (caret, label) = if u.more { (icons::CARET_UP, "Menos opções") } else { (icons::CARET_DOWN, "Mais opções") };
            if widgets::button_small(ui, BtnKind::Text, Some(caret), label).clicked() {
                u.more = !u.more;
            }
            if u.more {
                ui.add_space(4.0);
                widgets::section_label(ui, "Papel");
                let mut paper = u.opts.paper;
                let opts: Vec<(usize, &str)> = pr::PAPERS.iter().enumerate().map(|(i, x)| (i, x.0)).collect();
                if widgets::segmented(ui, &mut paper, &opts) {
                    u.opts.paper = paper;
                }
                ui.add_space(8.0);
                widgets::section_label(ui, "Ajuste à folha");
                let mut f = u.opts.fit;
                if widgets::segmented(ui, &mut f, &[(Fit::Fit, "Ajustar"), (Fit::Actual, "Tamanho real"), (Fit::Fill, "Preencher")]) {
                    u.opts.fit = f;
                }
                ui.add_space(8.0);
                widgets::section_label(ui, "Páginas por folha");
                let mut n = u.opts.per_sheet;
                let opts: Vec<(u32, String)> = PER_SHEET.iter().map(|n| (*n, n.to_string())).collect();
                let opts_ref: Vec<(u32, &str)> = opts.iter().map(|(n, s)| (*n, s.as_str())).collect();
                if widgets::segmented(ui, &mut n, &opts_ref) {
                    u.opts.per_sheet = n;
                    u.sheet = 0;
                }
                ui.add_space(8.0);
                widgets::section_label(ui, "Margens");
                let mut m = u.opts.margins;
                if widgets::segmented(ui, &mut m, &[(Margins::None, "Nenhuma"), (Margins::Narrow, "Estreitas"), (Margins::Normal, "Normais")]) {
                    u.opts.margins = m;
                }
                ui.add_space(8.0);
                widgets::section_label(ui, "Qualidade");
                let mut q = u.opts.dpi;
                if widgets::segmented(ui, &mut q, &[(150, "Rascunho"), (300, "Normal"), (600, "Alta")]) {
                    u.opts.dpi = q;
                }
                ui.label(widgets::muted(ui, "Alta (600 dpi) deixa textos mais nítidos, mas o envio fica mais lento."));
            }
        };

        if narrow {
            widgets::dialog_body(ui, 150.0, |ui| {
                draw_preview(self, ui, u, 320.0);
                ui.add_space(12.0);
                settings(self, ui, u);
            });
        } else {
            ui.horizontal_top(|ui| {
                draw_preview(self, ui, u, body_h);
                ui.add_space(20.0);
                ui.vertical(|ui| {
                    egui::ScrollArea::vertical().id_salt("print-settings").max_height(body_h).auto_shrink([false, false]).show(ui, |ui| {
                        ui.set_width(ui.available_width() - 8.0);
                        settings(self, ui, u);
                    });
                });
            });
        }

        if let Some(sel) = load_profile {
            u.profile = sel.clone();
            if let Some(pp) = sel.and_then(|id| self.profiles.print.iter().find(|p| p.id == id).cloned()) {
                u.opts = pp.opts;
                u.sheet = 0;
            }
        }
        if refresh {
            self.printing.listed = false;
            self.printing.caps_for.clear();
            self.ensure_printers();
        }
        if props {
            let name = if u.opts.printer.is_empty() {
                self.printing.printers.iter().find(|x| x.is_default).map(|x| x.name.clone()).unwrap_or_default()
            } else {
                u.opts.printer.clone()
            };
            // janela do driver (modal do Windows; bloqueia até fechar)
            match pr::properties(&name, &u.opts.devmode) {
                Ok(Some(dm)) => {
                    u.opts.devmode = dm;
                    if u.opts.printer.is_empty() {
                        u.opts.printer = name;
                    }
                }
                Ok(None) => {}
                Err(e) => self.toasts.error(e),
            }
        }
        if let Some(host) = probe {
            self.printing.net_error = None;
            self.start_search(ctx, "Conectando à impressora…", move || Ok(Output::NetPrinter(pr::ipp_probe(&host)?)));
        }
        if save_profile {
            if let Some(name) = u.save_as.take() {
                let prof = PrintProfile { id: crate::profiles::new_id(), name: name.trim().to_string(), opts: u.opts.clone() };
                u.profile = Some(prof.id.clone());
                self.toasts.success(format!("Perfil \"{}\" salvo", prof.name));
                self.profiles.upsert_print(prof);
                self.save_profiles();
            }
        }

        // ações
        let ready_target = u.opts.driver == "windows" && cfg!(windows) && !self.printing.printers.is_empty() || u.opts.driver == "ipp" && !u.opts.host.trim().is_empty();
        widgets::dialog_actions(ui, |ui| {
            if let Some((_, name, _)) = &u.edit {
                if widgets::button_enabled(ui, BtnKind::Filled, Some(icons::CHECK), "Salvar perfil", !name.trim().is_empty()).clicked() {
                    do_print = true;
                }
            } else {
                let ok = ready_target && indices.as_ref().is_ok_and(|v| !v.is_empty()) && !self.busy();
                if widgets::button_enabled(ui, BtnKind::Filled, Some(icons::PRINTER), "Imprimir", ok).clicked() {
                    do_print = true;
                }
            }
            if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                *keep = false;
                if u.back {
                    self.after_close = Some(Dialog::Profiles { kind: ProfileKind::Print, selected: u.edit.as_ref().map(|e| e.0.clone()) });
                }
            }
        });

        if do_print {
            *keep = false;
            if let Some((id, name, _)) = &u.edit {
                let prof = PrintProfile { id: id.clone(), name: name.trim().to_string(), opts: u.opts.clone() };
                self.toasts.success(format!("Perfil \"{}\" salvo", prof.name));
                self.profiles.upsert_print(prof);
                self.save_profiles();
                if u.back {
                    self.after_close = Some(Dialog::Profiles { kind: ProfileKind::Print, selected: Some(id.clone()) });
                }
            } else if let Ok(idx) = indices {
                let _ = core::settings::set("print.driver", &u.opts.driver);
                let _ = core::settings::set("print.printer", &u.opts.printer);
                let _ = core::settings::set("print.host", &u.opts.host);
                let pages: Vec<doc::Page> = idx.iter().filter_map(|&i| self.ws.pages.get(i).cloned()).collect();
                self.start_print(ctx, pages, u.opts.clone());
            }
        }
    }

    /// Miniatura em tons de cinza (a partir da miniatura já carregada).
    fn gray_texture(&mut self, ctx: &egui::Context, page: &doc::Page) -> Option<egui::TextureHandle> {
        let key = (page.content, page.rotation);
        if let Some(t) = self.printing.gray.get(&key) {
            return Some(t.clone());
        }
        let img = self.cpu_thumb(page)?.grayscale().ok()?;
        let tex = filume_ui::texture(ctx, &format!("gray-{}-{}", key.0, key.1), &img);
        if self.printing.gray.len() > 200 {
            self.printing.gray.clear();
        }
        self.printing.gray.insert(key, tex.clone());
        Some(tex)
    }

    /// Cor e frente e verso permitidos pela impressora escolhida (se conhecidos).
    fn printer_limits(&self, o: &PrintOptions) -> (bool, bool) {
        if o.driver == "ipp" {
            return match &self.printing.net {
                Some(n) => (n.color, n.duplex),
                None => (true, true),
            };
        }
        let name = if o.printer.is_empty() { self.printing.printers.iter().find(|x| x.is_default).map(|x| x.name.as_str()).unwrap_or("") } else { &o.printer };
        match &self.printing.caps {
            Some((n, c)) if n == name => (c.color, c.duplex),
            _ => (true, true),
        }
    }

    /// Prévia: folhas desenhadas com as miniaturas das páginas, já montadas
    /// como sairão da impressora.
    fn print_preview(&mut self, ui: &mut egui::Ui, u: &mut PrintUi, indices: Option<&Vec<usize>>, h: f32) {
        let p = theme::palette(ui.ctx());
        let pages: Vec<doc::Page> = match indices {
            Some(idx) => idx.iter().filter_map(|&i| self.ws.pages.get(i).cloned()).collect(),
            None => Vec::new(),
        };
        // sem documento (editando perfil): folhas de exemplo
        let sample = pages.is_empty();
        let sizes: Vec<(f32, f32)> = if sample { vec![(210.0, 297.0); u.opts.per_sheet as usize] } else { pages.iter().map(printing::page_mm).collect() };
        let plan = printing::plan(&sizes, &u.opts);
        let nsheets = plan.sheets.len().max(1);
        u.sheet = u.sheet.min(nsheets - 1);
        let w = ui.available_width();
        let (area, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
        ui.painter().rect_filled(area, CornerRadius::same(20), p.surface_low);
        let (sw, sh) = plan.sheet;
        let scale = ((area.width() - 48.0) / sw).min((area.height() - 48.0) / sh);
        let sheet = Rect::from_center_size(area.center(), Vec2::new(sw * scale, sh * scale));
        // sombra + papel
        for i in 1..=4 {
            let f = i as f32;
            ui.painter().rect_filled(sheet.translate(Vec2::new(0.0, f)).expand(f * 0.6), CornerRadius::same(4), Color32::from_black_alpha(14));
        }
        ui.painter().rect_filled(sheet, CornerRadius::same(3), Color32::WHITE);
        let mm = |x: f32, y: f32| egui::pos2(sheet.left() + x * scale, sheet.top() + y * scale);
        if let Some(slots) = plan.sheets.get(u.sheet) {
            for s in slots {
                let dest = Rect::from_min_max(mm(s.dest[0], s.dest[1]), mm(s.dest[0] + s.dest[2], s.dest[1] + s.dest[3]));
                let clip = Rect::from_min_max(mm(s.clip[0], s.clip[1]), mm(s.clip[0] + s.clip[2], s.clip[1] + s.clip[3])).intersect(sheet);
                let painter = ui.painter().with_clip_rect(clip);
                let tex = if sample {
                    None
                } else {
                    let page = pages[s.page].clone();
                    let px = Self::bucket(dest.width().max(dest.height()) * ui.ctx().pixels_per_point());
                    let color_tex = self.texture_for(&page, px);
                    if u.opts.color {
                        color_tex
                    } else {
                        self.gray_texture(ui.ctx(), &page).or(color_tex)
                    }
                };
                match tex {
                    Some(t) => {
                        let uv = [egui::pos2(0.0, 0.0), egui::pos2(1.0, 0.0), egui::pos2(1.0, 1.0), egui::pos2(0.0, 1.0)];
                        let corners = [dest.left_top(), dest.right_top(), dest.right_bottom(), dest.left_bottom()];
                        let k = s.rot as usize;
                        let tint = Color32::WHITE;
                        let mut mesh = egui::Mesh::with_texture(t.id());
                        for (i, c) in corners.iter().enumerate() {
                            mesh.vertices.push(egui::epaint::Vertex { pos: *c, uv: uv[(i + 4 - k) % 4], color: tint });
                        }
                        mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
                        painter.add(egui::Shape::mesh(mesh));
                    }
                    None => {
                        painter.rect_filled(dest, CornerRadius::ZERO, Color32::from_gray(244));
                        // linhas de "texto" de exemplo
                        let lines = 9;
                        for l in 0..lines {
                            let y = dest.top() + dest.height() * (0.12 + 0.08 * l as f32);
                            let x1 = dest.left() + dest.width() * if l % 3 == 2 { 0.6 } else { 0.86 };
                            painter.line_segment([egui::pos2(dest.left() + dest.width() * 0.12, y), egui::pos2(x1, y)], Stroke::new((dest.height() * 0.012).max(1.0), Color32::from_gray(205)));
                        }
                    }
                }
                painter.rect_stroke(dest, CornerRadius::ZERO, Stroke::new(1.0_f32, Color32::from_gray(225)), StrokeKind::Inside);
            }
        }
        // área de margem (tracejado discreto)
        let m = u.opts.margins.mm();
        if m > 0.0 {
            let inner = Rect::from_min_max(mm(m, m), mm(sw - m, sh - m));
            let dash = Color32::from_rgba_unmultiplied(120, 120, 140, 70);
            for (a, b) in [(inner.left_top(), inner.right_top()), (inner.right_top(), inner.right_bottom()), (inner.right_bottom(), inner.left_bottom()), (inner.left_bottom(), inner.left_top())] {
                ui.painter().add(egui::Shape::dashed_line(&[a, b], Stroke::new(1.0_f32, dash), 4.0, 4.0));
            }
        }
        if !u.opts.color {
            let r = Rect::from_min_size(area.left_top() + Vec2::new(12.0, 10.0), Vec2::new(0.0, 0.0));
            let g = ui.painter().layout_no_wrap("Tons de cinza".into(), font_semibold(11.0), p.inverse_text);
            let bg = Rect::from_min_size(r.min, g.size() + Vec2::new(14.0, 6.0));
            ui.painter().rect_filled(bg, CornerRadius::same(10), p.inverse_surface);
            ui.painter().galley(bg.min + Vec2::new(7.0, 3.0), g, p.inverse_text);
        }

        // navegação e resumo
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let nav_w = 36.0 * 2.0 + 120.0;
            ui.add_space(((ui.available_width() - nav_w) / 2.0).max(0.0));
            ui.add_enabled_ui(u.sheet > 0, |ui| {
                if widgets::icon_button_sized(ui, icons::CARET_LEFT, "Folha anterior", 36.0, Some(p.text)).clicked() {
                    u.sheet -= 1;
                }
            });
            ui.allocate_ui_with_layout(Vec2::new(120.0, 36.0), Layout::centered_and_justified(egui::Direction::LeftToRight), |ui| {
                ui.label(RichText::new(format!("Folha {} de {nsheets}", u.sheet + 1)).font(font_semibold(13.5)));
            });
            ui.add_enabled_ui(u.sheet + 1 < nsheets, |ui| {
                if widgets::icon_button_sized(ui, icons::CARET_RIGHT, "Próxima folha", 36.0, Some(p.text)).clicked() {
                    u.sheet += 1;
                }
            });
        });
        let summary = if sample {
            format!("{} · prévia de exemplo", pr::PAPERS[u.opts.paper.min(3)].0)
        } else {
            let papers = if u.opts.duplex { nsheets.div_ceil(2) } else { nsheets };
            let mut s = format!("{} página(s) · {} folha(s) de {}", pages.len(), papers, pr::PAPERS[u.opts.paper.min(3)].0);
            if u.opts.copies > 1 {
                s += &format!(" · {} cópias", u.opts.copies);
            }
            s
        };
        ui.vertical_centered(|ui| ui.label(widgets::muted(ui, &summary)));
    }
}

impl SaveView {
    pub fn new(title: &str) -> SaveView {
        SaveView { title: title.to_string(), done: None, icon: icons::FLOPPY_DISK, fail: "Não foi possível salvar" }
    }
}
