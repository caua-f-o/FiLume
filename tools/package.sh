#!/usr/bin/env bash
# Monta o FiLume para Windows x64 (portátil, sem instalador) e gera a versão
# em módulos (tools/release.py).
#
# Uso: tools/package.sh <pasta-do-NAPS2-portatil-extraido>
#
# Padrão: versão de DESENVOLVIMENTO. Os programas procuram atualizações e
# módulos na pasta FiLume-modulos ao lado da pasta FiLume (não no GitHub), e a
# versão do Cargo.toml não muda. Saída em dist/dev:
#   FiLume-modulos/            manifesto + módulos (acumula os builds)
#   FiLume_Dev.zip             FiLume/ (só a central) + FiLume-modulos/
#
# PUBLICAR=1: versão para o GitHub. Saída em dist/release (ver
# tools/publish_release.sh): os .zip novos dos módulos para o canal "modulos"
# (lista em modulos.txt) e, para a versão V<versão> (ex.: V1.0), o pacote
# inicial (só a central), o pacote completo (uso sem internet) e a cópia do
# manifesto (lista em publicar.txt).
#   ANTERIOR=<manifesto>  manifesto anterior (padrão: o do canal no GitHub)
#   NOTAS="texto"         notas da versão (padrão: as do manifesto anterior, se for a mesma versão)
#
# Estrutura montada em dist/FiLume (cada parte vira um módulo, ver tools/release.py):
#   FiLume/
#     FiLume.exe            central do ecossistema
#     FiPDF.exe             app de PDF
#     FiPlay.exe              player de vídeo (Dividir, Comprimir, legendas)
#     FiMotion.exe           editor de vídeo
#     FiIMG.exe              visualizador de imagens
#     FiTo.exe               conversor de arquivos (também é o próprio trabalhador isolado)
#     engines/mpv/          motor de vídeo (libmpv + carregador do Vulkan)
#     engines/whisper/      reconhecimento de fala (legenda automática do FiPlay)
#     FiTXT.exe              textos, código e dados
#     engines/ffmpeg/       motor de edição de vídeo (Dividir/Comprimir do FiPlay, editor do FiMotion, FiTo)
#     engines/ai/           IA do FiIMG: motor ncnn, upscale/ (Real-ESRGAN), matte/ (BiRefNet), faces/ (GFPGAN)
#     engines/naps2/        NAPS2 portátil (pdfium, digitalização, OCR, e-mail)
#     licenses/             licenças de terceiros
#     LEIA-ME.txt
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
NAPS2_DIR="${1:?informe a pasta do NAPS2 portátil extraído}"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
TARGET=x86_64-pc-windows-gnu

PUBLICAR="${PUBLICAR:-0}"
cd "$ROOT"
if [ "$PUBLICAR" = 1 ]; then
  unset FILUME_UPDATE_SOURCE
else
  export FILUME_UPDATE_SOURCE=../FiLume-modulos
fi
cargo build --release --target "$TARGET" -p filume -p filume-pdf -p filume-play -p filume-motion -p filume-img -p filume-convert -p filume-txt

STAGE="$ROOT/dist/FiLume"
rm -rf "$STAGE"
mkdir -p "$STAGE/engines" "$STAGE/licenses"
cp "target/$TARGET/release/FiLume.exe" "target/$TARGET/release/FiPDF.exe" "target/$TARGET/release/FiPlay.exe" "target/$TARGET/release/FiMotion.exe" "target/$TARGET/release/FiIMG.exe" "target/$TARGET/release/FiTo.exe" "target/$TARGET/release/FiTXT.exe" "$STAGE/"
# motor de vídeo do FiPlay (libmpv da compilação shinchiro; ver licenses/CODIGO-FONTE-GPL-LGPL.txt)
[ -s "$ROOT/dist-extra/mpv/libmpv-2.dll" ] || bash "$ROOT/tools/fetch_mpv.sh"
mkdir -p "$STAGE/engines/mpv/vulkan"
cp "$ROOT/dist-extra/mpv/libmpv-2.dll" "$STAGE/engines/mpv/"
cp "$ROOT/dist-extra/mpv/vulkan/vulkan-1.dll" "$STAGE/engines/mpv/vulkan/"
cp "$ROOT/dist-extra/mpv/LICENCA-Vulkan-Loader.txt" "$STAGE/licenses/"
# reconhecimento de fala (whisper.cpp + ggml, CPU e Vulkan; tools/build_whisper.sh)
# e o modelo de detecção de fala; os modelos do whisper são baixados pelo app
[ -s "$ROOT/dist-extra/whisper/windows/whisper.dll" ] || bash "$ROOT/tools/build_whisper.sh" "$ROOT/target/whisper-build" windows
mkdir -p "$STAGE/engines/whisper"
cp "$ROOT"/dist-extra/whisper/windows/*.dll "$ROOT/dist-extra/whisper/ggml-silero-v6.2.0.bin" "$STAGE/engines/whisper/"
cp "$ROOT"/dist-extra/whisper/LICENCA-*.txt "$STAGE/licenses/"
# motor de edição de vídeo (FFmpeg 7.1 + x264 + x265; tools/build_ffmpeg.sh), usado pelo Dividir/Comprimir do FiPlay e pelo editor do FiMotion
[ -s "$ROOT/dist-extra/ffmpeg/bin/avcodec-61.dll" ] || bash "$ROOT/tools/build_ffmpeg.sh" "$ROOT/target/ffmpeg-build" windows
mkdir -p "$STAGE/engines/ffmpeg"
cp "$ROOT"/dist-extra/ffmpeg/bin/*.dll "$STAGE/engines/ffmpeg/"
cp "$ROOT"/dist-extra/ffmpeg/LICENCA-*.txt "$STAGE/licenses/"
# IA do FiIMG (tools/build_ai.sh): Motor de IA (ncnn), ampliação (Real-ESRGAN)
# e remoção de fundo (BiRefNet)
AI="$ROOT/dist-extra/ai"
[ -s "$AI/windows/filume_ai.dll" ] || bash "$ROOT/tools/build_ai.sh" "$ROOT/target/ai-build" windows
[ -s "$AI/upscale/foto.bin" ] || bash "$ROOT/tools/build_ai.sh" "$ROOT/target/ai-build" ampliacao
[ -s "$AI/matte/recorte.bin" ] || bash "$ROOT/tools/build_ai.sh" "$ROOT/target/ai-build" recorte
mkdir -p "$STAGE/engines/ai/upscale" "$STAGE/engines/ai/matte"
cp "$AI/windows/filume_ai.dll" "$STAGE/engines/ai/"
cp "$AI"/upscale/*.param "$AI"/upscale/*.bin "$STAGE/engines/ai/upscale/"
cp "$AI"/matte/recorte.param "$AI"/matte/recorte.bin "$STAGE/engines/ai/matte/"
# restauração de rostos (GFPGAN + RetinaFace): módulo opcional engine-faces
[ -s "$AI/faces/restaurar.bin" ] || bash "$ROOT/tools/build_ai.sh" "$ROOT/target/ai-build" rostos
mkdir -p "$STAGE/engines/ai/faces"
cp "$AI"/faces/*.param "$AI"/faces/*.bin "$STAGE/engines/ai/faces/"
cp "$AI"/LICENCA-*.txt "$STAGE/licenses/"
# documentos do Office (LibreOffice enxuto e endurecido; tools/build_office.sh): módulo opcional engine-office
[ -s "$ROOT/dist-extra/office/office/program/soffice.exe" ] || bash "$ROOT/tools/build_office.sh"
rm -rf "$STAGE/engines/office"
cp -r "$ROOT/dist-extra/office/office" "$STAGE/engines/office"
cp "$ROOT/dist-extra/office/LICENCA-LibreOffice.txt" "$STAGE/licenses/"
# corretor ortográfico do FiTXT (tools/fetch_spell.sh): módulo opcional engine-spell
[ -s "$ROOT/dist-extra/spell/pt_BR.dic" ] || bash "$ROOT/tools/fetch_spell.sh"
mkdir -p "$STAGE/engines/spell"
cp "$ROOT"/dist-extra/spell/*.aff "$ROOT"/dist-extra/spell/*.dic "$STAGE/engines/spell/"
cp "$ROOT"/dist-extra/spell/LICENCA-*.txt "$STAGE/licenses/"
cp -r "$NAPS2_DIR" "$STAGE/engines/naps2"
# OCR em português já instalado (tools/fetch_ocr.sh): funciona sem internet
OCR_ZIP="$ROOT/dist-extra/ocr/por.traineddata.zip"
[ -f "$OCR_ZIP" ] || bash "$ROOT/tools/fetch_ocr.sh"
mkdir -p "$STAGE/engines/naps2/Data/components/tesseract4"
unzip -qo "$OCR_ZIP" -d "$STAGE/engines/naps2/Data/components/tesseract4"
test -s "$STAGE/engines/naps2/Data/components/tesseract4/best/por.traineddata"
# decodificador HEIC/HEIF opcional (tools/build_heif.sh)
if [ -f "$ROOT/dist-extra/heif/libheif.dll" ]; then
  mkdir -p "$STAGE/engines/heif"
  cp "$ROOT"/dist-extra/heif/* "$STAGE/engines/heif/"
  cp "$ROOT"/dist-extra/heif/LICENCA-*.txt "$STAGE/licenses/"
fi
# fontes de métricas compatíveis (OFL) usadas pelo editor de texto quando a
# fonte do PDF não está instalada (Calibri→Carlito, Cambria→Caladea, Arial→Liberation Sans…)
mkdir -p "$STAGE/fonts"
cp "$ROOT"/dist-extra/fonts/*.ttf "$STAGE/fonts/"
cp "$ROOT"/dist-extra/fonts/LICENCA-*.txt "$STAGE/licenses/"
cp core/third_party/pdfium/LICENSE "$STAGE/licenses/PDFium-LICENSE.txt"
cp core/third_party/lexilla/License.txt "$STAGE/licenses/Lexilla-LICENSE.txt"
cp "$NAPS2_DIR/App/license.txt" "$STAGE/licenses/NAPS2-LICENSE.txt" 2>/dev/null || true
cp tools/licenses/* "$STAGE/licenses/" 2>/dev/null || true
cp LICENSE "$STAGE/licenses/FiLume-LICENCA-GPL-3.0.txt"
# bibliotecas do motor de compressão (tools/build_deps.sh)
cp core/third_party/deps/windows/licenses/* "$STAGE/licenses/" 
# avisos dos crates Rust e das fontes embutidas no executável
python3 tools/third_party.py "$STAGE/licenses"
cp tools/LEIA-ME.txt "$STAGE/LEIA-ME.txt"
# Finais de linha do Windows nos .txt
for f in "$STAGE/LEIA-ME.txt" "$STAGE"/licenses/*.txt "$STAGE"/licenses/*.md; do sed -i 's/\r\?$/\r/' "$f"; done

# versão em módulos (pacote inicial pequeno + um .zip por app/motor + manifesto)
if [ "$PUBLICAR" != 1 ]; then
  DEV="$ROOT/dist/dev"
  mkdir -p "$DEV/FiLume-modulos"
  rm -f "$DEV"/FiLume_V*.zip
  python3 "$ROOT/tools/release.py" --dev --stage "$STAGE" --version "$VERSION" --out "$DEV/FiLume-modulos" \
    ${NOTAS:+--notes "$NOTAS"}
  STARTER=$(ls "$DEV"/FiLume_V*.zip)
  BUNDLE="$DEV/FiLume_Dev.zip"
  cp "$STARTER" "$BUNDLE" && rm -f "$STARTER"
  (cd "$DEV" && zip -qr -0 "$BUNDLE" FiLume-modulos)
  echo "Desenvolvimento: $BUNDLE ($(du -h "$BUNDLE" | cut -f1))"
  exit 0
fi
rm -rf "$ROOT/dist/release"
python3 "$ROOT/tools/release.py" --stage "$STAGE" --version "$VERSION" --out "$ROOT/dist/release" \
  ${ANTERIOR:+--previous "$ANTERIOR"} ${NOTAS:+--notes "$NOTAS"}
bash "$ROOT/tools/source_zip.sh"
