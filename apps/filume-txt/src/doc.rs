//! Leitura do arquivo em segundo plano. O começo é entregue assim que chega
//! (para a primeira tela sair logo) e o resto é decodificado em blocos direto
//! para a estrutura de edição (ropey), sem guardar uma segunda cópia inteira.

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};
use ropey::{Rope, RopeBuilder};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FIRST: usize = 64 << 10;
const BLOCK: usize = 1 << 20;
/// Acima disto a T0 mostra só o começo (o modo por partes vem na T4).
pub const MAX_FULL: u64 = 1 << 30;
const PARTIAL: u64 = 64 << 20;

#[derive(Clone, Default)]
pub struct Doc {
    pub text: Rope,
    pub encoding: &'static str,
    pub bytes: u64,
    /// Já está tudo na memória (ou o pedaço permitido).
    pub complete: bool,
    /// Arquivo maior que `MAX_FULL`: só o começo foi lido.
    pub truncated: bool,
    pub binary: bool,
    pub error: Option<String>,
    /// Da ordem de abrir até o começo e até o fim da leitura.
    pub first_in: Duration,
    pub full_in: Duration,
}

pub struct Loader {
    pub path: PathBuf,
    slot: Arc<Mutex<Option<Doc>>>,
    wake: Arc<Mutex<Option<egui::Context>>>,
}

impl Loader {
    pub fn start(path: PathBuf) -> Loader {
        let slot = Arc::new(Mutex::new(None));
        let wake: Arc<Mutex<Option<egui::Context>>> = Arc::default();
        let (s, w, p) = (slot.clone(), wake.clone(), path.clone());
        std::thread::spawn(move || {
            load(&p, &mut |d| {
                *s.lock().unwrap() = Some(d);
                if let Some(c) = w.lock().unwrap().as_ref() {
                    c.request_repaint();
                }
            })
        });
        Loader { path, slot, wake }
    }
    /// A janela passa o contexto quando existe, para acordar com novidades.
    pub fn attach(&self, ctx: &egui::Context) {
        *self.wake.lock().unwrap() = Some(ctx.clone());
        ctx.request_repaint();
    }
    pub fn take(&self) -> Option<Doc> {
        self.slot.lock().unwrap().take()
    }
}

/// Codificação pelo começo do arquivo: (codificação, tamanho do BOM, binário).
fn sniff(head: &[u8]) -> (&'static Encoding, usize, bool) {
    if let Some((e, n)) = Encoding::for_bom(head) {
        return (e, n, false);
    }
    // UTF-16 sem BOM: em texto ocidental, metade dos bytes é zero, sempre do mesmo lado
    let probe = &head[..head.len().min(4096)];
    let pairs = probe.len() / 2;
    if pairs >= 2 {
        let even = probe.chunks_exact(2).filter(|c| c[0] == 0).count();
        let odd = probe.chunks_exact(2).filter(|c| c[1] == 0).count();
        if odd * 10 > pairs * 7 && even * 10 < pairs {
            return (UTF_16LE, 0, false);
        }
        if even * 10 > pairs * 7 && odd * 10 < pairs {
            return (UTF_16BE, 0, false);
        }
    }
    (UTF_8, 0, probe.contains(&0))
}

fn guess(sample: &[u8]) -> &'static Encoding {
    let mut d = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    d.feed(sample, true);
    d.guess(None, chardetng::Utf8Detection::Deny)
}

/// UTF-8 válido, aceitando um caractere cortado no fim do bloco.
fn utf8_ok(b: &[u8]) -> bool {
    match std::str::from_utf8(b) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none(),
    }
}

pub fn load(path: &Path, publish: &mut dyn FnMut(Doc)) {
    let t0 = Instant::now();
    if let Err(e) = try_load(path, t0, publish) {
        publish(Doc { error: Some(e.to_string()), complete: true, encoding: "", ..Default::default() });
    }
}

fn read_up_to(f: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

fn try_load(path: &Path, t0: Instant, publish: &mut dyn FnMut(Doc)) -> std::io::Result<()> {
    let mut f = File::open(path)?;
    let bytes = f.metadata()?.len();
    let truncated = bytes > MAX_FULL;
    let limit = if truncated { PARTIAL } else { u64::MAX };

    let mut head = vec![0u8; FIRST];
    let n = read_up_to(&mut f, &mut head)?;
    head.truncate(n);
    let (mut enc, bom, binary) = sniff(&head);
    if enc == UTF_8 && bom == 0 && !utf8_ok(&head) {
        enc = guess(&head);
    }
    let first = {
        let mut dec = enc.new_decoder_without_bom_handling();
        let mut s = String::with_capacity(dec.max_utf8_buffer_length(n).unwrap_or(n * 3));
        let _ = dec.decode_to_string(&head[bom.min(n)..], &mut s, n < FIRST);
        Rope::from_str(&s)
    };
    let small = n < FIRST;
    let first_in = t0.elapsed();
    let base = Doc { text: first, encoding: enc.name(), bytes, complete: small, truncated, binary, error: None, first_in, full_in: first_in };
    publish(base.clone());
    if small {
        return Ok(());
    }

    let mut buf = vec![0u8; BLOCK];
    // se o UTF-8 falhar no meio, recomeça uma vez com a codificação deduzida ali
    let text = loop {
        f.seek(SeekFrom::Start(bom as u64))?;
        let strict = enc == UTF_8 && bom == 0 && !binary;
        let mut dec = enc.new_decoder_without_bom_handling();
        let mut b = RopeBuilder::new();
        let mut s = String::new();
        let mut done = 0u64;
        let mut retry = None;
        loop {
            let want = (limit - done).min(BLOCK as u64) as usize;
            let k = read_up_to(&mut f, &mut buf[..want])?;
            done += k as u64;
            let last = k < want || done >= limit;
            s.clear();
            s.reserve(dec.max_utf8_buffer_length(k).unwrap_or(k * 3 + 16));
            let (_, _, bad) = dec.decode_to_string(&buf[..k], &mut s, last);
            if bad && strict {
                retry = Some(guess(&buf[..k]));
                break;
            }
            b.append(&s);
            if last {
                break;
            }
        }
        match retry {
            Some(e) => enc = e,
            None => break b.finish(),
        }
    };
    publish(Doc { text, encoding: enc.name(), complete: true, full_in: t0.elapsed(), ..base });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(name: &str, data: &[u8]) -> Vec<Doc> {
        let p = std::env::temp_dir().join(format!("fitxt-teste-{}-{name}", std::process::id()));
        std::fs::write(&p, data).unwrap();
        let mut v = Vec::new();
        load(&p, &mut |d| v.push(d));
        std::fs::remove_file(&p).unwrap();
        v
    }

    #[test]
    fn encodings() {
        let t = "Ação, coração e pão.\r\nSegunda linha: não há dúvida.\r\n";
        let u16le: Vec<u8> = t.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let u16be: Vec<u8> = t.encode_utf16().flat_map(|c| c.to_be_bytes()).collect();
        let mut bom8 = vec![0xEF, 0xBB, 0xBF];
        bom8.extend(t.as_bytes());
        let mut bom16 = vec![0xFF, 0xFE];
        bom16.extend(&u16le);
        let ansi = encoding_rs::WINDOWS_1252.encode(t).0.into_owned();
        for (n, d, e) in [
            ("utf8", t.as_bytes(), "UTF-8"),
            ("bom8", &bom8, "UTF-8"),
            ("u16le", &u16le, "UTF-16LE"),
            ("u16be", &u16be, "UTF-16BE"),
            ("bom16", &bom16, "UTF-16LE"),
            ("ansi", &ansi, "windows-1252"),
        ] {
            let v = open(n, d);
            let l = v.last().unwrap();
            assert_eq!((l.text.to_string().as_str(), l.encoding, l.complete), (t, e, true), "{n}");
            assert_eq!(l.text.len_lines(), 3);
        }
        assert!(open("vazio", b"").last().unwrap().complete);
        assert!(open("bin", b"MZ\x90\0\x03\0\0\0\x04\0\0\0\xff\xff").last().unwrap().binary);
    }

    #[test]
    fn large_and_late_accent() {
        // caractere de 2 bytes caindo na borda dos blocos
        for pad in 0..2 {
            let t = "x".repeat(pad) + &"é".repeat(3 << 20);
            let v = open(&format!("borda{pad}"), t.as_bytes());
            assert_eq!(v.len(), 2);
            assert!(!v[0].complete && v[1].complete);
            assert!(v[1].text == *t.as_str());
        }
        // só ASCII por 3 MB e então um acento em Windows-1252
        let mut d = "linha de log sem acento\n".repeat(140_000).into_bytes();
        d.extend(encoding_rs::WINDOWS_1252.encode("última ação: não concluída\n").0.iter());
        let v = open("tarde", &d);
        let l = v.last().unwrap();
        assert_eq!(l.encoding, "windows-1252");
        assert_eq!(l.text.line(140_000).to_string(), "última ação: não concluída\n");
    }

    #[test]
    fn missing_file_is_an_error() {
        let mut v = Vec::new();
        load(Path::new("/nao/existe.txt"), &mut |d| v.push(d));
        assert!(v[0].error.is_some());
    }
}
