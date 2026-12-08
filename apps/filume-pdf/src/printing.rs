//! Impressão direta pelo FiPDF: opções, intervalo de páginas, montagem das
//! folhas (várias páginas por folha, ajuste, margens) e envio à impressora —
//! spooler do Windows ou IPP pela rede.

use crate::doc::{Page, Source};
use crate::jobs::{Output, Progress};
use filume_core as core;
use filume_core::print::{self as pr, Placed};
use filume_core::{Image, PdfWriter};

pub const PER_SHEET: [u32; 5] = [1, 2, 4, 6, 9];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Auto,
    Portrait,
    Landscape,
}

impl Orientation {
    pub fn key(self) -> &'static str {
        match self {
            Orientation::Auto => "auto",
            Orientation::Portrait => "retrato",
            Orientation::Landscape => "paisagem",
        }
    }
    pub fn from_key(s: &str) -> Orientation {
        match s.trim() {
            "retrato" => Orientation::Portrait,
            "paisagem" => Orientation::Landscape,
            _ => Orientation::Auto,
        }
    }
}

/// Frente e verso: só "sim" ou "não". A borda de virada é escolhida sozinha
/// pela orientação da folha (retrato vira pela borda longa, como um livro;
/// paisagem pela borda curta), então o verso nunca sai de ponta-cabeça.
pub fn duplex_key(on: bool) -> &'static str {
    if on {
        "sim"
    } else {
        "nao"
    }
}
pub fn duplex_from_key(s: &str) -> bool {
    // "borda_longa"/"borda_curta" de perfis antigos contam como "sim"
    !matches!(s.trim(), "" | "nao" | "0")
}

/// Código de frente e verso para o papel enviado em pé (retrato):
/// 0 = um lado, 1 = borda longa, 2 = borda curta.
fn duplex_code(on: bool, landscape_sheet: bool) -> i32 {
    match (on, landscape_sheet) {
        (false, _) => 0,
        (true, false) => 1,
        (true, true) => 2,
    }
}

/// Transformação que a impressora PWG pede para o verso
/// (atributo pwg-raster-document-sheet-back, PWG 5102.4).
fn pwg_back_side(img: Image, sheet_back: &str, tumble: bool) -> Result<Image, String> {
    Ok(match (sheet_back, tumble) {
        ("rotated", false) | ("manual-tumble", true) => img.rotate(2)?,
        ("flipped", false) => img.flip(false)?, // espelha de cima para baixo
        ("flipped", true) => img.flip(true)?,   // espelha da esquerda para a direita
        _ => img,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// Reduz/amplia para caber na área útil.
    Fit,
    /// 100%, centralizado (o que passar é cortado).
    Actual,
    /// Preenche a área (corta as sobras).
    Fill,
}

impl Fit {
    pub fn key(self) -> &'static str {
        match self {
            Fit::Fit => "ajustar",
            Fit::Actual => "real",
            Fit::Fill => "preencher",
        }
    }
    pub fn from_key(s: &str) -> Fit {
        match s.trim() {
            "real" => Fit::Actual,
            "preencher" => Fit::Fill,
            _ => Fit::Fit,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Margins {
    None,
    Narrow,
    Normal,
}

impl Margins {
    pub fn key(self) -> &'static str {
        match self {
            Margins::None => "nenhuma",
            Margins::Narrow => "estreita",
            Margins::Normal => "normal",
        }
    }
    pub fn from_key(s: &str) -> Margins {
        match s.trim() {
            "nenhuma" => Margins::None,
            "normal" => Margins::Normal,
            _ => Margins::Narrow,
        }
    }
    pub fn mm(self) -> f32 {
        match self {
            Margins::None => 0.0,
            Margins::Narrow => 5.0,
            Margins::Normal => 12.7,
        }
    }
}

/// Tudo o que define uma impressão (é o conteúdo de um perfil de impressão).
#[derive(Clone, Debug, PartialEq)]
pub struct PrintOptions {
    /// windows (impressoras instaladas) | ipp (rede, pelo IP)
    pub driver: String,
    pub printer: String,
    pub host: String,
    pub copies: u32,
    pub collate: bool,
    pub orientation: Orientation,
    pub color: bool,
    pub duplex: bool,
    /// Índice em `filume_core::print::PAPERS`.
    pub paper: usize,
    pub fit: Fit,
    pub per_sheet: u32,
    pub margins: Margins,
    pub dpi: u32,
    /// Preferências do driver do Windows (DEVMODE), se o usuário as abriu.
    pub devmode: Vec<u8>,
}

impl Default for PrintOptions {
    fn default() -> Self {
        PrintOptions {
            driver: if cfg!(windows) { "windows".into() } else { "ipp".into() },
            printer: String::new(),
            host: String::new(),
            copies: 1,
            collate: true,
            orientation: Orientation::Auto,
            color: true,
            duplex: false,
            paper: 0,
            fit: Fit::Fit,
            per_sheet: 1,
            margins: Margins::Narrow,
            dpi: 300,
            devmode: Vec::new(),
        }
    }
}

impl PrintOptions {
    pub fn target_label(&self) -> String {
        if self.driver == "ipp" {
            if self.host.trim().is_empty() {
                "Impressora de rede (sem IP)".into()
            } else {
                format!("Rede · {}", self.host.trim())
            }
        } else if self.printer.is_empty() {
            "Impressora padrão do Windows".into()
        } else {
            self.printer.clone()
        }
    }

    pub fn summary(&self) -> String {
        let mut s = format!(
            "{} · {} · {}",
            self.target_label(),
            core::print::PAPERS[self.paper.min(3)].0,
            if self.color { "Colorido" } else { "Tons de cinza" }
        );
        if self.duplex {
            s += " · Frente e verso";
        }
        if self.per_sheet > 1 {
            s += &format!(" · {} por folha", self.per_sheet);
        }
        if self.copies > 1 {
            s += &format!(" · {} cópias", self.copies);
        }
        s
    }

    /// Ajustes do trabalho. A folha sempre vai "em pé" (paisagem já chega
    /// girada), então a borda de virada depende só de `landscape_sheet`.
    fn settings(&self, landscape_sheet: bool) -> pr::Settings {
        pr::Settings {
            copies: self.copies.max(1) as i32,
            collate: self.collate as i32,
            duplex: duplex_code(self.duplex, landscape_sheet),
            color: self.color as i32,
            landscape: 0,
            paper: self.paper.min(3) as i32,
            dpi: self.dpi as i32,
        }
    }
}

/// Interpreta "1-3, 5, 8-" (páginas começam em 1). Devolve índices (base 0).
pub fn parse_range(text: &str, n: usize) -> Result<Vec<usize>, String> {
    let mut out = Vec::new();
    let t = text.trim();
    if t.is_empty() {
        return Err("Informe as páginas, ex.: 1-3, 5".into());
    }
    for part in t.split([',', ';']) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let bad = || format!("Intervalo inválido: \"{part}\"");
        let num = |s: &str| -> Result<usize, String> { s.trim().parse::<usize>().map_err(|_| bad()) };
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => {
                let a = if a.trim().is_empty() { 1 } else { num(a)? };
                let b = if b.trim().is_empty() { n } else { num(b)? };
                (a, b)
            }
            None => {
                let v = num(part)?;
                (v, v)
            }
        };
        if a == 0 || b == 0 || a > n || b > n {
            return Err(format!("O documento tem {n} página(s): \"{part}\" está fora"));
        }
        if a <= b {
            out.extend(a - 1..b);
        } else {
            out.extend((b - 1..a).rev());
        }
    }
    if out.is_empty() {
        return Err("Nenhuma página escolhida".into());
    }
    Ok(out)
}

/// Uma página posicionada na folha (mm, origem no canto superior esquerdo).
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    /// Índice na lista de páginas a imprimir.
    pub page: usize,
    /// Quartos de volta extras (rotação automática).
    pub rot: u8,
    pub dest: [f32; 4],
    pub clip: [f32; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// Tamanho da folha em mm (já na orientação escolhida).
    pub sheet: (f32, f32),
    pub landscape: bool,
    pub sheets: Vec<Vec<Slot>>,
}

/// Monta as folhas. `sizes`: tamanho de cada página em mm (já com a rotação da página).
pub fn plan(sizes: &[(f32, f32)], o: &PrintOptions) -> Plan {
    let (pw, ph) = (core::print::PAPERS[o.paper.min(3)].1, core::print::PAPERS[o.paper.min(3)].2);
    let wide = sizes.iter().filter(|(w, h)| w > h).count();
    let base_landscape = match o.orientation {
        Orientation::Portrait => false,
        Orientation::Landscape => true,
        Orientation::Auto => wide * 2 > sizes.len(),
    };
    let n = if PER_SHEET.contains(&o.per_sheet) { o.per_sheet } else { 1 };
    // 2 e 6 por folha giram a folha (como fazem os drivers)
    let flip = n == 2 || n == 6;
    let landscape = base_landscape ^ flip;
    let (sw, sh) = if landscape { (ph, pw) } else { (pw, ph) };
    let (cols, rows) = match n {
        2 => {
            if landscape {
                (2, 1)
            } else {
                (1, 2)
            }
        }
        4 => (2, 2),
        6 => {
            if landscape {
                (3, 2)
            } else {
                (2, 3)
            }
        }
        9 => (3, 3),
        _ => (1, 1),
    };
    let m = o.margins.mm();
    let gap = if n > 1 { 4.0 } else { 0.0 };
    let (aw, ah) = (sw - 2.0 * m, sh - 2.0 * m);
    let cw = (aw - gap * (cols - 1) as f32) / cols as f32;
    let ch = (ah - gap * (rows - 1) as f32) / rows as f32;
    let mut sheets = Vec::new();
    for chunk_start in (0..sizes.len()).step_by(n as usize) {
        let mut slots = Vec::new();
        for k in 0..n as usize {
            let i = chunk_start + k;
            if i >= sizes.len() {
                break;
            }
            let (col, row) = (k % cols, k / cols);
            let cx = m + col as f32 * (cw + gap);
            let cy = m + row as f32 * (ch + gap);
            let (mut w, mut h) = sizes[i];
            let mut rot = 0u8;
            // rotação automática quando a página "deita" diferente da célula
            if o.orientation == Orientation::Auto && o.fit != Fit::Actual && (w > h * 1.05) != (cw > ch * 1.05) && (w - h).abs() > 1.0 {
                rot = 3;
                std::mem::swap(&mut w, &mut h);
            }
            let s = match o.fit {
                Fit::Fit => (cw / w).min(ch / h),
                Fit::Fill => (cw / w).max(ch / h),
                Fit::Actual => {
                    if n > 1 {
                        (cw / w).min(ch / h).min(1.0)
                    } else {
                        1.0
                    }
                }
            };
            let (dw, dh) = (w * s, h * s);
            slots.push(Slot { page: i, rot, dest: [cx + (cw - dw) / 2.0, cy + (ch - dh) / 2.0, dw, dh], clip: [cx, cy, cw, ch] });
        }
        sheets.push(slots);
    }
    Plan { sheet: (sw, sh), landscape, sheets }
}

/// Tamanho exibido da página em mm (considera a rotação dela).
pub fn page_mm(p: &Page) -> (f32, f32) {
    let (w, h) = p.source.size_pt();
    let (w, h) = ((w / 72.0 * 25.4) as f32, (h / 72.0 * 25.4) as f32);
    if p.rotation % 2 == 1 {
        (h, w)
    } else {
        (w, h)
    }
}

/// Rasteriza e compõe uma folha.
fn render_sheet(pages: &[Page], plan: &Plan, sheet: usize, o: &PrintOptions) -> Result<Image, String> {
    let dpi = o.dpi as f32;
    let px = |mm: f32| (mm / 25.4 * dpi).round() as i32;
    let (w, h) = (px(plan.sheet.0).max(1) as u32, px(plan.sheet.1).max(1) as u32);
    let mut imgs = Vec::new();
    let mut rects = Vec::new();
    for s in &plan.sheets[sheet] {
        let p = &pages[s.page];
        let (pw_mm, _) = page_mm(p);
        let (dw_mm, dh_mm) = (s.dest[2], s.dest[3]);
        // resolução de renderização que dá o tamanho final sem desperdício
        let shown_w = if s.rot % 2 == 1 { dh_mm } else { dw_mm };
        let scale = shown_w / pw_mm.max(1.0);
        let img = match &p.source {
            Source::Pdf { doc, index } => doc.render_dpi(*index, (dpi * scale).clamp(24.0, 1200.0) as f64)?,
            Source::Image { img, .. } => (**img).clone(),
        };
        let turns = (p.rotation + s.rot) % 4;
        let img = if turns != 0 { img.rotate(turns as i32)? } else { img };
        imgs.push(img);
        rects.push((
            [px(s.dest[0]), px(s.dest[1]), px(s.dest[2]).max(1), px(s.dest[3]).max(1)],
            [px(s.clip[0]), px(s.clip[1]), px(s.clip[2]).max(1), px(s.clip[3]).max(1)],
        ));
    }
    let items: Vec<Placed> = imgs.iter().zip(&rects).map(|(img, (d, c))| Placed { img, dest: *d, clip: *c }).collect();
    Ok(pr::compose(w, h, &items, !o.color)?)
}

/// Imprime (em segundo plano). `doc_name` aparece na fila da impressora.
pub fn run(pages: Vec<Page>, o: PrintOptions, doc_name: String, prog: &Progress) -> Result<Output, String> {
    if pages.is_empty() {
        return Err("Nenhuma página para imprimir".into());
    }
    let sizes: Vec<(f32, f32)> = pages.iter().map(page_mm).collect();
    let plan = plan(&sizes, &o);
    let total = plan.sheets.len();
    // Toda folha sai "em pé" (retrato); paisagem é girada 90° (anti-horário).
    // Assim a borda de virada do frente e verso não depende do driver.
    let sheet_img = |i: usize| -> Result<Image, String> {
        let img = render_sheet(&pages, &plan, i, &o)?;
        Ok(if plan.landscape { img.rotate(3)? } else { img })
    };
    let step = |i: usize| prog.set(Some(i as f32 / total as f32), format!("Preparando folha {} de {total}", i + 1));
    if o.driver == "ipp" {
        let host = o.host.trim();
        if host.is_empty() {
            return Err("Informe o IP da impressora de rede".into());
        }
        prog.set(None, "Conectando à impressora…");
        let printer = pr::ipp_probe(host)?;
        let format = printer.best_format().ok_or_else(|| {
            format!(
                "A impressora não aceita nenhum formato que o FiPDF envia (aceita: {}).",
                if printer.formats.is_empty() { "?".into() } else { printer.formats.join(", ") }
            )
        })?;
        let settings = o.settings(plan.landscape);
        match format {
            "image/pwg-raster" => {
                let mut r = pr::Raster::new();
                for i in 0..total {
                    step(i);
                    let mut img = sheet_img(i)?;
                    // verso (folhas pares de cada cópia): a impressora pode pedir giro/espelho
                    if o.duplex && i % 2 == 1 {
                        img = pwg_back_side(img, &printer.sheet_back, plan.landscape)?;
                    }
                    r.add(&img, o.dpi as i32, o.color, settings.duplex);
                }
                prog.set(None, "Enviando para a impressora…");
                pr::ipp_print(&printer.address, &doc_name, format, &settings, &r.bytes())?;
            }
            "image/jpeg" => {
                for i in 0..total {
                    step(i);
                    let tmp = std::env::temp_dir().join(format!("fipdf-print-{}.jpg", crate::doc::next_id()));
                    sheet_img(i)?.save(&tmp, core::ImageFormat::Jpeg, 92)?;
                    let data = std::fs::read(&tmp).map_err(|e| e.to_string());
                    let _ = std::fs::remove_file(&tmp);
                    prog.set(Some((i as f32 + 0.5) / total as f32), format!("Enviando folha {} de {total}", i + 1));
                    pr::ipp_print(&printer.address, &doc_name, format, &settings, &data?)?;
                }
            }
            _ => {
                let mut w = PdfWriter::new()?;
                for i in 0..total {
                    step(i);
                    w.add_image(&sheet_img(i)?, o.dpi as f64, 90, 0)?;
                }
                let tmp = crate::jobs::temp_pdf("imprimir");
                w.save(&tmp)?;
                let data = std::fs::read(&tmp).map_err(|e| e.to_string());
                let _ = std::fs::remove_file(&tmp);
                prog.set(None, "Enviando para a impressora…");
                pr::ipp_print(&printer.address, &doc_name, format, &settings, &data?)?;
            }
        }
        prog.set(Some(1.0), "Concluído");
        return Ok(Output::PrintSent { sheets: total, copies: o.copies, target: printer.model });
    }
    let printer = if o.printer.is_empty() {
        pr::printers().into_iter().find(|p| p.is_default).map(|p| p.name).ok_or("Nenhuma impressora padrão definida no Windows")?
    } else {
        o.printer.clone()
    };
    let mut job = core::perf::timed("abrir trabalho na impressora", || pr::Job::begin(&printer, &doc_name, &o.settings(plan.landscape), &o.devmode))?;
    // Linha de produção: enquanto uma folha é entregue ao spooler, a próxima já
    // está sendo renderizada em outra thread (no máximo uma à frente, para não
    // acumular folhas de 300 dpi na memória).
    let t0 = std::time::Instant::now();
    std::thread::scope(|sc| -> Result<(), String> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<Image, String>>(1);
        sc.spawn(move || {
            for i in 0..total {
                let r = sheet_img(i);
                let failed = r.is_err();
                if tx.send(r).is_err() || failed {
                    return;
                }
            }
        });
        for i in 0..total {
            step(i);
            let img = rx.recv().map_err(|_| "Falha ao preparar a folha".to_string())??;
            job.page(&img)?;
        }
        Ok(())
    })?;
    core::perf::mark(&format!("imprimir {total} folha(s) a {} dpi: {} ms", o.dpi, t0.elapsed().as_millis()));
    prog.set(None, "Concluindo o trabalho…");
    job.finish()?;
    prog.set(Some(1.0), "Concluído");
    Ok(Output::PrintSent { sheets: total, copies: o.copies, target: printer })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("1-3, 5", 6).unwrap(), vec![0, 1, 2, 4]);
        assert_eq!(parse_range("4-", 6).unwrap(), vec![3, 4, 5]);
        assert_eq!(parse_range("-2", 6).unwrap(), vec![0, 1]);
        assert_eq!(parse_range("3-1", 6).unwrap(), vec![2, 1, 0]);
        assert!(parse_range("7", 6).is_err());
        assert!(parse_range("a", 6).is_err());
        assert!(parse_range("", 6).is_err());
    }

    #[test]
    fn layout() {
        let a4 = (210.0, 297.0);
        let land = (297.0, 210.0);
        let o = PrintOptions { margins: Margins::None, ..Default::default() };
        // 1 por folha, retrato: ocupa a folha inteira
        let p = plan(&[a4, a4, a4], &o);
        assert_eq!(p.sheets.len(), 3);
        assert!(!p.landscape);
        let d = p.sheets[0][0].dest;
        assert!((d[2] - 210.0).abs() < 0.01 && (d[3] - 297.0).abs() < 0.01);
        // maioria paisagem → folha paisagem, página retrato é girada
        let p = plan(&[land, land, a4], &o);
        assert!(p.landscape);
        assert_eq!(p.sheets[2][0].rot, 3);
        // 2 por folha: folha deitada, duas células lado a lado
        let o2 = PrintOptions { per_sheet: 2, ..o.clone() };
        let p = plan(&[a4, a4, a4], &o2);
        assert!(p.landscape);
        assert_eq!(p.sheets.len(), 2);
        assert!(p.sheets[0][1].clip[0] > p.sheets[0][0].clip[0]);
        // 4 por folha com margens
        let o4 = PrintOptions { per_sheet: 4, margins: Margins::Normal, ..Default::default() };
        let p = plan(&[a4; 5], &o4);
        assert_eq!(p.sheets.len(), 2);
        assert_eq!(p.sheets[1].len(), 1);
        for s in &p.sheets[0] {
            assert!(s.dest[0] >= 12.6 && s.dest[1] >= 12.6);
            assert!(s.dest[0] + s.dest[2] <= 210.0 - 12.6);
        }
        // tamanho real: carta numa A4 não é ampliada
        let oa = PrintOptions { fit: Fit::Actual, ..o.clone() };
        let p = plan(&[(215.9, 279.4)], &oa);
        assert!((p.sheets[0][0].dest[2] - 215.9).abs() < 0.01);
    }

    #[test]
    fn compose_and_raster() {
        let red = Image::from_rgba(2, 2, &[255, 0, 0, 255].repeat(4)).unwrap();
        let sheet = pr::compose(10, 10, &[Placed { img: &red, dest: [2, 2, 4, 4], clip: [0, 0, 10, 10] }], false).unwrap();
        let px = sheet.pixels();
        let at = |x: usize, y: usize| &px[(y * 10 + x) * 4..(y * 10 + x) * 4 + 3];
        assert_eq!(at(0, 0), &[255, 255, 255]);
        assert_eq!(at(3, 3), &[255, 0, 0]);
        let gray = pr::compose(10, 10, &[Placed { img: &red, dest: [0, 0, 10, 10], clip: [0, 0, 5, 10] }], true).unwrap();
        let g = gray.pixels();
        assert_eq!(g[0], g[1]);
        assert_eq!(&g[(9) * 4..(9) * 4 + 3], &[255, 255, 255]); // fora do recorte
        // PWG Raster: assinatura, cabeçalho e linhas decodificáveis
        let mut r = pr::Raster::new();
        r.add(&sheet, 300, true, 0);
        let b = r.bytes();
        assert_eq!(&b[0..4], b"RaS2");
        let be = |o: usize| u32::from_be_bytes([b[4 + o], b[5 + o], b[6 + o], b[7 + o]]);
        assert_eq!(be(372), 10);
        assert_eq!(be(376), 10);
        assert_eq!(be(392), 30);
        // decodifica e compara com a imagem
        let mut pos = 4 + 1796;
        let mut rows: Vec<Vec<u8>> = Vec::new();
        while rows.len() < 10 {
            let rep = b[pos] as usize + 1;
            pos += 1;
            let mut line = Vec::new();
            while line.len() < 30 {
                let c = b[pos];
                pos += 1;
                if c < 128 {
                    for _ in 0..=c {
                        line.extend_from_slice(&b[pos..pos + 3]);
                    }
                    pos += 3;
                } else {
                    let n = 257 - c as usize;
                    line.extend_from_slice(&b[pos..pos + 3 * n]);
                    pos += 3 * n;
                }
            }
            for _ in 0..rep {
                rows.push(line.clone());
            }
        }
        assert_eq!(pos, b.len());
        for y in 0..10 {
            for x in 0..10 {
                assert_eq!(&rows[y][x * 3..x * 3 + 3], at(x, y), "pixel {x},{y}");
            }
        }
    }
}

#[cfg(test)]
mod ipp_tests {
    use super::*;
    use crate::doc::{Page, Source};
    use std::sync::Arc;

    #[test]
    fn duplex_edge_and_back_side() {
        assert_eq!(duplex_code(false, true), 0);
        assert_eq!(duplex_code(true, false), 1); // retrato: borda longa
        assert_eq!(duplex_code(true, true), 2); // paisagem: borda curta
        assert!(duplex_from_key("borda_curta") && duplex_from_key("sim") && !duplex_from_key("nao"));
        let mut px = vec![255u8; 4 * 6 * 4];
        px[0] = 0; // pixel escuro no canto superior esquerdo
        let img = || Image::from_rgba(4, 6, &px).unwrap();
        let dark = |i: &Image| i.pixels().chunks(4).position(|c| c[0] == 0).unwrap();
        assert_eq!(dark(&pwg_back_side(img(), "normal", false).unwrap()), 0);
        assert_eq!(dark(&pwg_back_side(img(), "rotated", false).unwrap()), 23); // 180°
        assert_eq!(dark(&pwg_back_side(img(), "rotated", true).unwrap()), 0);
        assert_eq!(dark(&pwg_back_side(img(), "flipped", false).unwrap()), 20); // de cima p/ baixo
        assert_eq!(dark(&pwg_back_side(img(), "flipped", true).unwrap()), 3); // esquerda p/ direita
        assert_eq!(dark(&pwg_back_side(img(), "manual-tumble", true).unwrap()), 23);
    }

    /// Requer uma impressora IPP (ex.: o servidor falso dos testes) em FILUME_TEST_IPP.
    #[test]
    fn ipp_end_to_end() {
        let Ok(host) = std::env::var("FILUME_TEST_IPP") else { return };
        let mut px = vec![255u8; 200 * 300 * 4];
        for y in 40..60 {
            for x in 20..180 {
                px[(y * 200 + x) * 4] = 0;
            }
        }
        let img = Arc::new(Image::from_rgba(200, 300, &px).unwrap());
        let page = Page::new(Source::Image { img, dpi: 50.0 }, "teste".into());
        let pages = vec![page.clone(), page.clone(), page];
        let per_sheet = std::env::var("FILUME_TEST_PER_SHEET").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
        let o = PrintOptions { driver: "ipp".into(), host: host.clone(), copies: 2, duplex: true, per_sheet, dpi: 150, ..Default::default() };
        let prog = Progress::default();
        let out = run(pages, o, "Teste FiPDF".into(), &prog).unwrap();
        match out {
            Output::PrintSent { sheets, copies, target } => {
                println!("enviado: {sheets} folhas, {copies} cópias, {target}");
                assert_eq!(sheets, if per_sheet == 2 { 2 } else { 3 });
                assert_eq!(target, "Impressora de Teste IPP");
            }
            _ => panic!("saída inesperada"),
        }
    }
}
