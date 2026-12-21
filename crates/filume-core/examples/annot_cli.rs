//! annot_cli <pdf> <senha|-> info
//! annot_cli <pdf> <senha|-> run <script> <saída> [flat] [páginas-prévia.pdf]
//! script: `set<TAB>nome<TAB>valor` (caixas: nome@estado) · `hide<TAB>id` · `keep` (mantém as marcas do
//! arquivo) · `mark<TAB>pág<TAB>tipo<TAB>cor<TAB>esp<TAB>alfa<TAB>preench<TAB>fonte<TAB>texto<TAB>pontos`
use filume_core::annot::{Kind, Mark, Session};
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let pw = (a[1] != "-").then_some(a[1].as_str());
    let mut s = Session::open(Path::new(&a[0]), pw).unwrap_or_else(|e| panic!("abrir: {}", e));
    let i = s.info().unwrap();
    if a[2] == "info" {
        println!("assinado={} xfa={} só_xfa={} cálculos={} refeito={} mudadas={:?}", i.signed, i.xfa, i.xfa_only, i.calculations, i.form_rebuilt, i.changed);
        for f in &i.fields {
            println!("CAMPO {f:?}");
        }
        for f in &i.foreign {
            println!("OUTRA {f:?}");
        }
        for (p, m) in &i.marks {
            println!("MARCA {p} {m:?}");
        }
        return;
    }
    let esc = |t: &str| t.replace("\\n", "\n").replace("\\v", "\u{b}");
    let mut marks = Vec::new();
    for l in std::fs::read_to_string(&a[3]).unwrap().lines() {
        let f: Vec<&str> = l.split('\t').collect();
        match f[0] {
            "set" => {
                let (name, on) = f[1].split_once('@').unwrap_or((f[1], ""));
                let c = i.fields.iter().find(|c| c.name == name && (on.is_empty() || c.on == on)).unwrap_or_else(|| panic!("campo {}", f[1]));
                let p = s.set_field(c.id, &esc(f.get(2).unwrap_or(&""))).unwrap_or_else(|e| panic!("{}: {}", f[1], e));
                println!("{} -> páginas {p:?}", f[1]);
            }
            "hide" => println!("excluída na página {}", s.hide(f[1].parse().unwrap(), true).unwrap()),
            "keep" => marks.extend(i.marks.clone()),
            "mark" => {
                let kinds = [Kind::Highlight, Kind::Underline, Kind::Strike, Kind::Ink, Kind::Line, Kind::Arrow, Kind::Rect, Kind::Ellipse, Kind::Text, Kind::Check, Kind::Cross, Kind::Dot];
                let n: Vec<f32> = f[9].split(' ').map(|x| x.parse().unwrap()).collect();
                marks.push((
                    f[1].parse().unwrap(),
                    Mark {
                        kind: kinds["HUSILARETCXD".find(f[2]).unwrap()],
                        color: u32::from_str_radix(f[3], 16).unwrap(),
                        width: f[4].parse().unwrap(),
                        alpha: f[5].parse().unwrap(),
                        fill: u32::from_str_radix(f[6], 16).ok(),
                        font: f[7].into(),
                        text: esc(f[8]),
                        points: n.chunks(2).map(|p| [p[0], p[1]]).collect(),
                    },
                ));
            }
            _ => {}
        }
    }
    let flat = a.get(5).is_some_and(|x| x == "flat");
    let r = s.save(Path::new(&a[4]), &marks, flat).unwrap_or_else(|e| panic!("salvar: {}", e));
    println!("{r:?}");
    // a mesma sessão continua valendo depois de salvar
    let j = s.info().unwrap();
    assert_eq!(j.fields.len(), i.fields.len());
    if let Some(p) = a.get(6) {
        std::fs::write(p, s.page_pdf(0, &marks.iter().filter(|m| m.0 == 0).map(|m| m.1.clone()).collect::<Vec<_>>()).unwrap()).unwrap();
    }
    if !flat {
        let back = Session::open(Path::new(&a[4]), pw).unwrap().info().unwrap().marks;
        assert_eq!(back.len(), marks.len());
        for ((pa, x), (pb, y)) in marks.iter().zip(&back) {
            assert_eq!((pa, x.kind, x.color, x.fill, &x.font, &x.text), (pb, y.kind, y.color, y.fill, &y.font, &y.text));
            for (u, v) in x.points.iter().zip(&y.points) {
                assert!((u[0] - v[0]).abs() < 1e-4 && (u[1] - v[1]).abs() < 1e-4);
            }
        }
        println!("reabertas: {} marcas iguais", back.len());
    }
}
