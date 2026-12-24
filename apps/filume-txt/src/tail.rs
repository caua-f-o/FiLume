//! Acompanhar um arquivo que outro programa está escrevendo: olha o tamanho
//! algumas vezes por segundo e traz só o que foi acrescentado. O arquivo não
//! fica aberto entre uma olhada e outra, para não atrapalhar quem escreve.

use crate::big::read_at;
use crate::save::{self, Stamp};
use encoding_rs::{Encoding, UTF_8};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;

const EVERY: Duration = Duration::from_millis(300);
/// O fim do que já foi lido precisa continuar igual; senão é outro arquivo.
const MARK: usize = 256;
const CHUNK: usize = 8 << 20;

#[derive(Debug, PartialEq)]
pub enum News {
    Text(String, Stamp),
    /// Arquivo por partes: só o tamanho interessa.
    Size(u64, Stamp),
    /// Recomeçou (foi esvaziado, trocado ou mudou de codificação).
    Restart,
    /// Sumiu; continua esperando ele voltar.
    Gone,
}

pub struct Tail {
    rx: Receiver<News>,
    stop: Arc<AtomicBool>,
}

impl Drop for Tail {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Eye {
    path: PathBuf,
    at: u64,
    mark: Vec<u8>,
    last: Option<Stamp>,
    /// Bytes de um caractere que ainda não chegou inteiro.
    dec: encoding_rs::Decoder,
    strict: bool,
    sizes: bool,
}

impl Eye {
    fn new(path: &Path, enc: &'static Encoding, at: u64, strict: bool, sizes: bool) -> Eye {
        let mut e = Eye { path: path.into(), at, mark: vec![], last: None, dec: enc.new_decoder_without_bom_handling(), strict: strict && enc == UTF_8, sizes };
        if let Ok(mut f) = File::open(path) {
            e.mark = e.tail(&mut f).unwrap_or_default();
        }
        e
    }
    /// Os últimos bytes antes de `at`.
    fn tail(&self, f: &mut File) -> std::io::Result<Vec<u8>> {
        let n = self.at.min(MARK as u64);
        read_at(f, self.at - n, n as usize)
    }
    fn look(&mut self) -> std::io::Result<Option<News>> {
        let s = save::stamp(&self.path)?;
        if self.last == Some(s) && s.len == self.at {
            return Ok(None);
        }
        let mut f = File::open(&self.path)?;
        if s.len < self.at || self.tail(&mut f)? != self.mark {
            return Ok(Some(News::Restart));
        }
        self.last = Some(s);
        if s.len == self.at {
            return Ok(None);
        }
        if self.sizes {
            self.at = s.len;
            self.mark = self.tail(&mut f)?;
            return Ok(Some(News::Size(s.len, s)));
        }
        let b = read_at(&mut f, self.at, ((s.len - self.at) as usize).min(CHUNK))?;
        self.at += b.len() as u64;
        self.mark = self.tail(&mut f)?;
        let mut t = String::with_capacity(self.dec.max_utf8_buffer_length(b.len()).unwrap_or(b.len() * 3 + 16));
        let (_, _, bad) = self.dec.decode_to_string(&b, &mut t, false);
        if bad && self.strict {
            return Ok(Some(News::Restart));
        }
        Ok((!t.is_empty()).then_some(News::Text(t, Stamp { len: self.at, ..s })))
    }
}

impl Tail {
    /// `at`: bytes já lidos. `strict`: UTF-8 inválido pede leitura do zero.
    pub fn start(ctx: &egui::Context, path: &Path, enc: &'static Encoding, at: u64, strict: bool, sizes: bool) -> Tail {
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (s, ctx, path) = (stop.clone(), ctx.clone(), path.to_path_buf());
        std::thread::spawn(move || {
            let mut eye = Eye::new(&path, enc, at, strict, sizes);
            let mut fails = 0;
            while !s.load(Ordering::Relaxed) {
                let news = match eye.look() {
                    Ok(n) => {
                        fails = 0;
                        n
                    }
                    Err(_) => {
                        // trocar de arquivo leva um instante: só avisa se demorar
                        fails += 1;
                        (fails == 5).then_some(News::Gone)
                    }
                };
                let more = matches!(news, Some(News::Text(..))) && eye.last.is_some_and(|l| l.len > eye.at);
                if let Some(n) = news {
                    let end = n == News::Restart;
                    if tx.send(n).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                    if end {
                        return;
                    }
                }
                if !more {
                    std::thread::sleep(EVERY);
                }
            }
        });
        Tail { rx, stop }
    }
    pub fn take(&self) -> Option<News> {
        self.rx.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn add(p: &Path, b: &[u8]) {
        std::fs::OpenOptions::new().append(true).open(p).unwrap().write_all(b).unwrap();
    }
    fn text(n: Option<News>) -> String {
        match n {
            Some(News::Text(t, _)) => t,
            n => panic!("{n:?}"),
        }
    }

    #[test]
    fn follows_growth_and_restarts() {
        let p = std::env::temp_dir().join(format!("fitxt-segue-{}", std::process::id()));
        std::fs::write(&p, "um\n").unwrap();
        let mut e = Eye::new(&p, UTF_8, 3, true, false);
        assert_eq!(e.look().unwrap(), None);
        add(&p, "dois ç".as_bytes());
        assert_eq!(text(e.look().unwrap()), "dois ç");
        assert_eq!(e.look().unwrap(), None);
        // caractere partido entre duas gravações
        add(&p, &"ã\n".as_bytes()[..1]);
        assert_eq!(e.look().unwrap(), None);
        add(&p, &"ã\n".as_bytes()[1..]);
        assert_eq!(text(e.look().unwrap()), "ã\n");
        // bytes de outra codificação
        add(&p, b"a\xE7\xE3o\n");
        assert_eq!(e.look().unwrap(), Some(News::Restart));
        // esvaziado
        let mut e = Eye::new(&p, UTF_8, std::fs::metadata(&p).unwrap().len(), false, false);
        std::fs::write(&p, "novo\n").unwrap();
        assert_eq!(e.look().unwrap(), Some(News::Restart));
        // trocado por outro maior
        let mut e = Eye::new(&p, UTF_8, 5, false, false);
        std::fs::write(&p, "outro arquivo, mais comprido\n").unwrap();
        assert_eq!(e.look().unwrap(), Some(News::Restart));
        // sumiu e voltou igual
        let n = std::fs::metadata(&p).unwrap().len();
        let mut e = Eye::new(&p, UTF_8, n, false, true);
        std::fs::remove_file(&p).unwrap();
        assert!(e.look().is_err());
        std::fs::write(&p, "outro arquivo, mais comprido\nfim\n").unwrap();
        assert!(matches!(e.look().unwrap(), Some(News::Size(33, _))));
        std::fs::remove_file(&p).unwrap();
    }
}
