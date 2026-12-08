//! Ferramenta de teste do editor de texto.
//!   edit_cli blocks <pdf> <página>
//!   edit_cli replace <pdf> <saída> <página> <procurar> <substituir> [--raw]
//!   edit_cli field <pdf> <saída> <página> <nome do campo> <valor>
//!   edit_cli set <pdf> <saída> <página> <bloco> <texto>
//!   edit_cli style <pdf> <saída> <página> <bloco> <família> <tamanho> <negrito 0|1> <RRGGBB>
//!   edit_cli objs <pdf> <página>
//!   edit_cli script <pdf> <saída|-> [--raw] <passo>...
//!     passos: o:PÁG:ID:INSTR;INSTR  (INSTR = F,cx,cy,w,h,giro,esp | C,l,b,r,t | A,a | M,modo | L,b,c |
//!             B,w,RRGGBB | P,RRGGBB|- | S,RRGGBB|- | W,lw | D,0|1 | Z,frente|tras | X | I,arquivo | 0)
//!             i:PÁG:image,arquivo,cx,cy,w,h | i:PÁG:shape,tipo,cx,cy,w,h | i:PÁG:text,cx,cy,w
//!             c:PÁG:ID:DEST:dx:dy   u (desfazer)   r (refazer)   l:PÁG (listar)
//!     ID pode ser "_" = o último devolvido.
use filume_core::edit::{self, Insert, ObjEdit, PdfObject, Session};
use std::path::PathBuf;
use std::path::Path;
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    filume_core::pdf_init().expect("pdfium");
    let t0 = Instant::now();
    match a[0].as_str() {
        "blocks" => {
            let s = Session::open(Path::new(&a[1]), None).unwrap();
            let p: usize = a[2].parse().unwrap();
            let (info, blocks) = s.blocks(p).unwrap();
            println!("{info:?}");
            for b in blocks {
                println!(
                    "#{} {:?} ed={} {} {:?} lh={:.2} ind={:.1} ours={} [{:.3} {:.3} {:.3} {:.3}]",
                    b.id, b.align, b.editable, b.reason, (), b.line_height, b.indent, b.ours, b.rect[0], b.rect[1], b.rect[2], b.rect[3]
                );
                for r in &b.runs {
                    println!(
                        "    [{} b{} i{} u{} {:.1} {:06X} {:?}] {:?}",
                        r.family, r.bold as u8, r.italic as u8, r.underline as u8, r.size, r.color, r.src_font, r.text
                    );
                }
            }
        }
        "field" => {
            let mut s = Session::open(Path::new(&a[1]), None).unwrap();
            let p: usize = a[3].parse().unwrap();
            let (info, _) = s.blocks(p).unwrap();
            let f = info.fields.iter().find(|f| f.name == a[4]).unwrap_or_else(|| {
                eprintln!("campo não encontrado");
                std::process::exit(2)
            });
            match s.set_field(p, f.annot, &a[5]) {
                Ok(()) => match s.save_verified(Path::new(&a[2]), &mut |_| {}) {
                    Ok(r) => println!("SALVO {r:?}"),
                    Err(e) => {
                        println!("FALHA {e}");
                        std::process::exit(1)
                    }
                },
                Err(e) => {
                    println!("ERRO {e}");
                    std::process::exit(1)
                }
            }
        }
        "replace" | "set" | "style" => {
            let mut s = Session::open(Path::new(&a[1]), None).unwrap();
            let out = Path::new(&a[2]);
            let p: usize = a[3].parse().unwrap();
            let (_, blocks) = s.blocks(p).unwrap();
            let (bid, spec) = if a[0] == "replace" {
                let b = blocks.iter().find(|b| b.text().contains(&a[4])).unwrap_or_else(|| {
                    eprintln!("texto não encontrado");
                    std::process::exit(2)
                });
                let mut sp = b.spec();
                sp.replace_first(&a[4], &a[5]);
                (b.id, sp)
            } else if a[0] == "set" {
                let b = &blocks[a[4].parse::<usize>().unwrap()];
                let mut sp = b.spec();
                let n = sp.text().chars().count();
                sp.replace_range(0, n, &a[5].replace("\\n", "\n"));
                (b.id, sp)
            } else {
                let b = &blocks[a[4].parse::<usize>().unwrap()];
                let mut sp = b.spec();
                for r in &mut sp.runs {
                    r.family = a[5].clone();
                    r.size = a[6].parse().unwrap();
                    r.bold = a[7] == "1";
                    r.color = u32::from_str_radix(&a[8], 16).unwrap();
                }
                (b.id, sp)
            };
            let t1 = Instant::now();
            match s.apply(p, bid, &spec, true) {
                Ok(r) => {
                    for w in &r.warnings {
                        println!("AVISO {w}");
                    }
                    println!("bloco {bid}: {} linhas, {} caracteres", r.lines.len(), r.chars.len());
                }
                Err(e) => {
                    println!("ERRO {e}");
                    std::process::exit(1)
                }
            }
            let t2 = Instant::now();
            let res = if a.iter().any(|x| x == "--raw") { s.save_raw(out).map(|_| Default::default()) } else { s.save_verified(out, &mut |_| {}) };
            match res {
                Ok(rep) => println!("SALVO {rep:?}"),
                Err(e) => {
                    println!("FALHA {e}");
                    std::process::exit(1)
                }
            }
            println!(
                "tempo: abrir+analisar {:.0} ms, aplicar {:.0} ms, salvar+verificar {:.0} ms",
                (t1 - t0).as_secs_f64() * 1000.0,
                (t2 - t1).as_secs_f64() * 1000.0,
                t2.elapsed().as_secs_f64() * 1000.0
            );
        }
        // golden <pdf> <de> <até> [dpi]: refaz cada parágrafo editável sem mudanças
        // e compara a página com a original (pixels diferentes > 48 de 255).
        "golden" => {
            let s = Session::open(Path::new(&a[1]), None).unwrap();
            let from: usize = a[2].parse().unwrap();
            let to: usize = a[3].parse::<usize>().unwrap().min(s.page_count().saturating_sub(1));
            let dpi: f64 = a.get(4).and_then(|x| x.parse().ok()).unwrap_or(72.0);
            let (mut nb, mut bad, mut err) = (0, 0, 0);
            let mut worst = 0usize;
            for p in from..=to {
                let orig = filume_core::PdfDoc::open_memory(&s.page_pdf(p).unwrap(), None).unwrap();
                let oi = orig.render_dpi(0, dpi).unwrap();
                let (_, blocks) = s.blocks(p).unwrap();
                let mut s2 = Session::open(Path::new(&a[1]), None).unwrap();
                for b in blocks.iter().filter(|b| b.editable && !b.text().trim().is_empty()) {
                    nb += 1;
                    match s2.apply(p, b.id, &b.spec(), false) {
                        Ok(r) => {
                            let d = filume_core::PdfDoc::open_memory(&r.pdf, None).unwrap();
                            let ni = d.render_exact(0, oi.size()[0] as u32, oi.size()[1] as u32).unwrap();
                            let n = oi.pixels().chunks(4).zip(ni.pixels().chunks(4)).filter(|(x, y)| (0..3).any(|k| (x[k] as i32 - y[k] as i32).abs() > 48)).count();
                            if n > 0 {
                                bad += 1;
                                worst = worst.max(n);
                                println!("p{p} #{} {n} px  {:?}", b.id, b.text().chars().take(50).collect::<String>());
                                if let Ok(dir) = std::env::var("GOLDEN_DUMP") {
                                    let _ = oi.save(Path::new(&format!("{dir}/p{p}_{}_a.png", b.id)), filume_core::ImageFormat::Png, 90);
                                    let _ = ni.save(Path::new(&format!("{dir}/p{p}_{}_b.png", b.id)), filume_core::ImageFormat::Png, 90);
                                }
                            }
                        }
                        Err(e) => {
                            err += 1;
                            println!("p{p} #{} ERRO {e}", b.id);
                        }
                    }
                }
            }
            println!("GOLDEN {nb} parágrafos, {bad} diferentes (pior {worst} px), {err} erros, {:.1} s", t0.elapsed().as_secs_f64());
        }
        "objs" => {
            let s = Session::open(Path::new(&a[1]), None).unwrap();
            let p: usize = a[2].parse().unwrap();
            let objs = s.objects(p).unwrap();
            println!("{} objetos ({:.0} ms)", objs.len(), t0.elapsed().as_secs_f64() * 1000.0);
            for o in &objs {
                print_obj(o);
            }
        }
        "script" => {
            let mut s = Session::open(Path::new(&a[1]), None).unwrap();
            let raw = a.iter().any(|x| x == "--raw");
            if a.iter().any(|x| x == "--flow") {
                println!("fluxo disponível: {}", s.flow_available());
                s.set_flow(true);
            }
            let mut last = 0usize;
            for step in a[3..].iter().filter(|x| *x != "--raw" && *x != "--flow") {
                let f: Vec<&str> = step.split(':').collect();
                let id = |x: &str, last: usize| if x == "_" { last } else { x.parse::<usize>().unwrap() };
                let t = Instant::now();
                let r: Result<String, String> = match f[0] {
                    "o" => {
                        let p: usize = f[1].parse().unwrap();
                        let e = parse_edit(f[3..].join(":").as_str());
                        s.edit_object(p, id(f[2], last), &e).map(|r| {
                            if let Some(r) = r {
                                last = r;
                            }
                            format!("-> {r:?}")
                        })
                    }
                    "i" => {
                        let p: usize = f[1].parse().unwrap();
                        let g: Vec<&str> = f[2..].join(":").split(',').map(String::from).collect::<Vec<_>>().iter().map(|x| Box::leak(x.clone().into_boxed_str()) as &str).collect();
                        let n = |i: usize| g.get(i).and_then(|x| x.parse::<f32>().ok()).unwrap_or(0.0);
                        let w = match g[0] {
                            "image" => Insert::Image { path: PathBuf::from(g[1]), cx: n(2), cy: n(3), w: n(4), h: n(5) },
                            "shape" => Insert::Shape { kind: g[1].to_string(), cx: n(2), cy: n(3), w: n(4), h: n(5) },
                            _ => Insert::Text { cx: n(1), cy: n(2), w: n(3) },
                        };
                        s.insert(p, &w).map(|r| {
                            last = r;
                            format!("-> {r}")
                        })
                    }
                    "c" => {
                        let p: usize = f[1].parse().unwrap();
                        s.copy_object(p, id(f[2], last), f[3].parse().unwrap(), f[4].parse().unwrap(), f[5].parse().unwrap()).map(|r| {
                            last = r;
                            format!("-> {r}")
                        })
                    }
                    "t" => {
                        // t:página:parágrafo:texto novo (\n = quebra)
                        let p: usize = f[1].parse().unwrap();
                        let b: usize = id(f[2], last);
                        let (_, bl) = s.blocks(p).unwrap();
                        let mut sp = bl[b].spec();
                        let old = sp.text();
                        sp.replace_range(0, old.chars().count(), &f[3..].join(":").replace("\\n", "\n"));
                        s.apply(p, b, &sp, true)
                            .map(|r| {
                                let (pg, cc) = s.flow_changes();
                                format!("ok {:?} outras={pg:?} págs={}{} criadas={:?}", r.warnings, s.page_count(), if cc { " (mudou)" } else { "" }, s.added_pages())
                            })
                            .map_err(|e| e.to_string())
                    }
                    "b" => {
                        let p: usize = f[1].parse().unwrap();
                        let (_, bl) = s.blocks(p).unwrap();
                        for (k, b) in bl.iter().enumerate() {
                            println!("  B{k} {:?} {:?} {:?}", b.rect, b.reason, b.text().chars().take(60).collect::<String>());
                        }
                        Ok(format!("{} parágrafos", bl.len()))
                    }
                    "u" => Ok(format!("{:?} págs={} outras={:?}", s.undo(), s.page_count(), s.flow_changes().0)),
                    "r" => Ok(format!("{:?} págs={} outras={:?}", s.redo(), s.page_count(), s.flow_changes().0)),
                    "a" => {
                        // a:página:parágrafo:texto (acrescenta no fim do parágrafo)
                        let p: usize = f[1].parse().unwrap();
                        let b: usize = id(f[2], last);
                        let (_, bl) = s.blocks(p).unwrap();
                        let mut sp = bl[b].spec();
                        let n = sp.text().chars().count();
                        sp.replace_range(n, n, &f[3..].join(":").replace("\\n", "\n"));
                        s.apply(p, b, &sp, true)
                            .map(|r| {
                                let (pg, cc) = s.flow_changes();
                                format!("ok {:?} outras={pg:?} págs={}{} criadas={:?}", r.warnings, s.page_count(), if cc { " (mudou)" } else { "" }, s.added_pages())
                            })
                            .map_err(|e| e.to_string())
                    }
                    "l" => {
                        let p: usize = f[1].parse().unwrap();
                        let objs = s.objects(p).unwrap();
                        for o in &objs {
                            print_obj(o);
                        }
                        Ok(format!("{} objetos", objs.len()))
                    }
                    _ => Err("passo?".into()),
                };
                match r {
                    Ok(m) => println!("{step} {m} ({:.0} ms)", t.elapsed().as_secs_f64() * 1000.0),
                    Err(e) => {
                        println!("ERRO {step}: {e}");
                        std::process::exit(1)
                    }
                }
            }
            if a[2] != "-" {
                let t = Instant::now();
                let res = if raw { s.save_raw(Path::new(&a[2])).map(|_| Default::default()) } else { s.save_verified(Path::new(&a[2]), &mut |_| {}) };
                match res {
                    Ok(rep) => println!("SALVO {rep:?} ({:.0} ms)", t.elapsed().as_secs_f64() * 1000.0),
                    Err(e) => {
                        println!("FALHA {e}");
                        std::process::exit(1)
                    }
                }
            }
        }
        _ => eprintln!("comando?"),
    }
    let _ = edit::font_families;
}

fn print_obj(o: &PdfObject) {
    println!(
        "#{} {} [{:.3} {:.3} {:.3} {:.3}] c=({:.1},{:.1}) {:.1}x{:.1} rot={:.1} flip={} a={:.2} crop={:?} {} b={:.2} c={:.2} borda={:.1} fill={:?} stroke={:?} lw={:.2} px={:?} ours={} {} wrap={:?}/{:?} {:.1}",
        o.id, o.kind, o.rect[0], o.rect[1], o.rect[2], o.rect[3], o.cx, o.cy, o.w, o.h, o.rot, o.flip as u8, o.alpha, o.crop, o.mode,
        o.brightness, o.contrast, o.border, o.fill.map(|c| format!("{c:06X}")), o.stroke.map(|c| format!("{c:06X}")), o.line_width, o.px, o.ours as u8, o.reason, o.wrap, o.wrap_guess, o.wrap_dist
    );
}

fn parse_edit(s: &str) -> ObjEdit {
    let mut e = ObjEdit::default();
    for ins in s.split(';').filter(|x| !x.is_empty()) {
        let g: Vec<&str> = ins.split(',').collect();
        let n = |i: usize| g.get(i).and_then(|x| x.parse::<f32>().ok()).unwrap_or(0.0);
        let col = |i: usize| g.get(i).and_then(|x| u32::from_str_radix(x, 16).ok());
        match g[0] {
            "F" => e.frame = Some((n(1), n(2), n(3), n(4), n(5), n(6) != 0.0)),
            "C" => e.crop = Some([n(1), n(2), n(3), n(4)]),
            "A" => e.alpha = Some(n(1)),
            "M" => e.mode = Some(g[1].to_string()),
            "L" => e.levels = Some((n(1), n(2))),
            "B" => e.border = Some((n(1), col(2).unwrap_or(0))),
            "P" => e.fill = Some(col(1)),
            "S" => e.stroke = Some(col(1)),
            "W" => e.line_width = Some(n(1)),
            "D" => e.dashed = Some(n(1) != 0.0),
            "Z" => e.z = Some(g[1].to_string()),
            "X" => e.delete = true,
            "I" => e.replace_image = Some(PathBuf::from(g[1])),
            "0" => e.reset = true,
            "R" => e.wrap = Some((g[1].to_string(), if g.len() > 2 { n(2) } else { 9.0 })),
            _ => panic!("instrução {ins}"),
        }
    }
    e
}
