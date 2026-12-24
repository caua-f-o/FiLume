//! Uma aba: o texto, de onde veio e como volta para o disco.

use crate::big::{Big, Pos, Then};
use crate::buffer::{Buffer, Sel};
use crate::diff::Compare;
use crate::doc::{self, Loader};
use crate::draft::Draft;
use crate::filter::{self, Filter};
use crate::hl::{self, Highlighter};
use crate::lang::{self, Lang};
use crate::md;
use crate::read::Reader;
use crate::save::{self, Format, Stamp};
use crate::table::Table;
use crate::tail::{News, Tail};
use crate::view::{Ask, View};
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
    /// CSV em colunas.
    Table,
    /// Dois textos lado a lado.
    Compare,
}

/// Lugar a mostrar quando o arquivo terminar de abrir.
#[derive(Clone, PartialEq, Debug)]
pub enum Jump {
    /// Trecho, em bytes.
    Bytes(std::ops::Range<usize>),
    Line(u64),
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
    /// Ele só ficou maior, como um log.
    pub grown: bool,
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
    /// Arquivo aberto por partes; `buf` tem só o trecho da vez.
    pub big: Option<Big>,
    tail: Option<Tail>,
    /// Voltar a acompanhar quando terminar de carregar.
    follow_next: bool,
    /// Bytes do arquivo que já estão aqui.
    bytes: u64,
    /// O bloqueio que vale quando não se está acompanhando.
    base_lock: Option<&'static str>,
    /// Só as linhas escolhidas, enquanto o filtro está ligado.
    pub filter: Option<Filter>,
    pub table: Table,
    /// Seção a abrir assim que a leitura estiver pronta.
    pub anchor: Option<String>,
    pub jump: Option<Jump>,
    pub compare: Option<Box<Compare>>,
}

pub const FOLLOWING: &str = "Acompanhando o arquivo: o que for acrescentado aparece aqui. Enquanto isso, só leitura";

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
            grown: false,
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
            big: None,
            tail: None,
            follow_next: false,
            bytes: 0,
            base_lock: None,
            filter: None,
            table: Table::default(),
            anchor: None,
            jump: None,
            compare: None,
        }
    }

    pub fn compare(id: u64, c: Compare) -> Tab {
        let mut t = Tab::blank(id, c.title());
        t.lock = Some("A comparação é só para leitura. Enter abre a linha no arquivo");
        t.compare = Some(Box::new(c));
        t
    }

    /// Vai para o lugar pedido, se o texto já está aqui.
    pub fn arrive(&mut self) {
        if self.loading() || self.error.is_some() {
            return;
        }
        let Some(j) = self.jump.take() else { return };
        if self.mode() == Mode::Read {
            self.set_mode(Mode::Code);
        }
        let r = match j {
            Jump::Bytes(r) => r,
            Jump::Line(l) => {
                let t = self.buf.text();
                let b = t.line_to_byte((l as usize).min(t.len_lines() - 1));
                b..b
            }
        };
        self.table.reveal(r.start);
        self.show_bytes(r);
    }

    /// Texto corrido, que faz sentido passar pelo corretor.
    pub fn prose(&self) -> bool {
        self.lock.is_none() && self.error.is_none() && (self.is_md() || self.lang.is_none() && !self.is_csv() && !self.name.to_lowercase().ends_with(".log"))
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

    /// O texto que está na tela: o do arquivo ou o das linhas filtradas.
    pub fn seen(&self) -> &Buffer {
        if let Some(c) = &self.compare {
            return &c.sides[c.on].buf;
        }
        self.filter.as_ref().map_or(&self.buf, |f| &f.buf)
    }
    pub fn shown(&mut self) -> &mut Buffer {
        if let Some(c) = &mut self.compare {
            return &mut c.sides[c.on].buf;
        }
        self.filter.as_mut().map_or(&mut self.buf, |f| &mut f.buf)
    }

    pub fn is_csv(&self) -> bool {
        self.name.rsplit_once('.').is_some_and(|(_, e)| ["csv", "tsv", "tab"].iter().any(|x| e.eq_ignore_ascii_case(x)))
    }
    /// Texto comum pode virar tabela; código e arquivo por partes, não.
    pub fn can_table(&self) -> bool {
        self.lang.is_none() && self.error.is_none() && self.big.is_none() && self.compare.is_none()
    }

    pub fn mode(&self) -> Mode {
        if self.compare.is_some() {
            return Mode::Compare;
        }
        if self.mode == Some(Mode::Table) {
            return if self.can_table() { Mode::Table } else { Mode::Code };
        }
        if self.big.is_some() {
            return Mode::Code;
        }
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
        if m == Mode::Table {
            // a célula onde está o cursor, ou o que está no alto da tela
            let b = self.buf.text();
            let c = if self.buf.sel.head > 0 { self.buf.sel.head } else { self.view.top_at().0.min(b.len_chars()) };
            self.table.reveal(b.char_to_byte(c));
            return;
        }
        if old == Mode::Table {
            if let Some(r) = self.table.place() {
                self.show_bytes(r);
            }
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

    /// Seleciona e mostra um trecho do texto, em bytes.
    pub fn show_bytes(&mut self, r: std::ops::Range<usize>) {
        let t = self.buf.text();
        let c = |b: usize| t.byte_to_char(b.min(t.len_bytes()));
        self.buf.select(Sel { anchor: c(r.start), head: c(r.end) });
        self.view.reveal = true;
    }

    // -------------------------------------------------------- por partes

    /// Trecho novo do arquivo grande, se chegou.
    pub fn poll_big(&mut self, ctx: &egui::Context) -> Option<String> {
        let g = self.big.as_mut()?;
        g.count(ctx);
        let (part, then) = match g.poll(ctx)? {
            Ok(x) => x,
            Err(e) => return Some(e),
        };
        let old = g.put(part);
        let part = &g.part;
        let moved = |c: usize| part.char_of(old.pos(c));
        let (top, frac) = self.view.top_at();
        let (mut sel, mut top, mut frac) = (Sel { anchor: moved(self.buf.sel.anchor), head: moved(self.buf.sel.head) }, moved(top), frac);
        match then {
            Then::Keep => {}
            Then::Top(b) => (top, frac) = (part.char_of(g.src_pos(b)), 0.0),
            Then::Select(p, n) => {
                let a = part.char_of(p);
                sel = Sel { anchor: a, head: part.char_of(Pos { col: p.col + n, ..p }) };
            }
            Then::End => sel = Sel::at(part.text.len_chars()),
        }
        let (style, eol) = (std::mem::take(&mut self.buf.style), self.buf.eol);
        self.buf = Buffer::new(part.text.clone());
        (self.buf.style, self.buf.eol) = (style, eol);
        self.buf.select(sel);
        match then {
            Then::Keep | Then::Top(_) => self.view.put_top(top, frac),
            Then::Select(..) => self.view.reveal = true,
            Then::End => self.view.go_end(),
        }
        self.view.outer = Some((part.a, part.b, g.size));
        None
    }

    /// Pedido da tela a respeito do arquivo grande.
    pub fn ask(&mut self, ctx: &egui::Context, a: Ask) {
        let top = self.view.top_at().0;
        let Some(g) = &mut self.big else { return };
        match a {
            Ask::None => {}
            Ask::Slide => {
                if !g.waiting() {
                    let p = g.part.pos(top);
                    g.go(ctx, p.off + p.col as u64, Then::Keep);
                }
            }
            Ask::Byte(b) => g.go(ctx, b, Then::Top(b)),
            Ask::Home => self.go_file(ctx, Pos { off: 0, col: 0 }, 0),
            Ask::End => {
                let n = g.size;
                g.go(ctx, n, Then::End);
            }
        }
    }

    /// Mostra um lugar do arquivo grande, carregando o trecho se preciso.
    pub fn go_file(&mut self, ctx: &egui::Context, p: Pos, len: usize) {
        let Some(g) = &mut self.big else { return };
        let q = (g.part.b - g.part.a) / 8;
        let at = p.off + p.col as u64;
        let near = (at >= g.part.a + q || g.part.a <= 3) && (at + q <= g.part.b || g.part.b >= g.size) && !g.waiting();
        if near {
            let (a, b) = (g.part.char_of(p), g.part.char_of(Pos { col: p.col + len, ..p }));
            self.buf.select(Sel { anchor: a, head: b });
            self.view.reveal = true;
        } else {
            g.go(ctx, at, Then::Select(p, len));
        }
    }

    // -------------------------------------------------------- acompanhar

    pub fn following(&self) -> bool {
        self.tail.is_some() || self.follow_next
    }

    pub fn follow(&mut self, ctx: &egui::Context, on: bool) {
        if !on {
            (self.tail, self.follow_next) = (None, false);
            self.lock = if self.loading() { self.lock } else { self.base_lock };
            return;
        }
        let Some(p) = self.path.clone().filter(|_| self.error.is_none()) else { return };
        if self.loading() {
            self.follow_next = true;
            return;
        }
        if self.big.is_none() && save::stamp(&p).ok() != self.disk {
            // mudou desde a leitura: lê de novo e segue dali
            self.reload(ctx, None);
            self.follow_next = true;
            return;
        }
        self.start_tail(ctx, &p);
    }

    fn start_tail(&mut self, ctx: &egui::Context, p: &Path) {
        self.tail = Some(Tail::start(ctx, p, self.format.enc, self.bytes, self.base_lock.is_none(), self.big.is_some()));
        (self.follow_next, self.outside, self.lock) = (false, None, Some(FOLLOWING));
        self.filter = None;
        if self.mode() == Mode::Code {
            self.go_end(ctx);
        }
    }

    fn go_end(&mut self, ctx: &egui::Context) {
        if let Some(g) = self.big.as_ref().filter(|g| g.part.b < g.size) {
            let n = g.size;
            self.big.as_mut().unwrap().go(ctx, n, Then::End);
        } else {
            self.buf.select(Sel::at(self.buf.text().len_chars()));
            self.view.go_end();
        }
    }

    /// Novidades do arquivo acompanhado. Devolve um aviso, se houver.
    pub fn poll_tail(&mut self, ctx: &egui::Context) -> Option<&'static str> {
        let mut msg = None;
        while let Some(n) = self.tail.as_ref().and_then(|t| t.take()) {
            let stick = self.view.tail();
            match n {
                News::Text(s, stamp) => {
                    // com o cursor no fim, ele acompanha
                    let end = self.buf.sel == Sel::at(self.buf.text().len_chars());
                    self.buf.append(&s);
                    self.bytes = stamp.len;
                    self.disk = Some(stamp);
                    if end {
                        self.buf.select(Sel::at(self.buf.text().len_chars()));
                    }
                    if stick {
                        self.view.go_end();
                    }
                    if self.buf.text().len_bytes() as u64 > doc::limit() {
                        self.reload(ctx, Some(self.format.enc));
                        self.follow_next = true;
                    }
                }
                News::Size(size, stamp) => {
                    (self.bytes, self.disk) = (size, Some(stamp));
                    if let Some(g) = &mut self.big {
                        let end = g.part.b >= g.size;
                        g.size = size;
                        self.view.outer = Some((g.part.a, g.part.b, size));
                        if stick && end {
                            g.go(ctx, size, Then::End);
                        }
                    }
                }
                News::Restart => {
                    msg = Some("O arquivo recomeçou e foi lido de novo.");
                    self.reload(ctx, None);
                    self.follow_next = true;
                }
                News::Gone => msg = Some("O arquivo sumiu. Se ele voltar, continuo acompanhando."),
            }
        }
        msg
    }

    // -------------------------------------------------------- filtro

    /// Liga, atualiza ou desliga o filtro de linhas.
    pub fn sync_filter(&mut self, ctx: &egui::Context, want: Option<(&crate::search::Query, bool)>) {
        let table = self.mode() == Mode::Table;
        self.table.only = want.filter(|_| table).map(|(q, n)| (q.clone(), n));
        let Some((q, not)) = want.filter(|_| self.mode() == Mode::Code && !self.loading()) else {
            if let Some(f) = self.filter.take() {
                self.leave_filter(ctx, f);
            }
            return;
        };
        let live = self.tail.is_some();
        let rev = if self.big.is_some() { self.bytes } else { self.buf.rev() };
        let eol = self.buf.eol.text();
        let src = || match &self.big {
            Some(g) => filter::Source::File(g.src.clone(), g.size),
            None => filter::Source::Text(self.buf.text().clone()),
        };
        let keep = self.filter.as_ref().is_some_and(|f| f.q == *q && f.not == not && f.live == live && (f.rev == rev || live && (self.big.is_some() || self.buf.grew_since(f.rev))));
        if !keep {
            // expressão pela metade: o filtro anterior continua
            if let Ok(f) = Filter::new(ctx, src(), rev, q, not, live, eol) {
                let line = self.filter.is_none().then(|| self.line_now()).flatten();
                self.filter = Some(f);
                self.filter.as_mut().unwrap().want = line;
            }
        } else if live {
            let s = src();
            self.filter.as_mut().unwrap().more(ctx, s, rev, eol);
        }
        self.filter.as_mut().map(|f| f.poll());
    }

    /// Linha do cursor, contada no arquivo inteiro.
    pub fn line_now(&mut self) -> Option<u64> {
        let l = self.buf.text().char_to_line(self.buf.sel.head) as u64;
        match &mut self.big {
            Some(g) => g.first().map(|f| f + l),
            None => Some(l),
        }
    }

    /// Volta ao arquivo na linha que estava sendo vista no filtro.
    fn leave_filter(&mut self, ctx: &egui::Context, f: Filter) {
        if !f.touched() {
            return;
        }
        let l = f.buf.text().char_to_line(f.buf.sel.head);
        let col = f.buf.sel.head - f.buf.text().line_to_char(l);
        let Some(n) = f.nums.get(l) else { return };
        if let Some(o) = f.offs.get(l) {
            return self.go_file(ctx, Pos { off: *o, col: f.buf.text().line(l).char_to_byte(col) }, 0);
        }
        let t = self.buf.text();
        let at = t.line_to_char((*n as usize).min(t.len_lines() - 1));
        self.buf.select(Sel::at(at + col));
        self.view.reveal = true;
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
        (self.tail, self.follow_next) = (None, self.tail.is_some());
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
    pub fn poll_load(&mut self, ctx: &egui::Context) -> bool {
        let Some(d) = self.loader.as_ref().and_then(|l| l.take()) else { return false };
        if d.complete {
            self.loader = None;
        }
        self.error = d.error;
        self.big = None;
        self.view.outer = None;
        if let Some(g) = d.big.and_then(|b| b.lock().unwrap().take()) {
            self.view.outer = Some((g.part.a, g.part.b, g.size));
            self.big = Some(g);
        }
        self.bytes = d.bytes;
        if self.error.is_some() {
            self.follow_next = false;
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
            self.lock = if self.big.is_some() {
                Some("Arquivo com mais de 1 GB: é lido do disco por partes e não dá para editar. Localizar, filtrar e ir para a linha valem para ele inteiro")
            } else if d.binary {
                Some("Este arquivo não parece ser texto. Está aberto só para leitura, para não ser estragado")
            } else if d.lossy {
                Some("Há bytes que não existem nesta codificação. Está aberto só para leitura; tente \"Reabrir como\" no rodapé")
            } else {
                None
            };
            self.base_lock = self.lock;
            if let (true, Some(p)) = (self.follow_next, self.path.clone()) {
                self.start_tail(ctx, &p);
            }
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
        let want = self.lang.filter(|_| self.buf.text().len_bytes() <= hl::MAX && self.big.is_none());
        if want.map(|l| l.id) != self.view.hl.as_ref().map(|h| h.lang.id) {
            self.view.hl = want.and_then(Highlighter::new);
        }
    }

    pub fn dirty(&self) -> bool {
        self.lock.is_none() && (self.buf.modified() || self.format != self.saved_format) && !(self.path.is_none() && self.buf.text().len_chars() == 0)
    }

    /// Aba nova em que nada foi feito.
    pub fn untouched(&self) -> bool {
        self.path.is_none() && !self.recovered && self.compare.is_none() && self.buf.text().len_chars() == 0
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
                self.bytes = stamp.len;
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
        if self.loader.is_some() || self.saving.is_some() || self.disk.is_none() || self.tail.is_some() {
            return;
        }
        self.grown = now.is_some_and(|n| self.disk.is_some_and(|d| n.len > d.len));
        self.outside = match now {
            Some(s) if Some(s) == self.disk => None,
            Some(_) => Some("Este arquivo foi alterado fora do FiTXT."),
            None => Some("Este arquivo foi apagado, movido ou está fora de alcance. O texto continua aqui; salve para gravar de novo."),
        };
    }
}
