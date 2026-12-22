//! "Abrir com" e app padrão no Windows. Scripts do sistema (BAT, REG...) nunca
//! entram como tipo associado: abrir continua sendo executar, e o FiTXT
//! aparece como "Editar com o FiTXT" no menu de contexto.

use filume_core as core;

pub const APP: &str = "FiTXT";
pub const KEY: &str = "txt.assoc";
/// Recurso de ícone dos arquivos de texto no executável.
const ICON: i32 = 2;

const TYPES: &[(&str, &str)] = &[
    (".txt", "Documento de texto"),
    (".log", "Arquivo de log"),
    (".nfo", "Arquivo de informações"),
    (".md", "Documento Markdown"),
    (".markdown", "Documento Markdown"),
    (".json", "Dados JSON"),
    (".jsonl", "Dados JSON"),
    (".xml", "Documento XML"),
    (".yaml", "Dados YAML"),
    (".yml", "Dados YAML"),
    (".toml", "Configuração TOML"),
    (".ini", "Configuração"),
    (".cfg", "Configuração"),
    (".conf", "Configuração"),
    (".properties", "Configuração"),
    (".css", "Folha de estilos"),
    (".js", "Código JavaScript"),
    (".ts", "Código TypeScript"),
    (".tsx", "Código TypeScript"),
    (".jsx", "Código JavaScript"),
    (".py", "Código Python"),
    (".rs", "Código Rust"),
    (".c", "Código C"),
    (".h", "Cabeçalho C"),
    (".cpp", "Código C++"),
    (".hpp", "Cabeçalho C++"),
    (".cs", "Código C#"),
    (".java", "Código Java"),
    (".kt", "Código Kotlin"),
    (".go", "Código Go"),
    (".dart", "Código Dart"),
    (".php", "Código PHP"),
    (".rb", "Código Ruby"),
    (".lua", "Código Lua"),
    (".sql", "Script SQL"),
    (".sh", "Script de shell"),
    (".diff", "Diferenças"),
    (".patch", "Diferenças"),
    (".tex", "Documento TeX"),
];

const VERB_TYPES: &[&str] = &[".bat", ".cmd", ".ps1", ".reg", ".vbs", ".html", ".htm", ".svg", ".csv", ".tsv", ".srt", ".vtt", ".ass"];
const VERB: &str = "FiTXT.Editar";

fn specs() -> Vec<core::assoc::Spec<'static>> {
    TYPES
        .iter()
        .map(|(ext, name)| core::assoc::Spec {
            ext,
            progid: Box::leak(format!("FiLume.FiTXT{ext}").into_boxed_str()),
            app_name: APP,
            type_name: name,
            description: "Ler e editar textos",
            icon: ICON,
        })
        .collect()
}

#[derive(Clone, Copy, Default)]
pub struct Summary {
    pub registered: bool,
    pub defaults: usize,
    pub total: usize,
    /// O TXT, que é o que a maioria quer.
    pub txt: bool,
}

pub fn summary() -> Summary {
    let mut s = Summary { total: TYPES.len(), ..Default::default() };
    for (i, sp) in specs().iter().enumerate() {
        let st = core::assoc::state(sp);
        if i == 0 {
            (s.registered, s.txt) = (st.registered, st.is_default);
        }
        s.defaults += st.is_default as usize;
    }
    s
}

pub fn set(on: bool) -> Result<(), String> {
    let mut r = Ok(());
    for s in specs() {
        if let Err(e) = if on { core::assoc::register(&s) } else { core::assoc::unregister(&s) } {
            r = Err(e);
        }
    }
    if let Err(e) = core::assoc::shell_verb(VERB_TYPES, VERB, "Editar com o FiTXT", on) {
        r = Err(e);
    }
    let _ = core::settings::set_bool(KEY, on);
    r
}

/// A pasta do programa mudou desde o registro: refaz.
pub fn refresh() {
    if core::assoc::supported() && core::settings::get_bool(KEY, false) {
        let stale = specs().iter().any(|s| {
            let st = core::assoc::state(s);
            !st.registered || !st.current_exe || !st.current_icon
        });
        if stale {
            let _ = set(true);
        }
    }
}
