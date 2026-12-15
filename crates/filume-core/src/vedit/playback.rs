//! Prévia do editor: relógio guiado pelo som (o vídeo acompanha o que está
//! sendo ouvido) e um desenhista em segundo plano que compõe o quadro pedido
//! mais recente.

use super::compose::{compose, Sources};
use super::media::{AudioOut, Frame, Reader, RATE};
use super::mix::{levels, mix, sample_of, us_of, AudioSources};
use super::project::Project;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

struct Shared {
    project: Arc<Project>,
    playing: bool,
    /// Próxima amostra a misturar.
    pos: i64,
    /// Começar a tocar daqui na próxima chamada (busca/play).
    pending: Option<i64>,
    /// (quadros já pedidos à saída quando `sample` foi o primeiro a sair, sample)
    anchor: Option<(i64, i64)>,
    /// Quadros já entregues à saída.
    served: i64,
    paused_at: i64,
    sources: AudioSources,
    prune: bool,
    /// Medidor: [pico E, pico D, rms E, rms D] do último trecho tocado.
    levels: [f32; 4],
}

/// Toca o áudio do projeto e informa a posição atual.
pub struct Playback {
    shared: Arc<Mutex<Shared>>,
    out: Option<AudioOut>,
}

impl Playback {
    pub fn new(project: Arc<Project>) -> Playback {
        let shared = Arc::new(Mutex::new(Shared {
            project,
            playing: false,
            pos: 0,
            pending: None,
            anchor: None,
            served: 0,
            paused_at: 0,
            sources: AudioSources::default(),
            prune: false,
            levels: [0.0; 4],
        }));
        let sh = shared.clone();
        let mut scratch: Vec<f32> = Vec::new();
        let out = AudioOut::open(move |buf: &mut [f32]| {
            let n = (buf.len() / 2) as i64;
            let mut g = sh.lock().unwrap();
            if let Some(s) = g.pending.take() {
                g.pos = s;
                g.anchor = Some((g.served, s));
            }
            if g.prune {
                g.prune = false;
                let p = g.project.clone();
                g.sources.prune(&p);
            }
            if g.playing {
                scratch.resize(buf.len(), 0.0);
                let p = g.project.clone();
                let pos = g.pos;
                mix(&p, pos, &mut scratch, &mut g.sources);
                buf.copy_from_slice(&scratch);
                g.levels = levels(&scratch);
                g.pos += n;
            } else {
                buf.fill(0.0);
                g.levels = [0.0; 4];
            }
            g.served += n;
        });
        Playback { shared, out }
    }

    pub fn set_project(&self, p: Arc<Project>) {
        let mut g = self.shared.lock().unwrap();
        g.project = p;
        g.prune = true;
    }

    pub fn forget(&self, asset: u64) {
        self.shared.lock().unwrap().sources.forget(asset);
    }

    /// Nível do som tocando agora: [pico E, pico D, rms E, rms D] (0..1).
    pub fn levels(&self) -> [f32; 4] {
        self.shared.lock().unwrap().levels
    }

    pub fn is_playing(&self) -> bool {
        self.shared.lock().unwrap().playing
    }

    /// Há placa de som.
    pub fn has_device(&self) -> bool {
        self.out.as_ref().is_some_and(|o| o.has_device())
    }

    /// Posição atual (µs).
    pub fn position(&self) -> i64 {
        let g = self.shared.lock().unwrap();
        if !g.playing {
            return g.paused_at;
        }
        if let Some(s) = g.pending {
            return us_of(s);
        }
        let played = self.out.as_ref().map(|o| o.played()).unwrap_or(0);
        match g.anchor {
            Some((at, s)) => us_of(s + (played - at).max(0)),
            None => g.paused_at,
        }
    }

    pub fn play_from(&self, t: i64) {
        let mut g = self.shared.lock().unwrap();
        g.playing = true;
        g.anchor = None;
        g.paused_at = t;
        g.pending = Some(sample_of(t));
    }

    pub fn pause(&self) {
        let t = self.position();
        let mut g = self.shared.lock().unwrap();
        g.playing = false;
        g.pending = None;
        g.paused_at = t;
    }

    pub fn seek(&self, t: i64) {
        let playing = self.is_playing();
        if playing {
            self.play_from(t);
        } else {
            self.shared.lock().unwrap().paused_at = t;
        }
    }
}

/// Quadro pronto da prévia.
pub struct Composed {
    pub serial: u64,
    pub t: i64,
    pub frame: Frame,
}

enum Req {
    Frame { project: Arc<Project>, t: i64, w: u32, h: u32, serial: u64 },
    Forget(u64),
}

/// Desenha os quadros da prévia numa thread (atende só o pedido mais recente).
pub struct Previewer {
    tx: Sender<Req>,
    rx: Receiver<Composed>,
    serial: u64,
}

impl Previewer {
    pub fn new(wake: impl Fn() + Send + 'static) -> Previewer {
        let (tx, rq) = channel::<Req>();
        let (done, rx) = channel::<Composed>();
        std::thread::spawn(move || {
            let mut src = Sources::new(false);
            while let Ok(first) = rq.recv() {
                // atende só o pedido de quadro mais recente
                let mut last = None;
                for r in std::iter::once(first).chain(rq.try_iter()) {
                    match r {
                        Req::Forget(a) => src.forget(a),
                        f => last = Some(f),
                    }
                }
                let Some(Req::Frame { project, t, w, h, serial }) = last else { continue };
                let frame = compose(&project, t, w, h, &mut src);
                if done.send(Composed { serial, t, frame }).is_err() {
                    return;
                }
                wake();
            }
        });
        Previewer { tx, rx, serial: 0 }
    }

    /// Pede o quadro de `t`. Devolve o número do pedido.
    pub fn request(&mut self, project: Arc<Project>, t: i64, w: u32, h: u32) -> u64 {
        self.serial += 1;
        let _ = self.tx.send(Req::Frame { project, t, w: w.max(2), h: h.max(2), serial: self.serial });
        self.serial
    }

    /// Esquece o que estava guardado de um arquivo (reapontado).
    pub fn forget(&self, asset: u64) {
        let _ = self.tx.send(Req::Forget(asset));
    }

    /// O quadro mais recente que ficou pronto.
    pub fn take(&mut self) -> Option<Composed> {
        let mut last = None;
        while let Ok(c) = self.rx.try_recv() {
            last = Some(c);
        }
        last
    }
}

/// Miniatura de um vídeo (quadro em `t`) ou de uma imagem.
pub fn thumbnail(path: &std::path::Path, image: bool, t: i64, max_w: u32, max_h: u32) -> crate::Result<Frame> {
    if image {
        let img = crate::Image::load(path)?;
        let mut f = Frame { w: img.width(), h: img.height(), px: img.pixels().to_vec() };
        while (f.w > max_w * 2 || f.h > max_h * 2) && f.w > 2 && f.h > 2 {
            f = super::compose::halve_pub(&f);
        }
        return Ok(f);
    }
    let mut r = Reader::open(path)?;
    if !r.info.has_video {
        return Err("sem vídeo".into());
    }
    let t = t.min((r.info.duration_us - 1).max(0));
    Ok(r.frame(t, max_w, max_h, false)?.0)
}

/// Quantos quadros de áudio por segundo.
pub const AUDIO_RATE: i64 = RATE;
