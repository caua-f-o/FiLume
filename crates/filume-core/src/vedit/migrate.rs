//! Atualização do formato `.fimotion` entre versões.
//!
//! Cada passo recebe o JSON de uma versão e devolve o da seguinte, sem
//! depender das structs atuais (que mudam). Assim um projeto gravado em
//! qualquer versão antiga abre na atual. Para mudar o formato:
//! 1. suba `project::VERSION`;
//! 2. acrescente o passo no fim de `STEPS`;
//! 3. escreva um teste com um JSON real da versão anterior.

use super::project::{Project, VERSION};
use crate::Result;
use serde_json::Value;

/// `STEPS[i]` leva da versão `i + 1` para a `i + 2`.
const STEPS: [fn(&mut Value); 2] = [v1_to_v2, v2_to_v3];

/// Lê um projeto de qualquer versão, atualizando-o para a atual.
pub fn parse(text: &str) -> Result<Project> {
    let mut v: Value = serde_json::from_str(text).map_err(|e| format!("o arquivo não é um projeto do FiMotion válido ({e})"))?;
    upgrade(&mut v)?;
    serde_json::from_value(v).map_err(|e| format!("o arquivo não é um projeto do FiMotion válido ({e})"))
}

/// Atualiza o JSON até a versão atual.
pub fn upgrade(v: &mut Value) -> Result<()> {
    let Some(obj) = v.as_object() else { return Err("o arquivo não é um projeto do FiMotion válido".into()) };
    let mut ver = obj.get("version").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as u32;
    if ver > VERSION {
        return Err("o projeto foi criado numa versão mais nova do FiMotion; atualize o app para abri-lo".into());
    }
    while ver < VERSION {
        STEPS[(ver - 1) as usize](v);
        ver += 1;
        v["version"] = Value::from(ver);
    }
    Ok(())
}

/// O item (JSON) é vídeo ou foto?
fn is_base(item: &Value) -> bool {
    let kind = &item["kind"];
    kind.get("Image").is_some() || kind.get("Media").and_then(|m| m.get("video")).and_then(|b| b.as_bool()) == Some(true)
}

/// v1 → v2: trilha principal explícita e trilha magnética.
///
/// A principal passa a ser a mais de baixo com vídeo/foto (era o critério
/// implícito). A trilha magnética fica desligada, para não mexer na
/// posição dos clipes de projetos que já existiam.
fn v1_to_v2(v: &mut Value) {
    if let Some(tracks) = v.get_mut("tracks").and_then(|t| t.as_array_mut()) {
        let main = tracks
            .iter()
            .rposition(|t| t["items"].as_array().is_some_and(|items| items.iter().any(is_base)))
            .or_else(|| tracks.len().checked_sub(1));
        if let Some(i) = main {
            tracks[i]["main"] = Value::Bool(true);
        }
    }
    v["magnetic"] = Value::Bool(false);
}

/// v2 → v3 (F6): legendas, palavras, ducking, redução de ruído e compostos.
/// Tudo é campo novo com valor padrão; a versão sobe para que um FiMotion
/// antigo recuse o arquivo em vez de perder o que não conhece.
fn v2_to_v3(_v: &mut Value) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Projeto como o FiMotion da versão 1 gravava (trecho real, sem caminhos).
    const V1: &str = r#"{
      "version": 1,
      "name": "Antigo",
      "canvas": {"width": 1280, "height": 720, "fps_num": 30, "fps_den": 1, "background": {"Color": [0,0,0,255]}},
      "assets": [{"id": 1, "path": "/nao/existe/a.mp4", "rel": null, "kind": "Video", "duration": 10000000,
                  "width": 1280, "height": 720, "fps": 30.0, "has_audio": true, "has_video": true}],
      "tracks": [
        {"id": 5, "items": [{"id": 6, "start": 500000, "kind": {"Text": {"text": "Oi", "style": {"font": "Arial", "size": 0.08,
          "color": [255,255,255,255], "bold": true, "background": null, "align": "Center"}, "duration": 2000000}}}]},
        {"id": 2, "items": [
          {"id": 3, "start": 0, "kind": {"Media": {"asset": 1, "src_in": 0, "src_out": 4000000, "video": true, "audio": true}}},
          {"id": 4, "start": 6000000, "kind": {"Media": {"asset": 1, "src_in": 4000000, "src_out": 8000000, "video": true, "audio": true}}}
        ], "muted": false, "hidden": false},
        {"id": 7, "items": [{"id": 8, "start": 0, "kind": {"Media": {"asset": 1, "src_in": 0, "src_out": 3000000, "video": false, "audio": true}}}]}
      ],
      "next_id": 9
    }"#;

    #[test]
    fn v1_opens_with_main_track_and_same_layout() {
        let p = parse(V1).unwrap();
        assert_eq!(p.version, VERSION);
        assert!(!p.magnetic, "projetos antigos não podem ter os clipes mexidos");
        assert_eq!(p.tracks.iter().filter(|t| t.main).count(), 1);
        assert!(p.tracks[1].main, "a trilha do vídeo vira a principal");
        assert_eq!(p.main_track(), 1);
        // o vão entre os clipes continua lá
        assert_eq!(p.tracks[1].items[1].start, 6_000_000);
        assert_eq!(p.tracks[0].items[0].start, 500_000);
    }

    #[test]
    fn v1_only_audio_marks_last_track() {
        let mut v: Value = serde_json::from_str(V1).unwrap();
        v["tracks"] = serde_json::json!([{"id": 7, "items": [{"id": 8, "start": 0, "kind": {"Media": {"asset": 1, "src_in": 0, "src_out": 3000000, "video": false, "audio": true}}}]}]);
        upgrade(&mut v).unwrap();
        assert_eq!(v["tracks"][0]["main"], Value::Bool(true));
        assert_eq!(v["version"], Value::from(VERSION));
    }

    #[test]
    fn newer_versions_are_refused() {
        let mut v: Value = serde_json::from_str(V1).unwrap();
        v["version"] = Value::from(VERSION + 1);
        let err = parse(&v.to_string()).unwrap_err();
        assert!(err.contains("mais nova"));
    }

    #[test]
    fn current_version_round_trips() {
        let mut p = parse(V1).unwrap();
        p.magnetic = true;
        let text = serde_json::to_string(&p).unwrap();
        let q = parse(&text).unwrap();
        assert_eq!(p, q);
        // a principal continua sendo a mesma depois de gravar e abrir
        assert_eq!(q.main_track(), 1);
    }

    #[test]
    fn steps_cover_every_version() {
        assert_eq!(STEPS.len() as u32, VERSION - 1);
    }
}
