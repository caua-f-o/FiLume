//! Keyframes: canais de valores por propriedade, no modelo do OpenCut
//! (`animations.channels[caminho]`).
//!
//! Cada canal é uma lista de chaves ordenadas pelo tempo, relativo ao início
//! do item (µs da timeline). O segmento de uma chave até a próxima pode ser
//! "manter" (degrau), linear ou uma curva bezier cúbica no formato do CSS
//! (`cubic-bezier(x1, y1, x2, y2)`), que aceita passar do alvo (y fora de
//! 0..1) para efeitos de ricochete. Antes da primeira e depois da última
//! chave o valor fica parado (extrapolação "hold").

use serde::{Deserialize, Serialize};

/// Como o valor vai de uma chave até a próxima.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
pub enum Ease {
    /// Fica no valor da chave até a próxima (degrau).
    Hold,
    #[default]
    Linear,
    /// Curva bezier cúbica (x1, y1, x2, y2), como no CSS. x em 0..1.
    Bezier([f32; 4]),
}

impl Ease {
    /// Progresso (0..1 → 0..1, podendo passar) para a fração `u` do segmento.
    pub fn apply(self, u: f32) -> f32 {
        let u = u.clamp(0.0, 1.0);
        match self {
            Ease::Hold => 0.0,
            Ease::Linear => u,
            Ease::Bezier([x1, y1, x2, y2]) => bezier(x1.clamp(0.0, 1.0), y1, x2.clamp(0.0, 1.0), y2, u),
        }
    }

    /// Pontos de controle equivalentes (para o editor de curvas).
    pub fn handles(self) -> [f32; 4] {
        match self {
            Ease::Bezier(h) => h,
            _ => [1.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0],
        }
    }
}

/// y da curva bezier cúbica (0,0)-(x1,y1)-(x2,y2)-(1,1) no ponto em que x = u.
fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, u: f32) -> f32 {
    let c = |a: f32, b: f32, s: f32| {
        let m = 1.0 - s;
        3.0 * m * m * s * a + 3.0 * m * s * s * b + s * s * s
    };
    let dc = |a: f32, b: f32, s: f32| {
        let m = 1.0 - s;
        3.0 * m * m * a + 6.0 * m * s * (b - a) + 3.0 * s * s * (1.0 - b)
    };
    // Newton, com bisseção de reserva (x é monótono porque x1, x2 ∈ [0, 1])
    let mut s = u;
    for _ in 0..8 {
        let e = c(x1, x2, s) - u;
        if e.abs() < 1e-6 {
            return c(y1, y2, s);
        }
        let d = dc(x1, x2, s);
        if d.abs() < 1e-6 {
            break;
        }
        s = (s - e / d).clamp(0.0, 1.0);
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    s = u;
    for _ in 0..40 {
        let x = c(x1, x2, s);
        if (x - u).abs() < 1e-6 {
            break;
        }
        if x < u {
            lo = s;
        } else {
            hi = s;
        }
        s = (lo + hi) / 2.0;
    }
    c(y1, y2, s)
}

/// Curvas prontas (nomes para a tela, como as do CapCut).
pub const PRESETS: [(&str, Ease); 9] = [
    ("Linear", Ease::Linear),
    ("Suave", Ease::Bezier([0.42, 0.0, 0.58, 1.0])),
    ("Acelerar", Ease::Bezier([0.42, 0.0, 1.0, 1.0])),
    ("Desacelerar", Ease::Bezier([0.0, 0.0, 0.58, 1.0])),
    ("Rápido e suave", Ease::Bezier([0.16, 1.0, 0.3, 1.0])),
    ("Lento no meio", Ease::Bezier([0.1, 0.9, 0.9, 0.1])),
    ("Passar e voltar", Ease::Bezier([0.34, 1.56, 0.64, 1.0])),
    ("Recuar e ir", Ease::Bezier([0.36, -0.56, 0.66, 1.0])),
    ("Manter", Ease::Hold),
];

/// Nome da curva, se for uma das prontas.
pub fn preset_name(e: Ease) -> Option<&'static str> {
    PRESETS.iter().find(|(_, p)| match (p, e) {
        (Ease::Bezier(a), Ease::Bezier(b)) => a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < 1e-3),
        _ => *p == e,
    }).map(|(n, _)| *n)
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Key {
    /// Tempo relativo ao início do item (µs da timeline).
    pub t: i64,
    pub v: f32,
    /// Curva até a próxima chave.
    #[serde(default)]
    pub ease: Ease,
}

/// Duas chaves a menos que isso são a mesma (meio quadro a 60 qps).
pub const SAME: i64 = 8_000;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Channel {
    pub keys: Vec<Key>,
}

impl Channel {
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    fn sort(&mut self) {
        self.keys.sort_by_key(|k| k.t);
    }

    /// Valor no instante `t` (relativo ao item). `None` sem chaves.
    pub fn value_at(&self, t: i64) -> Option<f32> {
        let k = &self.keys;
        let first = k.first()?;
        if t <= first.t {
            return Some(first.v);
        }
        let last = k.last().unwrap();
        if t >= last.t {
            return Some(last.v);
        }
        let i = k.partition_point(|x| x.t <= t) - 1;
        let (a, b) = (k[i], k[i + 1]);
        let span = (b.t - a.t).max(1) as f32;
        let u = (t - a.t) as f32 / span;
        Some(a.v + (b.v - a.v) * a.ease.apply(u))
    }

    /// Índice da chave em `t` (com tolerância `SAME`).
    pub fn key_at(&self, t: i64) -> Option<usize> {
        self.keys.iter().enumerate().filter(|(_, k)| (k.t - t).abs() <= SAME).min_by_key(|(_, k)| (k.t - t).abs()).map(|(i, _)| i)
    }

    /// Põe (ou atualiza) a chave em `t`. A curva nova copia a da chave
    /// anterior, como no Premiere.
    pub fn set(&mut self, t: i64, v: f32) -> usize {
        if let Some(i) = self.key_at(t) {
            self.keys[i].v = v;
            return i;
        }
        let ease = self.keys.iter().rev().find(|k| k.t < t).map(|k| k.ease).unwrap_or_default();
        self.keys.push(Key { t, v, ease });
        self.sort();
        self.keys.iter().position(|k| k.t == t).unwrap()
    }

    pub fn remove_at(&mut self, t: i64) -> bool {
        match self.key_at(t) {
            Some(i) => {
                self.keys.remove(i);
                true
            }
            None => false,
        }
    }

    /// Move as chaves `from` (tempos exatos) por `d`; uma chave que cair em
    /// cima de outra a substitui.
    pub fn move_keys(&mut self, from: &[i64], d: i64) {
        if d == 0 {
            return;
        }
        let moving: Vec<Key> = self.keys.iter().filter(|k| from.contains(&k.t)).copied().collect();
        if moving.is_empty() {
            return;
        }
        self.keys.retain(|k| !from.contains(&k.t));
        for mut k in moving {
            k.t += d;
            self.keys.retain(|o| (o.t - k.t).abs() > SAME / 2);
            self.keys.push(k);
        }
        self.sort();
    }

    pub fn shift(&mut self, d: i64) {
        for k in &mut self.keys {
            k.t += d;
        }
    }

    pub fn scale_time(&mut self, f: f64) {
        for k in &mut self.keys {
            k.t = (k.t as f64 * f).round() as i64;
        }
    }

    /// Divide em `at` (relativo ao item): a primeira parte fica com as chaves
    /// antes do corte e a segunda com as de depois (tempo a partir do corte).
    /// Uma chave nova na fronteira guarda o valor do corte nos dois lados.
    pub fn split(&self, at: i64) -> (Channel, Channel) {
        let Some(v) = self.value_at(at) else { return (Channel::default(), Channel::default()) };
        let ease_at = self.keys.iter().rev().find(|k| k.t <= at).map(|k| k.ease).unwrap_or_default();
        let mut a = Channel { keys: self.keys.iter().filter(|k| k.t < at).copied().collect() };
        let mut b = Channel { keys: self.keys.iter().filter(|k| k.t > at).map(|k| Key { t: k.t - at, ..*k }).collect() };
        // a curva de um segmento cortado continua só aproximada (como no OpenCut)
        a.keys.push(Key { t: at, v, ease: ease_at });
        b.keys.insert(0, Key { t: 0, v, ease: ease_at });
        a.sort();
        b.sort();
        (a, b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(keys: &[(i64, f32, Ease)]) -> Channel {
        Channel { keys: keys.iter().map(|&(t, v, ease)| Key { t, v, ease }).collect() }
    }

    #[test]
    fn interpolation_kinds() {
        let c = ch(&[(0, 0.0, Ease::Linear), (1000, 10.0, Ease::Hold), (2000, 20.0, Ease::Linear)]);
        assert_eq!(c.value_at(-5), Some(0.0));
        assert_eq!(c.value_at(500), Some(5.0));
        assert_eq!(c.value_at(1500), Some(10.0), "manter");
        assert_eq!(c.value_at(2000), Some(20.0));
        assert_eq!(c.value_at(9000), Some(20.0));
        assert_eq!(Channel::default().value_at(0), None);
        // bezier: as pontas batem, o meio da "Suave" é 0.5 e "Desacelerar" anda mais no começo
        let suave = PRESETS[1].1;
        assert!((suave.apply(0.0)).abs() < 1e-4 && (suave.apply(1.0) - 1.0).abs() < 1e-4);
        assert!((suave.apply(0.5) - 0.5).abs() < 1e-3);
        assert!(PRESETS[3].1.apply(0.25) > 0.3 && PRESETS[2].1.apply(0.25) < 0.2);
        // passar e voltar: ultrapassa o alvo
        assert!((0..100).map(|i| PRESETS[6].1.apply(i as f32 / 100.0)).fold(0.0f32, f32::max) > 1.05);
        // linear como bezier dá o mesmo que linear
        let lin = Ease::Bezier([1.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0]);
        for i in 0..=10 {
            let u = i as f32 / 10.0;
            assert!((lin.apply(u) - u).abs() < 1e-3);
        }
        assert_eq!(preset_name(Ease::Bezier([0.42, 0.0, 0.58, 1.0])), Some("Suave"));
        assert_eq!(preset_name(Ease::Bezier([0.2, 0.0, 0.58, 1.0])), None);
    }

    #[test]
    fn set_remove_move_split() {
        let mut c = Channel::default();
        c.set(1000_000, 1.0);
        c.set(0, 0.0);
        c.set(1000_000 + SAME / 2, 2.0); // a mesma chave
        assert_eq!(c.keys.len(), 2);
        assert_eq!(c.keys[1].v, 2.0);
        c.keys[0].ease = Ease::Hold;
        c.set(500_000, 7.0);
        assert_eq!(c.keys[1].ease, Ease::Hold, "a chave nova herda a curva da anterior");
        assert!(c.remove_at(500_000) && !c.remove_at(500_000));
        c.move_keys(&[1000_000], 1000_000);
        assert_eq!(c.keys.iter().map(|k| k.t).collect::<Vec<_>>(), vec![0, 2000_000]);
        c.keys[0].ease = Ease::Linear;
        let (a, b) = c.split(500_000);
        assert_eq!(a.keys.iter().map(|k| (k.t, k.v)).collect::<Vec<_>>(), vec![(0, 0.0), (500_000, 0.5)]);
        assert_eq!(b.keys.iter().map(|k| (k.t, k.v)).collect::<Vec<_>>(), vec![(0, 0.5), (1500_000, 2.0)]);
        for t in [0, 250_000, 500_000] {
            assert_eq!(a.value_at(t), c.value_at(t));
        }
        for t in [500_000, 1200_000, 2000_000] {
            assert_eq!(b.value_at(t - 500_000), c.value_at(t));
        }
    }
}
