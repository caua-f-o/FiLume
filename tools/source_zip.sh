#!/usr/bin/env bash
# Gera o .zip do código-fonte completo correspondente (exigido pela GPL) para
# publicar junto com a versão: dist/release/FiLume_V<rótulo>_Codigo_Fonte.zip
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
LABEL=$(echo "$VERSION" | sed -E 's/^([0-9]+\.[0-9]+)\.0$/\1/')   # 1.0.0 -> 1.0 (tag V1.0)
OUT="$ROOT/dist/release/FiLume_V${LABEL}_Codigo_Fonte.zip"
mkdir -p "$ROOT/dist/release"
rm -f "$OUT"
cd "$ROOT/.."
zip -qr -9 "$OUT" "$(basename "$ROOT")" \
  -x "$(basename "$ROOT")/target/*" "$(basename "$ROOT")/dist/*" "$(basename "$ROOT")/dist-extra/*" \
     "$(basename "$ROOT")/.git/*" "*/__pycache__/*" "*.pyc"
echo "$OUT ($(du -h "$OUT" | cut -f1))"
