#!/usr/bin/env bash
# Monta o motor de documentos do Office do FiConverter (módulo opcional
# engine-office): LibreOffice oficial para Windows x64, extraído do MSI e
# enxugado só para converter documentos sem janela.
#
# Uso: tools/build_office.sh [pasta-de-trabalho]
# Saída: dist-extra/office/ (árvore engines/office) + LICENCA-LibreOffice.txt
#
# O que sai do LibreOffice (só dados e partes opcionais; nenhuma DLL do
# programa principal é removida):
#   ajuda, leia-me e créditos; idiomas da interface (fica pt-BR e inglês);
#   dicionários e extensões; galerias, modelos, assistentes, dicas do dia;
#   temas de ícones (fica um); Python, Java, BeanShell, JavaScript e o
#   conector PostgreSQL (sem linguagens de script, menos superfície de ataque);
#   importação de PDF (o FiConverter tem a própria) e atualização online.
# Entram: o runtime do Visual C++ que o MSI instalaria no sistema e as
# fontes livres que o MSI instala (Carlito/Caladea, métricas iguais às da
# Calibri/Cambria; Liberation, iguais às da Arial/Times/Courier; DejaVu, Noto,
# Amiri...), numa pasta própria lida só pelo LibreOffice.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORK="${1:-$ROOT/target/office-build}"
VER=26.8.3
SHA=0e6918c273eabbdbbd800ee0dacbbf130a14c13c2e4cec861b06dd59e015bf94
MSI="LibreOffice_${VER}_Win_x86-64.msi"
URL="https://download.documentfoundation.org/libreoffice/stable/$VER/win/x86_64/$MSI"
OUT="$ROOT/dist-extra/office"
command -v msiextract >/dev/null || { echo "instale o msitools (msiextract)"; exit 1; }

mkdir -p "$WORK"
cd "$WORK"
if ! echo "$SHA  lo.msi" | sha256sum -c --status 2>/dev/null; then
  curl -fL --retry 4 -o lo.msi.part "$URL"
  mv lo.msi.part lo.msi
fi
echo "$SHA  lo.msi" | sha256sum -c --quiet
rm -rf x && mkdir x && (cd x && msiextract ../lo.msi >/dev/null)
LO="$WORK/x/LibreOffice:."
[ -x "$LO/program/soffice.exe" ] || [ -f "$LO/program/soffice.exe" ] || { echo "MSI sem soffice.exe"; exit 1; }

rm -rf "$OUT"
mkdir -p "$OUT"
cp -a "$LO" "$OUT/office"
O="$OUT/office"

# ajuda, leia-me, créditos
rm -rf "$O/help" "$O/readmes" "$O/CREDITS.fodt"
# idiomas: interface e configuração só em pt-BR (o inglês é embutido)
find "$O/program/resource" -mindepth 1 -maxdepth 1 -type d ! -name pt_BR -exec rm -rf {} +
find "$O/share/registry" -maxdepth 1 -name 'Langpack-*.xcd' ! -name 'Langpack-en-US.xcd' ! -name 'Langpack-pt-BR.xcd' -delete
find "$O/share/registry/res" -maxdepth 1 -name '*.xcd' ! -name '*_en-US.xcd' ! -name '*_pt-BR.xcd' -delete
for d in autocorr autotext template wordbook; do
  [ -d "$O/share/$d" ] || continue
  find "$O/share/$d" -mindepth 1 -maxdepth 1 ! -iname '*en-US*' ! -iname '*pt-BR*' ! -iname 'en' ! -iname 'pt-BR' ! -iname 'common' ! -iname '*.dic' ! -iname 'acor_en*' ! -iname 'acor_pt-BR*' -exec rm -rf {} + 2>/dev/null || true
done
# extensões (dicionários, NLPSolver, Wiki Publisher)
rm -rf "$O/share/extensions"
mkdir -p "$O/share/extensions"
# galerias, modelos, assistentes, dicas
rm -rf "$O/share/gallery" "$O/share/template" "$O/share/wizards" "$O/share/tipoftheday" "$O/share/config/wizard"
# temas de ícones: fica o padrão do Windows
find "$O/share/config" -maxdepth 1 -name 'images_*.zip' ! -name 'images_colibre.zip' -delete
# linguagens de script e Java; conector PostgreSQL
rm -rf "$O/program/python-core-"* "$O/program/classes"
rm -f "$O"/program/python*.exe "$O"/program/python*.dll "$O/program/pyuno.pyd" "$O"/program/*.py "$O"/program/*.pyi \
  "$O/program/pythonloader.uno.ini" "$O/program/pythonloaderlo.dll"
rm -f "$O/program/services/pyuno.rdb" "$O/program/services/scriptproviderforpython.rdb" \
  "$O/program/services/scriptproviderforbeanshell.rdb" "$O/program/services/scriptproviderforjavascript.rdb" \
  "$O/program/services/postgresql-sdbc.rdb"
rm -rf "$O/share/Scripts/python" "$O/share/Scripts/java" "$O/share/Scripts/beanshell" "$O/share/Scripts/javascript"
rm -f "$O/share/registry/postgresql.xcd" "$O/share/registry/librelogo.xcd"
# importação de PDF e atualização online
rm -rf "$O/share/xpdfimport"
rm -f "$O/program/xpdfimport.exe" "$O/share/registry/pdfimport.xcd" "$O/share/registry/onlineupdate.xcd" "$O/program/updater.ini"
# runtime do Visual C++ (o MSI instala no sistema; aqui fica ao lado do programa)
cp "$WORK/x/System64/"*.dll "$O/program/"
# fontes livres que o MSI instalaria no Windows: lidas só pelo LibreOffice
mkdir -p "$O/share/fonts/truetype"
cp "$WORK/x/Fonts/"* "$O/share/fonts/truetype/"
# travas de segurança fixas (não podem ser mudadas pelo perfil)
sed "s/@VERSAO@/${VER%.*}/" "$ROOT/tools/office/filume-seguranca.xcd" > "$O/share/registry/filume-seguranca.xcd"

cp "$O/license.txt" "$OUT/LICENCA-LibreOffice.txt"
cat >> "$OUT/LICENCA-LibreOffice.txt" <<EOF

-----------------------------------------------------------------------
LibreOffice $VER (The Document Foundation), MPL-2.0 e outras licenças acima.
Binários oficiais extraídos de $MSI
(SHA-256 $SHA), sem alterações no código; só foram retiradas partes
opcionais (ajuda, idiomas, extensões, linguagens de script).
Código-fonte: https://download.documentfoundation.org/libreoffice/src/$VER/
EOF
rm -f "$O/license.txt" "$O/LICENSE.html" "$O/NOTICE"
du -sh "$O"
echo "pronto: $OUT"
