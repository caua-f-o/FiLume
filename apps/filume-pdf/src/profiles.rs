//! Perfis de digitalização e de impressão (estrutura inspirada nos perfis do
//! NAPS2: lista de perfis → configurações do perfil → escolher dispositivo).
//! Ficam em `data/perfis.ini`, ao lado das demais configurações.

use crate::printing::{self, PrintOptions};
use filume_core as core;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub struct ScanProfile {
    pub id: String,
    pub name: String,
    /// wia | twain | escl
    pub driver: String,
    /// Nome do dispositivo (WIA/TWAIN, ou eSCL encontrado na rede pelo NAPS2).
    pub device: String,
    /// eSCL pelo IP (vazio = usa `device`).
    pub host: String,
    /// auto | glass | feeder
    pub source: String,
    pub duplex: bool,
    pub dpi: i32,
    /// color | gray | bw
    pub bitdepth: String,
    /// a4 | letter | legal
    pub pagesize: String,
    pub deskew: bool,
}

impl Default for ScanProfile {
    fn default() -> Self {
        ScanProfile {
            id: new_id(),
            name: String::new(),
            driver: "wia".into(),
            device: String::new(),
            host: String::new(),
            source: "auto".into(),
            duplex: false,
            dpi: 300,
            bitdepth: "color".into(),
            pagesize: "a4".into(),
            deskew: false,
        }
    }
}

impl ScanProfile {
    /// Há um dispositivo definido?
    pub fn has_device(&self) -> bool {
        !self.device.trim().is_empty() || (self.driver == "escl" && !self.host.trim().is_empty())
    }

    pub fn device_label(&self) -> String {
        if self.driver == "escl" && !self.host.trim().is_empty() && self.device.trim().is_empty() {
            return format!("IP {}", self.host.trim());
        }
        if self.device.trim().is_empty() {
            "Nenhum dispositivo".into()
        } else {
            self.device.clone()
        }
    }

    /// "WIA · Epson L3150 · 300 dpi · Colorido"
    pub fn summary(&self) -> String {
        let color = match self.bitdepth.as_str() {
            "gray" => "Tons de cinza",
            "bw" => "Preto e branco",
            _ => "Colorido",
        };
        format!("{} · {} · {} dpi · {color}", driver_name(&self.driver), self.device_label(), self.dpi)
    }
}

pub fn driver_name(d: &str) -> &'static str {
    match d {
        "twain" => "TWAIN",
        "escl" => "eSCL",
        "windows" => "Windows",
        "ipp" => "IPP",
        _ => "WIA",
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PrintProfile {
    pub id: String,
    pub name: String,
    pub opts: PrintOptions,
}

impl PrintProfile {
    pub fn summary(&self) -> String {
        self.opts.summary()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profiles {
    pub scan: Vec<ScanProfile>,
    pub print: Vec<PrintProfile>,
    pub default_scan: String,
    pub default_print: String,
}

pub fn new_id() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:x}{:x}", (t as u64) & 0xffff_ffff, crate::doc::next_id())
}

fn path() -> PathBuf {
    core::data_dir().join("perfis.ini")
}

fn clean(s: &str) -> String {
    s.replace(['\n', '\r'], " ")
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).filter_map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()).collect()
}

impl Profiles {
    pub fn load() -> Profiles {
        std::fs::read_to_string(path()).map(|t| Profiles::parse(&t)).unwrap_or_default()
    }

    /// Carrega os perfis; na primeira vez, transforma o scanner configurado
    /// nas versões anteriores (configurações "scan.*") num perfil.
    pub fn load_or_migrate() -> Profiles {
        let mut p = Profiles::load();
        if p.scan.is_empty() && !path().exists() {
            let get = |k: &str| core::settings::get(k).unwrap_or_default();
            let (device, ip, net) = (get("scan.device"), get("scan.ip"), get("scan.net_device"));
            let network = get("scan.place") == "network";
            if !device.is_empty() || !ip.is_empty() || !net.is_empty() {
                let src = get("scan.source");
                let prof = ScanProfile {
                    name: "Meu scanner".into(),
                    driver: if network { "escl".into() } else { Some(get("scan.driver")).filter(|d| d == "twain").unwrap_or_else(|| "wia".into()) },
                    device: if network { net } else { device },
                    host: if network { ip } else { String::new() },
                    source: if src.is_empty() || src == "duplex" { "auto".into() } else { src },
                    duplex: core::settings::get_bool("scan.duplex", false),
                    dpi: get("scan.dpi").parse().unwrap_or(300),
                    bitdepth: Some(get("scan.bitdepth")).filter(|s| !s.is_empty()).unwrap_or_else(|| "color".into()),
                    pagesize: Some(get("scan.pagesize")).filter(|s| !s.is_empty()).unwrap_or_else(|| "a4".into()),
                    deskew: core::settings::get_bool("scan.deskew", false),
                    ..Default::default()
                };
                p.upsert_scan(prof);
                let _ = p.save();
            }
        }
        p
    }

    pub fn save(&self) -> Result<(), String> {
        let p = path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(&p, self.to_text()).map_err(|e| format!("Não foi possível salvar os perfis: {e}"))
    }

    pub fn default_scan(&self) -> Option<&ScanProfile> {
        self.scan.iter().find(|p| p.id == self.default_scan).or(self.scan.first())
    }

    pub fn default_print(&self) -> Option<&PrintProfile> {
        self.print.iter().find(|p| p.id == self.default_print).or(self.print.first())
    }

    /// Insere ou atualiza (pelo id). O primeiro perfil de cada tipo vira o padrão.
    pub fn upsert_scan(&mut self, p: ScanProfile) {
        if self.default_scan.is_empty() || !self.scan.iter().any(|x| x.id == self.default_scan) {
            self.default_scan = p.id.clone();
        }
        match self.scan.iter_mut().find(|x| x.id == p.id) {
            Some(x) => *x = p,
            None => self.scan.push(p),
        }
    }

    pub fn upsert_print(&mut self, p: PrintProfile) {
        if self.default_print.is_empty() || !self.print.iter().any(|x| x.id == self.default_print) {
            self.default_print = p.id.clone();
        }
        match self.print.iter_mut().find(|x| x.id == p.id) {
            Some(x) => *x = p,
            None => self.print.push(p),
        }
    }

    pub fn remove(&mut self, id: &str) {
        self.scan.retain(|p| p.id != id);
        self.print.retain(|p| p.id != id);
        if self.default_scan == id {
            self.default_scan = self.scan.first().map(|p| p.id.clone()).unwrap_or_default();
        }
        if self.default_print == id {
            self.default_print = self.print.first().map(|p| p.id.clone()).unwrap_or_default();
        }
    }

    /// Nome livre do tipo "Perfil 2".
    pub fn unique_name(&self, base: &str, scan: bool) -> String {
        let taken = |n: &str| {
            if scan {
                self.scan.iter().any(|p| p.name == n)
            } else {
                self.print.iter().any(|p| p.name == n)
            }
        };
        if !taken(base) {
            return base.to_string();
        }
        (2..).map(|i| format!("{base} {i}")).find(|n| !taken(n)).unwrap()
    }

    pub fn to_text(&self) -> String {
        let mut t = String::from("# Perfis do FiPDF (digitalização e impressão)\n");
        t += &format!("[geral]\nscan_padrao={}\nimpressao_padrao={}\n", self.default_scan, self.default_print);
        for p in &self.scan {
            t += "\n[digitalizar]\n";
            for (k, v) in [
                ("id", p.id.clone()),
                ("nome", p.name.clone()),
                ("driver", p.driver.clone()),
                ("dispositivo", p.device.clone()),
                ("ip", p.host.clone()),
                ("origem", p.source.clone()),
                ("frente_verso", (p.duplex as u8).to_string()),
                ("dpi", p.dpi.to_string()),
                ("cores", p.bitdepth.clone()),
                ("papel", p.pagesize.clone()),
                ("endireitar", (p.deskew as u8).to_string()),
            ] {
                t += &format!("{k}={}\n", clean(&v));
            }
        }
        for p in &self.print {
            let o = &p.opts;
            t += "\n[imprimir]\n";
            for (k, v) in [
                ("id", p.id.clone()),
                ("nome", p.name.clone()),
                ("driver", o.driver.clone()),
                ("impressora", o.printer.clone()),
                ("ip", o.host.clone()),
                ("copias", o.copies.to_string()),
                ("agrupar", (o.collate as u8).to_string()),
                ("orientacao", o.orientation.key().into()),
                ("cor", (o.color as u8).to_string()),
                ("frente_verso", printing::duplex_key(o.duplex).into()),
                ("papel", o.paper.to_string()),
                ("ajuste", o.fit.key().into()),
                ("por_folha", o.per_sheet.to_string()),
                ("margens", o.margins.key().into()),
                ("dpi", o.dpi.to_string()),
                ("preferencias", hex(&o.devmode)),
            ] {
                t += &format!("{k}={}\n", clean(&v));
            }
        }
        t
    }

    pub fn parse(text: &str) -> Profiles {
        let mut out = Profiles::default();
        let mut section = String::new();
        let mut fields: Vec<(String, String)> = Vec::new();
        let flush = |section: &str, fields: &mut Vec<(String, String)>, out: &mut Profiles| {
            let get = |k: &str| fields.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone()).unwrap_or_default();
            let num = |k: &str, d: i64| get(k).trim().parse::<i64>().unwrap_or(d);
            let flag = |k: &str| get(k).trim() == "1";
            match section {
                "geral" => {
                    out.default_scan = get("scan_padrao");
                    out.default_print = get("impressao_padrao");
                }
                "digitalizar" if !get("id").is_empty() => {
                    let d = ScanProfile::default();
                    out.scan.push(ScanProfile {
                        id: get("id"),
                        name: get("nome"),
                        driver: Some(get("driver")).filter(|s| !s.is_empty()).unwrap_or(d.driver),
                        device: get("dispositivo"),
                        host: get("ip"),
                        source: Some(get("origem")).filter(|s| !s.is_empty()).unwrap_or(d.source),
                        duplex: flag("frente_verso"),
                        dpi: num("dpi", 300).clamp(50, 1200) as i32,
                        bitdepth: Some(get("cores")).filter(|s| !s.is_empty()).unwrap_or(d.bitdepth),
                        pagesize: Some(get("papel")).filter(|s| !s.is_empty()).unwrap_or(d.pagesize),
                        deskew: flag("endireitar"),
                    });
                }
                "imprimir" if !get("id").is_empty() => {
                    use crate::printing::*;
                    let d = PrintOptions::default();
                    let opts = PrintOptions {
                        driver: Some(get("driver")).filter(|s| s == "ipp" || s == "windows").unwrap_or(d.driver),
                        printer: get("impressora"),
                        host: get("ip"),
                        copies: num("copias", 1).clamp(1, 999) as u32,
                        collate: get("agrupar").trim() != "0",
                        orientation: Orientation::from_key(&get("orientacao")),
                        color: get("cor").trim() != "0",
                        duplex: printing::duplex_from_key(&get("frente_verso")),
                        paper: num("papel", 0).clamp(0, 3) as usize,
                        fit: Fit::from_key(&get("ajuste")),
                        per_sheet: Some(num("por_folha", 1) as u32).filter(|n| PER_SHEET.contains(n)).unwrap_or(1),
                        margins: Margins::from_key(&get("margens")),
                        dpi: Some(num("dpi", 300) as u32).filter(|n| [150, 300, 600].contains(n)).unwrap_or(300),
                        devmode: unhex(get("preferencias").trim()),
                    };
                    out.print.push(PrintProfile { id: get("id"), name: get("nome"), opts });
                }
                _ => {}
            }
            fields.clear();
        };
        for line in text.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') || l.starts_with(';') {
                continue;
            }
            if l.starts_with('[') && l.ends_with(']') {
                flush(&section, &mut fields, &mut out);
                section = l[1..l.len() - 1].to_string();
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                fields.push((k.trim().to_string(), v.to_string()));
            }
        }
        flush(&section, &mut fields, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::printing::*;

    #[test]
    fn profiles_roundtrip() {
        let mut p = Profiles::default();
        p.upsert_scan(ScanProfile { name: "Mesa = vidro".into(), device: "Epson L3150".into(), ..Default::default() });
        p.upsert_scan(ScanProfile { name: "Rede".into(), driver: "escl".into(), host: "192.168.0.9".into(), duplex: true, ..Default::default() });
        let opts = PrintOptions {
            driver: "ipp".into(),
            host: "10.0.0.5".into(),
            copies: 3,
            collate: false,
            orientation: Orientation::Landscape,
            duplex: true,
            fit: Fit::Fill,
            per_sheet: 4,
            margins: Margins::None,
            dpi: 600,
            devmode: vec![1, 2, 255],
            ..Default::default()
        };
        p.upsert_print(PrintProfile { id: new_id(), name: "Rascunho".into(), opts });
        assert_eq!(p.default_scan, p.scan[0].id);
        let back = Profiles::parse(&p.to_text());
        assert_eq!(back, p);
        let id = p.scan[0].id.clone();
        p.remove(&id);
        assert_eq!(p.default_scan, p.scan[0].id);
        assert_eq!(p.unique_name("Rede", true), "Rede 2");
        assert!(p.scan[0].has_device());
    }
}
