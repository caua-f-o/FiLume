//! Planilhas: lê XLSX, XLS, XLSB, ODS (calamine), CSV e TSV; grava XLSX
//! (rust_xlsxwriter), ODS, CSV, HTML, Markdown e PDF. Valores, datas e, de
//! XLSX para XLSX, as fórmulas. Formatação de células, gráficos e macros não
//! são levados (macros nunca são executadas nem copiadas).

use super::doc::{self, Block, Doc, Span};
use crate::Result;
use std::fmt::Write as _;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Empty,
    Text(String),
    Num(f64),
    Bool(bool),
    /// Número de série do Excel; `kind`: 0 data, 1 data e hora, 2 hora.
    Date(f64, u8),
    Error(String),
}

#[derive(Clone, Debug, Default)]
pub struct Sheet {
    pub name: String,
    pub rows: Vec<Vec<Val>>,
    /// Fórmulas (sem o "="), na mesma grade; só quando a origem é XLSX.
    pub formulas: Vec<Vec<Option<String>>>,
}

impl Sheet {
    pub fn cells(&self) -> usize {
        self.rows.iter().map(|r| r.iter().filter(|v| **v != Val::Empty).count()).sum()
    }
    fn cols(&self) -> usize {
        self.rows.iter().map(|r| r.len()).max().unwrap_or(0)
    }
}

pub struct Book {
    pub sheets: Vec<Sheet>,
    pub notes: Vec<String>,
    /// Veio de um arquivo do Excel/LibreOffice (tem tipos e talvez fórmulas).
    pub from_office: bool,
}

/// Limite de células lidas (proteção contra planilhas gigantes ou forjadas).
const MAX_CELLS: usize = 20_000_000;

// ------------------------------------------------------------------ leitura

pub fn read(path: &Path) -> Result<Book> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let head = {
        use std::io::Read;
        let mut b = [0u8; 8];
        let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut b)).unwrap_or(0);
        b[..n].to_vec()
    };
    let office = head.starts_with(b"PK\x03\x04") || head.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]);
    if !office && matches!(ext.as_str(), "csv" | "tsv" | "txt") {
        return read_csv(path, ext == "tsv");
    }
    read_office(path, ext == "xlsx" || ext == "xlsm")
}

fn read_office(path: &Path, keep_formulas: bool) -> Result<Book> {
    use calamine::{Data, Reader};
    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) > 512 << 20 {
        return Err("A planilha é grande demais para converter (mais de 512 MB).".into());
    }
    let data = std::fs::read(path).map_err(|e| format!("Não foi possível abrir a planilha: {e}"))?;
    let mut wb = calamine::open_workbook_auto_from_rs(std::io::Cursor::new(data)).map_err(|e| {
        let m = e.to_string();
        if m.to_ascii_lowercase().contains("password") || m.to_ascii_lowercase().contains("encrypt") {
            "A planilha está protegida por senha; abra no Excel, tire a senha e tente de novo.".to_string()
        } else {
            format!("A planilha está danificada ou não é de um formato conhecido ({m}).")
        }
    })?;
    let names = wb.sheet_names().to_vec();
    let mut book = Book { sheets: Vec::new(), notes: Vec::new(), from_office: true };
    let mut total = 0usize;
    for name in names {
        let range = match wb.worksheet_range(&name) {
            Ok(r) => r,
            Err(e) => {
                // folhas de gráfico, macros etc.
                book.notes.push(format!("A folha \"{name}\" não tem células e ficou de fora ({e})."));
                continue;
            }
        };
        let (r0, c0) = range.start().unwrap_or((0, 0));
        let (h, w) = range.get_size();
        total += h * w;
        if total > MAX_CELLS {
            return Err("A planilha é grande demais para converter (mais de 20 milhões de células).".into());
        }
        let mut rows: Vec<Vec<Val>> = vec![Vec::new(); r0 as usize];
        for r in range.rows() {
            let mut row = vec![Val::Empty; c0 as usize];
            for d in r {
                row.push(match d {
                    Data::Empty => Val::Empty,
                    Data::String(s) => Val::Text(s.clone()),
                    Data::Int(i) => Val::Num(*i as f64),
                    Data::Float(f) => Val::Num(*f),
                    Data::Bool(b) => Val::Bool(*b),
                    Data::DateTime(dt) => {
                        let v = dt.as_f64();
                        if dt.is_duration() {
                            Val::Num(v)
                        } else {
                            Val::Date(v, if v < 1.0 { 2 } else if v.fract().abs() > 1e-9 { 1 } else { 0 })
                        }
                    }
                    Data::DateTimeIso(s) | Data::DurationIso(s) => Val::Text(s.clone()),
                    Data::Error(e) => Val::Error(format!("{e}")),
                });
            }
            while row.last() == Some(&Val::Empty) {
                row.pop();
            }
            rows.push(row);
        }
        while rows.last().is_some_and(|r| r.is_empty()) {
            rows.pop();
        }
        let mut formulas = Vec::new();
        if keep_formulas {
            if let Ok(fr) = wb.worksheet_formula(&name) {
                let (fr0, fc0) = fr.start().unwrap_or((0, 0));
                formulas = vec![Vec::new(); fr0 as usize];
                for r in fr.rows() {
                    let mut row: Vec<Option<String>> = vec![None; fc0 as usize];
                    row.extend(r.iter().map(|f| if f.trim().is_empty() { None } else { Some(f.clone()) }));
                    formulas.push(row);
                }
            }
        }
        book.sheets.push(Sheet { name, rows, formulas });
    }
    if book.sheets.is_empty() {
        return Err("A planilha não tem nenhuma folha com células.".into());
    }
    Ok(book)
}

/// Separador mais provável entre `;`, `,` e tabulação (fora de aspas).
fn sniff(text: &str) -> char {
    let mut best = (',', 0usize);
    for sep in [';', ',', '\t', '|'] {
        let mut counts = Vec::new();
        for line in text.lines().take(30) {
            let mut q = false;
            let mut n = 0;
            for c in line.chars() {
                if c == '"' {
                    q = !q;
                } else if c == sep && !q {
                    n += 1;
                }
            }
            counts.push(n);
        }
        // separador consistente: aparece em quase todas as linhas
        let lines_with = counts.iter().filter(|&&n| n > 0).count();
        let score = lines_with * 1000 + counts.iter().sum::<usize>().min(999);
        if lines_with > 0 && score > best.1 {
            best = (sep, score);
        }
    }
    best.0
}

/// CSV (RFC 4180): aspas, aspas dobradas e quebras de linha dentro de campos.
pub fn parse_csv(text: &str, sep: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        any = true;
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => quoted = true,
            c if c == sep => row.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                any = false;
            }
            c => field.push(c),
        }
    }
    if any {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// Data no formato dd/mm/aaaa → número de série do Excel.
fn parse_date(s: &str) -> Option<f64> {
    let p: Vec<&str> = s.split('/').collect();
    if p.len() != 3 || p[2].len() != 4 || p[0].is_empty() || p[0].len() > 2 || p[1].is_empty() || p[1].len() > 2 {
        return None;
    }
    let (d, m, y): (u32, u32, i32) = (p[0].parse().ok()?, p[1].parse().ok()?, p[2].parse().ok()?);
    if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) || !(1900..=9999).contains(&y) {
        return None;
    }
    Some((days_from_civil(y, m, d) - days_from_civil(1899, 12, 30)) as f64)
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

pub fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y } as i64;
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((if m <= 2 { y + 1 } else { y }) as i32, m, d)
}

/// Série do Excel → (ano, mês, dia, h, min, s).
pub fn serial_parts(v: f64) -> (i32, u32, u32, u32, u32, u32) {
    let days = v.floor() as i64;
    let secs = ((v - v.floor()) * 86400.0).round() as i64;
    let (days, secs) = if secs >= 86400 { (days + 1, secs - 86400) } else { (days, secs) };
    let (y, m, d) = civil_from_days(days + days_from_civil(1899, 12, 30));
    (y, m, d, (secs / 3600) as u32, (secs / 60 % 60) as u32, (secs % 60) as u32)
}

/// Valor de um campo de texto (CSV): número, data ou texto. Zeros à esquerda,
/// "+" e números longos (CPF, CEP, telefone, cartões) ficam como texto.
fn typed(s: &str, decimal_comma: bool) -> Val {
    let t = s.trim();
    if t.is_empty() {
        return Val::Empty;
    }
    if let Some(d) = parse_date(t) {
        return Val::Date(d, 0);
    }
    let digits = t.chars().filter(|c| c.is_ascii_digit()).count();
    let lead_zero = t.len() > 1 && t.starts_with('0') && !t.starts_with("0,") && !t.starts_with("0.");
    if digits == 0 || digits > 15 || lead_zero || t.starts_with('+') || t.ends_with(['.', ',']) {
        return Val::Text(s.to_string());
    }
    let norm = if decimal_comma {
        // 1.234,56 → 1234.56 (ponto só como milhar: grupos de 3)
        let (int, frac) = t.split_once(',').unwrap_or((t, ""));
        let groups: Vec<&str> = int.trim_start_matches('-').split('.').collect();
        if groups.len() > 1 && (groups[0].is_empty() || groups[0].len() > 3 || groups[1..].iter().any(|g| g.len() != 3)) {
            return Val::Text(s.to_string());
        }
        let int = int.replace('.', "");
        if frac.is_empty() {
            int
        } else {
            format!("{int}.{frac}")
        }
    } else {
        if t.contains(',') {
            return Val::Text(s.to_string());
        }
        t.to_string()
    };
    match norm.parse::<f64>() {
        Ok(v) if v.is_finite() && norm.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | 'e' | 'E')) => Val::Num(v),
        _ => Val::Text(s.to_string()),
    }
}

fn read_csv(path: &Path, tsv: bool) -> Result<Book> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > 512 << 20 {
        return Err("O CSV é grande demais para converter (mais de 512 MB).".into());
    }
    let data = std::fs::read(path).map_err(|e| format!("Não foi possível ler o CSV: {e}"))?;
    let text = super::exec::decode_text(&data);
    let sep = if tsv { '\t' } else { sniff(&text) };
    let grid = parse_csv(&text, sep);
    let cells: usize = grid.iter().map(|r| r.len()).sum();
    if cells > MAX_CELLS {
        return Err("O CSV é grande demais para converter (mais de 20 milhões de células).".into());
    }
    // vírgula decimal quando o separador não é a vírgula (padrão brasileiro)
    let comma = sep != ',';
    let mut rows: Vec<Vec<Val>> = grid.iter().map(|r| r.iter().map(|f| typed(f, comma)).collect()).collect();
    for r in &mut rows {
        while r.last() == Some(&Val::Empty) {
            r.pop();
        }
    }
    while rows.last().is_some_and(|r| r.is_empty()) {
        rows.pop();
    }
    if rows.is_empty() {
        return Err("O CSV está vazio.".into());
    }
    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Planilha1".into());
    let sep_name = match sep {
        ';' => "ponto e vírgula",
        '\t' => "tabulação",
        '|' => "barra vertical",
        _ => "vírgula",
    };
    Ok(Book {
        sheets: vec![Sheet { name, rows, formulas: Vec::new() }],
        notes: vec![format!("CSV lido com separador {sep_name}; números, datas (dd/mm/aaaa) reconhecidos, códigos com zero à esquerda mantidos como texto.")],
        from_office: false,
    })
}

// ------------------------------------------------------------------ valores como texto

/// Número em português (vírgula decimal, sem separador de milhar).
pub fn num_pt(v: f64) -> String {
    if !v.is_finite() {
        return v.to_string();
    }
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let mag = if v.abs() >= 1.0 { v.abs().log10().floor() as i32 + 1 } else { 0 };
    let prec = (15 - mag).clamp(0, 15) as usize;
    let s = format!("{v:.prec$}");
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    s.replace('.', ",")
}

pub fn date_pt(v: f64, kind: u8) -> String {
    let (y, m, d, h, mi, s) = serial_parts(v);
    match kind {
        2 => format!("{h:02}:{mi:02}:{s:02}"),
        1 if s == 0 => format!("{d:02}/{m:02}/{y:04} {h:02}:{mi:02}"),
        1 => format!("{d:02}/{m:02}/{y:04} {h:02}:{mi:02}:{s:02}"),
        _ => format!("{d:02}/{m:02}/{y:04}"),
    }
}

pub fn display(v: &Val) -> String {
    match v {
        Val::Empty => String::new(),
        Val::Text(s) | Val::Error(s) => s.clone(),
        Val::Num(n) => num_pt(*n),
        Val::Bool(b) => if *b { "VERDADEIRO" } else { "FALSO" }.into(),
        Val::Date(d, k) => date_pt(*d, *k),
    }
}

// ------------------------------------------------------------------ escrita

fn sheet_name(name: &str, used: &mut Vec<String>) -> String {
    let mut n: String = name.chars().map(|c| if "[]:*?/\\".contains(c) { '_' } else { c }).collect();
    n = n.trim_matches('\'').trim().chars().take(31).collect();
    if n.is_empty() {
        n = "Planilha".into();
    }
    let base = n.clone();
    let mut k = 2;
    while used.iter().any(|u| u.eq_ignore_ascii_case(&n)) {
        let suf = format!(" ({k})");
        n = base.chars().take(31 - suf.chars().count()).collect::<String>() + &suf;
        k += 1;
    }
    used.push(n.clone());
    n
}

pub fn to_xlsx(book: &Book) -> Result<(Vec<u8>, Vec<String>)> {
    use rust_xlsxwriter::{Format, Formula, Workbook};
    let err = |e: rust_xlsxwriter::XlsxError| format!("Falha ao gravar o XLSX: {e}");
    let mut wb = Workbook::new();
    let fmts = [Format::new().set_num_format("dd/mm/yyyy"), Format::new().set_num_format("dd/mm/yyyy hh:mm"), Format::new().set_num_format("hh:mm:ss")];
    let mut used = Vec::new();
    let mut notes = Vec::new();
    let mut cut = 0usize;
    let mut kept_formulas = 0usize;
    for sh in &book.sheets {
        let ws = wb.add_worksheet();
        ws.set_name(sheet_name(&sh.name, &mut used)).map_err(err)?;
        for (r, row) in sh.rows.iter().enumerate() {
            if r >= 1_048_576 {
                cut += 1;
                break;
            }
            for (c, v) in row.iter().enumerate() {
                if c >= 16_384 {
                    cut += 1;
                    break;
                }
                let (r32, c16) = (r as u32, c as u16);
                if let Some(Some(f)) = sh.formulas.get(r).and_then(|fr| fr.get(c)) {
                    let mut formula = Formula::new(format!("={}", f.trim_start_matches('=')));
                    let result = match v {
                        Val::Num(n) | Val::Date(n, _) => n.to_string(),
                        Val::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
                        other => display(other),
                    };
                    formula = formula.set_result(result);
                    ws.write_formula(r32, c16, formula).map_err(err)?;
                    kept_formulas += 1;
                    continue;
                }
                match v {
                    Val::Empty => {}
                    Val::Text(s) | Val::Error(s) => {
                        let s: String = s.chars().take(32_767).collect();
                        ws.write_string(r32, c16, s).map_err(err)?;
                    }
                    Val::Num(n) => {
                        ws.write_number(r32, c16, *n).map_err(err)?;
                    }
                    Val::Bool(b) => {
                        ws.write_boolean(r32, c16, *b).map_err(err)?;
                    }
                    Val::Date(d, k) => {
                        ws.write_number_with_format(r32, c16, *d, &fmts[(*k).min(2) as usize]).map_err(err)?;
                    }
                }
            }
        }
        if sh.cells() < 200_000 {
            ws.autofit();
        }
    }
    if kept_formulas > 0 {
        notes.push(format!("{kept_formulas} fórmula(s) mantidas."));
    }
    if cut > 0 {
        notes.push("Parte da planilha passou do limite do Excel (1.048.576 linhas × 16.384 colunas) e ficou de fora.".into());
    }
    Ok((wb.save_to_buffer().map_err(err)?, notes))
}

fn ods_cell(v: &Val, out: &mut String) {
    let text = |s: &str, out: &mut String| {
        for l in s.split('\n') {
            let _ = write!(out, "<text:p>{}</text:p>", doc::xml_escape(l));
        }
    };
    match v {
        Val::Empty => out.push_str("<table:table-cell/>"),
        Val::Text(s) | Val::Error(s) => {
            out.push_str("<table:table-cell office:value-type=\"string\">");
            text(s, out);
            out.push_str("</table:table-cell>");
        }
        Val::Num(n) => {
            let _ = write!(out, "<table:table-cell office:value-type=\"float\" office:value=\"{n}\"><text:p>{}</text:p></table:table-cell>", num_pt(*n));
        }
        Val::Bool(b) => {
            let _ = write!(out, "<table:table-cell office:value-type=\"boolean\" office:boolean-value=\"{b}\"><text:p>{}</text:p></table:table-cell>", display(v));
        }
        Val::Date(d, k) => {
            let (y, m, dd, h, mi, s) = serial_parts(*d);
            if *k == 2 {
                let _ = write!(out, "<table:table-cell table:style-name=\"ce3\" office:value-type=\"time\" office:time-value=\"PT{h:02}H{mi:02}M{s:02}S\"><text:p>{}</text:p></table:table-cell>", display(v));
            } else {
                let _ = write!(
                    out,
                    "<table:table-cell table:style-name=\"ce{}\" office:value-type=\"date\" office:date-value=\"{y:04}-{m:02}-{dd:02}T{h:02}:{mi:02}:{s:02}\"><text:p>{}</text:p></table:table-cell>",
                    k + 1,
                    display(v)
                );
            }
        }
    }
}

/// Planilha OpenDocument (.ods), gravada direto (LibreOffice, Google Planilhas).
pub fn to_ods(book: &Book) -> Result<(Vec<u8>, Vec<String>)> {
    let mut c = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" xmlns:number=\"urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0\" xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" office:version=\"1.2\">");
    c.push_str("<office:automatic-styles>");
    c.push_str("<number:date-style style:name=\"N1\"><number:day number:style=\"long\"/><number:text>/</number:text><number:month number:style=\"long\"/><number:text>/</number:text><number:year number:style=\"long\"/></number:date-style>");
    c.push_str("<number:date-style style:name=\"N2\"><number:day number:style=\"long\"/><number:text>/</number:text><number:month number:style=\"long\"/><number:text>/</number:text><number:year number:style=\"long\"/><number:text> </number:text><number:hours number:style=\"long\"/><number:text>:</number:text><number:minutes number:style=\"long\"/></number:date-style>");
    c.push_str("<number:time-style style:name=\"N3\"><number:hours number:style=\"long\"/><number:text>:</number:text><number:minutes number:style=\"long\"/><number:text>:</number:text><number:seconds number:style=\"long\"/></number:time-style>");
    for i in 1..=3 {
        let _ = write!(c, "<style:style style:name=\"ce{i}\" style:family=\"table-cell\" style:parent-style-name=\"Default\" style:data-style-name=\"N{i}\"/>");
    }
    c.push_str("</office:automatic-styles><office:body><office:spreadsheet>");
    let mut used = Vec::new();
    let mut had_formulas = false;
    for sh in &book.sheets {
        had_formulas |= sh.formulas.iter().any(|r| r.iter().any(|f| f.is_some()));
        let _ = write!(c, "<table:table table:name=\"{}\">", doc::xml_escape(&sheet_name(&sh.name, &mut used)));
        let _ = write!(c, "<table:table-column table:number-columns-repeated=\"{}\"/>", sh.cols().max(1));
        for row in &sh.rows {
            c.push_str("<table:table-row>");
            if row.is_empty() {
                c.push_str("<table:table-cell/>");
            }
            let mut i = 0;
            while i < row.len() {
                if row[i] == Val::Empty {
                    let n = row[i..].iter().take_while(|v| **v == Val::Empty).count();
                    let _ = write!(c, "<table:table-cell table:number-columns-repeated=\"{n}\"/>");
                    i += n;
                } else {
                    ods_cell(&row[i], &mut c);
                    i += 1;
                }
            }
            c.push_str("</table:table-row>");
        }
        c.push_str("</table:table>");
    }
    c.push_str("</office:spreadsheet></office:body></office:document-content>");
    let manifest = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<manifest:manifest xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\" manifest:version=\"1.2\"><manifest:file-entry manifest:full-path=\"/\" manifest:version=\"1.2\" manifest:media-type=\"application/vnd.oasis.opendocument.spreadsheet\"/><manifest:file-entry manifest:full-path=\"content.xml\" manifest:media-type=\"text/xml\"/></manifest:manifest>";
    let data = doc::zip_files(
        &[("content.xml", c.as_bytes()), ("META-INF/manifest.xml", manifest.as_bytes())],
        Some(("mimetype", b"application/vnd.oasis.opendocument.spreadsheet")),
    )?;
    let mut notes = Vec::new();
    if had_formulas {
        notes.push("As fórmulas foram gravadas como valores (resultado calculado).".into());
    }
    Ok((data, notes))
}

/// CSV no padrão do Excel em português: separador ";", vírgula decimal, UTF-8 com BOM.
pub fn to_csv(sh: &Sheet) -> Vec<u8> {
    let mut s = String::from("\u{FEFF}");
    for row in &sh.rows {
        let cells: Vec<String> = row
            .iter()
            .map(|v| {
                let t = display(v);
                if t.contains([';', '"', '\n', '\r']) || t.starts_with(' ') || t.ends_with(' ') {
                    format!("\"{}\"", t.replace('"', "\"\""))
                } else {
                    t
                }
            })
            .collect();
        s += &cells.join(";");
        s += "\r\n";
    }
    s.into_bytes()
}

/// Planilha como documento (HTML, Markdown, PDF): uma tabela por folha.
pub fn to_doc(book: &Book, title: &str, max_cells: usize) -> (Doc, usize) {
    let mut d = Doc { title: title.to_string(), ..Default::default() };
    let mut budget = max_cells;
    let mut dropped = 0usize;
    for (i, sh) in book.sheets.iter().enumerate() {
        if book.sheets.len() > 1 {
            if i > 0 {
                d.blocks.push(Block::PageBreak);
            }
            d.blocks.push(Block::Heading(2, vec![Span::plain(&sh.name)]));
        }
        let ncol = sh.cols();
        let mut rows = Vec::new();
        for (r, row) in sh.rows.iter().enumerate() {
            if budget < ncol.max(1) {
                dropped += sh.rows.len() - r;
                break;
            }
            budget -= ncol.max(1);
            rows.push((0..ncol).map(|c| row.get(c).map(|v| vec![Span::plain(&display(v))]).unwrap_or_default()).collect::<Vec<_>>());
        }
        if rows.is_empty() {
            continue;
        }
        // cabeçalho: primeira linha só com texto e alguma linha depois com número
        let header = sh.rows.first().is_some_and(|r| r.iter().all(|v| matches!(v, Val::Text(_) | Val::Empty)) && r.iter().any(|v| matches!(v, Val::Text(_))))
            && sh.rows.iter().skip(1).any(|r| r.iter().any(|v| matches!(v, Val::Num(_) | Val::Date(..))));
        d.blocks.push(Block::Table { rows, header });
    }
    (d, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_typing() {
        assert_eq!(sniff("a;b;c\n1;2;3\n"), ';');
        assert_eq!(sniff("a,b\n\"x,y\",2\n"), ',');
        let g = parse_csv("a;\"b;\"\"c\"\"\nd\"\r\n1;2", ';');
        assert_eq!(g, vec![vec!["a".to_string(), "b;\"c\"\nd".into()], vec!["1".into(), "2".into()]]);
        assert_eq!(typed("1.234,56", true), Val::Num(1234.56));
        assert_eq!(typed("3,5", true), Val::Num(3.5));
        assert_eq!(typed("0012", true), Val::Text("0012".into()));
        assert_eq!(typed("12345678901234567", false), Val::Text("12345678901234567".into()));
        assert_eq!(typed("+55 11", false), Val::Text("+55 11".into()));
        assert_eq!(typed("3.5", false), Val::Num(3.5));
        assert_eq!(typed("1.5", true), Val::Text("1.5".into()));
        assert!(matches!(typed("31/01/2024", true), Val::Date(_, 0)));
        assert_eq!(typed("31/02/2024", true), Val::Text("31/02/2024".into()));
        assert_eq!(date_pt(parse_date("29/02/2024").unwrap(), 0), "29/02/2024");
        assert_eq!(date_pt(45322.5, 1), "31/01/2024 12:00");
        assert_eq!(num_pt(0.1 + 0.2), "0,3");
        assert_eq!(num_pt(-1234.5), "-1234,5");
    }

    #[test]
    fn xlsx_and_ods_roundtrip() {
        use calamine::{Data, Reader};
        let book = Book {
            sheets: vec![
                Sheet {
                    name: "Vendas/2024".into(),
                    rows: vec![
                        vec![Val::Text("Item".into()), Val::Text("Valor".into()), Val::Text("Dia".into())],
                        vec![Val::Text("Café".into()), Val::Num(12.5), Val::Date(45322.0, 0)],
                        vec![Val::Empty, Val::Num(3.0), Val::Bool(true)],
                    ],
                    formulas: vec![vec![], vec![], vec![None, Some("B2/4+0.875".into())]],
                },
                Sheet { name: "B".into(), rows: vec![vec![Val::Text("x\ny".into())]], formulas: vec![] },
            ],
            notes: vec![],
            from_office: true,
        };
        for (ext, data) in [("xlsx", to_xlsx(&book).unwrap().0), ("ods", to_ods(&book).unwrap().0)] {
            let mut wb = calamine::open_workbook_auto_from_rs(std::io::Cursor::new(data)).unwrap_or_else(|e| panic!("{ext}: {e}"));
            assert_eq!(wb.sheet_names(), vec!["Vendas_2024".to_string(), "B".into()], "{ext}");
            let r = wb.worksheet_range("Vendas_2024").unwrap();
            assert_eq!(r.get_value((1, 0)), Some(&Data::String("Café".into())), "{ext}");
            assert_eq!(r.get_value((1, 1)), Some(&Data::Float(12.5)), "{ext}");
            assert!(matches!(r.get_value((1, 2)), Some(Data::DateTime(_)) | Some(Data::DateTimeIso(_))), "{ext}: {:?}", r.get_value((1, 2)));
            assert_eq!(r.get_value((2, 2)), Some(&Data::Bool(true)), "{ext}");
            if ext == "xlsx" {
                let f = wb.worksheet_formula("Vendas_2024").unwrap();
                assert_eq!(f.get_value((2, 1)).map(|s| s.as_str()), Some("B2/4+0.875"));
            }
        }
        let csv = String::from_utf8(to_csv(&book.sheets[0])).unwrap();
        assert_eq!(csv, "\u{FEFF}Item;Valor;Dia\r\nCafé;12,5;31/01/2024\r\n;3;VERDADEIRO\r\n");
    }
}
