//! Uma aba: o texto, de onde veio e como volta para o disco.

use crate::buffer::{Buffer, Sel};
use crate::doc::Loader;
use crate::draft::Draft;
use crate::hl::{self, Highlighter};
use crate::lang::{self, Lang};
use crate::md;
use crate::read::Reader;
use crate::save::{self, Format, Stamp};
use crate::view::View;
use encoding_rs::Encoding;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

/// Como um Markdown aparece.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Mode {
    #[default]
    Code,
    Split,
    Read,
}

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
    pub lang: Option<&'static Lang>,
    /// A pessoa escolheu a linguagem ou o recuo; não detectar mais.
    lang_set: bool,
    unit_set: bool,
    /// Escolha para esta aba; o que vale é `mode()`.
    pub mode: Option<Mode>,
    pub reader: Reader,
    /// Na divisão, a leitura foi a última área usada.
    pub in_reader: bool,
    /// Lado a lado: linha do editor no último quadro e se quem a mudou fomos nós.
    pub sync: Option<(f64, bool)>,
    /// Seção a abrir assim que a leitura estiver pronta.
    pub anchor: Option<String>,
}

pub enum Saved {
    Done,
    Failed(save::Error),
}

fn unit(n: usize) -> String {
    if n == 0 { "\t".into() } else { " ".repeat(n) }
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
            lang: None,
            lang_set: false,
            unit_set: false,
            mode: None,
            reader: Reader::default(),
            in_reader: false,
            sync: None,
            anchor: None,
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
        t.buf.select(Sel::at(d.caret));
        t.view.reveal = true;
        (t.format, t.saved_format) = (d.format, d.format);
        t.disk = d.disk;
        t.old_draft = Some(file);
        t.recovered = true;
        t.detect();
        t
    }

    pub fn is_md(&self) -> bool {
        self.lang.is_some_and(|l| l.id == "markdown")
    }

    pub fn mode(&self) -> Mode {
        if self.is_md() && self.error.is_none() && self.buf.text().len_bytes() <= md::MAX { self.mode.unwrap_or_default() } else { Mode::Code }
    }

    /// Troca de modo sem perder o lugar no texto.
    pub fn set_mode(&mut self, m: Mode) {
        let old = self.mode();
        self.mode = Some(m);
        self.sync = None;
        if m == old {
            return;
        }
        self.in_reader = m == Mode::Read;
        if old == Mode::Code {
            let (l, end) = self.view.line();
            if end { self.reader.go_end() } else { self.reader.go_line(l) }
        } else if old == Mode::Read {
            let (l, end) = self.reader.line();
            if end { self.view.go_end() } else { self.view.go_line(l) }
        }
    }

    /// Marca ou desmarca a tarefa cujo `[ ]` começa no byte `at`.
    pub fn check_task(&mut self, at: usize, on: bool) -> bool {
        let t = self.buf.text();
        if self.lock.is_some() || self.reader.rev() != self.buf.rev() || at >= t.len_bytes() {
            return false;
        }
        let c = t.byte_to_char(at) + 1;
        if !matches!(t.get_char(c), Some(' ' | 'x' | 'X')) {
            return false;
        }
        let sel = self.buf.sel;
        self.buf.replace(c..c + 1, if on { "x" } else { " " }, crate::buffer::Kind::Other);
        self.buf.select(sel);
        true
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
        let style = std::mem::take(&mut self.buf.style);
        self.buf = Buffer::new(d.text);
        self.buf.style = style;
        self.buf.select(sel);
        self.detect();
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

    /// Linguagem e recuo a partir do nome e do conteúdo.
    fn detect(&mut self) {
        if !self.lang_set {
            self.lang = lang::detect(&self.name, self.buf.text());
        }
        self.restyle();
    }

    pub fn set_lang(&mut self, l: Option<&'static Lang>) {
        (self.lang, self.lang_set) = (l, true);
        self.restyle();
    }

    /// Recuo escolhido: 0 é tabulação.
    pub fn set_unit(&mut self, n: usize) {
        self.unit_set = true;
        self.buf.style.unit = unit(n);
    }

    fn restyle(&mut self) {
        if !self.unit_set {
            // texto comum: Tab é tabulação, como no Bloco de Notas
            let n = self.lang.map_or(0, |l| if l.id == "make" { 0 } else { lang::indent_of(self.buf.text()).unwrap_or(l.indent) });
            self.buf.style.unit = unit(n);
        }
        let st = &mut self.buf.style;
        st.code = self.lang.is_some();
        st.quotes = self.lang.map_or("", |l| l.quotes);
        st.colon = self.lang.is_some_and(|l| l.colon);
    }

    /// Antes de desenhar: liga ou desliga as cores conforme a linguagem.
    pub fn prepare(&mut self, pairs: bool) {
        self.buf.style.pairs = pairs && self.lang.is_some();
        let want = self.lang.filter(|_| self.buf.text().len_bytes() <= hl::MAX);
        if want.map(|l| l.id) != self.view.hl.as_ref().map(|h| h.lang.id) {
            self.view.hl = want.and_then(Highlighter::new);
        }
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
                let name = file_name(&s.path);
                let renamed = std::mem::replace(&mut self.name, name) != self.name;
                self.path = Some(s.path);
                self.disk = Some(stamp);
                self.saved_format = s.format;
                self.buf.mark_saved(s.rev);
                (self.outside, self.recovered) = (None, false);
                if renamed {
                    self.detect();
                }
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
