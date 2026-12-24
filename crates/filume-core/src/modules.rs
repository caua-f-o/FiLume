//! Módulos e atualização do FiLume pelas versões publicadas no GitHub.
//!
//! O pacote principal traz só a central (FiLume.exe). Os apps (FiPDF,
//! FiPlay, FiMotion) e os motores (NAPS2/PDFium, libmpv, whisper...) são módulos
//! baixados sob demanda, e tudo se atualiza pelo mesmo caminho.
//!
//! Os módulos ficam numa versão fixa do GitHub, a `modulos` (o canal de
//! módulos): os .zip de cada compilação e o arquivo `filume-manifest.json`,
//! que lista os módulos: versão, número de compilação (`build`, só cresce),
//! endereço do .zip, tamanho e SHA-256, e de quais outros módulos depende.
//! Um módulo que não mudou continua apontando para o mesmo .zip: só se baixa
//! o que mudou. Os apps e motores podem ser atualizados sem uma versão nova
//! da central. As versões numeradas (V1.0, V1.1...) trazem só os pacotes para
//! baixar (a central e o completo) e uma cópia do manifesto, lida pelas
//! centrais antigas e quando o canal não responde.
//!
//! Instalação:
//! 1. baixa o .zip para `data/updates` (retoma se a conexão cair) e confere
//!    o tamanho e o SHA-256;
//! 2. extrai numa pasta de preparo dentro da pasta do FiLume (o zip confere
//!    o CRC de cada arquivo);
//! 3. troca os arquivos: o antigo é renomeado para `*.filume-old` (o Windows
//!    deixa renomear um .exe ou .dll em uso) e o novo entra no lugar; se algo
//!    falhar no meio, tudo volta como estava;
//! 4. registra em `modules.json` (na pasta do FiLume) o que ficou instalado;
//! 5. os `*.filume-old` são apagados na hora ou, se ainda estiverem em uso,
//!    na próxima abertura de um app ([`cleanup`]).

use crate::{data_dir, ffi, last_error, path_c, to_c, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Repositório oficial.
pub const REPO: &str = "caua-f-o/FiLume";
pub const MANIFEST_FILE: &str = "filume-manifest.json";
/// Versão fixa do GitHub que guarda os módulos (o canal de módulos).
pub const CHANNEL: &str = "modulos";
const STATE_FILE: &str = "modules.json";
const OLD_SUFFIX: &str = ".filume-old";
const STAGING: &str = ".filume-staging";
const LOCK: &str = ".filume-install.lock";

/// De onde vêm as versões.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// Versões publicadas no GitHub (pacotes oficiais).
    GitHub,
    /// Servidor de testes (`FILUME_UPDATE_BASE=http://...`).
    Http(String),
    /// Pasta local com o manifesto e os .zip (versões de desenvolvimento:
    /// `FiLume-modulos` ao lado da pasta do FiLume).
    Folder(PathBuf),
}

/// Origem gravada na compilação (`FILUME_UPDATE_SOURCE`, usada pelo
/// tools/package.sh nas versões de desenvolvimento); vazia = GitHub.
const BUILD_SOURCE: Option<&str> = option_env!("FILUME_UPDATE_SOURCE");

/// Origem atual: `FILUME_UPDATE_BASE` (testes) > a da compilação > GitHub.
pub fn source() -> Source {
    let s = std::env::var("FILUME_UPDATE_BASE")
        .ok()
        .or_else(|| BUILD_SOURCE.map(str::to_string))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    match s {
        None => Source::GitHub,
        Some(s) if s.starts_with("http://") || s.starts_with("https://") => Source::Http(s.trim_end_matches('/').to_string()),
        Some(s) => {
            let p = PathBuf::from(&s);
            Source::Folder(if p.is_absolute() { p } else { install_dir().join(p) })
        }
    }
}

/// Versão de desenvolvimento (não baixa do GitHub).
pub fn is_dev() -> bool {
    source() != Source::GitHub
}

/// Texto para mostrar de onde vêm as versões.
pub fn source_label() -> String {
    match source() {
        Source::GitHub => format!("github.com/{REPO}"),
        Source::Http(u) => u,
        Source::Folder(p) => p.display().to_string(),
    }
}

/// Manifesto atual: o do canal de módulos.
pub fn manifest_url() -> String {
    manifest_urls().remove(0)
}

/// Onde procurar o manifesto, em ordem: o canal de módulos e, se ele não
/// existir, a cópia na versão mais recente (como nas centrais antigas).
pub fn manifest_urls() -> Vec<String> {
    match source() {
        Source::GitHub => vec![
            format!("https://github.com/{REPO}/releases/download/{CHANNEL}/{MANIFEST_FILE}"),
            format!("https://github.com/{REPO}/releases/latest/download/{MANIFEST_FILE}"),
        ],
        Source::Http(b) => vec![format!("{b}/{CHANNEL}/{MANIFEST_FILE}"), format!("{b}/{MANIFEST_FILE}")],
        Source::Folder(d) => vec![d.join(MANIFEST_FILE).display().to_string()],
    }
}

/// Os .zip só podem vir do repositório oficial (ou da origem de testes).
fn allowed_url(url: &str) -> bool {
    match source() {
        Source::GitHub => url.starts_with(&format!("https://github.com/{REPO}/releases/download/")) && !url.contains("..") && !url.contains('\\'),
        Source::Http(b) => url.starts_with(&format!("{b}/")) && !url.contains("..") && !url.contains('\\'),
        // na pasta: só um nome de arquivo, sem caminhos
        Source::Folder(_) => !url.is_empty() && !url.contains(['/', '\\', ':']) && url != "." && url != "..",
    }
}

// ------------------------------------------------------------------ tipos

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A central (FiLume.exe): o próprio atualizador.
    Base,
    App,
    Engine,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Module {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    #[serde(default)]
    pub description: String,
    /// Versão para mostrar.
    pub version: String,
    /// Número da compilação: cresce a cada mudança do módulo.
    pub build: u32,
    pub url: String,
    /// Tamanho do .zip (bytes).
    pub size: u64,
    pub sha256: String,
    /// Espaço ocupado depois de instalado.
    #[serde(default)]
    pub installed_size: u64,
    /// Módulos necessários (instalados junto).
    #[serde(default)]
    pub requires: Vec<String>,
    /// Arquivos de versões antigas a remover (ex.: FiVideo.exe).
    #[serde(default)]
    pub obsolete: Vec<String>,
    /// Executável principal (apps), relativo à pasta do FiLume.
    #[serde(default)]
    pub exe: String,
    /// App dividido em dois: quem tem `id` numa compilação anterior a
    /// `below` recebe também este módulo junto com as atualizações (ex.: o
    /// FiMotion era o player; o player virou o FiPlay e o FiMotion, o editor).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inherit: Vec<Inherit>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Inherit {
    pub id: String,
    pub below: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    /// Versão do FiLume.
    pub version: String,
    #[serde(default)]
    pub published: String,
    /// Novidades (texto simples).
    #[serde(default)]
    pub notes: String,
    pub modules: Vec<Module>,
}

impl Manifest {
    pub fn get(&self, id: &str) -> Option<&Module> {
        self.modules.iter().find(|m| m.id == id)
    }

    pub fn parse(text: &str) -> Result<Manifest> {
        let m: Manifest = serde_json::from_str(text).map_err(|e| format!("Lista de versões inválida: {e}"))?;
        if m.format != 1 {
            return Err("Esta versão do FiLume é antiga demais para ler a lista de atualizações. Baixe o pacote novo no site do FiLume.".into());
        }
        let mut ids = BTreeSet::new();
        for x in &m.modules {
            if !ids.insert(x.id.as_str()) {
                return Err(format!("Lista de versões inválida: módulo repetido ({})", x.id));
            }
            if !allowed_url(&x.url) {
                return Err(format!("Lista de versões inválida: endereço fora do repositório oficial ({})", x.id));
            }
            if x.sha256.len() != 64 || !x.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!("Lista de versões inválida: soma de verificação ({})", x.id));
            }
        }
        for x in &m.modules {
            for r in &x.requires {
                if !ids.contains(r.as_str()) {
                    return Err(format!("Lista de versões inválida: {} depende de {r}, que não está na lista", x.id));
                }
            }
        }
        Ok(m)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InstalledModule {
    pub version: String,
    pub build: u32,
    /// Arquivos (relativos à pasta do FiLume, com "/").
    pub files: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Installed {
    pub modules: BTreeMap<String, InstalledModule>,
}

impl Installed {
    pub fn get(&self, id: &str) -> Option<&InstalledModule> {
        self.modules.get(id)
    }
    pub fn has(&self, id: &str) -> bool {
        self.modules.contains_key(id)
    }
}

/// Nome e tipo conhecidos localmente (para mostrar sem a lista publicada).
pub fn known(id: &str) -> (String, Kind) {
    let (n, k) = match id {
        "filume" => ("FiLume (central)", Kind::Base),
        "fipdf" => ("FiPDF", Kind::App),
        "fivid" => ("FiPlay", Kind::App),
        "fimotion" => ("FiMotion", Kind::App),
        "fiimg" => ("FiIMG", Kind::App),
        "ficonv" => ("FiTo", Kind::App),
        "fitxt" => ("FiTXT", Kind::App),
        "engine-naps2" => ("Motor de PDF e digitalização", Kind::Engine),
        "engine-heif" => ("Suporte a HEIC/HEIF", Kind::Engine),
        "engine-mpv" => ("Motor de vídeo", Kind::Engine),
        "engine-whisper" => ("Reconhecimento de fala", Kind::Engine),
        "engine-ffmpeg" => ("Motor de edição de vídeo", Kind::Engine),
        "engine-ai" => ("Motor de IA", Kind::Engine),
        "engine-upscale" => ("Ampliação com IA", Kind::Engine),
        "engine-matte" => ("Remoção de fundo com IA", Kind::Engine),
        "engine-faces" => ("Restauração de rostos com IA", Kind::Engine),
        "engine-office" => ("Documentos do Office", Kind::Engine),
        "engine-spell" => ("Corretor ortográfico", Kind::Engine),
        _ => (id, if id.starts_with("engine-") { Kind::Engine } else { Kind::App }),
    };
    (n.to_string(), k)
}

/// Módulo que traz um app do registro (id do app → id do módulo).
pub fn module_for_app(app_id: &str) -> Option<&'static str> {
    match app_id {
        "filume.pdf" => Some("fipdf"),
        "filume.video" => Some("fivid"),
        "filume.motion" => Some("fimotion"),
        "filume.image" => Some("fiimg"),
        "filume.convert" => Some("ficonv"),
        "filume.text" => Some("fitxt"),
        _ => None,
    }
}

// ------------------------------------------------------------------ pastas

/// Pasta do FiLume (a do executável; `FILUME_INSTALL_DIR` troca, para testes).
pub fn install_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("FILUME_INSTALL_DIR") {
        return PathBuf::from(d);
    }
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("."))
}

/// Onde os .zip baixados ficam até serem instalados.
pub fn downloads_dir() -> PathBuf {
    data_dir().join("updates")
}

fn rel(p: &Path, root: &Path) -> Option<String> {
    let r = p.strip_prefix(root).ok()?;
    let parts: Vec<String> = r.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() => walk(&p, out),
            Ok(_) => out.push(p),
            Err(_) => {}
        }
    }
}

fn files_under(root: &Path, sub: &str) -> Vec<String> {
    let mut v = Vec::new();
    walk(&root.join(sub), &mut v);
    v.iter().filter_map(|p| rel(p, root)).filter(|r| !r.contains(OLD_SUFFIX)).collect()
}

/// Nome do executável neste sistema ("FiPDF.exe" vira "FiPDF" fora do Windows).
pub fn exe_name(exe: &str) -> String {
    if cfg!(windows) {
        exe.to_string()
    } else {
        exe.trim_end_matches(".exe").to_string()
    }
}

// ------------------------------------------------------------------ estado

/// O que está instalado. Sem `modules.json` (pacote completo antigo),
/// deduz pelos arquivos presentes, com `build` 0 (qualquer versão publicada
/// é mais nova).
pub fn installed() -> Installed {
    let root = install_dir();
    if let Ok(t) = std::fs::read_to_string(root.join(STATE_FILE)) {
        if let Ok(s) = serde_json::from_str::<Installed>(&t) {
            return s;
        }
    }
    let mut s = Installed::default();
    let mut add = |id: &str, files: Vec<String>| {
        if !files.is_empty() {
            s.modules.insert(id.into(), InstalledModule { version: "0.1.0".into(), build: 0, files });
        }
    };
    // pacotes antigos são de Windows: aceita "X.exe" e o nome local
    let found = |f: &str| [f.to_string(), exe_name(f)].into_iter().find(|n| root.join(n).is_file());
    if let Some(f) = found("FiLume.exe") {
        add("filume", vec![f]);
    }
    if let Some(f) = found("FiPDF.exe") {
        let mut v = vec![f];
        v.extend(files_under(&root, "fonts"));
        add("fipdf", v);
    }
    // FiVideo.exe e o FiMotion.exe dessa época eram o player: o "inherit" do
    // FiPlay na lista publicada traz o player de volta junto com o editor
    let motion: Vec<String> = ["FiVideo.exe", "FiMotion.exe"].iter().filter_map(|f| found(f)).collect();
    add("fimotion", motion);
    // o player se chamou FiVID até a V1.1 (o id do módulo continua "fivid")
    if let Some(f) = found("FiPlay.exe").or_else(|| found("FiVID.exe")) {
        add("fivid", vec![f]);
    }
    if let Some(f) = found("FiIMG.exe") {
        add("fiimg", vec![f]);
    }
    // o conversor se chamou FiConverter até virar FiTo (o id do módulo continua "ficonv")
    if let Some(f) = found("FiTo.exe").or_else(|| found("FiConverter.exe")) {
        add("ficonv", vec![f]);
    }
    if let Some(f) = found("FiTXT.exe") {
        add("fitxt", vec![f]);
    }
    for (dir, id) in [("engines/naps2", "engine-naps2"), ("engines/mpv", "engine-mpv"), ("engines/whisper", "engine-whisper"), ("engines/heif", "engine-heif"), ("engines/ffmpeg", "engine-ffmpeg"), ("engines/ai/upscale", "engine-upscale"), ("engines/ai/matte", "engine-matte"), ("engines/ai/faces", "engine-faces"), ("engines/office", "engine-office"), ("engines/spell", "engine-spell")] {
        add(id, files_under(&root, dir));
    }
    // o Motor de IA é a pasta engines/ai sem as subpastas dos modelos
    let ai: Vec<String> = files_under(&root, "engines/ai")
        .into_iter()
        .filter(|f| !f.starts_with("engines/ai/upscale/") && !f.starts_with("engines/ai/matte/") && !f.starts_with("engines/ai/faces/"))
        .collect();
    add("engine-ai", ai);
    s
}

fn save_installed(s: &Installed) -> Result<()> {
    let root = install_dir();
    let tmp = root.join(format!("{STATE_FILE}.tmp"));
    let text = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, text).map_err(|e| format!("Não foi possível gravar na pasta do FiLume: {e}"))?;
    std::fs::rename(&tmp, root.join(STATE_FILE)).map_err(|e| format!("Não foi possível gravar na pasta do FiLume: {e}"))
}

// ------------------------------------------------------------------ consulta

/// Baixa a lista de módulos da versão mais recente publicada.
pub fn fetch_manifest() -> Result<Manifest> {
    if let Source::Folder(d) = source() {
        let p = d.join(MANIFEST_FILE);
        let text = std::fs::read_to_string(&p).map_err(|_| format!("Nenhuma versão de desenvolvimento encontrada em {}.", d.display()))?;
        return Manifest::parse(&text);
    }
    let dir = downloads_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Não foi possível criar {}: {e}", dir.display()))?;
    let dest = dir.join(MANIFEST_FILE);
    let mut part = dest.clone().into_os_string();
    part.push(".part");
    let part = PathBuf::from(part);
    let d = path_c(&dest)?;
    // o canal primeiro; só um 404 (canal ainda não criado) passa para a cópia
    for url in manifest_urls() {
        let _ = std::fs::remove_file(&part); // nunca retoma: é sempre o manifesto atual
        let _ = std::fs::remove_file(&dest);
        let u = to_c(&url);
        let r = unsafe { ffi::fl_download(u.as_ptr(), d.as_ptr(), std::ptr::null(), None, std::ptr::null_mut()) };
        if r != 0 {
            let e = last_error();
            if e.contains("404") {
                continue;
            }
            return Err(format!("Não foi possível consultar as atualizações: {e}"));
        }
        let text = std::fs::read_to_string(&dest).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&dest);
        return Manifest::parse(&text);
    }
    Err("Ainda não há nenhuma versão publicada para baixar.".into())
}

/// Módulos instalados com versão nova publicada (e dependências novas que
/// eles passaram a exigir), em ordem de instalação.
pub fn updates(m: &Manifest, inst: &Installed) -> Vec<Module> {
    let mut ids: Vec<&str> = m
        .modules
        .iter()
        .filter(|x| inst.get(&x.id).map_or(false, |i| x.build > i.build))
        .map(|x| x.id.as_str())
        .collect();
    // herdeiros de um app dividido, ao lado dele
    for x in &m.modules {
        if !inst.has(&x.id) && x.inherit.iter().any(|h| inst.get(&h.id).is_some_and(|i| i.build < h.below)) {
            let at = ids.iter().position(|i| x.inherit.iter().any(|h| h.id == *i)).map_or(ids.len(), |p| p + 1);
            ids.insert(at, x.id.as_str());
        }
    }
    plan(m, &ids, inst).unwrap_or_default()
}

/// O que instalar para ter `ids` (com as dependências que faltam ou estão
/// desatualizadas), dependências primeiro.
pub fn plan(m: &Manifest, ids: &[&str], inst: &Installed) -> Result<Vec<Module>> {
    fn visit<'a>(m: &'a Manifest, id: &str, inst: &Installed, seen: &mut Vec<String>, out: &mut Vec<Module>, depth: usize) -> Result<()> {
        if depth > 16 {
            return Err("Dependências em ciclo na lista de versões".into());
        }
        let x = m.get(id).ok_or_else(|| format!("O módulo \"{id}\" não está disponível nesta versão."))?;
        for r in &x.requires {
            visit(m, r, inst, seen, out, depth + 1)?;
        }
        if !seen.iter().any(|s| s == id) {
            seen.push(id.to_string());
            if inst.get(id).map_or(true, |i| x.build > i.build) {
                out.push(x.clone());
            }
        }
        Ok(())
    }
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for id in ids {
        visit(m, id, inst, &mut seen, &mut out, 0)?;
    }
    Ok(out)
}

/// Módulos instalados que dependem de `id`.
pub fn dependents(m: Option<&Manifest>, inst: &Installed, id: &str) -> Vec<String> {
    let Some(m) = m else { return Vec::new() };
    inst.modules.keys().filter(|k| m.get(k).map_or(false, |x| x.requires.iter().any(|r| r == id))).cloned().collect()
}

// ------------------------------------------------------------------ instalação

#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    /// Baixando o módulo `index` de `count`.
    Download { name: String, index: usize, count: usize, done: u64, total: u64 },
    Extract { name: String, index: usize, count: usize, done: usize, total: usize },
    Apply { name: String, index: usize, count: usize },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub cancelled: bool,
    /// Módulos instalados/atualizados.
    pub installed: Vec<String>,
    /// A central foi atualizada: reabra o FiLume.
    pub restart: bool,
}

/// Trava para não haver duas instalações ao mesmo tempo (central e app).
struct Lock(PathBuf);

impl Lock {
    fn take(root: &Path) -> Result<Lock> {
        let p = root.join(LOCK);
        for _ in 0..2 {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
                Ok(_) => return Ok(Lock(p)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // trava esquecida (o app fechou no meio): vale por 2 horas
                    let old = std::fs::metadata(&p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map_or(true, |d| d.as_secs() > 7200);
                    if old {
                        let _ = std::fs::remove_file(&p);
                        continue;
                    }
                    return Err("Outra instalação do FiLume está em andamento. Aguarde terminar.".into());
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    return Err(format!("A pasta do FiLume ({}) não aceita gravação. Mova o FiLume para uma pasta sua (Documentos, por exemplo) para instalar e atualizar.", root.display()))
                }
                Err(e) => return Err(format!("Não foi possível gravar na pasta do FiLume: {e}")),
            }
        }
        Err("Outra instalação do FiLume está em andamento.".into())
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Baixa um .zip com retomada e conferência. `Ok(None)` = cancelado.
fn download(m: &Module, mut progress: impl FnMut(u64, u64) -> bool) -> Result<Option<PathBuf>> {
    extern "C" fn cb(user: *mut c_void, done: u64, total: u64) -> i32 {
        let f = unsafe { &mut *(user as *mut &mut dyn FnMut(u64, u64) -> bool) };
        f(done, total) as i32
    }
    let dir = downloads_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Não foi possível criar {}: {e}", dir.display()))?;
    let file = m.url.rsplit('/').next().unwrap_or("modulo.zip");
    let dest = dir.join(file);
    // já baixado (instalação anterior interrompida depois do download)?
    if std::fs::metadata(&dest).map(|x| x.len() == m.size).unwrap_or(false) {
        if crate::sha256_file(&dest).map_or(false, |h| h.eq_ignore_ascii_case(&m.sha256)) {
            return Ok(Some(dest));
        }
        let _ = std::fs::remove_file(&dest);
    }
    if let Source::Folder(src) = source() {
        return copy_local(m, &src.join(&m.url), &dest, &mut progress);
    }
    let size = m.size;
    let mut f: &mut dyn FnMut(u64, u64) -> bool = &mut |d, t| progress(d, if t == 0 { size } else { t });
    let user = &mut f as *mut &mut dyn FnMut(u64, u64) -> bool as *mut c_void;
    let (url, d, sha) = (to_c(&m.url), path_c(&dest)?, to_c(&m.sha256));
    let r = unsafe { ffi::fl_download(url.as_ptr(), d.as_ptr(), sha.as_ptr(), Some(cb), user) };
    match r {
        0 => {}
        1 => return Ok(None),
        _ => return Err(format!("Falha ao baixar {}: {}", m.name, last_error())),
    }
    let got = std::fs::metadata(&dest).map(|x| x.len()).unwrap_or(0);
    if got != m.size {
        let _ = std::fs::remove_file(&dest);
        return Err(format!("O download de {} veio com tamanho errado ({got} de {} bytes). Tente de novo.", m.name, m.size));
    }
    Ok(Some(dest))
}

/// "Download" de uma versão de desenvolvimento: cópia da pasta local, com
/// progresso, cancelamento e a mesma conferência (tamanho e SHA-256).
fn copy_local(m: &Module, src: &Path, dest: &Path, progress: &mut impl FnMut(u64, u64) -> bool) -> Result<Option<PathBuf>> {
    use std::io::{Read, Write};
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let mut r = std::fs::File::open(src).map_err(|e| format!("{} não encontrado em {}: {e}", m.name, src.display()))?;
    let mut w = std::fs::File::create(&part).map_err(|e| format!("Não foi possível gravar {}: {e}", part.display()))?;
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        let n = r.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        if !progress(done, m.size) {
            drop(w);
            let _ = std::fs::remove_file(&part);
            return Ok(None);
        }
    }
    drop(w);
    let ok = done == m.size && crate::sha256_file(&part).map_or(false, |h| h.eq_ignore_ascii_case(&m.sha256));
    if !ok {
        let _ = std::fs::remove_file(&part);
        return Err(format!("Falha ao baixar {}: o arquivo está corrompido (soma de verificação diferente)", m.name));
    }
    std::fs::rename(&part, dest).map_err(|e| e.to_string())?;
    Ok(Some(dest.to_path_buf()))
}

/// Rótulo de versão a partir da versão do Cargo: "1.0.0" → "V1.0", "1.2.3" → "V1.2.3".
pub fn version_label(v: &str) -> String {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let v = v.strip_suffix(".0").filter(|r| r.matches('.').count() == 1).unwrap_or(v);
    format!("V{v}")
}

/// Versão deste FiLume, no formato das versões publicadas ("V1.0").
pub fn app_version() -> String {
    version_label(env!("CARGO_PKG_VERSION"))
}

/// Caminho seguro dentro da pasta (sem "..", sem caminho absoluto).
fn safe_rel(name: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for c in name.components() {
        match c {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Extrai o .zip na pasta de preparo; devolve a lista de arquivos.
fn extract(zip_path: &Path, dest: &Path, mut progress: impl FnMut(usize, usize) -> bool) -> Result<Option<Vec<String>>> {
    let f = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(std::io::BufReader::new(f)).map_err(|e| format!("Arquivo baixado danificado: {e}"))?;
    let n = z.len();
    let mut files = Vec::new();
    let mut buf = vec![0u8; 1 << 16];
    for i in 0..n {
        let mut e = z.by_index(i).map_err(|e| format!("Arquivo baixado danificado: {e}"))?;
        let Some(name) = e.enclosed_name().as_deref().and_then(safe_rel) else {
            return Err(format!("Arquivo baixado com caminho inválido: {}", e.name()));
        };
        if e.is_dir() {
            continue;
        }
        if name.contains(OLD_SUFFIX) || name.starts_with(STAGING) || name == STATE_FILE || name == LOCK {
            return Err(format!("Arquivo baixado com nome reservado: {name}"));
        }
        let out = dest.join(&name);
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p).map_err(|e| format!("Não foi possível extrair: {e}"))?;
        }
        let mut w = std::fs::File::create(&out).map_err(|e| format!("Não foi possível extrair {name}: {e}"))?;
        // ler até o fim faz o zip conferir o CRC32 do arquivo
        loop {
            let k = e.read(&mut buf).map_err(|err| format!("Arquivo baixado danificado ({name}): {err}"))?;
            if k == 0 {
                break;
            }
            std::io::Write::write_all(&mut w, &buf[..k]).map_err(|err| format!("Disco cheio ou sem permissão ({name}): {err}"))?;
        }
        files.push(name);
        if !progress(i + 1, n) {
            return Ok(None);
        }
    }
    if files.is_empty() {
        return Err("O módulo baixado está vazio.".into());
    }
    Ok(Some(files))
}

/// Tira um arquivo do caminho (renomeia para *.filume-old). Devolve o novo nome.
fn move_aside(p: &Path) -> std::io::Result<PathBuf> {
    let base = p.as_os_str().to_owned();
    for i in 0..100 {
        let mut s = base.clone();
        s.push(OLD_SUFFIX);
        if i > 0 {
            s.push(format!("{i}"));
        }
        let old = PathBuf::from(s);
        if old.exists() && std::fs::remove_file(&old).is_err() {
            continue; // uma cópia antiga ainda em uso: usa outro nome
        }
        std::fs::rename(p, &old)?;
        return Ok(old);
    }
    Err(std::io::Error::other("muitos arquivos antigos em uso"))
}

/// Troca os arquivos de um módulo pelos da pasta de preparo. Se algo falhar,
/// desfaz o que já tinha trocado.
fn apply(root: &Path, stage: &Path, files: &[String], remove: &[String]) -> Result<Vec<PathBuf>> {
    let mut done: Vec<(PathBuf, Option<PathBuf>)> = Vec::new(); // (destino, antigo)
    let mut removed: Vec<(PathBuf, PathBuf)> = Vec::new();
    let rollback = |done: &mut Vec<(PathBuf, Option<PathBuf>)>, removed: &mut Vec<(PathBuf, PathBuf)>| {
        for (dst, old) in done.drain(..).rev() {
            let _ = move_aside(&dst);
            if let Some(o) = old {
                let _ = std::fs::rename(&o, &dst);
            }
        }
        for (dst, old) in removed.drain(..).rev() {
            let _ = std::fs::rename(&old, &dst);
        }
    };
    for f in files {
        let dst = root.join(f);
        if let Some(p) = dst.parent() {
            if let Err(e) = std::fs::create_dir_all(p) {
                rollback(&mut done, &mut removed);
                return Err(format!("Não foi possível criar {}: {e}", p.display()));
            }
        }
        let old = if dst.exists() {
            match move_aside(&dst) {
                Ok(o) => Some(o),
                Err(e) => {
                    rollback(&mut done, &mut removed);
                    return Err(format!("Não foi possível substituir {f}: {e}. Feche os apps do FiLume e tente de novo."));
                }
            }
        } else {
            None
        };
        if let Err(e) = std::fs::rename(stage.join(f), &dst) {
            if let Some(o) = &old {
                let _ = std::fs::rename(o, &dst);
            }
            rollback(&mut done, &mut removed);
            return Err(format!("Não foi possível instalar {f}: {e}"));
        }
        done.push((dst, old));
    }
    for f in remove {
        let dst = root.join(f);
        if dst.is_file() {
            if let Ok(o) = move_aside(&dst) {
                removed.push((dst, o));
            }
        }
    }
    let mut olds: Vec<PathBuf> = done.into_iter().filter_map(|(_, o)| o).collect();
    olds.extend(removed.into_iter().map(|(_, o)| o));
    Ok(olds)
}

/// Apaga pastas que ficaram vazias depois de remover arquivos.
fn prune_dirs(root: &Path, files: &[String]) {
    let mut dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for f in files {
        let mut p = root.join(f);
        while let Some(d) = p.parent().map(Path::to_path_buf) {
            if d == root || !d.starts_with(root) {
                break;
            }
            dirs.insert(d.clone());
            p = d;
        }
    }
    // mais fundas primeiro
    let mut v: Vec<PathBuf> = dirs.into_iter().collect();
    v.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in v {
        let _ = std::fs::remove_dir(&d); // só apaga se vazia
    }
}

/// Instala ou atualiza os módulos (na ordem dada, ver [`plan`]).
/// `progress` devolve `false` para cancelar (o que já foi instalado fica).
pub fn install(mods: &[Module], mut progress: impl FnMut(&Progress) -> bool) -> Result<Outcome> {
    let root = install_dir();
    let _lock = Lock::take(&root)?;
    let mut out = Outcome::default();
    let count = mods.len();
    // baixa tudo antes de trocar qualquer arquivo
    let mut zips = Vec::new();
    for (i, m) in mods.iter().enumerate() {
        if !allowed_url(&m.url) {
            return Err(format!("Endereço de download não permitido para {}", m.name));
        }
        let r = download(m, |done, total| progress(&Progress::Download { name: m.name.clone(), index: i, count, done, total }))?;
        match r {
            Some(p) => zips.push(p),
            None => {
                out.cancelled = true;
                return Ok(out);
            }
        }
    }
    let staging = root.join(STAGING);
    for (i, (m, zip)) in mods.iter().zip(zips.iter()).enumerate() {
        let stage = staging.join(&m.id);
        let _ = std::fs::remove_dir_all(&stage);
        std::fs::create_dir_all(&stage).map_err(|e| format!("Não foi possível gravar na pasta do FiLume: {e}"))?;
        let files = match extract(zip, &stage, |done, total| progress(&Progress::Extract { name: m.name.clone(), index: i, count, done, total })) {
            Ok(Some(f)) => f,
            Ok(None) => {
                let _ = std::fs::remove_dir_all(&staging);
                out.cancelled = true;
                return Ok(out);
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging);
                // o .zip pode estar danificado no disco: baixa de novo da próxima vez
                let _ = std::fs::remove_file(zip);
                return Err(e);
            }
        };
        progress(&Progress::Apply { name: m.name.clone(), index: i, count });
        let mut state = installed();
        let new_set: BTreeSet<&str> = files.iter().map(String::as_str).collect();
        let mut remove: Vec<String> = state.get(&m.id).map(|x| x.files.iter().filter(|f| !new_set.contains(f.as_str())).cloned().collect()).unwrap_or_default();
        for o in &m.obsolete {
            if let Some(r) = safe_rel(Path::new(o)) {
                if !new_set.contains(r.as_str()) {
                    remove.push(r);
                }
            }
        }
        // arquivos de outro módulo não são removidos
        let others: BTreeSet<String> = state.modules.iter().filter(|(k, _)| *k != &m.id).flat_map(|(_, v)| v.files.iter().cloned()).collect();
        remove.retain(|f| !others.contains(f));
        let olds = apply(&root, &stage, &files, &remove)?;
        state.modules.insert(m.id.clone(), InstalledModule { version: m.version.clone(), build: m.build, files });
        if let Err(e) = save_installed(&state) {
            return Err(e);
        }
        for o in &olds {
            let _ = std::fs::remove_file(o);
        }
        prune_dirs(&root, &remove);
        let _ = std::fs::remove_dir_all(&stage);
        let _ = std::fs::remove_file(zip);
        if m.kind == Kind::Base {
            out.restart = true;
        }
        out.installed.push(m.id.clone());
    }
    let _ = std::fs::remove_dir_all(&staging);
    Ok(out)
}

/// Remove um módulo instalado.
pub fn uninstall(id: &str) -> Result<()> {
    let root = install_dir();
    let _lock = Lock::take(&root)?;
    let mut state = installed();
    let Some(m) = state.modules.remove(id) else { return Ok(()) };
    if id == "filume" {
        return Err("A central do FiLume não pode ser removida por ela mesma.".into());
    }
    let others: BTreeSet<String> = state.modules.values().flat_map(|v| v.files.iter().cloned()).collect();
    let mut busy = 0;
    for f in m.files.iter().filter(|f| !others.contains(*f)) {
        let p = root.join(f);
        if p.is_file() && std::fs::remove_file(&p).is_err() && move_aside(&p).is_err() {
            busy += 1;
        }
    }
    prune_dirs(&root, &m.files);
    save_installed(&state)?;
    if busy > 0 {
        return Err(format!("{busy} arquivo(s) estão em uso e serão removidos depois. Feche o app e tente de novo."));
    }
    Ok(())
}

/// Apaga sobras de atualizações (*.filume-old, pasta de preparo). Chame ao
/// abrir os apps; o que ainda estiver em uso fica para a próxima.
pub fn cleanup() {
    let root = install_dir();
    if root.join(LOCK).exists() {
        return; // uma instalação está em andamento
    }
    let _ = std::fs::remove_dir_all(root.join(STAGING));
    let mut v = Vec::new();
    for d in ["", "engines", "fonts", "licenses"] {
        if d.is_empty() {
            if let Ok(rd) = std::fs::read_dir(&root) {
                v.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_file()));
            }
        } else {
            walk(&root.join(d), &mut v);
        }
    }
    for p in v {
        if p.file_name().map_or(false, |n| n.to_string_lossy().contains(OLD_SUFFIX)) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// Reabre a central (depois de ela mesma se atualizar).
pub fn restart_hub() -> Result<()> {
    let exe = install_dir().join(exe_name("FiLume.exe"));
    std::process::Command::new(&exe).current_dir(install_dir()).spawn().map(|_| ()).map_err(|e| format!("Não foi possível reabrir o FiLume: {e}"))
}

/// Tamanho legível ("264 MB", "1,1 GB").
pub fn human_size(b: u64) -> String {
    if b >= 1_000_000_000 {
        format!("{:.1} GB", b as f64 / 1e9).replace('.', ",")
    } else if b >= 1_000_000 {
        format!("{} MB", (b as f64 / 1e6).round() as u64)
    } else {
        format!("{} KB", (b as f64 / 1e3).ceil() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(id: &str, build: u32, requires: &[&str]) -> Module {
        Module {
            id: id.into(),
            name: id.into(),
            kind: if id == "filume" { Kind::Base } else if id.starts_with("engine") { Kind::Engine } else { Kind::App },
            description: String::new(),
            version: format!("1.{build}"),
            build,
            url: format!("https://github.com/{REPO}/releases/download/v1/{id}.zip"),
            size: 1,
            sha256: "0".repeat(64),
            installed_size: 0,
            requires: requires.iter().map(|s| s.to_string()).collect(),
            obsolete: vec![],
            exe: String::new(),
            inherit: vec![],
        }
    }

    #[test]
    fn plans_dependencies_first() {
        let m = Manifest {
            format: 1,
            version: "1".into(),
            modules: vec![module("filume", 2, &[]), module("fipdf", 3, &["engine-naps2", "engine-heif"]), module("engine-naps2", 1, &[]), module("engine-heif", 1, &[])],
            ..Default::default()
        };
        let mut inst = Installed::default();
        inst.modules.insert("filume".into(), InstalledModule { version: "x".into(), build: 2, files: vec![] });
        inst.modules.insert("engine-heif".into(), InstalledModule { version: "x".into(), build: 1, files: vec![] });
        let p: Vec<String> = plan(&m, &["fipdf"], &inst).unwrap().into_iter().map(|x| x.id).collect();
        assert_eq!(p, vec!["engine-naps2", "fipdf"]);
        assert!(updates(&m, &inst).is_empty());
        inst.modules.get_mut("filume").unwrap().build = 1;
        assert_eq!(updates(&m, &inst).into_iter().map(|x| x.id).collect::<Vec<_>>(), vec!["filume"]);
        assert!(plan(&m, &["nada"], &inst).is_err());
    }

    #[test]
    fn split_app_brings_its_heir() {
        let mut vid = module("fivid", 1, &["engine-mpv"]);
        vid.inherit = vec![Inherit { id: "fimotion".into(), below: 5 }];
        let m = Manifest {
            format: 1,
            version: "1".into(),
            modules: vec![module("filume", 2, &[]), module("fimotion", 5, &["engine-ffmpeg"]), vid, module("engine-mpv", 1, &[]), module("engine-ffmpeg", 1, &[])],
            ..Default::default()
        };
        let one = |b: u32| InstalledModule { version: "x".into(), build: b, files: vec![] };
        let ids = |inst: &Installed| updates(&m, inst).into_iter().map(|x| x.id).collect::<Vec<_>>();
        // tinha o FiMotion antigo (o player): vem o editor e o FiPlay
        let mut inst = Installed::default();
        inst.modules.insert("filume".into(), one(2));
        inst.modules.insert("fimotion".into(), one(4));
        inst.modules.insert("engine-mpv".into(), one(1));
        assert_eq!(ids(&inst), vec!["engine-ffmpeg", "fimotion", "fivid"]);
        // já tem o editor novo e não quis o FiPlay: não insiste
        inst.modules.insert("fimotion".into(), one(5));
        inst.modules.insert("engine-ffmpeg".into(), one(1));
        assert!(ids(&inst).is_empty());
        // a lista antiga (sem "inherit") continua legível
        let old = r#"{"format":1,"version":"V1.0","modules":[{"id":"fimotion","name":"FiMotion","kind":"app","version":"V1.0","build":4,"url":"https://github.com/caua-f-o/FiLume/releases/download/V1.0/a.zip","size":1,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}]}"#;
        assert!(Manifest::parse(old).unwrap().modules[0].inherit.is_empty());
    }

    #[test]
    fn manifest_rejects_foreign_urls() {
        let mut m = module("fipdf", 1, &[]);
        let ok = serde_json::to_string(&Manifest { format: 1, version: "1".into(), modules: vec![m.clone()], ..Default::default() }).unwrap();
        assert!(Manifest::parse(&ok).is_ok());
        m.url = "https://exemplo.com/fipdf.zip".into();
        let bad = serde_json::to_string(&Manifest { format: 1, version: "1".into(), modules: vec![m.clone()], ..Default::default() }).unwrap();
        assert!(Manifest::parse(&bad).is_err());
        m.url = format!("https://github.com/{REPO}/releases/download/../../x.zip");
        let bad = serde_json::to_string(&Manifest { format: 1, version: "1".into(), modules: vec![m], ..Default::default() }).unwrap();
        assert!(Manifest::parse(&bad).is_err());
        assert!(Manifest::parse("{\"format\":2,\"version\":\"9\",\"modules\":[]}").is_err());
    }

    #[test]
    fn safe_paths() {
        assert_eq!(safe_rel(Path::new("engines/mpv/a.dll")).as_deref(), Some("engines/mpv/a.dll"));
        assert!(safe_rel(Path::new("../x")).is_none());
        assert!(safe_rel(Path::new("/etc/x")).is_none());
    }

    #[test]
    fn labels() {
        assert_eq!(version_label("1.0.0"), "V1.0");
        assert_eq!(version_label("1.1.0"), "V1.1");
        assert_eq!(version_label("1.2.3"), "V1.2.3");
        assert_eq!(version_label("V1.0"), "V1.0");
    }

    /// Verifica arquivo a arquivo (SHA-256) contra a pasta montada.
    fn verify(root: &Path, stage: &Path, inst: &Installed) -> usize {
        let mut n = 0;
        for (id, m) in &inst.modules {
            for f in &m.files {
                let a = crate::sha256_file(&root.join(f)).unwrap_or_else(|e| panic!("{id}: {f} ausente ({e})"));
                let b = crate::sha256_file(&stage.join(f)).unwrap();
                assert_eq!(a, b, "{id}: {f} diferente");
                n += 1;
            }
        }
        n
    }

    /// Teste de ponta a ponta contra um servidor (local ou GitHub):
    /// FILUME_E2E=1|2|3 FILUME_E2E_STAGE=<pasta montada> FILUME_INSTALL_DIR=<pasta>
    /// FILUME_UPDATE_BASE=<base> (ver tools/test_updates.sh)
    #[test]
    fn e2e() {
        let Ok(phase) = std::env::var("FILUME_E2E") else { return };
        let stage = PathBuf::from(std::env::var("FILUME_E2E_STAGE").unwrap());
        let root = install_dir();
        let m = fetch_manifest().expect("manifesto");
        let before = installed();
        eprintln!("manifesto {} · {} módulos · instalado: {:?}", m.version, m.modules.len(), before.modules.keys().collect::<Vec<_>>());
        let ids = |v: &[Module]| v.iter().map(|x| x.id.clone()).collect::<Vec<_>>().join(",");
        match phase.as_str() {
            "1" => {
                assert!(before.has("filume"), "o pacote inicial registra a central");
                let p = plan(&m, &["fipdf", "fivid", "engine-whisper"], &before).unwrap();
                eprintln!("plano: {}", ids(&p));
                assert_eq!(ids(&p), "engine-naps2,engine-heif,fipdf,engine-mpv,fivid,engine-whisper");
                // cancela no meio do primeiro download...
                let mut seen = 0u64;
                let r = install(&p, |pr| match pr {
                    Progress::Download { done, .. } => {
                        seen = *done;
                        *done < 20_000_000
                    }
                    _ => true,
                })
                .unwrap();
                assert!(r.cancelled && r.installed.is_empty(), "{r:?}");
                assert_eq!(installed(), before, "cancelar não muda nada");
                eprintln!("cancelado com {} MB baixados", seen / 1_000_000);
                // ...e continua de onde parou
                let mut first = None;
                let t = std::time::Instant::now();
                let r = install(&p, |pr| {
                    if let Progress::Download { done, index: 0, .. } = pr {
                        first.get_or_insert(*done);
                    }
                    true
                })
                .unwrap();
                eprintln!("instalado em {:.1}s: {:?} (retomou de {} MB)", t.elapsed().as_secs_f64(), r.installed, first.unwrap_or(0) / 1_000_000);
                if matches!(source(), Source::Http(_)) {
                    assert!(first.unwrap_or(0) >= 15_000_000, "retomou o download");
                }
                assert!(!r.cancelled && r.installed.len() == 6);
                let inst = installed();
                eprintln!("{} arquivos conferidos", verify(&root, &stage, &inst));
                assert!(updates(&m, &inst).is_empty());
                // desinstalar e instalar de novo um motor opcional
                uninstall("engine-whisper").unwrap();
                assert!(!root.join("engines/whisper").exists());
                assert!(!installed().has("engine-whisper"));
            }
            "2" => {
                let u = updates(&m, &before);
                let want = std::env::var("FILUME_E2E_EXPECT").unwrap();
                assert_eq!(ids(&u), want);
                let mut downloaded = Vec::new();
                let r = install(&u, |pr| {
                    if let Progress::Download { name, .. } = pr {
                        if !downloaded.contains(name) {
                            downloaded.push(name.clone());
                        }
                    }
                    true
                })
                .unwrap();
                eprintln!("atualizado: {:?} (baixou: {:?})", r.installed, downloaded);
                let inst = installed();
                eprintln!("{} arquivos conferidos", verify(&root, &stage, &inst));
                for g in std::env::var("FILUME_E2E_GONE").unwrap_or_default().split(',').filter(|s| !s.is_empty()) {
                    assert!(!root.join(g).exists(), "{g} deveria ter sido removido");
                }
                let mut all = Vec::new();
                walk(&root, &mut all);
                assert!(all.iter().all(|p| !p.to_string_lossy().contains(OLD_SUFFIX)), "sobras .filume-old");
                assert!(!root.join(STAGING).exists() && !root.join(LOCK).exists());
                assert!(updates(&m, &inst).is_empty());
            }
            "3" => {
                let u = updates(&m, &before);
                assert!(!u.is_empty());
                let snapshot: Vec<(String, String)> = before.modules.values().flat_map(|x| x.files.iter()).map(|f| (f.clone(), crate::sha256_file(&root.join(f)).unwrap())).collect();
                let e = install(&u, |_| true).unwrap_err();
                eprintln!("recusado: {e}");
                assert!(e.contains("corrompido") || e.contains("soma"), "{e}");
                assert_eq!(installed(), before);
                for (f, h) in snapshot {
                    assert_eq!(crate::sha256_file(&root.join(&f)).unwrap(), h, "{f} mudou");
                }
            }
            "4" => {
                // pacote completo: tudo registrado, nada a baixar de novo; os
                // opcionais que ficaram de fora instalam só a si mesmos
                assert!(updates(&m, &before).is_empty(), "o completo já está atualizado: {}", ids(&updates(&m, &before)));
                eprintln!("{} arquivos conferidos", verify(&root, &stage, &before));
                for x in &m.modules {
                    if !before.has(&x.id) {
                        assert_eq!(ids(&plan(&m, &[x.id.as_str()], &before).unwrap()), x.id, "só {} a baixar", x.id);
                    }
                }
            }
            _ => panic!("fase?"),
        }
    }
}
