//! blocks_dump in.pdf [página] — parágrafos, tabelas e objetos de uma página (diagnóstico).
use filume_core::edit::Session;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let ses = Session::open(std::path::Path::new(&a[1]), None).expect("abrir");
    let pages: Vec<usize> = match a.get(2) { Some(p) => vec![p.parse().unwrap()], None => (0..ses.page_count()).collect() };
    for page in pages {
        let (info, blocks) = ses.blocks(page).unwrap();
        println!("== página {page} {}x{} rot {} tabelas {}", info.width, info.height, info.rotation, info.tables.len());
        for t in &info.tables {
            println!("G{} {:?} {}x{} cols {:?} rows {:?}", t.id, t.rect, t.rows, t.cols, t.col_edges, t.row_edges);
        }
        for b in &blocks {
            let r = b.rect;
            println!("B{} [{:.0} {:.0} {:.0} {:.0}] {:?} lh {:.2} ind {:.1} cell {:?}", b.id, r[0] * info.width, r[1] * info.height, r[2] * info.width, r[3] * info.height, b.align, b.line_height, b.indent, b.cell.map(|c| (c.table, c.r0, c.c0, c.r1, c.c1)));
            let l = &b.layout; if l.list > 0 || l.rotated { println!("   lista {} «{}» mx {:.0} tx {:.0} rot {}", l.list, l.marker, l.marker_x * info.width, l.text_x * info.width, l.rotated); }
            for t in &l.lines { println!("   ‖ {:.0}-{:.0} base {:.1} sz {:.1}{}", t.x0 * info.width, t.x1 * info.width, t.base * info.height, t.size, if t.hard { " ⏎" } else { "" }); }
            for x in &b.runs {
                println!("   «{}» {} {:.1} b{} i{} u{} #{:06x} {:?}", x.text.replace('\n', "⏎"), x.family, x.size, x.bold as u8, x.italic as u8, x.underline as u8, x.color, x.link);
            }
        }
        for l in &info.links { println!("A{} {:?} {} {} blk {}", l.id, l.rect, l.subtype, l.target, l.block); }
        for o in ses.objects(page).unwrap_or_default() {
            println!("O{} {} [{:.3} {:.3} {:.3} {:.3}] paints {} fill {:?} stroke {:?} lw {} wrap '{}' guess '{}'", o.id, o.kind, o.rect[0], o.rect[1], o.rect[2], o.rect[3], o.paints, o.fill.map(|c| format!("{c:06x}")), o.stroke.map(|c| format!("{c:06x}")), o.line_width, o.wrap, o.wrap_guess);
        }
    }
}
