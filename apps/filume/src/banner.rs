//! Banners ilustrados dos cartões de app da central.
//!
//! Tudo é desenhado com o painter (sem imagens): fundo em degradê, formas
//! decorativas e uma pequena cena por app. Ao passar o mouse, a cena se
//! anima — as folhas do FiPDF se abrem, o sol do FiIMG nasce, o FiPlay toca,
//! a agulha do FiMotion corre a linha do tempo, o FiTo transforma um
//! arquivo no outro.

use egui::{pos2, vec2, Color32, CornerRadius, Mesh, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use filume_ui::theme::{self, font};
use std::f32::consts::{PI, TAU};

/// Estado da animação de foco de um cartão.
#[derive(Clone, Copy)]
pub struct Anim {
    /// 0..1, suavizado (entra e sai com o mouse).
    pub h: f32,
    /// Segundos desde que o mouse entrou (congela quando ele sai).
    pub t: f32,
    /// Movimento contínuo ligado (Opções › Animações expressivas).
    pub motion: bool,
}

/// Relógio do foco: guarda quando o mouse entrou em cada cartão.
#[derive(Clone, Copy, Default)]
struct Clock {
    start: f64,
    frozen: f32,
    on: bool,
}

impl Anim {
    pub fn read(ctx: &egui::Context, id: egui::Id, hovered: bool) -> Anim {
        let motion = theme::prefs().motion;
        let h = ctx.animate_bool_with_time(id.with("banner-h"), hovered, if motion { 0.35 } else { 0.12 });
        let now = ctx.input(|i| i.time);
        let key = id.with("banner-clock");
        let mut c: Clock = ctx.data(|d| d.get_temp(key)).unwrap_or_default();
        if hovered && !c.on {
            c.start = now;
            c.on = true;
        } else if !hovered && c.on {
            c.frozen = (now - c.start) as f32;
            c.on = false;
        }
        let t = if c.on { (now - c.start) as f32 } else { c.frozen };
        ctx.data_mut(|d| d.insert_temp(key, c));
        if hovered && motion {
            ctx.request_repaint();
        }
        Anim { h: smooth(h), t, motion }
    }
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Passa um pouco do fim e volta (para "estourar" um selo).
fn back_out(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0) - 1.0;
    1.0 + 2.70158 * x * x * x + 1.70158 * x * x
}

/// Vai e volta entre 0 e 1.
fn tri(x: f32) -> f32 {
    1.0 - (2.0 * x.rem_euclid(1.0) - 1.0).abs()
}

fn rot(v: Vec2, a: f32) -> Vec2 {
    let (s, c) = a.sin_cos();
    vec2(v.x * c - v.y * s, v.x * s + v.y * c)
}

/// Contorno de um retângulo arredondado, girado em torno do centro.
fn rrect_pts(c: Pos2, size: Vec2, r: f32, a: f32) -> Vec<Pos2> {
    let (hw, hh) = (size.x / 2.0, size.y / 2.0);
    let r = r.min(hw).min(hh);
    let corners = [
        (vec2(hw - r, -(hh - r)), -PI / 2.0),
        (vec2(hw - r, hh - r), 0.0),
        (vec2(-(hw - r), hh - r), PI / 2.0),
        (vec2(-(hw - r), -(hh - r)), PI),
    ];
    let mut out = Vec::with_capacity(24);
    for (k, a0) in corners {
        for i in 0..=5 {
            let ang = a0 + (i as f32 / 5.0) * PI / 2.0;
            out.push(c + rot(k + vec2(ang.cos(), ang.sin()) * r, a));
        }
    }
    out
}

/// Retângulo arredondado (girado ou não) com sombra suave.
fn card(painter: &Painter, c: Pos2, size: Vec2, r: f32, a: f32, fill: Color32, shadow: Color32, lift: f32) {
    if shadow.a() > 0 {
        let off = vec2(0.0, 2.0 + lift * 3.0);
        painter.add(Shape::convex_polygon(rrect_pts(c + off * 1.6, size + Vec2::splat(4.0 + lift * 2.0), r + 2.0, a), shadow.gamma_multiply(0.45), Stroke::NONE));
        painter.add(Shape::convex_polygon(rrect_pts(c + off, size, r, a), shadow, Stroke::NONE));
    }
    painter.add(Shape::convex_polygon(rrect_pts(c, size, r, a), fill, Stroke::NONE));
}

/// Contorno do banner: cantos de cima arredondados, de baixo retos.
fn top_rounded(r: Rect, rad: f32) -> Vec<Pos2> {
    let mut out = Vec::new();
    for (cx, a0) in [(r.left() + rad, PI), (r.right() - rad, PI * 1.5)] {
        for i in 0..=6 {
            let ang = a0 + (i as f32 / 6.0) * PI / 2.0;
            out.push(pos2(cx + ang.cos() * rad, r.top() + rad + ang.sin() * rad));
        }
    }
    out.push(r.right_bottom());
    out.push(r.left_bottom());
    out
}

/// Polígono convexo pintado com degradê (cor calculada por ponto).
fn gradient(painter: &Painter, pts: &[Pos2], color: impl Fn(Pos2) -> Color32) {
    let mut mesh = Mesh::default();
    let c = pts.iter().fold(Vec2::ZERO, |acc, p| acc + p.to_vec2()) / pts.len() as f32;
    let c = c.to_pos2();
    mesh.colored_vertex(c, color(c));
    for p in pts {
        mesh.colored_vertex(*p, color(*p));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    painter.add(Shape::mesh(mesh));
}

struct Ink {
    base: Color32,
    paper: Color32,
    ink: Color32,
    soft: Color32,
    line: Color32,
    shadow: Color32,
    dark: bool,
}

pub fn paint(painter: &Painter, r: Rect, id: &str, icon: &str, accent: Color32, p: &theme::Palette, dim: bool, a: Anim) {
    let k = if dim { 0.45 } else { 1.0 };
    let e = a.h;
    // movimento contínuo só com as animações expressivas ligadas
    let m = if a.motion { e } else { 0.0 };
    let t = a.t;

    let base = theme::mix(p.bg, p.surface_high, 0.55);
    // fundo: degradê diagonal, mais vivo no canto de cima à esquerda
    let g0 = theme::mix(base, accent, (0.34 + 0.08 * e) * k);
    let g1 = theme::mix(base, accent, 0.10 * k);
    painter.rect_filled(r, CornerRadius { nw: 19, ne: 19, sw: 0, se: 0 }, g1);
    let (w, hgt) = (r.width().max(1.0), r.height().max(1.0));
    gradient(painter, &top_rounded(r.shrink(0.6), 18.4), |q| {
        let f = ((q.x - r.left()) / w * 0.55 + (q.y - r.top()) / hgt * 0.45).clamp(0.0, 1.0);
        theme::mix(g0, g1, f)
    });

    let painter = painter.with_clip_rect(r);
    let painter = &painter;
    let c = r.center();

    // formas decorativas (com leve paralaxe no foco)
    let deco = accent.gamma_multiply(0.16 * k);
    painter.circle_filled(pos2(r.right() - 26.0 - 8.0 * e, c.y + 26.0), 54.0, deco);
    painter.circle_filled(pos2(r.left() + 30.0 + 4.0 * e, r.top() + 34.0), 11.0, accent.gamma_multiply(0.20 * k));
    let dots = (if p.dark { Color32::WHITE } else { accent }).gamma_multiply(0.22 * k);
    for i in 0..4 {
        for j in 0..3 {
            let d = pos2(r.left() + 18.0 + i as f32 * 9.0 + 3.0 * e, r.bottom() - 34.0 + j as f32 * 9.0);
            painter.circle_filled(d, 1.4, dots);
        }
    }

    let paper = if p.dark { theme::mix(p.surface_highest, Color32::WHITE, 0.32) } else { Color32::WHITE };
    let ink = if p.dark { theme::mix(accent, Color32::WHITE, 0.12) } else { accent };
    let ink = theme::mix(base, ink, if dim { 0.5 } else { 1.0 });
    let paper = theme::mix(base, paper, if dim { 0.55 } else { 1.0 });
    let col = Ink {
        base,
        paper,
        ink,
        soft: theme::mix(paper, accent, 0.30 * k),
        line: theme::mix(paper, accent, 0.18 * k),
        shadow: Color32::from_black_alpha(((if p.dark { 70.0 } else { 26.0 }) * k) as u8),
        dark: p.dark,
    };

    match id {
        "filume.pdf" => pdf(painter, c, &col, e, m, t),
        "filume.image" => image(painter, c, &col, e, m, t),
        "filume.video" => video(painter, c, &col, e, m, t),
        "filume.motion" => motion(painter, c, &col, e, m, t),
        "filume.convert" => convert(painter, c, &col, e, m, t),
        "filume.text" => text(painter, c, &col, e, m, t),
        _ => planned(painter, c, icon, &col, e, m, t),
    }
}

/// FiPDF: três folhas que se abrem em leque; a da frente sobe, um marca-texto
/// passa na linha e um selo de "pronto" aparece.
fn pdf(pt: &Painter, c: Pos2, k: &Ink, e: f32, m: f32, t: f32) {
    let size = vec2(54.0, 70.0);
    let back = theme::mix(k.paper, k.base, 0.28);
    card(pt, c + vec2(-20.0 - 16.0 * e, 6.0), size, 7.0, -0.13 - 0.12 * e, back, k.shadow, 0.0);
    card(pt, c + vec2(20.0 + 16.0 * e, 6.0), size, 7.0, 0.11 + 0.12 * e, back, k.shadow, 0.0);
    let f = c + vec2(0.0, 2.0 - 5.0 * e);
    card(pt, f, size, 7.0, 0.0, k.paper, k.shadow, e);
    let page = Rect::from_center_size(f, size);
    // dobra no canto
    let fold = 12.0;
    pt.add(Shape::convex_polygon(
        vec![page.right_top() + vec2(-fold, 0.0), page.right_top() + vec2(0.0, fold), page.right_top() + vec2(-fold, fold)],
        k.soft,
        Stroke::NONE,
    ));
    // título e linhas
    pt.rect_filled(Rect::from_min_size(page.min + vec2(8.0, 9.0), vec2(20.0, 6.0)), CornerRadius::same(3), k.ink);
    let widths = [36.0, 38.0, 30.0, 22.0];
    for (i, lw) in widths.iter().enumerate() {
        let y = page.top() + 24.0 + i as f32 * 9.0;
        pt.rect_filled(Rect::from_min_size(pos2(page.left() + 8.0, y), vec2(*lw, 3.5)), CornerRadius::same(2), k.line);
    }
    // marca-texto correndo na segunda linha
    let hl = (t * 1.6 - 0.15).clamp(0.0, 1.0) * m;
    if hl > 0.0 {
        let y = page.top() + 24.0 + 9.0 - 2.5;
        pt.rect_filled(Rect::from_min_size(pos2(page.left() + 6.0, y), vec2(42.0 * hl, 8.5)), CornerRadius::same(3), k.ink.gamma_multiply(0.30));
    }
    // selo de pronto
    let s = back_out(((t - 0.35) * 3.0).clamp(0.0, 1.0)) * e;
    if s > 0.01 {
        let sc = page.right_bottom() + vec2(-6.0, -6.0);
        pt.circle_filled(sc + vec2(0.0, 1.5), 11.0 * s, k.shadow);
        pt.circle_filled(sc, 11.0 * s, k.ink);
        let w = Stroke::new(2.2 * s.min(1.0), k.paper);
        pt.line_segment([sc + vec2(-4.5, 0.0) * s, sc + vec2(-1.2, 3.2) * s], w);
        pt.line_segment([sc + vec2(-1.2, 3.2) * s, sc + vec2(4.8, -3.4) * s], w);
    }
}

/// FiIMG: fotos em leque; na da frente o sol nasce, as montanhas se mexem
/// em paralaxe e um brilho atravessa a foto.
fn image(pt: &Painter, c: Pos2, k: &Ink, e: f32, m: f32, t: f32) {
    let back = theme::mix(k.paper, k.base, 0.25);
    card(pt, c + vec2(-24.0 - 12.0 * e, 4.0), vec2(70.0, 56.0), 7.0, -0.16 - 0.10 * e, back, k.shadow, 0.0);
    card(pt, c + vec2(26.0 + 12.0 * e, 6.0), vec2(66.0, 52.0), 7.0, 0.13 + 0.10 * e, back, k.shadow, 0.0);
    // foto da frente (moldura de revelação, mais larga embaixo)
    let f = c + vec2(0.0, 2.0 - 5.0 * e);
    let size = vec2(92.0, 74.0);
    card(pt, f, size, 8.0, 0.0, k.paper, k.shadow, e);
    let frame = Rect::from_center_size(f, size);
    let inner = Rect::from_min_max(frame.min + vec2(6.0, 6.0), frame.max - vec2(6.0, 14.0));
    let sky_top = theme::mix(k.ink, Color32::WHITE, if k.dark { 0.25 } else { 0.55 });
    let sky_bot = theme::mix(k.ink, Color32::WHITE, if k.dark { 0.05 } else { 0.25 });
    let clip = pt.with_clip_rect(inner);
    gradient(&clip, &rrect_pts(inner.center(), inner.size(), 4.0, 0.0), |q| {
        theme::mix(sky_top, sky_bot, ((q.y - inner.top()) / inner.height()).clamp(0.0, 1.0))
    });
    // sol
    let sun_c = inner.right_top() + vec2(-15.0, 15.0 - 5.0 * e + (t * 2.2).sin() * 1.2 * m);
    let sun = Color32::from_rgb(255, 206, 96);
    clip.circle_filled(sun_c, 9.0 + 5.0 * e, sun.gamma_multiply(0.25 * e));
    clip.circle_filled(sun_c, 6.5, sun);
    // montanhas (a de trás e a da frente andam em sentidos opostos)
    let bl = inner.left_bottom();
    let px = 4.0 * e;
    let far = theme::mix(k.ink, Color32::WHITE, 0.35);
    clip.add(Shape::convex_polygon(vec![bl + vec2(28.0 + px, 0.0), bl + vec2(56.0 + px, -30.0), bl + vec2(90.0 + px, 0.0)], far, Stroke::NONE));
    clip.add(Shape::convex_polygon(vec![bl + vec2(-6.0 - px, 0.0), bl + vec2(24.0 - px, -34.0), bl + vec2(56.0 - px, 0.0)], k.ink, Stroke::NONE));
    // brilho que atravessa uma vez
    let sweep = (t / 0.8).clamp(0.0, 1.0);
    if m > 0.0 && sweep < 1.0 {
        let x = inner.left() - 30.0 + (inner.width() + 60.0) * sweep;
        let band = vec![pos2(x, inner.top()), pos2(x + 14.0, inner.top()), pos2(x - 6.0, inner.bottom()), pos2(x - 20.0, inner.bottom())];
        clip.add(Shape::convex_polygon(band, Color32::WHITE.gamma_multiply(0.35 * m), Stroke::NONE));
    }
}

/// FiPlay: a tela cresce um pouco, o botão pulsa, o equalizador dança e a
/// barra de progresso anda.
fn video(pt: &Painter, c: Pos2, k: &Ink, e: f32, m: f32, t: f32) {
    let s = 1.0 + 0.05 * e;
    let size = vec2(132.0, 72.0) * s;
    let f = c + vec2(0.0, -6.0 - 2.0 * e);
    let screen_top = theme::mix(k.ink, Color32::BLACK, 0.30);
    let screen_bot = theme::mix(k.ink, Color32::BLACK, 0.55);
    card(pt, f, size, 11.0, 0.0, screen_bot, k.shadow, e);
    let rect = Rect::from_center_size(f, size);
    gradient(pt, &rrect_pts(f, size - Vec2::splat(1.0), 10.5, 0.0), |q| {
        theme::mix(screen_top, screen_bot, ((q.y - rect.top()) / rect.height()).clamp(0.0, 1.0))
    });
    // ondas de som
    let bars = 5;
    for i in 0..bars {
        let base_h = [6.0, 11.0, 8.0, 13.0, 7.0][i];
        let hh = base_h + (t * 7.0 + i as f32 * 1.3).sin().abs() * 9.0 * m;
        let x = rect.left() + 12.0 + i as f32 * 6.0;
        pt.rect_filled(Rect::from_min_max(pos2(x, rect.bottom() - 10.0 - hh), pos2(x + 3.5, rect.bottom() - 10.0)), CornerRadius::same(2), Color32::WHITE.gamma_multiply(0.35));
    }
    // botão de play com anel pulsante
    let pc = rect.center();
    let ring = (t * 1.1).rem_euclid(1.0);
    if m > 0.0 {
        pt.circle_stroke(pc, 17.0 + ring * 16.0, Stroke::new(2.0_f32, Color32::WHITE.gamma_multiply((1.0 - ring) * 0.55 * m)));
    }
    let pr = 16.0 + 2.0 * e;
    pt.circle_filled(pc + vec2(0.0, 1.5), pr, Color32::from_black_alpha(50));
    pt.circle_filled(pc, pr, k.paper);
    let tri_pts = vec![pc + vec2(-4.5, -7.5), pc + vec2(8.0, 0.0), pc + vec2(-4.5, 7.5)];
    pt.add(Shape::convex_polygon(tri_pts, k.ink, Stroke::NONE));
    // barra de progresso
    let y = rect.bottom() + 12.0;
    let (x0, x1) = (rect.left() + 4.0, rect.right() - 4.0);
    pt.line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(4.0_f32, k.soft));
    let prog = 0.32 + 0.6 * tri(t * 0.12) * m;
    let xp = x0 + (x1 - x0) * prog;
    pt.line_segment([pos2(x0, y), pos2(xp, y)], Stroke::new(4.0_f32, k.ink));
    pt.circle_filled(pos2(xp, y), 5.0 + 1.0 * e, k.paper);
    pt.circle_stroke(pos2(xp, y), 5.0 + 1.0 * e, Stroke::new(1.5_f32, k.ink));
}

/// FiMotion: linha do tempo com régua, clipes e quadros-chave; no foco a
/// agulha corre de um lado a outro e o clipe sob ela acende.
fn motion(pt: &Painter, c: Pos2, k: &Ink, e: f32, m: f32, t: f32) {
    let size = vec2(168.0, 82.0);
    let f = c + vec2(0.0, 2.0 - 4.0 * e);
    let panel = theme::mix(k.paper, k.base, if k.dark { 0.25 } else { 0.08 });
    card(pt, f, size, 10.0, 0.0, panel, k.shadow, e);
    let rect = Rect::from_center_size(f, size);
    // régua
    for i in 0..15 {
        let x = rect.left() + 12.0 + i as f32 * 10.4;
        let hh = if i % 5 == 0 { 6.0 } else { 3.0 };
        pt.line_segment([pos2(x, rect.top() + 8.0), pos2(x, rect.top() + 8.0 + hh)], Stroke::new(1.0_f32, k.soft));
    }
    let x0 = rect.left() + 10.0;
    let w = rect.width() - 20.0;
    let head = 0.34 + 0.56 * tri(t * 0.22) * m;
    let hx = x0 + w * head;
    let rows: [&[(f32, f32)]; 3] = [&[(0.0, 0.40), (0.44, 0.92)], &[(0.10, 0.55), (0.60, 1.0)], &[(0.0, 0.30), (0.34, 0.72)]];
    for (i, row) in rows.iter().enumerate() {
        let y = rect.top() + 22.0 + i as f32 * 18.0;
        // os clipes deslizam um pouco para os lados, em sentidos alternados
        let slide = (t * 1.4 + i as f32).sin() * 3.0 * m * if i % 2 == 0 { 1.0 } else { -1.0 };
        for (a, b) in row.iter() {
            let clip = Rect::from_min_max(pos2(x0 + a * w + slide, y), pos2(x0 + b * w - 3.0 + slide, y + 13.0));
            let on = clip.x_range().contains(hx) && m > 0.0;
            let base_col = match i {
                0 => k.ink,
                1 => theme::mix(k.ink, k.paper, 0.40),
                _ => theme::mix(k.ink, k.paper, 0.70),
            };
            let col = if on { theme::mix(base_col, Color32::WHITE, 0.22 * m) } else { base_col };
            pt.rect_filled(clip, CornerRadius::same(4), col);
            if i == 0 {
                // quadros-chave
                for kx in [0.3_f32, 0.7] {
                    let d = pos2(clip.left() + clip.width() * kx, clip.center().y);
                    let s = 3.2;
                    pt.add(Shape::convex_polygon(vec![d + vec2(0.0, -s), d + vec2(s, 0.0), d + vec2(0.0, s), d + vec2(-s, 0.0)], k.paper, Stroke::NONE));
                }
            }
        }
    }
    // agulha
    let red = theme::mix(Color32::from_rgb(235, 80, 80), k.ink, 0.25);
    pt.line_segment([pos2(hx, rect.top() + 6.0), pos2(hx, rect.bottom() - 6.0)], Stroke::new(2.0_f32, red));
    pt.add(Shape::convex_polygon(
        vec![pos2(hx - 5.0, rect.top() + 4.0), pos2(hx + 5.0, rect.top() + 4.0), pos2(hx + 5.0, rect.top() + 10.0), pos2(hx, rect.top() + 14.0), pos2(hx - 5.0, rect.top() + 10.0)],
        red,
        Stroke::NONE,
    ));
}

/// FiTo: um documento vira outro formato; no foco as setas dão lugar
/// a partículas que levam o conteúdo de um arquivo ao outro.
fn convert(pt: &Painter, c: Pos2, k: &Ink, e: f32, m: f32, t: f32) {
    let size = vec2(48.0, 62.0);
    let a_c = c + vec2(-50.0 - 6.0 * e, 0.0);
    let b_c = c + vec2(50.0 + 6.0 * e, 0.0);
    // arquivo de origem
    card(pt, a_c + vec2(0.0, -2.0 * e), size, 7.0, -0.06 * e, k.paper, k.shadow, e);
    let a = Rect::from_center_size(a_c + vec2(0.0, -2.0 * e), size);
    pt.add(Shape::convex_polygon(vec![a.right_top() + vec2(-11.0, 0.0), a.right_top() + vec2(0.0, 11.0), a.right_top() + vec2(-11.0, 11.0)], k.soft, Stroke::NONE));
    for j in 0..4 {
        let y = a.top() + 16.0 + j as f32 * 9.0;
        let lw = if j == 3 { 18.0 } else { 30.0 };
        pt.rect_filled(Rect::from_min_size(pos2(a.left() + 8.0, y), vec2(lw, 3.5)), CornerRadius::same(2), k.line);
    }
    // arquivo de destino (com "pulo" a cada partícula que chega)
    let beat = if m > 0.0 { ((t * 1.2).rem_euclid(1.0 / 3.0) * 3.0 * PI).sin().max(0.0) * 0.05 * m } else { 0.0 };
    let bs = size * (1.0 + beat);
    card(pt, b_c + vec2(0.0, -2.0 * e), bs, 7.0, 0.06 * e, k.ink, k.shadow, e);
    let b = Rect::from_center_size(b_c + vec2(0.0, -2.0 * e), bs);
    pt.circle_filled(b.center() + vec2(0.0, -8.0), 8.0, k.paper.gamma_multiply(0.9));
    pt.rect_filled(Rect::from_center_size(b.center() + vec2(0.0, 13.0), vec2(26.0, 5.0)), CornerRadius::same(2), k.paper.gamma_multiply(0.9));
    pt.rect_filled(Rect::from_center_size(b.center() + vec2(0.0, 21.0), vec2(18.0, 4.0)), CornerRadius::same(2), k.paper.gamma_multiply(0.6));

    let (x0, x1) = (a.right() + 8.0, b.left() - 8.0);
    // setas (somem no foco)
    let arrows = 1.0 - m;
    if arrows > 0.01 {
        let col = k.ink.gamma_multiply(arrows);
        for (dy, dir) in [(-7.0_f32, 1.0_f32), (7.0, -1.0)] {
            let y = c.y + dy;
            let (sx, ex) = (c.x - 13.0, c.x + 13.0);
            let st = Stroke::new(3.0_f32, col);
            pt.line_segment([pos2(sx, y), pos2(ex, y)], st);
            let tip = if dir > 0.0 { ex } else { sx };
            pt.line_segment([pos2(tip, y), pos2(tip - 6.0 * dir, y - 5.0)], st);
            pt.line_segment([pos2(tip, y), pos2(tip - 6.0 * dir, y + 5.0)], st);
        }
    }
    // partículas em arco do arquivo A ao B
    if m > 0.0 {
        for i in 0..3 {
            let u = (t * 1.2 + i as f32 / 3.0).rem_euclid(1.0);
            let x = x0 + (x1 - x0) * u;
            let y = c.y - (u * PI).sin() * 16.0;
            let fade = (u * PI).sin();
            let col = theme::mix(k.soft, k.ink, 0.45 + 0.55 * u);
            let fade = fade.sqrt();
            pt.circle_filled(pos2(x, y), 11.0, col.gamma_multiply(0.22 * fade * m));
            pt.circle_filled(pos2(x, y), 5.5, col.gamma_multiply(fade * m));
        }
    }
}

/// FiTXT: uma página com números de linha; no foco o texto é escrito.
fn text(pt: &Painter, c: Pos2, k: &Ink, e: f32, m: f32, t: f32) {
    let size = vec2(118.0, 74.0);
    let f = c + vec2(0.0, -3.0 * e);
    card(pt, f, size, 10.0, 0.0, k.paper, k.shadow, e);
    let r = Rect::from_center_size(f, size);
    let lines = [70.0, 86.0, 48.0, 62.0];
    // no foco, as linhas são escritas de novo, uma depois da outra
    let total: f32 = lines.iter().sum::<f32>() + 90.0;
    let pen = if m > 0.0 { (t * 95.0).rem_euclid(total) } else { total };
    let (mut done, mut caret) = (0.0, None);
    for (j, w) in lines.into_iter().enumerate() {
        let y = r.top() + 14.0 + j as f32 * 13.0;
        pt.circle_filled(pos2(r.left() + 11.0, y + 2.5), 2.0, k.line);
        let x = r.left() + 19.0;
        let on = (pen - done).clamp(0.0, w);
        pt.rect_filled(Rect::from_min_size(pos2(x, y), vec2(w, 5.0)), CornerRadius::same(2), k.line.gamma_multiply(if m > 0.0 { 0.45 } else { 1.0 }));
        let ink = if j == 0 { k.ink } else { theme::mix(k.soft, k.ink, 0.35) };
        if on > 0.0 {
            pt.rect_filled(Rect::from_min_size(pos2(x, y), vec2(on, 5.0)), CornerRadius::same(2), ink);
        }
        if on > 0.0 || j == 0 {
            caret = Some(pos2(x + on + 3.0, y + 2.5));
        }
        done += w;
    }
    if let Some(p) = caret {
        if m == 0.0 || pen < total - 90.0 || (t * 2.0).fract() < 0.55 {
            pt.vline(p.x, (p.y - 6.0)..=(p.y + 6.0), Stroke::new(2.0_f32, k.ink));
        }
    }
}

/// Apps a caminho: ícone apagado num ladrilho, com anéis que pulsam no foco.
fn planned(pt: &Painter, c: Pos2, icon: &str, k: &Ink, e: f32, m: f32, t: f32) {
    let f = c + vec2(0.0, -3.0 * e + (t * 2.0).sin() * 2.0 * m);
    for i in 0..2 {
        let u = (t * 0.7 + i as f32 * 0.5).rem_euclid(1.0);
        let rr = 34.0 + u * 30.0 * m;
        pt.circle_stroke(c, rr, Stroke::new(1.5_f32, k.soft.gamma_multiply(if m > 0.0 { 1.0 - u } else { 0.6 })));
    }
    card(pt, f, Vec2::splat(56.0), 16.0, 0.0, theme::mix(k.paper, k.base, 0.35), k.shadow, e);
    pt.text(f, egui::Align2::CENTER_CENTER, icon, font(28.0), theme::mix(k.soft, k.ink, 0.6));
    // pequenas "faíscas" de algo chegando
    if m > 0.0 {
        for i in 0..3 {
            let ang = TAU * (i as f32 / 3.0) + t * 0.8;
            let d = f + vec2(ang.cos(), ang.sin()) * 42.0;
            pt.circle_filled(d, 2.5, k.ink.gamma_multiply(0.6 * m));
        }
    }
}
