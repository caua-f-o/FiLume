//! Reprodução de vídeo (FiMotion) sobre o motor libmpv do núcleo C++.
//!
//! O `Player` é seguro para usar de várias threads: o núcleo mantém o estado
//! e o quadro atual atrás de travas próprias. O áudio sai direto pelo motor.

use crate::{cstr_buf, ffi, last_error, take_cstr, to_c, Result};
use std::ffi::c_void;
use std::os::raw::c_char;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

/// Caminho do motor de vídeo, ou o motivo de ele não estar disponível.
pub fn engine() -> Result<PathBuf> {
    let mut p: *mut c_char = std::ptr::null_mut();
    if unsafe { ffi::fl_video_engine(&mut p) } != 0 {
        return Err(last_error());
    }
    Ok(take_cstr(p).map(PathBuf::from).unwrap_or_default())
}

/// Retrato do estado da reprodução.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub pos: f64,
    pub duration: f64,
    pub volume: f64,
    pub speed: f64,
    /// Até onde o arquivo já foi lido à frente (segundos), 0 se desconhecido.
    pub cache_end: f64,
    pub paused: bool,
    pub eof: bool,
    pub idle: bool,
    pub mute: bool,
    pub seeking: bool,
    pub buffering: bool,
    /// Tamanho de exibição (com a proporção da tela aplicada).
    pub width: u32,
    pub height: u32,
    pub has_video: bool,
    pub has_audio: bool,
    pub playlist_pos: i32,
    pub file_serial: u32,
    pub end_serial: u32,
    pub end_reason: i32,
    pub tracks_serial: u32,
    pub error: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    Video,
    Audio,
    Sub,
}

#[derive(Clone, Debug)]
pub struct Track {
    pub id: i64,
    pub kind: TrackKind,
    pub title: String,
    pub lang: String,
    pub codec: String,
    pub selected: bool,
    pub external: bool,
    pub default: bool,
    /// Imagem de capa (faixa de vídeo de um arquivo de áudio).
    pub albumart: bool,
    pub channels: i64,
}

impl Track {
    /// Nome para mostrar no menu.
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.title.is_empty() {
            parts.push(self.title.clone());
        }
        if !self.lang.is_empty() {
            parts.push(lang_name(&self.lang));
        }
        if parts.is_empty() {
            parts.push(format!("Faixa {}", self.id));
        }
        let mut extra: Vec<String> = Vec::new();
        if !self.codec.is_empty() {
            extra.push(self.codec.to_uppercase());
        }
        match self.channels {
            1 => extra.push("mono".into()),
            2 => extra.push("estéreo".into()),
            6 => extra.push("5.1".into()),
            8 => extra.push("7.1".into()),
            n if n > 2 => extra.push(format!("{n} canais")),
            _ => {}
        }
        if self.external {
            extra.push("arquivo externo".into());
        }
        if extra.is_empty() {
            parts.join(" · ")
        } else {
            format!("{} ({})", parts.join(" · "), extra.join(", "))
        }
    }
}

/// Nome do idioma em português para os códigos mais comuns.
pub fn lang_name(code: &str) -> String {
    let c = code.to_ascii_lowercase();
    let n = match c.as_str() {
        "pt" | "por" | "pob" => "Português",
        "pt-br" => "Português (Brasil)",
        "pt-pt" => "Português (Portugal)",
        "en" | "eng" => "Inglês",
        "es" | "spa" => "Espanhol",
        "fr" | "fre" | "fra" => "Francês",
        "de" | "ger" | "deu" => "Alemão",
        "it" | "ita" => "Italiano",
        "ja" | "jpn" => "Japonês",
        "ko" | "kor" => "Coreano",
        "zh" | "chi" | "zho" => "Chinês",
        "ru" | "rus" => "Russo",
        "ar" | "ara" => "Árabe",
        "hi" | "hin" => "Hindi",
        "nl" | "dut" | "nld" => "Holandês",
        "pl" | "pol" => "Polonês",
        "tr" | "tur" => "Turco",
        "sv" | "swe" => "Sueco",
        "und" => "Indefinido",
        _ => return code.to_string(),
    };
    n.to_string()
}

#[derive(Clone, Debug)]
pub struct Chapter {
    pub title: String,
    pub time: f64,
}

type Wake = Box<dyn Fn() + Send + Sync>;

pub struct Player {
    ptr: NonNull<ffi::FlVideo>,
    wake: Option<Box<Wake>>,
}

// SAFETY: o núcleo protege estado e quadros com travas; o mpv é thread-safe.
unsafe impl Send for Player {}
unsafe impl Sync for Player {}

unsafe extern "C" fn wake_tramp(ud: *mut c_void) {
    if !ud.is_null() {
        let f = &*(ud as *const Wake);
        f();
    }
}

impl Player {
    /// Cria um reprodutor. `options`: opções extras do motor ("chave", "valor").
    pub fn new(options: &[(&str, &str)]) -> Result<Player> {
        let opts: String = options.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
        let c = to_c(&opts);
        let p = unsafe { ffi::fl_video_create(c.as_ptr()) };
        NonNull::new(p).map(|ptr| Player { ptr, wake: None }).ok_or_else(last_error)
    }

    fn raw(&self) -> *mut ffi::FlVideo {
        self.ptr.as_ptr()
    }

    /// Chamada (de outra thread) quando há quadro ou estado novo.
    pub fn on_wake(&mut self, f: impl Fn() + Send + Sync + 'static) {
        unsafe { ffi::fl_video_set_wakeup(self.raw(), None, std::ptr::null_mut()) };
        let b: Box<Wake> = Box::new(Box::new(f));
        let ud = &*b as *const Wake as *mut c_void;
        self.wake = Some(b);
        unsafe { ffi::fl_video_set_wakeup(self.raw(), Some(wake_tramp), ud) };
    }

    pub fn command(&self, args: &[&str]) -> Result<()> {
        let cs: Vec<_> = args.iter().map(|a| to_c(a)).collect();
        let mut ptrs: Vec<*const c_char> = cs.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        if unsafe { ffi::fl_video_command(self.raw(), ptrs.as_ptr()) } != 0 {
            return Err(last_error());
        }
        Ok(())
    }

    pub fn set(&self, name: &str, value: &str) -> Result<()> {
        let (n, v) = (to_c(name), to_c(value));
        if unsafe { ffi::fl_video_set(self.raw(), n.as_ptr(), v.as_ptr()) } != 0 {
            return Err(last_error());
        }
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<String> {
        let n = to_c(name);
        take_cstr(unsafe { ffi::fl_video_get(self.raw(), n.as_ptr()) })
    }

    pub fn get_f64(&self, name: &str) -> Option<f64> {
        let n = to_c(name);
        let mut v = 0.0;
        (unsafe { ffi::fl_video_get_double(self.raw(), n.as_ptr(), &mut v) } == 0).then_some(v)
    }

    fn get_i64(&self, name: &str) -> i64 {
        self.get(name).and_then(|s| s.trim().parse().ok()).unwrap_or(0)
    }

    fn get_flag(&self, name: &str) -> bool {
        self.get(name).as_deref() == Some("yes")
    }

    // ------------------------------------------------------------ controle

    /// Abre um arquivo (substitui a lista).
    pub fn load(&self, path: &Path) -> Result<()> {
        self.command(&["loadfile", &path.to_string_lossy(), "replace"])
    }

    /// Acrescenta um arquivo à lista de reprodução.
    pub fn append(&self, path: &Path) -> Result<()> {
        self.command(&["loadfile", &path.to_string_lossy(), "append"])
    }

    pub fn stop(&self) -> Result<()> {
        self.command(&["stop"])
    }

    pub fn set_pause(&self, paused: bool) -> Result<()> {
        self.set("pause", if paused { "yes" } else { "no" })
    }

    /// Vai para `secs` (absoluto). `exact`: quadro exato (mais lento).
    pub fn seek(&self, secs: f64, exact: bool) -> Result<()> {
        self.command(&["seek", &format!("{secs:.3}"), if exact { "absolute+exact" } else { "absolute+keyframes" }])
    }

    pub fn seek_relative(&self, secs: f64) -> Result<()> {
        self.command(&["seek", &format!("{secs:.3}"), "relative+exact"])
    }

    /// Avança (`forward`) ou volta um quadro (pausa a reprodução).
    pub fn frame_step(&self, forward: bool) -> Result<()> {
        self.command(&[if forward { "frame-step" } else { "frame-back-step" }])
    }

    pub fn set_volume(&self, v: f64) -> Result<()> {
        self.set("volume", &format!("{:.1}", v.clamp(0.0, 150.0)))
    }

    pub fn set_mute(&self, m: bool) -> Result<()> {
        self.set("mute", if m { "yes" } else { "no" })
    }

    pub fn set_speed(&self, s: f64) -> Result<()> {
        self.set("speed", &format!("{:.3}", s.clamp(0.1, 8.0)))
    }

    /// Faixa de áudio, vídeo ou legenda (`None` desliga).
    pub fn select_track(&self, kind: TrackKind, id: Option<i64>) -> Result<()> {
        let prop = match kind {
            TrackKind::Video => "vid",
            TrackKind::Audio => "aid",
            TrackKind::Sub => "sid",
        };
        self.set(prop, &id.map(|i| i.to_string()).unwrap_or_else(|| "no".into()))
    }

    /// Carrega uma legenda externa e a seleciona.
    pub fn add_subtitle(&self, path: &Path) -> Result<()> {
        self.command(&["sub-add", &path.to_string_lossy(), "select"])
    }

    // ------------------------------------------------------------ leitura

    pub fn state(&self) -> State {
        let mut s: ffi::FlVideoState = unsafe { std::mem::zeroed() };
        unsafe { ffi::fl_video_state(self.raw(), &mut s) };
        State {
            pos: s.pos.max(0.0),
            duration: s.duration.max(0.0),
            volume: s.volume,
            speed: s.speed,
            cache_end: s.cache_end.max(0.0),
            paused: s.paused != 0,
            eof: s.eof != 0,
            idle: s.idle != 0,
            mute: s.mute != 0,
            seeking: s.seeking != 0,
            buffering: s.buffering != 0,
            width: s.width.max(0) as u32,
            height: s.height.max(0) as u32,
            has_video: s.has_video != 0,
            has_audio: s.has_audio != 0,
            playlist_pos: s.playlist_pos,
            file_serial: s.file_serial,
            end_serial: s.end_serial,
            end_reason: s.end_reason,
            tracks_serial: s.tracks_serial,
            error: cstr_buf(&s.error),
        }
    }

    pub fn tracks(&self) -> Vec<Track> {
        let n = self.get_i64("track-list/count");
        (0..n)
            .filter_map(|i| {
                let k = |f: &str| format!("track-list/{i}/{f}");
                let kind = match self.get(&k("type"))?.as_str() {
                    "video" => TrackKind::Video,
                    "audio" => TrackKind::Audio,
                    "sub" => TrackKind::Sub,
                    _ => return None,
                };
                Some(Track {
                    id: self.get_i64(&k("id")),
                    kind,
                    title: self.get(&k("title")).unwrap_or_default(),
                    lang: self.get(&k("lang")).unwrap_or_default(),
                    codec: self.get(&k("codec")).unwrap_or_default(),
                    selected: self.get_flag(&k("selected")),
                    external: self.get_flag(&k("external")),
                    default: self.get_flag(&k("default")),
                    albumart: self.get_flag(&k("albumart")),
                    channels: self.get_i64(&k("demux-channel-count")),
                })
            })
            .collect()
    }

    pub fn chapters(&self) -> Vec<Chapter> {
        let n = self.get_i64("chapter-list/count");
        (0..n)
            .map(|i| Chapter {
                title: self.get(&format!("chapter-list/{i}/title")).unwrap_or_default(),
                time: self.get_f64(&format!("chapter-list/{i}/time")).unwrap_or(0.0),
            })
            .collect()
    }

    /// Título do arquivo (metadados ou nome).
    pub fn title(&self) -> String {
        self.get("media-title").unwrap_or_default()
    }

    // ------------------------------------------------------------ quadros

    /// Tamanho (pixels) em que o motor deve desenhar os quadros.
    pub fn set_target(&self, w: u32, h: u32) {
        unsafe { ffi::fl_video_set_target(self.raw(), w.min(16384) as i32, h.min(16384) as i32) };
    }

    /// Pede para redesenhar o quadro atual (por exemplo, depois de trocar a legenda pausado).
    pub fn redraw(&self) {
        unsafe { ffi::fl_video_redraw(self.raw()) };
    }

    /// Copia o quadro atual para `buf` (RGBA, linhas de w*4) se for mais novo
    /// que `have`. Devolve (número do quadro, largura, altura) quando copiou.
    pub fn frame(&self, have: u64, buf: &mut Vec<u8>) -> Option<(u64, u32, u32)> {
        let (mut w, mut h) = (0i32, 0i32);
        for _ in 0..3 {
            let serial = unsafe { ffi::fl_video_frame(self.raw(), have, std::ptr::null_mut(), 0, &mut w, &mut h) };
            if serial == have || w <= 0 || h <= 0 {
                return None;
            }
            let need = w as usize * h as usize * 4;
            if buf.len() != need {
                buf.resize(need, 0);
            }
            let (mut w2, mut h2) = (0i32, 0i32);
            let got = unsafe { ffi::fl_video_frame(self.raw(), have, buf.as_mut_ptr(), buf.len(), &mut w2, &mut h2) };
            if got != have && w2 == w && h2 == h {
                return Some((got, w as u32, h as u32));
            }
            // o tamanho mudou entre as duas chamadas: tenta de novo
        }
        None
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe { ffi::fl_video_destroy(self.raw()) };
        self.wake = None;
    }
}

/// Formata segundos como "1:02:03" ou "2:03".
pub fn format_time(secs: f64) -> String {
    let t = if secs.is_finite() { secs.max(0.0) as u64 } else { 0 };
    let (h, m, s) = (t / 3600, (t / 60) % 60, t % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn times() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(65.4), "1:05");
        assert_eq!(format_time(3723.0), "1:02:03");
        assert_eq!(format_time(f64::NAN), "0:00");
    }

    /// Reproduz um vídeo gerado pelo ffmpeg (FIVIDEO_TEST_CLIP) sem áudio real.
    #[test]
    fn plays_clip() {
        let Ok(clip) = std::env::var("FIVIDEO_TEST_CLIP") else { return };
        if engine().is_err() {
            return;
        }
        let mut p = Player::new(&[("ao", "null")]).expect("player");
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h2 = hits.clone();
        p.on_wake(move || {
            h2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        p.set_target(320, 180);
        p.load(Path::new(&clip)).unwrap();
        let t0 = Instant::now();
        let mut buf = Vec::new();
        let mut frames = 0;
        let mut have = 0;
        while t0.elapsed() < Duration::from_secs(4) {
            if let Some((s, w, h)) = p.frame(have, &mut buf) {
                assert_eq!((w, h), (320, 180));
                assert!(buf.chunks(4).all(|px| px[3] == 255));
                have = s;
                frames += 1;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let st = p.state();
        assert!(st.has_video, "{st:?}");
        assert!(st.duration > 1.0, "{st:?}");
        assert!(st.width > 0 && st.height > 0);
        assert!(frames > 20, "poucos quadros: {frames}");
        assert!(hits.load(std::sync::atomic::Ordering::Relaxed) > 0);
        let tracks = p.tracks();
        assert!(tracks.iter().any(|t| t.kind == TrackKind::Video && t.selected));
        p.seek(0.5, true).unwrap();
        p.set_pause(true).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let st = p.state();
        assert!(st.paused && (st.pos - 0.5).abs() < 0.2, "{st:?}");
    }

    #[test]
    fn bad_file() {
        if engine().is_err() {
            return;
        }
        let p = Player::new(&[("ao", "null")]).expect("player");
        let dir = std::env::temp_dir().join("fivideo-bad.mp4");
        std::fs::write(&dir, b"isto nao e um video").unwrap();
        let before = p.state().end_serial;
        p.load(&dir).unwrap();
        let t0 = Instant::now();
        while p.state().end_serial == before && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let st = p.state();
        assert_eq!(st.end_reason, 4, "{st:?}");
        assert!(!st.error.is_empty());
    }
}

/// Desempenho do renderizador de software: quadros por segundo em 1920×1080.
/// `FIVIDEO_BENCH=arquivo cargo test --release -p filume-core bench_render -- --ignored --nocapture`
#[cfg(test)]
#[test]
#[ignore]
fn bench_render() {
    use std::time::{Duration, Instant};
    let Ok(clip) = std::env::var("FIVIDEO_BENCH") else { return };
    let p = Player::new(&[("ao", "null")]).expect("player");
    p.set_target(1920, 1080);
    p.load(Path::new(&clip)).unwrap();
    std::thread::sleep(Duration::from_millis(800));
    let (mut have, mut frames, mut buf) = (0, 0, Vec::new());
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(6) {
        if let Some((s, _, _)) = p.frame(have, &mut buf) {
            have = s;
            frames += 1;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let drops = p.get("frame-drop-count").unwrap_or_default();
    let vo_drops = p.get("vo-delayed-frame-count").unwrap_or_default();
    println!("quadros entregues em 6 s: {frames} ({:.1}/s), descartados: {drops}, atrasados: {vo_drops}", frames as f64 / 6.0);
}
