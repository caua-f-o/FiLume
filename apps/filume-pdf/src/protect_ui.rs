//! Ferramenta "Proteger PDF" do FiPDF: senha para abrir, senha de permissões
//! com restrições (impressão, cópia, edição…), algoritmo e remoção da proteção.

use crate::compress_ui::{original_of, panel_frame, panel_header, toggle_row};
use crate::doc::Page;
use crate::jobs::{self, Job, Output};
use crate::split_ui::{field, field_frame};
use crate::PdfApp;
use egui::{Align, CornerRadius, Layout, Rect, RichText, Sense, Stroke, Vec2};
use filume_core::{self as core, protect};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{icons, theme, theme::font, theme::font_semibold};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

pub const PANEL_W: f32 = 384.0;

/// Origem: o PDF original (sem alterações), um PDF solto/escolhido, ou as páginas da bandeja.
#[derive(Clone, PartialEq)]
enum Src {
    None,
    File { path: PathBuf, password: Option<String> },
    Tray,
}

/// Estado de segurança lido da origem.
enum Sec {
    Unknown,
    Info(protect::Info),
    /// Pede senha para abrir (arquivo solto/escolhido).
    NeedsOpen,
    Error(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Preset {
    ReadOnly,
    Print,
    Comment,
    Custom,
}

pub struct Done {
    file: PathBuf,
    removed: bool,
    lines: Vec<String>,
}

pub struct ProtectPanel {
    /// Arquivo escolhido/solto (prevalece sobre o documento aberto).
    picked: Option<(PathBuf, Option<String>)>,
    src: Src,
    sec: Sec,
    /// Senha digitada para destravar a origem (abrir ou permissões).
    unlock: String,
    /// Senha que destravou um arquivo (vale enquanto ele for a origem).
    unlocked: Option<(PathBuf, String)>,
    open_on: bool,
    user_pw: String,
    user_pw2: String,
    show_user: bool,
    restrict_on: bool,
    owner_pw: String,
    owner_pw2: String,
    show_owner: bool,
    perms: protect::Permissions,
    algorithm: protect::Algorithm,
    encrypt_metadata: bool,
    advanced: bool,
    job: Option<Job>,
    result: Option<Result<Done, String>>,
    sig: u64,
}

fn read_only() -> protect::Permissions {
    protect::Permissions { print: protect::PRINT_NONE, copy: 0, modify: 0, annotate: 0, fill_forms: 0, assemble: 0, accessibility: 1 }
}

fn preset_perms(p: Preset) -> protect::Permissions {
    match p {
        Preset::ReadOnly | Preset::Custom => read_only(),
        Preset::Print => protect::Permissions { print: protect::PRINT_HIGH, ..read_only() },
        Preset::Comment => protect::Permissions { print: protect::PRINT_HIGH, annotate: 1, fill_forms: 1, ..read_only() },
    }
}

fn preset_of(p: &protect::Permissions) -> Preset {
    [Preset::ReadOnly, Preset::Print, Preset::Comment].into_iter().find(|&x| preset_perms(x) == *p).unwrap_or(Preset::Custom)
}

fn alg_name(a: i32) -> &'static str {
    match a {
        0 => "AES-256",
        1 => "AES-128",
        2 => "RC4 128 bits",
        _ => "RC4 40 bits",
    }
}

/// Lista legível das restrições.
fn denied(p: &protect::Permissions) -> Vec<&'static str> {
    let mut v = Vec::new();
    match p.print {
        protect::PRINT_NONE => v.push("imprimir"),
        protect::PRINT_LOW => v.push("imprimir em alta resolução"),
        _ => {}
    }
    if p.copy == 0 {
        v.push("copiar texto e imagens");
    }
    if p.modify == 0 {
        v.push("editar");
    }
    if p.annotate == 0 {
        v.push("comentar");
    }
    if p.fill_forms == 0 {
        v.push("preencher formulários");
    }
    if p.assemble == 0 {
        v.push("montar páginas");
    }
    if p.accessibility == 0 {
        v.push("leitores de tela");
    }
    v
}

impl ProtectPanel {
    pub fn new() -> ProtectPanel {
        let get = |k: &str| core::settings::get(&format!("pdf.protect.{k}"));
        let mut perms = read_only();
        if let Some(s) = get("perms") {
            let v: Vec<i32> = s.split(',').filter_map(|x| x.parse().ok()).collect();
            if let [print, copy, modify, annotate, fill_forms, assemble, accessibility] = v[..] {
                perms = protect::Permissions { print: print.clamp(0, 2), copy, modify, annotate, fill_forms, assemble, accessibility };
            }
        }
        ProtectPanel {
            picked: None,
            src: Src::None,
            sec: Sec::Unknown,
            unlock: String::new(),
            unlocked: None,
            open_on: get("open").map_or(true, |s| s == "1"),
            user_pw: String::new(),
            user_pw2: String::new(),
            show_user: false,
            restrict_on: get("restrict").is_some_and(|s| s == "1"),
            owner_pw: String::new(),
            owner_pw2: String::new(),
            show_owner: false,
            perms,
            algorithm: protect::Algorithm::from_code(get("alg").and_then(|s| s.parse().ok()).unwrap_or(0)),
            encrypt_metadata: get("meta").map_or(true, |s| s == "1"),
            advanced: false,
            job: None,
            result: None,
            sig: 0,
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn save_settings(&self) {
        let p = &self.perms;
        let set = |k: &str, v: String| {
            let _ = core::settings::set(&format!("pdf.protect.{k}"), &v);
        };
        set("open", (self.open_on as i32).to_string());
        set("restrict", (self.restrict_on as i32).to_string());
        set("perms", format!("{},{},{},{},{},{},{}", p.print, p.copy, p.modify, p.annotate, p.fill_forms, p.assemble, p.accessibility));
        set("alg", self.algorithm.code().to_string());
        set("meta", (self.encrypt_metadata as i32).to_string());
    }

    fn clear_result(&mut self) {
        if let Some(Ok(d)) = self.result.take() {
            let _ = std::fs::remove_file(&d.file);
        }
    }

    /// Atualiza a origem; relê o estado de segurança quando muda.
    fn update_src(&mut self, mut src: Src) {
        if let (Src::File { path, password }, Some((up, upw))) = (&mut src, &self.unlocked) {
            if path == up {
                *password = Some(upw.clone());
            }
        }
        if src == self.src {
            return;
        }
        self.src = src;
        self.unlock.clear();
        self.clear_result();
        self.sec = match &self.src {
            Src::File { path, password } => read_sec(path, password.as_deref()),
            _ => Sec::Unknown,
        };
    }

    /// Tenta destravar a origem com a senha digitada.
    fn try_unlock(&mut self) -> Result<(), String> {
        let Src::File { path, .. } = &self.src else { return Ok(()) };
        let path = path.clone();
        let pw = self.unlock.clone();
        match protect::info(&path, Some(&pw)) {
            Ok(i) if matches!(self.sec, Sec::Info(_)) && i.owner == 0 => Err("Essa não é a senha de permissões.".into()),
            Ok(i) => {
                self.sec = Sec::Info(i);
                self.src = Src::File { path: path.clone(), password: Some(pw.clone()) };
                self.unlocked = Some((path, pw));
                self.unlock.clear();
                Ok(())
            }
            Err(e) if protect::is_password_error(&e) => Err("Senha incorreta.".into()),
            Err(e) => Err(e),
        }
    }

    /// Confere as senhas digitadas; devolve as opções ou o motivo do bloqueio.
    fn options(&self) -> Result<protect::Options, String> {
        if !self.open_on && !self.restrict_on {
            return Err("Ative a senha para abrir e/ou as restrições.".into());
        }
        let mut o = protect::Options { algorithm: self.algorithm, encrypt_metadata: self.encrypt_metadata, ..Default::default() };
        if self.open_on {
            if self.user_pw.is_empty() {
                return Err("Digite a senha para abrir.".into());
            }
            if self.user_pw != self.user_pw2 {
                return Err("A confirmação da senha para abrir não confere.".into());
            }
            o.user_password = self.user_pw.clone();
        }
        if self.restrict_on {
            if self.owner_pw.is_empty() {
                return Err("Digite a senha de permissões.".into());
            }
            if self.owner_pw != self.owner_pw2 {
                return Err("A confirmação da senha de permissões não confere.".into());
            }
            if self.open_on && self.owner_pw == self.user_pw {
                return Err("A senha de permissões precisa ser diferente da senha para abrir.".into());
            }
            if !protect::is_restricted(&self.perms) {
                return Err("Nenhuma restrição escolhida: desative alguma permissão.".into());
            }
            o.owner_password = self.owner_pw.clone();
            o.perms = self.perms;
        }
        Ok(o)
    }

    fn signature(&self, pages: &[Page]) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if let Src::File { path, .. } = &self.src {
            path.hash(&mut h);
        } else {
            for p in pages {
                (p.uid, p.content, p.rotation).hash(&mut h);
            }
        }
        (self.open_on, &self.user_pw, self.restrict_on, &self.owner_pw, self.algorithm.code(), self.encrypt_metadata).hash(&mut h);
        let p = &self.perms;
        (p.print, p.copy, p.modify, p.annotate, p.fill_forms, p.assemble, p.accessibility).hash(&mut h);
        h.finish()
    }
}

impl Drop for ProtectPanel {
    fn drop(&mut self) {
        self.clear_result();
    }
}

fn read_sec(path: &std::path::Path, pw: Option<&str>) -> Sec {
    match protect::info(path, pw) {
        Ok(i) => Sec::Info(i),
        Err(e) if protect::is_password_error(&e) => Sec::NeedsOpen,
        Err(e) => Sec::Error(e),
    }
}

/// Grava o resultado (em segundo plano).
fn run(src: Src, pages: Vec<Page>, opts: Option<protect::Options>, prog: &jobs::Progress) -> Result<Output, String> {
    let out = jobs::temp_pdf(if opts.is_some() { "protegido" } else { "sem-protecao" });
    let (input, password, temp_in, base) = match src {
        Src::File { path, password } => (path, password, None, 0.0),
        _ => {
            let tmp = jobs::temp_pdf("proteger-in");
            jobs::write_pdf_progress(&pages, &tmp, 95, &|i, n| prog.set(Some(i as f32 / n.max(1) as f32 * 0.5), format!("Montando página {} de {n}", i + 1)))?;
            (tmp.clone(), None, Some(tmp), 0.5)
        }
    };
    let step = |f: f32| prog.set(Some(base + f * (1.0 - base)), "Criptografando e gravando…".to_string());
    let r = match &opts {
        Some(o) => protect::pdf(&input, password.as_deref(), &out, o, step),
        None => protect::remove(&input, password.as_deref(), &out, |f| prog.set(Some(f), "Removendo a proteção…".to_string())),
    };
    if let Some(t) = temp_in {
        let _ = std::fs::remove_file(t);
    }
    if let Err(e) = r {
        let _ = std::fs::remove_file(&out);
        return Err(e);
    }
    let mut lines = Vec::new();
    match &opts {
        Some(o) => {
            lines.push(format!("Criptografia {}", alg_name(o.algorithm.code())));
            if !o.user_password.is_empty() {
                lines.push("Pede senha para abrir".into());
            } else {
                lines.push("Abre sem senha".into());
            }
            let d = denied(&o.perms);
            if d.is_empty() {
                lines.push("Sem restrições de uso".into());
            } else {
                lines.push(format!("Bloqueado: {}", d.join(", ")));
            }
        }
        None => lines.push("Abre sem senha e sem restrições".into()),
    }
    Ok(Output::Protected { file: out, removed: opts.is_none(), lines })
}

impl PdfApp {
    pub(crate) fn toggle_protect(&mut self) {
        if self.protect.is_some() {
            if self.protect.as_ref().is_some_and(|c| c.busy()) {
                self.toasts.info("A proteção continua em andamento.");
                return;
            }
            self.protect = None;
            return;
        }
        if self.compress.as_ref().is_some_and(|c| c.busy()) || self.merge.as_ref().is_some_and(|m| m.busy()) || self.split.as_ref().is_some_and(|m| m.busy()) || self.redact.as_ref().is_some_and(|m| m.busy()) {
            self.toasts.info("Aguarde a ferramenta aberta terminar.");
            return;
        }
        if !self.close_compare() {
            return;
        }
        self.compress = None;
        self.merge = None;
        self.split = None;
        self.redact = None;
        self.extract = None;
        self.protect = Some(ProtectPanel::new());
    }

    /// PDF solto na janela com o painel aberto vira a origem.
    pub(crate) fn protect_drop(&mut self, paths: Vec<PathBuf>) {
        let Some(s) = &mut self.protect else { return };
        if s.busy() {
            return;
        }
        match paths.into_iter().find(|p| core::detect(p).map(|i| i.kind == core::Kind::Pdf).unwrap_or(false)) {
            Some(p) => s.picked = Some((p, None)),
            None => self.toasts.error("Solte um arquivo PDF para proteger."),
        }
    }

    fn pick_protect_file(&mut self) {
        let dlg = self.dialog_dir(rfd::FileDialog::new()).set_title("Escolher PDF").add_filter("PDF", &["pdf"]);
        if let Some(p) = dlg.pick_file() {
            self.remember_dir(&p);
            if let Some(s) = &mut self.protect {
                s.picked = Some((p, None));
            }
        }
    }

    fn poll_protect(&mut self) {
        let Some(s) = &mut self.protect else { return };
        let Some(job) = &s.job else { return };
        let Some(r) = job.poll() else { return };
        s.job = None;
        s.clear_result();
        s.result = Some(match r {
            Ok(Output::Protected { file, removed, lines }) => Ok(Done { file, removed, lines }),
            Ok(_) => Err("Resposta inesperada".into()),
            Err(e) => Err(e),
        });
    }

    fn start_protect(&mut self, ctx: &egui::Context, remove: bool) {
        let pages = self.pages_for(crate::Scope::All);
        let Some(s) = &mut self.protect else { return };
        if s.job.is_some() || s.src == Src::None {
            return;
        }
        let opts = if remove {
            None
        } else {
            match s.options() {
                Ok(o) => Some(o),
                Err(e) => {
                    self.toasts.error(e);
                    return;
                }
            }
        };
        s.save_settings();
        s.sig = s.signature(&pages);
        s.clear_result();
        let src = s.src.clone();
        let title = if remove { "Removendo proteção" } else { "Protegendo" };
        s.job = Some(Job::spawn_progress(ctx, title, move |prog| run(src, pages, opts, prog)));
    }

    fn save_protected(&mut self) {
        let Some(Some(Ok(d))) = self.protect.as_ref().map(|c| &c.result) else { return };
        let src = d.file.clone();
        let base = match &self.protect.as_ref().unwrap().src {
            Src::File { path, .. } => path.file_stem().map(|s| s.to_string_lossy().into_owned()),
            _ => None,
        }
        .or_else(|| self.doc_name.clone())
        .unwrap_or_else(|| "documento".into());
        let (name, title, done) = if d.removed {
            (format!("{base} (sem proteção).pdf"), "Salvar PDF sem proteção", "PDF sem proteção salvo")
        } else {
            (format!("{base} (protegido).pdf"), "Salvar PDF protegido", "PDF protegido salvo")
        };
        self.save_temp_as(&src, &name, title, done);
    }

    /// Painel lateral direito da ferramenta.
    pub(crate) fn protect_panel(&mut self, ui: &mut egui::Ui) {
        self.poll_protect();
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        let n_pages = self.ws.len();
        let doc_src = match original_of(&self.ws.pages) {
            Some((path, password)) => Src::File { path, password },
            None if n_pages > 0 => Src::Tray,
            None => Src::None,
        };
        let s = self.protect.as_mut().unwrap();
        let src = match &s.picked {
            Some((path, password)) => Src::File { path: path.clone(), password: password.clone() },
            None => doc_src,
        };
        s.update_src(src);
        let sig = s.signature(&self.ws.pages);
        if s.job.is_none() && s.result.is_some() && s.sig != sig {
            s.clear_result();
        }
        let busy = s.job.is_some();
        let mut action = None::<&str>;
        let mut toast = None::<String>;

        panel_frame(&p).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if panel_header(ui, &p, icons::LOCK, "Proteger PDF", "Senha para abrir e permissões") {
                action = Some("close");
            }
            ui.add_space(10.0);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.add_enabled_ui(!busy, |ui| {
                    if source_card(ui, &p, s, n_pages, &mut toast) {
                        action = Some("pick");
                    }
                });
                if s.src == Src::None || matches!(s.sec, Sec::NeedsOpen | Sec::Error(_)) {
                    return;
                }
                let locked = matches!(&s.sec, Sec::Info(i) if i.encrypted != 0 && i.owner == 0);
                if locked {
                    return;
                }
                let encrypted = matches!(&s.sec, Sec::Info(i) if i.encrypted != 0);
                ui.add_space(6.0);
                ui.add_enabled_ui(!busy, |ui| {
                    // senha para abrir
                    switch_card(ui, &p, &mut s.open_on, icons::KEY, "Senha para abrir", "Ninguém abre o PDF sem ela. É a proteção de verdade: o conteúdo fica criptografado.");
                    if s.open_on {
                        field_frame(&p).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            password_pair(ui, &p, "user", &mut s.user_pw, &mut s.user_pw2, &mut s.show_user, &mut toast);
                        });
                    }
                    ui.add_space(4.0);
                    // permissões
                    switch_card(
                        ui,
                        &p,
                        &mut s.restrict_on,
                        icons::SHIELD_LOCK,
                        "Restringir permissões",
                        "Bloqueia impressão, cópia, edição… Só quem tem a senha de permissões libera.",
                    );
                    if s.restrict_on {
                        field_frame(&p).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            password_pair(ui, &p, "owner", &mut s.owner_pw, &mut s.owner_pw2, &mut s.show_owner, &mut toast);
                            if s.open_on && !s.owner_pw.is_empty() && s.owner_pw == s.user_pw {
                                ui.label(RichText::new("Use uma senha diferente da senha para abrir.").font(font(11.5)).color(p.danger));
                            }
                            ui.add_space(6.0);
                            perms_controls(ui, &p, &mut s.perms);
                        });
                    }
                    ui.add_space(4.0);
                    // avançado
                    let r = ui.add(egui::Label::new(
                        RichText::new(format!("{}  Avançado · {}", if s.advanced { icons::CARET_UP } else { icons::CARET_DOWN }, alg_name(s.algorithm.code())))
                            .font(font_semibold(13.0))
                            .color(p.primary),
                    ).sense(Sense::click()));
                    if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        s.advanced = !s.advanced;
                    }
                    if s.advanced {
                        field_frame(&p).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new("Criptografia").font(font(12.5)).color(p.text_muted));
                            let w = ui.available_width();
                            let label = |a: protect::Algorithm| match a {
                                protect::Algorithm::Aes256 => "AES-256 (recomendado)",
                                protect::Algorithm::Aes128 => "AES-128 (Acrobat 7 e anteriores)",
                                protect::Algorithm::Rc4 => "RC4 128 bits (legado, inseguro)",
                            };
                            egui::ComboBox::from_id_salt("protect-alg").selected_text(label(s.algorithm)).width(w).show_ui(ui, |ui| {
                                for a in [protect::Algorithm::Aes256, protect::Algorithm::Aes128, protect::Algorithm::Rc4] {
                                    ui.selectable_value(&mut s.algorithm, a, label(a));
                                }
                            });
                            if s.algorithm != protect::Algorithm::Aes256 {
                                ui.label(
                                    RichText::new("Só para leitores muito antigos. Senhas devem ter até 32 caracteres, sem emojis.")
                                        .font(font(11.5))
                                        .color(if s.algorithm == protect::Algorithm::Rc4 { p.danger } else { p.text_muted }),
                                );
                            }
                            ui.add_space(4.0);
                            let mut meta = s.encrypt_metadata as i32;
                            ui.add_enabled_ui(s.algorithm != protect::Algorithm::Rc4, |ui| {
                                if toggle_row(ui, &p, &mut meta, "Criptografar metadados", "Título, autor e palavras-chave também ficam ocultos") {
                                    s.encrypt_metadata = meta != 0;
                                }
                            });
                        });
                    }
                });
                ui.add_space(6.0);
                note(ui, &p);
                ui.add_space(10.0);
                // ação / progresso
                if let Some(job) = &s.job {
                    let (f, step) = job.progress.get();
                    ui.label(RichText::new(if step.is_empty() { "Preparando…".to_string() } else { step }).font(font(13.5)).color(p.text));
                    ui.add_space(2.0);
                    widgets::linear_progress(ui, f);
                    ctx.request_repaint_after(std::time::Duration::from_millis(60));
                } else {
                    let valid = s.options();
                    let w = ui.available_width();
                    ui.allocate_ui_with_layout(Vec2::new(w, 44.0), Layout::top_down(Align::Center), |ui| {
                        let label = if encrypted { "Aplicar nova proteção" } else { "Proteger" };
                        let r = widgets::button_sized(ui, BtnKind::Filled, Some(icons::LOCK), label, 44.0, valid.is_ok());
                        if r.clicked() {
                            action = Some("run");
                        }
                    });
                    if let Err(e) = &valid {
                        ui.vertical_centered(|ui| ui.label(RichText::new(e).font(font(12.0)).color(p.text_muted)));
                    }
                    if encrypted {
                        ui.add_space(2.0);
                        ui.allocate_ui_with_layout(Vec2::new(w, 40.0), Layout::top_down(Align::Center), |ui| {
                            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::LOCK_OPEN), "Remover proteção", 40.0, true)
                                .on_hover_text("Grava uma cópia que abre sem senha e sem restrições")
                                .clicked()
                            {
                                action = Some("remove");
                            }
                        });
                    }
                }
                match &s.result {
                    Some(Ok(d)) => {
                        ui.add_space(12.0);
                        if let Some(a) = result_card(ui, &p, d) {
                            action = Some(a);
                        }
                    }
                    Some(Err(e)) => {
                        ui.add_space(12.0);
                        egui::Frame::new().fill(theme::mix(p.layer, p.danger, 0.12)).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin::same(14)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new("Não foi possível proteger").font(font_semibold(14.0)).color(p.danger));
                            ui.label(RichText::new(e).font(font(13.0)).color(p.text));
                        });
                    }
                    None => {}
                }
                ui.add_space(8.0);
            });
        });

        if let Some(t) = toast {
            self.toasts.success(t);
        }
        match action {
            Some("close") => self.toggle_protect(),
            Some("pick") => self.pick_protect_file(),
            Some("run") => self.start_protect(&ctx, false),
            Some("remove") => self.start_protect(&ctx, true),
            Some("save") => self.save_protected(),
            Some("open") => {
                if let Some(Some(Ok(d))) = self.protect.as_ref().map(|c| &c.result) {
                    let f = d.file.clone();
                    self.preview_temp(&f);
                }
            }
            _ => {}
        }
    }
}

/// Cartão da origem com o estado de segurança; devolve true em "Trocar".
fn source_card(ui: &mut egui::Ui, p: &theme::Palette, s: &mut ProtectPanel, pages: usize, toast: &mut Option<String>) -> bool {
    let mut pick = false;
    egui::Frame::new().fill(p.surface_low).corner_radius(CornerRadius::same(16)).inner_margin(egui::Margin { left: 14, right: 8, top: 10, bottom: 10 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::FILE_PDF).font(font(22.0)).color(p.primary));
            let (title, sub) = match &s.src {
                Src::File { path, .. } => {
                    let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    let size = std::fs::metadata(path).map(|m| core::human_size(m.len())).unwrap_or_default();
                    let n = match &s.sec {
                        Sec::Info(i) => format!("{} página(s) · ", i.pages),
                        _ => String::new(),
                    };
                    (name, format!("{n}{size}"))
                }
                Src::Tray => (format!("{pages} página(s) na bandeja"), "Protege o documento como está agora".into()),
                Src::None => ("Nenhum documento".into(), "Abra um PDF ou solte-o aqui".into()),
            };
            let w = ui.available_width() - 90.0;
            ui.vertical(|ui| {
                ui.set_width(w);
                ui.add(egui::Label::new(RichText::new(title).font(font_semibold(13.5)).color(p.text)).truncate());
                ui.label(RichText::new(sub).font(font(12.0)).color(p.text_muted));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::button_sized(ui, BtnKind::Text, None, if s.src == Src::None { "Escolher" } else { "Trocar" }, 34.0, true).clicked() {
                    pick = true;
                }
            });
        });
        // estado de segurança
        let status = |ui: &mut egui::Ui, icon: &str, color: egui::Color32, text: String| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(icon).font(font(16.0)).color(color));
                ui.label(RichText::new(text).font(font(12.5)).color(p.text));
            });
        };
        let mut unlock = false;
        match &s.sec {
            Sec::Info(i) if i.encrypted == 0 => status(ui, icons::LOCK_OPEN, p.text_muted, "Sem proteção".into()),
            Sec::Info(i) => {
                let mut t = format!("Protegido · {}", alg_name(i.algorithm));
                t.push_str(if i.needs_password != 0 { " · pede senha para abrir" } else { " · abre sem senha" });
                status(ui, icons::SHIELD_CHECK, p.success, t);
                let d = denied(&i.perms);
                if !d.is_empty() {
                    ui.label(RichText::new(format!("Bloqueado: {}", d.join(", "))).font(font(11.5)).color(p.text_muted));
                }
                if i.owner == 0 {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Para alterar ou remover a proteção, informe a senha de permissões.").font(font(12.0)).color(p.warning));
                    unlock = unlock_row(ui, p, &mut s.unlock);
                }
            }
            Sec::NeedsOpen => {
                status(ui, icons::LOCK, p.warning, "Este PDF pede senha para abrir.".into());
                unlock = unlock_row(ui, p, &mut s.unlock);
            }
            Sec::Error(e) => status(ui, icons::WARNING_CIRCLE, p.danger, e.clone()),
            Sec::Unknown if s.src == Src::Tray => status(ui, icons::LOCK_OPEN, p.text_muted, "Sem proteção".into()),
            Sec::Unknown => {}
        }
        if unlock && !s.unlock.is_empty() {
            match s.try_unlock() {
                Ok(()) => *toast = Some("PDF desbloqueado".into()),
                Err(e) => {
                    s.sec = match std::mem::replace(&mut s.sec, Sec::Unknown) {
                        Sec::Error(_) => Sec::NeedsOpen,
                        other => other,
                    };
                    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("protect-unlock-err"), e));
                }
            }
        }
        if let Some(e) = ui.ctx().data(|d| d.get_temp::<String>(egui::Id::new("protect-unlock-err"))) {
            if !s.unlock.is_empty() {
                ui.label(RichText::new(e).font(font(11.5)).color(p.danger));
            }
        }
    });
    pick
}

/// Campo de senha + botão "Desbloquear"; devolve true ao confirmar.
fn unlock_row(ui: &mut egui::Ui, p: &theme::Palette, pw: &mut String) -> bool {
    let mut go = false;
    ui.horizontal(|ui| {
        let w = ui.available_width() - 126.0;
        let before = pw.clone();
        let r = field(ui, p, pw, "protect-unlock", "Senha", w, true);
        if *pw != before {
            ui.ctx().data_mut(|d| d.remove::<String>(egui::Id::new("protect-unlock-err")));
        }
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            go = true;
        }
        if widgets::button_sized(ui, BtnKind::Tonal, None, "Desbloquear", 38.0, !pw.is_empty()).clicked() {
            go = true;
        }
    });
    go
}

/// Cartão com ícone, título, texto e interruptor.
fn switch_card(ui: &mut egui::Ui, p: &theme::Palette, on: &mut bool, icon: &str, title: &str, sub: &str) {
    let sel = ui.ctx().animate_bool_with_time(ui.id().with(title), *on, 0.15);
    egui::Frame::new()
        .fill(theme::mix(p.surface_low, p.secondary_container, sel))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(egui::Margin { left: 12, right: 12, top: 10, bottom: 10 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                ui.painter().rect_filled(r, CornerRadius::same(12), theme::mix(p.surface_highest, p.primary, sel));
                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, icon, font(19.0), theme::mix(p.text_muted, p.on_primary, sel));
                let w = ui.available_width() - 56.0;
                ui.vertical(|ui| {
                    ui.set_width(w);
                    ui.label(RichText::new(title).font(font_semibold(14.5)).color(p.text));
                    ui.label(RichText::new(sub).font(font(11.5)).color(p.text_muted));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    widgets::switch(ui, on);
                });
            });
        });
}

/// Senha + confirmação, mostrar/ocultar, gerar senha forte e medidor de força.
fn password_pair(ui: &mut egui::Ui, p: &theme::Palette, salt: &str, pw: &mut String, pw2: &mut String, show: &mut bool, toast: &mut Option<String>) {
    let w = ui.available_width() - 44.0;
    ui.horizontal(|ui| {
        field(ui, p, pw, &format!("protect-{salt}-1"), "Senha", w, !*show);
        let tip = if *show { "Ocultar senha" } else { "Mostrar senha" };
        if widgets::icon_button_sized(ui, if *show { icons::EYE_OFF } else { icons::EYE }, tip, 36.0, None).clicked() {
            *show = !*show;
        }
    });
    ui.horizontal(|ui| {
        field(ui, p, pw2, &format!("protect-{salt}-2"), "Confirme a senha", w, !*show);
        if widgets::icon_button_sized(ui, icons::DICE, "Gerar senha forte (e copiar)", 36.0, None).clicked() {
            let g = protect::generate_password(16);
            ui.ctx().copy_text(g.clone());
            *pw = g.clone();
            *pw2 = g;
            *show = true;
            *toast = Some("Senha forte gerada e copiada — guarde-a em lugar seguro".into());
        }
    });
    if !pw2.is_empty() && pw != pw2 {
        ui.label(RichText::new("As senhas não conferem.").font(font(11.5)).color(p.danger));
    }
    // força
    if !pw.is_empty() {
        let (lvl, _) = protect::strength(pw);
        let (txt, color) = match lvl {
            0 => ("Fraca", p.danger),
            1 => ("Razoável", p.warning),
            2 => ("Boa", p.primary),
            _ => ("Forte", p.success),
        };
        ui.horizontal(|ui| {
            let total = ui.available_width() - 76.0;
            let seg = (total - 3.0 * 4.0) / 4.0;
            let (rect, _) = ui.allocate_exact_size(Vec2::new(total, 6.0), Sense::hover());
            for k in 0..4 {
                let r = Rect::from_min_size(rect.min + Vec2::new(k as f32 * (seg + 4.0), 0.0), Vec2::new(seg, 6.0));
                ui.painter().rect_filled(r, CornerRadius::same(3), if k as u8 <= lvl { color } else { p.surface_highest });
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(txt).font(font_semibold(12.0)).color(color));
            });
        });
    }
}

fn perms_controls(ui: &mut egui::Ui, p: &theme::Palette, perms: &mut protect::Permissions) {
    ui.label(RichText::new("O que fica permitido").font(font(12.5)).color(p.text_muted));
    let mut preset = preset_of(perms);
    if widgets::segmented(ui, &mut preset, &[(Preset::ReadOnly, "Só ler"), (Preset::Print, "Imprimir"), (Preset::Comment, "Comentar")]) {
        *perms = preset_perms(preset);
    }
    ui.add_space(6.0);
    ui.label(RichText::new("Impressão").font(font(13.5)).color(p.text));
    widgets::segmented(ui, &mut perms.print, &[(protect::PRINT_NONE, "Não"), (protect::PRINT_LOW, "Baixa res."), (protect::PRINT_HIGH, "Alta res.")]);
    ui.add_space(6.0);
    toggle_row(ui, p, &mut perms.copy, "Copiar texto e imagens", "Selecionar e copiar o conteúdo");
    toggle_row(ui, p, &mut perms.modify, "Editar o conteúdo", "Alterar textos e imagens das páginas");
    if toggle_row(ui, p, &mut perms.annotate, "Comentários e campos", "Adicionar notas, destaques e assinaturas") && perms.annotate != 0 {
        perms.fill_forms = 1;
    }
    ui.add_enabled_ui(perms.annotate == 0, |ui| {
        toggle_row(ui, p, &mut perms.fill_forms, "Preencher formulários", "Digitar nos campos existentes");
    });
    toggle_row(ui, p, &mut perms.assemble, "Montar páginas", "Inserir, girar, excluir e reordenar páginas");
    toggle_row(ui, p, &mut perms.accessibility, "Leitores de tela", "Recomendado manter ligado (acessibilidade)");
}

fn note(ui: &mut egui::Ui, p: &theme::Palette) {
    egui::Frame::new().fill(theme::mix(p.layer, p.primary, 0.06)).corner_radius(CornerRadius::same(14)).inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            ui.label(RichText::new(icons::INFO).font(font(16.0)).color(p.primary));
            let w = ui.available_width();
            ui.vertical(|ui| {
                ui.set_width(w);
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "As restrições de permissão dependem de o leitor de PDF respeitá-las. Para impedir o acesso ao conteúdo, use a senha para abrir. \
                             Senhas perdidas não podem ser recuperadas.",
                        )
                        .font(font(11.5))
                        .color(p.text_muted),
                    )
                    .wrap(),
                );
            });
        });
    });
}

fn result_card(ui: &mut egui::Ui, p: &theme::Palette, d: &Done) -> Option<&'static str> {
    let mut action = None;
    egui::Frame::new().fill(p.surface_low).stroke(Stroke::new(1.0_f32, p.outline_soft)).corner_radius(CornerRadius::same(20)).inner_margin(egui::Margin::same(16)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(if d.removed { icons::LOCK_OPEN } else { icons::SHIELD_CHECK }).font(font(20.0)).color(p.success));
            ui.label(RichText::new(if d.removed { "Proteção removida" } else { "PDF protegido" }).font(font_semibold(18.0)).color(p.text));
        });
        ui.add_space(4.0);
        for t in &d.lines {
            ui.label(RichText::new(format!("•  {t}")).font(font(12.0)).color(p.text_muted));
        }
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            if widgets::button_sized(ui, BtnKind::Filled, Some(icons::FLOPPY_DISK), "Salvar…", 36.0, true).clicked() {
                action = Some("save");
            }
            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::EYE), "Conferir", 36.0, true).on_hover_text("Abre o resultado numa nova janela").clicked() {
                action = Some("open");
            }
        });
    });
    action
}
