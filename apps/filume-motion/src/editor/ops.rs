//! Operações de edição da fase F2: ferramentas da linha do tempo, modo
//! ripple, J/K/L, marcas de entrada/saída (levantar, extrair, inserir,
//! sobrescrever), marcadores, congelar quadro, reverter e recuperar áudio.

use super::{projects_dir, Editor};
use filume_core::vedit::project::ItemKind;
use filume_core::vedit::{render, SEC};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

/// Ferramenta ativa da linha do tempo.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tool {
    #[default]
    Select,
    /// Navalha: clicar num clipe corta ali.
    Razor,
    /// Roll: arrastar um corte move o ponto de edição entre os dois clipes.
    Roll,
    /// Slip: arrastar troca o trecho mostrado, sem mudar lugar nem duração.
    Slip,
    /// Slide: arrastar move o clipe entre os vizinhos, que se ajustam.
    Slide,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::Select => "Seleção",
            Tool::Razor => "Navalha",
            Tool::Roll => "Roll",
            Tool::Slip => "Slip",
            Tool::Slide => "Slide",
        }
    }
    pub fn help(self) -> &'static str {
        match self {
            Tool::Select => "Seleciona, move e apara os clipes",
            Tool::Razor => "Clique num clipe para cortá-lo ali (Shift: corta em todas as trilhas)",
            Tool::Roll => "Arraste um corte entre dois clipes colados: um encurta e o outro cresce",
            Tool::Slip => "Arraste um vídeo ou áudio para trocar o trecho mostrado, sem mudar lugar nem duração",
            Tool::Slide => "Arraste um clipe entre os vizinhos colados: ele anda e os vizinhos se ajustam",
        }
    }
}

/// Cópia invertida sendo gravada.
pub struct ReverseJob {
    pub item: u64,
    pub out: PathBuf,
    rx: Receiver<Result<bool, String>>,
    pub cancel: Arc<AtomicBool>,
    pub progress: Arc<AtomicU32>,
}

impl ReverseJob {
    pub fn fraction(&self) -> f32 {
        self.progress.load(Ordering::Relaxed) as f32 / 1e6
    }
}

/// Hash curto e estável de um texto (nomes de arquivos gerados).
fn fnv(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// Velocidades do J/L.
const SHUTTLE: [f64; 4] = [1.0, 2.0, 4.0, 8.0];

impl Editor {
    pub(super) fn set_tool(&mut self, t: Tool) {
        self.tool = t;
    }

    pub(super) fn toggle_ripple(&mut self) {
        self.project.ripple = !self.project.ripple;
        let msg = if self.project.ripple {
            "Modo ripple ligado: excluir e aparar puxam (ou empurram) o que vem depois na mesma trilha"
        } else {
            "Modo ripple desligado: excluir e aparar deixam o vão"
        };
        self.notes.push((true, msg.into()));
    }

    pub(super) fn ripple_delete(&mut self) {
        let ids: Vec<u64> = self.sel.iter().copied().filter(|id| !self.project.is_locked(*id)).collect();
        if ids.is_empty() {
            return;
        }
        self.project.ripple_remove(&ids);
        self.sel.clear();
    }

    /// O clipe para congelar/reverter/recuperar áudio: o selecionado, ou o
    /// de vídeo sob o cursor (de cima para baixo).
    fn target_clip(&self) -> Option<u64> {
        if self.sel.len() == 1 {
            return self.sel.first().copied();
        }
        if let Some(s) = self.single() {
            return Some(s.id);
        }
        let t = self.playhead;
        self.project
            .tracks
            .iter()
            .filter(|tr| !tr.locked && !tr.hidden)
            .flat_map(|tr| tr.items.iter())
            .find(|i| i.start <= t && t < i.end() && matches!(i.kind, ItemKind::Media { video: true, .. }))
            .map(|i| i.id)
    }

    // ------------------------------------------------------------ J/K/L

    /// J (dir < 0), K (0) e L (dir > 0). L toca normalmente; repetido, acelera.
    /// J toca para trás (sem som), também acelerando.
    pub(super) fn shuttle(&mut self, dir: i32) {
        if dir == 0 {
            self.shuttle = 0.0;
            self.pause();
            return;
        }
        let playing = self.playing();
        let next = |cur: f64| SHUTTLE.iter().copied().find(|v| *v > cur.abs() + 0.01).unwrap_or(*SHUTTLE.last().unwrap());
        if dir > 0 {
            if self.shuttle <= 0.0 && !playing {
                self.shuttle = 0.0;
                self.toggle_play();
                return;
            }
            let cur = if self.shuttle > 0.0 { self.shuttle } else if playing { 1.0 } else { 0.0 };
            self.pause();
            self.shuttle = next(cur);
        } else {
            self.pause();
            self.shuttle = if self.shuttle < 0.0 { -next(self.shuttle) } else { -1.0 };
        }
        self.shuttle_t = None;
    }

    /// Avança o cursor no J/L rápido (a prévia mostra os quadros sem som).
    pub(super) fn shuttle_tick(&mut self, ctx: &egui::Context) {
        if self.shuttle == 0.0 {
            return;
        }
        if self.playing() {
            self.shuttle = 0.0;
            return;
        }
        let now = ctx.input(|i| i.time);
        let dt = self.shuttle_t.map(|t0| (now - t0).min(0.1)).unwrap_or(0.0);
        self.shuttle_t = Some(now);
        let t = self.playhead + (dt * self.shuttle * SEC as f64) as i64;
        let d = self.duration();
        if t <= 0 || t >= d {
            self.shuttle = 0.0;
        }
        self.seek(t.clamp(0, d));
        ctx.request_repaint();
    }

    // ------------------------------------------------------------ entrada e saída

    pub(super) fn mark(&mut self, out: bool) {
        let t = self.playhead;
        if out {
            self.project.mark_out = Some(t);
            if self.project.mark_in.is_some_and(|a| a >= t) {
                self.project.mark_in = None;
            }
        } else {
            self.project.mark_in = Some(t);
            if self.project.mark_out.is_some_and(|b| b <= t) {
                self.project.mark_out = None;
            }
        }
    }

    pub(super) fn clear_marks(&mut self) {
        self.project.mark_in = None;
        self.project.mark_out = None;
    }

    pub(super) fn go_mark(&mut self, out: bool) {
        let t = if out { self.project.mark_out } else { self.project.mark_in };
        if let Some(t) = t {
            self.pause();
            self.seek(t);
        }
    }

    /// Levantar (deixa o vão) ou extrair (fecha) o trecho entre as marcas.
    pub(super) fn lift(&mut self, close: bool) {
        let (Some(a), Some(b)) = (self.project.mark_in, self.project.mark_out) else {
            self.notes.push((false, "Marque a entrada e a saída (I e O) antes".into()));
            return;
        };
        if b <= a {
            return;
        }
        self.project.lift_range(a, b, close);
        self.sel.clear();
        // como no Premiere: as marcas saem depois de levantar/extrair
        self.project.mark_in = None;
        self.project.mark_out = None;
        if close {
            self.seek(a);
        }
    }

    /// Inserir (empurrando) ou sobrescrever o arquivo escolhido na biblioteca, no cursor.
    pub(super) fn insert_asset(&mut self, overwrite: bool) {
        let Some(asset) = self.lib.picked.filter(|a| self.project.asset(*a).is_some_and(|x| !x.missing)) else {
            self.notes.push((false, "Escolha um arquivo na aba Mídia (um clique) antes".into()));
            return;
        };
        let at = self.playhead;
        let Some(it) = self.project.item_for_asset(asset, at) else { return };
        let (id, len) = (it.id, it.duration());
        let main = self.project.ensure_main();
        let ti = if it.is_base() {
            main
        } else if !it.is_visual() {
            (main + 1).min(self.project.tracks.len())
        } else {
            main
        };
        if overwrite {
            self.project.overwrite(it, ti);
        } else {
            self.project.insert_ripple(it, ti);
        }
        self.sel = vec![id];
        let end = self.project.item(id).map(|i| i.end()).unwrap_or(at + len);
        self.seek(end);
    }

    // ------------------------------------------------------------ marcadores

    pub(super) fn add_marker(&mut self) {
        let t = self.playhead;
        let frame = self.project.canvas.frame_us().round() as i64;
        if let Some(m) = self.project.markers.iter().find(|m| (m.time - t).abs() <= frame) {
            self.tl.marker_edit = Some(m.id);
            return;
        }
        let id = self.project.add_marker(t);
        self.tl.marker_edit = Some(id);
    }

    pub(super) fn jump_marker(&mut self, next: bool) {
        let t = self.playhead;
        let to = if next {
            self.project.markers.iter().map(|m| m.time).filter(|x| *x > t + 1000).min()
        } else {
            self.project.markers.iter().map(|m| m.time).filter(|x| *x < t - 1000).max()
        };
        if let Some(to) = to {
            self.pause();
            self.seek(to);
        }
    }

    // ------------------------------------------------------------ congelar, reverter, áudio

    pub(super) fn freeze_frame(&mut self) {
        let Some(id) = self.target_clip() else {
            self.notes.push((false, "Ponha o cursor sobre um vídeo para congelar o quadro".into()));
            return;
        };
        let Some(it) = self.project.item(id).cloned() else { return };
        let ItemKind::Media { asset, video: true, .. } = it.kind else {
            self.notes.push((false, "Congelar quadro funciona com vídeos".into()));
            return;
        };
        let t = if self.playhead >= it.start && self.playhead < it.end() { self.playhead } else { it.start };
        let Some(src) = self.project.asset(asset).map(|a| a.path.clone()) else { return };
        let st = it.source_time(t);
        // o nome do arquivo vira o rótulo do clipe: legível, e o hash fica na pasta
        let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let tc = super::fmt_time(st).replace(':', ".");
        let out = projects_dir().join(".quadros").join(format!("{}-{st}", fnv(&src.to_string_lossy()))).join(format!("{stem} quadro {tc}.png"));
        let _ = std::fs::create_dir_all(out.parent().unwrap());
        if !out.exists() {
            if let Err(e) = render::save_frame(&src, st, &out) {
                self.notes.push((false, format!("Não deu para congelar o quadro: {e}")));
                return;
            }
        }
        let img = match self.project.import(&out) {
            Ok(a) => a,
            Err(e) => {
                self.notes.push((false, format!("Não deu para congelar o quadro: {e}")));
                return;
            }
        };
        if let Some(nid) = self.project.freeze(id, t, img, 3 * SEC) {
            self.sel = vec![nid];
            self.seek(t);
            self.notes.push((true, "Quadro congelado por 3 s (apare para mudar a duração)".into()));
        }
    }

    pub(super) fn reverse(&mut self) {
        if self.reverse_job.is_some() {
            self.notes.push((false, "Já há um clipe sendo revertido".into()));
            return;
        }
        let Some(id) = self.target_clip() else {
            self.notes.push((false, "Selecione um vídeo para reverter".into()));
            return;
        };
        let Some(it) = self.project.item(id).cloned() else { return };
        let ItemKind::Media { asset, src_in, src_out, video: true, .. } = it.kind else {
            self.notes.push((false, "Reverter funciona com vídeos".into()));
            return;
        };
        if it.reverse_of.is_some() {
            // já invertido: volta ao original na hora
            self.project.set_reversed(id, 0, 0);
            self.notes.push((true, "O clipe voltou a tocar para a frente".into()));
            return;
        }
        let Some(src) = self.project.asset(asset).map(|a| a.path.clone()) else { return };
        let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let out = projects_dir().join(".reversos").join(format!("{}-{src_in}-{src_out}", fnv(&src.to_string_lossy()))).join(format!("{stem} reverso.mp4"));
        let _ = std::fs::create_dir_all(out.parent().unwrap());
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU32::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let (c2, p2, o2) = (cancel.clone(), progress.clone(), out.clone());
        if out.exists() {
            let _ = tx.send(Ok(true));
        } else {
            std::thread::spawn(move || {
                let r = render::reverse_clip(&src, src_in, src_out, &o2, |f| {
                    p2.store((f.clamp(0.0, 1.0) * 1e6) as u32, Ordering::Relaxed);
                    !c2.load(Ordering::Relaxed)
                });
                let _ = tx.send(r);
            });
        }
        self.pause();
        self.reverse_job = Some(ReverseJob { item: id, out, rx, cancel, progress });
    }

    /// Acompanha a cópia invertida; quando termina, troca o trecho do clipe.
    pub(super) fn reverse_tick(&mut self, ctx: &egui::Context) {
        let Some(j) = &self.reverse_job else { return };
        let r = match j.rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
                return;
            }
            Err(_) => Err("o trabalho parou".into()),
        };
        let j = self.reverse_job.take().unwrap();
        match r {
            Ok(true) => match self.project.import(&j.out) {
                Ok(a) => {
                    let len = self.project.asset(a).map(|x| x.duration).unwrap_or(0);
                    let orig = self.project.item(j.item).map(|i| match i.kind {
                        ItemKind::Media { src_in, src_out, .. } => src_out - src_in,
                        _ => len,
                    });
                    match orig {
                        Some(o) => {
                            self.project.set_reversed(j.item, a, len.min(o).max(1));
                            self.notes.push((true, "Clipe revertido: agora toca de trás para frente".into()));
                        }
                        None => self.notes.push((false, "O clipe foi apagado antes de terminar".into())),
                    }
                }
                Err(e) => self.notes.push((false, format!("Não deu para reverter: {e}"))),
            },
            Ok(false) => {
                let _ = std::fs::remove_file(&j.out);
                self.notes.push((true, "Reversão cancelada".into()));
            }
            Err(e) => self.notes.push((false, format!("Não deu para reverter: {e}"))),
        }
    }

    pub(super) fn restore_audio(&mut self) {
        let Some(id) = self.target_clip() else { return };
        if self.project.restore_audio(id) {
            let vid = self.project.item(id).map(|i| i.id).unwrap_or(id);
            self.sel = vec![vid];
            self.notes.push((true, "Áudio recuperado: voltou para o vídeo".into()));
        } else {
            self.notes.push((false, "Este clipe não tem áudio separado para recuperar".into()));
        }
    }
}
