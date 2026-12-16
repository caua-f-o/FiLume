#!/usr/bin/env bash
# Publica no GitHub o que o tools/package.sh (PUBLICAR=1) montou em dist/release.
#
# Duas partes no GitHub:
#  - o canal de módulos: a versão fixa "modulos" (nunca marcada como a mais
#    recente), com os .zip de cada app/motor e o filume-manifest.json que a
#    central lê;
#  - as versões numeradas (V1.0, V1.1...): o pacote inicial (só a central),
#    o pacote completo (uso sem internet), o código-fonte e uma cópia do
#    manifesto (lida pelas centrais antigas, que procuram em releases/latest).
#
#   tools/publish_release.sh               versão nova da central (tag V<versão> do Cargo)
#   SO_MODULOS=1 tools/publish_release.sh  só apps/motores, sem versão nova: atualiza o
#                                          canal e a cópia do manifesto na versão mais recente
#   RASCUNHO=1 tools/publish_release.sh    envia tudo, mas deixa a versão como rascunho e
#                                          não troca o manifesto (nada chega aos usuários)
#
# A ordem protege quem está baixando: primeiro os .zip (conferidos pelo
# tamanho no GitHub), depois o manifesto (trocado em segundos), por último a
# limpeza dos .zip que nem o manifesto novo nem o anterior usam.
#
# Precisa do gh autenticado com permissão de escrita no repositório.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
REPO=${REPO:-caua-f-o/FiLume}
CHANNEL=modulos
REL="$ROOT/dist/release"
LIST="$REL/publicar.txt"
MODS="$REL/modulos.txt"
[ -f "$LIST" ] && [ -f "$MODS" ] || { echo "rode PUBLICAR=1 tools/package.sh antes"; exit 1; }
TAG=$(head -1 "$LIST")
VERSION=${TAG#V}
MANIFEST="$REL/filume-manifest.json"
mapfile -t ZIPS < <(sed '/^$/d' "$MODS")

# ------------------------------------------------------------------ ajudantes

release_id() { # release_id <tag> -> id (vazio se não existe; no 404 o gh escreve o erro na saída)
  local id
  id=$(gh api "repos/$REPO/releases/tags/$1" --jq .id 2>/dev/null || true)
  [[ "$id" =~ ^[0-9]+$ ]] && echo "$id" || true
}

asset_size() { # asset_size <release id> <nome> -> tamanho (vazio se não existe)
  gh api "repos/$REPO/releases/$1/assets" --paginate --jq ".[] | select(.name == \"$2\") | .size"
}

asset_id() {
  gh api "repos/$REPO/releases/$1/assets" --paginate --jq ".[] | select(.name == \"$2\") | .id"
}

upload() { # upload <release id> <arquivo local> [nome no GitHub]
  local id=$1 p=$2 name=${3:-$(basename "$2")} ct want got
  want=$(stat -c %s "$p")
  got=$(asset_size "$id" "$name")
  if [ "$got" = "$want" ]; then echo "já enviado: $name"; return; fi
  [ -n "$got" ] && gh api --method DELETE "repos/$REPO/releases/assets/$(asset_id "$id" "$name")" >/dev/null
  case "$name" in *.json) ct=application/json ;; *) ct=application/zip ;; esac
  for try in 1 2 3 4; do
    if gh api --method POST -H "Content-Type: $ct" \
        "https://uploads.github.com/repos/$REPO/releases/$id/assets?name=$name" --input "$p" >/dev/null; then
      break
    fi
    [ $try = 4 ] && { echo "falha ao enviar $name"; exit 1; }
    sleep $((try * 5))
  done
  got=$(asset_size "$id" "$name")
  [ "$got" = "$want" ] || { echo "tamanho diferente no GitHub: $name ($got != $want)"; exit 1; }
  echo "enviado: $name ($(du -h "$p" | cut -f1))"
}

swap_manifest() { # swap_manifest <release id>: troca o manifesto quase sem intervalo
  local id=$1 old new
  upload "$id" "$MANIFEST" filume-manifest-novo.json
  old=$(asset_id "$id" filume-manifest.json)
  new=$(asset_id "$id" filume-manifest-novo.json)
  [ -n "$old" ] && gh api --method DELETE "repos/$REPO/releases/assets/$old" >/dev/null
  gh api --method PATCH "repos/$REPO/releases/assets/$new" -f name=filume-manifest.json >/dev/null
  echo "manifesto trocado (versão $(gh api "repos/$REPO/releases/$id" --jq .tag_name))"
}

used_zips() { # used_zips <manifesto>: nomes dos .zip do canal que ele usa
  python3 -c "
import json, sys
for x in json.load(open(sys.argv[1]))['modules']:
    if '/$CHANNEL/' in x['url']: print(x['url'].rsplit('/', 1)[1])" "$1"
}

# ------------------------------------------------------------------ canal

if [ "${SO_MODULOS:-0}" = 1 ]; then
  [ ${#ZIPS[@]} -gt 0 ] || { echo "nenhum módulo mudou: nada a publicar"; exit 1; }
  if printf '%s\n' "${ZIPS[@]}" | grep -q '^filume-'; then
    echo "a central (FiLume.exe) mudou: publique uma versão nova (sem SO_MODULOS) e aumente a versão no Cargo"; exit 1
  fi
fi

CH=$(release_id "$CHANNEL")
if [ -z "$CH" ]; then
  CH=$(gh api "repos/$REPO/releases" -f tag_name="$CHANNEL" -f name="Módulos do FiLume" \
    -f body="Apps e motores instalados e atualizados pela central do FiLume (Apps › Componentes). Para baixar o FiLume, use a versão mais recente." \
    -F draft=false -F prerelease=false -f make_latest=false --jq .id)
  echo "canal $CHANNEL criado (id $CH)"
fi
for z in "${ZIPS[@]}"; do upload "$CH" "$REL/$z"; done

# manifesto anterior do canal: os .zip dele ficam até a próxima publicação
# (quem leu o manifesto antigo agora há pouco ainda consegue baixar)
PREV="$REL/.manifesto-anterior.json"
rm -f "$PREV"
curl -fsSL "https://github.com/$REPO/releases/download/$CHANNEL/filume-manifest.json" -o "$PREV" 2>/dev/null || true

prune() {
  local keep
  keep=$( { used_zips "$MANIFEST"; [ -s "$PREV" ] && used_zips "$PREV"; } | sort -u)
  gh api "repos/$REPO/releases/$CH/assets" --paginate --jq '.[] | "\(.id) \(.name)"' | while read -r id name; do
    case "$name" in *.zip) ;; *) continue ;; esac
    if ! grep -qxF "$name" <<<"$keep"; then
      gh api --method DELETE "repos/$REPO/releases/assets/$id" >/dev/null
      echo "removido do canal (sem uso): $name"
    fi
  done
}

if [ "${SO_MODULOS:-0}" = 1 ]; then
  LATEST=$(gh api "repos/$REPO/releases/latest" --jq .id)
  if [ "${RASCUNHO:-0}" = 1 ]; then echo "RASCUNHO=1: módulos enviados, manifesto não trocado"; exit 0; fi
  swap_manifest "$CH"
  swap_manifest "$LATEST"   # centrais antigas leem a cópia da versão mais recente
  prune
  echo "publicado no canal: ${ZIPS[*]}"
  exit 0
fi

# ------------------------------------------------------------------ versão numerada

if [ -n "$(release_id "$TAG")" ]; then
  echo "a versão $TAG já existe no GitHub; apague-a, aumente a versão ou use SO_MODULOS=1"; exit 1
fi
NOTES=$(python3 -c "import json,sys; print(json.load(open(sys.argv[1]))['notes'])" "$MANIFEST")
SRC="FiLume_${TAG}_Codigo_Fonte.zip"
[ -f "$REL/$SRC" ] || bash "$ROOT/tools/source_zip.sh"
mapfile -t FILES < <(tail -n +2 "$LIST" | sed '/^$/d' | grep -v '^filume-manifest.json$')
FILES+=("$SRC")
FULL=""
for f in "${FILES[@]}"; do case "$f" in *_Full_Set.zip) FULL=$f ;; esac; done

BODY="$NOTES

Você pode baixar o pacote \`FiLume_$TAG.zip\`, que contém apenas a Central e alguns arquivos essenciais, como licenças, permitindo que você escolha quais componentes do ecossistema FiLume deseja baixar de acordo com suas necessidades (Apps › Componentes).${FULL:+ Como alternativa, pode baixar o \`$FULL\`, que contém o pacote completo, incluindo os módulos, exceto a restauração de rostos, para uso offline e sem dependência de internet.}

Código-fonte (GPL-3.0): \`$SRC\`"
ID=$(gh api "repos/$REPO/releases" -f tag_name="$TAG" -f name="FiLume $TAG" -f body="$BODY" -F draft=true --jq .id)
echo "rascunho $TAG criado (id $ID)"
for f in "${FILES[@]}"; do upload "$ID" "$REL/$f"; done
upload "$ID" "$MANIFEST"
echo "todos os arquivos conferidos"

if [ "${RASCUNHO:-0}" = 1 ]; then
  echo "ficou como rascunho e o manifesto do canal não foi trocado: publique em https://github.com/$REPO/releases e rode SO_MODULOS=1 depois"
  exit 0
fi
swap_manifest "$CH"
gh api --method PATCH "repos/$REPO/releases/$ID" -F draft=false -f make_latest=true >/dev/null
prune
echo "publicada: https://github.com/$REPO/releases/tag/$TAG"
