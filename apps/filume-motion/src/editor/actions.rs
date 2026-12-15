//! Registro de ações do editor e mapa de atalhos.
//!
//! Toda ação que o usuário pode disparar (teclado, menu, barra, menu de
//! contexto) está na tabela `DEFS`, com nome, categoria e atalhos padrão,
//! no modelo do `actions/definitions.ts` do OpenCut. Há dois perfis de
//! atalhos: "Padrão" (CapCut/Clipchamp) e "Premiere"; o usuário pode trocar
//! qualquer atalho, e as trocas ficam gravadas por cima do perfil.

use egui::{Key, Modifiers};
use filume_core as core;
use std::collections::HashMap;

const PROFILE_KEY: &str = "motion.atalhos.perfil";
const CUSTOM_KEY: &str = "motion.atalhos";

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Action {
    Undo,
    Redo,
    Save,
    SaveAs,
    NewProject,
    OpenProject,
    Export,
    Home,
    Copy,
    Cut,
    Paste,
    Duplicate,
    Delete,
    SelectAll,
    Deselect,
    Group,
    Ungroup,
    Split,
    SplitDeleteLeft,
    SplitDeleteRight,
    TogglePlay,
    FrameBack,
    FrameForward,
    SecondBack,
    SecondForward,
    GoStart,
    GoEnd,
    ZoomIn,
    ZoomOut,
    ZoomFit,
    ToggleSnap,
    ToggleMagnetic,
    Shortcuts,
    ToolSelect,
    ToolRazor,
    ToolRoll,
    ToolSlip,
    ToolSlide,
    ToggleRipple,
    RippleDelete,
    ShuttleBack,
    ShuttleStop,
    ShuttleForward,
    MarkIn,
    MarkOut,
    ClearInOut,
    GoIn,
    GoOut,
    Lift,
    Extract,
    Insert,
    Overwrite,
    AddMarker,
    NextMarker,
    PrevMarker,
    FreezeFrame,
    Reverse,
    RestoreAudio,
    ToggleKeyframe,
    NextKeyframe,
    PrevKeyframe,
    MakeCompound,
    BreakCompound,
    EnterCompound,
    LeaveCompound,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Category {
    Project,
    Edit,
    Timeline,
    Tools,
    Marks,
    Playback,
    View,
}

impl Category {
    pub const ALL: [Category; 7] = [Category::Project, Category::Edit, Category::Timeline, Category::Tools, Category::Marks, Category::Playback, Category::View];
    pub fn name(self) -> &'static str {
        match self {
            Category::Project => "Projeto",
            Category::Edit => "Edição",
            Category::Timeline => "Linha do tempo",
            Category::Tools => "Ferramentas",
            Category::Marks => "Marcas e marcadores",
            Category::Playback => "Reprodução",
            Category::View => "Exibição",
        }
    }
}

pub struct Def {
    pub action: Action,
    /// Nome estável (gravado nas configurações).
    pub id: &'static str,
    pub label: &'static str,
    pub category: Category,
    /// Atalhos do perfil Padrão.
    pub keys: &'static [&'static str],
    /// Atalhos do perfil Premiere, quando diferem.
    pub premiere: Option<&'static [&'static str]>,
    /// Repete enquanto a tecla fica apertada.
    pub repeat: bool,
}

const fn d(action: Action, id: &'static str, label: &'static str, category: Category, keys: &'static [&'static str]) -> Def {
    Def { action, id, label, category, keys, premiere: None, repeat: false }
}

const fn pr(mut def: Def, keys: &'static [&'static str]) -> Def {
    def.premiere = Some(keys);
    def
}

const fn rep(mut def: Def) -> Def {
    def.repeat = true;
    def
}

use Action as A;
use Category as C;

pub const DEFS: &[Def] = &[
    d(A::NewProject, "projeto.novo", "Novo projeto", C::Project, &["Ctrl+N"]),
    d(A::OpenProject, "projeto.abrir", "Abrir projeto", C::Project, &["Ctrl+O"]),
    d(A::Save, "projeto.salvar", "Salvar", C::Project, &["Ctrl+S"]),
    d(A::SaveAs, "projeto.salvar_como", "Salvar como", C::Project, &["Ctrl+Shift+S"]),
    pr(d(A::Export, "projeto.exportar", "Exportar", C::Project, &["Ctrl+E"]), &["Ctrl+M"]),
    d(A::Home, "projeto.inicio", "Voltar para o início (projetos)", C::Project, &[]),
    d(A::Undo, "editar.desfazer", "Desfazer", C::Edit, &["Ctrl+Z"]),
    pr(d(A::Redo, "editar.refazer", "Refazer", C::Edit, &["Ctrl+Y", "Ctrl+Shift+Z"]), &["Ctrl+Shift+Z"]),
    d(A::Copy, "editar.copiar", "Copiar", C::Edit, &["Ctrl+C"]),
    d(A::Cut, "editar.recortar", "Recortar", C::Edit, &["Ctrl+X"]),
    d(A::Paste, "editar.colar", "Colar no cursor", C::Edit, &["Ctrl+V"]),
    d(A::Duplicate, "editar.duplicar", "Duplicar", C::Edit, &["Ctrl+D"]),
    d(A::Delete, "editar.excluir", "Excluir", C::Edit, &["Delete", "Backspace"]),
    d(A::SelectAll, "editar.selecionar_tudo", "Selecionar tudo", C::Edit, &["Ctrl+A"]),
    pr(d(A::Deselect, "editar.desselecionar", "Tirar a seleção", C::Edit, &["Escape"]), &["Ctrl+Shift+A", "Escape"]),
    d(A::Group, "editar.agrupar", "Agrupar", C::Edit, &["Ctrl+G"]),
    d(A::Ungroup, "editar.desagrupar", "Desagrupar", C::Edit, &["Ctrl+Shift+G"]),
    d(A::MakeCompound, "editar.composto", "Criar composto com a seleção (sequência aninhada)", C::Edit, &["Alt+G"]),
    d(A::BreakCompound, "editar.desfazer_composto", "Desfazer o composto (itens voltam para a linha do tempo)", C::Edit, &["Alt+Shift+G"]),
    d(A::EnterCompound, "editar.abrir_composto", "Abrir o composto para editar", C::Edit, &["Alt+Enter"]),
    d(A::LeaveCompound, "editar.fechar_composto", "Voltar do composto para a linha do tempo de fora", C::Edit, &["Alt+Backspace"]),
    pr(d(A::Split, "timeline.dividir", "Dividir no cursor", C::Timeline, &["S", "Ctrl+B"]), &["Ctrl+K"]),
    d(A::SplitDeleteLeft, "timeline.apagar_esquerda", "Dividir e apagar à esquerda", C::Timeline, &["Q"]),
    d(A::SplitDeleteRight, "timeline.apagar_direita", "Dividir e apagar à direita", C::Timeline, &["W"]),
    pr(d(A::ToggleSnap, "timeline.encaixe", "Ligar/desligar o encaixe (ímã)", C::Timeline, &["N"]), &["S"]),
    d(A::ToggleMagnetic, "timeline.magnetica", "Ligar/desligar a trilha principal magnética", C::Timeline, &[]),
    d(A::TogglePlay, "play.tocar", "Reproduzir/pausar", C::Playback, &["Space"]),
    rep(d(A::FrameBack, "play.quadro_anterior", "Quadro anterior", C::Playback, &["ArrowLeft"])),
    rep(d(A::FrameForward, "play.quadro_seguinte", "Próximo quadro", C::Playback, &["ArrowRight"])),
    rep(d(A::SecondBack, "play.voltar_1s", "Voltar 1 segundo", C::Playback, &["Shift+ArrowLeft"])),
    rep(d(A::SecondForward, "play.avancar_1s", "Avançar 1 segundo", C::Playback, &["Shift+ArrowRight"])),
    d(A::GoStart, "play.inicio", "Ir para o começo", C::Playback, &["Home"]),
    d(A::GoEnd, "play.fim", "Ir para o fim", C::Playback, &["End"]),
    pr(rep(d(A::ZoomIn, "ver.aproximar", "Aproximar a linha do tempo", C::View, &["Ctrl+Plus", "Ctrl+Equals"])), &["Equals", "Plus"]),
    pr(rep(d(A::ZoomOut, "ver.afastar", "Afastar a linha do tempo", C::View, &["Ctrl+Minus"])), &["Minus"]),
    pr(d(A::ZoomFit, "ver.ajustar", "Ajustar a linha do tempo à janela", C::View, &["Ctrl+Num0"]), &["Backslash"]),
    d(A::Shortcuts, "ver.atalhos", "Atalhos de teclado", C::View, &["Ctrl+Alt+K"]),
    pr(d(A::ToolSelect, "ferramenta.selecao", "Ferramenta Seleção", C::Tools, &["A"]), &["V"]),
    pr(d(A::ToolRazor, "ferramenta.navalha", "Ferramenta Navalha (corta onde clicar)", C::Tools, &["B"]), &["C"]),
    pr(d(A::ToolRoll, "ferramenta.roll", "Ferramenta Roll (move o ponto de corte)", C::Tools, &["R"]), &["N"]),
    d(A::ToolSlip, "ferramenta.slip", "Ferramenta Slip (troca o trecho do clipe)", C::Tools, &["Y"]),
    d(A::ToolSlide, "ferramenta.slide", "Ferramenta Slide (desliza entre os vizinhos)", C::Tools, &["U"]),
    d(A::ToggleRipple, "timeline.ripple", "Ligar/desligar o modo ripple", C::Timeline, &["Ctrl+Shift+R"]),
    d(A::RippleDelete, "timeline.excluir_ripple", "Excluir e puxar os seguintes (ripple)", C::Timeline, &["Shift+Delete"]),
    d(A::FreezeFrame, "timeline.congelar", "Congelar quadro", C::Timeline, &["Alt+F"]),
    d(A::Reverse, "timeline.reverter", "Reverter o clipe (de trás para frente)", C::Timeline, &[]),
    d(A::RestoreAudio, "timeline.recuperar_audio", "Recuperar o áudio separado", C::Timeline, &[]),
    d(A::Insert, "timeline.inserir", "Inserir o arquivo escolhido no cursor", C::Timeline, &["Comma"]),
    d(A::Overwrite, "timeline.sobrescrever", "Sobrescrever com o arquivo escolhido no cursor", C::Timeline, &["Period"]),
    d(A::MarkIn, "marcas.entrada", "Marcar entrada", C::Marks, &["I"]),
    d(A::MarkOut, "marcas.saida", "Marcar saída", C::Marks, &["O"]),
    d(A::ClearInOut, "marcas.limpar", "Limpar entrada e saída", C::Marks, &["Ctrl+Shift+X"]),
    d(A::GoIn, "marcas.ir_entrada", "Ir para a entrada", C::Marks, &["Shift+I"]),
    d(A::GoOut, "marcas.ir_saida", "Ir para a saída", C::Marks, &["Shift+O"]),
    d(A::Lift, "marcas.levantar", "Levantar o trecho marcado (deixa o vão)", C::Marks, &["Semicolon"]),
    d(A::Extract, "marcas.extrair", "Extrair o trecho marcado (fecha o vão)", C::Marks, &["Quote"]),
    d(A::AddMarker, "marcas.marcador", "Adicionar marcador", C::Marks, &["M"]),
    d(A::NextMarker, "marcas.proximo", "Próximo marcador", C::Marks, &["Shift+M"]),
    d(A::PrevMarker, "marcas.anterior", "Marcador anterior", C::Marks, &["Ctrl+Shift+M"]),
    d(A::ToggleKeyframe, "keyframe.alternar", "Pôr/tirar keyframe no cursor (propriedades animadas)", C::Timeline, &["Alt+K"]),
    rep(d(A::NextKeyframe, "keyframe.proximo", "Próximo keyframe do clipe", C::Timeline, &["Alt+ArrowRight"])),
    rep(d(A::PrevKeyframe, "keyframe.anterior", "Keyframe anterior do clipe", C::Timeline, &["Alt+ArrowLeft"])),
    d(A::ShuttleBack, "play.j", "Tocar para trás (J; repita para acelerar)", C::Playback, &["J"]),
    d(A::ShuttleStop, "play.k", "Parar (K)", C::Playback, &["K"]),
    d(A::ShuttleForward, "play.l", "Tocar para a frente (L; repita para acelerar)", C::Playback, &["L"]),
];

pub fn def(a: Action) -> &'static Def {
    DEFS.iter().find(|d| d.action == a).expect("ação sem definição")
}

/// Tecla com modificadores.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Chord {
    pub key: Key,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Chord {
    pub fn new(key: Key, m: Modifiers) -> Chord {
        Chord { key, ctrl: m.command || m.ctrl, shift: m.shift, alt: m.alt }
    }

    pub fn modifiers(&self) -> Modifiers {
        let mut m = Modifiers::NONE;
        if self.ctrl {
            m = m | Modifiers::COMMAND;
        }
        if self.shift {
            m = m | Modifiers::SHIFT;
        }
        if self.alt {
            m = m | Modifiers::ALT;
        }
        m
    }

    /// "Ctrl+Shift+Z" (formato gravado).
    pub fn parse(s: &str) -> Option<Chord> {
        let mut c = Chord { key: Key::A, ctrl: false, shift: false, alt: false };
        let mut key = None;
        for part in s.split('+').map(str::trim) {
            match part {
                "Ctrl" => c.ctrl = true,
                "Shift" => c.shift = true,
                "Alt" => c.alt = true,
                "" => key = Some(Key::Plus), // "Ctrl++"
                // "Num0".."Num9" também valem (o nome da tecla é só o dígito)
                k => key = Some(Key::from_name(k.strip_prefix("Num").filter(|d| d.len() == 1).unwrap_or(k))?),
            }
        }
        c.key = key?;
        Some(c)
    }

    pub fn to_text(&self) -> String {
        let mut s = String::new();
        for (on, n) in [(self.ctrl, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+")] {
            if on {
                s.push_str(n);
            }
        }
        s.push_str(self.key.name());
        s
    }

    /// Para mostrar ("Ctrl + Shift + Z", "←", "Espaço").
    pub fn label(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        let k = match self.key {
            Key::ArrowLeft => "←",
            Key::ArrowRight => "→",
            Key::ArrowUp => "↑",
            Key::ArrowDown => "↓",
            Key::Space => "Espaço",
            Key::Escape => "Esc",
            Key::Plus => "+",
            Key::Minus => "-",
            Key::Equals => "=",
            Key::Backslash => "\\",
            Key::Slash => "/",
            Key::Semicolon => ";",
            Key::Quote => "'",
            Key::Comma => ",",
            Key::Period => ".",
            Key::Delete => "Del",
            Key::Num0 => "0",
            Key::Num1 => "1",
            Key::Num2 => "2",
            Key::Num3 => "3",
            Key::Num4 => "4",
            Key::Num5 => "5",
            Key::Num6 => "6",
            Key::Num7 => "7",
            Key::Num8 => "8",
            Key::Num9 => "9",
            k => k.name(),
        };
        parts.push(k);
        parts.join(" + ")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    Default,
    Premiere,
}

impl Profile {
    pub fn name(self) -> &'static str {
        match self {
            Profile::Default => "Padrão",
            Profile::Premiere => "Premiere",
        }
    }
}

pub struct Keymap {
    pub profile: Profile,
    /// Atalhos trocados pelo usuário (por cima do perfil).
    custom: HashMap<Action, Vec<Chord>>,
}

impl Keymap {
    pub fn load() -> Keymap {
        let profile = match core::settings::get(PROFILE_KEY).as_deref() {
            Some("premiere") => Profile::Premiere,
            _ => Profile::Default,
        };
        let mut k = Keymap { profile, custom: HashMap::new() };
        k.custom = parse_custom(&core::settings::get(CUSTOM_KEY).unwrap_or_default());
        k
    }

    fn save(&self) {
        let _ = core::settings::set(PROFILE_KEY, if self.profile == Profile::Premiere { "premiere" } else { "padrao" });
        let _ = core::settings::set(CUSTOM_KEY, &format_custom(&self.custom));
    }

    pub fn set_profile(&mut self, p: Profile) {
        self.profile = p;
        self.save();
    }

    /// Atalhos do perfil (sem as trocas do usuário).
    pub fn profile_chords(&self, a: Action) -> Vec<Chord> {
        let df = def(a);
        let list = match (self.profile, df.premiere) {
            (Profile::Premiere, Some(p)) => p,
            _ => df.keys,
        };
        list.iter().filter_map(|s| Chord::parse(s)).collect()
    }

    pub fn chords(&self, a: Action) -> Vec<Chord> {
        self.custom.get(&a).cloned().unwrap_or_else(|| self.profile_chords(a))
    }

    pub fn is_custom(&self, a: Action) -> bool {
        self.custom.contains_key(&a)
    }

    /// Texto do primeiro atalho ("" se não tiver).
    pub fn hint(&self, a: Action) -> String {
        self.chords(a).first().map(|c| c.label()).unwrap_or_default()
    }

    /// "Dividir no cursor (S)".
    pub fn tip(&self, text: &str, a: Action) -> String {
        let h = self.hint(a);
        if h.is_empty() {
            text.to_string()
        } else {
            format!("{text} ({h})")
        }
    }

    pub fn lookup(&self, c: Chord) -> Option<Action> {
        DEFS.iter().map(|d| d.action).find(|a| self.chords(*a).contains(&c))
    }

    /// Dá o atalho `c` à ação `a`, tirando-o de quem o usava. Devolve quem perdeu.
    pub fn assign(&mut self, a: Action, c: Chord) -> Option<Action> {
        let other = self.lookup(c).filter(|o| *o != a);
        if let Some(o) = other {
            let mut v = self.chords(o);
            v.retain(|x| *x != c);
            self.custom.insert(o, v);
        }
        let mut v = self.chords(a);
        if !v.contains(&c) {
            v.insert(0, c);
        }
        self.custom.insert(a, v);
        self.normalize();
        self.save();
        other
    }

    pub fn remove(&mut self, a: Action, c: Chord) {
        let mut v = self.chords(a);
        v.retain(|x| *x != c);
        self.custom.insert(a, v);
        self.normalize();
        self.save();
    }

    pub fn reset(&mut self, a: Action) {
        self.custom.remove(&a);
        self.save();
    }

    pub fn reset_all(&mut self) {
        self.custom.clear();
        self.save();
    }

    /// Tira das trocas o que ficou igual ao perfil.
    fn normalize(&mut self) {
        let same: Vec<Action> = self.custom.iter().filter(|(a, v)| **v == self.profile_chords(**a)).map(|(a, _)| *a).collect();
        for a in same {
            self.custom.remove(&a);
        }
    }
}

fn parse_custom(s: &str) -> HashMap<Action, Vec<Chord>> {
    let mut out = HashMap::new();
    for line in s.lines() {
        let Some((id, keys)) = line.split_once('=') else { continue };
        let Some(df) = DEFS.iter().find(|d| d.id == id.trim()) else { continue };
        let v: Vec<Chord> = keys.split(',').filter(|k| !k.trim().is_empty()).filter_map(Chord::parse).collect();
        out.insert(df.action, v);
    }
    out
}

fn format_custom(m: &HashMap<Action, Vec<Chord>>) -> String {
    let mut lines: Vec<String> = DEFS
        .iter()
        .filter_map(|d| m.get(&d.action).map(|v| format!("{}={}", d.id, v.iter().map(|c| c.to_text()).collect::<Vec<_>>().join(","))))
        .collect();
    lines.sort();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(p: Profile) -> Keymap {
        Keymap { profile: p, custom: HashMap::new() }
    }

    #[test]
    fn every_default_parses_and_is_unique() {
        for p in [Profile::Default, Profile::Premiere] {
            let k = map(p);
            let mut seen: HashMap<Chord, Action> = HashMap::new();
            for d in DEFS {
                let list = match (p, d.premiere) {
                    (Profile::Premiere, Some(x)) => x,
                    _ => d.keys,
                };
                assert_eq!(k.profile_chords(d.action).len(), list.len(), "atalho inválido em {}", d.id);
                for c in k.profile_chords(d.action) {
                    if let Some(o) = seen.insert(c, d.action) {
                        panic!("{} repetido em {:?} e {:?} ({})", c.label(), o, d.action, p.name());
                    }
                }
            }
        }
        // ids únicos
        for (i, a) in DEFS.iter().enumerate() {
            assert!(DEFS[i + 1..].iter().all(|b| b.id != a.id && b.action != a.action), "{}", a.id);
        }
    }

    #[test]
    fn profiles_differ_where_premiere_does() {
        let (a, b) = (map(Profile::Default), map(Profile::Premiere));
        let s = Chord { key: Key::S, ctrl: false, shift: false, alt: false };
        assert_eq!(a.lookup(s), Some(Action::Split));
        assert_eq!(b.lookup(s), Some(Action::ToggleSnap));
        assert_eq!(b.hint(Action::Split), "Ctrl + K");
        assert_eq!(a.hint(Action::FrameBack), "←");
    }

    #[test]
    fn chord_text_round_trip() {
        for t in ["Ctrl+Shift+Z", "Space", "Ctrl+Plus", "Alt+ArrowLeft", "Ctrl+Num0", "Semicolon", "Quote", "Comma", "Period"] {
            let c = Chord::parse(t).unwrap();
            assert_eq!(Chord::parse(&c.to_text()), Some(c), "{t}");
        }
        assert_eq!(Chord::parse("Ctrl+Nada"), None);
    }

    #[test]
    fn custom_assign_steals_and_persists_as_text() {
        let mut k = map(Profile::Default);
        let c = Chord::parse("S").unwrap();
        // sem gravar nas configurações: só a lógica
        let other = k.lookup(c).filter(|o| *o != Action::ToggleSnap);
        assert_eq!(other, Some(Action::Split));
        let mut v = k.chords(Action::Split);
        v.retain(|x| *x != c);
        k.custom.insert(Action::Split, v);
        k.custom.insert(Action::ToggleSnap, vec![c]);
        assert_eq!(k.lookup(c), Some(Action::ToggleSnap));
        assert_eq!(k.hint(Action::Split), "Ctrl + B");
        let text = format_custom(&k.custom);
        let back = parse_custom(&text);
        assert_eq!(back, k.custom);
        k.custom.insert(Action::Split, k.profile_chords(Action::Split));
        k.normalize();
        assert!(!k.is_custom(Action::Split));
    }
}
