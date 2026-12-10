//! Miniaturas da faixa da pasta: lidas em segundo plano só para as que estão
//! visíveis (a mais recente pedida primeiro), com um limite de memória.

use filume_core::photo;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

const SIDE: u32 = 160;
const KEEP: usize = 400;

pub struct Thumbs {
    tex: HashMap<PathBuf, Option<egui::TextureHandle>>,
    pending: HashSet<PathBuf>,
    tx: Sender<PathBuf>,
    rx: Receiver<(PathBuf, Option<egui::ColorImage>)>,
}

impl Thumbs {
    pub fn new(ctx: &egui::Context) -> Thumbs {
        let (tx, req) = channel::<PathBuf>();
        let (out, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            while let Ok(first) = req.recv() {
                let mut queue = vec![first];
                queue.extend(req.try_iter());
                while let Some(p) = queue.pop() {
                    let img = photo::load(&p, SIDE).ok().and_then(|ph| ph.frames.into_iter().next()).map(|f| {
                        egui::ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.rgba)
                    });
                    if out.send((p, img)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                    queue.extend(req.try_iter());
                }
            }
        });
        Thumbs { tex: HashMap::new(), pending: HashSet::new(), tx, rx }
    }

    /// None = ainda não pedida; Some(None) = não abriu.
    pub fn get(&self, p: &PathBuf) -> Option<Option<&egui::TextureHandle>> {
        self.tex.get(p).map(|t| t.as_ref())
    }

    pub fn want(&mut self, paths: Vec<PathBuf>) {
        for p in paths {
            if !self.pending.contains(&p) && !self.tex.contains_key(&p) && self.tx.send(p.clone()).is_ok() {
                self.pending.insert(p);
            }
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((p, img)) = self.rx.try_recv() {
            self.pending.remove(&p);
            let t = img.map(|ci| ctx.load_texture(format!("thumb-{}", p.display()), ci, egui::TextureOptions::LINEAR));
            if self.tex.len() >= KEEP {
                self.tex.clear();
            }
            self.tex.insert(p, t);
        }
    }

    pub fn clear(&mut self) {
        self.tex.clear();
    }
}
