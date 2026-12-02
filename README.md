<p align="center"><img src="assets/icon/filume-256.png" width="128" alt="Ícone do FiLume"></p>

# FiLume

**file + lume** (de vagalume): cada arquivo encontra a luz certa.

O FiLume é a porta de entrada de um ecossistema de aplicativos, um para cada
tipo de arquivo. Você importa um arquivo, o FiLume descobre o que ele é **pelo
conteúdo** (e não só pelo nome) e avisa qual aplicativo vai abri-lo. Nada abre
sem a sua confirmação.

> **Plataforma: Windows 10 e 11 (x64).** O FiLume é um aplicativo para Windows,
> com interface Fluent, a linguagem visual do próprio Windows. O código
> continua compilando no Linux para desenvolvimento e testes, mas o produto e
> as releases são para Windows.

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
  (definido em `app/build.rs`), que segue o tema claro/escuro do Windows e
  usa a fonte Segoe UI.

## Baixar

Cada release no GitHub traz `FiLume-<versão>-windows-x64.zip` com o
`filume.exe`. É um executável único: descompacte e abra. O ícone e os dados de
versão já vêm embutidos nele.

## Compilar no Windows

Requisitos: [Rust](https://rustup.rs) (stable, alvo MSVC padrão) e o
Visual Studio 2022 ou as *Build Tools* com a carga "Desenvolvimento para
desktop com C++".

```powershell
cargo run --release
```

```powershell
cargo run --release -- C:\Users\voce\Pictures\foto.png C:\Users\voce\Documents\contrato.docx
```

O executável fica em `target\release\filume.exe`. Os apps do ecossistema são
procurados como `filume-<id>.exe` na mesma pasta e depois no `PATH`.

Testes (incluem a ponte cxx com arquivos reais):

```powershell
cargo test
```

Testes do núcleo C++ isolado:

```powershell
cmake -S core -B core/build; cmake --build core/build --config Release; ctest --test-dir core/build -C Release
```

### Release automática

O workflow [`release-windows.yml`](.github/workflows/release-windows.yml)
compila no `windows-latest`, roda os testes e anexa o `.zip` à release sempre
que uma release é publicada (ou manualmente, informando a tag).

### Compilar no Linux (desenvolvimento)

Para rodar no Linux é preciso `libxkbcommon-x11`, `libfontconfig` e um portal
XDG (seletor de arquivos): `cargo run --release`. Também dá para gerar o
`.exe` a partir do Linux com MinGW (`g++-mingw-w64-x86-64-posix`); a runtime
C++ é linkada estaticamente, então o `.exe` não depende de DLLs do MinGW:

```bash
rustup target add x86_64-pc-windows-gnu
```

```bash
CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc-posix CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++-posix CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc-posix cargo build --release --target x86_64-pc-windows-gnu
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
- Registrar o FiLume no "Abrir com" do Windows (associações de arquivo) e
  criar um instalador (MSIX ou MSI).
- Assinar o executável digitalmente, para o SmartScreen não alertar.
