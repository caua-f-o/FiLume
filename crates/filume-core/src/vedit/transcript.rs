//! Transcrição no editor: as palavras faladas de cada arquivo (whisper, com
//! cache em disco) levadas para o tempo da timeline. Base das legendas
//! automáticas, da edição pela transcrição e da remoção de vícios de fala.

use super::project::{CapWord, ItemKind, Project, TextStyle, MIN_LEN};
use crate::speech::{self, Transcript};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Palavra no tempo da timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct TWord {
    /// Item de onde a fala vem.
    pub item: u64,
    pub t0: i64,
    pub t1: i64,
    pub text: String,
    pub prob: f32,
    pub space_before: bool,
}

// ------------------------------------------------------------------ cache

fn cache_file(media: &Path, lang: &str, model: &str) -> Option<PathBuf> {
    let key = super::proxy::file_key(media)?;
    Some(super::proxy::cache_dir().join("transcricoes").join(format!("{key}-{model}-{lang}.json")))
}

/// Transcrição já feita deste arquivo (qualquer idioma/modelo; prefere o pedido).
pub fn cached(media: &Path, lang: &str, model: &str) -> Option<Transcript> {
    if let Some(f) = cache_file(media, lang, model) {
        if let Ok(s) = std::fs::read_to_string(&f) {
            if let Ok(t) = serde_json::from_str(&s) {
                return Some(t);
            }
        }
    }
    // outra combinação já feita para o mesmo arquivo
    let key = super::proxy::file_key(media)?;
    let dir = super::proxy::cache_dir().join("transcricoes");
    let mut found: Vec<PathBuf> = std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&key))).collect();
    found.sort();
    found.iter().find_map(|f| serde_json::from_str(&std::fs::read_to_string(f).ok()?).ok())
}

pub fn store(media: &Path, lang: &str, model: &str, t: &Transcript) {
    let Some(f) = cache_file(media, lang, model) else { return };
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(s) = serde_json::to_string(t) {
        let tmp = f.with_extension("tmp");
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, &f);
        }
    }
}

// ------------------------------------------------------------------ timeline

/// Um pedaço do tempo de um item até a timeline: (início, src_in, src_out, velocidade).
type Hop = (i64, i64, i64, f64);

/// Fonte de fala: item de fora (na timeline atual), arquivo e o caminho de
/// tempos do clipe até a timeline (o clipe primeiro, depois cada composto).
struct Voice {
    item: u64,
    asset: u64,
    hops: Vec<Hop>,
}

fn voices(p: &Project, tracks: &[super::project::Track], depth: usize, top: Option<u64>, up: &[Hop], out: &mut Vec<Voice>) {
    for tr in tracks {
        if tr.muted {
            continue;
        }
        for it in &tr.items {
            if it.muted {
                continue;
            }
            match &it.kind {
                ItemKind::Media { asset, audio: true, src_in, src_out, .. } => {
                    if (it.volume > 0.0 || it.is_animated(super::props::Prop::Volume)) && p.asset(*asset).is_some_and(|a| a.has_audio) {
                        let mut hops = vec![(it.start, *src_in, *src_out, it.speed.max(0.01))];
                        hops.extend_from_slice(up);
                        out.push(Voice { item: top.unwrap_or(it.id), asset: *asset, hops });
                    }
                }
                ItemKind::Compound { seq, src_in, src_out } if depth < 6 && !p.open.contains(seq) => {
                    if let Some(inner) = p.seq_tracks(*seq) {
                        let mut chain = vec![(it.start, *src_in, *src_out, it.speed.max(0.01))];
                        chain.extend_from_slice(up);
                        voices(p, inner, depth + 1, Some(top.unwrap_or(it.id)), &chain, out);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Itens com som audível (de cima para baixo), com o arquivo de cada um.
/// A fala de dentro de um composto conta como do composto.
pub fn audible(p: &Project) -> Vec<(u64, u64)> {
    let mut v = Vec::new();
    voices(p, &p.tracks, 0, None, &[], &mut v);
    v.into_iter().map(|x| (x.item, x.asset)).collect()
}

/// Arquivos (sem repetir) cuja fala aparece na timeline.
pub fn audible_assets(p: &Project) -> Vec<u64> {
    let mut v: Vec<u64> = Vec::new();
    for (_, a) in audible(p) {
        if !v.contains(&a) {
            v.push(a);
        }
    }
    v
}

/// Leva um instante do arquivo até a timeline pelo caminho; `None` se cair
/// fora de algum trecho usado.
fn through(hops: &[Hop], s: i64) -> Option<i64> {
    let mut t = s;
    for &(start, a, b, sp) in hops {
        if t < a || t > b {
            return None;
        }
        t = start + (((t - a) as f64) / sp).round() as i64;
    }
    Some(t)
}

/// As palavras de todos os itens audíveis, no tempo da timeline, em ordem.
/// Onde dois itens falam ao mesmo tempo, fica a palavra que começou antes.
pub fn timeline_words(p: &Project, ts: &HashMap<u64, Transcript>) -> Vec<TWord> {
    let mut vs = Vec::new();
    voices(p, &p.tracks, 0, None, &[], &mut vs);
    let mut out: Vec<TWord> = Vec::new();
    for v in vs {
        let Some(t) = ts.get(&v.asset) else { continue };
        for w in t.words() {
            let (s0, s1) = ((w.start * 1e6).round() as i64, (w.end * 1e6).round() as i64);
            // o meio da palavra precisa estar no trecho usado; as pontas são presas a ele
            let mid = (s0 + s1) / 2;
            let Some(_) = through(&v.hops, mid) else { continue };
            let clampi = |s: i64| {
                let (_, a, b, _) = v.hops[0];
                s.clamp(a, b)
            };
            let (Some(t0), Some(t1)) = (through_clamped(&v.hops, clampi(s0)), through_clamped(&v.hops, clampi(s1))) else { continue };
            out.push(TWord { item: v.item, t0, t1: t1.max(t0 + 1), text: w.text.clone(), prob: w.prob, space_before: w.space_before });
        }
    }
    out.sort_by_key(|w| (w.t0, w.t1));
    let mut kept: Vec<TWord> = Vec::with_capacity(out.len());
    for w in out {
        if let Some(l) = kept.last() {
            let ov = l.t1.min(w.t1) - w.t0.max(l.t0);
            if ov > (w.t1 - w.t0) / 2 {
                continue;
            }
        }
        kept.push(w);
    }
    kept
}

/// Como `through`, mas prende o tempo a cada trecho em vez de recusar.
fn through_clamped(hops: &[Hop], s: i64) -> Option<i64> {
    let mut t = s;
    for &(start, a, b, sp) in hops {
        t = start + (((t.clamp(a, b) - a) as f64) / sp).round() as i64;
    }
    Some(t)
}

/// Vícios de linguagem e hesitações comuns (pt, en, es).
pub fn is_filler(word: &str) -> bool {
    const F: &[&str] = &[
        "é", "éé", "ééé", "hã", "hãã", "ãh", "ahn", "ah", "aham", "hum", "hmm", "hm", "mm", "uhm", "uh", "um", "er", "erm", "eh", "ehh", "né",
        "tipo", "tá", "então", "assim", "like", "eee", "ãã", "ããã", "ehm", "este", "bueno", "pues",
    ];
    let w: String = word.chars().filter(|c| c.is_alphabetic()).collect::<String>().to_lowercase();
    !w.is_empty() && F.contains(&w.as_str())
}

/// Hesitações puras (seguras para remover sozinhas): sons sem sentido.
pub fn is_hesitation(word: &str) -> bool {
    // "um" fica de fora: em português e espanhol é artigo (ver `filler_at`)
    const H: &[&str] = &["éé", "ééé", "hã", "hãã", "ãh", "ahn", "hum", "hmm", "hm", "mm", "uhm", "uh", "er", "erm", "ehh", "eee", "ãã", "ããã", "ehm"];
    let w: String = word.chars().filter(|c| c.is_alphabetic()).collect::<String>().to_lowercase();
    H.contains(&w.as_str())
}

fn norm_word(w: &str) -> String {
    w.chars().filter(|c| c.is_alphabetic()).collect::<String>().to_lowercase()
}

/// A palavra `i` é vício de linguagem *neste lugar*? Sons de hesitação
/// sempre; palavras que também têm sentido ("é", "um", "tipo", "né",
/// "então", "assim"...) só quando soltas: com vírgula/reticências ou com
/// pausa antes e depois (em "simpatia é o sentimento" o "é" é verbo).
pub fn filler_at(words: &[TWord], i: usize) -> bool {
    let Some(w) = words.get(i) else { return false };
    if is_hesitation(&w.text) {
        return true;
    }
    if !is_filler(&w.text) && norm_word(&w.text) != "um" {
        return false;
    }
    let raw = w.text.trim();
    let punct = raw.ends_with(',') || raw.ends_with("...") || raw.ends_with('…') || raw.ends_with('?') && norm_word(raw) == "né";
    const GAP: i64 = 300_000;
    let before = i == 0 || w.t0 - words[i - 1].t1 >= GAP || words[i - 1].text.trim_end().ends_with([',', '.', '?', '!', '…']);
    let after = i + 1 >= words.len() || words[i + 1].t0 - w.t1 >= GAP;
    punct && before || before && after
}

/// Junta intervalos [a, b) que se tocam ou se sobrepõem (em ordem).
pub fn merge(mut r: Vec<(i64, i64)>, join: i64) -> Vec<(i64, i64)> {
    r.retain(|(a, b)| b > a);
    r.sort();
    let mut out: Vec<(i64, i64)> = Vec::new();
    for (a, b) in r {
        match out.last_mut() {
            Some(l) if a <= l.1 + join => l.1 = l.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Trecho da timeline a cortar para apagar as palavras `sel` (índices em
/// `words`): do fim da palavra anterior ao começo da seguinte, sem comer a
/// respiração das vizinhas (no máximo `pad` de silêncio de cada lado fica).
pub fn cut_for(words: &[TWord], sel: &[usize]) -> Vec<(i64, i64)> {
    let pad = 60_000;
    let mut idx: Vec<usize> = sel.iter().copied().filter(|&i| i < words.len()).collect();
    idx.sort();
    idx.dedup();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for i in idx {
        match runs.last_mut() {
            Some(r) if r.1 + 1 == i => r.1 = i,
            _ => runs.push((i, i)),
        }
    }
    let mut out = Vec::new();
    for (a, b) in runs {
        let prev_end = if a > 0 { words[a - 1].t1 } else { i64::MIN };
        let next_start = words.get(b + 1).map(|w| w.t0).unwrap_or(i64::MAX);
        let mut s = words[a].t0;
        let mut e = words[b].t1;
        // inclui o silêncio em volta, deixando um respiro
        if prev_end != i64::MIN {
            s = s.min((prev_end + pad).max(s - 400_000)).max(prev_end);
        }
        if next_start != i64::MAX {
            e = e.max((next_start - pad).min(e + 400_000)).min(next_start);
        }
        if e > s {
            out.push((s.max(0), e));
        }
    }
    merge(out, 0)
}

/// Corta os trechos da timeline (todas as trilhas destravadas, fechando os
/// vãos). Legendas não são partidas: encolhem e perdem as palavras cortadas.
/// Devolve o tempo removido.
pub fn cut_ranges(p: &mut Project, ranges: &[(i64, i64)]) -> i64 {
    let ranges = merge(ranges.to_vec(), 0);
    let mut total = 0;
    for &(a, b) in ranges.iter().rev() {
        if b - a < 1_000 {
            continue;
        }
        // legendas que tocam o trecho saem antes e voltam ajustadas
        let mut held: Vec<(u64, usize, super::project::Item)> = Vec::new();
        for (ti, tr) in p.tracks.iter_mut().enumerate() {
            if !tr.captions || tr.locked {
                continue;
            }
            let (take, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut tr.items).into_iter().partition(|i| i.end() > a && i.start < b);
            tr.items = keep;
            held.extend(take.into_iter().map(|i| (tr.id, ti, i)));
        }
        p.lift_range(a, b, true);
        let m = |t: i64| if t <= a { t } else if t < b { a } else { t - (b - a) };
        for (tid, ti, it) in held {
            let (ns, ne) = (m(it.start), m(it.end()));
            if ne - ns < MIN_LEN {
                continue;
            }
            let mut n = it.clone();
            n.start = ns;
            if let ItemKind::Text { duration, .. } = &mut n.kind {
                *duration = ne - ns;
            }
            let before = it.words.len();
            n.words = it
                .words
                .iter()
                .filter(|w| {
                    let mid = it.start + (w.t0 + w.t1) / 2;
                    mid < a || mid >= b
                })
                .map(|w| CapWord { text: w.text.clone(), t0: m(it.start + w.t0) - ns, t1: m(it.start + w.t1) - ns })
                .collect();
            if n.words.len() != before {
                if let ItemKind::Text { text, style, .. } = &mut n.kind {
                    *text = super::captions::layout(&n.words, super::captions::line_chars(style));
                }
            }
            let tix = match p.tracks.iter().position(|t| t.id == tid) {
                Some(i) => i,
                None => {
                    let id = p.id();
                    let at = ti.min(p.tracks.len());
                    p.tracks.insert(at, super::project::Track { id, captions: true, ..Default::default() });
                    at
                }
            };
            p.tracks[tix].items.push(n);
            p.tracks[tix].items.sort_by_key(|i| i.start);
        }
        p.settle();
        total += b - a;
    }
    total
}

/// Palavras de uma legenda a partir das palavras da timeline em [t0, t1).
pub fn cap_words(words: &[TWord], t0: i64, t1: i64) -> Vec<CapWord> {
    words.iter().filter(|w| w.t0 >= t0 && w.t0 < t1).map(|w| CapWord { text: w.text.clone(), t0: w.t0 - t0, t1: (w.t1 - t0).min(t1 - t0).max(w.t0 - t0 + 1) }).collect()
}

/// Opções da legenda automática.
#[derive(Clone, Debug)]
pub struct CaptionOptions {
    pub max_chars: usize,
    pub max_lines: usize,
    pub style: TextStyle,
    /// Posição vertical (fração da altura a partir do centro).
    pub y: f32,
}

/// Monta as legendas (itens de texto com palavras) a partir das palavras.
pub fn captions_from(p: &mut Project, words: &[TWord], o: &CaptionOptions) -> Vec<super::project::Item> {
    let sw: Vec<speech::Word> = words
        .iter()
        .map(|w| speech::Word { text: w.text.clone(), start: w.t0 as f64 / 1e6, end: w.t1 as f64 / 1e6, prob: w.prob, space_before: w.space_before })
        .collect();
    if sw.is_empty() {
        return Vec::new();
    }
    let t = Transcript {
        language: String::new(),
        duration: 0.0,
        segments: vec![speech::Segment { text: String::new(), start: sw[0].start, end: sw.last().unwrap().end, prob: 1.0, no_speech_prob: 0.0, words: sw }],
    };
    let st = speech::subtitles::Style { max_line: o.max_chars.max(8), max_lines: o.max_lines.max(1), ..Default::default() };
    let cues = speech::subtitles::build(&t, &st);
    let mut out = Vec::new();
    for c in cues {
        let (a, b) = ((c.start * 1e6).round() as i64, (c.end * 1e6).round() as i64);
        let id = p.id();
        let mut it = super::project::Item::new(id, a.max(0), ItemKind::Text { text: c.text(), style: o.style.clone(), duration: (b - a).max(MIN_LEN) });
        it.tf.y = o.y;
        it.words = cap_words(words, a, b);
        out.push(it);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::{Segment, Word};
    use crate::vedit::project::{Asset, AssetKind, Item, SEC};

    fn proj() -> Project {
        let mut p = Project::new("t");
        p.assets.push(Asset {
            id: 1,
            path: "/x.mp4".into(),
            rel: None,
            kind: AssetKind::Video,
            duration: 20 * SEC,
            width: 640,
            height: 360,
            fps: 30.0,
            has_audio: true,
            has_video: true,
            missing: false,
        });
        p
    }

    fn tr(words: &[(&str, f64, f64)]) -> Transcript {
        Transcript {
            language: "pt".into(),
            duration: 20.0,
            segments: vec![Segment {
                text: String::new(),
                start: 0.0,
                end: 20.0,
                prob: 1.0,
                no_speech_prob: 0.0,
                words: words.iter().map(|(t, a, b)| Word { text: t.to_string(), start: *a, end: *b, prob: 0.9, space_before: true }).collect(),
            }],
        }
    }

    #[test]
    fn words_follow_trim_and_speed() {
        let mut p = proj();
        let mut it = Item::new(10, 0, ItemKind::Media { asset: 1, src_in: 2 * SEC, src_out: 10 * SEC, video: true, audio: true });
        it.speed = 2.0;
        p.place(it, 0);
        let ts = HashMap::from([(1u64, tr(&[("antes", 1.0, 1.5), ("um", 2.0, 2.5), ("dois", 4.0, 4.6), ("depois", 11.0, 11.5)]))]);
        let w = timeline_words(&p, &ts);
        assert_eq!(w.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["um", "dois"]);
        assert_eq!(w[0].t0, 0);
        assert_eq!(w[1].t0, SEC);
        assert_eq!(w[1].t1, 1_300_000);
        // dentro de um composto: mesmas palavras, no tempo de fora
        let c = p.make_compound(&[10], "c").unwrap();
        let wc = timeline_words(&p, &ts);
        assert_eq!(wc.iter().map(|w| (w.t0, w.t1)).collect::<Vec<_>>(), w.iter().map(|w| (w.t0, w.t1)).collect::<Vec<_>>());
        assert!(wc.iter().all(|w| w.item == c));
        p.item_mut(c).unwrap().start = 3 * SEC;
        let wm = timeline_words(&p, &ts);
        assert_eq!(wm[1].t0, 4 * SEC);
        assert_eq!(audible_assets(&p), vec![1]);
    }

    #[test]
    fn cutting_words_closes_gap_and_updates_captions() {
        let mut p = proj();
        p.place(Item::new(10, 0, ItemKind::Media { asset: 1, src_in: 0, src_out: 10 * SEC, video: true, audio: true }), 0);
        let ts = HashMap::from([(1u64, tr(&[("olá", 0.5, 0.9), ("hã", 1.1, 1.4), ("mundo", 1.6, 2.0)]))]);
        let words = timeline_words(&p, &ts);
        let o = CaptionOptions { max_chars: 42, max_lines: 2, style: TextStyle::default(), y: 0.35 };
        let caps = captions_from(&mut p, &words, &o);
        assert_eq!(caps.len(), 1);
        assert_eq!(caps[0].words.len(), 3);
        super::super::captions::add_track(&mut p, caps);
        let fillers: Vec<usize> = words.iter().enumerate().filter(|(_, w)| is_filler(&w.text)).map(|(i, _)| i).collect();
        assert_eq!(fillers, vec![1]);
        let cut = cut_for(&words, &fillers);
        assert_eq!(cut.len(), 1);
        let (a, b) = cut[0];
        assert!(a >= 900_000 && a <= 1_100_000 && b >= 1_400_000 && b <= 1_600_000, "{cut:?}");
        let removed = cut_ranges(&mut p, &cut);
        assert_eq!(removed, b - a);
        assert_eq!(p.duration(), 10 * SEC - removed);
        let ct = p.tracks.iter().find(|t| t.captions).unwrap();
        assert_eq!(ct.items.len(), 1, "a legenda não é partida pelo corte");
        let cap = ct.items[0].clone();
        let ItemKind::Text { text, .. } = &cap.kind else { panic!() };
        assert_eq!(text, "olá mundo");
        assert_eq!(cap.words.len(), 2);
        // a palavra depois do corte continua no mesmo ponto da fala
        let w2 = timeline_words(&p, &ts);
        assert_eq!(w2.len(), 2);
        assert_eq!(w2[1].text, "mundo");
        assert_eq!(cap.start + cap.words[1].t0, w2[1].t0);
    }

    #[test]
    fn merge_and_fillers() {
        assert_eq!(merge(vec![(5, 7), (0, 2), (2, 3), (6, 9)], 0), vec![(0, 3), (5, 9)]);
        assert!(is_filler("Né?") && is_filler("hã,") && !is_filler("nenhum"));
        assert!(is_hesitation("Hum...") && !is_hesitation("tipo"));
        let tw = |text: &str, t0: i64, t1: i64| TWord { item: 1, t0, t1, text: text.into(), prob: 1.0, space_before: true };
        // "simpatia é o sentimento": verbo, não vício
        let v = vec![tw("simpatia", 0, 400_000), tw("é", 420_000, 500_000), tw("o", 520_000, 600_000), tw("sentimento", 620_000, 1_000_000)];
        assert!(!filler_at(&v, 1));
        // "É... tipo, eu acho": os dois são vício
        let v = vec![tw("É...", 0, 300_000), tw("tipo,", 700_000, 900_000), tw("eu", 1_300_000, 1_400_000), tw("acho", 1_450_000, 1_700_000)];
        assert!(filler_at(&v, 0) && filler_at(&v, 1) && !filler_at(&v, 2));
        // "comprei um carro": artigo; "hum" sempre
        let v = vec![tw("comprei", 0, 300_000), tw("um", 320_000, 400_000), tw("carro", 420_000, 700_000), tw("hum", 800_000, 900_000)];
        assert!(!filler_at(&v, 1) && filler_at(&v, 3));
    }
}
