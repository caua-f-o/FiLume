# Estudo: FiConverter (conversor universal de arquivos)

Nome provisório. Este documento levanta o que o FiLume já tem, que motores
faltam, como manter a conversão segura e como garantir que ela funcione bem.
Nada aqui foi implementado ainda.

## 1. Princípios

1. **Converter sem estragar.** Cada rota diz se perde qualidade ou não
   (troca de contêiner ≠ recodificação ≠ reconstrução de layout).
2. **Nunca confiar no arquivo de entrada.** Todo arquivo é tratado como
   hostil: detecção pelo conteúdo, motores isolados, limites de recurso.
3. **Leve por padrão, pesado sob demanda.** O que já vem no FiLume cobre a
   maior parte; motores grandes (escritório, e-books) entram como módulos
   opcionais pelo canal de módulos que já existe (download com SHA-256).
4. **Tudo local.** Nenhum arquivo sai do computador.
5. **O original nunca é tocado.** A saída é escrita num temporário, conferida
   e só então renomeada para o destino.

## 2. O que já temos (custo zero de tamanho)

| Motor já no FiLume | Conversões que ele permite |
|---|---|
| FFmpeg 7.1 (x264, x265, AAC, swresample, swscale) | vídeo ↔ vídeo (MP4, MKV, MOV, WebM*, AVI), troca de contêiner sem recodificar, extrair áudio, áudio ↔ áudio (MP3*, AAC/M4A, WAV, FLAC, OGG*), vídeo → GIF, vídeo → sequência de imagens |
| `image` 0.25, resvg, jxl-oxide, libheif (decodificação), prévia RAW | ler praticamente qualquer imagem (inclusive HEIC, AVIF, JXL, RAW, PSD achatado, SVG) |
| `image` (codificadores) | PNG, JPEG, BMP, TIFF, ICO, TGA, QOI, PNM, GIF, WebP sem perda |
| PDFium + qpdf + núcleo FiPDF | PDF → imagens, imagens → PDF, juntar/dividir, comprimir, PDF/OCR pesquisável (Tesseract do NAPS2) |
| `extract.rs` (FiPDF Extrair) | PDF → TXT, HTML, RTF, Markdown, CSV/TSV (tabelas), SVG/EMF (vetores) |
| whisper.cpp | áudio/vídeo → texto, SRT, VTT |

\* conferir se o nosso build do FFmpeg tem os codificadores (libmp3lame,
libvorbis/libopus, libvpx/SVT-AV1). Hoje ele tem x264, x265 e AAC; os demais
exigem recompilar `build_ffmpeg.sh` com as bibliotecas (todas compatíveis com
GPL-3).

Só com isso o FiConverter já cobre mídia, imagens e PDF ↔ imagem/texto, que
são a maioria dos pedidos do dia a dia.

## 3. Motores a acrescentar

### 3.1 Leves (crates Rust, sem DLL nova)

| Biblioteca | Licença | Uso |
|---|---|---|
| `calamine` | MIT | ler XLSX, XLS, XLSB, ODS → CSV/TSV/JSON |
| `rust_xlsxwriter` | MIT/Apache-2.0 | CSV/TSV → XLSX |
| `pulldown-cmark` | MIT | Markdown → HTML (e daí → PDF pelo nosso caminho) |
| `zip` (já usamos), `tar`, `flate2`, `sevenz-rust` | MIT/Apache | ZIP ↔ 7z ↔ TAR.GZ, extrair compactados |
| `webp` (libwebp) ou `ravif` | BSD / BSD | WebP com perda, AVIF |
| libheif com codificador x265 | LGPL | salvar HEIC (hoje só lemos) |
| `magika` 1.x (opcional) | Apache-2.0 | detecção de tipo por IA (~1 MB de modelo, ~5 ms/arquivo, mas exige ONNX Runtime) |

### 3.2 Pesados (módulos opcionais)

| Módulo | Motor | Licença | Tamanho aprox. | Conversões |
|---|---|---|---|---|
| `engine-office` | LibreOffice (headless, `soffice --convert-to`) | MPL-2.0 | ~200 MB baixados / 650–800 MB instalados | DOC/DOCX/ODT/RTF ↔ PDF, XLS/XLSX/ODS ↔ PDF/CSV, PPT/PPTX/ODP → PDF/imagens, DOC → DOCX, formatos antigos (WPS, Works, WordPerfect) |
| `engine-docs` | Pandoc | GPL-2.0+ (compatível) | ~100–150 MB | Markdown, HTML, DOCX, ODT, EPUB, LaTeX, RST, Org entre si |
| `engine-ebook` (talvez) | Calibre `ebook-convert` | GPL-3.0 | ~300 MB+ | MOBI, AZW3, FB2, LIT ↔ EPUB/PDF |

**Evitar:** ImageMagick (superfície de ataque enorme, falhas críticas em
2025, como a CVE-2025-53101) e Ghostscript (AGPL e muitas falhas
históricas). As duas coisas já são cobertas pelos nossos motores próprios.

### 3.3 PDF → Word

É a conversão mais pedida e a mais difícil, porque é reconstrução e não
tradução. Proposta: escrever o DOCX direto a partir do modelo de blocos do
FiPDF Extrair. Ele já reconhece parágrafos, fontes, cores, links, listas,
tabelas e imagens, e já gera RTF. A rota pelo LibreOffice abre o PDF no Draw
(caixas soltas, ruim para editar), então fica só como alternativa. Para PDF
digitalizado, o OCR entra antes.

## 4. Segurança

### 4.1 Detecção pelo conteúdo
- `filetype.cpp` já lê a assinatura binária. O FiConverter **recusa** quando
  a extensão contradiz o conteúdo de forma perigosa (ex.: `.pdf` que é
  executável) e avisa nos casos benignos (`.jpg` que na verdade é PNG).
- Executáveis, scripts (`.exe .dll .bat .ps1 .js .vbs .lnk .hta .msi`) nunca
  entram em nenhuma rota.

### 4.2 Processo isolado por conversão
Cada conversão roda num processo trabalhador (`filume-convert.exe`), nunca
dentro do app:
- **Job Object** do Windows: limite de memória, de tempo de CPU e de número
  de processos (`ACTIVE_PROCESS`; o LibreOffice precisa de 2), e
  `KILL_ON_JOB_CLOSE` (fechar o app mata tudo).
- O processo é criado **suspenso**, entra no Job e só então começa a rodar.
- **AppContainer** (integridade baixa) sem a capacidade `internetClient`: o
  motor não acessa a rede e só enxerga a pasta temporária da conversão (o
  app copia a entrada para lá e busca a saída de lá). Se o AppContainer
  falhar numa máquina, cai para um token de integridade baixa, ainda dentro
  do Job.
- Tempo máximo por arquivo, proporcional ao tamanho; botão Cancelar mata o
  Job.
- Se o motor travar ou cair com um arquivo malicioso, só aquele item falha;
  o app e o resto da fila continuam.

### 4.3 Endurecimento por motor
- **LibreOffice:** perfil novo e descartável por execução
  (`-env:UserInstallation=` na pasta temporária); macros desligadas
  (`DisableMacrosExecution`, `MacroSecurityLevel` máximo); links e campos
  externos nunca atualizados; sem impressora. Exigir versão ≥ 25.2.2/24.8.6
  (corrigem a CVE-2025-1080, execução de macro por URL, e a CVE-2024-12425,
  escrita de arquivo fora da pasta durante `--convert-to pdf`). O módulo é
  atualizado pelo canal de módulos sempre que sair correção.
- **Pandoc:** sempre `--sandbox`; nada de filtros Lua, `--extract-media` nem
  saída PDF via LaTeX (a CVE-2023-35936 passava pelo sandbox justamente
  nesses dois caminhos). O PDF sai pelo nosso caminho (HTML/DOCX →
  LibreOffice ou renderizador próprio). O HTML gerado é higienizado.
- **Imagens:** limite de pixels (ex.: 300 MP) e de memória do
  decodificador (`image::Limits`), contra "bombas" de descompressão. O SVG
  não carrega recursos externos (o resvg já não carrega) e o XML não aceita
  DTD/entidades (XXE).
- **Compactados:** bloquear caminhos absolutos, `..` e links simbólicos que
  apontem para fora (zip slip; reaproveitar as checagens de `modules.rs`);
  limite de taxa de compressão, de tamanho total e de número de arquivos
  (bombas tipo 42.zip); senha só em memória.
- **Mídia:** FFmpeg com a lista de protocolos restrita a `file` (sem `http`,
  sem `concat` de listas externas); listas `.m3u`/`.ffconcat` vindas do
  usuário são recusadas.

### 4.4 Privacidade na saída
- Opção "Remover dados pessoais": GPS/EXIF de fotos, autor e revisões de
  documentos, metadados de vídeo.
- Documentos com macros (`.docm`, `.xlsm`): aviso de que as macros não serão
  executadas nem levadas para a saída.

## 5. Eficácia

1. **Planejador de rotas:** um grafo formato → formato com custo
   (perda + tempo). Exemplo: HEIC → PDF = decodificar (libheif) → PDF
   (núcleo), sem passar por JPEG. A interface mostra só os destinos
   possíveis para os arquivos escolhidos, com o selo "sem perda", "com
   perda" ou "reconstrução".
2. **Cópia quando der:** MKV → MP4 com H.264/AAC é só troca de contêiner
   (segundos, sem perda). Recodifica só o que for incompatível com o
   destino.
3. **Conferência da saída:** depois de converter, o arquivo gerado é aberto
   por um leitor independente e comparado com o original (páginas, duração,
   dimensões, número de abas). Se não bater, o item fica marcado como
   "conferir".
4. **Predefinições:** "Para WhatsApp", "Para imprimir", "Para web/e-mail",
   "Arquivar (PDF/A)", reaproveitando as regras de compressão do FiPlay e do
   FiPDF.
5. **Lote:** fila com arrastar e soltar, conversão paralela limitada pela
   memória, progresso por item, nomes sem sobrescrever (`nome (1).pdf`),
   "abrir pasta" no fim.
6. **Integração:** menu de contexto "Converter com FiConverter", botão na
   central e "Salvar como outro formato" nos outros apps chamando o mesmo
   núcleo.
7. **Testes:** um corpus com arquivos de amostra por formato. Cada rota tem
   teste automático (converte, confere, compara SSIM/texto) e os nossos
   leitores passam por fuzzing (`cargo-fuzz`) com arquivos corrompidos.

## 6. Fases sugeridas

| Fase | Conteúdo | Tamanho extra |
|---|---|---|
| C1 | Núcleo: detecção, grafo de rotas, fila, trabalhador isolado (Job + AppContainer), verificação da saída | ~0 |
| C2 | Rotas com motores atuais: mídia, imagens, PDF ↔ imagem/texto, áudio → legenda | ~0 |
| C3 | Leves: planilhas (calamine/xlsxwriter), Markdown, WebP/AVIF/HEIC, compactados | alguns MB |
| C4 | PDF → DOCX próprio (a partir do Extrair) | ~0 |
| C5 | Módulo `engine-office` (LibreOffice endurecido) | ~200 MB, opcional |
| C6 | Módulo `engine-docs` (Pandoc) e, se fizer sentido, `engine-ebook` (Calibre) | opcional |
| C7 | Predefinições, menu de contexto, privacidade, testes com concorrentes | ~0 |

## 7. Decisões em aberto

- Nome definitivo do app.
- Aceitar o LibreOffice como módulo opcional (~200 MB de download)? Sem ele
  não há Word/Excel/PowerPoint → PDF com boa fidelidade.
- MOBI/AZW3 (Calibre, pesado) são necessários ou EPUB basta (Pandoc)?
- Recompilar o FFmpeg com MP3, Opus/Vorbis e VP9/AV1 (aumenta a DLL alguns
  MB)?

## Fontes

- [LibreOffice: avisos de segurança](https://www.libreoffice.org/advisories) e [CVE-2025-1080](https://www.libreoffice.org/about-us/security/advisories/cve-2025-1080)
- [Exploração da CVE-2024-12425 via `--convert-to`](https://codeanlabs.com/?p=1636)
- [LibreOffice Portable 26.2.4](https://portableapps.com/node/82247) e [tamanho do portátil](https://www.majorgeeks.com/files/image/34365.html)
- [Pandoc: nota de segurança](https://pandoc.org/chunkedhtml-demo/19-a-note-on-security.html) e [CVE-2023-35936](https://nvd.nist.gov/vuln/detail/CVE-2023-35936)
- [Licença do Pandoc](https://hackage.haskell.org/package/pandoc-3.8/src/COPYRIGHT)
- [ImageMagick: política de segurança](https://imagemagick.org/security-policy/) e [CVE-2025-53101](https://research.jfrog.com/post/image-magick-cve-2025-53101/)
- [libvips: modo para dados não confiáveis](https://www.libvips.org/2022/05/28/What's-new-in-8.13.html) e [falha do libheif via sharp](https://vercel.com/blog/reproducing-disclosing-and-fixing-the-libheif-vulnerability-with-hacktron-and-the-maintainers)
- [Windows: CreateProcessInSandbox / AppContainer](https://learn.microsoft.com/en-us/windows/win32/secauthz/createprocessinsandbox) e [projeto de sandbox do Chromium](https://chromium.googlesource.com/chromium/src/+/main/docs/design/sandbox.md)
- [Calibre ebook-convert](https://manpages.debian.org/unstable/calibre/ebook-convert.1.en.html)
- [Magika 1.0 em Rust](https://opensource.googleblog.com/2025/11/announcing-magika-10-now-faster-smarter.html)
- [libarchive: falhas de 2025](https://ubuntu.com/security/notices/USN-7601-1) e [zip slip com links simbólicos (CVE-2025-3445)](https://osv.dev/vulnerability/CVE-2025-3445)
- [calamine](https://docs.rs/crate/calamine/latest) e [rust_xlsxwriter](https://docs.rs/crate/rust_xlsxwriter/latest)

## Resultados da C7 (predefinições, menu de contexto, privacidade)

Corpus sintético com dados pessoais marcados: foto JPG com EXIF (câmera,
autor, GPS), PNG com texto de autor, MP3/MP4 com artista/comentário/local,
DOCX com revisão apagada ("SIGILOSO"), comentário e autor, XLSX com
comentário e autor, PDF com autor. Um verificador procura os marcadores em
bytes brutos, UTF-16, hexadecimal, entradas de ZIP, fluxos de PDF e EXIF.

| Ferramenta (padrão) | Vazou |
|---|---|
| ffmpeg MP4→MKV, MP3→M4A | artista, local GPS |
| ImageMagick JPG→PDF/PNG/JPG | câmera, autor, GPS/EXIF |
| LibreOffice direto DOCX→ODT/HTML | comentário, autor, texto apagado |
| LibreOffice direto DOCX→TXT | texto apagado |
| LibreOffice direto DOCX→PDF | autor |
| Calibre DOCX→EPUB | autor |
| pandoc DOCX→MD/HTML | nada (aceita revisões por padrão) |
| **FiConverter padrão** | fotos sempre limpas; texto apagado nunca em TXT/MD/HTML/EPUB/MOBI |
| **FiConverter "Remover dados pessoais"** | nada, em todas as 13 saídas testadas |

Como funciona: o JPG que vai direto para o PDF perde APP1 (EXIF/XMP),
APP3–APP13 (IPTC etc.), APP15 e COM, mantendo o perfil de cor (APP2) e o
APP14 (Adobe, necessário para CMYK). Documentos OOXML/ODF são limpos numa
cópia antes do LibreOffice (`convert/privacy.rs`): revisões aceitas
(w:del/w:moveFrom removidos, w:ins/w:moveTo desembrulhados, *PrChange
removidos; text:tracked-changes no ODF), comentários e pessoas esvaziados,
autor e "modificado por" em branco.

Predefinição "Para WhatsApp" (vídeo 1080p de 10 s, 28,7 MB → 720p):

| | Tempo | Tamanho | SSIM |
|---|---|---|---|
| ffmpeg CLI (`scale=-2:720 -crf 23`) | 4,9 s | 4,2 MB | 0,989 |
| FiConverter Equilibrada | 5,2 s | 4,9 MB | 0,990 |
| FiConverter Menor arquivo ("Para web") | 4,5 s | 1,9 MB | 0,983 |

PDF/A: LibreOffice com `SelectPdfVersion=2` (PDF/A-2b); o FiConverter
confere a marca `pdfaid:part` no XMP e avisa se não estiver lá. Não houve
validador (veraPDF) neste ambiente.

Menu de contexto: verbo em `HKCU\Software\Classes\SystemFileAssociations\
.<ext>\shell\FiLume.Converter` (vale qualquer que seja o app padrão).
O Explorador abre um processo por arquivo; o primeiro ganha uma trava de
arquivo do sistema e vira a janela, os outros entregam os caminhos por
127.0.0.1 com um segredo aleatório e saem. Testado no Linux: 6 processos
simultâneos → 1 janela com 7 arquivos; se a janela cair, o próximo assume.
A gravação no registro do Windows não pôde ser testada aqui.
