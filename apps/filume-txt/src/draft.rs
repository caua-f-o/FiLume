//! Rascunhos: o que ainda não foi salvo vai, a cada poucos segundos, para a
//! pasta de dados. Se o programa ou o PC cair, a próxima abertura recupera.
//! Fechar normalmente (salvando ou descartando) apaga o rascunho.

use crate::buffer::Eol;
use crate::save::{self, Format, Stamp};
use ropey::Rope;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, UNIX_EPOCH};

const MAGIC: &str = "FiTXT-rascunho 1";

#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub path: Option<PathBuf>,
    pub name: String,
    pub format: Format,
    pub eol: Eol,
    pub caret: usize,
    /// Como o arquivo estava no disco quando a edição começou.
    pub disk: Option<Stamp>,
    pub text: Rope,
}

enum Job {
    Write(PathBuf, Box<Draft>),
    Remove(PathBuf),
}

/// Um trabalhador só: as ordens saem na sequência em que foram pedidas.
pub struct Drafts {
    dir: PathBuf,
    tx: Option<Sender<Job>>,
    worker: Option<JoinHandle<()>>,
}

impl Drafts {
    pub fn new(dir: PathBuf) -> Drafts {
        Drafts { dir, tx: None, worker: None }
    }
    pub fn file(&self, id: u64) -> PathBuf {
        self.dir.join(format!("{}-{id}.rascunho", std::process::id()))
    }
    fn send(&mut self, j: Job) {
        let tx = self.tx.get_or_insert_with(|| {
            let (tx, rx) = channel::<Job>();
            self.worker = Some(std::thread::spawn(move || {
                for j in rx {
                    match j {
                        Job::Write(p, d) => {
                            let _ = write(&p, &d);
                        }
                        Job::Remove(p) => {
                            let _ = std::fs::remove_file(p);
                        }
                    }
                }
            }));
            tx
        });
        let _ = tx.send(j);
    }
    pub fn write(&mut self, id: u64, d: Draft) {
        let p = self.file(id);
        self.send(Job::Write(p, Box::new(d)));
    }
    pub fn remove(&mut self, p: PathBuf) {
        self.send(Job::Remove(p));
    }
    /// Espera as ordens pendentes terminarem.
    pub fn finish(&mut self) {
        self.tx = None;
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
        // some a pasta vazia; com algo dentro, o sistema recusa
        let _ = std::fs::remove_dir(&self.dir);
    }
    /// Rascunhos deixados por uma sessão que caiu.
    pub fn leftovers(&self) -> Vec<(PathBuf, Draft)> {
        let mine = format!("{}-", std::process::id());
        let mut v: Vec<_> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "rascunho") && !p.file_name().unwrap().to_string_lossy().starts_with(&mine))
            .collect();
        v.sort();
        v.into_iter().filter_map(|p| read(&p).map(|d| (p, d))).collect()
    }
}

fn write(p: &Path, d: &Draft) -> Result<(), save::Error> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let one = |s: &str| s.replace(['\n', '\r'], " ");
    let mut h = format!("{MAGIC}\nnome={}\nfim={}\ncursor={}\ncod={} {}\n", one(&d.name), d.eol.key(), d.caret, d.format.enc.name(), d.format.bom as u8);
    if let Some(s) = d.path.as_ref().and_then(|p| p.to_str()).filter(|s| !s.contains(['\n', '\r'])) {
        h += &format!("arquivo={s}\n");
    }
    if let Some(s) = d.disk {
        let ns = s.time.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |t| t.as_nanos());
        h += &format!("disco={} {ns}\n", s.len);
    }
    h.push('\n');
    // o cabeçalho entra no próprio texto: um arquivo só, trocado de uma vez
    let mut t = d.text.clone();
    t.insert(0, &h);
    save::save(p, &t, Format::default()).map(|_| ())
}

fn read(p: &Path) -> Option<Draft> {
    let mut s = String::new();
    std::fs::File::open(p).ok()?.read_to_string(&mut s).ok()?;
    let (head, text) = s.split_once("\n\n")?;
    let mut lines = head.lines();
    if lines.next() != Some(MAGIC) {
        return None;
    }
    let mut d = Draft { path: None, name: String::new(), format: Format::default(), eol: Eol::NEW, caret: 0, disk: None, text: Rope::from_str(text) };
    for l in lines {
        let (k, v) = l.split_once('=')?;
        match k {
            "nome" => d.name = v.into(),
            "fim" => d.eol = Eol::parse(v)?,
            "cursor" => d.caret = v.parse().ok()?,
            "arquivo" => d.path = Some(v.into()),
            "cod" => {
                let (e, b) = v.split_once(' ')?;
                d.format = Format { enc: encoding_rs::Encoding::for_label(e.as_bytes())?, bom: b == "1" };
            }
            "disco" => {
                let (l, t) = v.split_once(' ')?;
                let ns: u64 = t.parse().ok()?;
                d.disk = Some(Stamp { len: l.parse().ok()?, time: (ns > 0).then(|| UNIX_EPOCH + Duration::from_nanos(ns)) });
            }
            _ => {}
        }
    }
    Some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_and_is_removed_in_order() {
        let dir = std::env::temp_dir().join(format!("fitxt-rasc-{}", std::process::id()));
        let mut a = Drafts::new(dir.clone());
        let d = Draft {
            path: Some("/tmp/pasta ação/x=1.txt".into()),
            name: "x=1.txt".into(),
            format: Format { enc: encoding_rs::UTF_16LE, bom: true },
            eol: Eol::Crlf,
            caret: 7,
            disk: Some(Stamp { len: 12, time: Some(UNIX_EPOCH + Duration::from_nanos(1_700_000_000_123_456_789)) }),
            text: Rope::from_str("\n\nção\r\n\r\nfim"),
        };
        write(&dir.join("1-9.rascunho"), &d).unwrap();
        std::fs::write(dir.join("2-1.rascunho"), "lixo").unwrap();
        a.write(3, d.clone());
        let l = a.leftovers();
        assert_eq!(l.len(), 1, "o próprio e o estragado ficam de fora");
        assert_eq!(l[0].1, d);
        for _ in 0..50 {
            a.write(3, d.clone());
        }
        let f = a.file(3);
        a.remove(f);
        a.remove(dir.join("1-9.rascunho"));
        a.remove(dir.join("2-1.rascunho"));
        a.finish();
        assert!(!dir.exists());
    }
}
