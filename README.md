# FiLume

Ecossistema de apps para Windows (portátil, em português): uma central que
reconhece qualquer arquivo e o abre no app certo, e os apps do ecossistema.

- **FiLume** — central: importa arquivos, indica o app, instala e atualiza
  apps e componentes direto das versões publicadas aqui.
- **FiPDF** — PDF no estilo do NAPS2: digitalizar, organizar, editar texto e
  objetos, comprimir, dividir, tarjar, comparar, extrair, imprimir, OCR.
- **FiVID** — player de vídeo (libmpv) com legenda automática local
  (whisper.cpp), Dividir e Comprimir.
- **FiMotion** — editor de vídeo: linha do tempo, textos, música, efeitos e
  exportação.
- **FiIMG** — fotos e imagens em qualquer formato, com melhorar resolução,
  remover fundo e restaurar rostos por IA local.

## Baixar

Em [Releases](https://github.com/caua-f-o/FiLume/releases/latest), baixe
`FiLume-<versão>-win-x64.zip`, extraia e abra `FiLume.exe`. O pacote inicial
traz só a central; os apps e motores são baixados por ela quando você quiser
(Apps › Componentes). Sem internet, use `FiLume-<versão>-win-x64-completo.zip`,
que já vem com tudo. Detalhes em `tools/LEIA-ME.txt`.

Os apps e motores moram no [canal de módulos](https://github.com/caua-f-o/FiLume/releases/tag/modulos),
uma versão fixa separada das versões numeradas: dá para atualizar um app sem
lançar uma versão nova da central.

## Compilar

Núcleo em C++ (`core/`) e apps em Rust/egui (`apps/`, `crates/`).
Compilação cruzada para Windows a partir do Linux (MinGW):

    tools/package.sh <pasta do NAPS2 portátil>   # versão de desenvolvimento (dist/dev)
    PUBLICAR=1 tools/package.sh <pasta>         # monta dist/release para o GitHub
    tools/test_updates.sh                       # testa instalação/atualização
    tools/publish_release.sh                    # versão nova: módulos no canal + V<versão>
    SO_MODULOS=1 tools/publish_release.sh       # só apps/motores, sem versão nova da central

## Licença

GPL-3.0-only (ver `LICENSE`). Componentes de terceiros e seus códigos-fonte:
`tools/licenses/CODIGO-FONTE-GPL-LGPL.txt`.
