//! Teste manual: protect <entrada> <saída> [--user S] [--owner S] [--pw S] [--alg 0|1|2]
//!   [--print 0|1|2] [--deny copy,modify,annotate,forms,assemble,access] [--plain-meta] [--remove] [--info]
use filume_core::protect::*;
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let get = |k: &str| a.iter().position(|x| x == k).map(|i| a[i + 1].clone());
    let has = |k: &str| a.iter().any(|x| x == k);
    let pw = get("--pw");
    if has("--info") {
        match info(Path::new(&a[0]), pw.as_deref()) {
            Ok(i) => println!("{i:?}"),
            Err(e) => println!("erro: {e}"),
        }
        return;
    }
    let (i, o) = (Path::new(&a[0]), Path::new(&a[1]));
    let r = if has("--remove") {
        remove(i, pw.as_deref(), o, |_| {})
    } else {
        let mut op = Options { user_password: get("--user").unwrap_or_default(), owner_password: get("--owner").unwrap_or_default(), ..Default::default() };
        op.algorithm = Algorithm::from_code(get("--alg").map_or(0, |s| s.parse().unwrap()));
        if let Some(p) = get("--print") {
            op.perms.print = p.parse().unwrap();
        }
        for d in get("--deny").unwrap_or_default().split(',') {
            match d {
                "copy" => op.perms.copy = 0,
                "modify" => op.perms.modify = 0,
                "annotate" => op.perms.annotate = 0,
                "forms" => op.perms.fill_forms = 0,
                "assemble" => op.perms.assemble = 0,
                "access" => op.perms.accessibility = 0,
                _ => {}
            }
        }
        op.encrypt_metadata = !has("--plain-meta");
        pdf(i, pw.as_deref(), o, &op, |_| {})
    };
    match r {
        Ok(()) => println!("ok"),
        Err(e) => println!("erro: {e}"),
    }
}
