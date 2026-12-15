#!/usr/bin/env bash
# Confere a versão publicada no GitHub, do jeito que o FiLume baixa:
#  1) o manifesto do canal (releases/download/modulos) é o de dist/release, e a
#     cópia em releases/latest (lida pelas centrais antigas) é igual;
#  2) cada .zip publicado tem o tamanho e o SHA-256 do manifesto;
#  3) instalação real a partir do GitHub (pacote inicial → FiPDF, FiVID e
#     reconhecimento de fala, com cancelamento e retomada), arquivo a arquivo
#     conferido contra dist/FiLume.
set -euo pipefail
cd "$(dirname "$0")/.."
REPO=caua-f-o/FiLume
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
curl -fsSL "https://github.com/$REPO/releases/download/modulos/filume-manifest.json" -o "$W/m.json"
cmp "$W/m.json" dist/release/filume-manifest.json && echo "manifesto do canal de módulos = dist/release"
curl -fsSL "https://github.com/$REPO/releases/latest/download/filume-manifest.json" -o "$W/latest.json"
cmp "$W/latest.json" "$W/m.json" && echo "cópia na versão mais recente = canal (centrais antigas)"
python3 - "$W/m.json" "$W" <<'EOF'
import json, sys, hashlib, urllib.request
m = json.load(open(sys.argv[1]))
for x in m["modules"]:
    h = hashlib.sha256(); n = 0
    with urllib.request.urlopen(urllib.request.Request(x["url"], headers={"User-Agent": "FiLume-verify"}), timeout=300) as r:
        while b := r.read(1 << 20):
            h.update(b); n += len(b)
    ok = n == x["size"] and h.hexdigest() == x["sha256"]
    print(f"{'ok ' if ok else 'ERRO'} {x['id']:15} {n/1e6:6.1f} MB  {x['url'].rsplit('/', 1)[1]}")
    if not ok: sys.exit(1)
EOF
mkdir "$W/inst"
# pacote inicial: STARTER=<nome> se o arquivo foi renomeado na página da versão
STARTER=${STARTER:-FiLume-$(python3 -c "import json;print(json.load(open('$W/m.json'))['version'].lstrip('vV'))")-win-x64.zip}
curl -fsSL "https://github.com/$REPO/releases/latest/download/$STARTER" -o "$W/starter.zip"
(cd "$W/inst" && unzip -q "$W/starter.zip")
env -u FILUME_UPDATE_BASE FILUME_E2E=1 FILUME_E2E_STAGE="$PWD/dist/FiLume" FILUME_INSTALL_DIR="$W/inst/FiLume" \
  cargo test -q -p filume-core --lib modules::tests::e2e -- --nocapture 2>&1 | grep -vE '^$|^running|filtered out'
echo "OK: versão publicada conferida e instalada a partir do GitHub"
