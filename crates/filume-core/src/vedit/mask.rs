//! Máscaras de camada: formas prontas (retângulo, elipse, losango, estrela,
//! coração, faixas de cinema, divisão) e máscara livre (caminho bezier), com
//! suavizar (*feather*), expandir e inverter.
//!
//! A máscara vive no espaço da camada: posição e tamanho são frações da
//! caixa do item, então ela acompanha o item quando ele anda, cresce ou gira.
//! A cobertura vem de uma distância com sinal (SDF), como no OpenCut, o que
//! dá borda suave do mesmo tamanho em qualquer resolução.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum MaskKind {
    Rect,
    Ellipse,
    Diamond,
    Star,
    Heart,
    /// Faixa horizontal (o resto some), como as barras de cinema.
    Cinema,
    /// Metade da imagem, cortada por uma linha que pode girar.
    Split,
    /// Caminho livre (pontos com curva bezier automática).
    Free,
}

impl MaskKind {
    pub const ALL: [MaskKind; 8] =
        [MaskKind::Rect, MaskKind::Ellipse, MaskKind::Diamond, MaskKind::Star, MaskKind::Heart, MaskKind::Cinema, MaskKind::Split, MaskKind::Free];
    pub fn name(self) -> &'static str {
        match self {
            MaskKind::Rect => "Retângulo",
            MaskKind::Ellipse => "Elipse",
            MaskKind::Diamond => "Losango",
            MaskKind::Star => "Estrela",
            MaskKind::Heart => "Coração",
            MaskKind::Cinema => "Cinema",
            MaskKind::Split => "Divisão",
            MaskKind::Free => "Livre",
        }
    }
    /// Usa largura/altura (a divisão não tem tamanho; o cinema só tem altura).
    pub fn has_width(self) -> bool {
        !matches!(self, MaskKind::Split | MaskKind::Cinema)
    }
    pub fn has_height(self) -> bool {
        !matches!(self, MaskKind::Split)
    }
}

/// Ponto da máscara livre, nas coordenadas da caixa da máscara (−0,5..0,5).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct MaskPt {
    pub x: f32,
    pub y: f32,
    /// Curva suave passando pelo ponto (senão, canto).
    #[serde(default)]
    pub smooth: bool,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Mask {
    pub kind: MaskKind,
    /// Centro, em frações da caixa do item (0 = meio, ±0,5 = bordas).
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    /// Tamanho, em frações da caixa do item.
    pub w: f32,
    pub h: f32,
    /// Graus, horário.
    #[serde(default)]
    pub rotation: f32,
    /// Arredondar os cantos do retângulo (0..1).
    #[serde(default)]
    pub round: f32,
    /// Suavizar a borda (0..1; 1 = 20% do lado menor do item).
    #[serde(default)]
    pub feather: f32,
    /// Expandir (+) ou encolher (−) a borda (fração do lado menor do item).
    #[serde(default)]
    pub expand: f32,
    #[serde(default)]
    pub invert: bool,
    /// Pontos da máscara livre.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<MaskPt>,
}

impl Mask {
    pub fn new(kind: MaskKind) -> Mask {
        let (w, h) = match kind {
            MaskKind::Cinema => (1.0, 0.75),
            MaskKind::Split => (1.0, 1.0),
            MaskKind::Rect => (0.6, 0.6),
            _ => (0.5, 0.5),
        };
        let mut m = Mask { kind, x: 0.0, y: 0.0, w, h, rotation: 0.0, round: 0.0, feather: 0.0, expand: 0.0, invert: false, points: Vec::new() };
        if kind == MaskKind::Free {
            m.w = 0.6;
            m.h = 0.6;
            m.points = vec![
                MaskPt { x: 0.0, y: -0.5, smooth: true },
                MaskPt { x: 0.5, y: 0.0, smooth: true },
                MaskPt { x: 0.0, y: 0.5, smooth: true },
                MaskPt { x: -0.5, y: 0.0, smooth: true },
            ];
        }
        m
    }

    /// Prepara para desenhar numa camada de `lw` × `lh` pixels.
    pub fn prepare(&self, lw: f32, lh: f32) -> Prepared {
        let short = lw.min(lh).max(1.0);
        let (hx, hy) = ((self.w * lw / 2.0).abs().max(0.5), (self.h * lh / 2.0).abs().max(0.5));
        let (s, c) = self.rotation.to_radians().sin_cos();
        let poly = match self.kind {
            MaskKind::Diamond => vec![(0.0, -hy), (hx, 0.0), (0.0, hy), (-hx, 0.0)],
            MaskKind::Star => (0..10)
                .map(|i| {
                    let a = (i as f32 * 36.0 - 90.0).to_radians();
                    let r = if i % 2 == 0 { 1.0 } else { 0.4 };
                    (a.cos() * r * hx, (a.sin() * r + 0.1) * hy)
                })
                .collect(),
            MaskKind::Heart => (0..64)
                .map(|i| {
                    // curva clássica do coração, ajustada à caixa
                    let t = i as f32 / 64.0 * std::f32::consts::TAU;
                    let x = 16.0 * t.sin().powi(3);
                    let y = 13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos();
                    (x / 16.0 * hx, (-y - 2.5) / 14.5 * hy)
                })
                .collect(),
            MaskKind::Free => flatten(&self.points, 12).into_iter().map(|(x, y)| (x * 2.0 * hx, y * 2.0 * hy)).collect(),
            _ => Vec::new(),
        };
        let bbox = poly.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, &(x, y)| [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]);
        let feather = self.feather.clamp(0.0, 1.0) * 0.2 * short;
        let expand = self.expand * short;
        let grid = (poly.len() >= 3).then(|| Grid::build(&poly, bbox, feather / 2.0 + expand.abs() + 3.0));
        Prepared {
            kind: self.kind,
            cx: self.x * lw,
            cy: self.y * lh,
            hx,
            hy,
            sin: s,
            cos: c,
            round: self.round.clamp(0.0, 1.0) * hx.min(hy),
            feather,
            expand,
            invert: self.invert,
            poly,
            bbox,
            grid,
        }
    }

    /// Contorno (para desenhar na prévia), em coordenadas da camada com o
    /// centro em (0, 0), para uma camada de `lw` × `lh`.
    pub fn outline(&self, lw: f32, lh: f32) -> Vec<(f32, f32)> {
        let pr = self.prepare(lw, lh);
        let local: Vec<(f32, f32)> = match self.kind {
            MaskKind::Rect => {
                let (hx, hy) = (pr.hx, pr.hy);
                vec![(-hx, -hy), (hx, -hy), (hx, hy), (-hx, hy)]
            }
            MaskKind::Ellipse => (0..48)
                .map(|i| {
                    let a = i as f32 / 48.0 * std::f32::consts::TAU;
                    (a.cos() * pr.hx, a.sin() * pr.hy)
                })
                .collect(),
            MaskKind::Cinema => {
                let big = lw.max(lh) * 2.0;
                vec![(-big, -pr.hy), (big, -pr.hy), (big, pr.hy), (-big, pr.hy)]
            }
            MaskKind::Split => {
                let big = lw.max(lh) * 2.0;
                vec![(-big, 0.0), (big, 0.0)]
            }
            _ => pr.poly.clone(),
        };
        local.into_iter().map(|(x, y)| pr.to_layer(x, y)).collect()
    }
}

/// Máscara pronta para um tamanho de camada (pixels).
#[derive(Clone, Debug)]
pub struct Prepared {
    kind: MaskKind,
    cx: f32,
    cy: f32,
    hx: f32,
    hy: f32,
    sin: f32,
    cos: f32,
    round: f32,
    feather: f32,
    expand: f32,
    invert: bool,
    /// Polígono (losango, estrela, coração, livre) no espaço da máscara.
    poly: Vec<(f32, f32)>,
    bbox: [f32; 4],
    /// Distâncias do polígono numa grade (interpoladas: muito mais rápido
    /// que medir até cada lado em cada pixel).
    grid: Option<Grid>,
}

/// Distâncias com sinal amostradas numa grade sobre a caixa do polígono.
#[derive(Clone, Debug)]
struct Grid {
    x0: f32,
    y0: f32,
    step: f32,
    nx: usize,
    ny: usize,
    d: Vec<f32>,
}

impl Grid {
    fn build(poly: &[(f32, f32)], bbox: [f32; 4], margin: f32) -> Grid {
        let (x0, y0) = (bbox[0] - margin, bbox[1] - margin);
        let (w, h) = (bbox[2] - bbox[0] + 2.0 * margin, bbox[3] - bbox[1] + 2.0 * margin);
        // até ~300 amostras no lado maior (a distância varia devagar)
        let step = (w.max(h) / 300.0).max(1.0);
        let (nx, ny) = ((w / step).ceil() as usize + 2, (h / step).ceil() as usize + 2);
        let mut d = vec![0f32; nx * ny];
        let rows = |chunk: &mut [f32], j0: usize| {
            for (jj, row) in chunk.chunks_mut(nx).enumerate() {
                let y = y0 + (j0 + jj) as f32 * step;
                for (i, v) in row.iter_mut().enumerate() {
                    *v = poly_sdf(poly, bbox, x0 + i as f32 * step, y, f32::MAX);
                }
            }
        };
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
        if nx * ny * poly.len() < 200_000 || threads < 2 {
            rows(&mut d, 0);
        } else {
            let per = ny.div_ceil(threads);
            std::thread::scope(|sc| {
                for (k, chunk) in d.chunks_mut(per * nx).enumerate() {
                    let rows = &rows;
                    sc.spawn(move || rows(chunk, k * per));
                }
            });
        }
        Grid { x0, y0, step, nx, ny, d }
    }

    /// Distância interpolada, ou `None` fora da grade.
    #[inline]
    fn at(&self, x: f32, y: f32) -> Option<f32> {
        let fx = (x - self.x0) / self.step;
        let fy = (y - self.y0) / self.step;
        if fx < 0.0 || fy < 0.0 {
            return None;
        }
        let (i, j) = (fx as usize, fy as usize);
        if i + 1 >= self.nx || j + 1 >= self.ny {
            return None;
        }
        let (tx, ty) = (fx - i as f32, fy - j as f32);
        let k = j * self.nx + i;
        let (a, b, c, d) = (self.d[k], self.d[k + 1], self.d[k + self.nx], self.d[k + self.nx + 1]);
        Some((a * (1.0 - tx) + b * tx) * (1.0 - ty) + (c * (1.0 - tx) + d * tx) * ty)
    }
}

/// Parâmetros da máscara para o compositor da placa de vídeo.
pub struct GpuMask<'a> {
    /// tipo (0 retângulo, 1 elipse, 2 cinema, 3 divisão, 4 polígono), cx, cy, hx,
    /// hy, sin, cos, arredondar, suavizar, expandir, inverter, (livre)
    pub head: [f32; 12],
    pub bbox: [f32; 4],
    /// Grade de distâncias: x0, y0, passo, nx, ny e os valores.
    pub grid: Option<(f32, f32, f32, u32, u32, &'a [f32])>,
}

impl Prepared {
    pub fn gpu(&self) -> GpuMask<'_> {
        let kind = match self.kind {
            MaskKind::Rect => 0.0,
            MaskKind::Ellipse => 1.0,
            MaskKind::Cinema => 2.0,
            MaskKind::Split => 3.0,
            _ => 4.0,
        };
        let has_poly = if self.grid.is_some() { 1.0 } else { 0.0 };
        GpuMask {
            head: [
                kind,
                self.cx,
                self.cy,
                self.hx,
                self.hy,
                self.sin,
                self.cos,
                self.round,
                self.feather,
                self.expand,
                if self.invert { 1.0 } else { 0.0 },
                has_poly,
            ],
            bbox: self.bbox,
            grid: self.grid.as_ref().map(|g| (g.x0, g.y0, g.step, g.nx as u32, g.ny as u32, &g.d[..])),
        }
    }
}

impl Prepared {
    /// Espaço da máscara → espaço da camada (centro em 0, 0).
    pub fn to_layer(&self, x: f32, y: f32) -> (f32, f32) {
        (self.cx + x * self.cos - y * self.sin, self.cy + x * self.sin + y * self.cos)
    }

    /// Distância com sinal (negativa dentro), em pixels, no espaço da máscara.
    fn sdf(&self, x: f32, y: f32) -> f32 {
        match self.kind {
            MaskKind::Rect => {
                let r = self.round;
                let qx = x.abs() - (self.hx - r);
                let qy = y.abs() - (self.hy - r);
                (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
            }
            MaskKind::Ellipse => {
                // aproximação de Quílez (boa para o suavizar)
                let (px, py) = (x / self.hx, y / self.hy);
                let k0 = (px * px + py * py).sqrt();
                if k0 < 1e-6 {
                    return -self.hx.min(self.hy);
                }
                let (qx, qy) = (x / (self.hx * self.hx), y / (self.hy * self.hy));
                let k1 = (qx * qx + qy * qy).sqrt();
                k0 * (k0 - 1.0) / k1
            }
            MaskKind::Cinema => y.abs() - self.hy,
            MaskKind::Split => y,
            _ => match &self.grid {
                Some(g) => g.at(x, y).unwrap_or_else(|| poly_sdf(&self.poly, self.bbox, x, y, 0.0)),
                None => 1e6,
            },
        }
    }

    /// Cobertura (0..1) no ponto (`lx`, `ly`) da camada, com o centro da camada em 0, 0.
    #[inline]
    pub fn coverage(&self, lx: f32, ly: f32) -> f32 {
        let (dx, dy) = (lx - self.cx, ly - self.cy);
        let x = dx * self.cos + dy * self.sin;
        let y = -dx * self.sin + dy * self.cos;
        let d = self.sdf(x, y) - self.expand;
        let cov = if self.feather < 0.5 { (0.5 - d).clamp(0.0, 1.0) } else { 1.0 - smoothstep(-self.feather / 2.0, self.feather / 2.0, d) };
        if self.invert {
            1.0 - cov
        } else {
            cov
        }
    }
}

#[inline]
fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Distância com sinal até um polígono fechado. Longe da caixa (mais que
/// `margin`), devolve uma estimativa barata.
fn poly_sdf(p: &[(f32, f32)], bbox: [f32; 4], x: f32, y: f32, margin: f32) -> f32 {
    if p.len() < 3 {
        return 1e6;
    }
    let ox = (bbox[0] - x).max(x - bbox[2]).max(0.0);
    let oy = (bbox[1] - y).max(y - bbox[3]).max(0.0);
    let out = (ox * ox + oy * oy).sqrt();
    if out > margin {
        return out;
    }
    let mut d = f32::MAX;
    let mut inside = false;
    let n = p.len();
    let mut j = n - 1;
    for i in 0..n {
        let (ax, ay) = p[i];
        let (bx, by) = p[j];
        let (ex, ey) = (bx - ax, by - ay);
        let (wx, wy) = (x - ax, y - ay);
        let len = ex * ex + ey * ey;
        let k = if len > 0.0 { ((wx * ex + wy * ey) / len).clamp(0.0, 1.0) } else { 0.0 };
        let (qx, qy) = (wx - ex * k, wy - ey * k);
        d = d.min(qx * qx + qy * qy);
        // regra par-ímpar (caminhos que se cruzam continuam funcionando)
        if (ay > y) != (by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax {
            inside = !inside;
        }
        j = i;
    }
    let d = d.sqrt();
    if inside {
        -d
    } else {
        d
    }
}

/// Caminho fechado → polígono. Pontos suaves viram curvas bezier com
/// tangentes automáticas (Catmull-Rom); cantos ficam retos.
pub fn flatten(pts: &[MaskPt], steps: usize) -> Vec<(f32, f32)> {
    let n = pts.len();
    if n < 3 {
        return pts.iter().map(|p| (p.x, p.y)).collect();
    }
    let mut out = Vec::with_capacity(n * steps);
    for i in 0..n {
        let p0 = pts[(i + n - 1) % n];
        let p1 = pts[i];
        let p2 = pts[(i + 1) % n];
        let p3 = pts[(i + 2) % n];
        if !p1.smooth && !p2.smooth {
            out.push((p1.x, p1.y));
            continue;
        }
        // alças: 1/6 da tangente de Catmull-Rom; no canto, a alça fica no ponto
        let (c1x, c1y) = if p1.smooth { (p1.x + (p2.x - p0.x) / 6.0, p1.y + (p2.y - p0.y) / 6.0) } else { (p1.x, p1.y) };
        let (c2x, c2y) = if p2.smooth { (p2.x - (p3.x - p1.x) / 6.0, p2.y - (p3.y - p1.y) / 6.0) } else { (p2.x, p2.y) };
        for s in 0..steps {
            let t = s as f32 / steps as f32;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            out.push((a * p1.x + b * c1x + c * c2x + d * p2.x, a * p1.y + b * c1y + c * c2y + d * p2.y));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_cover_the_middle_and_not_the_corners() {
        for k in MaskKind::ALL {
            if k == MaskKind::Split {
                continue;
            }
            let m = Mask::new(k).prepare(200.0, 100.0);
            assert!(m.coverage(0.0, 0.0) > 0.99, "{k:?} no meio");
            assert!(m.coverage(99.0, 49.0) < 0.01, "{k:?} no canto");
        }
        // divisão: metade de cima
        let s = Mask::new(MaskKind::Split).prepare(200.0, 100.0);
        assert!(s.coverage(0.0, -20.0) > 0.99 && s.coverage(0.0, 20.0) < 0.01);
        // girada 90°: lado esquerdo... (x<0 fica dentro)
        let mut r = Mask::new(MaskKind::Split);
        r.rotation = 90.0;
        let r = r.prepare(200.0, 100.0);
        assert!(r.coverage(-30.0, 0.0) < 0.01 && r.coverage(30.0, 0.0) > 0.99);
    }

    #[test]
    fn feather_expand_invert() {
        let mut m = Mask::new(MaskKind::Rect);
        m.w = 0.5;
        m.h = 0.5;
        // borda em x = 50 (camada de 200)
        let p = m.prepare(200.0, 200.0);
        assert!(p.coverage(45.0, 0.0) > 0.99 && p.coverage(55.0, 0.0) < 0.01);
        m.feather = 1.0; // 40 px de transição
        let p = m.prepare(200.0, 200.0);
        let edge = p.coverage(50.0, 0.0);
        assert!((edge - 0.5).abs() < 0.05, "{edge}");
        assert!(p.coverage(40.0, 0.0) > 0.6 && p.coverage(60.0, 0.0) < 0.4);
        m.feather = 0.0;
        m.expand = 0.1; // +20 px
        let p = m.prepare(200.0, 200.0);
        assert!(p.coverage(65.0, 0.0) > 0.99 && p.coverage(75.0, 0.0) < 0.01);
        m.expand = 0.0;
        m.invert = true;
        let p = m.prepare(200.0, 200.0);
        assert!(p.coverage(0.0, 0.0) < 0.01 && p.coverage(90.0, 0.0) > 0.99);
        // girar e mover
        let mut g = Mask::new(MaskKind::Rect);
        g.w = 0.8;
        g.h = 0.1;
        g.x = 0.25;
        g.rotation = 90.0;
        let p = g.prepare(200.0, 200.0);
        assert!(p.coverage(50.0, 60.0) > 0.99 && p.coverage(0.0, 0.0) < 0.01);
    }

    #[test]
    fn free_path_and_serde() {
        let mut m = Mask::new(MaskKind::Free);
        // quadrado de cantos (sem curva)
        m.points = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].iter().map(|&(x, y)| MaskPt { x, y, smooth: false }).collect();
        m.w = 0.5;
        m.h = 0.5;
        let p = m.prepare(200.0, 200.0);
        assert!(p.coverage(45.0, 45.0) > 0.99 && p.coverage(55.0, 0.0) < 0.01 && p.coverage(0.0, -58.0) < 0.01);
        // suave: a curva passa pelos pontos e incha entre eles (meio do lado em −62,5)
        m.points.iter_mut().for_each(|q| q.smooth = true);
        let p = m.prepare(200.0, 200.0);
        assert!(p.coverage(0.0, -58.0) > 0.99 && p.coverage(0.0, -67.0) < 0.01 && p.coverage(0.0, 0.0) > 0.99);
        let back: Mask = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(back, m);
        assert_eq!(m.outline(200.0, 200.0).len(), 48);
    }
}
