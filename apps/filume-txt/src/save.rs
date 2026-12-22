//! Gravação: o texto vai para um arquivo temporário na mesma pasta e só então
//! toma o lugar do original. Se algo falhar, o original continua inteiro.

use encoding_rs::{EncoderResult, Encoding, UTF_16BE, UTF_16LE, UTF_8};
use ropey::Rope;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Format {
    pub enc: &'static Encoding,
    pub bom: bool,
}

impl Default for Format {
    fn default() -> Self {
        Format { enc: UTF_8, bom: false }
    }
}

impl Format {
    pub fn name(&self) -> String {
        let n = match self.enc.name() {
            "windows-1252" => "ANSI (Windows-1252)",
            "UTF-16LE" => "UTF-16 LE",
            "UTF-16BE" => "UTF-16 BE",
            n => n,
        };
        if self.bom && self.enc == UTF_8 { format!("{n} com BOM") } else { n.to_string() }
    }
}

/// Data e tamanho: dizem se o arquivo mudou fora do programa.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Stamp {
    pub time: Option<SystemTime>,
    pub len: u64,
}

pub fn stamp(p: &Path) -> io::Result<Stamp> {
    let m = std::fs::metadata(p)?;
    Ok(Stamp { time: m.modified().ok(), len: m.len() })
}

#[derive(Debug)]
pub enum Error {
    /// O caractere não existe na codificação escolhida.
    Unmappable(char),
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub fn write_text(t: &Rope, f: Format, w: &mut dyn Write) -> Result<(), Error> {
    if f.bom {
        let b: &[u8] = match f.enc {
            e if e == UTF_16LE => &[0xFF, 0xFE],
            e if e == UTF_16BE => &[0xFE, 0xFF],
            e if e == UTF_8 => &[0xEF, 0xBB, 0xBF],
            _ => &[],
        };
        w.write_all(b)?;
    }
    let mut buf = Vec::new();
    if f.enc == UTF_8 {
        for c in t.chunks() {
            w.write_all(c.as_bytes())?;
        }
    } else if f.enc == UTF_16LE || f.enc == UTF_16BE {
        for c in t.chunks() {
            buf.clear();
            for u in c.encode_utf16() {
                buf.extend(if f.enc == UTF_16LE { u.to_le_bytes() } else { u.to_be_bytes() });
            }
            w.write_all(&buf)?;
        }
    } else {
        let mut e = f.enc.new_encoder();
        buf.resize(16 << 10, 0);
        let mut it = t.chunks().peekable();
        while let Some(c) = it.next() {
            let mut at = 0;
            loop {
                let (r, read, wrote) = e.encode_from_utf8_without_replacement(&c[at..], &mut buf, it.peek().is_none());
                w.write_all(&buf[..wrote])?;
                at += read;
                match r {
                    EncoderResult::InputEmpty => break,
                    EncoderResult::OutputFull => {}
                    EncoderResult::Unmappable(c) => return Err(Error::Unmappable(c)),
                }
            }
        }
    }
    Ok(())
}

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn save(path: &Path, t: &Rope, f: Format) -> Result<Stamp, Error> {
    // atalho simbólico: grava no arquivo de verdade
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let old = std::fs::metadata(&target).ok();
    if old.as_ref().is_some_and(|m| m.permissions().readonly()) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "o arquivo é somente leitura").into());
    }
    let name = target.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "nome de arquivo inválido"))?;
    let mut tmp_name = std::ffi::OsString::from("~");
    tmp_name.push(name);
    tmp_name.push(format!(".{}.fitxt", std::process::id()));
    let tmp = Temp(target.with_file_name(tmp_name));
    let write = |file: File| -> Result<(), Error> {
        let mut w = BufWriter::with_capacity(1 << 20, file);
        write_text(t, f, &mut w)?;
        w.flush()?;
        w.get_ref().sync_all()?;
        Ok(())
    };
    match File::create(&tmp.0) {
        Ok(file) => {
            write(file)?;
            swap(&tmp.0, &target, old.as_ref())?;
        }
        // pasta sem permissão para criar arquivos, mas o arquivo pode ser gravado:
        // confere antes que o texto inteiro cabe na codificação
        Err(e) if old.is_some() && e.kind() == io::ErrorKind::PermissionDenied => {
            write_text(t, f, &mut io::sink())?;
            write(File::options().write(true).truncate(true).open(&target)?)?;
        }
        Err(e) => return Err(e.into()),
    }
    Ok(stamp(&target)?)
}

#[cfg(windows)]
fn swap(tmp: &Path, target: &Path, old: Option<&std::fs::Metadata>) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{ReplaceFileW, REPLACEFILE_IGNORE_ACL_ERRORS, REPLACEFILE_IGNORE_MERGE_ERRORS};
    let w = |p: &Path| p.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    if old.is_some() {
        let (t, s) = (w(target), w(tmp));
        // mantém permissões, atributos e data de criação do original
        // SAFETY: cadeias UTF-16 terminadas em NUL, vivas durante a chamada.
        let ok = unsafe { ReplaceFileW(t.as_ptr(), s.as_ptr(), std::ptr::null(), REPLACEFILE_IGNORE_MERGE_ERRORS | REPLACEFILE_IGNORE_ACL_ERRORS, std::ptr::null(), std::ptr::null()) };
        if ok != 0 {
            return Ok(());
        }
    }
    // unidades de rede e pen drives nem sempre aceitam ReplaceFile
    std::fs::rename(tmp, target)
}

#[cfg(not(windows))]
fn swap(tmp: &Path, target: &Path, old: Option<&std::fs::Metadata>) -> io::Result<()> {
    if let Some(m) = old {
        std::fs::set_permissions(tmp, m.permissions())?;
    }
    std::fs::rename(tmp, target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc;

    fn dir(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fitxt-salvar-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn every_encoding_comes_back_byte_for_byte() {
        let d = dir("ida");
        let t = "Ação: não há dúvida.\r\nSó isso\rmisto\n".repeat(5000);
        let u16 = |le: bool, bom: bool| {
            let mut v = if !bom { vec![] } else if le { vec![0xFF, 0xFE] } else { vec![0xFE, 0xFF] };
            v.extend(t.encode_utf16().flat_map(|c| if le { c.to_le_bytes() } else { c.to_be_bytes() }));
            v
        };
        let mut bom8 = vec![0xEF, 0xBB, 0xBF];
        bom8.extend(t.as_bytes());
        let ansi = encoding_rs::WINDOWS_1252.encode(&t).0.into_owned();
        for (n, bytes) in [("8", t.clone().into_bytes()), ("8bom", bom8), ("16le", u16(true, true)), ("16be", u16(false, true)), ("16", u16(true, false)), ("ansi", ansi), ("vazio", vec![])] {
            let p = d.join(n);
            std::fs::write(&p, &bytes).unwrap();
            let mut last = None;
            doc::load(&p, None, &mut |x| last = Some(x));
            let x = last.unwrap();
            assert!(!x.lossy && !x.binary, "{n}");
            save(&p, &x.text, x.format).unwrap();
            assert!(std::fs::read(&p).unwrap() == bytes, "{n}");
        }
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 7, "sobrou arquivo temporário");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn unmappable_keeps_the_original() {
        let d = dir("falha");
        let p = d.join("a.txt");
        std::fs::write(&p, "original").unwrap();
        let f = Format { enc: encoding_rs::WINDOWS_1252, bom: false };
        assert!(matches!(save(&p, &Rope::from_str("preço em ₿"), f), Err(Error::Unmappable('₿'))));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "original");
        let mut perm = std::fs::metadata(&p).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&p, perm).unwrap();
        assert!(matches!(save(&p, &Rope::from_str("x"), Format::default()), Err(Error::Io(_))));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "original");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        std::fs::remove_dir_all(d).unwrap();
    }
}
