//! pdfdocx_cli entrada.pdf saida.docx — PDF → Word (teste do conversor).
use filume_core::convert::pdfdocx;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let t0 = std::time::Instant::now();
    match pdfdocx::convert(std::path::Path::new(&a[1]), &pdfdocx::Options::default(), &mut |_| true) {
        Ok((data, rep)) => {
            pdfdocx::verify(&data).expect("pacote");
            std::fs::write(&a[2], &data).unwrap();
            eprintln!("{:?} em {:.2}s", rep, t0.elapsed().as_secs_f32());
        }
        Err(e) => {
            eprintln!("erro: {e}");
            std::process::exit(1);
        }
    }
}
