//! Compactados: lê ZIP, 7z, TAR, TAR.GZ/BZ2/XZ e GZ/BZ2/XZ de um arquivo só;
//! grava ZIP, 7z, TAR.GZ e TAR.XZ.
//!
//! Nada é extraído para o disco: cada item passa direto da entrada para a
//! saída. Mesmo assim os nomes são limpos (sem caminhos absolutos, sem "..",
//! sem letras de unidade), atalhos/links simbólicos e dispositivos ficam de
//! fora, e há limites de itens e de tamanho descompactado (bombas de ZIP).

use crate::Result;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::path::Path;

/// No máximo tantos itens.
const MAX_ENTRIES: usize = 500_000;
/// Tamanho descompactado máximo, absoluto.
const MAX_TOTAL: u64 = 64 << 30;

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    /// Segundos desde 1970.
    pub mtime: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Comp {
    None,
    Gz,
    Bz2,
    Xz,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum In {
    Zip,
    SevenZ,
    Tar(Comp),
    /// Um arquivo só, compactado (ex.: relatorio.txt.gz).
    Single(Comp),
}

/// Contagens para as observações.
#[derive(Default, Debug)]
pub struct Stats {
    pub files: usize,
    pub dirs: usize,
    pub bytes: u64,
    pub links: usize,
    pub renamed: usize,
    pub bad_names: usize,
}

/// Nome seguro dentro do compactado ("a/b/c.txt"), ou `None` se não sobrar nada.
pub fn clean_name(raw: &str) -> Option<String> {
    let s = raw.replace('\\', "/");
    let mut parts: Vec<String> = Vec::new();
    for (i, p) in s.split('/').enumerate() {
        if p == ".." {
            parts.pop();
            continue;
        }
        let p = p.trim_end_matches([' ', '.']);
        // letra de unidade ("C:") no começo
        if i == 0 && p.len() == 2 && p.ends_with(':') {
            continue;
        }
        match p {
            "" => continue,
            p => {
                let c: String = p.chars().map(|c| if c.is_control() || r#"<>:"|?*"#.contains(c) { '_' } else { c }).collect();
                parts.push(c.chars().take(255).collect());
            }
        }
    }
    let n = parts.join("/");
    if n.is_empty() || n.len() > 4096 {
        None
    } else {
        Some(n)
    }
}

/// Conta como nome inválido (o "./" da raiz de um TAR não conta).
fn bad(raw: &str) -> usize {
    (!raw.trim_matches(['.', '/', '\\']).is_empty()) as usize
}

fn magic(path: &Path) -> Vec<u8> {
    let mut b = vec![0u8; 512];
    let n = File::open(path).and_then(|mut f| f.read(&mut b)).unwrap_or(0);
    b.truncate(n);
    b
}

fn is_tar_header(h: &[u8]) -> bool {
    h.len() >= 262 && &h[257..262] == b"ustar"
}

fn decoder(comp: Comp, r: impl Read + 'static) -> Box<dyn Read> {
    match comp {
        Comp::None => Box::new(r),
        Comp::Gz => Box::new(flate2::read::MultiGzDecoder::new(r)),
        Comp::Bz2 => Box::new(bzip2::read::MultiBzDecoder::new(r)),
        Comp::Xz => Box::new(lzma_rust2::XzReader::new(r, true)),
    }
}

fn detect(path: &Path) -> Result<In> {
    let h = magic(path);
    let ext = path.file_name().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if h.starts_with(b"Rar!") {
        return Err("RAR é um formato fechado: o FiConverter não consegue abrir. Abra no 7-Zip ou WinRAR e salve em ZIP ou 7z.".into());
    }
    if h.starts_with(b"PK\x03\x04") || h.starts_with(b"PK\x05\x06") {
        return Ok(In::Zip);
    }
    if h.starts_with(b"7z\xBC\xAF\x27\x1C") {
        return Ok(In::SevenZ);
    }
    if is_tar_header(&h) || ext.ends_with(".tar") {
        return Ok(In::Tar(Comp::None));
    }
    let comp = if h.starts_with(&[0x1F, 0x8B]) {
        Comp::Gz
    } else if h.starts_with(b"BZh") {
        Comp::Bz2
    } else if h.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0]) {
        Comp::Xz
    } else {
        return Err("Não reconheci este compactado (o conteúdo não é ZIP, 7z, TAR, GZ, BZ2 nem XZ).".into());
    };
    // TAR por dentro?
    let mut d = decoder(comp, BufReader::new(File::open(path).map_err(|e| e.to_string())?));
    let mut first = vec![0u8; 512];
    let mut got = 0;
    while got < 512 {
        match d.read(&mut first[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(_) => break,
        }
    }
    let tar_ext = [".tgz", ".tar.gz", ".tbz", ".tbz2", ".tar.bz2", ".txz", ".tar.xz"].iter().any(|e| ext.ends_with(e));
    Ok(if is_tar_header(&first[..got]) || tar_ext { In::Tar(comp) } else { In::Single(comp) })
}

/// Leitor que conta os bytes e para quando passa do limite.
struct Capped<'a, R: Read> {
    inner: R,
    total: &'a mut u64,
    cap: u64,
}

impl<R: Read> Read for Capped<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        *self.total += n as u64;
        if *self.total > self.cap {
            return Err(std::io::Error::other(BOMB));
        }
        Ok(n)
    }
}

const BOMB: &str = "O conteúdo descompactado passou do limite seguro: o arquivo parece uma \"bomba de compactação\" e a conversão foi interrompida.";

fn io_msg(e: &std::io::Error) -> String {
    let m = e.to_string();
    if m == BOMB || m == super::exec::CANCELLED {
        m
    } else {
        format!("O compactado está danificado ou incompleto ({m}).")
    }
}

fn unix_from_zip(d: zip::DateTime) -> Option<i64> {
    if d.month() == 0 || d.day() == 0 {
        return None;
    }
    let days = super::sheet::days_from_civil(d.year() as i32, d.month() as u32, d.day() as u32);
    Some(days * 86400 + d.hour() as i64 * 3600 + d.minute() as i64 * 60 + d.second() as i64)
}

const NT_UNIX: u64 = 116_444_736_000_000_000;

/// Passa por cada item da entrada.
fn each(path: &Path, kind: In, cap: u64, stats: &mut Stats, sink: &mut dyn FnMut(&Entry, &mut dyn Read) -> Result<()>) -> Result<()> {
    let mut total = 0u64;
    let mut count = 0usize;
    let mut check_count = |stats: &Stats| -> Result<()> {
        count += 1;
        if count > MAX_ENTRIES || stats.files + stats.dirs > MAX_ENTRIES {
            return Err(format!("O compactado tem itens demais (mais de {MAX_ENTRIES})."));
        }
        Ok(())
    };
    match kind {
        In::Zip => {
            let f = File::open(path).map_err(|e| e.to_string())?;
            let mut z = zip::ZipArchive::new(BufReader::new(f)).map_err(|e| format!("O ZIP está danificado ({e})."))?;
            for i in 0..z.len() {
                check_count(stats)?;
                let mut e = match z.by_index(i) {
                    Ok(e) => e,
                    Err(zip::result::ZipError::UnsupportedArchive(m)) if m.contains("assword") || m.contains("ncrypt") => {
                        return Err("O ZIP está protegido por senha; o FiConverter não converte arquivos com senha.".into())
                    }
                    Err(zip::result::ZipError::UnsupportedArchive(m)) => return Err(format!("O ZIP usa um recurso que o FiConverter não lê ({m}).")),
                    Err(e) => return Err(format!("O ZIP está danificado ({e}).")),
                };
                if e.encrypted() {
                    return Err("O ZIP está protegido por senha; o FiConverter não converte arquivos com senha.".into());
                }
                if e.is_symlink() {
                    stats.links += 1;
                    continue;
                }
                let Some(name) = clean_name(e.name()) else {
                    stats.bad_names += bad(e.name());
                    continue;
                };
                let ent = Entry { name, dir: e.is_dir(), size: e.size(), mtime: e.last_modified().and_then(unix_from_zip) };
                let mut r = Capped { inner: &mut e, total: &mut total, cap };
                sink(&ent, &mut r)?;
            }
        }
        In::SevenZ => {
            let f = File::open(path).map_err(|e| e.to_string())?;
            let mut rd = sevenz_rust2::ArchiveReader::new(BufReader::new(f), sevenz_rust2::Password::empty()).map_err(|e| {
                let m = e.to_string();
                if m.to_ascii_lowercase().contains("password") {
                    "O 7z está protegido por senha; o FiConverter não converte arquivos com senha.".to_string()
                } else {
                    format!("O 7z está danificado ou usa um método que o FiConverter não lê ({m}).")
                }
            })?;
            let mut err: Option<String> = None;
            let r = rd.for_each_entries(|e, reader| {
                if let Err(m) = check_count(stats) {
                    err = Some(m);
                    return Ok(false);
                }
                // links simbólicos (atributo Unix em 16 bits altos, ou ponto de nova análise do Windows)
                let unix = e.has_windows_attributes && e.windows_attributes & 0x8000 != 0;
                let link = (unix && (e.windows_attributes >> 16) & 0o170000 == 0o120000) || (e.has_windows_attributes && e.windows_attributes & 0x400 != 0);
                if link || e.is_anti_item {
                    stats.links += link as usize;
                    std::io::copy(reader, &mut std::io::sink()).ok();
                    return Ok(true);
                }
                let Some(name) = clean_name(e.name()) else {
                    stats.bad_names += bad(e.name());
                    std::io::copy(reader, &mut std::io::sink()).ok();
                    return Ok(true);
                };
                let mtime = if e.has_last_modified_date { u64::from(e.last_modified_date).checked_sub(NT_UNIX).map(|t| (t / 10_000_000) as i64) } else { None };
                let ent = Entry { name, dir: e.is_directory(), size: e.size(), mtime };
                let mut r = Capped { inner: reader, total: &mut total, cap };
                match sink(&ent, &mut r) {
                    Ok(()) => Ok(true),
                    Err(m) => {
                        err = Some(m);
                        Ok(false)
                    }
                }
            });
            if let Some(m) = err {
                return Err(m);
            }
            r.map_err(|e| {
                let m = e.to_string();
                if m.to_ascii_lowercase().contains("password") {
                    "O 7z está protegido por senha; o FiConverter não converte arquivos com senha.".to_string()
                } else if m.contains(BOMB) {
                    BOMB.to_string()
                } else {
                    format!("O 7z está danificado ou usa um método que o FiConverter não lê ({m}).")
                }
            })?;
        }
        In::Tar(comp) => {
            let f = File::open(path).map_err(|e| e.to_string())?;
            let mut a = tar::Archive::new(decoder(comp, BufReader::new(f)));
            for e in a.entries().map_err(|e| io_msg(&e))? {
                check_count(stats)?;
                let mut e = e.map_err(|e| io_msg(&e))?;
                use tar::EntryType as T;
                let t = e.header().entry_type();
                let dir = match t {
                    T::Regular | T::Continuous | T::GNUSparse => false,
                    T::Directory => true,
                    T::Symlink | T::Link => {
                        stats.links += 1;
                        continue;
                    }
                    // cabeçalhos estendidos são lidos pelo próprio tar; o resto (dispositivos, FIFO) fica fora
                    _ => continue,
                };
                let raw = e.path_bytes().into_owned();
                let raw = String::from_utf8_lossy(&raw).into_owned();
                let Some(name) = clean_name(&raw) else {
                    stats.bad_names += bad(&raw);
                    continue;
                };
                let size = e.header().size().unwrap_or(0);
                let mtime = e.header().mtime().ok().map(|m| m as i64);
                let ent = Entry { name, dir, size, mtime };
                let mut r = Capped { inner: &mut e, total: &mut total, cap };
                sink(&ent, &mut r)?;
            }
        }
        In::Single(comp) => {
            check_count(stats)?;
            let f = File::open(path).map_err(|e| e.to_string())?;
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "arquivo".into());
            let name = clean_name(&stem).unwrap_or_else(|| "arquivo".into());
            // tamanho desconhecido até descompactar: vai para um temporário na pasta de trabalho
            let mut tmp = tempfile_in_workdir()?;
            {
                let mut r = Capped { inner: decoder(comp, BufReader::new(f)), total: &mut total, cap };
                std::io::copy(&mut r, &mut tmp.0).map_err(|e| io_msg(&e))?;
            }
            let size = tmp.0.stream_position().map_err(|e| e.to_string())?;
            tmp.0.rewind().map_err(|e| e.to_string())?;
            let mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
            let ent = Entry { name, dir: false, size, mtime };
            let mut r = BufReader::new(&mut tmp.0);
            sink(&ent, &mut r)?;
        }
    }
    Ok(())
}

/// Arquivo temporário na pasta atual (a pasta de trabalho do trabalhador),
/// apagado ao sair.
struct Temp(File, std::path::PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.1);
    }
}

fn tempfile_in_workdir() -> Result<Temp> {
    // no trabalhador, a pasta temporária é a pasta de trabalho
    let p = std::env::temp_dir().join(format!(".descompactado-{}.tmp", std::process::id()));
    let f = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&p).map_err(|e| format!("Não foi possível criar um temporário: {e}"))?;
    Ok(Temp(f, p))
}

fn workers() -> u32 {
    std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1).clamp(1, 4)
}

enum Out {
    Zip(zip::ZipWriter<BufWriter<File>>),
    SevenZ(sevenz_rust2::ArchiveWriter<BufWriter<File>>),
    TarGz(tar::Builder<flate2::write::GzEncoder<BufWriter<File>>>),
    TarXz(tar::Builder<lzma_rust2::XzWriterMt<BufWriter<File>>>),
}

fn zip_time(t: Option<i64>) -> zip::DateTime {
    let fallback = zip::DateTime::default_for_write();
    let Some(t) = t else { return fallback };
    let (y, m, d) = super::sheet::civil_from_days(t.div_euclid(86400));
    let sec = t.rem_euclid(86400);
    let (h, mi, s) = (sec / 3600, sec / 60 % 60, sec % 60);
    zip::DateTime::from_date_and_time(y.clamp(1980, 2107) as u16, m as u8, d as u8, h as u8, mi as u8, s as u8).unwrap_or(fallback)
}

impl Out {
    fn create(target: &str, path: &Path, level: u8) -> Result<Out> {
        let f = BufWriter::with_capacity(1 << 20, File::create(path).map_err(|e| format!("Não foi possível gravar o compactado: {e}"))?);
        Ok(match target {
            "zip" => Out::Zip(zip::ZipWriter::new(f)),
            "7z" => {
                let mut w = sevenz_rust2::ArchiveWriter::new(f).map_err(|e| e.to_string())?;
                let preset = [9, 6, 3][level.min(2) as usize];
                w.set_content_methods(vec![sevenz_rust2::encoder_options::Lzma2Options::from_level_mt(preset, workers(), 8 << 20).into()]);
                Out::SevenZ(w)
            }
            "tgz" => Out::TarGz(tar::Builder::new(flate2::write::GzEncoder::new(f, flate2::Compression::new([9, 6, 3][level.min(2) as usize])))),
            "txz" => {
                let mut o = lzma_rust2::XzOptions::with_preset([9, 6, 3][level.min(2) as usize]);
                o.set_block_size(std::num::NonZeroU64::new(8 << 20));
                Out::TarXz(tar::Builder::new(lzma_rust2::XzWriterMt::new(f, o, workers()).map_err(|e| e.to_string())?))
            }
            _ => return Err(format!("Formato de compactado desconhecido: {target}")),
        })
    }

    fn add(&mut self, e: &Entry, r: &mut dyn Read, level: u8) -> Result<()> {
        let werr = |e: std::io::Error| io_msg(&e);
        match self {
            Out::Zip(z) => {
                use zip::write::SimpleFileOptions;
                let opts = SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated)
                    .compression_level(Some([9, 6, 3][level.min(2) as usize]))
                    .last_modified_time(zip_time(e.mtime))
                    .large_file(e.size >= 0xFFFF_0000);
                if e.dir {
                    z.add_directory(e.name.as_str(), opts).map_err(|x| x.to_string())?;
                } else {
                    z.start_file(e.name.as_str(), opts).map_err(|x| x.to_string())?;
                    std::io::copy(r, z).map_err(werr)?;
                }
            }
            Out::SevenZ(w) => {
                let mut ent = if e.dir { sevenz_rust2::ArchiveEntry::new_directory(&e.name) } else { sevenz_rust2::ArchiveEntry::new_file(&e.name) };
                if let Some(t) = e.mtime.filter(|t| *t >= 0) {
                    ent.has_last_modified_date = true;
                    ent.last_modified_date = sevenz_rust2::NtTime::new(NT_UNIX + t as u64 * 10_000_000);
                }
                if e.dir {
                    w.push_archive_entry::<&[u8]>(ent, None).map_err(|x| x.to_string())?;
                } else {
                    // o 7z lê até o fim: erros de leitura (bomba, cancelamento) chegam como io::Error
                    w.push_archive_entry(ent, Some(r)).map_err(|x| {
                        let m = x.to_string();
                        if m.contains(BOMB) {
                            BOMB.to_string()
                        } else if m.contains(super::exec::CANCELLED) {
                            super::exec::CANCELLED.to_string()
                        } else {
                            format!("Falha ao gravar o 7z ({m}).")
                        }
                    })?;
                }
            }
            Out::TarGz(b) => tar_add(b, e, r)?,
            Out::TarXz(b) => tar_add(b, e, r)?,
        }
        Ok(())
    }

    fn finish(self) -> Result<()> {
        let fin = |r: std::io::Result<BufWriter<File>>| -> Result<()> {
            r.and_then(|mut f| f.flush()).map_err(|e| format!("Falha ao terminar o compactado: {e}"))
        };
        match self {
            Out::Zip(z) => fin(z.finish().map_err(std::io::Error::other)),
            Out::SevenZ(w) => fin(w.finish()),
            Out::TarGz(b) => fin(b.into_inner().and_then(|g| g.finish())),
            Out::TarXz(b) => fin(b.into_inner().and_then(|x| x.finish().map_err(std::io::Error::other))),
        }
    }
}

fn tar_add<W: Write>(b: &mut tar::Builder<W>, e: &Entry, r: &mut dyn Read) -> Result<()> {
    let mut h = tar::Header::new_gnu();
    h.set_mtime(e.mtime.unwrap_or(0).max(0) as u64);
    if e.dir {
        h.set_entry_type(tar::EntryType::Directory);
        h.set_mode(0o755);
        h.set_size(0);
        b.append_data(&mut h, format!("{}/", e.name), std::io::empty()).map_err(|x| io_msg(&x))?;
    } else {
        h.set_entry_type(tar::EntryType::Regular);
        h.set_mode(0o644);
        h.set_size(e.size);
        // o TAR precisa do tamanho antes: lê exatamente `size` bytes e confere
        let mut take = r.take(e.size);
        b.append_data(&mut h, &e.name, &mut take).map_err(|x| io_msg(&x))?;
        let mut extra = [0u8; 1];
        if r.read(&mut extra).map_err(|x| io_msg(&x))? > 0 {
            return Err(format!("O tamanho de {} no compactado não confere com o conteúdo.", e.name));
        }
    }
    Ok(())
}

/// Resultado da conversão de um compactado.
pub struct Converted {
    pub stats: Stats,
}

/// Converte `input` para `target` ("zip", "7z", "tgz", "txz") em `out`.
pub fn convert(input: &Path, target: &str, out: &Path, level: u8, progress: &mut dyn FnMut(f64) -> bool) -> Result<Converted> {
    let kind = detect(input)?;
    let in_size = std::fs::metadata(input).map(|m| m.len()).unwrap_or(1).max(1);
    // limite: 200× a entrada, no mínimo 4 GB, no máximo 64 GB
    let cap = (in_size.saturating_mul(200)).clamp(4 << 30, MAX_TOTAL);
    let mut w = Out::create(target, out, level)?;
    let mut stats = Stats::default();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut dirs_added: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut done_bytes = 0u64;
    // tamanho total (para o progresso), quando o formato diz
    let total_hint = in_size.saturating_mul(3);
    let mut stats_inner = Stats::default();
    each(input, kind, cap, &mut stats_inner, &mut |e, r| {
        let mut ent = e.clone();
        if ent.dir {
            if !dirs_added.insert(ent.name.to_lowercase()) {
                return Ok(());
            }
            stats.dirs += 1;
            return w.add(&ent, r, level);
        }
        // nomes repetidos (ou que só diferem em maiúsculas): "nome (2).ext"
        if !seen.insert(ent.name.to_lowercase()) {
            let (stem, ext) = match ent.name.rsplit_once('.') {
                Some((s, x)) if !s.is_empty() && !x.contains('/') => (s.to_string(), format!(".{x}")),
                _ => (ent.name.clone(), String::new()),
            };
            let n = (2..).map(|k| format!("{stem} ({k}){ext}")).find(|n| !seen.contains(&n.to_lowercase())).unwrap();
            seen.insert(n.to_lowercase());
            ent.name = n;
            stats.renamed += 1;
        }
        stats.files += 1;
        stats.bytes += ent.size;
        let mut pr = Progressed { inner: r, done: &mut done_bytes, total: total_hint.max(stats.bytes), progress: &mut *progress };
        w.add(&ent, &mut pr, level)
    })?;
    stats.links = stats_inner.links;
    stats.bad_names = stats_inner.bad_names;
    w.finish()?;
    Ok(Converted { stats })
}

struct Progressed<'a, 'b> {
    inner: &'a mut dyn Read,
    done: &'a mut u64,
    total: u64,
    progress: &'b mut dyn FnMut(f64) -> bool,
}

impl Read for Progressed<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        let before = *self.done >> 22;
        *self.done += n as u64;
        if *self.done >> 22 != before && !(self.progress)((*self.done as f64 / self.total as f64).min(0.95)) {
            return Err(std::io::Error::other(super::exec::CANCELLED));
        }
        Ok(n)
    }
}

/// Confere o compactado gerado: lê todos os itens até o fim (checando CRC).
pub fn verify(path: &Path) -> Result<(usize, u64)> {
    let kind = detect(path).map_err(|e| format!("O compactado gerado não abre: {e}"))?;
    let mut stats = Stats::default();
    let mut files = 0usize;
    let mut bytes = 0u64;
    each(path, kind, MAX_TOTAL, &mut stats, &mut |e, r| {
        if !e.dir {
            files += 1;
            bytes += std::io::copy(r, &mut std::io::sink()).map_err(|x| format!("O compactado gerado está corrompido: {x}"))?;
        }
        Ok(())
    })?;
    Ok((files, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("../../etc/passwd").as_deref(), Some("etc/passwd"));
        assert_eq!(clean_name("C:\\Windows\\x.dll").as_deref(), Some("Windows/x.dll"));
        assert_eq!(clean_name("/abs/a/../b.txt").as_deref(), Some("abs/b.txt"));
        assert_eq!(clean_name("a/./b:c?.txt").as_deref(), Some("a/b_c_.txt"));
        assert_eq!(clean_name("..").as_deref(), None);
        assert_eq!(clean_name("pasta/").as_deref(), Some("pasta"));
    }

    #[test]
    fn every_target_roundtrips() {
        let dir = std::env::temp_dir().join(format!("flconv-arc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // ZIP de origem com pasta, arquivos, nome perigoso e nome repetido
        let src = dir.join("in.zip");
        {
            use zip::write::SimpleFileOptions;
            let mut z = zip::ZipWriter::new(File::create(&src).unwrap());
            let o = SimpleFileOptions::default();
            z.add_directory("docs/", o).unwrap();
            z.start_file("docs/a.txt", o).unwrap();
            z.write_all(&b"ola ".repeat(1000)).unwrap();
            z.start_file("../fora.txt", o).unwrap();
            z.write_all(b"x").unwrap();
            z.start_file("fora.txt", o).unwrap();
            z.write_all(b"yy").unwrap();
            z.start_file("vazio.bin", o).unwrap();
            z.finish().unwrap();
        }
        for (t, ext) in [("zip", "zip"), ("7z", "7z"), ("tgz", "tar.gz"), ("txz", "tar.xz")] {
            let out = dir.join(format!("out.{ext}"));
            let c = convert(&src, t, &out, 1, &mut |_| true).unwrap_or_else(|e| panic!("{t}: {e}"));
            assert_eq!(c.stats.files, 4, "{t}");
            assert_eq!(c.stats.renamed, 1, "{t}");
            let (files, bytes) = verify(&out).unwrap_or_else(|e| panic!("{t}: {e}"));
            assert_eq!((files, bytes), (4, 4003), "{t}");
            // e de volta para ZIP
            let back = dir.join(format!("back-{t}.zip"));
            convert(&out, "zip", &back, 1, &mut |_| true).unwrap_or_else(|e| panic!("{t}→zip: {e}"));
            assert_eq!(verify(&back).unwrap(), (4, 4003), "{t}→zip");
        }
        // GZ de um arquivo só
        let gz = dir.join("nota.txt.gz");
        {
            let mut e = flate2::write::GzEncoder::new(File::create(&gz).unwrap(), flate2::Compression::default());
            e.write_all(b"conteudo").unwrap();
            e.finish().unwrap();
        }
        let out = dir.join("nota.zip");
        convert(&gz, "zip", &out, 1, &mut |_| true).unwrap();
        assert_eq!(verify(&out).unwrap(), (1, 8));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn bomb_is_stopped() {
        let dir = std::env::temp_dir().join(format!("flconv-bomb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("b.zip");
        {
            use zip::write::SimpleFileOptions;
            let mut z = zip::ZipWriter::new(File::create(&src).unwrap());
            z.start_file("zeros", SimpleFileOptions::default().large_file(true)).unwrap();
            let block = vec![0u8; 1 << 20];
            for _ in 0..64 {
                z.write_all(&block).unwrap();
            }
            z.finish().unwrap();
        }
        // limite artificialmente baixo
        let mut stats = Stats::default();
        let r = each(&src, In::Zip, 8 << 20, &mut stats, &mut |_, r| {
            std::io::copy(r, &mut std::io::sink()).map_err(|e| io_msg(&e))?;
            Ok(())
        });
        assert!(r.unwrap_err().contains("bomba"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
