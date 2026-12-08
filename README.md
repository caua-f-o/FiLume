# FiLume

Ecossistema de apps para Windows (portátil, em português): uma central que
reconhece qualquer arquivo e o abre no app certo, e os apps do ecossistema.

- **FiLume** — central: importa arquivos, indica o app, instala e atualiza
  apps e componentes direto das versões publicadas aqui.
- **FiPDF** — PDF no estilo do NAPS2: digitalizar, organizar, editar texto e
  objetos, comprimir, dividir, tarjar, comparar, extrair, imprimir, OCR.
- **FiMotion** — player de vídeo (libmpv) com legenda automática local
  (whisper.cpp).

## Baixar

Em [Releases](https://github.com/caua-f-o/FiLume/releases/latest), baixe
`FiLume-<versão>-win-x64.zip`, extraia e abra `FiLume.exe`. O pacote inicial
traz só a central; os apps e motores são baixados por ela quando você quiser
(Apps › Componentes). Detalhes em `tools/LEIA-ME.txt`.

## Compilar

Núcleo em C++ (`core/`) e apps em Rust/egui (`apps/`, `crates/`).
Compilação cruzada para Windows a partir do Linux (MinGW):

    tools/package.sh <pasta do NAPS2 portátil>   # monta dist/FiLume e dist/release
    tools/test_updates.sh                       # testa instalação/atualização
    tools/publish_release.sh                    # publica dist/release no GitHub

## Licença

GPL-3.0-only (ver `LICENSE`). Componentes de terceiros e seus códigos-fonte:
`tools/licenses/CODIGO-FONTE-GPL-LGPL.txt`.
