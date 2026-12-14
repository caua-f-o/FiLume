//! Keyframes na interface: botão ◆ nas propriedades do inspetor,
//! mini-linha do tempo na aba Animar (como o Controle de Efeitos do
//! Premiere) e o editor de curvas com as curvas prontas.

use super::Editor;
use egui::{Align2, Color32, CornerRadius, CursorIcon, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use filume_core::vedit::keyframe::{preset_name, Ease, PRESETS, SAME};
use filume_core::vedit::props::Prop;
use filume_core::vedit::Item;
use filume_ui::{icons, theme, theme::font, theme::font_semibold, widgets};

/// Contexto das linhas do inspetor: instante do cursor no item e um pedido
/// de pular o cursor (‹ ›).
#[derive(Clone, Copy, Default, Debug)]
pub struct Kf {
    /// Cursor relativo ao início do item (se estiver sobre ele).
    pub t: Option<i64>,
    pub seek: Option<i64>,
}

#[derive(Default)]
pub struct KState {
    /// Chave escolhida: (item, propriedade — `None` = todas —, tempo relativo).
    pub sel: Option<(u64, Option<Prop>, i64)>,
    /// Arrastando uma chave: (item, propriedade, tempo atual).
    drag: Option<(u64, Option<Prop>, i64)>,
    /// Editor de curvas aberto para a chave.
    pub curve: Option<(u64, Option<Prop>, i64)>,
}

/// Losango de keyframe.
pub fn diamond(painter: &egui::Painter, c: Pos2, r: f32, fill: Option<Color32>, stroke: Color32) {
    let pts = vec![c + Vec2::new(0.0, -r), c + Vec2::new(r, 0.0), c + Vec2::new(0.0, r), c + Vec2::new(-r, 0.0)];
    painter.add(egui::Shape::convex_polygon(pts, fill.unwrap_or(Color32::TRANSPARENT), Stroke::new(1.3_f32, stroke)));
}

/// ‹ ◆ › ao lado do valor de uma propriedade (dentro de um layout da direita
/// para a esquerda). Devolve `true` se mudou o item.
pub fn key_buttons(ui: &mut egui::Ui, p: &theme::Palette, it: &mut Item, prop: Prop, kf: &mut Kf) -> bool {
    if !prop.info().animatable {
        return false;
    }
    let animated = it.is_animated(prop);
    let mut changed = false;
    let times: Vec<i64> = it.channel(prop).map(|c| c.keys.iter().map(|k| k.t).collect()).unwrap_or_default();
    let here = kf.t.is_some_and(|t| times.iter().any(|k| (k - t).abs() <= SAME));
    let small = |ui: &mut egui::Ui, txt: &str, on: bool, tip: &str| -> bool {
        let (r, resp) = ui.allocate_exact_size(Vec2::new(14.0, 18.0), if on { Sense::click() } else { Sense::hover() });
        let col = if !on {
            p.text_muted.gamma_multiply(0.35)
        } else if resp.hovered() {
            p.primary
        } else {
            p.text_muted
        };
        ui.painter().text(r.center(), Align2::CENTER_CENTER, txt, font(13.0), col);
        on && resp.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand).clicked()
    };
    if animated {
        let next = times.iter().copied().find(|k| kf.t.is_none_or(|t| *k > t + SAME));
        if small(ui, icons::CARET_RIGHT, next.is_some(), "Próximo keyframe") {
            kf.seek = next.map(|k| it.start + k);
        }
    }
    let (r, resp) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), Sense::click());
    let can = kf.t.is_some();
    let col = if here || animated { p.primary } else if resp.hovered() && can { p.text } else { p.text_muted.gamma_multiply(if can { 1.0 } else { 0.4 }) };
    diamond(ui.painter(), r.center(), 5.5, here.then_some(p.primary), col);
    let tip = match (can, here, animated) {
        (false, _, _) => "Keyframe: ponha o cursor sobre o clipe",
        (true, true, _) => "Tirar o keyframe deste instante",
        (true, false, true) => "Pôr um keyframe aqui (ou só mude o valor: ele é criado sozinho)",
        (true, false, false) => "Animar: põe um keyframe aqui com o valor atual",
    };
    let resp = resp.on_hover_text(tip);
    if can && resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        it.toggle_key(prop, kf.t.unwrap());
        changed = true;
    }
    if animated {
        let prev = times.iter().rev().copied().find(|k| kf.t.is_none_or(|t| *k < t - SAME));
        if small(ui, icons::CARET_LEFT, prev.is_some(), "Keyframe anterior") {
            kf.seek = prev.map(|k| it.start + k);
        }
    }
    changed
}

/// Nome curto da curva para menus.
fn ease_name(e: Ease) -> &'static str {
    preset_name(e).unwrap_or("Personalizada")
}

impl Editor {
    /// Contexto ◆ do item selecionado (cursor relativo, se estiver sobre ele).
    pub(super) fn kf_for(&self, it: &Item) -> Kf {
        let t = (self.playhead >= it.start && self.playhead <= it.end()).then(|| self.playhead - it.start);
        Kf { t, seek: None }
    }

    /// Ação "Keyframe": põe (ou tira) chaves no cursor em todas as
    /// propriedades animadas do item; sem nenhuma, começa por posição e tamanho
    /// (ou volume, num áudio).
    pub(super) fn toggle_keyframe(&mut self) {
        let Some(it) = self.single().cloned() else {
            self.notes.push((false, "Selecione um clipe para pôr keyframes".into()));
            return;
        };
        let Some(t) = self.kf_for(&it).t else {
            self.notes.push((false, "Ponha o cursor sobre o clipe".into()));
            return;
        };
        let mut props: Vec<Prop> = Prop::animatable_for(&it).into_iter().filter(|p| it.is_animated(*p)).collect();
        if props.is_empty() {
            props = if it.is_adjust() {
                vec![Prop::Opacity]
            } else if it.is_visual() {
                vec![Prop::X, Prop::Y, Prop::Scale]
            } else {
                vec![Prop::Volume]
            };
        }
        let any_here = props.iter().any(|p| it.channel(*p).is_some_and(|c| c.key_at(t).is_some()));
        let Some(x) = self.project.item_mut(it.id) else { return };
        for p in props {
            let has = x.channel(p).is_some_and(|c| c.key_at(t).is_some());
            if has == any_here {
                x.toggle_key(p, t);
            }
        }
    }

    /// Pula para o keyframe seguinte/anterior do item selecionado.
    pub(super) fn jump_key(&mut self, forward: bool) {
        let Some(it) = self.single() else { return };
        let rel = self.playhead - it.start;
        let times = it.key_times();
        let t = if forward { times.into_iter().find(|k| *k > rel + SAME / 2) } else { times.into_iter().rev().find(|k| *k < rel - SAME / 2) };
        if let Some(k) = t {
            let at = it.start + k;
            self.seek(at.clamp(it.start, it.end()));
        }
    }

    /// Seção "Keyframes" da aba Animar: uma linha por propriedade animada,
    /// com os losangos sobre a duração do clipe.
    pub(super) fn keyframes_panel(&mut self, ui: &mut egui::Ui, p: &theme::Palette, it: &mut Item) {
        let kf = self.kf_for(it);
        let animated: Vec<Prop> = Prop::animatable_for(it).into_iter().filter(|q| it.is_animated(*q)).collect();
        if animated.is_empty() {
            ui.label(
                RichText::new("Clique no ◆ ao lado de uma propriedade (abas Geral, Cor e Efeitos) para animá-la. Depois leve o cursor a outro ponto e mude o valor: um keyframe novo é criado e o FiMotion faz a passagem.")
                    .font(font(12.0))
                    .color(p.text_muted),
            );
            if kf.t.is_some() && it.is_visual() && widgets::button_small(ui, widgets::BtnKind::Tonal, Some(icons::KEYFRAME), "Animar posição e tamanho").clicked() {
                for q in [Prop::X, Prop::Y, Prop::Scale] {
                    it.toggle_key(q, kf.t.unwrap());
                }
            }
            return;
        }
        let dur = it.duration().max(1);
        let mut rows: Vec<(Option<Prop>, String)> = vec![(None, "Todas".into())];
        rows.extend(animated.iter().map(|q| (Some(*q), q.info().label.to_string())));
        let label_w = 86.0;
        let mut seek = None;
        for (row, name) in rows {
            let w = ui.available_width();
            let (rr, _) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::hover());
            let lane = Rect::from_min_max(Pos2::new(rr.left() + label_w, rr.top() + 2.0), Pos2::new(rr.right() - 6.0, rr.bottom() - 2.0));
            let painter = ui.painter_at(rr.expand(2.0));
            painter.text(
                Pos2::new(rr.left(), rr.center().y),
                Align2::LEFT_CENTER,
                &name,
                if row.is_none() { font_semibold(12.0) } else { font(12.0) },
                if row.is_none() { p.text } else { p.text_muted },
            );
            painter.rect_filled(lane, CornerRadius::same(5), p.surface_high);
            let x_of = |t: i64| lane.left() + 6.0 + (t.clamp(0, dur) as f32 / dur as f32) * (lane.width() - 12.0);
            let t_of = |x: f32| (((x - lane.left() - 6.0) / (lane.width() - 12.0)).clamp(0.0, 1.0) as f64 * dur as f64).round() as i64;
            // cursor
            if let Some(t) = kf.t {
                let x = x_of(t);
                painter.line_segment([Pos2::new(x, lane.top()), Pos2::new(x, lane.bottom())], Stroke::new(1.2_f32, p.primary.gamma_multiply(0.8)));
            }
            // clique na faixa: leva o cursor
            let lr = ui.interact(lane, ui.id().with(("kflane", it.id, name.as_str())), Sense::click());
            if lr.clicked() {
                if let Some(pos) = lr.interact_pointer_pos() {
                    seek = Some(it.start + t_of(pos.x));
                }
            }
            let times: Vec<(i64, Ease)> = match row {
                Some(q) => it.channel(q).map(|c| c.keys.iter().map(|k| (k.t, k.ease)).collect()).unwrap_or_default(),
                None => it.key_times().into_iter().map(|t| (t, it.ease_near(t).unwrap_or_default())).collect(),
            };
            // trechos entre chaves
            for w2 in times.windows(2) {
                let (a, b) = (x_of(w2[0].0), x_of(w2[1].0));
                let y = lane.center().y;
                let col = p.primary.gamma_multiply(0.45);
                if w2[0].1 == Ease::Hold {
                    painter.line_segment([Pos2::new(a, y), Pos2::new(b, y)], Stroke::new(1.0_f32, col.gamma_multiply(0.5)));
                } else {
                    painter.line_segment([Pos2::new(a, y), Pos2::new(b, y)], Stroke::new(2.0_f32, col));
                }
            }
            let n = times.len();
            for (i, (t, ease)) in times.iter().copied().enumerate() {
                let c = Pos2::new(x_of(t), lane.center().y);
                let hit = Rect::from_center_size(c, Vec2::new(12.0, 18.0));
                let resp = ui.interact(hit, ui.id().with(("kf", it.id, name.as_str(), i)), Sense::click_and_drag());
                let selected = self.kstate.sel.is_some_and(|(id, q, st)| id == it.id && q == row && (st - t).abs() <= SAME);
                let at_cursor = kf.t.is_some_and(|k| (k - t).abs() <= SAME);
                let fill = if selected { p.primary } else if at_cursor { p.primary.gamma_multiply(0.6) } else { p.surface };
                diamond(&painter, c, if resp.hovered() || selected { 6.0 } else { 5.0 }, Some(fill), p.primary);
                let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(format!(
                    "{} · curva: {}\nClique: ir até ele · arraste: mover · botão direito: curva e excluir",
                    super::fmt_time(it.start + t),
                    if i + 1 < n { ease_name(ease) } else { "—" }
                ));
                if resp.clicked() {
                    self.kstate.sel = Some((it.id, row, t));
                    seek = Some(it.start + t);
                }
                if resp.drag_started() {
                    self.kstate.drag = Some((it.id, row, t));
                    self.kstate.sel = Some((it.id, row, t));
                    self.pause();
                }
                if resp.dragged() {
                    if let (Some((id, q, cur)), Some(pos)) = (self.kstate.drag, ui.ctx().pointer_interact_pos()) {
                        if id == it.id && q == row {
                            let mut nt = t_of(pos.x);
                            // encaixa no cursor
                            if let Some(k) = kf.t {
                                if (x_of(k) - pos.x).abs() < 6.0 {
                                    nt = k;
                                }
                            }
                            // não passa por cima das vizinhas
                            let others: Vec<i64> = times.iter().map(|x| x.0).filter(|x| (x - cur).abs() > SAME).collect();
                            let lo = others.iter().copied().filter(|x| *x < cur).max().map(|x| x + SAME + 1).unwrap_or(i64::MIN / 4);
                            let hi = others.iter().copied().filter(|x| *x > cur).min().map(|x| x - SAME - 1).unwrap_or(i64::MAX / 4);
                            let nt = nt.clamp(lo, hi);
                            if nt != cur {
                                it.move_keys(cur, nt - cur, q);
                                self.kstate.drag = Some((id, q, nt));
                                self.kstate.sel = Some((id, q, nt));
                            }
                            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                        }
                    }
                }
                if resp.drag_stopped() {
                    self.kstate.drag = None;
                }
                resp.context_menu(|ui| {
                    ui.set_min_width(190.0);
                    if i + 1 < n {
                        ui.label(RichText::new("Curva até o próximo").font(font_semibold(12.0)).color(p.text_muted));
                        for (pname, e) in PRESETS {
                            let on = ease == e || preset_name(ease) == Some(pname);
                            let txt = if on { format!("✓ {pname}") } else { format!("   {pname}") };
                            if ui.button(txt).clicked() {
                                it.set_ease(t, e, row);
                                ui.close();
                            }
                        }
                        if ui.button(format!("{}  Editar a curva…", icons::KEYFRAME)).clicked() {
                            self.kstate.curve = Some((it.id, row, t));
                            ui.close();
                        }
                        ui.separator();
                    }
                    if ui.button(format!("{}  Excluir", icons::TRASH)).clicked() {
                        it.remove_keys(t, row);
                        self.kstate.sel = None;
                        ui.close();
                    }
                });
            }
        }
        if let Some(t) = seek {
            self.pause();
            self.seek(t);
        }
        ui.label(RichText::new("Alt + K põe/tira keyframes no cursor; Alt + ← → pulam entre eles.").font(font(11.5)).color(p.text_muted));
    }

    /// Janela do editor de curvas (bezier entre duas chaves).
    pub(super) fn curve_window(&mut self, ctx: &egui::Context) {
        let Some((id, prop, t)) = self.kstate.curve else { return };
        let Some(it) = self.project.item(id).cloned() else {
            self.kstate.curve = None;
            return;
        };
        let cur = match prop {
            Some(q) => it.channel(q).and_then(|c| c.key_at(t).map(|i| c.keys[i].ease)),
            None => it.ease_near(t),
        };
        let Some(cur) = cur else {
            self.kstate.curve = None;
            return;
        };
        let p = theme::palette(ctx);
        let mut open = true;
        let mut next = cur;
        egui::Window::new("Curva do keyframe")
            .id(egui::Id::new("kf_curve"))
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .frame(widgets::dialog_frame(&p))
            .default_pos(ctx.content_rect().center() - Vec2::new(150.0, 170.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(widgets::title("Curva do keyframe", 18.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::icon_button(ui, icons::X, "Fechar").clicked() {
                            open = false;
                        }
                    });
                });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    open = false;
                }
                ui.label(
                    RichText::new(format!(
                        "{} · {} até o próximo keyframe",
                        prop.map(|q| q.info().label).unwrap_or("Todas as propriedades"),
                        super::fmt_time(it.start + t)
                    ))
                    .font(font(12.0))
                    .color(p.text_muted),
                );
                let (rr, _) = ui.allocate_exact_size(Vec2::new(280.0, 220.0), Sense::hover());
                let painter = ui.painter_at(rr);
                painter.rect_filled(rr, CornerRadius::same(10), p.surface_high);
                let box_ = rr.shrink2(Vec2::new(24.0, 18.0));
                // y de −0,5 a 1,5 (deixa ver o "passar do alvo")
                let to = |x: f32, y: f32| Pos2::new(box_.left() + x * box_.width(), box_.bottom() - (y + 0.5) / 2.0 * box_.height());
                let from = |q: Pos2| ((q.x - box_.left()) / box_.width(), (box_.bottom() - q.y) / box_.height() * 2.0 - 0.5);
                for y in [0.0, 1.0] {
                    painter.line_segment([to(0.0, y), to(1.0, y)], Stroke::new(1.0_f32, p.outline));
                }
                painter.text(to(0.0, 1.0) + Vec2::new(-4.0, 0.0), Align2::RIGHT_CENTER, "B", font(10.5), p.text_muted);
                painter.text(to(0.0, 0.0) + Vec2::new(-4.0, 0.0), Align2::RIGHT_CENTER, "A", font(10.5), p.text_muted);
                if next == Ease::Hold {
                    painter.line_segment([to(0.0, 0.0), to(1.0, 0.0)], Stroke::new(2.5_f32, p.primary));
                    painter.line_segment([to(1.0, 0.0), to(1.0, 1.0)], Stroke::new(2.5_f32, p.primary));
                } else {
                    let pts: Vec<Pos2> = (0..=64).map(|i| i as f32 / 64.0).map(|u| to(u, next.apply(u))).collect();
                    painter.add(egui::Shape::line(pts, Stroke::new(2.5_f32, p.primary)));
                    let h = next.handles();
                    let (a, b) = (to(h[0], h[1]), to(h[2], h[3]));
                    painter.line_segment([to(0.0, 0.0), a], Stroke::new(1.0_f32, p.text_muted));
                    painter.line_segment([to(1.0, 1.0), b], Stroke::new(1.0_f32, p.text_muted));
                    for (k, c) in [(0usize, a), (1, b)] {
                        let resp = ui.interact(Rect::from_center_size(c, Vec2::splat(16.0)), ui.id().with(("h", k)), Sense::drag());
                        let hot = resp.hovered() || resp.dragged();
                        painter.circle(c, if hot { 7.0 } else { 5.5 }, p.surface, Stroke::new(2.0_f32, p.primary));
                        if resp.dragged() {
                            if let Some(pos) = ui.ctx().pointer_interact_pos() {
                                let (x, y) = from(pos);
                                let mut hh = h;
                                hh[k * 2] = x.clamp(0.0, 1.0);
                                hh[k * 2 + 1] = y.clamp(-0.5, 1.5);
                                next = Ease::Bezier(hh);
                            }
                        }
                        resp.on_hover_cursor(CursorIcon::Grab);
                    }
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    for (name, e) in PRESETS {
                        let on = preset_name(next) == Some(name);
                        if ui.selectable_label(on, name).clicked() {
                            next = e;
                        }
                    }
                });
                ui.add_space(4.0);
                ui.label(RichText::new("Arraste as bolinhas para mudar a aceleração.").font(font(11.5)).color(p.text_muted));
            });
        if next != cur {
            if let Some(x) = self.project.item_mut(id) {
                x.set_ease(t, next, prop);
            }
        }
        if !open {
            self.kstate.curve = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use filume_core::vedit::project::ItemKind;
    use filume_core::vedit::SEC;

    #[test]
    fn key_time_helpers() {
        let mut it = Item::new(1, 2 * SEC, ItemKind::Image { asset: 1, duration: 4 * SEC });
        it.toggle_key(Prop::X, 0);
        it.set_value(Prop::X, SEC, 0.5);
        assert_eq!(it.key_times(), vec![0, SEC]);
        assert_eq!(ease_name(Ease::Linear), "Linear");
        assert_eq!(ease_name(Ease::Bezier([0.1, 0.2, 0.3, 0.4])), "Personalizada");
    }
}
