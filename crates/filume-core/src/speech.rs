//! Fala → texto local (whisper.cpp no núcleo C++), com tempos por palavra.
//!
//! É a base comum da legenda automática do FiPlay e da futura ferramenta de
//! transcrição: [`transcribe`] devolve um [`Transcript`] (segmentos com as
//! palavras e seus tempos no arquivo original) e [`subtitles`] monta as
//! legendas a partir dele.
//!
//! Nada sai do computador: o áudio é lido pelo libmpv, a fala é detectada
//! pelo Silero VAD e reconhecida pelo whisper, tudo na máquina. Só o modelo
//! é baixado uma vez (com conferência SHA-256).

use crate::{cstr_buf, data_dir, ffi, last_error, path_c, take_cstr, to_c, Result};
use std::ffi::{c_void, CStr};
use std::path::{Path, PathBuf};

// ------------------------------------------------------------------ modelos

/// Um modelo do whisper que o FiLume sabe baixar e usar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: &'static str,
    /// Nome para a interface.
    pub name: &'static str,
    pub description: &'static str,
    pub file: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    /// whisper_alignment_heads_preset (tempos por palavra via DTW).
    pub alignment_heads: i32,
    /// Busca em feixe: mais precisa, ~2× mais lenta.
    pub beam_size: i32,
}

const HF: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/";

/// Catálogo, do mais rápido ao mais preciso.
pub const MODELS: [Model; 3] = [
    Model {
        id: "rapido",
        name: "Rápida",
        description: "Leve e rápida; boa para fala clara.",
        file: "ggml-small-q8_0.bin",
        size: 264_464_607,
        sha256: "49c8fb02b65e6049d5fa6c04f81f53b867b5ec9540406812c643f177317f779f",
        alignment_heads: 8, // SMALL
        beam_size: 5,
    },
    Model {
        id: "preciso",
        name: "Precisa",
        description: "Quase a precisão da máxima, bem mais rápida.",
        file: "ggml-large-v3-turbo-q8_0.bin",
        size: 874_188_075,
        sha256: "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1",
        alignment_heads: 14, // LARGE_V3_TURBO
        beam_size: 5,
    },
    Model {
        id: "maximo",
        name: "Máxima",
        description: "A mais precisa em áudio difícil; lenta sem placa de vídeo.",
        file: "ggml-large-v3-q5_0.bin",
        size: 1_081_140_203,
        sha256: "d75795ecff3f83b5faa89d1900604ad8c780abd5739fae406de19f23ecd98ad1",
        alignment_heads: 13, // LARGE_V3
        beam_size: 5,
    },
];

pub const DEFAULT_MODEL: &str = "preciso";

pub fn model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.id == id)
}

impl Model {
    pub fn url(&self) -> String {
        format!("{HF}{}", self.file)
    }
    /// Onde o modelo fica (ou ficará) depois de baixado.
    pub fn path(&self) -> PathBuf {
        models_dir().join(self.file)
    }
    /// Já baixado (e com o tamanho certo).
    pub fn installed(&self) -> bool {
        std::fs::metadata(self.path()).map(|m| m.len() == self.size).unwrap_or(false)
    }
    /// Bytes de um download interrompido que pode continuar.
    pub fn partial(&self) -> u64 {
        let mut p = self.path().into_os_string();
        p.push(".part");
        std::fs::metadata(PathBuf::from(p)).map(|m| m.len()).unwrap_or(0)
    }
    pub fn remove(&self) -> Result<()> {
        let mut part = self.path().into_os_string();
        part.push(".part");
        let _ = std::fs::remove_file(PathBuf::from(part));
        match std::fs::remove_file(self.path()) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Não foi possível apagar o modelo: {e}")),
        }
    }
}

/// Pasta dos modelos de fala (na pasta de dados do FiLume).
pub fn models_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("FILUME_SPEECH_MODELS") {
        return PathBuf::from(d);
    }
    data_dir().join("models").join("whisper")
}

pub const VAD_FILE: &str = "ggml-silero-v6.2.0.bin";

/// Modelo de detecção de fala (vem junto com o motor).
pub fn vad_model() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::var_os("FILUME_WHISPER") {
        dirs.push(PathBuf::from(d));
    }
    if let Some(exe) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        dirs.push(exe.join("engines").join("whisper"));
        dirs.push(exe);
    }
    dirs.push(models_dir());
    dirs.into_iter().map(|d| d.join(VAD_FILE)).find(|p| p.is_file())
}

// ------------------------------------------------------------------ download

/// Baixa o modelo (continua um download interrompido). `progress(feito,
/// total)` devolve `false` para cancelar. `Ok(false)` = cancelado.
pub fn download(m: &Model, mut progress: impl FnMut(u64, u64) -> bool) -> Result<bool> {
    extern "C" fn cb(user: *mut c_void, done: u64, total: u64) -> i32 {
        let f = unsafe { &mut *(user as *mut &mut dyn FnMut(u64, u64) -> bool) };
        f(done, total) as i32
    }
    let dest = m.path();
    let _ = std::fs::create_dir_all(models_dir());
    let url = to_c(&m.url());
    let dest_c = path_c(&dest)?;
    let sha = to_c(m.sha256);
    let mut f: &mut dyn FnMut(u64, u64) -> bool = &mut |d, t| progress(d, if t == 0 { m.size } else { t });
    let user = &mut f as *mut &mut dyn FnMut(u64, u64) -> bool as *mut c_void;
    let r = unsafe { ffi::fl_download(url.as_ptr(), dest_c.as_ptr(), sha.as_ptr(), Some(cb), user) };
    match r {
        0 => Ok(true),
        1 => Ok(false),
        _ => Err(last_error()),
    }
}

// ------------------------------------------------------------------ motor

/// O motor de fala (whisper) está junto do programa?
pub fn available() -> bool {
    unsafe { ffi::fl_speech_available() != 0 }
}

/// Pasta e versão do motor, ou o motivo de não estar disponível.
pub fn engine() -> Result<String> {
    take_cstr(unsafe { ffi::fl_speech_engine() }).ok_or_else(last_error)
}

// ------------------------------------------------------------------ transcrição

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Word {
    /// Sem espaços nas pontas.
    pub text: String,
    /// Segundos no arquivo original.
    pub start: f64,
    pub end: f64,
    /// Confiança (0..1).
    pub prob: f32,
    /// A palavra começa com espaço (falso = cola na anterior, como em chinês).
    pub space_before: bool,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Segment {
    pub text: String,
    pub start: f64,
    pub end: f64,
    pub prob: f32,
    pub no_speech_prob: f32,
    pub words: Vec<Word>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Transcript {
    /// Código do idioma usado/detectado ("pt", "en"...).
    pub language: String,
    /// Duração do áudio analisado (s).
    pub duration: f64,
    pub segments: Vec<Segment>,
}

impl Transcript {
    /// Texto corrido, um segmento por linha.
    pub fn text(&self) -> String {
        self.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("\n")
    }
    pub fn words(&self) -> impl Iterator<Item = &Word> {
        self.segments.iter().flat_map(|s| s.words.iter())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Lendo o áudio do arquivo.
    Decode,
    /// Procurando os trechos com fala.
    Detect,
    /// Abrindo o modelo.
    Load,
    /// Reconhecendo.
    Transcribe,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::Decode => "Lendo o áudio",
            Stage::Detect => "Procurando as falas",
            Stage::Load => "Abrindo o modelo",
            Stage::Transcribe => "Reconhecendo a fala",
        }
    }
    /// Progresso total aproximado (as etapas pesam diferente).
    pub fn overall(self, f: f64) -> f64 {
        let f = f.clamp(0.0, 1.0);
        match self {
            Stage::Decode => 0.06 * f,
            Stage::Detect => 0.06 + 0.02 * f,
            Stage::Load => 0.08 + 0.02 * f,
            Stage::Transcribe => 0.10 + 0.90 * f,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub model: Model,
    /// "auto" ou o código do idioma.
    pub language: String,
    /// Texto de contexto: nomes próprios, termos, estilo de pontuação.
    pub prompt: String,
    /// Traduz para inglês em vez de transcrever.
    pub translate: bool,
    /// Id da faixa de áudio no mpv (0 = a padrão).
    pub audio_track: i64,
    /// 0 = automático.
    pub threads: i32,
    /// Trecho (s); `None` = arquivo todo.
    pub range: Option<(f64, f64)>,
    /// Detecção de fala (recomendado: tempos mais precisos, menos texto inventado).
    pub vad: bool,
    /// Usa a placa de vídeo (Vulkan) quando houver; senão, a CPU.
    pub gpu: bool,
}

impl Options {
    pub fn new(model: Model) -> Self {
        Options {
            model,
            language: "auto".into(),
            prompt: String::new(),
            translate: false,
            audio_track: 0,
            threads: 0,
            range: None,
            vad: true,
            gpu: true,
        }
    }
}

fn c_text(p: *const std::os::raw::c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// Transcreve a fala de um arquivo de áudio ou vídeo. Bloqueia (use uma
/// thread). `progress(etapa, fração)` devolve `false` para cancelar;
/// `on_segment` recebe cada trecho assim que fica pronto (já filtrado).
/// `Ok(None)` = cancelado.
pub fn transcribe(
    media: &Path,
    opts: &Options,
    mut progress: impl FnMut(Stage, f64) -> bool,
    mut on_segment: impl FnMut(&Segment),
) -> Result<Option<Transcript>> {
    struct Ctx<'a> {
        progress: &'a mut dyn FnMut(Stage, f64) -> bool,
        on_segment: &'a mut dyn FnMut(&Segment),
        segments: Vec<Segment>,
    }
    extern "C" fn prog(user: *mut c_void, stage: i32, f: f64) -> i32 {
        let ctx = unsafe { &mut *(user as *mut Ctx) };
        let st = match stage {
            0 => Stage::Decode,
            1 => Stage::Detect,
            2 => Stage::Load,
            _ => Stage::Transcribe,
        };
        (ctx.progress)(st, f) as i32
    }
    extern "C" fn seg(user: *mut c_void, s: *const ffi::FlSpeechSegment) {
        let ctx = unsafe { &mut *(user as *mut Ctx) };
        let s = unsafe { &*s };
        let words = if s.words.is_null() || s.n_words <= 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(s.words, s.n_words as usize) }
                .iter()
                .map(|w| {
                    let raw = c_text(w.text);
                    Word {
                        space_before: raw.starts_with(char::is_whitespace),
                        text: raw.trim().to_string(),
                        start: w.start,
                        end: w.end,
                        prob: w.prob,
                    }
                })
                .filter(|w| !w.text.is_empty())
                .collect()
        };
        let segment = Segment {
            text: c_text(s.text).trim().to_string(),
            start: s.start,
            end: s.end,
            prob: s.prob,
            no_speech_prob: s.no_speech_prob,
            words,
        };
        if keep_segment(&segment, ctx.segments.as_slice()) {
            (ctx.on_segment)(&segment);
            ctx.segments.push(segment);
        }
    }

    let media_c = path_c(media)?;
    let model_c = path_c(&opts.model.path())?;
    let vad = if opts.vad { vad_model() } else { None };
    let vad_c = match &vad {
        Some(p) => Some(path_c(p)?),
        None => None,
    };
    let lang_c = to_c(if opts.language.is_empty() { "auto" } else { &opts.language });
    let prompt_c = to_c(opts.prompt.trim());
    let (start, end) = opts.range.unwrap_or((0.0, 0.0));
    let o = ffi::FlSpeechOptions {
        model_path: model_c.as_ptr(),
        vad_model_path: vad_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
        language: lang_c.as_ptr(),
        initial_prompt: if opts.prompt.trim().is_empty() { std::ptr::null() } else { prompt_c.as_ptr() },
        translate: opts.translate as i32,
        threads: opts.threads,
        beam_size: opts.model.beam_size,
        alignment_heads: opts.model.alignment_heads,
        audio_track: opts.audio_track as i32,
        use_gpu: opts.gpu as i32,
        start,
        end,
    };
    let mut ctx = Ctx { progress: &mut progress, on_segment: &mut on_segment, segments: Vec::new() };
    let mut res = ffi::FlSpeechResult { duration: 0.0, language: [0; 16] };
    let r = unsafe {
        ffi::fl_speech_transcribe(media_c.as_ptr(), &o, Some(prog), Some(seg), &mut ctx as *mut Ctx as *mut c_void, &mut res)
    };
    match r {
        0 => Ok(Some(Transcript { language: cstr_buf(&res.language), duration: res.duration, segments: ctx.segments })),
        1 => Ok(None),
        _ => Err(last_error()),
    }
}

// ------------------------------------------------------------------ filtro de alucinações

/// Frases que o whisper costuma "inventar" em silêncio, música ou ruído
/// (aprendidas das legendas de internet usadas no treino).
const HALLUCINATIONS: &[&str] = &[
    "obrigado por assistir",
    "obrigada por assistir",
    "obrigado por assistirem",
    "obrigado pela atenção",
    "obrigado",
    "obrigada",
    "inscreva-se no canal",
    "se inscreva no canal",
    "não esqueça de se inscrever",
    "deixe seu like",
    "até a próxima",
    "até o próximo vídeo",
    "legendas pela comunidade amara.org",
    "legenda adriana zanotto",
    "thanks for watching",
    "thank you for watching",
    "thank you",
    "please subscribe",
    "subscribe to my channel",
    "subtitles by the amara.org community",
    "gracias por ver",
    "gracias por ver el video",
    "subtítulos realizados por la comunidad de amara.org",
    "sous-titres réalisés par la communauté d'amara.org",
    "untertitel der amara.org-community",
    "untertitel im auftrag des zdf",
    "sottotitoli creati dalla comunità amara.org",
    "you",
];

fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace() || *c == '.' || *c == '-' || *c == '\'')
        .collect::<String>()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(|c: char| c == '.' || c == '-')
        .to_string()
}

/// Decide se um segmento entra (descarta texto inventado e repetições).
pub fn keep_segment(s: &Segment, before: &[Segment]) -> bool {
    let n = norm(&s.text);
    if n.is_empty() || n.chars().all(|c| !c.is_alphanumeric()) {
        return false;
    }
    // créditos de legendagem: nunca são fala real
    if n.contains("amara.org") || n.contains("legendas por") || n.contains("subtitles by") || n.contains("legendado por") {
        return false;
    }
    let shaky = s.prob < 0.55 || s.no_speech_prob > 0.35;
    if shaky && HALLUCINATIONS.iter().any(|h| n == *h) {
        return false;
    }
    // laço de repetição: o mesmo texto três vezes seguidas
    if before.len() >= 2 {
        let a = norm(&before[before.len() - 1].text);
        let b = norm(&before[before.len() - 2].text);
        if a == n && b == n {
            return false;
        }
    }
    // muito pouco provável e quase sem palavras
    if s.prob < 0.25 && s.words.len() <= 2 {
        return false;
    }
    true
}

// ------------------------------------------------------------------ legendas

pub mod subtitles {
    //! Monta legendas legíveis a partir das palavras com tempo: até 2 linhas
    //! de 42 caracteres, 0,83–7 s na tela, quebras em pontuação e pausas,
    //! velocidade de leitura confortável e intervalo mínimo entre legendas.

    use super::{Transcript, Word};
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};

    #[derive(Clone, Debug)]
    pub struct Style {
        pub max_line: usize,
        pub max_lines: usize,
        pub min_duration: f64,
        pub max_duration: f64,
        /// Intervalo mínimo entre duas legendas (s).
        pub gap: f64,
        /// Pausa que sempre separa legendas (s).
        pub pause: f64,
        /// Caracteres por segundo confortáveis para ler.
        pub cps: f64,
    }

    impl Default for Style {
        fn default() -> Self {
            Style { max_line: 42, max_lines: 2, min_duration: 0.83, max_duration: 7.0, gap: 0.08, pause: 1.2, cps: 17.0 }
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct Cue {
        pub start: f64,
        pub end: f64,
        pub lines: Vec<String>,
    }

    impl Cue {
        pub fn text(&self) -> String {
            self.lines.join("\n")
        }
    }

    fn join_words(ws: &[&Word]) -> String {
        let mut s = String::new();
        for (i, w) in ws.iter().enumerate() {
            if i > 0 && w.space_before {
                s.push(' ');
            }
            s.push_str(&w.text);
        }
        s
    }

    fn chars(s: &str) -> usize {
        s.chars().count()
    }

    fn ends_sentence(w: &str) -> bool {
        let t = w.trim_end_matches(|c| c == '"' || c == '\'' || c == ')' || c == '»' || c == '”');
        t.ends_with(['.', '!', '?', '…', '。', '！', '？'])
    }

    fn ends_clause(w: &str) -> bool {
        w.ends_with([',', ';', ':', '—', '–', '、', '，'])
    }

    /// Palavras curtas que não devem ficar no fim de uma linha/legenda.
    fn weak(w: &str) -> bool {
        const W: &[&str] = &[
            "a", "o", "as", "os", "um", "uma", "de", "do", "da", "dos", "das", "em", "no", "na", "nos", "nas", "e", "ou", "que",
            "se", "por", "para", "com", "sem", "ao", "à", "me", "te", "lhe", "mas", "nem", "the", "a", "an", "of", "to", "in",
            "on", "and", "or", "for", "with", "at", "by", "el", "la", "los", "las", "y", "en", "con", "del",
        ];
        let l = w.to_lowercase();
        W.contains(&l.as_str())
    }

    /// Divide o texto de uma legenda em linhas (≤ max_line, equilibradas,
    /// preferindo quebrar depois de pontuação e não deixar artigo no fim).
    pub fn wrap(ws: &[&Word], st: &Style) -> Vec<String> {
        let full = join_words(ws);
        if chars(&full) <= st.max_line || ws.len() < 2 {
            return vec![full];
        }
        let mut best: Option<(f64, usize)> = None;
        for k in 1..ws.len() {
            let a = join_words(&ws[..k]);
            let b = join_words(&ws[k..]);
            let (la, lb) = (chars(&a), chars(&b));
            let over = la.saturating_sub(st.max_line) + lb.saturating_sub(st.max_line);
            let mut cost = over as f64 * 100.0;
            cost += (la as f64 - lb as f64).abs() * 0.5;
            if la > lb {
                cost += 2.0; // prefere a de baixo mais longa (pirâmide)
            }
            let last = &ws[k - 1].text;
            if ends_sentence(last) {
                cost -= 12.0;
            } else if ends_clause(last) {
                cost -= 8.0;
            }
            if weak(last) {
                cost += 10.0;
            }
            if best.map_or(true, |(c, _)| cost < c) {
                best = Some((cost, k));
            }
        }
        let k = best.map(|b| b.1).unwrap_or(ws.len() / 2);
        let mut lines = vec![join_words(&ws[..k]), join_words(&ws[k..])];
        lines.retain(|l| !l.is_empty());
        lines
    }

    /// Custo de uma legenda com as palavras `ws` (DP abaixo).
    fn cue_cost(ws: &[&Word], next: Option<&Word>, st: &Style) -> Option<f64> {
        let text = join_words(ws);
        let n = chars(&text);
        let dur = ws.last().unwrap().end - ws[0].start;
        let single = ws.len() == 1;
        if !single && (n > st.max_line * st.max_lines || dur > st.max_duration) {
            return None;
        }
        // a quebra em duas linhas precisa caber
        if !single && n > st.max_line {
            let lines = wrap(ws, st);
            if lines.len() > st.max_lines || lines.iter().any(|l| chars(l) > st.max_line) {
                return None;
            }
        }
        let mut cost = 1.0; // cada legenda custa: prefere legendas cheias
        // onde a legenda termina
        let last = &ws.last().unwrap().text;
        let pause_after = next.map_or(f64::INFINITY, |nx| nx.start - ws.last().unwrap().end);
        if ends_sentence(last) || pause_after >= 0.6 || next.is_none() {
            // ótimo lugar para cortar
        } else if ends_clause(last) || pause_after >= 0.3 {
            cost += 1.5;
        } else {
            cost += 5.0;
            if weak(last) {
                cost += 4.0;
            }
        }
        // pausas e fins de frase dentro da legenda
        for i in 1..ws.len() {
            let gap = ws[i].start - ws[i - 1].end;
            if gap >= st.pause {
                return None;
            }
            if gap >= 0.6 {
                cost += 4.0;
            }
            if ends_sentence(&ws[i - 1].text) {
                // duas frases curtas juntas são aceitáveis; frases longas, não
                cost += if n > st.max_line { 3.0 } else { 0.8 };
            }
        }
        // legendas curtas demais piscam
        if n < 12 && !single {
            cost += 1.5;
        }
        if dur < st.min_duration * 0.6 {
            cost += 1.0;
        }
        // velocidade de leitura
        let cps = n as f64 / dur.max(st.min_duration);
        if cps > st.cps * 1.3 {
            cost += (cps - st.cps * 1.3) * 0.4;
        }
        Some(cost)
    }

    /// Legendas a partir das palavras com tempo (programação dinâmica: a
    /// melhor divisão global, não só a gulosa).
    pub fn build(t: &Transcript, st: &Style) -> Vec<Cue> {
        let mut words: Vec<Word> = Vec::new();
        for s in &t.segments {
            if s.words.is_empty() {
                // segmento sem palavras (raro): vira uma "palavra" só
                words.push(Word { text: s.text.clone(), start: s.start, end: s.end, prob: s.prob, space_before: true });
            } else {
                words.extend(s.words.iter().cloned());
            }
        }
        words.retain(|w| !w.text.is_empty() && w.end >= w.start);
        let n = words.len();
        if n == 0 {
            return Vec::new();
        }
        let refs: Vec<&Word> = words.iter().collect();
        // best[i] = menor custo para as palavras [0, i)
        let mut best = vec![f64::INFINITY; n + 1];
        let mut from = vec![0usize; n + 1];
        best[0] = 0.0;
        for j in 1..=n {
            // legendas de no máximo ~40 palavras
            let lo = j.saturating_sub(40);
            for i in (lo..j).rev() {
                if !best[i].is_finite() {
                    continue;
                }
                match cue_cost(&refs[i..j], refs.get(j).copied(), st) {
                    Some(c) => {
                        if best[i] + c < best[j] {
                            best[j] = best[i] + c;
                            from[j] = i;
                        }
                    }
                    None => {
                        if j - i > 1 {
                            // aumentar ainda mais só piora (tamanho/duração)
                            let n_chars = chars(&join_words(&refs[i..j]));
                            if n_chars > st.max_line * st.max_lines || refs[j - 1].end - refs[i].start > st.max_duration {
                                break;
                            }
                        }
                    }
                }
            }
        }
        let mut cuts = Vec::new();
        let mut j = n;
        while j > 0 {
            cuts.push((from[j], j));
            j = from[j];
        }
        cuts.reverse();
        let mut cues: Vec<Cue> = cuts
            .iter()
            .map(|&(i, j)| Cue { start: refs[i].start, end: refs[j - 1].end, lines: wrap(&refs[i..j], st) })
            .collect();
        retime(&mut cues, st);
        cues
    }

    /// Ajusta os tempos: duração mínima e de leitura, sem sobrepor a próxima.
    fn retime(cues: &mut [Cue], st: &Style) {
        let n = cues.len();
        for i in 0..n {
            let len: usize = cues[i].lines.iter().map(|l| chars(l)).sum();
            let want = (len as f64 / st.cps).max(st.min_duration).min(st.max_duration);
            let limit = if i + 1 < n { cues[i + 1].start - st.gap } else { f64::INFINITY };
            let c = &mut cues[i];
            // fica um pouco depois da última palavra (tempo para terminar de ler)
            let target = (c.start + want).max(c.end + 0.25).min(c.start + st.max_duration);
            c.end = target.min(limit).max(c.end.min(limit));
            if c.end <= c.start {
                c.end = c.start + 0.2;
            }
        }
        // se a duração mínima não coube, antecipa um pouco o início (sem invadir a anterior)
        for i in 0..n {
            if cues[i].end - cues[i].start < st.min_duration {
                let floor = if i > 0 { cues[i - 1].end + st.gap } else { 0.0 };
                let need = st.min_duration - (cues[i].end - cues[i].start);
                cues[i].start = (cues[i].start - need.min(0.3)).max(floor);
            }
        }
    }

    fn stamp(t: f64, sep: char) -> String {
        let ms = (t.max(0.0) * 1000.0).round() as u64;
        format!("{:02}:{:02}:{:02}{}{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, sep, ms % 1000)
    }

    pub fn to_srt(cues: &[Cue]) -> String {
        let mut s = String::new();
        for (i, c) in cues.iter().enumerate() {
            let _ = write!(s, "{}\r\n{} --> {}\r\n{}\r\n\r\n", i + 1, stamp(c.start, ','), stamp(c.end, ','), c.lines.join("\r\n"));
        }
        s
    }

    pub fn to_vtt(cues: &[Cue]) -> String {
        let mut s = String::from("WEBVTT\n\n");
        for c in cues {
            let text = c.lines.join("\n").replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            let _ = write!(s, "{} --> {}\n{}\n\n", stamp(c.start, '.'), stamp(c.end, '.'), text);
        }
        s
    }

    /// Onde gravar a legenda gerada: ao lado do vídeo
    /// (`filme.auto.pt.srt`, que o mpv e outros players encontram sozinhos)
    /// ou, se a pasta não aceita gravação, na pasta de dados do FiLume.
    pub fn output_path(video: &Path, lang: &str, ext: &str) -> PathBuf {
        let stem = video.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "legenda".into());
        let lang = if lang.is_empty() { "auto".to_string() } else { lang.to_string() };
        let name = format!("{stem}.auto.{lang}.{ext}");
        if let Some(dir) = video.parent() {
            let probe = dir.join(format!(".filume-teste-{}", std::process::id()));
            if std::fs::write(&probe, b"").is_ok() {
                let _ = std::fs::remove_file(&probe);
                return dir.join(name);
            }
        }
        let d = crate::data_dir().join("legendas");
        let _ = std::fs::create_dir_all(&d);
        d.join(name)
    }

    /// Grava com BOM (UTF-8) para os players antigos do Windows lerem os acentos.
    pub fn write(path: &Path, cues: &[Cue]) -> crate::Result<()> {
        let vtt = path.extension().map_or(false, |e| e.eq_ignore_ascii_case("vtt"));
        let body = if vtt { to_vtt(cues) } else { to_srt(cues) };
        let mut bytes = Vec::with_capacity(body.len() + 3);
        if !vtt {
            bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        }
        bytes.extend_from_slice(body.as_bytes());
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, &bytes).map_err(|e| format!("Não foi possível gravar a legenda: {e}"))?;
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("Não foi possível gravar a legenda: {e}")
        })
    }
}

/// Idiomas oferecidos na interface (o whisper reconhece ~100).
pub const LANGUAGES: &[(&str, &str)] = &[
    ("auto", "Detectar automaticamente"),
    ("pt", "Português"),
    ("en", "Inglês"),
    ("es", "Espanhol"),
    ("fr", "Francês"),
    ("it", "Italiano"),
    ("de", "Alemão"),
    ("ja", "Japonês"),
    ("ko", "Coreano"),
    ("zh", "Chinês"),
    ("ru", "Russo"),
    ("ar", "Árabe"),
    ("hi", "Hindi"),
    ("nl", "Holandês"),
    ("pl", "Polonês"),
    ("tr", "Turco"),
    ("uk", "Ucraniano"),
    ("sv", "Sueco"),
    ("he", "Hebraico"),
    ("la", "Latim"),
];

#[cfg(test)]
mod tests {
    use super::subtitles::*;
    use super::*;

    fn w(t: &str, s: f64, e: f64) -> Word {
        Word { text: t.into(), start: s, end: e, prob: 0.9, space_before: true }
    }

    fn tr(words: Vec<Word>) -> Transcript {
        let text = words.iter().map(|w| w.text.clone()).collect::<Vec<_>>().join(" ");
        Transcript {
            language: "pt".into(),
            duration: 100.0,
            segments: vec![Segment {
                text,
                start: words[0].start,
                end: words.last().unwrap().end,
                prob: 0.9,
                no_speech_prob: 0.0,
                words,
            }],
        }
    }

    #[test]
    fn cues_respect_limits_and_punctuation() {
        let txt = "Hoje nós vamos falar sobre a história do cinema brasileiro. Ela começa no fim do século dezenove, \
                   quando as primeiras câmeras chegaram ao Rio de Janeiro e mudaram tudo.";
        let mut t = 1.0;
        let words: Vec<Word> = txt
            .split_whitespace()
            .map(|x| {
                let d = 0.08 * x.chars().count() as f64 + 0.1;
                let r = w(x, t, t + d);
                t += d + if x.ends_with('.') { 0.7 } else { 0.05 };
                r
            })
            .collect();
        let st = Style::default();
        let cues = build(&tr(words), &st);
        assert!(cues.len() >= 3, "{cues:#?}");
        for (i, c) in cues.iter().enumerate() {
            assert!(c.lines.len() <= 2, "{c:?}");
            assert!(c.lines.iter().all(|l| l.chars().count() <= 42), "{c:?}");
            assert!(c.end - c.start <= 7.0 + 1e-6);
            assert!(c.end > c.start);
            if i + 1 < cues.len() {
                assert!(cues[i + 1].start - c.end >= st.gap - 1e-6, "{:?} {:?}", c, cues[i + 1]);
            }
            let last = c.lines.last().unwrap().split_whitespace().last().unwrap().to_lowercase();
            assert!(!["a", "o", "de", "do", "da", "e", "as", "os"].contains(&last.as_str()), "{c:?}");
        }
        // a primeira frase termina numa legenda (corte no ponto final)
        assert!(cues.iter().any(|c| c.text().ends_with("brasileiro.")), "{cues:#?}");
        let srt = to_srt(&cues);
        assert!(srt.starts_with("1\r\n00:00:01,000 --> "), "{srt}");
        assert!(to_vtt(&cues).starts_with("WEBVTT\n\n00:00:01.000 --> "));
    }

    #[test]
    fn pause_splits_cue() {
        let words = vec![w("Olá", 0.0, 0.4), w("mundo", 0.45, 0.9), w("tudo", 3.0, 3.3), w("bem?", 3.35, 3.8)];
        let cues = build(&tr(words), &Style::default());
        assert_eq!(cues.len(), 2, "{cues:#?}");
        assert_eq!(cues[0].text(), "Olá mundo");
        assert!(cues[0].end < 3.0);
    }

    #[test]
    fn hallucinations_filtered() {
        let mk = |t: &str, p: f32| Segment { text: t.into(), start: 0.0, end: 1.0, prob: p, no_speech_prob: 0.1, words: vec![] };
        assert!(!keep_segment(&mk("Legendas pela comunidade Amara.org", 0.9), &[]));
        assert!(!keep_segment(&mk(" Obrigado por assistir!", 0.4), &[]));
        assert!(keep_segment(&mk("Obrigado por assistir!", 0.9), &[]));
        assert!(keep_segment(&mk("Bom dia a todos.", 0.4), &[]));
        let prev = vec![mk("Isso.", 0.9), mk("Isso.", 0.9)];
        assert!(!keep_segment(&mk("Isso.", 0.9), &prev));
        assert!(!keep_segment(&mk("...", 0.9), &[]));
    }

    #[test]
    fn stamps() {
        let c = vec![Cue { start: 3723.4567, end: 3725.0, lines: vec!["a".into()] }];
        assert!(to_srt(&c).contains("01:02:03,457 --> 01:02:05,000"));
    }

    /// Teste real (lento): FILUME_SPEECH_TEST=<mídia> FILUME_SPEECH_MODEL=<id>
    #[test]
    fn real_transcription() {
        let Some(media) = std::env::var_os("FILUME_SPEECH_TEST") else { return };
        let id = std::env::var("FILUME_SPEECH_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into());
        let m = *model(&id).expect("modelo");
        assert!(available(), "{}", last_error());
        let mut o = Options::new(m);
        o.language = std::env::var("FILUME_SPEECH_LANG").unwrap_or_else(|_| "auto".into());
        if let Ok(b) = std::env::var("FILUME_SPEECH_BEAM") {
            o.model.beam_size = b.parse().unwrap();
        }
        let t0 = std::time::Instant::now();
        let mut last = (Stage::Decode, -1.0);
        let t = transcribe(
            Path::new(&media),
            &o,
            |s, f| {
                if s != last.0 || f - last.1 >= 0.25 || f >= 1.0 {
                    eprintln!("[{:6.1}s] {} {:.0}%", t0.elapsed().as_secs_f64(), s.label(), f * 100.0);
                    last = (s, f);
                }
                true
            },
            |s| eprintln!("  {:8.2}–{:8.2}  {}", s.start, s.end, s.text),
        )
        .expect("transcrição")
        .expect("não cancelado");
        eprintln!("idioma {} · {:.1}s de áudio em {:.1}s", t.language, t.duration, t0.elapsed().as_secs_f64());
        let out = std::env::var("FILUME_SPEECH_OUT").unwrap_or_default();
        if !out.is_empty() {
            let mut j = String::from("[");
            for (i, s) in t.segments.iter().enumerate() {
                if i > 0 {
                    j.push(',');
                }
                let ws: Vec<String> = s
                    .words
                    .iter()
                    .map(|w| format!("[{:?},{:.3},{:.3},{:.3}]", w.text, w.start, w.end, w.prob))
                    .collect();
                j += &format!("{{\"text\":{:?},\"start\":{:.3},\"end\":{:.3},\"words\":[{}]}}", s.text, s.start, s.end, ws.join(","));
            }
            j.push(']');
            std::fs::write(format!("{out}.json"), j).unwrap();
            let cues = build(&t, &Style::default());
            write(Path::new(&format!("{out}.srt")), &cues).unwrap();
        }
        assert!(!t.segments.is_empty());
    }
}
