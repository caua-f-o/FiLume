//! Limpeza de documentos do Office antes da conversão.
//!
//! * `accept`: aceita as revisões controladas (o texto apagado some, o
//!   inserido fica) — usado sempre que o destino não sabe mostrar revisões
//!   (TXT, Markdown, HTML, livros), para o texto apagado nunca aparecer;
//! * `strip`: "Remover dados pessoais" — também tira comentários, autores
//!   (do documento, das revisões e dos comentários), empresa e propriedades
//!   personalizadas.
//!
//! Trabalha nos pacotes OOXML (DOCX, PPTX, XLSX e variantes) e OpenDocument
//! (ODT, ODS, ODP e os planos FODT/FODS/FODP), com edição textual do XML:
//! tolerante e sem expandir entidades. Formatos binários antigos (DOC, PPT,
//! XLS, RTF, WPD) passam como estão.

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

const MAX_ENTRY: u64 = 256 << 20;
const MAX_TOTAL: u64 = 1 << 30;
const MAX_FILES: usize = 20_000;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Ooxml,
    Odf,
    FlatOdf,
}

fn kind_of(ext: &str) -> Option<Kind> {
    Some(match ext {
        "docx" | "docm" | "dotx" | "dotm" | "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" | "xlsx" | "xlsm" | "xltx" | "xltm" => Kind::Ooxml,
        "odt" | "ott" | "ods" | "ots" | "odp" | "otp" | "odg" => Kind::Odf,
        "fodt" | "fods" | "fodp" | "fodg" => Kind::FlatOdf,
        _ => return None,
    })
}

/// Esse formato pode ser limpo?
pub fn supported(path: &Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    kind_of(&ext).is_some()
}

/// O que a limpeza fez (para as observações da conversão).
#[derive(Default, Debug)]
pub struct Report {
    pub revisions: usize,
    pub comments: usize,
    pub people: bool,
}

/// Grava em `dir` uma cópia limpa de `input` (mesma extensão) e diz o que
/// mudou. `None`: formato que não sabemos limpar.
pub fn clean_copy(input: &Path, dir: &Path, accept: bool, strip: bool) -> Result<Option<(PathBuf, Report)>> {
    let ext = input.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let Some(kind) = kind_of(&ext) else { return Ok(None) };
    let data = std::fs::read(input).map_err(|e| format!("Não foi possível ler o documento: {e}"))?;
    let mut rep = Report::default();
    let out = match kind {
        Kind::FlatOdf => {
            let text = String::from_utf8(data).map_err(|_| "O documento não está em UTF-8.".to_string())?;
            clean_odf_xml(&text, accept, strip, &mut rep).into_bytes()
        }
        Kind::Odf | Kind::Ooxml => clean_zip(&data, kind, accept, strip, &mut rep)?,
    };
    std::fs::create_dir_all(dir).map_err(|e| format!("Não foi possível preparar a conversão: {e}"))?;
    let path = dir.join(format!("documento.{ext}"));
    std::fs::write(&path, out).map_err(|e| format!("Não foi possível preparar a conversão: {e}"))?;
    Ok(Some((path, rep)))
}

fn clean_zip(data: &[u8], kind: Kind, accept: bool, strip: bool, rep: &mut Report) -> Result<Vec<u8>> {
    let bad = |_| "O documento está danificado (não abre como pacote ZIP).".to_string();
    let mut z = zip::ZipArchive::new(Cursor::new(data)).map_err(bad)?;
    if z.len() > MAX_FILES {
        return Err("O documento tem partes demais.".into());
    }
    let mut parts: Vec<(String, Vec<u8>)> = Vec::with_capacity(z.len());
    let mut total = 0u64;
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(bad)?;
        if f.is_dir() {
            continue;
        }
        let name = f.name().to_string();
        if f.size() > MAX_ENTRY {
            return Err("Uma parte do documento é grande demais.".into());
        }
        total += f.size();
        if total > MAX_TOTAL {
            return Err("O documento se expande demais ao abrir.".into());
        }
        let mut buf = Vec::with_capacity(f.size() as usize);
        (&mut f).take(MAX_ENTRY + 1).read_to_end(&mut buf).map_err(|_| "O documento está danificado.".to_string())?;
        if buf.len() as u64 > MAX_ENTRY {
            return Err("Uma parte do documento é grande demais.".into());
        }
        parts.push((name, buf));
    }
    for (name, buf) in parts.iter_mut() {
        if !name.ends_with(".xml") && !name.ends_with(".rels") {
            continue;
        }
        let Ok(text) = std::str::from_utf8(buf) else { continue };
        let new = match kind {
            Kind::Ooxml => clean_ooxml_part(name, text, accept, strip, rep),
            _ => clean_odf_part(name, text, accept, strip, rep),
        };
        if let Some(n) = new {
            *buf = n.into_bytes();
        }
    }
    let mimetype = parts.iter().position(|(n, _)| n == "mimetype").map(|i| parts.remove(i));
    let refs: Vec<(&str, &[u8])> = parts.iter().map(|(n, d)| (n.as_str(), d.as_slice())).collect();
    super::doc::zip_files(&refs, mimetype.as_ref().map(|(n, d)| (n.as_str(), d.as_slice())))
}

// ------------------------------------------------------------------ OOXML

fn clean_ooxml_part(name: &str, text: &str, accept: bool, strip: bool, rep: &mut Report) -> Option<String> {
    let low = name.to_ascii_lowercase();
    let body = low.starts_with("word/") || low.starts_with("ppt/slides/") || low.starts_with("xl/worksheets/");
    let mut s = text.to_string();
    if (accept || strip) && low.starts_with("word/") {
        let before = count(&s, "w:del") + count(&s, "w:ins") + count(&s, "w:moveFrom") + count(&s, "w:moveTo");
        for t in ["w:del", "w:moveFrom", "w:cellDel", "w:moveFromRangeStart", "w:moveFromRangeEnd", "w:moveToRangeStart", "w:moveToRangeEnd", "w:customXmlDelRangeStart", "w:customXmlDelRangeEnd", "w:customXmlInsRangeStart", "w:customXmlInsRangeEnd"] {
            s = remove_elements(&s, t);
        }
        for t in ["w:rPrChange", "w:pPrChange", "w:sectPrChange", "w:tblPrChange", "w:tblPrExChange", "w:tblGridChange", "w:trPrChange", "w:tcPrChange", "w:numberingChange", "w:cellIns", "w:cellMerge"] {
            s = remove_elements(&s, t);
        }
        for t in ["w:ins", "w:moveTo"] {
            s = unwrap_elements(&s, t);
        }
        rep.revisions += before;
    }
    if strip {
        match low.as_str() {
            "docprops/core.xml" => {
                for t in ["dc:creator", "cp:lastModifiedBy", "cp:lastPrinted"] {
                    s = blank_text(&s, t);
                }
                rep.people = true;
            }
            "docprops/app.xml" => {
                for t in ["Company", "Manager", "HyperlinkBase"] {
                    s = blank_text(&s, t);
                }
            }
            "docprops/custom.xml" => s = empty_root(&s),
            n if n.starts_with("word/comments") || n == "word/people.xml" || n == "ppt/commentauthors.xml" || n == "ppt/authors.xml" || n.starts_with("ppt/comments/") => {
                if n == "word/comments.xml" || n.starts_with("ppt/comments/") {
                    rep.comments += count(&s, "w:comment") + count(&s, "p:cm") + count(&s, "p188:cm");
                }
                s = empty_root(&s);
            }
            // planilhas: a raiz exige <authors> e <commentList>, então só
            // esvaziamos o conteúdo
            n if n.starts_with("xl/comments") => {
                rep.comments += count(&s, "comment");
                s = remove_elements(&s, "comment");
                s = remove_elements(&s, "author");
            }
            n if n.starts_with("xl/threadedcomments/") => {
                rep.comments += count(&s, "threadedComment");
                s = remove_elements(&s, "threadedComment");
            }
            n if n.starts_with("xl/persons/") => {
                s = remove_elements(&s, "person");
                rep.people = true;
            }
            _ if body && low.starts_with("word/") => {
                for t in ["w:commentRangeStart", "w:commentRangeEnd", "w:commentReference"] {
                    s = remove_elements(&s, t);
                }
                // autor e data que sobram em marcações de formatação
                s = drop_attr(&s, "w:author");
            }
            _ => {}
        }
    }
    (s != text).then_some(s)
}

// ------------------------------------------------------------------ OpenDocument

fn clean_odf_part(name: &str, text: &str, accept: bool, strip: bool, rep: &mut Report) -> Option<String> {
    let s = match name {
        "content.xml" | "styles.xml" | "meta.xml" => clean_odf_xml(text, accept, strip, rep),
        _ => return None,
    };
    (s != text).then_some(s)
}

/// Serve para as partes do pacote e para o arquivo plano (FODT...).
fn clean_odf_xml(text: &str, accept: bool, strip: bool, rep: &mut Report) -> String {
    let mut s = text.to_string();
    if accept || strip {
        rep.revisions += count(&s, "text:changed-region");
        // o texto apagado mora dentro de <text:tracked-changes>
        s = remove_elements(&s, "text:tracked-changes");
        for t in ["text:change", "text:change-start", "text:change-end"] {
            s = remove_elements(&s, t);
        }
    }
    if strip {
        rep.comments += count(&s, "office:annotation");
        s = remove_elements(&s, "office:annotation");
        s = remove_elements(&s, "office:annotation-end");
        for t in ["meta:initial-creator", "dc:creator", "meta:printed-by"] {
            s = blank_text(&s, t);
        }
        s = remove_elements(&s, "meta:user-defined");
        rep.people = true;
    }
    s
}

// ------------------------------------------------------------------ edição de XML

/// Posição de `<tag` seguido de espaço, `>` ou `/` (nome exato).
fn find_open(s: &str, tag: &str, from: usize) -> Option<usize> {
    let pat = format!("<{tag}");
    let mut i = from;
    while let Some(p) = s[i..].find(&pat) {
        let at = i + p;
        let next = s.as_bytes().get(at + pat.len()).copied();
        if matches!(next, Some(b' ' | b'>' | b'/' | b'\t' | b'\n' | b'\r')) {
            return Some(at);
        }
        i = at + pat.len();
    }
    None
}

fn count(s: &str, tag: &str) -> usize {
    let mut n = 0;
    let mut i = 0;
    while let Some(p) = find_open(s, tag, i) {
        n += 1;
        i = p + 1;
    }
    n
}

/// Fim da marca de abertura em `at` e se ela se fecha sozinha (`/>`).
fn open_end(s: &str, at: usize) -> Option<(usize, bool)> {
    let b = s.as_bytes();
    let mut q: Option<u8> = None;
    for (k, &c) in b.iter().enumerate().skip(at + 1) {
        match q {
            Some(x) if c == x => q = None,
            Some(_) => {}
            None if c == b'"' || c == b'\'' => q = Some(c),
            None if c == b'>' => return Some((k + 1, k > 0 && b[k - 1] == b'/')),
            None => {}
        }
    }
    None
}

/// Fim do elemento aberto em `at` (depois de `</tag>`), contando aninhados.
fn element_end(s: &str, tag: &str, at: usize) -> Option<(usize, usize, usize)> {
    let (inner_start, selfclose) = open_end(s, at)?;
    if selfclose {
        return Some((inner_start, inner_start, inner_start));
    }
    let close = format!("</{tag}>");
    let mut depth = 1;
    let mut i = inner_start;
    loop {
        let next_close = s[i..].find(&close).map(|p| i + p)?;
        let next_open = find_open(s, tag, i).filter(|&o| o < next_close);
        match next_open {
            Some(o) => {
                let (e, sc) = open_end(s, o)?;
                if !sc {
                    depth += 1;
                }
                i = e;
            }
            None => {
                depth -= 1;
                if depth == 0 {
                    return Some((inner_start, next_close, next_close + close.len()));
                }
                i = next_close + close.len();
            }
        }
    }
}

/// Tira os elementos `tag` inteiros (com o conteúdo).
fn remove_elements(s: &str, tag: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(at) = find_open(s, tag, i) {
        let Some((_, _, end)) = element_end(s, tag, at) else { break };
        out.push_str(&s[i..at]);
        i = end;
    }
    out.push_str(&s[i..]);
    out
}

/// Tira só as marcas de `tag` e mantém o conteúdo.
fn unwrap_elements(s: &str, tag: &str) -> String {
    let mut cur = s.to_string();
    // cada passada desembrulha um nível (de fora para dentro)
    for _ in 0..64 {
        if find_open(&cur, tag, 0).is_none() {
            break;
        }
        let mut out = String::with_capacity(cur.len());
        let mut i = 0;
        while let Some(a) = find_open(&cur, tag, i) {
            let Some((inn, inn_end, e)) = element_end(&cur, tag, a) else { break };
            out.push_str(&cur[i..a]);
            out.push_str(&cur[inn..inn_end]);
            i = e;
        }
        out.push_str(&cur[i..]);
        if out == cur {
            break;
        }
        cur = out;
    }
    cur
}

/// `<tag a="b">texto</tag>` → `<tag a="b"></tag>`.
fn blank_text(s: &str, tag: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(at) = find_open(s, tag, i) {
        let Some((inner, inner_end, end)) = element_end(s, tag, at) else { break };
        out.push_str(&s[i..inner]);
        if inner_end > inner {
            out.push_str(&format!("</{tag}>"));
        }
        i = end;
    }
    out.push_str(&s[i..]);
    out
}

/// Esvazia o elemento raiz, mantendo a declaração e os namespaces.
fn empty_root(s: &str) -> String {
    let mut i = 0;
    // pula <?xml ...?> e comentários
    while let Some(p) = s[i..].find('<').map(|p| i + p) {
        if s[p..].starts_with("<?") || s[p..].starts_with("<!") {
            i = s[p..].find('>').map(|q| p + q + 1).unwrap_or(s.len());
            continue;
        }
        let name_end = s[p + 1..].find(|c: char| c.is_whitespace() || c == '>' || c == '/').map(|q| p + 1 + q).unwrap_or(s.len());
        let name = &s[p + 1..name_end];
        let Some((open, selfclose)) = open_end(s, p) else { return s.to_string() };
        if selfclose {
            return s.to_string();
        }
        return format!("{}</{name}>", &s[..open]);
    }
    s.to_string()
}

/// Apaga o atributo `name="..."` de todas as marcas.
fn drop_attr(s: &str, name: &str) -> String {
    let pat = format!(" {name}=");
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(p) = s[i..].find(&pat).map(|p| i + p) {
        let v = p + pat.len();
        let Some(q) = s.as_bytes().get(v).copied().filter(|c| *c == b'"' || *c == b'\'') else {
            out.push_str(&s[i..v]);
            i = v;
            continue;
        };
        let Some(e) = s[v + 1..].find(q as char).map(|e| v + 1 + e + 1) else { break };
        out.push_str(&s[i..p]);
        i = e;
    }
    out.push_str(&s[i..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docx_revisions_and_comments() {
        let doc = r#"<w:body><w:p><w:r><w:t>A</w:t></w:r><w:del w:id="1" w:author="Fulano"><w:r><w:delText>APAGADO</w:delText></w:r></w:del><w:ins w:id="2" w:author="Fulano"><w:r><w:t>NOVO</w:t></w:r></w:ins><w:commentRangeStart w:id="0"/><w:r><w:t>B</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r></w:p><w:p><w:pPr><w:rPr><w:del w:id="3" w:author="X"/></w:rPr></w:pPr><w:delText>x</w:delText></w:p></w:body>"#;
        let mut rep = Report::default();
        let a = clean_ooxml_part("word/document.xml", doc, true, false, &mut rep).unwrap();
        assert!(!a.contains("APAGADO") && a.contains("NOVO") && !a.contains("<w:ins") && a.contains("commentReference"));
        assert!(a.contains("<w:delText>x</w:delText>"), "delText solto não é w:del: {a}");
        let b = clean_ooxml_part("word/document.xml", doc, true, true, &mut rep).unwrap();
        assert!(!b.contains("comment") && !b.contains("Fulano"), "{b}");
        let core = r#"<?xml version="1.0"?><cp:coreProperties xmlns:cp="x" xmlns:dc="y"><dc:title>T</dc:title><dc:creator>Fulano Secreto</dc:creator><cp:lastModifiedBy>Fulano</cp:lastModifiedBy></cp:coreProperties>"#;
        let c = clean_ooxml_part("docProps/core.xml", core, false, true, &mut rep).unwrap();
        assert!(!c.contains("Fulano") && c.contains("<dc:title>T</dc:title>") && c.contains("<dc:creator></dc:creator>"), "{c}");
        let com = r#"<?xml version="1.0"?><w:comments xmlns:w="w"><w:comment w:id="0" w:author="Fulano"><w:p/></w:comment></w:comments>"#;
        assert_eq!(clean_ooxml_part("word/comments.xml", com, false, true, &mut rep).unwrap(), r#"<?xml version="1.0"?><w:comments xmlns:w="w"></w:comments>"#);
    }

    #[test]
    fn nested_and_odf() {
        assert_eq!(remove_elements("a<x>1<x>2</x>3</x>b<x/>c<xy>k</xy>", "x"), "abc<xy>k</xy>");
        assert_eq!(unwrap_elements("<i a='>'>1<i>2</i>3</i>", "i"), "123");
        let odt = r#"<office:text><text:tracked-changes><text:changed-region text:id="c1"><text:deletion><text:p>SIGILO</text:p></text:deletion></text:changed-region></text:tracked-changes><text:p>Oi <text:change text:change-id="c1"/>fim<office:annotation><dc:creator>F</dc:creator><text:p>NOTA</text:p></office:annotation></text:p></office:text>"#;
        let mut rep = Report::default();
        let a = clean_odf_xml(odt, true, false, &mut rep);
        assert!(!a.contains("SIGILO") && a.contains("NOTA") && rep.revisions == 1);
        let b = clean_odf_xml(odt, true, true, &mut rep);
        assert!(!b.contains("NOTA") && b.contains("Oi fim"), "{b}");
    }
}
