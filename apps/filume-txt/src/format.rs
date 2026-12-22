//! Formatar e compactar JSON e XML. Só mexe em espaços e quebras: a ordem, os
//! números e os textos saem como entraram, e isso é conferido no fim.

/// Linha (de 1) e o que houve.
#[derive(Debug, PartialEq)]
pub struct Bad {
    pub at: usize,
    pub why: &'static str,
}

fn bad<T>(at: usize, why: &'static str) -> Result<T, Bad> {
    Err(Bad { at, why })
}

/// `unit`: um recuo; `None` compacta. Quebras saem como `\n`. O erro traz a
/// posição em bytes.
pub fn json(s: &str, unit: Option<&str>) -> Result<String, Bad> {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 4);
    // o que já apareceu dentro de cada nível
    #[derive(Clone, Copy, PartialEq)]
    enum At {
        /// Espera um valor (depois de vírgula, dois-pontos ou no começo).
        Value,
        /// Acabou de abrir: valor, chave ou fechamento.
        Open,
        /// Espera uma chave (depois de vírgula em objeto).
        Key,
        Colon,
        /// Depois de um valor: vírgula, fechamento ou fim.
        After,
    }
    let mut stack: Vec<(u8, usize)> = Vec::new();
    let mut at = At::Value;
    let mut i = 0;
    let mut docs = 0;
    // o que o último comentário pede antes do que vier: nada, espaço ou linha
    let gap = std::cell::Cell::new(0u8);
    let line = |out: &mut String, depth: usize| {
        gap.set(0);
        if let Some(u) = unit {
            out.push('\n');
            for _ in 0..depth {
                out.push_str(u);
            }
        }
    };
    let need = |out: &mut String, depth: usize| match gap.replace(0) {
        0 => {}
        1 => out.push(' '),
        _ => line(out, depth),
    };
    while i < b.len() {
        let c = b[i];
        if matches!(c, b' ' | b'\t' | b'\n' | b'\r') {
            i += 1;
            continue;
        }
        if c == b'/' {
            let n = match b.get(i + 1) {
                Some(b'/') => s[i..].find(['\n', '\r']).unwrap_or(s.len() - i),
                Some(b'*') => match s[i + 2..].find("*/") {
                    Some(n) => n + 4,
                    None => return bad(i, "comentário sem fim"),
                },
                _ => return bad(i, "barra fora do lugar"),
            };
            if unit.is_none() {
                return bad(i, "compactar perderia este comentário");
            }
            // na mesma linha do que veio antes, continua nela
            let same = !s[..i].rsplit(['\n', '\r']).next().unwrap_or("").trim().is_empty();
            if !out.is_empty() {
                if same && gap.get() < 2 {
                    gap.set(0);
                    out.push(' ');
                } else {
                    line(&mut out, stack.len());
                }
            }
            out.push_str(s[i..i + n].trim_end());
            gap.set(if b[i + 1] == b'/' || stack.is_empty() && !same { 2 } else { 1 });
            i += n;
            continue;
        }
        let object = stack.last().is_some_and(|x| x.0 == b'{');
        if c == b'}' || c == b']' {
            let Some((o, _)) = stack.last().copied() else { return bad(i, "fechamento sem abertura") };
            if (o == b'{') != (c == b'}') {
                return bad(i, if o == b'{' { "esperava }" } else { "esperava ]" });
            }
            if !matches!(at, At::Open | At::After) {
                return bad(i, if at == At::Colon { "falta : e o valor" } else { "falta um valor antes deste fechamento" });
            }
            stack.pop();
            if at == At::After || gap.get() > 0 {
                line(&mut out, stack.len());
            }
            out.push(c as char);
            at = At::After;
            i += 1;
            continue;
        }
        match at {
            At::Colon => {
                if c != b':' {
                    return bad(i, "falta : depois do nome");
                }
                if gap.get() == 2 {
                    need(&mut out, stack.len());
                }
                gap.set(0);
                out.push_str(if unit.is_some() { ": " } else { ":" });
                at = At::Value;
                i += 1;
                continue;
            }
            At::After if stack.is_empty() => {
                // vários valores soltos (JSON Lines)
                gap.set(0);
                out.push('\n');
                docs += 1;
                at = At::Value;
                continue;
            }
            At::After => {
                if c != b',' {
                    return bad(i, "falta uma vírgula antes daqui");
                }
                if gap.get() == 2 {
                    need(&mut out, stack.len());
                }
                gap.set(0);
                out.push(',');
                at = if object { At::Key } else { At::Value };
                i += 1;
                continue;
            }
            _ => {}
        }
        let key = object && matches!(at, At::Open | At::Key);
        // só a abertura e os itens de lista e as chaves começam linha
        if !stack.is_empty() && (key || !object) {
            line(&mut out, stack.len());
        } else {
            need(&mut out, stack.len());
        }
        if key && c != b'"' {
            return bad(i, "o nome precisa estar entre aspas duplas");
        }
        match c {
            b'{' | b'[' => {
                stack.push((c, i));
                out.push(c as char);
                at = At::Open;
                i += 1;
                continue;
            }
            b'"' => {
                let a = i;
                i += 1;
                loop {
                    match b.get(i) {
                        None | Some(b'\n' | b'\r') => return bad(a, "texto sem aspas no fim"),
                        Some(b'"') => break,
                        Some(b'\\') => i += 1 + b.get(i + 1).is_some_and(|c| *c < 0x80 && !matches!(c, b'\n' | b'\r')) as usize,
                        Some(_) => i += 1,
                    }
                }
                i += 1;
                out.push_str(&s[a..i]);
            }
            b',' => return bad(i, "vírgula sem valor antes"),
            _ => {
                let a = i;
                while i < b.len() && !matches!(b[i], b' ' | b'\t' | b'\n' | b'\r' | b',' | b':' | b'}' | b']' | b'{' | b'[' | b'"' | b'/') {
                    i += 1;
                }
                let w = &s[a..i];
                if !matches!(w, "true" | "false" | "null") && !number(w) {
                    return bad(a, "valor desconhecido");
                }
                out.push_str(w);
            }
        }
        at = if key { At::Colon } else { At::After };
    }
    if let Some((c, p)) = stack.last() {
        return bad(*p, if *c == b'{' { "esta { não foi fechada" } else { "este [ não foi fechado" });
    }
    if at != At::After && docs == 0 {
        return bad(0, "não há nenhum valor");
    }
    finish(s, out)
}

fn number(w: &str) -> bool {
    let b = w.strip_prefix('-').unwrap_or(w).as_bytes();
    let digits = |b: &[u8]| b.iter().take_while(|c| c.is_ascii_digit()).count();
    let n = digits(b);
    if n == 0 || n > 1 && b[0] == b'0' {
        return false;
    }
    let mut r = &b[n..];
    if let Some(x) = r.strip_prefix(b".") {
        let n = digits(x);
        if n == 0 {
            return false;
        }
        r = &x[n..];
    }
    if let Some(x) = r.strip_prefix(b"e").or(r.strip_prefix(b"E")) {
        let x = x.strip_prefix(b"+").or(x.strip_prefix(b"-")).unwrap_or(x);
        let n = digits(x);
        return n > 0 && n == x.len();
    }
    r.is_empty()
}

/// Última conferência: tirando os espaços, nada pode ter mudado.
fn finish(old: &str, mut out: String) -> Result<String, Bad> {
    let ink = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<Vec<_>>();
    if ink(old) != ink(&out) {
        return bad(0, "o resultado não conferiu com o original; nada foi mudado");
    }
    if old.ends_with(['\n', '\r']) && !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

#[derive(Debug)]
struct Node<'a> {
    kind: Kind,
    raw: &'a str,
    /// Índice da marca que fecha (só para `Open`).
    end: usize,
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Kind {
    Open,
    Close,
    /// Sozinha, comentário, instrução ou DOCTYPE.
    Alone,
    Text,
    Raw,
}

/// Como `json`. Um elemento com texto solto entre as marcas sai como está:
/// ali os espaços fazem parte do conteúdo.
pub fn xml(s: &str, unit: Option<&str>) -> Result<String, Bad> {
    let mut v: Vec<Node> = Vec::new();
    let mut open: Vec<(usize, &str, usize)> = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let r = &s[i..];
        let (kind, n) = if !r.starts_with('<') {
            (Kind::Text, r.find('<').unwrap_or(r.len()))
        } else {
            let until = |end: &str, why| r.find(end).map(|n| n + end.len()).ok_or(Bad { at: i, why });
            if r.starts_with("<!--") {
                (Kind::Alone, r[4..].find("-->").map(|n| n + 7).ok_or(Bad { at: i, why: "comentário sem fim" })?)
            } else if r.starts_with("<![CDATA[") {
                (Kind::Raw, until("]]>", "CDATA sem fim")?)
            } else if r.starts_with("<?") {
                (Kind::Alone, until("?>", "instrução sem fim")?)
            } else {
                // fim da marca, fora de aspas (e dos colchetes do DOCTYPE)
                let (mut q, mut depth, mut n) = (None, 0, None);
                for (k, c) in r.char_indices().skip(1) {
                    match (q, c) {
                        (Some(x), c) if x == c => q = None,
                        (Some(_), _) => {}
                        (None, '"' | '\'') => q = Some(c),
                        (None, '[') if r.starts_with("<!") => depth += 1,
                        (None, ']') if r.starts_with("<!") => depth -= 1,
                        (None, '>') if depth <= 0 => {
                            n = Some(k + 1);
                            break;
                        }
                        (None, '<') if !r.starts_with("<!") => break,
                        _ => {}
                    }
                }
                let n = n.ok_or(Bad { at: i, why: "marca sem >" })?;
                let k = if r.starts_with("<!") || r[..n].ends_with("/>") { Kind::Alone } else if r.starts_with("</") { Kind::Close } else { Kind::Open };
                (k, n)
            }
        };
        let raw = &r[..n];
        let name = |t: &'static str| raw.strip_prefix(t).unwrap_or("").split(|c: char| c.is_whitespace() || matches!(c, '>' | '/')).next().unwrap_or("");
        match kind {
            Kind::Open => {
                if name("<").is_empty() {
                    return bad(i, "marca sem nome");
                }
                open.push((v.len(), name("<"), i));
            }
            Kind::Close => match open.pop() {
                Some((o, n, _)) if n == name("</") => v[o].end = v.len(),
                Some((_, _, p)) => return bad(p, "esta marca não foi fechada"),
                None => return bad(i, "fechamento sem abertura"),
            },
            Kind::Text if !raw.trim().is_empty() && open.is_empty() => return bad(i + raw.len() - raw.trim_start().len(), "texto fora das marcas"),
            _ => {}
        }
        v.push(Node { kind, raw, end: 0 });
        i += n;
    }
    if let Some((_, _, p)) = open.last() {
        return bad(*p, "esta marca não foi fechada");
    }
    if !v.iter().any(|n| matches!(n.kind, Kind::Open | Kind::Alone)) {
        return bad(0, "não há nenhuma marca");
    }
    // com texto direto dentro, o elemento sai como está
    let mut keep = vec![false; v.len()];
    let mut stack = Vec::new();
    for (k, n) in v.iter().enumerate() {
        match n.kind {
            Kind::Open => {
                keep[k] = n.raw.contains("xml:space") && n.raw.contains("preserve");
                stack.push((k, false));
            }
            Kind::Close => {
                stack.pop();
            }
            Kind::Raw => stack.iter_mut().rev().take(1).for_each(|s| keep[s.0] = true),
            Kind::Text => {
                if let Some(s) = stack.last_mut() {
                    keep[s.0] |= !n.raw.trim().is_empty();
                }
            }
            Kind::Alone => {}
        }
    }
    let mut out = String::with_capacity(s.len() + s.len() / 4);
    let mut depth = 0;
    let mut k = 0;
    let line = |out: &mut String, depth: usize| {
        if let (Some(u), false) = (unit, out.is_empty()) {
            out.push('\n');
            for _ in 0..depth {
                out.push_str(u);
            }
        }
    };
    while k < v.len() {
        let n = &v[k];
        match n.kind {
            Kind::Text => {}
            Kind::Raw => out.push_str(n.raw),
            Kind::Alone => {
                line(&mut out, depth);
                out.push_str(n.raw);
            }
            Kind::Open if keep[k] => {
                line(&mut out, depth);
                v[k..=n.end].iter().for_each(|x| out.push_str(x.raw));
                k = n.end;
            }
            Kind::Open => {
                line(&mut out, depth);
                out.push_str(n.raw);
                // elemento vazio continua numa linha só
                if v[k + 1..n.end].iter().all(|x| x.kind == Kind::Text) {
                    out.push_str(v[n.end].raw);
                    k = n.end;
                } else {
                    depth += 1;
                }
            }
            Kind::Close => {
                depth -= 1;
                line(&mut out, depth);
                out.push_str(n.raw);
            }
        }
        k += 1;
    }
    finish(s, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_pretty_and_compact() {
        let src = "{\"b\":1.50,\"a\":[1,2,{\"x\":\"é \\\" , {\"}],\"v\":{},\"l\":[ ],\"n\":null}";
        let p = json(src, Some("  ")).unwrap();
        assert_eq!(p, "{\n  \"b\": 1.50,\n  \"a\": [\n    1,\n    2,\n    {\n      \"x\": \"é \\\" , {\"\n    }\n  ],\n  \"v\": {},\n  \"l\": [],\n  \"n\": null\n}");
        assert_eq!(json(&p, Some("  ")).unwrap(), p);
        assert_eq!(json(&p, None).unwrap(), src.replace("[ ]", "[]"));
        assert_eq!(json("{\"a\":1}\n{\"a\":2}\n", None).unwrap(), "{\"a\":1}\n{\"a\":2}\n");
        assert_eq!(json(" 12 ", None).unwrap(), "12");
    }

    #[test]
    fn json_comments_stay() {
        let p = json("{ // um\n \"a\": 1, /* dois */\n // três\n \"b\": 2 }", Some("\t")).unwrap();
        assert_eq!(p, "{ // um\n\t\"a\": 1, /* dois */\n\t// três\n\t\"b\": 2\n}");
        assert_eq!(json(&p, Some("\t")).unwrap(), p);
        assert!(json(&p, None).is_err());
        // comentário de linha nunca engole o que vem depois
        for s in ["{\"a\": // x\n 1}", "// x\n1", "[1 // x\n, 2]", "{\"a\" // x\n : 1}", "[// x\n]", "1 // x", "[1, // x\n 2]", "{\"a\":1 // x\n}"] {
            let p = json(s, Some("  ")).unwrap_or_else(|e| panic!("{s:?} {e:?}"));
            for l in p.lines() {
                assert!(!l.contains("// x") || l.trim_end().ends_with("// x"), "{s:?} -> {p:?}");
            }
            assert_eq!(json(&p, Some("  ")).unwrap(), p, "{s:?}");
        }
    }

    #[test]
    fn json_errors_point_to_the_place() {
        for (s, at) in [("{\"a\" 1}", 5), ("{\"a\":1 \"b\":2}", 7), ("[1,]", 3), ("{a:1}", 1), ("[1}", 2), ("[1", 0), ("{\"a\":01}", 5), ("[\"x\n\"]", 1), ("", 0), ("[,1]", 1), ("}", 0), ("{\"a\":}", 5), ("{\"a\":1,}", 7), ("[tru]", 1), ("{\"a\"}", 4)] {
            assert_eq!(json(s, Some(" ")).map_err(|e| e.at), Err(at), "{s}");
        }
    }

    #[test]
    fn deep_json_does_not_overflow() {
        let s = "[".repeat(200_000) + &"]".repeat(200_000);
        assert_eq!(json(&s, None).unwrap(), s);
    }

    #[test]
    fn xml_keeps_text_content() {
        let src = "<?xml version=\"1.0\"?><!DOCTYPE a [<!ENTITY x \"y>\">]><a k='1 > 0'><b/><c>um <i>dois</i> </c><d>\n </d><!-- n --><e><f>x</f><g></g></e><h><![CDATA[ <z> ]]></h></a>\n";
        let p = xml(src, Some("  ")).unwrap();
        assert_eq!(p, "<?xml version=\"1.0\"?>\n<!DOCTYPE a [<!ENTITY x \"y>\">]>\n<a k='1 > 0'>\n  <b/>\n  <c>um <i>dois</i> </c>\n  <d></d>\n  <!-- n -->\n  <e>\n    <f>x</f>\n    <g></g>\n  </e>\n  <h><![CDATA[ <z> ]]></h>\n</a>\n");
        assert_eq!(xml(&p, Some("  ")).unwrap(), p);
        assert_eq!(xml(&p, None).unwrap(), src.replace("<d>\n </d>", "<d></d>"));
        let k = "<a xml:space=\"preserve\"> <b/> </a>";
        assert_eq!(xml(k, Some("  ")).unwrap(), k);
        assert_eq!(xml("<p> a </p>", None).unwrap(), "<p> a </p>");
    }

    #[test]
    fn xml_errors() {
        for (s, at) in [("<a><b></a>", 3), ("<a>", 0), ("</a>", 0), ("<a", 0), ("oi", 0), ("<a/> x", 5), ("", 0), ("<a><!-- </a>", 3)] {
            assert_eq!(xml(s, Some(" ")).map_err(|e| e.at), Err(at), "{s}");
        }
    }
}
