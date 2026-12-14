//! Registro das propriedades numéricas de um item.
//!
//! Cada propriedade tem um caminho estável (`"transform.x"`, `"opacity"`…),
//! faixa, valor padrão, como aparece na tela e onde fica no `Item`. O
//! inspetor desenha a partir daqui e os keyframes (fase F3) vão usar o
//! caminho como chave do canal, no mesmo modelo do OpenCut
//! (`animations.channels[caminho]`).

use super::project::Item;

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
        }
    }

    pub fn from_path(path: &str) -> Option<Prop> {
        Prop::ALL.into_iter().find(|p| p.info().path == path)
    }

    /// A propriedade faz sentido para este item?
    pub fn applies(self, it: &Item) -> bool {
        match self {
            Prop::Volume => it.has_audio_part(),
            Prop::CropLeft | Prop::CropTop | Prop::CropRight | Prop::CropBottom => it.is_visual() && !it.is_generated(),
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
        }
    }

    /// Grava o valor (limitado à faixa).
    pub fn set(self, it: &mut Item, v: f32) {
        let inf = self.info();
        let v = if v.is_finite() { v.clamp(inf.min, inf.max) } else { inf.default };
        let slot = match self {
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
