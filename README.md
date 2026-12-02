<p align="center"><img src="assets/icon/filume-256.png" width="128" alt="Ícone do FiLume"></p>

# FiLume

**file + lume** (de vagalume): cada arquivo encontra a luz certa.

O FiLume é a porta de entrada de um ecossistema de aplicativos, um para cada
tipo de arquivo. Você importa um arquivo, o FiLume descobre o que ele é **pelo
conteúdo** (e não só pelo nome) e avisa qual aplicativo vai abri-lo. Nada abre
sem a sua confirmação.

![Diálogo de confirmação](docs/screenshots/confirmar.png)

## O que este protótipo faz

- **Importar** arquivos pelo botão (seletor nativo do sistema) ou pela linha
  de comando (`filume foto.png relatorio.pdf …`, o que permite "Abrir com FiLume").
- **Identificar** cada arquivo pelos *magic bytes* do cabeçalho: PNG, JPEG,
  GIF, WebP, HEIC/AVIF, PDF, Office/ODF/EPUB, MP3, FLAC, Ogg, WAV, M4A, MP4/MOV,
  MKV/WebM, AVI, ZIP, 7z, RAR, GZip, XZ, TAR, texto UTF-8 e outros. Quando não
  há assinatura, usa a extensão e, por último, uma análise de texto.
- **Avisar e pedir confirmação** em um diálogo Fluent: aplicativo de destino,
  tipo, tamanho e como o tipo foi identificado. `Enter` abre, `Esc` cancela.
  Vários arquivos entram numa fila ("Arquivo 2 de 4").
- **Alertar quando o nome mente**: um `.pdf` que na verdade é uma imagem é
  tratado como imagem, com um aviso.
- **Bloquear programas**: executáveis e scripts (ELF, PE/`.exe`, Mach-O, `#!`)
  nunca são encaminhados, nem disfarçados de `.jpg`.
- **"Sempre abrir .ext com…"**: depois de marcado, os próximos arquivos com essa
  extensão abrem direto (vale durante a sessão e só quando o conteúdo confere
  com o nome).
- **Encaminhar**: cada app do ecossistema é um executável `filume-<id>` que
  recebe o caminho do arquivo. Ele é procurado ao lado do `filume` e depois no
  `PATH`. Enquanto o app não existe, o histórico mostra
  "app ainda não instalado".

| Início | Executável disfarçado |
| --- | --- |
| ![Início](docs/screenshots/inicio.png) | ![Bloqueado](docs/screenshots/executavel-bloqueado.png) |

## Ecossistema (nomes provisórios)

| id | Nome provisório | Abre |
| --- | --- | --- |
| `documentos` | Documentos | PDF, Word, ODT, RTF, EPUB, planilhas, apresentações |
| `imagens` | Imagens | PNG, JPEG, GIF, WebP, BMP, TIFF, SVG, HEIC, AVIF, ICO |
| `audio` | Áudio | MP3, WAV, FLAC, Ogg, Opus, M4A, AAC |
| `video` | Vídeo | MP4, MOV, MKV, WebM, AVI, OGV |
| `compactados` | Compactados | ZIP, 7z, RAR, GZip, TAR, XZ, BZip2, Zstd |
| `texto` | Texto e Código | TXT, Markdown, CSV, JSON, YAML, código-fonte… |

Os nomes e cores ficam num único lugar: o construtor `Engine::Engine()` em
[`core/src/engine.cpp`](core/src/engine.cpp).

## Arquitetura

```
┌──────────────────────── Rust (app/) ────────────────────────┐
│ ui/app.slint   interface Slint, estilo Fluent               │
│ src/main.rs    estado, fila de importação, diálogo          │
│ src/launcher.rs  localiza e inicia o app filume-<id>        │
│ src/core_ffi.rs  ponte cxx: só valores próprios + UniquePtr │
└──────────────────────────────┬──────────────────────────────┘
                     cxx (app/cpp/bridge.*)
┌──────────────────────────────┴──────────────────────────────┐
│ C++20 (core/)  detecção por assinatura/extensão/texto,      │
│                roteamento para apps, preferências, plano    │
│                de execução. Sem dependência do lado Rust.   │
└─────────────────────────────────────────────────────────────┘
```

- **C++ (backend e lógica principal)**: [`core/`](core). Biblioteca pura em
  C++20 que pode ser compilada e testada sozinha com CMake.
- **Rust (interface e gerenciamento seguro de memória)**: [`app/`](app). O
  motor C++ vive num `UniquePtr` de propriedade do Rust; tudo que cruza a
  fronteira é valor copiado (`String`, `Vec`), nenhum ponteiro bruto chega à
  interface, e exceções C++ voltam como `Result::Err`. O caminho do arquivo
  cruza como UTF-8 e o C++ o converte via `u8string` (correto também no Windows).
- **Interface Fluent**: [Slint](https://slint.dev) com o estilo `fluent`
  (definido em `app/build.rs`), que segue o tema claro/escuro do sistema.

## Compilar e rodar

Requisitos: Rust (stable), um compilador C++20 (GCC 11+, Clang 14+ ou MSVC 2022).
No Linux, as bibliotecas de execução `libxkbcommon-x11`, `libfontconfig` e um
portal XDG (para o seletor de arquivos).

```bash
cargo run --release
```

```bash
cargo run --release -- ~/Imagens/foto.png ~/Documentos/contrato.docx
```

Testes do lado Rust (inclui a ponte cxx com arquivos reais):

```bash
cargo test
```

Testes do núcleo C++ isolado:

```bash
cmake -S core -B core/build && cmake --build core/build && ctest --test-dir core/build
```

## Ícone

[`assets/icon/filume.svg`](assets/icon/filume.svg) é a fonte: o vagalume da
imagem de referência redesenhado só em contorno, com a lanterna (abdômen)
acesa e algumas luzes flutuando. Os PNGs (16–512 px) e o `filume.ico` são
gerados a partir dele.

## Próximos passos

- Receber os nomes definitivos dos apps do ecossistema.
- Arrastar e soltar arquivos na janela.
- Salvar as preferências "sempre abrir" em disco e permitir editá-las.
- Permitir escolher outro app no diálogo ("Abrir com…").
- Registrar o FiLume como manipulador de arquivos no sistema.
