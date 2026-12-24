#!/usr/bin/env bash
# Teste de ponta a ponta do sistema de módulos/atualização, contra um servidor
# local que imita o GitHub (Range, 404, velocidade limitada).
#   tools/test_updates.sh <pasta montada (dist/FiLume)>
# Cobre: pacote inicial → instalar apps/motores (cancelar + retomar), conferir
# SHA de cada arquivo, atualização parcial (só o que mudou, arquivo removido
# some), download corrompido recusado sem mexer em nada, e migração de um
# pacote completo antigo (sem modules.json, com FiVideo.exe e sem o FiPlay: o
# player antigo vira o editor FiMotion e o FiPlay vem junto), o canal de
# módulos (servidor/modulos; sem ele, a cópia do manifesto na raiz, como
# releases/latest), a mudança dos módulos de uma versão numerada antiga para o
# canal, o FiVID.exe que virou FiPlay.exe, o FiConverter.exe que virou FiTo.exe e o pacote completo (nada a baixar
# de novo).
set -euo pipefail
cd "$(dirname "$0")/.."
SRC=${1:-dist/FiLume}
W=$(mktemp -d); PORT=${PORT:-8765}; BASE=http://127.0.0.1:$PORT
trap 'kill $SRV 2>/dev/null; rm -rf "$W"' EXIT

cat >"$W/server.py" <<'EOF'
import http.server, os, sys, re, time
root = sys.argv[1]; port = int(sys.argv[2]); rate = float(os.environ.get('RATE_MB', '0'))
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        p = os.path.normpath(os.path.join(root, self.path.lstrip('/')))
        if not p.startswith(root) or not os.path.isfile(p):
            self.send_response(404); self.end_headers(); return
        size = os.path.getsize(p); start = 0
        m = re.match(r'bytes=(\d+)-$', self.headers.get('Range', ''))
        if m and int(m.group(1)) < size:
            start = int(m.group(1)); self.send_response(206)
            self.send_header('Content-Range', f'bytes {start}-{size-1}/{size}')
        else:
            self.send_response(200)
        self.send_header('Content-Length', str(size - start)); self.end_headers()
        with open(p, 'rb') as f:
            f.seek(start)
            while b := f.read(1 << 16):
                if rate: time.sleep(len(b) / (rate * 1e6))
                try: self.wfile.write(b)
                except (BrokenPipeError, ConnectionResetError): return
http.server.ThreadingHTTPServer(('127.0.0.1', port), H).serve_forever()
EOF
if curl -s -o /dev/null "$BASE/"; then echo "porta $PORT já em uso"; exit 1; fi
mkdir -p "$W/srv"
RATE_MB=15 python3 "$W/server.py" "$W/srv" "$PORT" & SRV=$!; sleep 0.5

CH=modulos
stage() { # stage <n>: cópia da pasta montada
  cp -a "$SRC" "$W/stage$1"; rm -f "$W/stage$1/modules.json"
}
release() { # release <stage> <versão (rótulo)> <anterior>: como o publish_release.sh
  rm -rf "$W/out"
  python3 tools/release.py --stage "$W/$1" --version "$2" --out "$W/out" --previous "$3" --base-url "$BASE" --no-complete | grep -E 'build|inicial|canal'
  mkdir -p "$W/srv/$CH" "$W/srv/V$2"
  while read -r z; do [ -z "$z" ] || cp "$W/out/$z" "$W/srv/$CH/"; done <"$W/out/modulos.txt"
  cp "$W/out/filume-manifest.json" "$W/srv/$CH/"
  cp "$W/out/filume-manifest.json" "$W/out"/FiLume_V*.zip "$W/srv/V$2/"
  cp "$W/out/filume-manifest.json" "$W/srv/"   # cópia na versão mais recente
}
e2e() { # e2e <fase> <stage> <pasta instalada> [env extra...]
  local f=$1 s=$2 d=$3; shift 3
  env FILUME_UPDATE_BASE="$BASE" FILUME_E2E=$f FILUME_E2E_STAGE="$W/$s" FILUME_INSTALL_DIR="$d" "$@" \
    cargo test -q -p filume-core --lib modules::tests::e2e -- --nocapture 2>&1 | grep -vE '^$|^running|filtered out'
}

echo "== 1.0: pacote inicial + instalar tudo (cancelando no meio; canal ainda sem manifesto: usa a cópia)"
stage 1; release stage1 1.0 none
rm "$W/srv/$CH/filume-manifest.json"
mkdir "$W/inst"; (cd "$W/inst" && unzip -q "$W/srv/V1.0/FiLume_V1.0.zip")
e2e 1 stage1 "$W/inst/FiLume"

echo "== 1.0.1: FiPlay mudou e um arquivo do motor de PDF saiu"
stage 2; printf v101 >>"$W/stage2/FiPlay.exe"
GONE=$(cd "$W/stage2" && find engines/naps2 -name '*.txt' | sort | head -1); rm "$W/stage2/$GONE"
release stage2 1.0.1 "$W/srv/filume-manifest.json"
cmp "$W/srv/$CH/filume-manifest.json" "$W/out/filume-manifest.json"
# o canal guarda os builds novos ao lado dos antigos, com nomes diferentes
ls "$W/srv/$CH" | grep -q '^fivid-1.0.1-b2.zip$' && ls "$W/srv/$CH" | grep -q '^fivid-1.0-b1.zip$'
echo "x" >"$W/srv/filume-manifest.json"   # cópia velha/estragada: a central lê o canal
# instalação da época do FiVID (até a V1.1): o player se chamava FiVID.exe
mv "$W/inst/FiLume/FiPlay.exe" "$W/inst/FiLume/FiVID.exe"
sed -i 's/"FiPlay\.exe"/"FiVID.exe"/g' "$W/inst/FiLume/modules.json"
grep -q '"FiVID.exe"' "$W/inst/FiLume/modules.json"
e2e 2 stage2 "$W/inst/FiLume" FILUME_E2E_EXPECT=fivid,engine-naps2 FILUME_E2E_GONE="FiVID.exe,$GONE"
[ -f "$W/inst/FiLume/FiPlay.exe" ] && ! grep -q 'FiVID' "$W/inst/FiLume/modules.json"

echo "== 1.0.2: download corrompido"
stage 3; printf v102 >>"$W/stage3/FiPlay.exe"; rm "$W/stage3/$GONE"
release stage3 1.0.2 "$W/srv/$CH/filume-manifest.json"
python3 - "$W/srv/$CH" <<'EOF'
import sys, glob
p = glob.glob(sys.argv[1] + '/fivid-1.0.2-*.zip')[0]; b = bytearray(open(p, 'rb').read()); b[len(b) // 2] ^= 0xFF; open(p, 'wb').write(b)
EOF
e2e 3 stage2 "$W/inst/FiLume"

echo "== pacote completo antigo (sem modules.json, player em FiVideo.exe, sem FiPlay, conversor em FiConverter.exe) → 1.0.2"
release stage3 1.0.2 "$W/srv/V1.0.1/filume-manifest.json" >/dev/null   # zips determinísticos: refaz o original
cp -a "$SRC" "$W/legacy"; rm -f "$W/legacy/modules.json"
mv "$W/legacy/FiMotion.exe" "$W/legacy/FiVideo.exe"; rm "$W/legacy/FiPlay.exe"
mv "$W/legacy/FiTo.exe" "$W/legacy/FiConverter.exe"
cat >"$W/want.py" <<'EOF'
# o que a central deve propor: cada módulo presente (build 0, sem modules.json),
# o FiPlay herdado logo depois do FiMotion, dependências antes
import json, os, sys
m = {x["id"]: x for x in json.load(open(sys.argv[1]))["modules"]}
root = sys.argv[2]
dirs = {"engine-naps2": "naps2", "engine-heif": "heif", "engine-mpv": "mpv", "engine-whisper": "whisper", "engine-ffmpeg": "ffmpeg",
        "engine-ai": "ai", "engine-upscale": "ai/upscale", "engine-matte": "ai/matte", "engine-faces": "ai/faces", "engine-office": "office", "engine-spell": "spell"}
def present(i):
    if i == "fimotion": return os.path.exists(os.path.join(root, "FiVideo.exe"))
    if i == "ficonv": return os.path.exists(os.path.join(root, "FiConverter.exe"))
    if i in dirs: return os.path.isdir(os.path.join(root, "engines", dirs[i]))
    return os.path.exists(os.path.join(root, m[i]["exe"]))
ids = [i for i in m if present(i)]
ids.insert(ids.index("fimotion") + 1, "fivid")
out = []
def visit(i):
    for r in m[i]["requires"]: visit(r)
    if i not in out: out.append(i)
for i in ids: visit(i)
print(",".join(out))
EOF
WANT=$(python3 "$W/want.py" "$W/srv/filume-manifest.json" "$W/legacy")
e2e 2 stage3 "$W/legacy" FILUME_E2E_EXPECT="$WANT" FILUME_E2E_GONE="FiVideo.exe,FiConverter.exe,$GONE"
[ -f "$W/legacy/FiPlay.exe" ] && [ -f "$W/legacy/FiTo.exe" ] && [ -f "$W/legacy/FiMotion.exe" ]
diff <(cd "$W/stage3" && find . -type f | sort) <(cd "$W/legacy" && find . -type f ! -name modules.json | sort)
echo "== versão numerada antiga (módulos dentro de V0.9) → canal"
rm -rf "$W/old"; python3 tools/release.py --stage "$W/stage1" --version 0.9 --out "$W/old" --previous none --base-url "$BASE" --no-complete >/dev/null
mkdir -p "$W/srv/V0.9"; cp "$W/old"/*.zip "$W/srv/V0.9/"
sed -i "s#$BASE/$CH/#$BASE/V0.9/#" "$W/old/filume-manifest.json"
rm -rf "$W/mig"; python3 tools/release.py --stage "$W/stage1" --version 0.9.1 --out "$W/mig" --previous "$W/old/filume-manifest.json" --base-url "$BASE" --no-complete | grep -c 'copiado para o canal'
python3 - "$W/old/filume-manifest.json" "$W/mig" "$BASE/$CH/" <<'EOF'
import json, os, sys
old = {x["id"]: x for x in json.load(open(sys.argv[1]))["modules"]}
new = json.load(open(sys.argv[2] + "/filume-manifest.json"))["modules"]
pub = open(sys.argv[2] + "/modulos.txt").read().split()
for x in new:
    o = old[x["id"]]
    assert x["url"].startswith(sys.argv[3]), x["url"]
    assert x["build"] == o["build"] and x["sha256"] == o["sha256"], x["id"]
    name = x["url"].rsplit("/", 1)[1]
    assert name == o["url"].rsplit("/", 1)[1] and name in pub and os.path.exists(sys.argv[2] + "/" + name)
print(f"{len(new)} módulos passaram para o canal com o mesmo build e SHA")
EOF
echo "== pacote completo (tudo instalado e registrado, menos o opcional)"
rm -rf "$W/full"; python3 tools/release.py --stage "$W/stage3" --version 1.0.2 --out "$W/full" --previous "$W/srv/V1.0.1/filume-manifest.json" --base-url "$BASE" | grep -E 'completo'
cp "$W/full/filume-manifest.json" "$W/srv/$CH/"   # o mesmo do canal (zips determinísticos)
mkdir "$W/fullinst"; (cd "$W/fullinst" && unzip -q "$W/full/FiLume_V1.0.2_Full_Set.zip")
! ls "$W/fullinst/FiLume/engines/ai/faces" 2>/dev/null
e2e 4 stage3 "$W/fullinst/FiLume"
echo "== desenvolvimento: módulos numa pasta local (FiLume-modulos ao lado de FiLume)"
mkdir -p "$W/dev/FiLume-modulos"
python3 tools/release.py --dev --stage "$W/stage1" --version 1.0.0 --out "$W/dev/FiLume-modulos" | grep -E 'build|inicial'
python3 tools/release.py --dev --stage "$W/stage2" --version 1.0.0 --out "$W/dev/FiLume-modulos" | grep -E 'build'
# os builds antigos saem da pasta: um .zip por módulo da lista
[ "$(ls "$W/dev/FiLume-modulos" | grep -c '\.zip$')" = "$(python3 -c 'import json,sys; print(len(json.load(open(sys.argv[1]))["modules"]))' "$W/dev/FiLume-modulos/filume-manifest.json")" ]
python3 - "$W/dev/FiLume-modulos/filume-manifest.json" <<'EOF'
import json, sys
m = json.load(open(sys.argv[1])); b = {x["id"]: x["build"] for x in m["modules"]}
assert m["version"] == "V1.0" and b["fivid"] == 2 and b["engine-naps2"] == 2 and b["fipdf"] == 1, b
assert all("/" not in x["url"] for x in m["modules"]), "URLs locais são só nomes de arquivo"
EOF
(cd "$W/dev" && unzip -q FiLume_V1.0.zip)
e2e 1 stage2 "$W/dev/FiLume" FILUME_UPDATE_BASE=../FiLume-modulos
echo "OK: todos os cenários passaram"
