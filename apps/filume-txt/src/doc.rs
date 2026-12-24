//! Leitura do arquivo em segundo plano. O começo é entregue assim que chega
//! (para a primeira tela sair logo) e o resto é decodificado em blocos direto
//! para a estrutura de edição (ropey), sem guardar uma segunda cópia inteira.

use crate::big::{self, Big};
use crate::save::{self, Format, Stamp};
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};
use ropey::{Rope, RopeBuilder};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const FIRST: usize = 64 << 10;
const BLOCK: usize = 1 << 20;
/// Acima disto o arquivo é lido por partes (`big`).
const MAX_FULL: u64 = 1 << 30;

/// `FITXT_GRANDE` muda o limite nos testes.
pub fn limit() -> u64 {
    static N: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::env::var("FITXT_GRANDE").ok().and_then(|s| s.parse().ok()).unwrap_or(MAX_FULL))
}

#[derive(Clone, Default)]
pub struct Doc {
    pub text: Rope,
    pub format: Format,
    /// Como estava no disco quando foi lido.
    pub stamp: Option<Stamp>,
    /// Havia bytes que não existem na codificação: salvar perderia dados.
    pub lossy: bool,
    /// Já está tudo na memória (ou o pedaço permitido).
    pub complete: bool,
    /// Bytes lidos do disco.
    pub bytes: u64,
    /// Arquivo grande demais: aqui vem a primeira janela dele.
    pub big: Option<Arc<Mutex<Option<Big>>>>,
    pub binary: bool,
    pub error: Option<String>,
}

pub struct Loader {
    pub path: PathBuf,
    slot: Arc<Mutex<Option<Doc>>>,
    wake: Arc<Mutex<Option<egui::Context>>>,
}

impl Loader {
    /// `force`: codificação pedida pelo usuário, no lugar da detectada.
    pub fn start(path: PathBuf, force: Option<&'static Encoding>) -> Loader {
        let slot = Arc::new(Mutex::new(None));
        let wake: Arc<Mutex<Option<egui::Context>>> = Arc::default();
        let (s, w, p) = (slot.clone(), wake.clone(), path.clone());
        std::thread::spawn(move || {
            load(&p, force, &mut |d| {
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

pub fn guess(sample: &[u8]) -> &'static Encoding {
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

/// O arquivo inteiro para a busca na pasta: texto UTF-8 pronto, ou os bytes
/// que ainda precisam de `decode`. `None` se não parece texto.
#[allow(clippy::type_complexity)]
pub fn read_text(path: &Path) -> std::io::Result<Option<Result<String, Vec<u8>>>> {
    let mut f = File::open(path)?;
    let mut b = vec![0u8; FIRST];
    let n = read_up_to(&mut f, &mut b)?;
    b.truncate(n);
    let (enc, bom, binary) = sniff(&b);
    if binary {
        return Ok(None);
    }
    if n == FIRST {
        f.read_to_end(&mut b)?;
    }
    if enc != UTF_8 || bom > 0 {
        return Ok(Some(Err(b)));
    }
    Ok(Some(String::from_utf8(b).map_err(|e| e.into_bytes())))
}

/// Mesma dedução de codificação da abertura.
pub fn decode(b: &[u8]) -> String {
    let (mut enc, bom, _) = sniff(&b[..b.len().min(FIRST)]);
    if enc == UTF_8 && bom == 0 {
        if let Err(e) = std::str::from_utf8(b) {
            let at = e.valid_up_to();
            enc = guess(if at < FIRST { &b[..b.len().min(FIRST)] } else { let a = at / BLOCK * BLOCK; &b[a..b.len().min(a + BLOCK)] });
        }
    }
    enc.decode_without_bom_handling(&b[bom..]).0.into_owned()
}

pub fn load(path: &Path, force: Option<&'static Encoding>, publish: &mut dyn FnMut(Doc)) {
    if let Err(e) = try_load(path, force, publish) {
        publish(Doc { error: Some(e.to_string()), complete: true, ..Default::default() });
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

fn try_load(path: &Path, force: Option<&'static Encoding>, publish: &mut dyn FnMut(Doc)) -> std::io::Result<()> {
    let mut f = File::open(path)?;
    if f.metadata()?.is_dir() {
        return Err(std::io::Error::other("é uma pasta"));
    }
    let stamp = save::stamp(path).ok();
    let bytes = f.metadata()?.len();

    let mut head = vec![0u8; FIRST];
    let n = read_up_to(&mut f, &mut head)?;
    head.truncate(n);
    let (mut enc, mut bom, binary) = sniff(&head);
    if let Some(e) = force {
        bom = if e == enc { bom } else { 0 };
        enc = e;
    } else if enc == UTF_8 && bom == 0 && !utf8_ok(&head) {
        enc = guess(&head);
    }
    let small = n < FIRST;
    let mut lossy = false;
    let first = {
        let mut dec = enc.new_decoder_without_bom_handling();
        let mut s = String::with_capacity(dec.max_utf8_buffer_length(n).unwrap_or(n * 3));
        let (_, _, bad) = dec.decode_to_string(&head[bom.min(n)..], &mut s, small);
        lossy |= bad && small;
        Rope::from_str(&s)
    };
    let base = Doc { text: first, format: Format { enc, bom: bom > 0 }, stamp, lossy, complete: small, bytes: n as u64, big: None, binary, error: None };
    publish(base.clone());
    if small {
        return Ok(());
    }

    if bytes > limit() {
        let src = big::Src { path: path.into(), enc, bom: bom as u64, forced: force.is_some(), win: big::window_for(limit()) };
        let (part, size) = big::load(&src, 0)?;
        let text = part.text.clone();
        publish(Doc { text, complete: true, bytes: size, big: Some(Arc::new(Mutex::new(Some(Big::new(src, part, size))))), ..base });
        return Ok(());
    }

    let mut buf = vec![0u8; BLOCK];
    // se o UTF-8 falhar no meio, recomeça uma vez com a codificação deduzida ali
    let mut total;
    let text = loop {
        total = bom as u64;
        f.seek(SeekFrom::Start(bom as u64))?;
        let strict = enc == UTF_8 && bom == 0 && !binary && force.is_none();
        lossy = false;
        let mut dec = enc.new_decoder_without_bom_handling();
        let mut b = RopeBuilder::new();
        let mut s = String::new();
        let mut retry = None;
        loop {
            let k = read_up_to(&mut f, &mut buf)?;
            total += k as u64;
            let last = k < BLOCK;
            s.clear();
            s.reserve(dec.max_utf8_buffer_length(k).unwrap_or(k * 3 + 16));
            let (_, _, bad) = dec.decode_to_string(&buf[..k], &mut s, last);
            lossy |= bad;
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
    publish(Doc { text, format: Format { enc, bom: bom > 0 }, lossy, complete: true, bytes: total, ..base });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(name: &str, data: &[u8]) -> Vec<Doc> {
        let p = std::env::temp_dir().join(format!("fitxt-teste-{}-{name}", std::process::id()));
        std::fs::write(&p, data).unwrap();
        let mut v = Vec::new();
        load(&p, None, &mut |d| v.push(d));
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
            assert_eq!((l.text.to_string().as_str(), l.format.enc.name(), l.complete), (t, e, true), "{n}");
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
        assert_eq!(l.format.enc.name(), "windows-1252");
        assert_eq!(l.text.line(140_000).to_string(), "última ação: não concluída\n");
    }

    #[test]
    fn forced_encoding_and_bad_bytes() {
        let p = std::env::temp_dir().join(format!("fitxt-teste-{}-forcado", std::process::id()));
        std::fs::write(&p, b"a\xE7\xE3o").unwrap();
        for (force, text, lossy) in [(None, "ação", false), (Some(UTF_8), "a\u{FFFD}\u{FFFD}o", true), (Some(encoding_rs::IBM866), "aчуo", false)] {
            let mut last = None;
            load(&p, force, &mut |d| last = Some(d));
            let d = last.unwrap();
            assert_eq!((d.text.to_string().as_str(), d.lossy), (text, lossy));
        }
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn missing_file_is_an_error() {
        let mut v = Vec::new();
        load(Path::new("/nao/existe.txt"), None, &mut |d| v.push(d));
        assert!(v[0].error.is_some());
    }
}
