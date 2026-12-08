#!/usr/bin/env bash
# Baixa o pacote de OCR em português do NAPS2 (Tesseract 4, modelos "best" e
# "fast") para dist-extra/ocr/. O tools/package.sh o instala dentro do NAPS2
# portátil, para que o OCR funcione sem internet desde o primeiro uso.
# O hash é o mesmo que o NAPS2 confere ao baixar pelo programa.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/dist-extra/ocr"
mkdir -p "$DEST"
URL="https://github.com/cyanfish/naps2-components/releases/download/tesseract-4.0.0b4/por.traineddata.zip"
SHA="0f8913e7e691237e0ff946ba993ed32a1c1eafcf7957263dc4a54f1b2a99411d"
if ! echo "$SHA  $DEST/por.traineddata.zip" | sha256sum -c --status 2>/dev/null; then
  curl -fsSL -o "$DEST/por.traineddata.zip" "$URL"
fi
echo "$SHA  $DEST/por.traineddata.zip" | sha256sum -c
