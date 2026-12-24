#!/usr/bin/env bash
# Baixa os dicionários do corretor do FiTXT (módulo opcional engine-spell):
# português do Brasil (projeto VERO, LGPL-3.0 ou MPL-2.0) e inglês (SCOWL/
# Hunspell en_US, MIT e BSD), dos pacotes publicados pelo wooorm/dictionaries.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/dist-extra/spell"
W="$(mktemp -d)"
trap 'rm -rf "$W"' EXIT
mkdir -p "$DEST"
get() { # pacote, versão, sha256, nome, licença
  curl -fsSL -o "$W/$1.tgz" "https://registry.npmjs.org/$1/-/$1-$2.tgz"
  echo "$3  $W/$1.tgz" | sha256sum -c
  mkdir "$W/$1"
  tar xzf "$W/$1.tgz" -C "$W/$1"
  cp "$W/$1/package/index.aff" "$DEST/$4.aff"
  cp "$W/$1/package/index.dic" "$DEST/$4.dic"
  { echo "$1 $2 (https://github.com/wooorm/dictionaries)"; echo; cat "$W/$1/package/license"; } > "$DEST/$5"
}
get dictionary-pt 4.0.0 644a05af5c6d2c16eea1093c7ac4c14b45637170cf5b3dd1c07ae0f13256b54d pt_BR LICENCA-Dicionario-pt_BR.txt
get dictionary-en 4.0.0 160cba5e6c0230d43d70b0c929e498566ff2c3c4bcf840318d98ce28e31ee756 en_US LICENCA-Dicionario-en_US.txt
