//! Registro das propriedades numéricas de um item.
//!
//! Cada propriedade tem um caminho estável (`"transform.x"`, `"opacity"`…),
//! faixa, valor padrão, como aparece na tela e onde fica no `Item`. O
//! inspetor desenha a partir daqui e os keyframes usam o caminho como chave
//! do canal (`Item::channels`), no mesmo modelo do OpenCut
//! (`animations.channels[caminho]`).

use super::keyframe::{Channel, Ease, SAME};
use super::project::{EffectKind, Item};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// Como o valor aparece para o usuário.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unit {
    /// 0..1 → "0%".."100%".
    Percent,
    /// Graus ("45°").
    Degrees,
    /// −1..1 → "−100".."+100" (ajustes de cor).
    Signed,
    /// −1..1 → "−100".."100" (posição na tela).
    Offset,
}

#[derive(Clone, Copy, Debug)]
pub struct Info {
    /// Caminho estável (gravado no projeto pelos keyframes; não mude).
    pub path: &'static str,
    pub label: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: Unit,
    /// Pode receber keyframes.
    pub animatable: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Prop {
    X,
    Y,
    Scale,
    Rotation,
    Opacity,
    Volume,
    Exposure,
    Contrast,
    Saturation,
    Vibrance,
    Temperature,
    Tint,
    CropLeft,
    CropTop,
    CropRight,
    CropBottom,
    /// Intensidade do filtro.
    Filter,
    /// Intensidade de um efeito.
    Effect(EffectKind),
    MaskX,
    MaskY,
    MaskW,
    MaskH,
    MaskRotation,
    MaskRound,
    MaskFeather,
    MaskExpand,
}

impl Prop {
    pub const ALL: [Prop; 16] = [
        Prop::X,
        Prop::Y,
        Prop::Scale,
        Prop::Rotation,
        Prop::Opacity,
        Prop::Volume,
        Prop::Exposure,
        Prop::Contrast,
        Prop::Saturation,
        Prop::Vibrance,
        Prop::Temperature,
        Prop::Tint,
        Prop::CropLeft,
        Prop::CropTop,
        Prop::CropRight,
        Prop::CropBottom,
    ];

    /// Propriedades da máscara, na ordem do inspetor.
    pub const MASK: [Prop; 8] = [Prop::MaskX, Prop::MaskY, Prop::MaskW, Prop::MaskH, Prop::MaskRotation, Prop::MaskRound, Prop::MaskFeather, Prop::MaskExpand];

    pub fn info(self) -> Info {
        use Unit::*;
        let i = |path, label, min, max, default, unit, animatable| Info { path, label, min, max, default, unit, animatable };
        match self {
            Prop::X => i("transform.x", "Horizontal", -1.0, 1.0, 0.0, Offset, true),
            Prop::Y => i("transform.y", "Vertical", -1.0, 1.0, 0.0, Offset, true),
            Prop::Scale => i("transform.scale", "Tamanho", 0.05, 4.0, 1.0, Percent, true),
            Prop::Rotation => i("transform.rotation", "Girar", -180.0, 180.0, 0.0, Degrees, true),
            Prop::Opacity => i("opacity", "Opacidade", 0.0, 1.0, 1.0, Percent, true),
            Prop::Volume => i("volume", "Volume", 0.0, 2.0, 1.0, Percent, true),
            Prop::Exposure => i("color.exposure", "Exposição", -1.0, 1.0, 0.0, Signed, true),
            Prop::Contrast => i("color.contrast", "Contraste", -1.0, 1.0, 0.0, Signed, true),
            Prop::Saturation => i("color.saturation", "Saturação", -1.0, 1.0, 0.0, Signed, true),
            Prop::Vibrance => i("color.vibrance", "Vibração", -1.0, 1.0, 0.0, Signed, true),
            Prop::Temperature => i("color.temperature", "Temperatura", -1.0, 1.0, 0.0, Signed, true),
            Prop::Tint => i("color.tint", "Tonalidade", -1.0, 1.0, 0.0, Signed, true),
            Prop::CropLeft => i("transform.crop.left", "Esquerda", 0.0, 0.45, 0.0, Percent, false),
            Prop::CropTop => i("transform.crop.top", "Em cima", 0.0, 0.45, 0.0, Percent, false),
            Prop::CropRight => i("transform.crop.right", "Direita", 0.0, 0.45, 0.0, Percent, false),
            Prop::CropBottom => i("transform.crop.bottom", "Embaixo", 0.0, 0.45, 0.0, Percent, false),
            Prop::Filter => i("filter.amount", "Filtro", 0.0, 1.0, 0.0, Percent, true),
            Prop::MaskX => i("mask.x", "Máscara: horizontal", -1.0, 1.0, 0.0, Offset, true),
            Prop::MaskY => i("mask.y", "Máscara: vertical", -1.0, 1.0, 0.0, Offset, true),
            Prop::MaskW => i("mask.w", "Máscara: largura", 0.01, 3.0, 0.5, Percent, true),
            Prop::MaskH => i("mask.h", "Máscara: altura", 0.01, 3.0, 0.5, Percent, true),
            Prop::MaskRotation => i("mask.rotation", "Máscara: girar", -180.0, 180.0, 0.0, Degrees, true),
            Prop::MaskRound => i("mask.round", "Máscara: cantos", 0.0, 1.0, 0.0, Percent, true),
            Prop::MaskFeather => i("mask.feather", "Máscara: suavizar", 0.0, 1.0, 0.0, Percent, true),
            Prop::MaskExpand => i("mask.expand", "Máscara: expandir", -0.5, 0.5, 0.0, Signed, true),
            Prop::Effect(k) => {
                let path = match k {
                    EffectKind::Blur => "effects.blur",
                    EffectKind::Vignette => "effects.vignette",
                    EffectKind::BlackWhite => "effects.blackwhite",
                    EffectKind::Sepia => "effects.sepia",
                    EffectKind::Vhs => "effects.vhs",
                    EffectKind::Glitch => "effects.glitch",
                    EffectKind::Glow => "effects.glow",
                    EffectKind::ZoomIn => "effects.zoomin",
                    EffectKind::ZoomOut => "effects.zoomout",
                    EffectKind::Roll => "effects.roll",
                };
                i(path, k.name(), 0.0, 1.0, 0.0, Percent, true)
            }
        }
    }

    pub fn from_path(path: &str) -> Option<Prop> {
        Prop::ALL
            .into_iter()
            .chain([Prop::Filter])
            .chain(Prop::MASK)
            .chain(EffectKind::ALL.into_iter().map(Prop::Effect))
            .find(|p| p.info().path == path)
    }

    /// Propriedades animáveis deste item, na ordem do inspetor.
    pub fn animatable_for(it: &Item) -> Vec<Prop> {
        let mut v: Vec<Prop> = Prop::ALL.into_iter().filter(|p| p.info().animatable && p.applies(it)).collect();
        if it.filter.is_some() {
            v.push(Prop::Filter);
        }
        for e in &it.effects {
            let p = Prop::Effect(e.kind);
            if !v.contains(&p) {
                v.push(p);
            }
        }
        v.extend(Prop::MASK.into_iter().filter(|p| p.applies(it)));
        v
    }

    /// A propriedade faz sentido para este item?
    pub fn applies(self, it: &Item) -> bool {
        match self {
            Prop::Volume => it.has_audio_part(),
            Prop::CropLeft | Prop::CropTop | Prop::CropRight | Prop::CropBottom => it.is_visual() && !it.is_generated(),
            Prop::Filter => it.is_visual() && it.filter.is_some(),
            Prop::Effect(k) => it.effects.iter().any(|e| e.kind == k),
            Prop::MaskX | Prop::MaskY | Prop::MaskW | Prop::MaskH | Prop::MaskRotation | Prop::MaskRound | Prop::MaskFeather | Prop::MaskExpand => {
                let Some(m) = &it.mask else { return false };
                use super::mask::MaskKind as K;
                match self {
                    Prop::MaskW => m.kind.has_width(),
                    Prop::MaskH => m.kind.has_height(),
                    Prop::MaskX => m.kind != K::Cinema,
                    Prop::MaskRound => m.kind == K::Rect,
                    _ => true,
                }
            }
            // a camada de ajuste não tem posição, tamanho nem giro próprios
            Prop::X | Prop::Y | Prop::Scale | Prop::Rotation => it.is_visual() && !it.is_adjust(),
            _ => it.is_visual(),
        }
    }

    pub fn get(self, it: &Item) -> f32 {
        match self {
            Prop::X => it.tf.x,
            Prop::Y => it.tf.y,
            Prop::Scale => it.tf.scale,
            Prop::Rotation => it.tf.rotation,
            Prop::Opacity => it.opacity,
            Prop::Volume => it.volume,
            Prop::Exposure => it.color.exposure,
            Prop::Contrast => it.color.contrast,
            Prop::Saturation => it.color.saturation,
            Prop::Vibrance => it.color.vibrance,
            Prop::Temperature => it.color.temperature,
            Prop::Tint => it.color.tint,
            Prop::CropLeft => it.tf.crop[0],
            Prop::CropTop => it.tf.crop[1],
            Prop::CropRight => it.tf.crop[2],
            Prop::CropBottom => it.tf.crop[3],
            Prop::Filter => it.filter.map(|f| f.1).unwrap_or(0.0),
            Prop::Effect(k) => it.effects.iter().find(|e| e.kind == k).map(|e| e.amount).unwrap_or(0.0),
            _ => match &it.mask {
                Some(m) => match self {
                    Prop::MaskX => m.x,
                    Prop::MaskY => m.y,
                    Prop::MaskW => m.w,
                    Prop::MaskH => m.h,
                    Prop::MaskRotation => m.rotation,
                    Prop::MaskRound => m.round,
                    Prop::MaskFeather => m.feather,
                    _ => m.expand,
                },
                None => self.info().default,
            },
        }
    }

    /// Grava o valor (limitado à faixa).
    pub fn set(self, it: &mut Item, v: f32) {
        let inf = self.info();
        let v = if v.is_finite() { v.clamp(inf.min, inf.max) } else { inf.default };
        let slot = match self {
            Prop::Filter => match &mut it.filter {
                Some(f) => &mut f.1,
                None => return,
            },
            Prop::Effect(k) => match it.effects.iter_mut().find(|e| e.kind == k) {
                Some(e) => &mut e.amount,
                None => return,
            },
            Prop::MaskX | Prop::MaskY | Prop::MaskW | Prop::MaskH | Prop::MaskRotation | Prop::MaskRound | Prop::MaskFeather | Prop::MaskExpand => {
                let Some(m) = &mut it.mask else { return };
                match self {
                    Prop::MaskX => &mut m.x,
                    Prop::MaskY => &mut m.y,
                    Prop::MaskW => &mut m.w,
                    Prop::MaskH => &mut m.h,
                    Prop::MaskRotation => &mut m.rotation,
                    Prop::MaskRound => &mut m.round,
                    Prop::MaskFeather => &mut m.feather,
                    _ => &mut m.expand,
                }
            }
            Prop::X => &mut it.tf.x,
            Prop::Y => &mut it.tf.y,
            Prop::Scale => &mut it.tf.scale,
            Prop::Rotation => &mut it.tf.rotation,
            Prop::Opacity => &mut it.opacity,
            Prop::Volume => &mut it.volume,
            Prop::Exposure => &mut it.color.exposure,
            Prop::Contrast => &mut it.color.contrast,
            Prop::Saturation => &mut it.color.saturation,
            Prop::Vibrance => &mut it.color.vibrance,
            Prop::Temperature => &mut it.color.temperature,
            Prop::Tint => &mut it.color.tint,
            Prop::CropLeft => &mut it.tf.crop[0],
            Prop::CropTop => &mut it.tf.crop[1],
            Prop::CropRight => &mut it.tf.crop[2],
            Prop::CropBottom => &mut it.tf.crop[3],
        };
        *slot = v;
    }

    /// Texto do valor para a tela ("45%", "−12", "90°").
    pub fn format(self, v: f32) -> String {
        match self.info().unit {
            Unit::Percent => format!("{:.0}%", v * 100.0),
            Unit::Degrees => format!("{:.0}°", v).replace('-', "−"),
            Unit::Signed => {
                let n = (v * 100.0).round() as i32;
                if n > 0 {
                    format!("+{n}")
                } else {
                    n.to_string().replace('-', "−")
                }
            }
            Unit::Offset => ((v * 100.0).round() as i32).to_string().replace('-', "−"),
        }
    }

    /// Escala da tela: valor guardado → número mostrado no controle.
    pub fn display_scale(self) -> f32 {
        match self.info().unit {
            Unit::Degrees => 1.0,
            _ => 100.0,
        }
    }
}

/// Keyframes no item. Os tempos `t` são relativos ao início do item.
impl Item {
    pub fn channel(&self, p: Prop) -> Option<&Channel> {
        self.channels.get(p.info().path).filter(|c| !c.is_empty())
    }

    pub fn is_animated(&self, p: Prop) -> bool {
        self.channel(p).is_some()
    }

    pub fn has_keys(&self) -> bool {
        self.channels.values().any(|c| !c.is_empty())
    }

    /// Valor da propriedade em `t` (o do canal, ou o fixo).
    pub fn value_at(&self, p: Prop, t: i64) -> f32 {
        self.channel(p).and_then(|c| c.value_at(t)).unwrap_or_else(|| p.get(self))
    }

    /// O item como aparece no instante `t` da timeline (valores animados aplicados).
    pub fn at(&self, t: i64) -> Cow<'_, Item> {
        if !self.has_keys() {
            return Cow::Borrowed(self);
        }
        let mut c = self.clone();
        let rel = t - self.start;
        for (path, ch) in &self.channels {
            if let (Some(p), Some(v)) = (Prop::from_path(path), ch.value_at(rel)) {
                p.set(&mut c, v);
            }
        }
        Cow::Owned(c)
    }

    /// Grava um valor em `t`: com canal, põe/atualiza a chave; sem, muda o valor fixo.
    pub fn set_value(&mut self, p: Prop, t: i64, v: f32) {
        if self.is_animated(p) {
            let inf = p.info();
            let v = if v.is_finite() { v.clamp(inf.min, inf.max) } else { inf.default };
            self.channels.get_mut(inf.path).unwrap().set(t, v);
        } else {
            p.set(self, v);
        }
    }

    /// ◆: põe uma chave em `t` com o valor atual, ou tira a que está lá.
    /// Ao tirar a última, o valor fixo fica o daquele instante. Devolve se
    /// ficou uma chave em `t`.
    pub fn toggle_key(&mut self, p: Prop, t: i64) -> bool {
        let path = p.info().path;
        let cur = self.value_at(p, t);
        let ch = self.channels.entry(path.to_string()).or_default();
        if ch.key_at(t).is_some() {
            ch.remove_at(t);
            if ch.is_empty() {
                self.channels.remove(path);
                p.set(self, cur);
            }
            false
        } else {
            ch.set(t, cur);
            true
        }
    }

    /// Tira a animação da propriedade (fica o valor em `t`).
    pub fn clear_channel(&mut self, p: Prop, t: i64) {
        let cur = self.value_at(p, t);
        if self.channels.remove(p.info().path).is_some() {
            p.set(self, cur);
        }
    }

    /// Instantes com chave (de todos os canais), em ordem, sem repetir.
    pub fn key_times(&self) -> Vec<i64> {
        let mut v: Vec<i64> = self.channels.values().flat_map(|c| c.keys.iter().map(|k| k.t)).collect();
        v.sort();
        v.dedup_by(|a, b| (*a - *b).abs() <= SAME);
        v
    }

    /// Chaves de todos os canais perto de `t` → curva da primeira (para o menu).
    pub fn ease_near(&self, t: i64) -> Option<Ease> {
        self.channels.values().find_map(|c| c.key_at(t).map(|i| c.keys[i].ease))
    }

    /// Muda a curva das chaves em `t` (todas as propriedades, ou só `only`).
    pub fn set_ease(&mut self, t: i64, ease: Ease, only: Option<Prop>) {
        for (path, c) in &mut self.channels {
            if only.is_some_and(|p| p.info().path != path) {
                continue;
            }
            if let Some(i) = c.key_at(t) {
                c.keys[i].ease = ease;
            }
        }
    }

    /// Move as chaves em `t` (todas, ou só de `only`) por `d`.
    pub fn move_keys(&mut self, t: i64, d: i64, only: Option<Prop>) {
        for (path, c) in &mut self.channels {
            if only.is_some_and(|p| p.info().path != path) {
                continue;
            }
            if let Some(i) = c.key_at(t) {
                let at = c.keys[i].t;
                c.move_keys(&[at], d);
            }
        }
    }

    /// Tira as chaves em `t` (todas, ou só de `only`).
    pub fn remove_keys(&mut self, t: i64, only: Option<Prop>) {
        let paths: Vec<String> = self.channels.keys().filter(|k| only.is_none_or(|p| p.info().path == k.as_str())).cloned().collect();
        for path in paths {
            let Some(p) = Prop::from_path(&path) else { continue };
            let cur = self.value_at(p, t);
            let c = self.channels.get_mut(&path).unwrap();
            c.remove_at(t);
            if c.is_empty() {
                self.channels.remove(&path);
                p.set(self, cur);
            }
        }
    }

    pub fn shift_keys(&mut self, d: i64) {
        if d != 0 {
            self.channels.values_mut().for_each(|c| c.shift(d));
            for w in &mut self.words {
                w.t0 += d;
                w.t1 += d;
            }
        }
    }

    pub fn scale_keys(&mut self, f: f64) {
        if (f - 1.0).abs() > 1e-9 {
            self.channels.values_mut().for_each(|c| c.scale_time(f));
        }
    }

    /// Canais das duas partes ao dividir em `at` (relativo ao item).
    pub fn split_channels(&self, at: i64) -> (BTreeMap<String, Channel>, BTreeMap<String, Channel>) {
        let (mut a, mut b) = (BTreeMap::new(), BTreeMap::new());
        for (path, c) in &self.channels {
            if c.is_empty() {
                continue;
            }
            let (x, y) = c.split(at);
            a.insert(path.clone(), x);
            b.insert(path.clone(), y);
        }
        (a, b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vedit::project::ItemKind;
    use crate::vedit::SEC;

    fn video() -> Item {
        Item::new(1, 0, ItemKind::Media { asset: 1, src_in: 0, src_out: SEC, video: true, audio: true })
    }

    #[test]
    fn paths_are_unique_and_resolvable() {
        for (i, a) in Prop::ALL.iter().enumerate() {
            for b in &Prop::ALL[i + 1..] {
                assert_ne!(a.info().path, b.info().path);
            }
            assert_eq!(Prop::from_path(a.info().path), Some(*a));
        }
        assert_eq!(Prop::from_path("nada"), None);
    }

    #[test]
    fn get_set_round_trip_and_clamp() {
        let mut it = video();
        for p in Prop::ALL {
            let inf = p.info();
            assert_eq!(p.get(&it), inf.default, "padrão de {}", inf.path);
            let mid = (inf.min + inf.max) / 2.0 + 0.01;
            p.set(&mut it, mid);
            assert!((p.get(&it) - mid).abs() < 1e-6, "{}", inf.path);
            p.set(&mut it, inf.max + 10.0);
            assert_eq!(p.get(&it), inf.max);
            p.set(&mut it, f32::NAN);
            assert_eq!(p.get(&it), inf.default);
        }
    }

    #[test]
    fn keys_on_items() {
        let mut it = video();
        it.effects.push(crate::vedit::project::Effect { kind: EffectKind::Blur, amount: 0.2 });
        assert!(Prop::animatable_for(&it).contains(&Prop::Effect(EffectKind::Blur)));
        assert_eq!(Prop::from_path("effects.blur"), Some(Prop::Effect(EffectKind::Blur)));
        // sem canal: grava o fixo
        it.set_value(Prop::Opacity, 0, 0.5);
        assert_eq!(it.opacity, 0.5);
        // ◆ em 0 e em 1 s com valores diferentes
        assert!(it.toggle_key(Prop::Opacity, 0));
        it.set_value(Prop::Opacity, SEC, 1.0);
        assert_eq!(it.opacity, 0.5, "com canal, o fixo não muda");
        assert!((it.value_at(Prop::Opacity, SEC / 2) - 0.75).abs() < 1e-5);
        assert!((it.at(it.start + SEC / 4).opacity - 0.625).abs() < 1e-5);
        it.toggle_key(Prop::Effect(EffectKind::Blur), 0);
        it.set_value(Prop::Effect(EffectKind::Blur), SEC, 1.0);
        assert!((it.at(SEC / 2).effects[0].amount - 0.6).abs() < 1e-5);
        assert_eq!(it.key_times(), vec![0, SEC]);
        // mover e tirar
        it.move_keys(SEC, SEC / 2, Some(Prop::Opacity));
        assert_eq!(it.channel(Prop::Opacity).unwrap().keys[1].t, SEC + SEC / 2);
        it.remove_keys(0, None);
        assert_eq!(it.key_times(), vec![SEC, SEC + SEC / 2]);
        // tirar a última chave deixa o valor daquele instante fixo
        assert!(!it.toggle_key(Prop::Opacity, SEC + SEC / 2));
        assert!(!it.is_animated(Prop::Opacity) && it.opacity == 1.0);
        // serde: some quando vazio
        let mut plain = video();
        assert!(!serde_json::to_string(&plain).unwrap().contains("channels"));
        plain.toggle_key(Prop::X, 0);
        let back: Item = serde_json::from_str(&serde_json::to_string(&plain).unwrap()).unwrap();
        assert!(back.is_animated(Prop::X));
    }

    #[test]
    fn mask_props() {
        use crate::vedit::mask::{Mask, MaskKind};
        let mut it = video();
        assert!(!Prop::MaskX.applies(&it));
        it.mask = Some(Mask::new(MaskKind::Rect));
        assert!(Prop::animatable_for(&it).contains(&Prop::MaskFeather));
        assert!(Prop::MaskRound.applies(&it));
        for p in Prop::MASK {
            assert_eq!(Prop::from_path(p.info().path), Some(p));
        }
        it.toggle_key(Prop::MaskX, 0);
        it.set_value(Prop::MaskX, SEC, 0.4);
        assert!((it.at(SEC / 2).mask.as_ref().unwrap().x - 0.2).abs() < 1e-5);
        it.mask = Some(Mask::new(MaskKind::Split));
        assert!(!Prop::MaskW.applies(&it) && !Prop::MaskRound.applies(&it) && Prop::MaskRotation.applies(&it));
        let adj = Item::new(3, 0, ItemKind::Adjust { duration: SEC });
        assert!(!Prop::X.applies(&adj) && Prop::Exposure.applies(&adj) && Prop::Opacity.applies(&adj));
    }

    #[test]
    fn applies_and_format() {
        let it = video();
        assert!(Prop::Volume.applies(&it) && Prop::CropLeft.applies(&it));
        let txt = Item::new(2, 0, ItemKind::Text { text: "a".into(), style: Default::default(), duration: SEC });
        assert!(!Prop::Volume.applies(&txt) && !Prop::CropLeft.applies(&txt) && Prop::Scale.applies(&txt));
        assert_eq!(Prop::Opacity.format(0.5), "50%");
        assert_eq!(Prop::Rotation.format(-90.0), "−90°");
        assert_eq!(Prop::Contrast.format(0.2), "+20");
        assert_eq!(Prop::X.format(-0.25), "−25");
    }
}
