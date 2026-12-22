//! Uma aba: o texto, de onde veio e como volta para o disco.

use crate::buffer::{Buffer, Sel};
use crate::doc::Loader;
use crate::draft::Draft;
use crate::save::{self, Format, Stamp};
use crate::view::View;
use encoding_rs::Encoding;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

pub struct Saving {
    path: PathBuf,
    rev: u64,
    format: Format,
    rx: Receiver<Result<Stamp, save::Error>>,
}

pub struct Tab {
    pub id: u64,
    pub path: Option<PathBuf>,
    pub name: String,
    pub buf: Buffer,
    pub view: View,
    pub format: Format,
    saved_format: Format,
    /// Como o arquivo estava quando foi lido ou salvo por último.
    pub disk: Option<Stamp>,
    loader: Option<Loader>,
    /// Por que não dá para editar.
    pub lock: Option<&'static str>,
    pub error: Option<String>,
    /// O arquivo mudou (ou sumiu) fora daqui.
    pub outside: Option<&'static str>,
    pub saving: Option<Saving>,
    /// Fechar assim que terminar de salvar.
    pub then_close: bool,
    pub draft: Option<(u64, Format)>,
    /// Rascunho de outra sessão que deu origem a esta aba.
    pub old_draft: Option<PathBuf>,
    pub recovered: bool,
    /// Já entrou na lista de recentes da central.
    pub recent: bool,
}

pub enum Saved {
    Done,
    Failed(save::Error),
}

pub fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

impl Tab {
    pub fn blank(id: u64, name: String) -> Tab {
        Tab {
            id,
            path: None,
            name,
            buf: Buffer::default(),
            view: View::default(),
            format: Format::default(),
            saved_format: Format::default(),
            disk: None,
            loader: None,
            lock: None,
            error: None,
            outside: None,
            saving: None,
            then_close: false,
            draft: None,
            old_draft: None,
            recovered: false,
            recent: false,
        }
    }

    pub fn load(id: u64, l: Loader) -> Tab {
        let mut t = Tab::blank(id, file_name(&l.path));
        t.path = Some(l.path.clone());
        t.lock = Some("O arquivo ainda está carregando");
        t.loader = Some(l);
        t
    }

    pub fn restore(id: u64, file: PathBuf, d: Draft) -> Tab {
        let mut t = Tab::blank(id, d.name);
        t.path = d.path;
        t.buf = Buffer::new(d.text);
        t.buf.eol = d.eol;
        t.buf.mark_unsaved();
        t.buf.sel = Sel::at(d.caret.min(t.buf.text().len_chars()));
        t.view.reveal = true;
        (t.format, t.saved_format) = (d.format, d.format);
        t.disk = d.disk;
        t.old_draft = Some(file);
        t.recovered = true;
        t
    }

    /// Lê de novo do disco, com outra codificação se for pedida.
    pub fn reload(&mut self, ctx: &egui::Context, force: Option<&'static Encoding>) {
        let Some(p) = self.path.clone() else { return };
        let l = Loader::start(p, force);
        l.attach(ctx);
        self.loader = Some(l);
        self.lock = Some("O arquivo ainda está carregando");
        self.error = None;
        self.outside = None;
        self.recovered = false;
    }

    pub fn attach(&self, ctx: &egui::Context) {
        if let Some(l) = &self.loader {
            l.attach(ctx);
        }
    }

    pub fn loading(&self) -> bool {
        self.loader.is_some()
    }

    /// Novidades da leitura.
    pub fn poll_load(&mut self) -> bool {
        let Some(d) = self.loader.as_ref().and_then(|l| l.take()) else { return false };
        if d.complete {
            self.loader = None;
        }
        self.error = d.error;
        if self.error.is_some() {
            self.lock = Some("O arquivo não pôde ser aberto");
            return true;
        }
        let sel = self.buf.sel;
        self.buf = Buffer::new(d.text);
        let max = self.buf.text().len_chars();
        self.buf.sel = Sel { anchor: sel.anchor.min(max), head: sel.head.min(max) };
        (self.format, self.saved_format) = (d.format, d.format);
        if d.stamp.is_some() {
            self.disk = d.stamp;
        }
        if d.complete {
            self.lock = if d.truncated {
                Some("Arquivo com mais de 1 GB: aqui aparecem só os primeiros 64 MB, para leitura")
            } else if d.binary {
                Some("Este arquivo não parece ser texto. Está aberto só para leitura, para não ser estragado")
            } else if d.lossy {
                Some("Há bytes que não existem nesta codificação. Está aberto só para leitura; tente \"Reabrir como\" no rodapé")
            } else {
                None
            };
        }
        true
    }

    pub fn dirty(&self) -> bool {
        self.lock.is_none() && (self.buf.modified() || self.format != self.saved_format) && !(self.path.is_none() && self.buf.text().len_chars() == 0)
    }

    /// Aba nova em que nada foi feito.
    pub fn untouched(&self) -> bool {
        self.path.is_none() && !self.recovered && self.buf.text().len_chars() == 0
    }

    pub fn save_to(&mut self, ctx: &egui::Context, path: PathBuf) {
        let (tx, rx) = channel();
        let (text, format, ctx, p) = (self.buf.text().clone(), self.format, ctx.clone(), path.clone());
        std::thread::spawn(move || {
            let _ = tx.send(save::save(&p, &text, format));
            ctx.request_repaint();
        });
        self.saving = Some(Saving { path, rev: self.buf.rev(), format, rx });
    }

    pub fn poll_save(&mut self) -> Option<Saved> {
        let r = match self.saving.as_ref()?.rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(save::Error::Io(std::io::Error::other("a gravação foi interrompida"))),
        };
        let s = self.saving.take()?;
        Some(match r {
            Ok(stamp) => {
                self.name = file_name(&s.path);
                self.path = Some(s.path);
                self.disk = Some(stamp);
                self.saved_format = s.format;
                self.buf.mark_saved(s.rev);
                (self.outside, self.recovered) = (None, false);
                Saved::Done
            }
            Err(e) => {
                self.then_close = false;
                Saved::Failed(e)
            }
        })
    }

    pub fn to_draft(&self) -> Draft {
        Draft { path: self.path.clone(), name: self.name.clone(), format: self.format, eol: self.buf.eol, caret: self.buf.sel.head, disk: self.disk, text: self.buf.text().clone() }
    }

    /// Resultado da conferência do disco feita em segundo plano.
    pub fn check(&mut self, now: Option<Stamp>) {
        if self.loader.is_some() || self.saving.is_some() || self.disk.is_none() {
            return;
        }
        self.outside = match now {
            Some(s) if Some(s) == self.disk => None,
            Some(_) => Some("Este arquivo foi alterado fora do FiTXT."),
            None => Some("Este arquivo foi apagado, movido ou está fora de alcance. O texto continua aqui; salve para gravar de novo."),
        };
    }
}
