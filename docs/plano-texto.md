# Plano: arquivos de texto (TXT, Markdown, código, dados, logs)

Situação: o app se chama **FiTXT** (`apps/filume-txt`). A T0 está pronta e espera a medida no Windows. Ainda não entra no pacote nem na central ("em breve").

Decidido pelo autor: nome FiTXT; CSV em tabela só de leitura até existir o app de planilhas; arquivo novo abre em aba da janela aberta.

## Decisão

**Um app só para tudo que é texto puro**, separado dos demais. O motor é o mesmo para uma nota, um log ou um código; muda só o que se liga em volta. Separar "notas", "Markdown" e "código" em três apps triplicaria executáveis, associações e manutenção sem abrir nada mais rápido. O que garante a velocidade é não carregar nada antes de precisar.

O app é próprio (não vai dentro da central nem do FiPDF) para não carregar PDFium, conversores e motores de mídia ao abrir um TXT.

### O que abre onde

| Tipo | Onde | Observação |
|---|---|---|
| TXT, LOG, NFO, sem extensão com texto | App de texto | Log: acompanhar o fim do arquivo |
| Markdown | App de texto | Código, leitura ou lado a lado |
| Código (C, C++, Rust, Python, JS, Java, SQL...) | App de texto | Cores, dobra, recuo, comentar |
| JSON, XML, YAML, TOML, INI, CSS, HTML | App de texto | Formatar e validar JSON/XML; HTML tem "Abrir no navegador" |
| BAT, PS1, REG, VBS | App de texto, só por "Abrir com" | Nunca vira padrão: o duplo clique do Windows executa esses arquivos |
| SRT, VTT, ASS | App de texto, como opção | FiPlay e FiMotion continuam cuidando da legenda no vídeo |
| CSV, TSV | Futuro app de planilhas | Até ele existir: app de texto, com tabela só de leitura |
| DOCX, ODT, RTF | Futuro app de documentos | Têm formatação; não são texto puro |
| SVG | FiIMG | "Abrir como texto" disponível |

### Fora do escopo

Terminal, depurador, extensões, Git e servidores de linguagem (LSP). Isso é uma IDE e contraria a abertura rápida.

## Uma janela, em duas camadas

1. **Janela leve** (duplo clique no Explorador): texto já editável, busca, salvar. Só isso é carregado.
2. **Recursos sob demanda**, no mesmo processo: abas, pasta lateral, Markdown em leitura, tabela CSV, comparar. Cada um inicia quando é usado pela primeira vez.

Com o app já aberto, o próximo arquivo vira uma aba da janela existente (mesma técnica de instância única do FiTo). Sem processo residente nem início com o Windows.

## O que usar

Medido nesta máquina (Linux, 4 núcleos, compilação otimizada; arquivo de código: `main.rs` do FiPDF, 129 KB e 2.796 linhas):

| Colorizador | 60 primeiras linhas | Arquivo todo | Linguagens |
|---|---|---|---|
| **Lexilla 5.6.0** (C++) | 0,05 ms | 2 ms (10 MB: 175 ms) | 139 analisadores num só pacote |
| tree-sitter (Rust/C) | analisa o arquivo todo | 16 ms (1,6 ms por tecla) | uma gramática por linguagem |
| syntect (Rust) | 31 ms | 263 ms | pacote padrão |

| Etapa, log de 200 MB e 3,1 milhões de linhas | Tempo |
|---|---|
| Ler do disco (já em cache) | 83 ms |
| Achar todas as linhas | 62 ms |
| Validar UTF-8 | 29 ms |
| Montar a estrutura de edição (ropey) | 154 ms |
| 10.000 inserções no meio | 1,3 ms |

Escolhas:

- **Texto em memória: ropey** (MIT/Apache-2.0). Editar no meio de um arquivo enorme custa o mesmo que num pequeno; desfazer guarda só as diferenças.
- **Cores: Lexilla** (licença permissiva, a do Notepad++), compilada no núcleo C++. O teste com todos os analisadores deu 2,4 MB. Recomeça de qualquer linha guardando um estado por linha, então colore primeiro o que está na tela.
- **Área de edição: própria, em egui**, desenhando só as linhas visíveis. O `TextEdit` do egui monta o texto inteiro, o que não serve para arquivos grandes. O controle Scintilla pronto foi descartado: é uma janela nativa do Windows que não segue o nosso tema e não dá para testar aqui.
- **Codificação: encoding_rs + chardetng** (UTF-8, UTF-16, Windows-1252...). Salvar mantém codificação, BOM e tipo de quebra de linha do original.
- **Markdown: pulldown-cmark**, que o FiTo já usa (1 MB em 21 ms), com desenho nativo. Sem navegador embutido e sem baixar imagens da internet sozinho.
- **Busca: regex + memchr**, em segundo plano. **Comparar: similar**. **Vigiar alterações externas: notify**.
- **Corretor ortográfico (pt-BR): spellbook** (MPL-2.0) com dicionário em módulo opcional. A licença do dicionário precisa ser conferida antes.

## Metas de abertura

| Caso | Meta |
|---|---|
| TXT ou código de até 1 MB, app fechado | janela com texto em até 300 ms |
| Mesmo caso, app já aberto | até 50 ms |
| 200 MB | começo visível em até 300 ms; resto carrega em segundo plano |
| Acima de 1 GB | somente leitura, por partes, sem carregar tudo |
| Digitar e rolar | quadro em até 16 ms em qualquer tamanho editável |

São metas, não medidas: o tempo de abrir a janela no Windows ainda é desconhecido e é a parte que mais pesa. Por isso a T0 vem antes.

Como chegar lá:
- arquivo lido em paralelo com a criação da janela, em blocos;
- cores, contagem e Markdown só depois do primeiro quadro;
- sem PDFium, FFmpeg nem o compositor wgpu no executável (os apps atuais têm de 22 a 36 MB). Isso exige compilar o app separado, com recursos próprios do eframe;
- fontes de outros alfabetos carregadas só se o texto pedir;
- linhas gigantes (JSON numa linha só) desenhadas em trechos.

## Segurança dos dados

- Gravação em arquivo temporário seguida de troca; o original nunca fica pela metade.
- Rascunho recuperável após queda de energia ou travamento.
- Aviso se o arquivo mudou fora do app; nunca sobrescrever em silêncio.
- Arquivo com bytes inválidos ou binário abre só para leitura, para não corromper ao salvar.
- Nada é executado ao abrir.

## Fases

- **T0, prova de velocidade:** janela mínima que abre e rola um TXT e mostra o tempo de abertura. O autor roda no Windows; o número confirma ou corrige as metas.
- **T1, bloco de notas:** edição, desfazer, localizar/substituir, codificações, salvar seguro, abas, rascunho, impressão, central e associação.
- **T2, código (feita):** cores, números de linha, dobra, pares, recuo, comentar, vários cursores, formatar JSON/XML.
- **T3, Markdown (feita):** leitura e lado a lado, tabelas, listas de tarefas, sumário; exportar PDF/DOCX/HTML pelo FiTo.
- **T4, arquivos grandes e dados:** modo por partes, acompanhar log, filtrar linhas, tabela CSV de leitura.
- **T5, extras:** pasta lateral, buscar na pasta, comparar, corretor.

Cada fase termina com testes, LEIA-ME e pacote. T0 e T1 já formam um app utilizável.

## Riscos

- **egui não molda escritas complexas**: árabe, hebraico, devanágari e emoji colorido podem aparecer errados. O arquivo salva intacto; é só a exibição.
- **Editor próprio dá trabalho nos detalhes**: seleção, acentos (IME), leitor de tela. T1 é a fase mais longa.
- **Windows**: nada pode ser medido aqui; depende dos testes do autor.

## T0: o que foi feito

- Executável próprio, sem `filume-core` nem `filume-ui`: 9,8 MB no Windows (os outros têm de 22 a 36 MB). Para a T1, o tema e a moldura precisam sair do `filume-ui` para uma parte leve, sem puxar o núcleo.
- Só leitura: começo do arquivo primeiro, resto em segundo plano; UTF-8, UTF-16 (com e sem BOM) e Windows-1252; linhas e colunas virtualizadas; rolagem em f64.
- Acima de 1 GB: só leitura, por partes (feito na T4).
- "Medir abertura" compara OpenGL, DirectX 12 e uma janela pura do Windows (GDI), que mostra o mínimo possível.

Medido no Linux com placa simulada (não vale como número do Windows):

| | Texto na tela, 100 KB | 200 MB: texto na tela | 200 MB: arquivo todo | Por quadro |
|---|---|---|---|---|
| OpenGL | 71 ms | 97 ms | 268 ms | 1,6 ms |
| wgpu (Vulkan) | 93 ms | 112 ms | 244 ms | 2,2 ms |

### Medido no Windows (Intel UHD Graphics, 12 núcleos lógicos, duas rodadas)

| Arquivo de 100 KB, programa fechado | Janela pronta | Texto na tela | Pior caso |
|---|---|---|---|
| OpenGL | 267 a 333 ms | 362 a 401 ms | 410 a 467 ms |
| DirectX 12 | 955 a 1713 ms | 1082 a 1842 ms | 1446 a 4130 ms |
| Janela pura (GDI) | 60 a 80 ms | 90 a 106 ms | 133 a 143 ms |

Com 200 MB (OpenGL): começo em 376 a 448 ms, tudo em 491 a 531 ms, 1,2 a 1,4 ms por quadro. Um arquivo de exemplo foi aberto em 2232 ms (a confirmar: primeira abertura após reiniciar) e outro em 30 ms (compatível com a janela já aberta).

Conclusões:
- ler e mostrar o texto não pesa; pesa iniciar a placa de vídeo;
- DirectX 12 está descartado para o FiTXT;
- nem o OpenGL cumpre a meta de 300 ms.

### T0b: desenho pelo processador

`raster.rs` desenha a saída da egui sem placa de vídeo e `soft.rs` substitui o eframe (winit + egui-winit + softbuffer). Mesma egui, mesmos componentes. Executável de 5 MB. No Linux: 17 ms até o texto na tela contra 69 ms do OpenGL, imagem igual (diferença máxima de 2 em 255). 

Medido no Windows (mesmo PC, arquivo de 100 KB, programa fechado):

| | Texto na tela | Pior caso |
|---|---|---|
| OpenGL | 421 ms | 454 ms |
| **Processador** | **167 ms** | **207 ms** |
| Janela pura (GDI) | 125 ms | 165 ms |

Com 200 MB: texto em 184 ms, arquivo todo em 454 ms, 5,9 ms por quadro (pior 8,6) em 1920 × 991. Com a janela já aberta, um MD apareceu em 23 ms. As três metas foram cumpridas: o desenho pelo processador virou o modo único e o eframe, o OpenGL e a medição saíram.

A avaliar depois: os outros apps usam DirectX 12 e podem ter o mesmo atraso na abertura.

## T1: bloco de notas

- Usa `filume-core` e `filume-ui` diretamente (tema, moldura, opções, impressão, associação, instância única). O ligador descarta o que não é usado, desde que o núcleo não amarre um módulo ao outro: a impressão puxava o motor de PDF inteiro por causa de uma função de rede do scanner, que foi para `core/src/http.cpp`.
- `buffer.rs`: texto em corda (ropey); cada estado do desfazer é um clone barato. `view.rs`: tudo medido em células, só as linhas visíveis são calculadas. `save.rs`: gravação com troca. `draft.rs`: rascunhos em uma única linha de execução. `print.rs`: a mesma pintura da tela, em folhas. `fonts.rs`: fontes grandes do Windows só quando aparece uma letra que falta.
- `FITXT_TEMPO=<arquivo>` grava quantos ms levou até o texto aparecer; `FITXT_SALVAR_COMO=<arquivo>` responde ao diálogo de salvar nos testes.

Medido no Linux (desenho pelo processador, com a interface completa): 35 a 50 ms até o texto na tela com 100 KB, 46 a 52 ms com 200 MB; 7 a 8 ms de processador por tecla e 0,4 s para salvar em 200 MB. O executável do Windows tem 10,4 MB. No Windows a T1 ainda não foi medida.

## T2: código

Feita. Cores e dobras vêm da Lexilla 5.6.0 (`core/third_party/lexilla`, 27 analisadores, 38 linguagens em `lang.rs`), por `core/src/lexer.cpp`. O `hl.rs` mantém a cópia do analisador igual ao texto achando só o trecho mudado e analisa primeiro o que está na tela. Vários cursores, pares, recuo e comentário ficam em `buffer.rs`; formatar JSON/XML, em `format.rs`, confere no fim que só os espaços mudaram.

- Limites: sem cores acima de 32 MB; CSS dentro de HTML sai sem cor (o analisador da Lexilla não o trata); a impressão continua sem cores.
- Barra de rolagem: arrastar a barra também iniciava seleção de texto. Corrigido, com teste (`scroll_bar_never_selects`).
- Comparação com Geany e Mousepad, com os mesmos gestos: barra de rolagem idêntica em todos os casos; teclado ao acaso com o mesmo resultado que o Geany, fora a tecla Tab (ele converte o recuo de espaços existente em tabulação).
- Medido no Linux: 100 KB na tela em 32 ms (TXT) e 35 ms (código), 30 MB de código em cerca de 60 ms; 6 a 8 ms de processador por tecla. No Windows ainda não foi medida.

## T3: Markdown

Feita. `md.rs` transforma o texto (pulldown-cmark 0.13, a mesma do FiTo) numa lista plana de folhas: parágrafo, trecho de código, linha de tabela, régua e imagem. `read.rs` diagrama só o que está na tela, com altura guardada por conteúdo; a posição é "folha + distância", então nada salta quando uma altura muda. Localizar, selecionar e copiar usam o texto corrido da página (`Page::plain`).

- Modos por aba: código, lado a lado (rolagem sincronizada nos dois sentidos) e leitura. Até 256 KB a página é montada no próprio quadro; acima disso, em segundo plano; limite de 16 MB.
- Segurança: nada vem da internet; `read::local` recusa caminhos de rede, esquemas e raízes; nenhum arquivo é executado, só abre no app do FiLume do tipo dele.
- Exportar: `export.rs` chama o `FiTo.exe` instalado como trabalhador isolado. As imagens locais vão embutidas (`data:`), regravadas sem metadados, e o conversor continua sem ler outros arquivos.
- FiTo: Markdown passou a levar imagens embutidas para PDF, DOCX, HTML, RTF e MD, e a entender notas de rodapé, avisos, metadados do início e HTML.
- Impressão: na leitura sai a página formatada; cortes de página não partem linhas nem deixam título sozinho no pé.
- Comparação com o cmark-gfm (o leitor do GitHub) em 1.406 arquivos `.md` de bibliotecas: mesmas palavras em 1.188, média de 99,9%. O que difere é a ordem das notas e o nome das imagens.
- Bug da T2 achado aqui: um clique muito rápido no número da linha era ignorado (aperto e soltura no mesmo quadro). Corrigido, com teste.
- Medido no Linux: abre em cerca de 25 ms, igual à T2 (o de 10 MB, em 46 ms, com a leitura montada logo depois); 30 a 85 ms de processador por tecla no lado a lado, incluindo o redesenho. No Windows ainda não foi medida.
- Limites: fórmulas e diagramas aparecem como código; SVG aparece só com o nome.

## T4: arquivos grandes e dados

Feita.

- `big.rs`: acima de 1 GB o arquivo é lido por uma janela de 16 MB que anda pelo disco. As linhas são contadas em segundo plano, com uma marca a cada 256 KB; a barra de rolagem mede bytes do arquivo inteiro. `FITXT_GRANDE=<bytes>` muda o limite nos testes.
- `tail.rs`: olha o arquivo a cada 300 ms e lê só o que foi acrescentado; compara os últimos 256 bytes para perceber arquivo recomeçado ou trocado. O arquivo não fica aberto entre uma leitura e outra, então não atrapalha quem grava.
- `filter.rs`: as linhas escolhidas formam um segundo texto, com os números originais. Com o acompanhamento ligado, só o trecho novo é filtrado. Teto de 256 MB.
- `table.rs`: guarda só onde começa cada registro; as células são separadas ao desenhar. Ordenar, filtrar e somar rodam em segundo plano. Aspas, separador e quebra de linha dentro da célula são aceitos.
- Conferido na tela: tabela ordenada por número e por data e copiada igual ao leitor de CSV do Python (5.000 registros); acompanhar com acréscimo, recomeço e troca de arquivo; por partes, com limite reduzido, linha a linha contra o original.
- Medido no Linux: 1,1 GB (16 milhões de linhas) na tela em 42 ms, com 68 MB de memória; filtrar esse arquivo leva cerca de 5 s (1,7 milhão de linhas, 302 MB de memória) e localizar, cerca de 2 s; CSV de um milhão de registros em 43 ms. No Windows ainda não foi medida.
- Limites: sem edição, cores nem tabela acima de 1 GB; seleção até a janela carregada; imprimir um CSV imprime o texto.

## T5: extras

Feita.

- `side.rs` e `grep.rs`: a pasta é listada só quando aberta; a busca usa de 2 a 6 linhas de execução e lê o texto não salvo das abas. Conferida com o `grep` em 43 mil arquivos (1 GB): as mesmas linhas, em 0,4 s com os arquivos já em memória.
- `diff.rs`: imara-diff (Histogram para linhas, Myers para palavras) no lugar da similar prevista, por ser mais rápida em arquivos grandes. Mesmas contagens do `diff` em 300 mil linhas (23 MB), em 0,24 s. Só mostra, não mescla.
- `spell.rs`: spellbook 0.4, com os dicionários VERO e SCOWL (`tools/fetch_spell.sh`, com soma conferida) no módulo `engine-spell`. Só as linhas da tela são conferidas; as sugestões saem em segundo plano, com as que soam parecido na frente.
- A pasta aberta é relida a cada 3 s com a janela em foco, em vez de usar a `notify`: funciona igual em pastas de rede e não deixa nada rodando.
- Testes: `FITXT_PASTA`, `FITXT_COMPARAR` e `FILUME_SPELL` respondem aos diálogos e apontam os dicionários; `FITXT_GREP` e `FITXT_DIFF` medem.
- Corretor conferido com o Hunspell 1.7 e o mesmo dicionário em 16.535 palavras (6.549 erradas): respostas idênticas.
- Medido no Linux: a abertura continua igual à da T4 (cerca de 44 ms; 1,1 GB em 39 ms, com 68 MB de memória). Comparar dois arquivos de 23 MB usa 144 MB.
- No Windows ainda não foi testada.
