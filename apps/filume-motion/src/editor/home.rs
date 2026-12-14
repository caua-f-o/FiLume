//! Tela inicial do FiMotion (como a do CapCut): criar projeto escolhendo a
//! proporção, abrir, e a grade dos projetos com miniatura, duração e data,
//! com renomear, duplicar, mostrar na pasta e excluir.

use super::{fmt_len, projects_dir, recents, PROJECT_EXT, RECENTS_KEY};
use egui::{Align, Align2, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use filume_core::vedit::project::ASPECTS;
use filume_core::vedit::Project;
use filume_core::{self as core};
use filume_ui::widgets::{self, BtnKind};
use filume_ui::{chrome, icons, panel, theme, theme::font, theme::font_semibold};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const CAPTION_H: f32 = 48.0;
const ASPECT_KEY: &str = "motion.inicio.proporcao";

/// O que a tela inicial pede ao app.
pub enum Pick {
    /// Projeto novo (proporção escolhida ou automática) com estes arquivos.
    New(Option<(u32, u32)>, Vec<PathBuf>),
    Open(PathBuf),
}

/// Um projeto da lista.
#[derive(Clone)]
struct Entry {
    path: PathBuf,
    name: String,
    modified: Option<SystemTime>,
    duration: i64,
    size: (u32, u32),
    clips: usize,
    /// Não deu para ler (arquivo de versão mais nova ou estragado).
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Recent,
    Name,
}

pub struct Home {
    logo: Option<egui::TextureHandle>,
    entries: Vec<Entry>,
    thumbs: HashMap<PathBuf, Option<egui::TextureHandle>>,
    /// Proporção do próximo projeto (None = a do primeiro vídeo).
    aspect: Option<(u32, u32)>,
    search: String,
    sort: Sort,
    rename: Option<(PathBuf, String)>,
    confirm_delete: Option<PathBuf>,
    notes: Vec<(bool, String)>,
}

/// Arquivo da miniatura de um projeto.
pub fn thumb_path(project: &Path) -> PathBuf {
    let key = project.to_string_lossy().to_lowercase();
    // FNV-1a: nome curto e estável a partir do caminho
    let mut h: u64 = 0xcbf29ce484222325;
    for b in key.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    projects_dir().join(".miniaturas").join(format!("{h:016x}.png"))
}

/// Grava a miniatura do projeto (quadro no cursor, ou perto do começo).
pub fn save_thumbnail(path: &Path, project: &Project, playhead: i64) {
    let d = project.duration();
    let t = if playhead > 0 && playhead < d { playhead } else { (d / 3).min(filume_core::vedit::SEC) };
    let _ = filume_core::vedit::render::save_thumbnail(project, t, 480, &thumb_path(path));
}

fn read_entry(path: &Path) -> Entry {
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let fallback = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|s| filume_core::vedit::migrate::parse(&s)) {
        Ok(p) => Entry {
            path: path.to_path_buf(),
            name: if p.name.trim().is_empty() { fallback } else { p.name.clone() },
            modified,
            duration: p.duration(),
            size: (p.canvas.width, p.canvas.height),
            clips: p.tracks.iter().map(|t| t.items.len()).sum(),
            error: None,
        },
        Err(e) => Entry { path: path.to_path_buf(), name: fallback, modified, duration: 0, size: (0, 0), clips: 0, error: Some(e) },
    }
}

/// "hoje, 14:05", "ontem", "há 3 dias" ou "12/03/2026" (pelo relógio do sistema).
fn when(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return String::new() };
    let now = SystemTime::now();
    let secs = |x: SystemTime| x.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let off = local_offset();
    let (a, b) = (secs(t) + off, secs(now) + off);
    let (da, db) = (a.div_euclid(86_400), b.div_euclid(86_400));
    let hm = format!("{:02}:{:02}", a.rem_euclid(86_400) / 3600, a.rem_euclid(3600) / 60);
    match db - da {
        0 => format!("hoje, {hm}"),
        1 => format!("ontem, {hm}"),
        n @ 2..=6 => format!("há {n} dias"),
        _ => {
            let (y, m, d) = civil(da);
            format!("{d:02}/{m:02}/{y}")
        }
    }
}

/// Fuso do sistema em segundos (Windows: pelo relógio local; outros: UTC).
fn local_offset() -> i64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct Tzi {
            bias: i32,
            _rest: [u8; 168],
        }
        extern "system" {
            fn GetTimeZoneInformation(tz: *mut Tzi) -> u32;
        }
        let mut tz = Tzi { bias: 0, _rest: [0; 168] };
        // SAFETY: a struct tem o tamanho de TIME_ZONE_INFORMATION (172 bytes).
        let r = unsafe { GetTimeZoneInformation(&mut tz) };
        if r != u32::MAX {
            return -(tz.bias as i64) * 60;
        }
    }
    0
}

/// Dias desde 1970 → (ano, mês, dia).
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

fn aspect_name(w: u32, h: u32) -> String {
    super::stage::aspect_label(w, h)
}

fn replace_recent(old: &Path, new: Option<&Path>) {
    let v: Vec<String> = recents()
        .into_iter()
        .filter_map(|r| if r == old { new.map(|n| n.to_path_buf()) } else { Some(r) })
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let _ = core::settings::set(RECENTS_KEY, &v.join("\n"));
}

/// Nome livre na pasta dos projetos ("Nome", "Nome (2)"…).
fn free_path(dir: &Path, name: &str) -> PathBuf {
    let clean: String = name.chars().map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let clean = clean.trim().trim_end_matches('.').to_string();
    let clean = if clean.is_empty() { "Projeto".to_string() } else { clean };
    let mut p = dir.join(format!("{clean}.{PROJECT_EXT}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{clean} ({n}).{PROJECT_EXT}"));
        n += 1;
    }
    p
}

impl Home {
    pub fn new(ctx: &egui::Context) -> Home {
        let aspect = core::settings::get(ASPECT_KEY).and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        });
        let mut h = Home {
            logo: filume_ui::texture_from_png(ctx, "logo-motion-home", filume_ui::LOGO_MOTION_PNG),
            entries: Vec::new(),
            thumbs: HashMap::new(),
            aspect,
            search: String::new(),
            sort: Sort::Recent,
            rename: None,
            confirm_delete: None,
            notes: Vec::new(),
        };
        h.scan();
        h
    }

    /// Relê a lista: a pasta dos projetos mais os recentes de outras pastas.
    pub fn scan(&mut self) {
        let mut paths: Vec<PathBuf> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(projects_dir()) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x.eq_ignore_ascii_case(PROJECT_EXT)) && p.is_file() {
                    paths.push(p);
                }
            }
        }
        for r in recents() {
            if !paths.contains(&r) {
                paths.push(r);
            }
        }
        self.entries = paths.iter().map(|p| read_entry(p)).collect();
        self.thumbs.clear();
    }

    pub fn take_notes(&mut self) -> Vec<(bool, String)> {
        std::mem::take(&mut self.notes)
    }

    fn set_aspect(&mut self, a: Option<(u32, u32)>) {
        self.aspect = a;
        let v = a.map(|(w, h)| format!("{w}x{h}")).unwrap_or_default();
        let _ = core::settings::set(ASPECT_KEY, &v);
    }

    fn thumb(&mut self, ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
        if let Some(t) = self.thumbs.get(path) {
            return t.clone();
        }
        let t = std::fs::read(thumb_path(path)).ok().and_then(|png| filume_ui::texture_from_png(ctx, &format!("proj-{}", path.display()), &png));
        self.thumbs.insert(path.to_path_buf(), t.clone());
        t
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<Pick> {
        let p = theme::palette(ctx);
        let mut pick = None;
        let clear = egui::Frame::new().fill(Color32::TRANSPARENT);
        egui::TopBottomPanel::top("home-caption").exact_height(CAPTION_H).show_separator_line(false).frame(clear).show(ctx, |ui| self.caption(ui));
        // arquivos soltos na janela: projeto novo com eles (ou abre o projeto)
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if let Some(pr) = dropped.iter().find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(PROJECT_EXT))) {
            pick = Some(Pick::Open(pr.clone()));
        } else if !dropped.is_empty() {
            pick = Some(Pick::New(self.aspect, dropped));
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin { left: 12, right: 12, top: 0, bottom: 12 }))
            .show(ctx, |ui| {
                panel::frame(&p).show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.set_width(ui.available_width() - 12.0);
                        if let Some(x) = self.create_row(ui, &p) {
                            pick = Some(x);
                        }
                        ui.add_space(22.0);
                        if let Some(x) = self.projects(ui, &p) {
                            pick = Some(x);
                        }
                    });
                });
            });
        self.dialogs(ctx, &p);
        pick
    }

    fn caption(&mut self, ui: &mut egui::Ui) {
        let full = ui.max_rect();
        chrome::drag_region(ui, full, "home-caption");
        let mut caption = ui.new_child(egui::UiBuilder::new().max_rect(full).layout(Layout::right_to_left(Align::Min)));
        caption.add_space(4.0);
        chrome::caption_buttons(&mut caption);
        let left = Rect::from_min_max(full.min + Vec2::new(16.0, 0.0), Pos2::new(full.center().x, full.bottom()));
        let mut l = ui.new_child(egui::UiBuilder::new().max_rect(left).layout(Layout::left_to_right(Align::Center)));
        if let Some(t) = &self.logo {
            l.add(egui::Image::new((t.id(), Vec2::splat(26.0))));
        }
        l.add_space(6.0);
        l.label(RichText::new("FiMotion").font(font_semibold(15.0)));
    }

    /// Faixa de cima: criar projeto (com a proporção) e abrir.
    fn create_row(&mut self, ui: &mut egui::Ui, p: &theme::Palette) -> Option<Pick> {
        let mut pick = None;
        ui.add_space(6.0);
        ui.label(widgets::title("Criar", 22.0));
        ui.add_space(8.0);
        let w = ui.available_width();
        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 120.0), Sense::click());
        let hov = resp.hovered();
        let painter = ui.painter_at(r);
        let bg = if hov { theme::mix(p.primary_container, p.primary, 0.12) } else { p.primary_container };
        painter.rect_filled(r, CornerRadius::same(22), bg);
        let c = Pos2::new(r.left() + 66.0, r.center().y);
        painter.circle_filled(c, 30.0, p.primary);
        painter.text(c, Align2::CENTER_CENTER, icons::PLUS, font(30.0), p.on_primary);
        painter.text(Pos2::new(r.left() + 116.0, r.center().y - 12.0), Align2::LEFT_CENTER, "Novo projeto", font_semibold(22.0), p.on_primary_container);
        let sub = match self.aspect {
            Some((aw, ah)) => format!("Proporção {} · solte vídeos aqui para começar com eles", aspect_name(aw, ah)),
            None => "Proporção do primeiro vídeo · solte vídeos aqui para começar com eles".to_string(),
        };
        painter.text(Pos2::new(r.left() + 116.0, r.center().y + 16.0), Align2::LEFT_CENTER, sub, font(13.5), theme::state_layer(p.on_primary_container, 0.8));
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            pick = Some(Pick::New(self.aspect, Vec::new()));
        }
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            ui.label(RichText::new("Proporção").font(font(13.0)).color(p.text_muted));
            ui.add_space(4.0);
            if aspect_chip(ui, p, None, self.aspect.is_none()).on_hover_text("O projeto fica do tamanho do primeiro vídeo importado").clicked() {
                self.set_aspect(None);
            }
            for (aw, ah, _) in ASPECTS {
                let on = self.aspect == Some((aw, ah));
                if aspect_chip(ui, p, Some((aw, ah)), on).clicked() {
                    self.set_aspect(Some((aw, ah)));
                }
            }
            ui.add_space(12.0);
            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::UPLOAD), "Importar mídia…", 34.0, true).on_hover_text("Projeto novo já com os arquivos escolhidos").clicked() {
                if let Some(files) = rfd::FileDialog::new().set_title("Importar mídia").add_filter("Vídeos, áudios e imagens", super::MEDIA_EXTS).pick_files() {
                    pick = Some(Pick::New(self.aspect, files));
                }
            }
            if widgets::button_sized(ui, BtnKind::Tonal, Some(icons::FOLDER_OPEN), "Abrir projeto…", 34.0, true).clicked() {
                if let Some(f) = rfd::FileDialog::new().set_title("Abrir projeto").set_directory(projects_dir()).add_filter("Projeto do FiMotion", &[PROJECT_EXT]).pick_file() {
                    pick = Some(Pick::Open(f));
                }
            }
        });
        pick
    }

    fn projects(&mut self, ui: &mut egui::Ui, p: &theme::Palette) -> Option<Pick> {
        let ctx = ui.ctx().clone();
        let mut pick = None;
        ui.horizontal(|ui| {
            ui.label(widgets::title("Projetos", 22.0));
            if !self.entries.is_empty() {
                ui.label(RichText::new(format!("{}", self.entries.len())).font(font(14.0)).color(p.text_muted));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::icon_button_sized(ui, icons::ARROWS_CLOCKWISE, "Atualizar a lista", 32.0, None).clicked() {
                    self.scan();
                }
                widgets::segmented(ui, &mut self.sort, &[(Sort::Recent, "Recentes"), (Sort::Name, "Nome")]);
                widgets::text_field(ui, &mut self.search, "Buscar projeto", 180.0);
            });
        });
        ui.add_space(10.0);
        let q = self.search.trim().to_lowercase();
        let mut order: Vec<usize> = (0..self.entries.len()).filter(|i| q.is_empty() || self.entries[*i].name.to_lowercase().contains(&q)).collect();
        match self.sort {
            Sort::Recent => order.sort_by(|a, b| self.entries[*b].modified.cmp(&self.entries[*a].modified)),
            Sort::Name => order.sort_by_key(|i| self.entries[*i].name.to_lowercase()),
        }
        if order.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(icons::MOVIE).font(font(44.0)).color(p.text_muted));
                ui.add_space(6.0);
                let t = if self.entries.is_empty() { "Seus projetos aparecem aqui" } else { "Nenhum projeto com esse nome" };
                ui.label(RichText::new(t).font(font_semibold(15.0)).color(p.text_muted));
                if self.entries.is_empty() {
                    ui.label(RichText::new("Eles são gravados sozinhos enquanto você edita.").font(font(13.0)).color(p.text_muted));
                }
            });
            return None;
        }
        let w = ui.available_width();
        let cols = ((w + 14.0) / 250.0).floor().max(1.0) as usize;
        let cw = ((w - 14.0 * (cols - 1) as f32) / cols as f32).floor();
        let th = (cw * 9.0 / 16.0).round();
        for row in order.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                for &i in row {
                    let path = self.entries[i].path.clone();
                    let tex = self.thumb(&ctx, &path);
                    if let Some(x) = self.card(ui, p, i, cw, th, tex) {
                        pick = Some(x);
                    }
                }
            });
            ui.add_space(14.0);
        }
        pick
    }

    fn card(&mut self, ui: &mut egui::Ui, p: &theme::Palette, i: usize, cw: f32, th: f32, tex: Option<egui::TextureHandle>) -> Option<Pick> {
        let e = self.entries[i].clone();
        let (r, resp) = ui.allocate_exact_size(Vec2::new(cw, th + 50.0), Sense::click());
        let thumb = Rect::from_min_size(r.min, Vec2::new(cw, th));
        let painter = ui.painter_at(r);
        let hov = resp.hovered();
        painter.rect_filled(thumb, CornerRadius::same(16), Color32::from_gray(18));
        if let Some(t) = &tex {
            // inteira, centrada (vertical aparece com faixas)
            let s = t.size_vec2();
            let k = (thumb.width() / s.x).min(thumb.height() / s.y);
            let ir = Rect::from_center_size(thumb.center(), s * k);
            painter.with_clip_rect(thumb).image(t.id(), ir, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        } else {
            let icon = if e.error.is_some() { icons::WARNING } else { icons::MOVIE };
            painter.text(thumb.center(), Align2::CENTER_CENTER, icon, font(34.0), Color32::from_gray(110));
        }
        if hov {
            painter.rect_stroke(thumb, CornerRadius::same(16), Stroke::new(2.0_f32, p.primary), StrokeKind::Inside);
        }
        if e.duration > 0 {
            let g = painter.layout_no_wrap(fmt_len(e.duration), font_semibold(11.5), Color32::WHITE);
            let br = Rect::from_min_size(thumb.right_bottom() - g.size() - Vec2::new(14.0, 10.0), g.size() + Vec2::new(8.0, 3.0));
            painter.rect_filled(br, CornerRadius::same(6), Color32::from_black_alpha(170));
            painter.galley(br.min + Vec2::new(4.0, 1.5), g, Color32::WHITE);
        }
        if e.size.0 > 0 {
            let g = painter.layout_no_wrap(aspect_name(e.size.0, e.size.1), font_semibold(11.0), Color32::WHITE);
            let br = Rect::from_min_size(thumb.left_bottom() + Vec2::new(10.0, -g.size().y - 10.0), g.size() + Vec2::new(8.0, 3.0));
            painter.rect_filled(br, CornerRadius::same(6), Color32::from_black_alpha(140));
            painter.galley(br.min + Vec2::new(4.0, 1.5), g, Color32::WHITE);
        }
        let name_r = Rect::from_min_max(Pos2::new(r.left() + 4.0, thumb.bottom() + 6.0), Pos2::new(r.right() - 34.0, r.bottom()));
        let clip = painter.with_clip_rect(name_r);
        clip.text(name_r.min, Align2::LEFT_TOP, &e.name, font_semibold(14.0), p.text);
        let sub = match &e.error {
            Some(_) => "Não foi possível ler".to_string(),
            None => {
                let mut s = when(e.modified);
                if e.clips > 0 {
                    s = format!("{s} · {} clipe{}", e.clips, if e.clips == 1 { "" } else { "s" });
                }
                s
            }
        };
        clip.text(name_r.min + Vec2::new(0.0, 21.0), Align2::LEFT_TOP, sub, font(12.5), if e.error.is_some() { p.danger } else { p.text_muted });
        let path = e.path.clone();
        let err = e.error.clone();
        let name = e.name.clone();
        let mut pick = None;
        // menu "⋯"
        let mr = Rect::from_center_size(Pos2::new(r.right() - 16.0, thumb.bottom() + 20.0), Vec2::splat(30.0));
        let mut mu = ui.new_child(egui::UiBuilder::new().max_rect(mr));
        let more = widgets::icon_button_sized(&mut mu, icons::DOTS_VERTICAL, "Mais opções", 30.0, None);
        let mut menu = |ui: &mut egui::Ui| {
            ui.set_min_width(200.0);
            if widgets::menu_item_enabled(ui, icons::FOLDER_OPEN, "Abrir", err.is_none()).clicked() {
                pick = Some(Pick::Open(path.clone()));
                ui.close();
            }
            if widgets::menu_item_enabled(ui, icons::PENCIL, "Renomear…", err.is_none()).clicked() {
                self.rename = Some((path.clone(), name.clone()));
                ui.close();
            }
            if widgets::menu_item_enabled(ui, icons::COPY_PLUS, "Duplicar", err.is_none()).clicked() {
                self.duplicate(&path);
                ui.close();
            }
            if widgets::menu_item(ui, icons::FOLDER, "Mostrar na pasta").clicked() {
                let _ = core::shell::reveal(&path);
                ui.close();
            }
            ui.separator();
            if widgets::menu_item(ui, icons::TRASH, "Excluir…").clicked() {
                self.confirm_delete = Some(path.clone());
                ui.close();
            }
        };
        egui::Popup::menu(&more).show(&mut menu);
        resp.context_menu(&mut menu);
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(e.path.display().to_string()).clicked() {
            match &e.error {
                None => pick = Some(Pick::Open(e.path.clone())),
                Some(err) => self.notes.push((false, err.clone())),
            }
        }
        pick
    }

    fn duplicate(&mut self, path: &Path) {
        match Project::load(path) {
            Ok(mut pr) => {
                pr.name = format!("{} (cópia)", pr.name);
                let dest = free_path(&projects_dir(), &pr.name);
                if let Some(stem) = dest.file_stem() {
                    pr.name = stem.to_string_lossy().into_owned();
                }
                match pr.save(&dest) {
                    Ok(()) => {
                        let _ = std::fs::copy(thumb_path(path), thumb_path(&dest));
                        self.notes.push((true, format!("Criado \"{}\"", pr.name)));
                        self.scan();
                    }
                    Err(e) => self.notes.push((false, e)),
                }
            }
            Err(e) => self.notes.push((false, e)),
        }
    }

    fn do_rename(&mut self, path: &Path, new_name: &str) {
        let new_name = new_name.trim();
        if new_name.is_empty() {
            return;
        }
        let mut pr = match Project::load(path) {
            Ok(p) => p,
            Err(e) => {
                self.notes.push((false, e));
                return;
            }
        };
        pr.name = new_name.to_string();
        let dir = path.parent().map(|d| d.to_path_buf()).unwrap_or_else(projects_dir);
        let same = path.file_stem().is_some_and(|s| s.to_string_lossy() == new_name);
        let dest = if same { path.to_path_buf() } else { free_path(&dir, new_name) };
        if let Err(e) = pr.save(&dest) {
            self.notes.push((false, e));
            return;
        }
        if dest != path {
            let _ = std::fs::rename(thumb_path(path), thumb_path(&dest));
            let _ = std::fs::remove_file(path);
            replace_recent(path, Some(&dest));
        }
        self.scan();
    }

    fn dialogs(&mut self, ctx: &egui::Context, p: &theme::Palette) {
        if let Some((path, mut name)) = self.rename.take() {
            let mut done = None;
            let modal = egui::Modal::new(egui::Id::new("home-rename")).frame(widgets::dialog_frame(p)).backdrop_color(Color32::from_black_alpha(130)).show(ctx, |ui| {
                ui.set_width(widgets::modal_width(ctx, 420.0));
                widgets::dialog_title(ui, "Renomear projeto", None);
                ui.add_space(12.0);
                let r = widgets::text_field(ui, &mut name, "Nome do projeto", ui.available_width());
                r.request_focus();
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                widgets::dialog_actions(ui, |ui| {
                    if widgets::button(ui, BtnKind::Filled, None, "Renomear").clicked() || enter {
                        done = Some(true);
                    }
                    if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                        done = Some(false);
                    }
                });
            });
            match done {
                Some(true) => self.do_rename(&path, &name),
                Some(false) => {}
                None if modal.should_close() => {}
                None => self.rename = Some((path, name)),
            }
        }
        if let Some(path) = self.confirm_delete.clone() {
            let mut done = None;
            let name = self.entries.iter().find(|e| e.path == path).map(|e| e.name.clone()).unwrap_or_default();
            let modal = egui::Modal::new(egui::Id::new("home-delete")).frame(widgets::dialog_frame(p)).backdrop_color(Color32::from_black_alpha(130)).show(ctx, |ui| {
                ui.set_width(widgets::modal_width(ctx, 440.0));
                widgets::dialog_hero(ui, icons::TRASH, p.danger, &format!("Excluir \"{name}\"?"), "O arquivo do projeto é apagado. Os vídeos, músicas e fotos usados nele não são apagados.");
                widgets::dialog_actions(ui, |ui| {
                    if widgets::button(ui, BtnKind::Danger, None, "Excluir").clicked() {
                        done = Some(true);
                    }
                    if widgets::button(ui, BtnKind::Text, None, "Cancelar").clicked() {
                        done = Some(false);
                    }
                });
            });
            if done.is_some() || modal.should_close() {
                self.confirm_delete = None;
            }
            if done == Some(true) {
                match std::fs::remove_file(&path) {
                    Ok(()) => {
                        let _ = std::fs::remove_file(thumb_path(&path));
                        replace_recent(&path, None);
                        self.notes.push((true, "Projeto excluído".into()));
                    }
                    Err(e) => self.notes.push((false, format!("Não foi possível excluir: {e}"))),
                }
                self.scan();
            }
        }
    }
}

/// Ficha de proporção com o retângulo desenhado.
fn aspect_chip(ui: &mut egui::Ui, p: &theme::Palette, a: Option<(u32, u32)>, on: bool) -> egui::Response {
    let label = match a {
        Some((w, h)) => aspect_name(w, h),
        None => "Automática".to_string(),
    };
    let g = ui.painter().layout_no_wrap(label, font_semibold(12.5), p.text);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 44.0, 34.0), Sense::click());
    let bg = if on {
        p.secondary_container
    } else if resp.hovered() {
        p.surface_highest
    } else {
        p.surface_high
    };
    ui.painter().rect_filled(r, CornerRadius::same(10), bg);
    let fg = if on { p.on_secondary_container } else { p.text };
    let box_c = Pos2::new(r.left() + 17.0, r.center().y);
    match a {
        Some((w, h)) => {
            let k = 16.0 / w.max(h) as f32;
            let br = Rect::from_center_size(box_c, Vec2::new(w as f32 * k, h as f32 * k));
            ui.painter().rect_stroke(br, CornerRadius::same(2), Stroke::new(1.5_f32, fg), StrokeKind::Inside);
        }
        None => {
            ui.painter().text(box_c, Align2::CENTER_CENTER, icons::SPARKLE, font(14.0), fg);
        }
    }
    ui.painter().galley_with_override_text_color(Pos2::new(r.left() + 32.0, r.center().y - g.size().y / 2.0), g, fg);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_names() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_454), (2026, 1, 1));
        assert_eq!(civil(20_801), (2026, 12, 14));
        let dir = std::env::temp_dir().join(format!("fimotion-home-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = free_path(&dir, "Meu: vídeo");
        assert_eq!(a.file_name().unwrap().to_string_lossy(), "Meu_ vídeo.fimotion");
        std::fs::write(&a, "{}").unwrap();
        let b = free_path(&dir, "Meu: vídeo");
        assert_eq!(b.file_name().unwrap().to_string_lossy(), "Meu_ vídeo (2).fimotion");
        // arquivo estragado aparece com erro, sem travar a lista
        let e = read_entry(&a);
        assert!(e.error.is_some());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_ne!(thumb_path(Path::new("/a/x.fimotion")), thumb_path(Path::new("/a/y.fimotion")));
    }
}
