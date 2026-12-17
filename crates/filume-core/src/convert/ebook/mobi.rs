//! MOBI (Mobipocket / Kindle "KF7"): leitura de arquivos sem DRM (texto
//! PalmDOC ou HUFF/CDIC, imagens, metadados EXTH, links `filepos`) e escrita
//! no formato que os Kindles antigos abrem.
//!
//! Arquivos só no formato novo (KF8/AZW3) não são lidos; arquivos "duplos"
//! (KF7 + KF8, como os do Calibre e do kindlegen) são lidos pela parte KF7.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use super::html::{self, Block, Inl, PKind};
use super::{build_toc, clip, kindle_image, load_image, Book, Chapter, Image, Result, DRM};
use crate::convert::doc;

const RECORD: usize = 4096;
const MAX_TEXT: usize = 256 << 20;

fn be16(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as u32)
}
fn be32(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

// ------------------------------------------------------------------ PalmDOC

pub fn palmdoc_decompress(src: &[u8], out: &mut Vec<u8>, cap: usize) -> Result<()> {
    let start = out.len();
    let mut i = 0;
    while i < src.len() {
        if out.len() - start > cap {
            return Err("O texto do livro está danificado.".into());
        }
        let c = src[i];
        i += 1;
        match c {
            1..=8 => {
                let n = c as usize;
                let s = src.get(i..i + n).ok_or("O texto do livro está danificado.")?;
                out.extend_from_slice(s);
                i += n;
            }
            0x80..=0xBF => {
                let n = *src.get(i).ok_or("O texto do livro está danificado.")?;
                i += 1;
                let v = (((c as usize) << 8) | n as usize) & 0x3FFF;
                let dist = v >> 3;
                let len = (v & 7) + 3;
                if dist == 0 || dist > out.len() - start {
                    return Err("O texto do livro está danificado.".into());
                }
                for _ in 0..len {
                    let b = out[out.len() - dist];
                    out.push(b);
                }
            }
            0xC0..=0xFF => {
                out.push(b' ');
                out.push(c ^ 0x80);
            }
            _ => out.push(c),
        }
    }
    Ok(())
}

pub fn palmdoc_compress(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len());
    // cadeias de posições com os mesmos 3 bytes
    let mut head: HashMap<[u8; 3], usize> = HashMap::new();
    let mut prev: Vec<usize> = vec![usize::MAX; src.len()];
    let insert = |p: usize, head: &mut HashMap<[u8; 3], usize>, prev: &mut Vec<usize>| {
        if p + 3 <= src.len() {
            let k = [src[p], src[p + 1], src[p + 2]];
            if let Some(&h) = head.get(&k) {
                prev[p] = h;
            }
            head.insert(k, p);
        }
    };
    let mut i = 0;
    while i < src.len() {
        // repetição (3 a 10 bytes, até 2047 para trás)
        if i + 3 <= src.len() {
            let k = [src[i], src[i + 1], src[i + 2]];
            let mut best = (0usize, 0usize);
            let mut cand = head.get(&k).copied();
            let mut tries = 0;
            while let Some(c) = cand {
                if i - c > 2047 || tries > 64 {
                    break;
                }
                let max = 10.min(src.len() - i);
                let mut l = 0;
                while l < max && src[c + l] == src[i + l] {
                    l += 1;
                }
                if l > best.0 {
                    best = (l, i - c);
                    if l == max {
                        break;
                    }
                }
                tries += 1;
                cand = (prev[c] != usize::MAX).then_some(prev[c]);
            }
            if best.0 >= 3 {
                let v = (best.1 << 3) | (best.0 - 3);
                out.push(0x80 | (v >> 8) as u8);
                out.push((v & 0xFF) as u8);
                for p in i..i + best.0 {
                    insert(p, &mut head, &mut prev);
                }
                i += best.0;
                continue;
            }
        }
        let c = src[i];
        insert(i, &mut head, &mut prev);
        i += 1;
        // espaço + caractere comum
        if c == b' ' && i < src.len() && (0x40..=0x7F).contains(&src[i]) {
            out.push(src[i] ^ 0x80);
            insert(i, &mut head, &mut prev);
            i += 1;
            continue;
        }
        if c == 0 || (0x09..0x80).contains(&c) {
            out.push(c);
            continue;
        }
        // bytes "binários": em grupos de até 8
        let mut run = vec![c];
        while i < src.len() && run.len() < 8 {
            let n = src[i];
            if n == 0 || (0x09..0x80).contains(&n) {
                break;
            }
            run.push(n);
            insert(i, &mut head, &mut prev);
            i += 1;
        }
        out.push(run.len() as u8);
        out.extend_from_slice(&run);
    }
    out
}

// ------------------------------------------------------------------ HUFF/CDIC

#[derive(Clone)]
enum Phrase {
    Raw(Vec<u8>),
    Busy,
    Done(Vec<u8>),
}

struct Huff {
    dict1: Vec<(u32, bool, u64)>,
    mincode: Vec<u64>,
    maxcode: Vec<u64>,
    dict: Vec<Phrase>,
}

impl Huff {
    fn new(huff: &[u8], cdics: &[&[u8]]) -> Result<Huff> {
        let bad = || "O texto do livro (compressão HUFF) está danificado.".to_string();
        if !huff.starts_with(b"HUFF\x00\x00\x00\x18") {
            return Err(bad());
        }
        let off1 = be32(huff, 8).ok_or_else(bad)? as usize;
        let off2 = be32(huff, 12).ok_or_else(bad)? as usize;
        let mut dict1 = Vec::with_capacity(256);
        for k in 0..256 {
            let v = be32(huff, off1 + 4 * k).ok_or_else(bad)?;
            let codelen = v & 0x1F;
            if codelen == 0 {
                return Err(bad());
            }
            let maxcode = (((v >> 8) as u64 + 1) << (32 - codelen)) - 1;
            dict1.push((codelen, v & 0x80 != 0, maxcode));
        }
        let mut mincode = vec![0u64];
        let mut maxcode = vec![0xFFFF_FFFFu64];
        for k in 0..32 {
            let codelen = k + 1;
            let mi = be32(huff, off2 + 8 * k).ok_or_else(bad)? as u64;
            let ma = be32(huff, off2 + 8 * k + 4).ok_or_else(bad)? as u64;
            mincode.push(mi << (32 - codelen));
            maxcode.push(((ma + 1) << (32 - codelen)) - 1);
        }
        let mut dict = Vec::new();
        for c in cdics {
            if !c.starts_with(b"CDIC\x00\x00\x00\x10") {
                return Err(bad());
            }
            let phrases = be32(c, 8).ok_or_else(bad)? as usize;
            let bits = be32(c, 12).ok_or_else(bad)?.min(20);
            let n = (1usize << bits).min(phrases.saturating_sub(dict.len()));
            for k in 0..n {
                let off = be16(c, 16 + 2 * k).ok_or_else(bad)? as usize;
                let blen = be16(c, 16 + off).ok_or_else(bad)? as usize;
                let s = c.get(18 + off..18 + off + (blen & 0x7FFF)).ok_or_else(bad)?;
                dict.push(if blen & 0x8000 != 0 { Phrase::Done(s.to_vec()) } else { Phrase::Raw(s.to_vec()) });
            }
        }
        Ok(Huff { dict1, mincode, maxcode, dict })
    }

    fn unpack(&mut self, data: &[u8], depth: u32, out: &mut Vec<u8>, cap: usize) -> Result<()> {
        let bad = || "O texto do livro (compressão HUFF) está danificado.".to_string();
        if depth > 32 {
            return Err(bad());
        }
        let mut d = data.to_vec();
        d.extend_from_slice(&[0u8; 8]);
        let mut bitsleft = data.len() as i64 * 8;
        let mut pos = 0usize;
        let rd = |p: usize| -> u64 { u64::from_be_bytes(d[p..p + 8].try_into().unwrap()) };
        let mut x = rd(pos);
        let mut n: i64 = 32;
        loop {
            if n <= 0 {
                pos += 4;
                if pos + 8 > d.len() {
                    break;
                }
                x = rd(pos);
                n += 32;
            }
            let code = (x >> n) & 0xFFFF_FFFF;
            let (mut codelen, term, mut maxcode) = self.dict1[(code >> 24) as usize];
            if !term {
                while (codelen as usize) < self.mincode.len() && code < self.mincode[codelen as usize] {
                    codelen += 1;
                }
                if codelen as usize >= self.maxcode.len() {
                    return Err(bad());
                }
                maxcode = self.maxcode[codelen as usize];
            }
            n -= codelen as i64;
            bitsleft -= codelen as i64;
            if bitsleft < 0 {
                break;
            }
            let r = ((maxcode.wrapping_sub(code)) >> (32 - codelen)) as usize;
            let ph = self.dict.get(r).cloned().ok_or_else(bad)?;
            let s = match ph {
                Phrase::Done(s) => s,
                Phrase::Busy => return Err(bad()),
                Phrase::Raw(raw) => {
                    self.dict[r] = Phrase::Busy;
                    let mut o = Vec::new();
                    self.unpack(&raw, depth + 1, &mut o, cap)?;
                    self.dict[r] = Phrase::Done(o.clone());
                    o
                }
            };
            out.extend_from_slice(&s);
            if out.len() > cap {
                return Err(bad());
            }
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ leitura

struct Pdb<'a> {
    data: &'a [u8],
    offs: Vec<usize>,
}

impl<'a> Pdb<'a> {
    fn open(data: &'a [u8]) -> Result<Pdb<'a>> {
        let bad = || "O arquivo MOBI está danificado.".to_string();
        let n = be16(data, 76).ok_or_else(bad)? as usize;
        let mut offs = Vec::with_capacity(n);
        for i in 0..n {
            let o = be32(data, 78 + 8 * i).ok_or_else(bad)? as usize;
            if o > data.len() || offs.last().is_some_and(|&p| o < p) {
                return Err(bad());
            }
            offs.push(o);
        }
        if offs.is_empty() {
            return Err(bad());
        }
        Ok(Pdb { data, offs })
    }
    fn rec(&self, i: usize) -> &'a [u8] {
        let Some(&a) = self.offs.get(i) else { return &[] };
        let b = self.offs.get(i + 1).copied().unwrap_or(self.data.len());
        &self.data[a..b.max(a)]
    }
}

fn trailing_size(rec: &[u8], flags: u32) -> usize {
    let entry = |end: usize| -> usize {
        let mut r = 0usize;
        let mut bit = 0;
        let mut e = end;
        while e > 0 {
            let v = rec[e - 1];
            r |= ((v & 0x7F) as usize) << bit;
            bit += 7;
            e -= 1;
            if v & 0x80 != 0 || bit >= 28 {
                break;
            }
        }
        r
    };
    let mut num = 0usize;
    let mut f = flags >> 1;
    while f != 0 {
        if f & 1 != 0 && rec.len() > num {
            num += entry(rec.len() - num);
        }
        f >>= 1;
    }
    if flags & 1 != 0 && rec.len() > num {
        num += (rec[rec.len() - num - 1] & 3) as usize + 1;
    }
    num.min(rec.len())
}

fn language_of(locale: u32) -> String {
    let lang = locale & 0xFF;
    let sub = (locale >> 10) & 0xFF;
    let (base, subs): (&str, &[&str]) = match lang {
        22 => ("pt", &["", "pt-BR", "pt-PT"]),
        9 => ("en", &["", "en-US", "en-GB"]),
        10 => ("es", &["", "es-ES", "es-MX"]),
        12 => ("fr", &["", "fr-FR"]),
        7 => ("de", &["", "de-DE"]),
        16 => ("it", &["", "it-IT"]),
        _ => return String::new(),
    };
    subs.get(sub as usize).filter(|s| !s.is_empty()).map(|s| s.to_string()).unwrap_or_else(|| base.to_string())
}

fn locale_of(lang: &str) -> u32 {
    let l = lang.to_ascii_lowercase();
    let (code, sub) = match l.as_str() {
        "pt-pt" => (22, 2),
        x if x.starts_with("pt") => (22, 1),
        "en-gb" => (9, 2),
        x if x.starts_with("en") => (9, 1),
        x if x.starts_with("es") => (10, 1),
        x if x.starts_with("fr") => (12, 1),
        x if x.starts_with("de") => (7, 1),
        x if x.starts_with("it") => (16, 1),
        _ => (0, 0),
    };
    (sub << 10) | code
}

struct MobiRes<'a, 'p> {
    pdb: &'a Pdb<'p>,
    first_image: usize,
    work: &'a Path,
    ids: HashMap<String, String>,
    images: Vec<Image>,
    seen: HashMap<usize, Option<usize>>,
}

impl MobiRes<'_, '_> {
    fn record_image(&mut self, rec: usize) -> Option<usize> {
        if let Some(r) = self.seen.get(&rec) {
            return *r;
        }
        let d = self.pdb.rec(rec);
        let r = load_image(d, self.work).map(|im| {
            self.images.push(im);
            self.images.len() - 1
        });
        self.seen.insert(rec, r);
        r
    }
}

impl html::Res for MobiRes<'_, '_> {
    fn link(&mut self, href: &str) -> Option<String> {
        if let Some(f) = href.strip_prefix('#') {
            return (!f.is_empty()).then(|| format!("#{}", self.id(f)));
        }
        doc::safe_url(href)
    }
    fn img(&mut self, src: &str) -> Option<usize> {
        let n: usize = src.strip_prefix("recindex:")?.trim().parse().ok()?;
        if n == 0 || n > 100_000 {
            return None;
        }
        self.record_image(self.first_image + n - 1)
    }
    fn id(&mut self, raw: &str) -> String {
        let n = self.ids.len();
        self.ids.entry(raw.to_string()).or_insert_with(|| format!("n{n}")).clone()
    }
}

/// Põe `<a id="fpN"></a>` em cada posição apontada por um `filepos`.
fn insert_anchors(raw: &[u8], utf8: bool) -> Vec<u8> {
    let mut targets: BTreeSet<usize> = BTreeSet::new();
    let low: Vec<u8> = raw.iter().map(|b| b.to_ascii_lowercase()).collect();
    let mut i = 0;
    while let Some(p) = low[i..].windows(8).position(|w| w == b"filepos=") {
        let mut j = i + p + 8;
        while j < raw.len() && (raw[j] == b'"' || raw[j] == b'\'') {
            j += 1;
        }
        let s = j;
        while j < raw.len() && raw[j].is_ascii_digit() && j - s < 12 {
            j += 1;
        }
        if let Ok(v) = std::str::from_utf8(&raw[s..j]).unwrap_or("").parse::<usize>() {
            if targets.len() < 200_000 {
                targets.insert(v);
            }
        }
        i = j.max(i + p + 8);
    }
    if targets.is_empty() {
        return raw.to_vec();
    }
    let mut at: Vec<(usize, usize)> = Vec::new(); // (posição ajustada, alvo)
    for &t in &targets {
        let mut p = t.min(raw.len());
        // dentro de uma marca: vai para o começo dela
        let lt = raw[..p].iter().rposition(|&b| b == b'<');
        let gt = raw[..p].iter().rposition(|&b| b == b'>');
        if let Some(lt) = lt {
            if gt.is_none_or(|g| g < lt) {
                p = lt;
            }
        }
        if utf8 {
            while p > 0 && p < raw.len() && (raw[p] & 0xC0) == 0x80 {
                p -= 1;
            }
        }
        // alvo numa quebra de página: a âncora vai depois dela (início da página nova)
        if low[p..].starts_with(b"<mbp:pagebreak") {
            if let Some(g) = raw[p..].iter().position(|&b| b == b'>') {
                p += g + 1;
            }
        }
        at.push((p, t));
    }
    at.sort();
    let mut out = Vec::with_capacity(raw.len() + at.len() * 20);
    let mut last = 0;
    for (p, t) in at {
        out.extend_from_slice(&raw[last..p]);
        out.extend_from_slice(format!("<a id=\"fp{t}\"></a>").as_bytes());
        last = p;
    }
    out.extend_from_slice(&raw[last..]);
    out
}

/// Lê um MOBI (ou PalmDOC de texto).
pub fn read(data: &[u8], work: &Path, progress: &mut dyn FnMut(f64) -> bool) -> Result<Book> {
    let bad = || "O arquivo MOBI está danificado.".to_string();
    let kind = data.get(60..68).ok_or_else(bad)?;
    let textread = kind == b"TEXtREAd";
    if kind != b"BOOKMOBI" && !textread {
        return Err("O arquivo não é um livro MOBI.".into());
    }
    let pdb = Pdb::open(data)?;
    let r0 = pdb.rec(0);
    let compression = be16(r0, 0).ok_or_else(bad)?;
    let text_len = be32(r0, 4).ok_or_else(bad)? as usize;
    let text_count = be16(r0, 8).ok_or_else(bad)? as usize;
    let encryption = be16(r0, 12).unwrap_or(0);
    if encryption != 0 {
        return Err(DRM.into());
    }
    let mut book = Book::default();
    let mut encoding = 1252;
    let mut extra_flags = 0;
    let mut first_image = usize::MAX;
    let mut huff: Option<Huff> = None;
    let mut exth: Vec<(u32, Vec<u8>)> = Vec::new();
    if !textread {
        if r0.get(16..20) != Some(b"MOBI") {
            return Err(bad());
        }
        let hlen = be32(r0, 20).ok_or_else(bad)? as usize;
        encoding = be32(r0, 28).unwrap_or(1252);
        let version = be32(r0, 36).unwrap_or(0);
        if hlen >= 0xE4 && version >= 5 {
            extra_flags = be16(r0, 16 + 0xE2).unwrap_or(0);
        }
        first_image = be32(r0, 16 + 0x5C).map(|v| v as usize).unwrap_or(usize::MAX);
        let name_off = be32(r0, 16 + 0x44).unwrap_or(0) as usize;
        let name_len = be32(r0, 16 + 0x48).unwrap_or(0) as usize;
        let locale = be32(r0, 16 + 0x4C).unwrap_or(0);
        if let Some(n) = r0.get(name_off..name_off + name_len.min(1024)) {
            book.meta.title = decode(n, encoding);
        }
        book.meta.language = language_of(locale);
        let flags = be32(r0, 16 + 0x70).unwrap_or(0);
        if flags & 0x40 != 0 {
            let e = 16 + hlen;
            if r0.get(e..e + 4) == Some(b"EXTH") {
                let count = be32(r0, e + 8).unwrap_or(0) as usize;
                let mut p = e + 12;
                for _ in 0..count.min(1000) {
                    let (Some(t), Some(l)) = (be32(r0, p), be32(r0, p + 4)) else { break };
                    let l = l as usize;
                    if l < 8 {
                        break;
                    }
                    let Some(d) = r0.get(p + 8..p + l) else { break };
                    exth.push((t, d.to_vec()));
                    p += l;
                }
            }
        }
        let kf8_boundary = exth.iter().any(|(t, _)| *t == 121);
        if version >= 8 && !kf8_boundary {
            return Err("Este arquivo está no formato novo do Kindle (KF8/AZW3), que o FiConverter não lê. Só o MOBI clássico é aceito.".into());
        }
        if compression == 17480 {
            let ho = be32(r0, 16 + 0x60).unwrap_or(0) as usize;
            let hc = be32(r0, 16 + 0x64).unwrap_or(0) as usize;
            if hc == 0 || ho == 0 {
                return Err(bad());
            }
            let cdics: Vec<&[u8]> = (1..hc).map(|k| pdb.rec(ho + k)).collect();
            huff = Some(Huff::new(pdb.rec(ho), &cdics)?);
        }
    }
    // texto
    let mut raw: Vec<u8> = Vec::with_capacity(text_len.min(MAX_TEXT));
    for i in 1..=text_count {
        if i % 64 == 0 && !progress(0.5 * i as f64 / text_count as f64) {
            return Err(crate::convert::exec::CANCELLED.into());
        }
        let rec = pdb.rec(i);
        let rec = &rec[..rec.len() - trailing_size(rec, extra_flags)];
        match compression {
            1 => raw.extend_from_slice(rec),
            2 => palmdoc_decompress(rec, &mut raw, 1 << 16)?,
            17480 => huff.as_mut().ok_or_else(bad)?.unpack(rec, 0, &mut raw, MAX_TEXT)?,
            _ => return Err("O MOBI usa uma compressão desconhecida.".into()),
        }
        if raw.len() > MAX_TEXT {
            return Err("O texto do livro é grande demais.".into());
        }
    }
    raw.truncate(text_len.max(1).min(raw.len()));
    if textread {
        let text = decode(&raw, 1252);
        let d = doc::from_txt(&text, "");
        return Ok(super::from_html_page(&doc::to_html(&d), "Livro", work));
    }
    let raw = insert_anchors(&raw, encoding == 65001);
    let src = decode(&raw, encoding);
    let page = html::parse(&src);
    let mut res = MobiRes { pdb: &pdb, first_image, work, ids: HashMap::new(), images: Vec::new(), seen: HashMap::new() };
    let sheet = html::Sheet::default();
    // página de sumário indicada no <guide>
    let mut refs = Vec::new();
    page.root.find_all("reference", &mut refs);
    let toc_anchor = refs
        .iter()
        .find(|r| r.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("toc")))
        .and_then(|r| r.attr("filepos"))
        .and_then(|f| f.trim().trim_start_matches('0').parse::<usize>().ok().or(Some(0)))
        .map(|n| html::Res::id(&mut res, &format!("fp{n}")));
    let (blocks, dropped) = {
        let mut s = html::Sanitizer::new(&sheet, &mut res);
        let b = s.page(&page.root);
        (b, std::mem::take(&mut s.dropped))
    };
    // metadados EXTH
    let s = |d: &[u8]| decode(d, encoding).trim().to_string();
    let mut cover: Option<usize> = None;
    for (t, d) in &exth {
        match t {
            100 if book.meta.authors.len() < 20 => book.meta.authors.push(s(d)),
            101 => book.meta.publisher = s(d),
            103 => {
                let p = html::parse(&s(d));
                book.meta.description = clip(&p.root.text(), 4000);
            }
            104 => book.meta.identifier = s(d),
            105 if book.meta.subjects.len() < 20 => book.meta.subjects.push(s(d)),
            106 => book.meta.date = s(d),
            503 => book.meta.title = s(d),
            524 => book.meta.language = s(d),
            201 if d.len() >= 4 && first_image != usize::MAX => {
                let off = be32(d, 0).unwrap_or(u32::MAX) as usize;
                if off < 100_000 {
                    cover = res.record_image(first_image + off);
                }
            }
            _ => {}
        }
    }
    book.meta.authors.retain(|a| !a.is_empty());
    let mut blocks = blocks;
    promote_headings(&mut blocks);
    book.images = std::mem::take(&mut res.images);
    book.cover = cover;
    super::dropped_notes(&dropped, &mut book.notes);
    for (i, part) in html::split_breaks(blocks).into_iter().enumerate() {
        book.chapters.push(Chapter { title: String::new(), id: format!("c{i}"), blocks: part });
    }
    // capítulo só com a capa sai
    if let Some(first) = book.chapters.first() {
        let mut used = Vec::new();
        html::images_used(&first.blocks, &mut used);
        if !html::has_text(&first.blocks) && used.len() == 1 && (book.cover.is_none() || book.cover == Some(used[0])) {
            book.cover = Some(used[0]);
            book.chapters.remove(0);
        }
    }
    if book.chapters.is_empty() {
        return Err("O MOBI não tem texto para converter.".into());
    }
    book.fill_titles();
    build_toc(&mut book);
    if let Some(anchor) = toc_anchor {
        guide_toc(&mut book, &anchor);
    }
    book.finish();
    Ok(book)
}

/// Usa a página de sumário do próprio livro (lista de links) como sumário e a
/// tira do texto — no EPUB o leitor mostra o sumário à parte.
fn guide_toc(book: &mut Book, anchor: &str) {
    let Some(ci) = book.chapters.iter().position(|c| {
        let mut v = Vec::new();
        html::ids(&c.blocks, &mut v);
        c.id == anchor || v.iter().any(|i| i == anchor)
    }) else {
        return;
    };
    let mut entries: Vec<super::TocEntry> = Vec::new();
    let mut paras = 0usize;
    let mut link_paras = 0usize;
    html::visit(&book.chapters[ci].blocks, &mut |b| {
        if let Block::Para { inl, at, kind } = b {
            if *kind != PKind::P || !html::has_text(std::slice::from_ref(b)) {
                return;
            }
            paras += 1;
            let mut cur: Option<(String, String)> = None;
            let mut only_links = true;
            for i in inl {
                if let Inl::Text(t, st) = i {
                    match st.link.as_deref().and_then(|l| l.strip_prefix('#')) {
                        Some(id) => match &mut cur {
                            Some((cid, title)) if cid == id => title.push_str(t),
                            _ => {
                                if let Some((id, title)) = cur.take() {
                                    entries.push(super::TocEntry { title: clip(title.trim(), 200), target: id, depth: 0 });
                                }
                                cur = Some((id.to_string(), t.clone()));
                            }
                        },
                        None => only_links &= t.trim().is_empty(),
                    }
                }
            }
            if let Some((id, title)) = cur {
                let depth = if at.margin.unwrap_or(0.0) > 0.5 || at.indent.unwrap_or(0.0) > 0.5 { 1 } else { 0 };
                entries.push(super::TocEntry { title: clip(title.trim(), 200), target: id, depth });
                if only_links {
                    link_paras += 1;
                }
            }
        }
    });
    entries.retain(|e| !e.title.is_empty());
    if entries.len() < 2 || link_paras * 10 < paras * 8 {
        return;
    }
    let removed = book.chapters.remove(ci);
    let mut gone = vec![removed.id.clone()];
    html::ids(&removed.blocks, &mut gone);
    entries.retain(|e| !gone.contains(&e.target));
    // o sumário do livro só substitui o dos títulos se for ao menos tão completo
    if entries.len() >= 2 && entries.len() >= book.toc.len() {
        book.toc = entries;
    } else {
        book.toc.retain(|e| !gone.contains(&e.target));
    }
}

/// MOBI antigo costuma marcar títulos só com `<font size>` e negrito: um
/// parágrafo curto, todo em negrito e grande, vira título (h1 a h3).
fn promote_headings(blocks: &mut [Block]) {
    html::visit_mut(blocks, &mut |b| {
        if let Block::Para { kind, at, inl } = b {
            if *kind != PKind::P {
                return;
            }
            let mut min_size = i8::MAX;
            let mut all_bold = true;
            let mut chars = 0usize;
            for i in inl.iter() {
                match i {
                    Inl::Text(t, st) => {
                        if t.trim().is_empty() {
                            continue;
                        }
                        chars += t.chars().count();
                        all_bold &= st.bold;
                        min_size = min_size.min(st.size + at.size);
                    }
                    Inl::Img { .. } => return,
                    _ => {}
                }
            }
            if chars == 0 || chars > 150 || !all_bold || min_size < 1 || min_size == i8::MAX {
                return;
            }
            *kind = PKind::H((4 - min_size.min(3)) as u8);
            at.size = 0;
            for i in inl.iter_mut() {
                if let Inl::Text(_, st) = i {
                    st.bold = false;
                    st.size = 0;
                }
            }
        }
    });
}

fn decode(d: &[u8], encoding: u32) -> String {
    if encoding == 65001 {
        String::from_utf8_lossy(d).into_owned()
    } else {
        super::super::exec::decode_text(d)
    }
}

// ------------------------------------------------------------------ escrita

fn exth_rec(out: &mut Vec<u8>, n: &mut u32, t: u32, d: &[u8]) {
    out.extend_from_slice(&t.to_be_bytes());
    out.extend_from_slice(&(d.len() as u32 + 8).to_be_bytes());
    out.extend_from_slice(d);
    *n += 1;
}

/// Grava o livro em MOBI (KF7), para Kindles antigos.
pub fn write(book: &Book) -> Result<Vec<u8>> {
    // imagens: na ordem de uso, cada uma uma vez
    let mut used = Vec::new();
    for c in &book.chapters {
        html::images_used(&c.blocks, &mut used);
    }
    if let Some(c) = book.cover {
        used.push(c);
    }
    let mut recindex: HashMap<usize, usize> = HashMap::new();
    let mut images: Vec<Image> = Vec::new();
    for i in used {
        if i < book.images.len() && !recindex.contains_key(&i) {
            images.push(kindle_image(&book.images[i]));
            recindex.insert(i, images.len());
        }
    }
    // miniatura da capa
    let mut thumb: Option<usize> = None;
    if let Some(c) = book.cover.and_then(|c| recindex.get(&c)).copied() {
        let im = &images[c - 1];
        if let Some((rgba, w, h)) = super::decode_rgba(&im.data) {
            let k = 330.0 / h.max(1) as f64;
            if k < 1.0 {
                if let Some(img) = image::RgbaImage::from_raw(w, h, rgba) {
                    let (nw, nh) = (((w as f64 * k) as u32).max(1), 330);
                    let r = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
                    if let Ok(j) = super::super::exec::encode_still(r.as_raw(), nw, nh, "jpg", 1, [255, 255, 255]) {
                        images.push(Image { data: j, kind: super::ImgKind::Jpeg, w: nw, h: nh });
                        thumb = Some(images.len());
                    }
                }
            }
        }
    }
    let href = |id: &str| id.to_string();
    let src = |i: usize| format!("{:05}", recindex.get(&i).copied().unwrap_or(1));
    let mut w = html::Writer::new(html::Mode::Mobi, &href, &src);
    w.out.push_str("<html><head><guide><reference type=\"toc\" title=\"Sumário\" filepos=");
    w.fileposes.push((w.out.len(), "__sumario".into()));
    w.out.push_str("0000000000 /><reference type=\"text\" title=\"Início\" filepos=");
    w.fileposes.push((w.out.len(), "__inicio".into()));
    w.out.push_str("0000000000 /></guide></head><body>");
    for (i, c) in book.chapters.iter().enumerate() {
        if i > 0 {
            w.out.push_str("<mbp:pagebreak/>");
        }
        let pos = w.out.len();
        w.anchors.entry(c.id.clone()).or_insert(pos);
        if i == 0 {
            w.anchors.insert("__inicio".into(), pos);
        }
        w.blocks(&c.blocks);
    }
    // sumário no fim (como fazem os Kindles)
    w.out.push_str("<mbp:pagebreak/>");
    let pos = w.out.len();
    w.anchors.insert("__sumario".into(), pos);
    w.out.push_str("<h2>Sumário</h2>");
    for e in &book.toc {
        w.out.push_str("<p>");
        w.out.push_str(&"&#160;".repeat(4 * e.depth as usize));
        w.out.push_str("<a filepos=");
        w.fileposes.push((w.out.len(), e.target.clone()));
        w.out.push_str("0000000000>");
        w.out.push_str(&html::esc(&e.title));
        w.out.push_str("</a></p>");
    }
    w.out.push_str("</body></html>");
    let mut text = w.out.into_bytes();
    for (p, id) in &w.fileposes {
        let target = w.anchors.get(id).copied().unwrap_or(0);
        let digits = format!("{:010}", target);
        text[*p..*p + 10].copy_from_slice(digits.as_bytes());
    }

    // registros de texto: 4096 bytes, comprimidos, com os bytes do caractere
    // que atravessa a fronteira repetidos no fim (flag "multibyte")
    let mut records: Vec<Vec<u8>> = Vec::new();
    let mut p = 0;
    while p < text.len() {
        let end = (p + RECORD).min(text.len());
        let mut rec = palmdoc_compress(&text[p..end]);
        let mut extra = 0;
        if end < text.len() {
            // o caractere que começa antes de `end` continua depois?
            let mut s = end;
            while s > p && (text[s] & 0xC0) == 0x80 {
                s -= 1;
            }
            if s < end {
                let need = match text[s] {
                    b if b >= 0xF0 => 4,
                    b if b >= 0xE0 => 3,
                    b if b >= 0xC0 => 2,
                    _ => 1,
                };
                extra = (s + need).saturating_sub(end).min(3);
            }
        }
        rec.extend_from_slice(&text[end..end + extra]);
        rec.push(extra as u8);
        records.push(rec);
        p = end;
    }
    let text_count = records.len();
    let first_image = text_count + 1;
    let n_images = images.len();
    let flis = first_image + n_images;
    let fcis = flis + 1;

    // EXTH
    let m = &book.meta;
    let mut ex = Vec::new();
    let mut nrec = 0u32;
    for a in &m.authors {
        exth_rec(&mut ex, &mut nrec, 100, a.as_bytes());
    }
    if !m.publisher.is_empty() {
        exth_rec(&mut ex, &mut nrec, 101, m.publisher.as_bytes());
    }
    if !m.description.is_empty() {
        exth_rec(&mut ex, &mut nrec, 103, m.description.as_bytes());
    }
    for s in &m.subjects {
        exth_rec(&mut ex, &mut nrec, 105, s.as_bytes());
    }
    if !m.date.is_empty() {
        exth_rec(&mut ex, &mut nrec, 106, m.date.as_bytes());
    }
    exth_rec(&mut ex, &mut nrec, 503, m.title.as_bytes());
    if !m.language.is_empty() {
        exth_rec(&mut ex, &mut nrec, 524, m.language.as_bytes());
    }
    exth_rec(&mut ex, &mut nrec, 501, b"EBOK");
    if let Some(c) = book.cover.and_then(|c| recindex.get(&c)) {
        exth_rec(&mut ex, &mut nrec, 201, &((*c - 1) as u32).to_be_bytes());
        exth_rec(&mut ex, &mut nrec, 203, &0u32.to_be_bytes());
    }
    if let Some(t) = thumb {
        exth_rec(&mut ex, &mut nrec, 202, &((t - 1) as u32).to_be_bytes());
    }
    let mut exth = Vec::new();
    exth.extend_from_slice(b"EXTH");
    exth.extend_from_slice(&(ex.len() as u32 + 12).to_be_bytes());
    exth.extend_from_slice(&nrec.to_be_bytes());
    exth.extend_from_slice(&ex);
    let pad = 4 - exth.len() % 4;
    exth.extend(std::iter::repeat_n(0u8, pad));

    // registro 0
    let title = m.title.as_bytes();
    let uid: u32 = {
        let mut h: u32 = 2_166_136_261;
        for b in title.iter().chain(&(text.len() as u32).to_be_bytes()) {
            h = (h ^ *b as u32).wrapping_mul(16_777_619);
        }
        h
    };
    let mut r0: Vec<u8> = Vec::new();
    let put16 = |r: &mut Vec<u8>, v: u32| r.extend_from_slice(&(v as u16).to_be_bytes());
    let put32 = |r: &mut Vec<u8>, v: u32| r.extend_from_slice(&v.to_be_bytes());
    put16(&mut r0, 2); // PalmDOC
    put16(&mut r0, 0);
    put32(&mut r0, text.len() as u32);
    put16(&mut r0, text_count as u32);
    put16(&mut r0, RECORD as u32);
    put16(&mut r0, 0); // sem criptografia
    put16(&mut r0, 0);
    r0.extend_from_slice(b"MOBI");
    put32(&mut r0, 0xE8);
    put32(&mut r0, 2); // livro
    put32(&mut r0, 65001);
    put32(&mut r0, uid);
    put32(&mut r0, 6);
    r0.extend_from_slice(&[0xFF; 8]);
    put32(&mut r0, 0xFFFF_FFFF);
    r0.extend_from_slice(&[0xFF; 28]);
    put32(&mut r0, first_image as u32); // primeiro registro que não é texto
    put32(&mut r0, (16 + 0xE8 + exth.len()) as u32);
    put32(&mut r0, title.len() as u32);
    put32(&mut r0, locale_of(&m.language));
    r0.extend_from_slice(&[0; 8]);
    put32(&mut r0, 6);
    put32(&mut r0, first_image as u32);
    r0.extend_from_slice(&[0; 16]);
    put32(&mut r0, 0x50); // EXTH presente
    r0.extend_from_slice(&[0; 32]);
    put32(&mut r0, 0xFFFF_FFFF);
    put32(&mut r0, 0xFFFF_FFFF);
    put32(&mut r0, 0);
    put32(&mut r0, 0);
    r0.extend_from_slice(&[0; 12]);
    put16(&mut r0, 1);
    put16(&mut r0, if n_images > 0 { (first_image + n_images - 1) as u32 } else { text_count as u32 });
    put32(&mut r0, 1);
    put32(&mut r0, fcis as u32);
    put32(&mut r0, 1);
    put32(&mut r0, flis as u32);
    put32(&mut r0, 1);
    r0.extend_from_slice(&[0; 8]);
    put32(&mut r0, 0xFFFF_FFFF);
    put32(&mut r0, 0);
    put32(&mut r0, 0xFFFF_FFFF);
    put32(&mut r0, 0xFFFF_FFFF);
    put32(&mut r0, 1); // dados extras: bytes multibyte
    put32(&mut r0, 0xFFFF_FFFF); // sem índice
    debug_assert_eq!(r0.len(), 16 + 0xE8);
    r0.extend_from_slice(&exth);
    r0.extend_from_slice(title);
    r0.extend_from_slice(&[0, 0]);
    while r0.len() % 4 != 0 {
        r0.push(0);
    }
    r0.extend_from_slice(&[0; 1024]);

    let mut all: Vec<Vec<u8>> = vec![r0];
    all.extend(records);
    all.extend(images.into_iter().map(|i| i.data));
    all.push(b"FLIS\0\0\0\x08\0\x41\0\0\0\0\0\0\xff\xff\xff\xff\0\x01\0\x03\0\0\0\x03\0\0\0\x01\xff\xff\xff\xff".to_vec());
    let mut fc = b"FCIS\x00\x00\x00\x14\x00\x00\x00\x10\x00\x00\x00\x01\x00\x00\x00\x00".to_vec();
    fc.extend_from_slice(&(text.len() as u32).to_be_bytes());
    fc.extend_from_slice(b"\x00\x00\x00\x00\x00\x00\x00\x20\x00\x00\x00\x08\x00\x01\x00\x01\x00\x00\x00\x00");
    all.push(fc);
    all.push(b"\xe9\x8e\x0d\x0a".to_vec());
    if all.len() > 65_000 {
        return Err("O livro é grande demais para o formato MOBI.".into());
    }

    // cabeçalho PDB
    let mut name: Vec<u8> = m.title.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c as u8 } else { b'_' }).collect();
    name.dedup_by(|a, b| *a == b'_' && *b == b'_');
    name.truncate(31);
    if name.is_empty() {
        name = b"livro".to_vec();
    }
    name.resize(32, 0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0);
    let n = all.len();
    let mut out = Vec::new();
    out.extend_from_slice(&name);
    put16(&mut out, 0);
    put16(&mut out, 0);
    put32(&mut out, now);
    put32(&mut out, now);
    put32(&mut out, 0);
    put32(&mut out, 0);
    put32(&mut out, 0);
    put32(&mut out, 0);
    out.extend_from_slice(b"BOOKMOBI");
    put32(&mut out, (2 * n - 1) as u32);
    put32(&mut out, 0);
    put16(&mut out, n as u32);
    let mut off = 78 + 8 * n + 2;
    for (i, r) in all.iter().enumerate() {
        put32(&mut out, off as u32);
        let uid = (2 * i) as u32;
        out.push(0);
        out.push((uid >> 16) as u8);
        out.push((uid >> 8) as u8);
        out.push(uid as u8);
        off += r.len();
    }
    out.extend_from_slice(&[0, 0]);
    for r in &all {
        out.extend_from_slice(r);
    }
    Ok(out)
}

/// Quantas imagens o MOBI gravado tem (para a conferência).
pub fn count_inline_images(book: &Book) -> usize {
    let mut v = Vec::new();
    for c in &book.chapters {
        html::visit(&c.blocks, &mut |b| {
            if let Block::Para { inl, .. } = b {
                for i in inl {
                    if let Inl::Img { img, .. } = i {
                        v.push(*img);
                    }
                }
            }
        });
    }
    v.sort();
    v.dedup();
    v.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palmdoc_round_trip() {
        let samples: Vec<Vec<u8>> = vec![
            b"<p>Ol\xc3\xa1 mundo, ol\xc3\xa1 mundo, ol\xc3\xa1 mundo!</p>".to_vec(),
            (0..4096u32).map(|i| (i * 7 % 251) as u8).collect(),
            b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa bbbbbb cccc".to_vec(),
            vec![],
        ];
        for s in samples {
            let c = palmdoc_compress(&s);
            let mut d = Vec::new();
            palmdoc_decompress(&c, &mut d, 1 << 20).unwrap();
            assert_eq!(d, s);
        }
    }

    #[test]
    fn trailing_entries() {
        // multibyte: 2 bytes extras + o byte de tamanho
        assert_eq!(trailing_size(b"abc\xa9\x02", 1), 3);
        // entrada TBS de tamanho 3 (codificada "para trás") + multibyte 0
        assert_eq!(trailing_size(b"abcxy\x00\x83", 3), 4);
    }

    #[test]
    fn locales() {
        assert_eq!(language_of(locale_of("pt-BR")), "pt-BR");
        assert_eq!(language_of(locale_of("en")), "en-US");
        assert_eq!(locale_of("pt-BR"), 0x416);
    }
}
