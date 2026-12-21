//! Preencher e destacar: o que se grava é o que se lê de volta.
use filume_core::annot::{Kind, Mark, Session};
use std::path::PathBuf;

/// PDF mínimo com texto, caixa de seleção, lista e página girada (o qpdf refaz a tabela xref).
fn sample(name: &str, rotate: i32) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("filume-annot-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    let ap = |id: i32, c: &str| format!("{id} 0 obj\n<</Type/XObject/Subtype/Form/BBox[0 0 20 20]/Length {}>>\nstream\n{c}\nendstream\nendobj\n", c.len() + 1);
    let mut s = String::from("%PDF-1.7\n1 0 obj\n<</Type/Catalog/Pages 2 0 R/AcroForm<</NeedAppearances true/DA(/Helv 0 Tf 0 g)/DR<</Font<</Helv 9 0 R>>>>/Fields[4 0 R 5 0 R 6 0 R]>>>>\nendobj\n2 0 obj\n<</Type/Pages/Count 1/Kids[3 0 R]>>\nendobj\n");
    s += &format!("3 0 obj\n<</Type/Page/Parent 2 0 R/MediaBox[0 0 600 800]/Rotate {rotate}/Resources<<>>/Annots[4 0 R 5 0 R 6 0 R 10 0 R]>>\nendobj\n");
    s += "4 0 obj\n<</Type/Annot/Subtype/Widget/FT/Tx/T(nome)/MaxLen 12/Rect[100 700 300 720]/P 3 0 R/F 4>>\nendobj\n";
    s += "5 0 obj\n<</Type/Annot/Subtype/Widget/FT/Btn/T(ok)/V/Off/AS/Off/Rect[100 660 120 680]/P 3 0 R/F 4/AP<</N<</Sim 7 0 R/Off 8 0 R>>>>>>\nendobj\n";
    s += "6 0 obj\n<</Type/Annot/Subtype/Widget/FT/Ch/Ff 131072/T(uf)/Opt[[(SP)(S\\343o Paulo)][(PR)(Paran\\341)]]/V(SP)/Rect[100 620 200 640]/P 3 0 R/F 4>>\nendobj\n";
    s += &ap(7, "0 0 20 20 re f");
    s += &ap(8, "");
    s += "9 0 obj\n<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>\nendobj\n";
    s += "10 0 obj\n<</Type/Annot/Subtype/Square/Rect[400 400 450 450]/C[1 0 0]/AP<</N 7 0 R>>/P 3 0 R/F 4>>\nendobj\ntrailer\n<</Root 1 0 R/Size 11>>\n%%EOF\n";
    std::fs::write(&p, s).unwrap();
    p
}

fn mark(kind: Kind, points: &[[f32; 2]]) -> (usize, Mark) {
    (0, Mark { kind, color: 0x1565C0, width: 2.0, alpha: 1.0, fill: None, font: String::new(), text: String::new(), points: points.to_vec() })
}

fn all_marks() -> Vec<(usize, Mark)> {
    let two = [[0.2, 0.3], [0.5, 0.33]];
    let mut v: Vec<_> = [Kind::Underline, Kind::Strike, Kind::Ink, Kind::Line, Kind::Arrow, Kind::Rect, Kind::Ellipse, Kind::Check, Kind::Cross, Kind::Dot].map(|k| mark(k, &two)).into();
    v.push(mark(Kind::Highlight, &[[0.2, 0.3], [0.5, 0.33], [0.2, 0.34], [0.4, 0.37]]));
    v
}

#[test]
fn fields_round_trip() {
    for r in [0, 90, 180, 270] {
        let src = sample(&format!("campos{r}.pdf"), r);
        let before = std::fs::read(&src).unwrap();
        let mut s = Session::open(&src, None).unwrap();
        let i = s.info().unwrap();
        assert_eq!(i.fields.len(), 3, "{:?}", i.fields);
        for (n, v) in [("nome", "José d'Ávila Conceição"), ("ok", "1"), ("uf", "PR")] {
            s.set_field(i.fields.iter().find(|f| f.name == n).unwrap().id, v).unwrap();
        }
        let out = src.with_file_name(format!("campos{r}-s.pdf"));
        s.save(&out, &[], false).unwrap();
        assert_eq!(std::fs::read(&src).unwrap(), before, "o original não muda");
        let j = Session::open(&out, None).unwrap().info().unwrap();
        let get = |n: &str| j.fields.iter().find(|f| f.name == n).unwrap();
        assert_eq!(get("nome").value, "José d'Ávila", "respeita o limite de letras");
        assert!(get("ok").is_on());
        assert_eq!(get("uf").value, "PR");
    }
}

#[test]
fn marks_round_trip() {
    for r in [0, 90, 180, 270] {
        let src = sample(&format!("marcas{r}.pdf"), r);
        let out = src.with_file_name(format!("marcas{r}-s.pdf"));
        let marks = all_marks();
        Session::open(&src, None).unwrap().save(&out, &marks, false).unwrap();
        let i = Session::open(&out, None).unwrap().info().unwrap();
        assert_eq!(i.marks.len(), marks.len());
        for (a, b) in marks.iter().zip(&i.marks) {
            assert_eq!(a.1.kind, b.1.kind);
            assert_eq!(a.1.points.len(), b.1.points.len());
            for (p, q) in a.1.points.iter().zip(&b.1.points) {
                assert!((p[0] - q[0]).abs() < 1e-3 && (p[1] - q[1]).abs() < 1e-3, "{r} {:?}: {p:?} {q:?}", a.1.kind);
            }
        }
        assert_eq!(i.foreign.len(), 1, "a de outro programa continua");
        // salvar de novo com as mesmas marcas não duplica
        let again = out.with_extension("2.pdf");
        Session::open(&out, None).unwrap().save(&again, &i.marks, false).unwrap();
        assert_eq!(Session::open(&again, None).unwrap().info().unwrap().marks.len(), marks.len());
    }
}

#[test]
fn flatten_and_hide() {
    let src = sample("achatar.pdf", 0);
    let mut s = Session::open(&src, None).unwrap();
    let k = s.info().unwrap().foreign[0].id;
    s.hide(k, true).unwrap();
    let out = src.with_file_name("escondida.pdf");
    s.save(&out, &[], false).unwrap();
    assert!(Session::open(&out, None).unwrap().info().unwrap().foreign.is_empty());
    s.hide(k, false).unwrap();
    let flat = src.with_file_name("achatada.pdf");
    s.save(&flat, &all_marks(), true).unwrap();
    let i = Session::open(&flat, None).unwrap().info().unwrap();
    assert!(i.fields.is_empty() && i.marks.is_empty() && i.foreign.is_empty(), "{i:?}");
}

/// Botões de opção (campo com filhos) e nome com ponto, herdando tudo do pai.
fn grouped(name: &str) -> PathBuf {
    let p = sample(name, 0);
    let mut s = String::from("%PDF-1.7\n1 0 obj\n<</Type/Catalog/Pages 2 0 R/AcroForm<</NeedAppearances true/DA(/Tms 11 Tf 0 g)/DR<</Font<</Tms 9 0 R>>>>/Fields[4 0 R 10 0 R]>>>>\nendobj\n2 0 obj\n<</Type/Pages/Count 1/Kids[3 0 R]>>\nendobj\n");
    s += "3 0 obj\n<</Type/Page/Parent 2 0 R/MediaBox[0 0 600 800]/Resources<<>>/Annots[5 0 R 6 0 R 11 0 R 12 0 R]>>\nendobj\n";
    s += "4 0 obj\n<</FT/Btn/Ff 49152/T(sexo)/V/A/Kids[5 0 R 6 0 R]>>\nendobj\n";
    for (id, st, on) in [(5, "A", "A"), (6, "B", "Off")] {
        s += &format!("{id} 0 obj\n<</Type/Annot/Subtype/Widget/Parent 4 0 R/AS/{on}/Rect[{} 600 {} 620]/P 3 0 R/F 4/AP<</N<</{st} 7 0 R/Off 8 0 R>>>>>>\nendobj\n", id * 30, id * 30 + 20);
    }
    s += "7 0 obj\n<</Type/XObject/Subtype/Form/BBox[0 0 20 20]/Length 15>>\nstream\n0 0 20 20 re f\n\nendstream\nendobj\n8 0 obj\n<</Type/XObject/Subtype/Form/BBox[0 0 20 20]/Length 1>>\nstream\n\n\nendstream\nendobj\n";
    s += "9 0 obj\n<</Type/Font/Subtype/Type1/BaseFont/Times-Roman/Encoding/WinAnsiEncoding>>\nendobj\n";
    s += "10 0 obj\n<</FT/Tx/T(pessoa)/MaxLen 30/Kids[11 0 R 12 0 R]>>\nendobj\n";
    for (id, t, v) in [(11, "nome", "Ana"), (12, "cidade", "Recife")] {
        s += &format!("{id} 0 obj\n<</Type/Annot/Subtype/Widget/Parent 10 0 R/T({t})/V({v})/Rect[100 {} 300 {}]/P 3 0 R/F 4>>\nendobj\n", 700 - id * 20, 715 - id * 20);
    }
    s += "trailer\n<</Root 1 0 R/Size 13>>\n%%EOF\n";
    std::fs::write(&p, s).unwrap();
    p
}

/// Copiar, girar e juntar páginas não pode desmanchar o formulário.
#[test]
fn copied_pages_keep_the_form() {
    let a = grouped("juntar-a.pdf");
    let mut s = Session::open(&a, None).unwrap();
    let id = |s: &Session, n: &str, on: &str| s.info().unwrap().fields.iter().find(|f| f.name == n && (on.is_empty() || f.on == on)).unwrap().id;
    let (b_opt, city) = (id(&s, "sexo", "B"), id(&s, "pessoa.cidade", ""));
    s.set_field(b_opt, "1").unwrap();
    s.set_field(city, "Olinda").unwrap();
    let b = a.with_file_name("juntar-b.pdf");
    s.save(&b, &[], false).unwrap();

    let (da, db) = (filume_core::PdfDoc::open(&a, None).unwrap(), filume_core::PdfDoc::open(&b, None).unwrap());
    let mut w = filume_core::PdfWriter::new().unwrap();
    w.add_page(&da, 0, 1).unwrap();
    w.add_page(&db, 0, 0).unwrap();
    w.add_page(&db, 0, 2).unwrap(); // a mesma página de novo
    let out = a.with_file_name("juntado.pdf");
    w.save(&out).unwrap();

    let mut s = Session::open(&out, None).unwrap();
    let i = s.info().unwrap();
    assert!(!i.form_rebuilt, "o formulário já sai pronto do arquivo");
    let on = |i: &filume_core::annot::Info| {
        let mut v: Vec<_> = i.fields.iter().filter(|f| f.is_on()).map(|f| (f.page, f.name.clone(), f.on.clone())).collect();
        v.sort();
        v
    };
    let t = |p, n: &str, o: &str| (p, n.to_string(), o.to_string());
    assert_eq!(on(&i), [t(0, "sexo", "A"), t(1, "sexo_2", "B"), t(2, "sexo_3", "B")]);
    let val = |i: &filume_core::annot::Info, n: &str| i.fields.iter().find(|f| f.name == n).map(|f| f.value.clone());
    assert_eq!(val(&i, "pessoa.nome").as_deref(), Some("Ana"));
    assert_eq!(val(&i, "pessoa.cidade").as_deref(), Some("Recife"));
    assert_eq!(val(&i, "pessoa.cidade_2").as_deref(), Some("Olinda"));
    // cada grupo continua exclusivo e independente
    let k = id(&s, "sexo", "B");
    s.set_field(k, "1").unwrap();
    s.save(&a.with_file_name("juntado-2.pdf"), &[], false).unwrap();
    let i = Session::open(&a.with_file_name("juntado-2.pdf"), None).unwrap().info().unwrap();
    assert_eq!(on(&i), [t(0, "sexo", "B"), t(1, "sexo_2", "B"), t(2, "sexo_3", "B")]);
}
