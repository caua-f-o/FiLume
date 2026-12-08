#!/usr/bin/env bash
# Gera o .zip do código-fonte completo correspondente (exigido pela GPL) para
# publicar junto com a versão: dist/release/FiLume-<versão>-codigo-fonte.zip
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
OUT="$ROOT/dist/release/FiLume-$VERSION-codigo-fonte.zip"
mkdir -p "$ROOT/dist/release"
rm -f "$OUT"
cd "$ROOT/.."
zip -qr -9 "$OUT" "$(basename "$ROOT")" \
  -x "$(basename "$ROOT")/target/*" "$(basename "$ROOT")/dist/*" "$(basename "$ROOT")/dist-extra/*" \
     "$(basename "$ROOT")/.git/*" "*/__pycache__/*" "*.pyc"
echo "$OUT ($(du -h "$OUT" | cut -f1))"
