#!/usr/bin/env bash
# Publica no GitHub a versão montada por tools/package.sh (dist/release):
# cria a versão V<versão> (ex.: V1.0) como rascunho, envia os arquivos listados em
# publicar.txt (+ código-fonte), confere cada um baixando de volta e só então
# publica como "mais recente" — é dela que o FiLume lê filume-manifest.json.
#
#   tools/publish_release.sh            publica
#   RASCUNHO=1 tools/publish_release.sh deixa como rascunho (não chega aos usuários)
#
# Precisa do gh autenticado com permissão de escrita no repositório.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
REPO=${REPO:-caua-f-o/FiLume}
REL="$ROOT/dist/release"
LIST="$REL/publicar.txt"
[ -f "$LIST" ] || { echo "rode tools/package.sh antes"; exit 1; }
TAG=$(head -1 "$LIST")
VERSION=${TAG#V}
NOTES=$(python3 -c "import json,sys; print(json.load(open(sys.argv[1]))['notes'])" "$REL/filume-manifest.json")
[ -f "$REL/FiLume-$VERSION-codigo-fonte.zip" ] || bash "$ROOT/tools/source_zip.sh"
mapfile -t FILES < <(tail -n +2 "$LIST" | sed '/^$/d')
FILES+=("FiLume-$VERSION-codigo-fonte.zip")

if gh api "repos/$REPO/releases/tags/$TAG" >/dev/null 2>&1; then
  echo "a versão $TAG já existe no GitHub; apague-a ou aumente a versão"; exit 1
fi
BODY="$NOTES

Baixe **FiLume-$VERSION-win-x64.zip**, extraia e abra o FiLume.exe. Os apps (FiPDF, FiVID, FiMotion, FiIMG) e os motores são instalados pela própria central (Apps › Componentes).

Código-fonte (GPL-3.0): FiLume-$VERSION-codigo-fonte.zip"
ID=$(gh api "repos/$REPO/releases" -f tag_name="$TAG" -f name="FiLume $TAG" -f body="$BODY" -F draft=true --jq .id)
echo "rascunho $TAG criado (id $ID)"

for f in "${FILES[@]}"; do
  p="$REL/$f"
  case "$f" in *.json) ct=application/json ;; *) ct=application/zip ;; esac
  for try in 1 2 3 4; do
    if gh api --method POST -H "Content-Type: $ct" \
        "https://uploads.github.com/repos/$REPO/releases/$ID/assets?name=$f" --input "$p" >/dev/null; then
      break
    fi
    [ $try = 4 ] && { echo "falha ao enviar $f"; exit 1; }
    sleep $((try * 5))
  done
  echo "enviado: $f ($(du -h "$p" | cut -f1))"
done

# confere o que ficou no GitHub (tamanho de cada arquivo)
gh api "repos/$REPO/releases/$ID/assets" --paginate --jq '.[] | "\(.name) \(.size)"' >"$REL/.enviados"
for f in "${FILES[@]}"; do
  want=$(stat -c %s "$REL/$f")
  got=$(awk -v n="$f" '$1==n {print $2}' "$REL/.enviados")
  [ "$want" = "$got" ] || { echo "tamanho diferente no GitHub: $f ($got != $want)"; exit 1; }
done
echo "todos os $((${#FILES[@]})) arquivos conferidos"

if [ "${RASCUNHO:-0}" = 1 ]; then
  echo "ficou como rascunho: publique em https://github.com/$REPO/releases"
  exit 0
fi
gh api --method PATCH "repos/$REPO/releases/$ID" -F draft=false -f make_latest=true >/dev/null
echo "publicada: https://github.com/$REPO/releases/tag/$TAG"
