#!/usr/bin/env python3
"""Separa o pacote montado por tools/package.sh em módulos e gera os arquivos
de uma versão para publicar no GitHub (tools/publish_release.sh).

Uso:
  python3 tools/release.py --stage dist/FiLume --version 1.0.0 --out dist/release \
      [--previous filume-manifest.json|URL] [--notes "texto"] [--base-url URL] [--dev]

A versão do Cargo vira o rótulo: 1.0.0 -> V1.0 (tag e versão no manifesto),
1.0 nos nomes dos arquivos.  Com --dev, --out é a pasta local de módulos de
desenvolvimento (FiLume-modulos): ela acumula os builds, o manifesto aponta
para os arquivos pelo nome e o manifesto anterior é o da própria pasta.

Saída (em --out):
  filume-manifest.json                  lista de módulos lida pelo FiLume
  <id>-<rótulo>-b<build>.zip            um .zip por módulo NOVO ou ALTERADO
  FiLume_V<rótulo>.zip                  pacote inicial (só a central): o que o usuário baixa
  FiLume_V<rótulo>_Full_Set.zip         tudo instalado (menos os módulos opcionais), para uso sem internet
  publicar.txt                          tag + arquivos da versão numerada (pacotes e cópia do manifesto)
  modulos.txt                           .zip a enviar para o canal de módulos (versão fixa "modulos")

Os módulos moram no canal (https://github.com/<repo>/releases/tag/modulos),
separados das versões numeradas: dá para atualizar um app sem lançar uma
versão da central. Os .zip são determinísticos (mesma data e ordem): um
módulo que não mudou dá o mesmo SHA-256 e continua apontando para o mesmo
.zip (com o mesmo número de compilação), então ninguém baixa de novo o que
não mudou. Um módulo ainda guardado numa versão numerada antiga (V1.0) é
copiado para o canal na primeira vez, com o mesmo nome e conteúdo.
"""
import argparse, hashlib, io, json, os, re, sys, urllib.request, zipfile, datetime

REPO = "caua-f-o/FiLume"
FIXED_DATE = (2020, 1, 1, 0, 0, 0)
CHANNEL = "modulos"
# fora do pacote completo (grandes e opcionais: instalados pela central)
OFFLINE_SKIP = {"engine-faces", "engine-office"}

# id, nome, tipo, descrição, dependências, executável, arquivos obsoletos, regras
# (regras: prefixos de caminho; "licenses/X" casa o arquivo exato)
MODULES = [
    ("filume", "FiLume", "base", "Central do ecossistema: abre arquivos, instala e atualiza os apps.", [], "FiLume.exe", [],
     ["FiLume.exe", "LEIA-ME.txt", "licenses/"]),
    ("fipdf", "FiPDF", "app", "Digitalize, organize, edite e salve PDFs.", ["engine-naps2", "engine-heif"], "FiPDF.exe", [],
     ["FiPDF.exe", "fonts/", "licenses/LICENCA-Carlito", "licenses/LICENCA-Caladea", "licenses/LICENCA-Liberation", "licenses/LICENCA-fontes"]),
    ("fimotion", "FiMotion", "app", "Editor de vídeo: cortes, textos, música, efeitos e exportação.", ["engine-ffmpeg"], "FiMotion.exe", ["FiVideo.exe"],
     ["FiMotion.exe"]),
    ("fivid", "FiPlay", "app", "Assista a vídeos em qualquer formato; divida, comprima e gere legendas automáticas.", ["engine-mpv"], "FiPlay.exe", ["FiVID.exe"],
     ["FiPlay.exe"]),
    ("fiimg", "FiIMG", "app", "Veja fotos e imagens em qualquer formato: JPEG, PNG, HEIC, WebP, AVIF, GIF, SVG, RAW e outros.", ["engine-heif"], "FiIMG.exe", [],
     ["FiIMG.exe"]),
    ("ficonv", "FiTo", "app", "Converta vídeos, músicas, imagens, PDFs, documentos do Office, apresentações, livros (EPUB e MOBI), legendas, textos, planilhas e compactados entre formatos, com segurança: cada arquivo é convertido isolado e o original não muda.", ["engine-ffmpeg", "engine-naps2", "engine-heif"], "FiTo.exe", ["FiConverter.exe"],
     ["FiTo.exe", "licenses/LICENCA-libwebp"]),
    ("fitxt", "FiTXT", "app", "Leia e edite textos, código e dados: abre rápido, guarda rascunho e mantém a codificação do arquivo.", [], "FiTXT.exe", [],
     ["FiTXT.exe"]),
    ("engine-naps2", "Motor de PDF e digitalização", "engine", "NAPS2 e PDFium: abrir e gerar PDFs, digitalizar, OCR (português incluído) e e-mail.", [], "", [],
     ["engines/naps2/", "licenses/NAPS2-LICENSE.txt", "licenses/PDFium-LICENSE.txt", "licenses/Tesseract-tessdata-LICENCA.txt"]),
    ("engine-heif", "Suporte a HEIC/HEIF", "engine", "Abre fotos HEIC/HEIF (iPhone e outros).", [], "", [],
     ["engines/heif/", "licenses/LICENCA-libheif", "licenses/LICENCA-libde265"]),
    ("engine-mpv", "Motor de vídeo", "engine", "libmpv/FFmpeg: reproduz praticamente qualquer formato de vídeo e áudio.", [], "", [],
     ["engines/mpv/", "licenses/mpv-LICENCA.txt", "licenses/LICENCA-Vulkan-Loader.txt"]),
    ("engine-whisper", "Reconhecimento de fala", "engine", "whisper.cpp: legenda automática no FiPlay, feita no próprio computador.", [], "", [],
     ["engines/whisper/", "licenses/LICENCA-whisper.cpp.txt", "licenses/LICENCA-winpthreads.txt", "licenses/LICENCA-Silero-VAD.txt"]),
    ("engine-ffmpeg", "Motor de edição de vídeo", "engine", "FFmpeg com x264/x265, MP3, Opus e Vorbis: dividir e comprimir vídeos no FiPlay, editar no FiMotion e converter no FiTo.", [], "", [],
     ["engines/ffmpeg/", "licenses/LICENCA-FFmpeg", "licenses/LICENCA-x264", "licenses/LICENCA-x265", "licenses/LICENCA-LAME", "licenses/LICENCA-Opus", "licenses/LICENCA-Ogg", "licenses/LICENCA-Vorbis"]),
    ("engine-ai", "Motor de IA", "engine", "ncnn: roda as ferramentas de IA do FiIMG no próprio computador, pela placa de vídeo (Vulkan) ou pela CPU.", [], "", [],
     ["engines/ai/", "licenses/LICENCA-ncnn.txt", "licenses/LICENCA-glslang.txt"]),
    ("engine-upscale", "Ampliação com IA", "engine", "Real-ESRGAN: aumenta a resolução de fotos e ilustrações com nitidez real no FiIMG.", ["engine-ai"], "", [],
     ["engines/ai/upscale/", "licenses/LICENCA-Real-ESRGAN.txt"]),
    ("engine-matte", "Remoção de fundo com IA", "engine", "BiRefNet: recorta o assunto da foto com precisão (cabelo e bordas finas) no FiIMG.", ["engine-ai"], "", [],
     ["engines/ai/matte/", "licenses/LICENCA-BiRefNet.txt"]),
    ("engine-faces", "Restauração de rostos com IA", "engine", "GFPGAN e RetinaFace: recupera rostos borrados ou pequenos ao melhorar fotos no FiIMG (opcional).", ["engine-ai"], "", [],
     ["engines/ai/faces/", "licenses/LICENCA-GFPGAN.txt", "licenses/LICENCA-facexlib.txt"]),
    ("engine-office", "Documentos do Office", "engine", "LibreOffice (sem macros e sem internet): converte documentos do Word, apresentações do PowerPoint e planilhas no FiTo (opcional).", [], "", [],
     ["engines/office/", "licenses/LICENCA-LibreOffice"]),
    ("engine-spell", "Corretor ortográfico", "engine", "Dicionários de português do Brasil e de inglês para o corretor do FiTXT (opcional).", [], "", [],
     ["engines/spell/", "licenses/LICENCA-Dicionario"]),
]

# app dividido: quem tem o módulo da direita numa compilação anterior à da
# divisão recebe o da esquerda junto com as atualizações. O FiMotion era o
# player; o player virou o FiPlay e o FiMotion ficou só com o editor.
INHERIT = {"fivid": "fimotion"}


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()


def assign(files):
    """Arquivo -> módulo (a regra mais específica vence)."""
    out = {}
    for f in files:
        best, blen = None, -1
        for m in MODULES:
            for r in m[7]:
                hit = f == r or (r.endswith("/") and f.startswith(r)) or (r.startswith("licenses/") and not r.endswith("/") and f.startswith(r))
                if hit and len(r) > blen:
                    best, blen = m[0], len(r)
        if best is None:
            sys.exit(f"erro: arquivo sem módulo: {f} (ajuste MODULES em tools/release.py)")
        out[f] = best
    return out


def det_zip(path, root, files, prefix=""):
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for f in sorted(files):
            zi = zipfile.ZipInfo(prefix + f, FIXED_DATE)
            zi.compress_type = zipfile.ZIP_DEFLATED
            zi.external_attr = 0o644 << 16
            with open(os.path.join(root, f), "rb") as src:
                z.writestr(zi, src.read(), compresslevel=9)


def load_previous(srcs):
    """Primeiro manifesto que existir na lista (separada por vírgulas)."""
    if not srcs or srcs == "none":
        return None
    for src in srcs.split(","):
        try:
            if re.match(r"https?://", src):
                req = urllib.request.Request(src, headers={"User-Agent": "FiLume-release"})
                with urllib.request.urlopen(req, timeout=60) as r:
                    m = json.load(r)
            else:
                with open(src, encoding="utf-8") as f:
                    m = json.load(f)
            print(f"manifesto anterior: {src}")
            return m
        except Exception as e:  # primeira versão: não há anterior
            print(f"aviso: sem manifesto anterior em {src} ({e})")
    return None


def add_state(path, state):
    """Grava FiLume/modules.json (o que está instalado) dentro do pacote."""
    with zipfile.ZipFile(path, "a", zipfile.ZIP_DEFLATED) as z:
        zi = zipfile.ZipInfo("FiLume/modules.json", FIXED_DATE)
        zi.compress_type = zipfile.ZIP_DEFLATED
        zi.external_attr = 0o644 << 16
        z.writestr(zi, json.dumps(state, ensure_ascii=False, indent=1))


def version_label(v):
    """Versão do Cargo -> rótulo: "1.0.0" -> "1.0", "1.2.3" -> "1.2.3"."""
    parts = v.lstrip("vV").split(".")
    while len(parts) > 2 and parts[-1] == "0":
        parts.pop()
    return ".".join(parts)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--stage", required=True)
    ap.add_argument("--version", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--previous", default=None)
    ap.add_argument("--notes", default=None)
    ap.add_argument("--base-url", default=f"https://github.com/{REPO}/releases/download")
    ap.add_argument("--no-complete", action="store_true", help="não gera o pacote completo")
    ap.add_argument("--dev", action="store_true",
                    help="versão de desenvolvimento: pasta local que acumula os módulos (URLs = nomes dos arquivos)")
    a = ap.parse_args()
    label = version_label(a.version)
    tag = "V" + label
    stage = os.path.abspath(a.stage)
    os.makedirs(a.out, exist_ok=True)
    manifest_path = os.path.join(a.out, "filume-manifest.json")
    if a.previous is None:
        gh = f"https://github.com/{REPO}/releases"
        a.previous = manifest_path if a.dev else f"{gh}/download/{CHANNEL}/filume-manifest.json,{gh}/latest/download/filume-manifest.json"
    channel = f"{a.base_url.rstrip('/')}/{CHANNEL}/"
    files = []
    for d, _, fs in os.walk(stage):
        for f in fs:
            files.append(os.path.relpath(os.path.join(d, f), stage).replace(os.sep, "/"))
    files = [f for f in files if f != "modules.json"]
    owner = assign(files)
    prev = load_previous(a.previous)
    prev_mods = {m["id"]: m for m in (prev or {}).get("modules", [])}
    notes = a.notes
    if notes is None:
        notes = prev.get("notes", "") if prev and prev.get("version") == tag else ""
    publish = []  # .zip para o canal de módulos
    files_of = {}
    manifest = {"format": 1, "version": tag, "published": datetime.date.today().isoformat(), "notes": notes, "modules": []}
    base_files = []
    for (mid, name, kind, desc, req, exe, obsolete, _rules) in MODULES:
        mf = sorted(f for f, o in owner.items() if o == mid)
        if not mf:
            print(f"aviso: módulo {mid} sem arquivos (não publicado)")
            continue
        if exe and exe not in mf:
            sys.exit(f"erro: {mid} sem o executável {exe}")
        tmp = os.path.join(a.out, f".{mid}.zip")
        det_zip(tmp, stage, mf)
        h, size = sha256(tmp), os.path.getsize(tmp)
        inst = sum(os.path.getsize(os.path.join(stage, f)) for f in mf)
        p = prev_mods.get(mid)
        if p and p.get("sha256") == h:
            url, build, version = p["url"], p["build"], p["version"]
            if a.dev or url.startswith(channel):
                os.remove(tmp)
                print(f"{mid:15s} sem mudanças (build {build})")
            else:  # ainda numa versão numerada: o mesmo .zip vai para o canal
                asset = url.rsplit("/", 1)[1]
                os.replace(tmp, os.path.join(a.out, asset))
                url = channel + asset
                publish.append(asset)
                print(f"{mid:15s} sem mudanças (build {build}), copiado para o canal")
        else:
            build = (p["build"] + 1) if p else 1
            version = tag
            asset = f"{mid}-{label}-b{build}.zip"
            os.replace(tmp, os.path.join(a.out, asset))
            url = asset if a.dev else channel + asset
            publish.append(asset)
            print(f"{mid:15s} build {build}  {size/1e6:7.1f} MB  ({len(mf)} arquivos)")
        entry = {
            "id": mid, "name": name, "kind": kind, "description": desc, "version": version, "build": build,
            "url": url, "size": size, "sha256": h, "installed_size": inst, "requires": req, "obsolete": obsolete, "exe": exe,
        }
        if mid in INHERIT:
            src = INHERIT[mid]
            old = [x for x in (p or {}).get("inherit", []) if x.get("id") == src]
            if old:  # a divisão já foi publicada: o limite não muda
                below = old[0]["below"]
            else:  # primeira versão com a divisão: o módulo de origem já é o novo
                below = next((x["build"] for x in manifest["modules"] if x["id"] == src), None)
                if below is None:
                    sys.exit(f"erro: {mid} herda de {src}, que precisa vir antes em MODULES")
            entry["inherit"] = [{"id": src, "below": below}]
        manifest["modules"].append(entry)
        files_of[mid] = mf
        if mid == "filume":
            base_files = mf
            base_entry = manifest["modules"][-1]
    with open(manifest_path, "w", encoding="utf-8") as f:
        json.dump(manifest, f, ensure_ascii=False, indent=1)
    if a.dev:
        # a pasta local só guarda o que o manifesto usa
        keep = {m["url"] for m in manifest["modules"]} | {"filume-manifest.json"}
        for f in os.listdir(a.out):
            if f.endswith(".zip") and f not in keep:
                os.remove(os.path.join(a.out, f))
    # pacote inicial: pasta FiLume/ com a central e o registro do que está instalado
    starter = f"FiLume_{tag}.zip"
    state = {"modules": {"filume": {"version": base_entry["version"], "build": base_entry["build"], "files": base_files}}}
    sp = os.path.join(os.path.dirname(os.path.abspath(a.out)) if a.dev else a.out, starter)
    det_zip(sp, stage, base_files, prefix="FiLume/")
    add_state(sp, state)
    print(f"pacote inicial: {sp} ({os.path.getsize(sp)/1e6:.1f} MB)")
    if a.dev:
        print(f"desenvolvimento: módulos em {a.out}")
        return
    release_files = [starter]
    if not a.no_complete:
        # pacote completo: tudo já instalado e registrado (a central não
        # baixa de novo o que veio nele; os opcionais ela instala depois)
        full = f"FiLume_{tag}_Full_Set.zip"
        inc = [x for x in manifest["modules"] if x["id"] not in OFFLINE_SKIP]
        fp = os.path.join(a.out, full)
        det_zip(fp, stage, sorted(f for x in inc for f in files_of[x["id"]]), prefix="FiLume/")
        add_state(fp, {"modules": {x["id"]: {"version": x["version"], "build": x["build"], "files": files_of[x["id"]]} for x in inc}})
        release_files.append(full)
        print(f"pacote completo: {fp} ({os.path.getsize(fp)/1e6:.1f} MB, sem {', '.join(sorted(OFFLINE_SKIP))})")
    release_files.append("filume-manifest.json")
    with open(os.path.join(a.out, "publicar.txt"), "w") as f:
        f.write(tag + "\n" + "\n".join(release_files) + "\n")
    with open(os.path.join(a.out, "modulos.txt"), "w") as f:
        f.write("".join(x + "\n" for x in publish))
    print(f"canal {CHANNEL}: {len(publish)} .zip novos (lista em {a.out}/modulos.txt)")
    print(f"versão {tag}: {len(release_files)} arquivos (lista em {a.out}/publicar.txt)")


if __name__ == "__main__":
    main()
